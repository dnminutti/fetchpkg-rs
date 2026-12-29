//! GTK 3 window with WebKitGTK.
//!
//! Both are loaded at run time, so the application itself starts on systems without them and one
//! binary works with either WebKitGTK ABI.

use super::{HINT, HOME, PICKER, PLACEHOLDER, TITLE, UNAVAILABLE, intercept};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void},
    ptr::{null, null_mut},
    sync::OnceLock,
};

const LIBRARIES: [&str; 2] = ["libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.0.so.37"];

type Object = *mut c_void;
type Callback = unsafe extern "C" fn();

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            // Exactly one of these exists, depending on the WebKitGTK version.
            evaluate: Option<unsafe extern "C" fn(
                Object, *const c_char, isize, *const c_char, *const c_char, Object, Object, Object,
            )>,
            run: Option<unsafe extern "C" fn(Object, *const c_char, Object, Object, Object)>,
        }

        impl Api {
            /// Looking up a symbol also searches the library's dependencies, GTK and GLib included.
            unsafe fn load(library: &Library) -> Result<Self, libloading::Error> {
                unsafe {
                    Ok(Self {
                        $($name: *library.get(concat!(stringify!($name), "\0").as_bytes())?,)*
                        evaluate: library.get(b"webkit_web_view_evaluate_javascript\0").ok().map(|s| *s),
                        run: library.get(b"webkit_web_view_run_javascript\0").ok().map(|s| *s),
                    })
                }
            }
        }
    };
}

api! {
    g_signal_connect_data(Object, *const c_char, Callback, Object, Object, c_int) -> c_ulong;
    gtk_init_check(*mut c_int, *mut c_void) -> c_int;
    gtk_main();
    gtk_main_quit();
    gtk_window_new(c_int) -> Object;
    gtk_window_set_title(Object, *const c_char);
    gtk_window_set_default_size(Object, c_int, c_int);
    gtk_box_new(c_int, c_int) -> Object;
    gtk_box_pack_start(Object, Object, c_int, c_int, c_uint);
    gtk_container_add(Object, Object);
    gtk_container_set_border_width(Object, c_uint);
    gtk_entry_new() -> Object;
    gtk_entry_get_text(Object) -> *const c_char;
    gtk_entry_set_placeholder_text(Object, *const c_char);
    gtk_button_new_with_label(*const c_char) -> Object;
    gtk_label_new(*const c_char) -> Object;
    gtk_label_set_text(Object, *const c_char);
    gtk_label_set_ellipsize(Object, c_int);
    gtk_widget_show_all(Object);
    webkit_web_view_new() -> Object;
    webkit_web_view_load_uri(Object, *const c_char);
    webkit_web_view_get_uri(Object) -> *const c_char;
    webkit_web_view_go_back(Object);
    webkit_web_view_get_context(Object) -> Object;
    webkit_web_context_get_website_data_manager(Object) -> Object;
    webkit_website_data_manager_set_tls_errors_policy(Object, c_int);
    webkit_navigation_policy_decision_get_navigation_action(Object) -> Object;
    webkit_navigation_action_get_request(Object) -> Object;
    webkit_response_policy_decision_get_response(Object) -> Object;
    webkit_uri_request_get_uri(Object) -> *const c_char;
    webkit_uri_response_get_uri(Object) -> *const c_char;
    webkit_policy_decision_ignore(Object);
    webkit_download_get_request(Object) -> Object;
    webkit_download_cancel(Object);
}

struct Browser {
    api: Api,
    view: Object,
    entry: Object,
    status: Object,
}

// SAFETY: GTK calls every callback on the thread that runs `gtk_main`.
unsafe impl Send for Browser {}
unsafe impl Sync for Browser {}

static BROWSER: OnceLock<Browser> = OnceLock::new();

fn browser() -> &'static Browser {
    BROWSER.get().expect("signals are connected after initialization")
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap()
}

unsafe fn text(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned()
}

