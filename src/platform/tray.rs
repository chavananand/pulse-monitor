//! Native Win32 system tray icon (`Shell_NotifyIconW`) with programmatic vector-rasterized icon.

use std::mem::size_of;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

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

/// Renders a crisp 16x16 dark rounded badge with a mint pulse center dot as an ARGB `HICON`.
fn create_pulse_tray_icon() -> Option<HICON> {
    const SIZE: i32 = 16;
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE, // top-down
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

        let pixels = core::slice::from_raw_parts_mut(bits.cast::<u32>(), (SIZE * SIZE) as usize);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 - 7.5;
                let dy = y as f32 - 7.5;
                let dist = (dx * dx + dy * dy).sqrt();
                let color = if dist <= 3.1 {
                    // Soft mint core (#34D399)
                    0xFF_34_D3_99
                } else if dist <= 6.2 {
                    // Dark slate glass badge (#14161D)
                    0xEE_14_16_1D
                } else if dist <= 7.2 {
                    // Subtle rim (#5A6275)
                    0xB8_5A_62_75
                } else {
                    0x00_00_00_00
                };
                pixels[(y * SIZE + x) as usize] = color;
            }
        }

        let mask_bytes = [0u8; (SIZE * SIZE / 8) as usize];
        let hbm_mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr().cast()));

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
