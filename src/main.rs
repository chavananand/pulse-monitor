//! Pulse Monitor entry point.

#![windows_subsystem = "windows"]

mod hardware;
mod monitoring;
mod platform;
mod settings;
mod ui;

fn main() {
    let config = settings::AppConfig::default();
    if let Err(err) = platform::window::run(config) {
        let _ = err;
    }
}
