//! Win32 window with Microsoft Edge WebView2.

use super::{HINT, HOME, PICKER, PLACEHOLDER, TITLE, UNAVAILABLE, find, intercept, page_loaded};
use std::{
    cell::OnceCell,
    ffi::c_void,
    mem::zeroed,
    num::NonZeroIsize,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{COLOR_BTNFACE, CreateFontIndirectW, HFONT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::EM_SETCUEBANNER, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
    raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle},
};

// 1 and 2 are taken: dialogs send them for Enter and Escape.
const BACK: usize = 101;
const GO_HOME: usize = 102;
const SEARCH: usize = 103;
const COLLECT: usize = 104;
const BUTTONS: [(usize, &str, i32); 4] = [
    (BACK, "Back", 70),
    (GO_HOME, "Home", 70),
    (SEARCH, "Search", 80),
    (COLLECT, "Find download links", 150),
];

struct Ui {
    window: HWND,
    entry: HWND,
    status: HWND,
    buttons: [HWND; 4],
}

// Everything runs on the thread that owns the window.
thread_local! {
    static UI: OnceCell<Ui> = const { OnceCell::new() };
    static VIEW: OnceCell<WebView> = const { OnceCell::new() };
}

fn with_view(action: impl FnOnce(&WebView) -> wry::Result<()>) {
    VIEW.with(|view| {
        if let Some(Err(error)) = view.get().map(action) {
            eprintln!("WebView2: {error}");
        }
    });
}

pub fn load(url: &str) {
    with_view(|view| view.load_url(url));
}

pub fn evaluate(script: &str) {
    with_view(|view| view.evaluate_script(script));
}

pub fn current_url() -> String {
    VIEW.with(|view| view.get().and_then(|view| view.url().ok())).unwrap_or_default()
}

pub fn set_status(message: &str) {
    UI.with(|ui| {
        if let Some(ui) = ui.get() {
            // SAFETY: the text outlives the call, which copies it.
            unsafe { SetWindowTextW(ui.status, wide(message).as_ptr()) };
        }
    });
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Parent(HWND);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let window = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        // SAFETY: the window lives until the message loop ends.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(window))) })
    }
}

/// Runs the browser window. Returns the process exit status.
pub fn run(ignore_ssl: bool) -> i32 {
    // SAFETY: plain Win32 calls with valid, NUL-terminated strings and handles owned by this thread.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let window = create_window();
        if window.is_null() {
            eprintln!("The browser window could not be created: {}", std::io::Error::last_os_error());
            return UNAVAILABLE;
        }
        let view = match create_view(window, ignore_ssl) {
            Ok(view) => view,
            Err(error) => {
                eprintln!("WebView2 is not available: {error}");
                return UNAVAILABLE;
            }
        };
        VIEW.with(|cell| cell.set(view).ok());
        layout();
        ShowWindow(window, SW_SHOWNORMAL);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            let entry = UI.with(|ui| ui.get().map(|ui| ui.entry));
            if message.message == WM_KEYDOWN
                && message.wParam == VK_RETURN as usize
                && Some(message.hwnd) == entry
            {
                command(SEARCH);
                continue;
            }
            // Handles Tab between the controls.
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    0
}

unsafe fn create_window() -> HWND {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide("FetchPkgBrowser");
        let icon = LoadIconW(instance, std::ptr::without_provenance(1)); // The resource that winresource creates.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as *mut c_void,
            lpszClassName: class.as_ptr(),
            ..zeroed()
        });
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(TITLE).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            850,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return window;
        }
        let child = |class: &str, text: &str, style: u32, border: u32, id: usize| {
            CreateWindowExW(
                border,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                window,
                id as *mut c_void,
                instance,
                null(),
            )
        };
        // Creation order is also the Tab order.
        let [back, home, search, collect] = BUTTONS;
        let button = |(id, text, _): (usize, &str, i32)| child("BUTTON", text, WS_TABSTOP, 0, id);
        let (back, home) = (button(back), button(home));
        let entry = child("EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, 0);
        let (search, collect) = (button(search), button(collect));
        const SS_CENTER_ENDELLIPSIS: u32 = 0x1 | 0x4000;
        let status = child("STATIC", HINT, SS_CENTER_ENDELLIPSIS, 0, 0);
        SendMessageW(entry, EM_SETCUEBANNER, 1, wide(PLACEHOLDER).as_ptr() as LPARAM);
        UI.with(|ui| ui.set(Ui { window, entry, status, buttons: [back, home, search, collect] }).ok());

        let dpi = GetDpiForWindow(window) as i32;
        SetWindowPos(window, null_mut(), 0, 0, scale(1280, dpi), scale(850, dpi), SWP_NOMOVE | SWP_NOZORDER);
        set_font();
        window
    }
}

