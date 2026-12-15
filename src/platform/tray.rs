//! Native Win32 system tray icon (`Shell_NotifyIconW`) with an anti-aliased icon
//! rendered at the taskbar's DPI.

use std::mem::size_of;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, SM_CXSMICON,
};

const TRAY_ICON_ID: u32 = 1;

pub struct TrayIcon {
    hwnd: HWND,
    callback_msg: u32,
    hicon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, callback_msg: u32, tooltip: &str) -> Self {
        let hicon = create_pulse_tray_icon().unwrap_or_default();
        let mut tray = Self {
            hwnd,
            callback_msg,
            hicon,
            added: false,
        };
        tray.add(tooltip);
        tray
    }

    pub fn add(&mut self, tooltip: &str) {
        let nid = self.build_nid(tooltip, NIF_MESSAGE | NIF_ICON | NIF_TIP);
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.added {
            return;
        }
        let nid = self.build_nid(tooltip, NIF_TIP);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn build_nid(
        &self,
        tooltip: &str,
        flags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS,
    ) -> NOTIFYICONDATAW {
        let mut sz_tip = [0u16; 128];
        for (slot, ch) in sz_tip.iter_mut().take(127).zip(tooltip.encode_utf16()) {
            *slot = ch;
        }
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: flags,
            uCallbackMessage: self.callback_msg,
            hIcon: self.hicon,
            szTip: sz_tip,
            ..Default::default()
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let nid = self.build_nid("", windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS(0));
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

/// Tray icon size for the taskbar's DPI (16 px at 100%, 20 px at 125%, 24 px at 150%).
fn tray_icon_size() -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.clamp(16, 64)
}

/// Straight-alpha ARGB pixels (row-major, top-down) for the tray badge: a dark slate
/// disc with a subtle rim and a mint "live" dot, anti-aliased at any size.
fn render_badge(size: i32) -> Vec<u32> {
    // Layers from back to front: (radius as a fraction of size, ARGB color).
    const LAYERS: [(f32, u32); 3] = [
        (0.45, 0xB8_5A_62_75),   // rim (#5A6275)
        (0.3875, 0xEE_14_16_1D), // dark glass badge (#14161D)
        (0.194, 0xFF_34_D3_99),  // mint live dot (#34D399)
    ];
    let s = size as f32;
    let center = (s - 1.0) / 2.0;
    let mut pixels = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let dist = ((x as f32 - center).powi(2) + (y as f32 - center).powi(2)).sqrt();
            // Composite in premultiplied space, then convert back to straight alpha.
            let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for (radius_frac, argb) in LAYERS {
                // Pixel coverage of the disc edge: 1 inside, 0 outside, linear across 1 px.
                let coverage = (radius_frac * s - dist + 0.5).clamp(0.0, 1.0);
                if coverage <= 0.0 {
                    continue;
                }
                let src_a = ((argb >> 24) & 0xFF) as f32 / 255.0 * coverage;
                let channel = |shift: u32| ((argb >> shift) & 0xFF) as f32 / 255.0;
                r = channel(16) * src_a + r * (1.0 - src_a);
                g = channel(8) * src_a + g * (1.0 - src_a);
                b = channel(0) * src_a + b * (1.0 - src_a);
                a = src_a + a * (1.0 - src_a);
            }
            let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            let pixel = if a > 0.0 {
                (to_byte(a) << 24) | (to_byte(r / a) << 16) | (to_byte(g / a) << 8) | to_byte(b / a)
            } else {
                0
            };
            pixels.push(pixel);
        }
    }
    pixels
}

/// Builds the tray `HICON` at the taskbar's DPI.
fn create_pulse_tray_icon() -> Option<HICON> {
    let size = tray_icon_size();
    let badge = render_badge(size);
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        let hdc = CreateCompatibleDC(None);
        let hbm_color: HBITMAP =
            CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let _ = DeleteDC(hdc);

        if bits.is_null() {
            let _ = DeleteObject(hbm_color.into());
            return None;
        }
        core::slice::from_raw_parts_mut(bits.cast::<u32>(), badge.len()).copy_from_slice(&badge);

        // 1-bpp AND mask, rows padded to 16 bits. All zero: the color alpha decides.
        let mask_row_bytes = ((size + 15) / 16 * 2) as usize;
        let mask_bytes = vec![0u8; mask_row_bytes * size as usize];
        let hbm_mask = CreateBitmap(size, size, 1, 1, Some(mask_bytes.as_ptr().cast()));

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&icon_info).ok();

        let _ = DeleteObject(hbm_color.into());
        if !hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_mask.into());
        }
        hicon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(p: u32) -> u32 {
        p >> 24
    }

    #[test]
    fn badge_has_opaque_mint_center_and_clear_corners() {
        for size in [16, 20, 24, 32] {
            let px = render_badge(size);
            assert_eq!(px.len(), (size * size) as usize);
            let center = px[((size / 2) * size + size / 2) as usize];
            assert_eq!(center, 0xFF_34_D3_99, "size {size}: center is the mint dot");
            assert_eq!(alpha(px[0]), 0, "size {size}: corners are transparent");
        }
    }

    #[test]
    fn badge_edge_is_anti_aliased() {
        let px = render_badge(20);
        let partial = px.iter().filter(|&&p| (1..255).contains(&alpha(p))).count();
        assert!(partial > 8, "expected soft edge pixels, got {partial}");
    }
}