/// Runs the browser window. Returns the process exit status.
pub fn run(ignore_ssl: bool) -> i32 {
    let mut failures = Vec::new();
    for name in LIBRARIES {
        // SAFETY: these are the system's GTK libraries, with the prototypes declared above.
        let loaded = unsafe { Library::new(name).and_then(|library| Ok((Api::load(&library)?, library))) };
        match loaded {
            Ok((api, library)) => {
                std::mem::forget(library); // GTK cannot be unloaded.
                return unsafe { show(api, ignore_ssl) };
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    eprintln!("WebKitGTK is not available: {}", failures.join("; "));
    UNAVAILABLE
}

unsafe fn show(api: Api, ignore_ssl: bool) -> i32 {
    unsafe {
        if (api.gtk_init_check)(null_mut(), null_mut()) == 0 {
            eprintln!("GTK could not be initialized");
            return UNAVAILABLE;
        }
        let window = (api.gtk_window_new)(0);
        (api.gtk_window_set_title)(window, c(TITLE).as_ptr());
        (api.gtk_window_set_default_size)(window, 1280, 850);
        let view = (api.webkit_web_view_new)();
        let context = (api.webkit_web_view_get_context)(view);
        if ignore_ssl {
            let manager = (api.webkit_web_context_get_website_data_manager)(context);
            (api.webkit_website_data_manager_set_tls_errors_policy)(manager, 0);
        }

        let entry = (api.gtk_entry_new)();
        (api.gtk_entry_set_placeholder_text)(entry, c(PLACEHOLDER).as_ptr());
        let status = (api.gtk_label_new)(c(HINT).as_ptr());
        (api.gtk_label_set_ellipsize)(status, 3);
        let toolbar = (api.gtk_box_new)(0, 6);
        (api.gtk_container_set_border_width)(toolbar, 6);
        let column = (api.gtk_box_new)(1, 0);

        let _ = BROWSER.set(Browser { api, view, entry, status });
        let api = &browser().api;
        let connect = |object: Object, signal: &CStr, callback: *const ()| {
            let callback = std::mem::transmute::<*const (), Callback>(callback);
            (api.g_signal_connect_data)(object, signal.as_ptr(), callback, null_mut(), null_mut(), 0);
        };
        let button = |label: &CStr, callback: unsafe extern "C" fn(Object, Object)| {
            let button = (api.gtk_button_new_with_label)(label.as_ptr());
            connect(button, c"clicked", callback as *const ());
            (api.gtk_box_pack_start)(toolbar, button, 0, 0, 0);
        };

        button(c"Back", on_back);
        button(c"Home", on_home);
        (api.gtk_box_pack_start)(toolbar, entry, 1, 1, 0);
        button(c"Search", on_search);
        button(c"Find download links", on_collect);
        (api.gtk_box_pack_start)(column, toolbar, 0, 0, 0);
        (api.gtk_box_pack_start)(column, view, 1, 1, 0);
        (api.gtk_box_pack_start)(column, status, 0, 0, 4);
        (api.gtk_container_add)(window, column);

        connect(entry, c"activate", on_search as *const ());
        connect(window, c"destroy", on_destroy as *const ());
        connect(view, c"decide-policy", on_decide_policy as *const ());
        connect(view, c"load-changed", on_load_changed as *const ());
        connect(context, c"download-started", on_download as *const ());

        load(HOME);
        (api.gtk_widget_show_all)(window);
        (api.gtk_main)();
    }
    0
}

pub fn load(url: &str) {
    let browser = browser();
    unsafe { (browser.api.webkit_web_view_load_uri)(browser.view, c(url).as_ptr()) }
}

pub fn current_url() -> String {
    unsafe { text((browser().api.webkit_web_view_get_uri)(browser().view)) }
}

pub fn set_status(message: &str) {
    let browser = browser();
    unsafe { (browser.api.gtk_label_set_text)(browser.status, c(message).as_ptr()) }
}

pub fn evaluate(script: &str) {
    let browser = browser();
    let script = c(script);
    unsafe {
        if let Some(evaluate) = browser.api.evaluate {
            evaluate(browser.view, script.as_ptr(), -1, null(), null(), null_mut(), null_mut(), null_mut());
        } else if let Some(run) = browser.api.run {
            run(browser.view, script.as_ptr(), null_mut(), null_mut(), null_mut());
        }
    }
}

unsafe extern "C" fn on_destroy(_: Object, _: Object) {
    unsafe { (browser().api.gtk_main_quit)() }
}

unsafe extern "C" fn on_back(_: Object, _: Object) {
    unsafe { (browser().api.webkit_web_view_go_back)(browser().view) }
}

unsafe extern "C" fn on_home(_: Object, _: Object) {
    load(HOME);
}

unsafe extern "C" fn on_collect(_: Object, _: Object) {
    evaluate(PICKER);
}

unsafe extern "C" fn on_search(_: Object, _: Object) {
    let browser = browser();
    super::find(&unsafe { text((browser.api.gtk_entry_get_text)(browser.entry)) });
}

unsafe extern "C" fn on_load_changed(_: Object, event: c_int, _: Object) {
    const FINISHED: c_int = 3;
    if event == FINISHED {
        super::page_loaded();
    }
}

unsafe extern "C" fn on_decide_policy(_: Object, decision: Object, kind: c_int, _: Object) -> c_int {
    const NEW_WINDOW: c_int = 1;
    const RESPONSE: c_int = 2;
    let api = &browser().api;
    let url = unsafe {
        if kind == RESPONSE {
            text((api.webkit_uri_response_get_uri)((api.webkit_response_policy_decision_get_response)(
                decision,
            )))
        } else {
            let action = (api.webkit_navigation_policy_decision_get_navigation_action)(decision);
            text((api.webkit_uri_request_get_uri)((api.webkit_navigation_action_get_request)(action)))
        }
    };
    let handled = intercept(&url);
    if !handled && kind == NEW_WINDOW {
        load(&url);
    }
    if handled || kind == NEW_WINDOW {
        unsafe { (api.webkit_policy_decision_ignore)(decision) }
        return 1;
    }
    0
}

unsafe extern "C" fn on_download(_: Object, download: Object, _: Object) {
    let api = &browser().api;
    let url = unsafe { text((api.webkit_uri_request_get_uri)((api.webkit_download_get_request)(download))) };
    if intercept(&url) {
        unsafe { (api.webkit_download_cancel)(download) }
    }
}
