//! Reads the Windows app theme (light or dark) and accent color from the registry.
//!
//! Re-read on `WM_SETTINGCHANGE` / `WM_DWMCOLORIZATIONCOLORCHANGED`, so the widget follows
//! theme and accent changes live.

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{PCWSTR, w};

/// An sRGB color, 0-255 per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemTheme {
    /// Apps use the light theme ("Choose your default app mode: Light").
    pub light: bool,
    /// Accent shade suited to this theme: Windows' lighter variant on dark surfaces,
    /// its darker variant on light ones. `None` if unavailable.
    pub accent: Option<Rgb>,
}

impl SystemTheme {
    pub fn read() -> Self {
        let light = read_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
        )
        .is_some_and(|v| v != 0);

        let palette = read_binary::<32>(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
        );
        let accent = palette.map(|p| accent_for_theme(&p, light)).or_else(|| {
            read_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
                .map(rgb_from_abgr)
        });

        Self { light, accent }
    }
}

/// Picks the shade Windows itself uses for accents on this surface. `AccentPalette` holds
/// eight RGBA entries: Light3, Light2, Light1, Accent, Dark1, Dark2, Dark3, (complement).
pub fn accent_for_theme(palette: &[u8; 32], light: bool) -> Rgb {
    let index = if light { 4 } else { 1 }; // Dark1 on light, Light2 on dark
    let o = index * 4;
    Rgb(palette[o], palette[o + 1], palette[o + 2])
}

/// `HKCU\...\DWM\AccentColor` is stored as 0xAABBGGRR.
pub fn rgb_from_abgr(value: u32) -> Rgb {
    Rgb(
        (value & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        ((value >> 16) & 0xFF) as u8,
    )
}

/// Whether a color reads as warm (red, orange, yellow). A warm accent would blur the
/// meaning of the load scale, where calm must look unlike amber and coral.
pub fn is_warm_hue(color: Rgb) -> bool {
    let (r, g, b) = (color.0 as f32, color.1 as f32, color.2 as f32);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma < 24.0 {
        return false; // Greys have no meaningful hue.
    }
    let hue = if max == r {
        60.0 * (((g - b) / chroma).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / chroma + 2.0)
    } else {
        60.0 * ((r - g) / chroma + 4.0)
    };
    !(75.0..=320.0).contains(&hue)
}

fn read_dword(subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    query(subkey, value, (&raw mut data).cast(), &mut size).then_some(data)
}

fn read_binary<const N: usize>(subkey: PCWSTR, value: PCWSTR) -> Option<[u8; N]> {
    let mut data = [0u8; N];
    let mut size = N as u32;
    (query(subkey, value, data.as_mut_ptr(), &mut size) && size as usize == N).then_some(data)
}

fn query(subkey: PCWSTR, value: PCWSTR, data: *mut u8, size: &mut u32) -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, value, None, None, Some(data), Some(size)).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows' default blue palette, as stored on this machine.
    const DEFAULT_BLUE: [u8; 32] = [
        0x99, 0xEB, 0xFF, 0, 0x4C, 0xC2, 0xFF, 0, 0x00, 0x91, 0xF8, 0, 0x00, 0x78, 0xD4, 0, 0x00,
        0x67, 0xC0, 0, 0x00, 0x3E, 0x92, 0, 0x00, 0x1A, 0x68, 0, 0xF7, 0x63, 0x0C, 0,
    ];

    #[test]
    fn picks_light_shade_on_dark_and_dark_shade_on_light() {
        assert_eq!(
            accent_for_theme(&DEFAULT_BLUE, false),
            Rgb(0x4C, 0xC2, 0xFF)
        );
        assert_eq!(accent_for_theme(&DEFAULT_BLUE, true), Rgb(0x00, 0x67, 0xC0));
    }

    #[test]
    fn decodes_dwm_accent_color() {
        assert_eq!(rgb_from_abgr(0xFFD4_7800), Rgb(0x00, 0x78, 0xD4));
    }

    #[test]
    fn warm_accents_are_detected() {
        assert!(is_warm_hue(Rgb(0xF7, 0x63, 0x0C)), "orange");
        assert!(is_warm_hue(Rgb(0xE8, 0x11, 0x23)), "red");
        assert!(is_warm_hue(Rgb(0xFF, 0xB9, 0x00)), "gold");
        assert!(!is_warm_hue(Rgb(0x4C, 0xC2, 0xFF)), "blue");
        assert!(!is_warm_hue(Rgb(0x00, 0xB2, 0x94)), "teal");
        assert!(!is_warm_hue(Rgb(0x88, 0x17, 0x98)), "purple");
        assert!(!is_warm_hue(Rgb(0x7A, 0x7A, 0x7A)), "grey");
    }

    #[test]
    fn reads_this_machines_theme_without_failing() {
        let theme = SystemTheme::read();
        if let Some(accent) = theme.accent {
            assert_ne!(accent, Rgb(0, 0, 0), "accent decoded");
        }
    }
}
