//! Pulse Monitor entry point.

#![windows_subsystem = "windows"]

mod hardware;
mod monitoring;
mod platform;
mod settings;
mod ui;

use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

fn main() {
    // With `windows_subsystem = "windows"` there is no console, and release builds
    // use `panic = "abort"`: without this hook a panic would exit silently.
    std::panic::set_hook(Box::new(|info| {
        show_fatal_error(&format!("Pulse Monitor stopped unexpectedly.\n\n{info}"));
    }));

    let config = settings::AppConfig::default();
    if let Err(err) = platform::window::run(config) {
        show_fatal_error(&format!(
            "Pulse Monitor could not start.\n\n{}\n(HRESULT 0x{:08X})",
            err.message(),
            err.code().0
        ));
        std::process::exit(1);
    }
}

fn show_fatal_error(text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("Pulse Monitor"),
            MB_OK | MB_ICONERROR,
        );
    }
}
