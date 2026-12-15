//! Windows startup integration via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use std::path::Path;

use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{HSTRING, w};

use crate::platform::install;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "PulseMonitor";
const STARTUP_TASK_ID: &str = "PulseMonitorStartup";

pub fn format_run_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

/// Whether a registered startup command launches `exe` (paths compare case-insensitively,
/// as Windows paths do).
pub fn command_matches(registered: &str, exe: &Path) -> bool {
    registered
        .trim()
        .eq_ignore_ascii_case(&format_run_command(exe))
}

/// True only when the startup entry launches this executable. An entry left behind by
/// another build or an old install location does not count, so the menu shows it as
/// off and toggling it on re-registers the current exe.
pub fn is_enabled() -> bool {
    if install::is_packaged() {
        return is_packaged_startup_enabled();
    }
    let (Some(registered), Ok(exe)) = (registered_command(), std::env::current_exe()) else {
        return false;
    };
    command_matches(&registered, &exe)
}

/// The command stored in the Run key, if any.
fn registered_command() -> Option<String> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_SUBKEY),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }

        let mut size_bytes = 0u32;
        let mut command = None;
        if RegQueryValueExW(
            hkey,
            w!("PulseMonitor"),
            None,
            None,
            None,
            Some(&mut size_bytes),
        )
        .is_ok()
            && size_bytes >= 2
        {
            let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
            if RegQueryValueExW(
                hkey,
                w!("PulseMonitor"),
                None,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size_bytes),
            )
            .is_ok()
            {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                command = Some(String::from_utf16_lossy(&buf[..len]));
            }
        }
        let _ = RegCloseKey(hkey);
        command
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if install::is_packaged() {
        return set_packaged_startup_enabled(enabled);
    }
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_SUBKEY),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("Failed to open Run key: {e}"))?;

        let result = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Failed to locate executable path: {e}"))?;
            let cmd = format_run_command(&exe);
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
            RegSetValueExW(
                hkey,
                &HSTRING::from(VALUE_NAME),
                Some(0),
                REG_SZ,
                Some(bytes),
            )
            .ok()
            .map_err(|e| format!("Failed to set startup entry: {e}"))
        } else {
            let err = RegDeleteValueW(hkey, &HSTRING::from(VALUE_NAME));
            // ERROR_FILE_NOT_FOUND (2) means already removed.
            if err.is_ok() || err.0 == 2 {
                Ok(())
            } else {
                Err(format!("Failed to remove startup entry: {err:?}"))
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn enter() -> Option<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn is_packaged_startup_enabled() -> bool {
    let Some(_com) = ComGuard::enter() else {
        return false;
    };
    let Ok(op) = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID)) else {
        return false;
    };
    let Ok(task) = op.join() else {
        return false;
    };
    matches!(
        task.State(),
        Ok(StartupTaskState::Enabled) | Ok(StartupTaskState::EnabledByPolicy)
    )
}

fn set_packaged_startup_enabled(enabled: bool) -> Result<(), String> {
    let _com = ComGuard::enter().ok_or_else(|| "Failed to initialize COM".to_string())?;
    let task = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID))
        .map_err(|e| format!("Failed to query StartupTask: {e}"))?
        .join()
        .map_err(|e| format!("Failed to load StartupTask: {e}"))?;

    if enabled {
        let state = task
            .RequestEnableAsync()
            .map_err(|e| format!("Failed to request startup permission: {e}"))?
            .join()
            .map_err(|e| format!("Failed to enable startup task: {e}"))?;
        if matches!(
            state,
            StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy
        ) {
            Ok(())
        } else {
            Err(format!("Startup task disabled ({state:?})"))
        }
    } else {
        task.Disable()
            .map_err(|e| format!("Failed to disable startup task: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn run_command_quotes_executable_path() {
        let p = PathBuf::from(r"C:\Program Files\Pulse Monitor\pulse-monitor.exe");
        assert_eq!(
            format_run_command(&p),
            r#""C:\Program Files\Pulse Monitor\pulse-monitor.exe""#
        );
    }

    #[test]
    fn registered_command_must_point_at_this_exe() {
        let exe = PathBuf::from(r"D:\pulse-monitor\target\release\pulse-monitor.exe");
        assert!(command_matches(
            r#""D:\pulse-monitor\target\release\pulse-monitor.exe""#,
            &exe
        ));
        assert!(
            command_matches(
                r#""d:\PULSE-MONITOR\target\release\pulse-monitor.exe" "#,
                &exe
            ),
            "case and trailing space do not matter"
        );
        assert!(
            !command_matches(r#""D:\pulse-monitor\target\debug\pulse-monitor.exe""#, &exe),
            "an entry for another build is not ours"
        );
    }
}
