//! Install and update on launch, plus single-instance protection.
//!
//! The widget is installed to `%LOCALAPPDATA%\Programs\PulseMonitor`. Starting a release
//! build from anywhere else acts as its installer: it offers to install, or to update the
//! installed copy when it differs, then hands over to the installed copy. The installed
//! copy refuses to start a second instance. Debug builds skip all of this so development
//! runs never touch the installed widget.

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, GetLastError,
    HANDLE, HWND,
};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, OpenProcess, PROCESS_SYNCHRONIZE, SYNCHRONIZATION_SYNCHRONIZE,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IDYES, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW, PostMessageW, WM_CLOSE,
};
use windows::core::{HSTRING, PCWSTR, w};

/// One widget per user session.
const INSTANCE_MUTEX: PCWSTR = w!("Local\\PulseMonitor.Instance");
const WINDOW_CLASS: PCWSTR = w!("PulseMonitorWidgetClass");
const TITLE: PCWSTR = w!("Pulse Monitor");

/// What a launch should do, decided from where it runs and what is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Run the widget from this exe.
    RunHere,
    /// The installed widget is already running; do nothing.
    AlreadyRunning,
    /// Nothing is installed: offer to install this exe.
    OfferInstall,
    /// The installed copy differs from this exe: offer to update it.
    OfferUpdate,
    /// The installed copy is identical: start it if needed, otherwise say so.
    UpToDate { running: bool },
}

pub fn plan(is_installed_copy: bool, installed: Option<bool>, running: bool) -> Plan {
    // `installed`: None = nothing installed, Some(same) = installed, identical or not.
    match (is_installed_copy, installed) {
        (true, _) if running => Plan::AlreadyRunning,
        (true, _) => Plan::RunHere,
        (false, None) => Plan::OfferInstall,
        (false, Some(false)) => Plan::OfferUpdate,
        (false, Some(true)) => Plan::UpToDate { running },
    }
}

pub fn installed_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|dir| {
            PathBuf::from(dir)
                .join("Programs")
                .join("PulseMonitor")
                .join("pulse-monitor.exe")
        })
}

/// Windows paths compare case-insensitively.
pub fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

/// True when running inside a packaged MSIX/Microsoft Store container.
pub fn is_packaged() -> bool {
    unsafe {
        let mut len = 0u32;
        let err = GetCurrentPackageFullName(&mut len, None);
        err == ERROR_INSUFFICIENT_BUFFER || err == ERROR_SUCCESS
    }
}

/// Handles install/update on launch. Returns `true` when this process should go on to
/// run the widget, `false` when it should exit.
pub fn handle_launch() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    if is_packaged() {
        return !instance_running();
    }
    let (Ok(current), Some(installed)) = (std::env::current_exe(), installed_path()) else {
        return true;
    };
    let installed_state = installed
        .exists()
        .then(|| files_identical(&current, &installed));
    let running = instance_running();

    match plan(same_path(&current, &installed), installed_state, running) {
        Plan::RunHere => true,
        Plan::AlreadyRunning => false,
        Plan::OfferInstall => {
            let text = format!(
                "Install Pulse Monitor?\n\nIt will be copied to\n{}\nand run from there. \
                 Choose No to run it from its current folder instead.",
                installed
                    .parent()
                    .map(Path::display)
                    .map(|d| d.to_string())
                    .unwrap_or_default()
            );
            if !ask(&text) {
                return true;
            }
            finish(install_and_start(&current, &installed))
        }
        Plan::OfferUpdate => {
            if !ask(
                "Update the installed Pulse Monitor to this version?\n\nThe widget will close and restart with your settings kept.",
            ) {
                return false;
            }
            finish(install_and_start(&current, &installed))
        }
        Plan::UpToDate { running: true } => {
            message(
                "Pulse Monitor is already installed, up to date and running.",
                MB_ICONINFORMATION,
            );
            false
        }
        Plan::UpToDate { running: false } => finish(start(&installed)),
    }
}

