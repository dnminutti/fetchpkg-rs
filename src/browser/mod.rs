//! Embedded PROSPEROPatches browser.
//!
//! It runs in a child process (`fetchpkg-gui --browser`), which keeps its event loop and any
//! crash away from the downloads. Selected links are written to standard output, one per line.

#[cfg(not(windows))]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

pub use platform::run;

use crate::urls;
use percent_encoding::percent_decode_str;
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    sync::Mutex,
};
use url::Url;

pub const HOME: &str = "https://www.prosperopatches.com/";
/// Exit status of the child process when the system has no usable web engine.
pub const UNAVAILABLE: i32 = 3;
const ADD_PREFIX: &str = "fetchpkg:add?";
const PICKER: &str = include_str!("../browser.js");
const TITLE: &str = "PROSPEROPatches browser";
const PLACEHOLDER: &str = "PPSA title ID or game name";
const HINT: &str = "Open a game and pick the JSON or SC link of an update.";

/// Name to type into the site once its home page has loaded.
static PENDING: Mutex<Option<String>> = Mutex::new(None);

pub fn spawn(ignore_ssl: bool) -> std::io::Result<Child> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--browser").stdin(Stdio::null()).stdout(Stdio::piped());
    if ignore_ssl {
        command.arg("--ignore-ssl");
    }
    // The DMA-BUF renderer shows a blank window with several GPU drivers, NVIDIA's above all.
    #[cfg(not(windows))]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        command.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    command.spawn()
}

/// Reports a link to the main window if it is a complete Sony package.
fn select(url: &Url) {
    if let Some(reason) = urls::rejection(url) {
        platform::set_status(reason);
        return;
    }
    let mut output = std::io::stdout().lock();
    if writeln!(output, "{url}").and_then(|()| output.flush()).is_err() {
        // The main window is gone.
        std::process::exit(0);
    }
    platform::set_status(&format!("Sent to the download queue: {}", urls::suggest_file_name(url)));
}

/// Handles package links and the private overlay URL. Returns whether `url` was one of them.
fn intercept(url: &str) -> bool {
    if let Some(list) = url.strip_prefix(ADD_PREFIX) {
        for item in list.split('&') {
            let item = percent_decode_str(item).decode_utf8_lossy();
            if let Ok(url) = Url::parse(&item)
                && urls::is_sony_package(&url)
            {
                select(&url);
            }
        }
        return true;
    }
    match Url::parse(url) {
        Ok(url) if urls::is_sony_package(&url) => {
            select(&url);
            true
        }
        _ => false,
    }
}

/// Opens the page of a title ID, or searches the site for a name.
fn find(query: &str) {
    let query = query.trim();
    if query.is_empty() {
        return;
    }
    if let Some(id) = title_id(query) {
        platform::load(&format!("{HOME}{id}"));
    } else if platform::current_url() == HOME {
        type_query(query);
    } else {
        *PENDING.lock().unwrap() = Some(query.to_owned());
        platform::load(HOME);
    }
}

fn page_loaded() {
    let query = PENDING.lock().unwrap().take();
    if let Some(query) = query {
        type_query(&query);
    }
}

/// Types the query into the site's own search box.
fn type_query(query: &str) {
    let query = serde_json::to_string(query).unwrap();
    platform::evaluate(&format!(
        r#"(() => {{
          const q = {query};
          const inputs = [...document.querySelectorAll('input')];
          const input = inputs.find(x => /title name|title id|search database/i.test(
              `${{x.placeholder || ''}} ${{x.getAttribute('aria-label') || ''}}`))
              || inputs.find(x => x.type === 'search') || inputs.find(x => x.type === 'text');
          if (!input) return;
          input.focus();
          input.value = q;
          for (const type of ['input', 'change']) input.dispatchEvent(new Event(type, {{ bubbles: true }}));
          for (const type of ['keydown', 'keyup']) input.dispatchEvent(new KeyboardEvent(type, {{
            key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }}));
        }})();"#
    ));
}

/// Finds a `PPSAxxxxx` title ID in the query.
fn title_id(query: &str) -> Option<String> {
    query.split(|c: char| !c.is_ascii_alphanumeric()).map(str::to_ascii_uppercase).find(|word| {
        word.strip_prefix("PPSA").is_some_and(|id| id.len() == 5 && id.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[test]
fn finds_title_ids() {
    assert_eq!(title_id("ppsa01234").as_deref(), Some("PPSA01234"));
    assert_eq!(title_id("game (PPSA01234)").as_deref(), Some("PPSA01234"));
    assert_eq!(title_id("PPSA0123"), None);
    assert_eq!(title_id("Astro"), None);
}
