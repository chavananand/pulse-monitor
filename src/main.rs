//! Pulse Monitor entry point.
//!
//! Stage 1 establishes the decoupled module structure prior to UI and sensor implementation.

mod hardware;
mod monitoring;
mod platform;
mod settings;
mod ui;

fn main() {
    let _config = settings::AppConfig::default();
    let _snapshot = hardware::HardwareSnapshot::default();
}
