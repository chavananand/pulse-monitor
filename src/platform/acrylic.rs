//! Windows 11 DWM Acrylic backdrop setup with graceful dark-translucent fallback.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmIsCompositionEnabled, DwmSetWindowAttribute,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::core::w;

/// Applies native Windows 11 rounded corners, light or dark mode, and Acrylic backdrop when
/// supported. `dark` picks the dark acrylic material (matching the Windows app theme).
/// Returns `true` if system Acrylic is active, or `false` to use the opaque-tinted glass fallback.
pub fn configure_backdrop(hwnd: HWND, dark: bool) -> bool {
    unsafe {
        if !DwmIsCompositionEnabled()
            .map(|b| b.as_bool())
            .unwrap_or(false)
        {
            return false;
        }

        // Extend frame across entire client area so DirectComposition alpha blends cleanly.
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        if DwmExtendFrameIntoClientArea(hwnd, &margins).is_err() {
            return false;
        }

        let dark_mode: i32 = dark.into();
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_mode).cast(),
            std::mem::size_of::<i32>() as u32,
        );

        let corner_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner_pref).cast(),
            std::mem::size_of_val(&corner_pref) as u32,
        );

        if !is_os_transparency_enabled() {
            return false;
        }

        let backdrop = DWMSBT_TRANSIENTWINDOW;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_ok()
    }
}

/// Checks Windows Personalization "Transparency effects" setting.
fn is_os_transparency_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            Some(0),
            KEY_READ,
            &mut hkey,
        );
        if status.is_err() {
            return true;
        }

        let mut value: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut reg_type = REG_DWORD;
        let q_status = RegQueryValueExW(
            hkey,
            w!("EnableTransparency"),
            None,
            Some(&mut reg_type),
            Some((&raw mut value).cast()),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);

        if q_status.is_err() {
            return true;
        }
        value != 0
    }
}
