// Release builds open no console window on Windows. Debug builds keep it for messages.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod browser;
mod disk;
mod download;
mod job;
mod manifest;
mod settings;
mod state;
#[cfg(test)]
mod tests;
mod urls;

use std::process::ExitCode;

const HELP: &str = "\
FetchPkg: downloads and merges official PlayStation packages.

Usage: fetchpkg-gui [URL...]

  URL        Sony JSON manifest or PKG links to add to the queue
  --help     Show this help
  --version  Show the version";

fn main() -> ExitCode {
    #[cfg(windows)]
    attach_console();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("--help" | "-h") => println!("{HELP}"),
        Some("--version" | "-V") => println!("fetchpkg-gui {}", env!("CARGO_PKG_VERSION")),
        Some("--browser") => {
            let ignore_ssl = arguments.iter().any(|argument| argument == "--ignore-ssl");
            return ExitCode::from(browser::run(ignore_ssl) as u8);
        }
        _ => {
            init_tls();
            if let Err(error) = app::run(arguments) {
                let message = format!("Could not open the window: {error}");
                eprintln!("{message}");
                // Without a console, nobody would see the message.
                #[cfg(windows)]
                rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Error)
                    .set_title("FetchPkg")
                    .set_description(message)
                    .show();
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

/// Shows `--help` and errors in the terminal that started the program, if there is one.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: it takes no pointers. It fails harmlessly without a parent console.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Uses ring because, unlike aws-lc, it builds easily for old glibc versions.
#[allow(deprecated)] // Only marks the lack of post-quantum key exchange.
fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