/// Claims the single-instance mutex for this widget. `None` means another widget is
/// already running and this process should exit. Keep the handle alive while running.
pub fn claim_single_instance() -> Option<InstanceGuard> {
    if cfg!(debug_assertions) {
        return Some(InstanceGuard(HANDLE::default()));
    }
    unsafe {
        let handle = CreateMutexW(None, false, INSTANCE_MUTEX).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(InstanceGuard(handle))
    }
}

/// Holds the single-instance mutex; released when dropped (process exit).
pub struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn instance_running() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE_MUTEX) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

fn files_identical(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Closes any running widget, copies this exe over the installed one and starts it.
fn install_and_start(current: &Path, installed: &Path) -> Result<(), String> {
    close_running_widgets(Duration::from_secs(5))?;
    if let Some(dir) = installed.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    // The old exe can stay locked for a moment after its process exits.
    let mut last_error = String::new();
    for _ in 0..10 {
        match std::fs::copy(current, installed) {
            Ok(_) => {
                if !files_identical(current, installed) {
                    return Err("The installed copy does not match after copying.".into());
                }
                return start(installed);
            }
            Err(e) => {
                last_error = e.to_string();
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
    Err(format!(
        "Could not replace {}: {last_error}",
        installed.display()
    ))
}

fn start(exe: &Path) -> Result<(), String> {
    std::process::Command::new(exe)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start {}: {e}", exe.display()))
}

/// Asks every widget window to close (its normal Exit path, so settings are saved) and
/// waits for those processes to end.
fn close_running_widgets(timeout: Duration) -> Result<(), String> {
    let mut pids = Vec::new();
    unsafe {
        let mut hwnd = HWND::default();
        while let Ok(next) = FindWindowExW(None, Some(hwnd), WINDOW_CLASS, PCWSTR::null()) {
            hwnd = next;
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != std::process::id() {
                pids.push(pid);
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default());
            }
        }
        for pid in pids {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let waited = WaitForSingleObject(process, timeout.as_millis() as u32);
                let _ = CloseHandle(process);
                if waited.0 != 0 {
                    return Err(
                        "The running widget did not close. Exit it from its menu and try again."
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Reports a failed install/update; always ends this process.
fn finish(result: Result<(), String>) -> bool {
    if let Err(err) = result {
        message(
            &format!("Pulse Monitor could not be installed.\n\n{err}"),
            MB_ICONERROR,
        );
    }
    false
}

fn ask(text: &str) -> bool {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            TITLE,
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}

fn message(text: &str, icon: MESSAGEBOX_STYLE) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), TITLE, MB_OK | icon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_copy_runs_once() {
        assert_eq!(plan(true, Some(true), false), Plan::RunHere);
        assert_eq!(plan(true, Some(true), true), Plan::AlreadyRunning);
    }

    #[test]
    fn unpackaged_test_binary_reports_not_packaged() {
        assert!(!is_packaged());
    }

    #[test]
    fn another_copy_installs_updates_or_hands_over() {
        assert_eq!(plan(false, None, false), Plan::OfferInstall);
        assert_eq!(plan(false, Some(false), true), Plan::OfferUpdate);
        assert_eq!(plan(false, Some(false), false), Plan::OfferUpdate);
        assert_eq!(
            plan(false, Some(true), true),
            Plan::UpToDate { running: true }
        );
        assert_eq!(
            plan(false, Some(true), false),
            Plan::UpToDate { running: false }
        );
    }

    #[test]
    fn paths_compare_case_insensitively() {
        assert!(same_path(
            Path::new(r"C:\Users\A\AppData\Local\Programs\PulseMonitor\pulse-monitor.exe"),
            Path::new(r"c:\users\a\appdata\local\programs\pulsemonitor\PULSE-MONITOR.EXE"),
        ));
        assert!(!same_path(
            Path::new(r"D:\pulse-monitor\target\release\pulse-monitor.exe"),
            Path::new(r"C:\Users\A\AppData\Local\Programs\PulseMonitor\pulse-monitor.exe"),
        ));
    }

    #[test]
    fn install_location_is_under_local_app_data() {
        let path = installed_path().expect("LOCALAPPDATA is set on Windows");
        assert!(path.ends_with(r"Programs\PulseMonitor\pulse-monitor.exe"));
    }
}
