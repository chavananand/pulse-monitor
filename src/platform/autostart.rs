//! Windows startup integration via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use std::path::Path;

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{HSTRING, w};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "PulseMonitor";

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
