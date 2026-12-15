//! Pulse Monitor entry point.

#![windows_subsystem = "windows"]

mod hardware;
mod monitoring;
mod platform;
mod settings;
mod ui;

use std::time::{Duration, Instant};

use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

fn main() {
    // With `windows_subsystem = "windows"` there is no console, and release builds
    // use `panic = "abort"`: without this hook a panic would exit silently.
    std::panic::set_hook(Box::new(|info| {
        show_fatal_error(&format!("Pulse Monitor stopped unexpectedly.\n\n{info}"));
    }));

    // Started from outside the install folder: offer to install or update, then hand
    // over to the installed copy. Debug builds skip this.
    if !platform::install::handle_launch() {
        return;
    }
    // One widget per session: a second launch of the installed copy just exits.
    let Some(_instance) = platform::install::claim_single_instance() else {
        return;
    };

    // Restarts beyond this many per minute mean something is wrong: stop, don't spin.
    const MAX_RESTARTS_PER_MINUTE: usize = 5;
    let mut restarts: Vec<Instant> = Vec::new();

    loop {
        // Reload each time so a restart keeps position and settings saved since launch.
        let config = settings::AppConfig::load();
        match platform::window::run(config) {
            Ok(platform::window::RunExit::UserExit) => break,
            Ok(platform::window::RunExit::ShellRestarted) => {
                // Explorer restarted and took the desktop-owned widget with it.
                let now = Instant::now();
                restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
                restarts.push(now);
                if restarts.len() > MAX_RESTARTS_PER_MINUTE {
                    break;
                }
                platform::window::wait_for_shell(Duration::from_secs(30));
            }
            Err(err) => {
                show_fatal_error(&format!(
                    "Pulse Monitor could not start.\n\n{}\n(HRESULT 0x{:08X})",
                    err.message(),
                    err.code().0
                ));
                std::process::exit(1);
            }
        }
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