fn create_view(window: HWND, ignore_ssl: bool) -> wry::Result<WebView> {
    // The arguments apply to every process that shares the folder, so each mode has its own one.
    let folder = if ignore_ssl { "browser-unsafe" } else { "browser" };
    let folder = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("fetchpkg-gui").join(folder);
    let mut arguments = String::from("--disable-features=msWebOOUI,msPdfOOUI");
    if ignore_ssl {
        arguments.push_str(" --ignore-certificate-errors");
    }
    WebViewBuilder::new_with_web_context(&mut WebContext::new(Some(folder)))
        .with_additional_browser_args(arguments)
        .with_url(HOME)
        .with_navigation_handler(|url| !intercept(&url))
        .with_new_window_req_handler(|url, _| {
            if !intercept(&url) {
                load(&url);
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|url, _| {
            if !intercept(&url) {
                set_status("Only Sony packages can be downloaded here.");
            }
            false
        })
        .with_ipc_handler(|request| {
            intercept(request.body());
        })
        .with_on_page_load_handler(|event, _| {
            if matches!(event, PageLoadEvent::Finished) {
                page_loaded();
            }
        })
        .build_as_child(&Parent(window))
}

fn command(id: usize) {
    match id {
        BACK => evaluate("history.back()"),
        GO_HOME => load(HOME),
        SEARCH => {
            let entry = UI.with(|ui| ui.get().map(|ui| ui.entry)).unwrap_or_default();
            let mut buffer = [0; 512];
            // SAFETY: the length matches the buffer.
            let length = unsafe { GetWindowTextW(entry, buffer.as_mut_ptr(), buffer.len() as i32) };
            find(&String::from_utf16_lossy(&buffer[..length as usize]));
        }
        COLLECT => evaluate(PICKER),
        _ => {}
    }
}

fn scale(size: i32, dpi: i32) -> i32 {
    size * dpi / 96
}

/// Uses the system's interface font at the size of the current monitor.
fn set_font() {
    UI.with(|ui| {
        let Some(ui) = ui.get() else { return };
        // SAFETY: the structure is the one this query fills, and the controls belong to this thread.
        // The font is not freed on a monitor change because the controls may still be using it.
        unsafe {
            let mut metrics: NONCLIENTMETRICSW = zeroed();
            metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&raw mut metrics).cast(),
                0,
                GetDpiForWindow(ui.window),
            );
            let font: HFONT = CreateFontIndirectW(&metrics.lfMessageFont);
            for control in ui.buttons.into_iter().chain([ui.entry, ui.status]) {
                SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
            }
        }
    });
}

/// Places the toolbar at the top, the status at the bottom and the page in between.
fn layout() {
    UI.with(|ui| {
        let Some(ui) = ui.get() else { return };
        let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: `area` is valid and the controls belong to this thread.
        let dpi = unsafe {
            GetClientRect(ui.window, &mut area);
            GetDpiForWindow(ui.window) as i32
        };
        let px = |size| scale(size, dpi);
        let (gap, height) = (px(6), px(28));
        let place = |control, x, y, width: i32, height| {
            // SAFETY: as above.
            unsafe { MoveWindow(control, x, y, width.max(0), height, 1) };
        };
        let widths = BUTTONS.map(|(_, _, width)| px(width));
        let mut x = gap;
        for index in [0, 1] {
            place(ui.buttons[index], x, gap, widths[index], height);
            x += widths[index] + gap;
        }
        let right = area.right - widths[2] - widths[3] - 2 * gap;
        place(ui.entry, x, gap, right - gap - x, height);
        place(ui.buttons[2], right, gap, widths[2], height);
        place(ui.buttons[3], right + widths[2] + gap, gap, widths[3], height);

        let (top, bottom) = (height + 2 * gap, px(24));
        place(ui.status, gap, area.bottom - bottom + px(3), area.right - 2 * gap, bottom - px(3));
        let size = PhysicalSize::new(area.right.max(1), (area.bottom - top - bottom).max(1));
        with_view(|view| {
            view.set_bounds(Rect { position: PhysicalPosition::new(0, top).into(), size: size.into() })
        });
    });
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_SIZE => layout(),
        // Only button clicks carry these identifiers with a zero notification code.
        WM_COMMAND if wparam >> 16 == 0 => command(wparam & 0xFFFF),
        WM_DPICHANGED => {
            // SAFETY: the system passes the suggested rectangle in `lparam`.
            unsafe {
                let area = &*(lparam as *const RECT);
                let (width, height) = (area.right - area.left, area.bottom - area.top);
                SetWindowPos(window, null_mut(), area.left, area.top, width, height, SWP_NOZORDER);
            }
            set_font();
            layout();
        }
        // SAFETY: ends the message loop of this thread.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        // SAFETY: forwards the arguments unchanged.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}
