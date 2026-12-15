//! Small modal prompt for the weather city: a label, a text box, OK and Cancel.
//! Win32 has no stock text-input dialog, so this builds one from standard controls.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetMonitorInfoW, HFONT, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, GetMessageW, GetWindowTextLengthW, GetWindowTextW, IDC_ARROW,
    IsDialogMessageW, IsWindow, LoadCursorW, MSG, RegisterClassExW, SW_SHOW, SendMessageW,
    SetForegroundWindow, ShowWindow, TranslateMessage, WM_CLOSE, WM_COMMAND, WM_SETFONT,
    WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_POPUP,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

const ID_EDIT: usize = 100;
const ID_OK: usize = 1; // IDOK: Enter activates it through IsDialogMessage
const ID_CANCEL: usize = 2; // IDCANCEL: Esc

thread_local! {
    /// Outcome of the open prompt: `Some(text)` on OK.
    static RESULT: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
}

/// Shows the prompt near `owner` and returns the entered text, or `None` on Cancel.
/// Runs its own message loop; `owner` is disabled meanwhile, as with any modal dialog.
pub fn prompt_city(owner: HWND, current: &str) -> Option<String> {
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;
        let class = w!("PulseMonitorCityPrompt");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(prompt_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH((15 + 1) as *mut _), // COLOR_BTNFACE
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc); // Fails harmlessly if already registered.

        let scale = GetDpiForWindow(owner).max(96) as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        let (w, h) = (px(340.0), px(150.0));

        // Center on the widget's monitor.
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
            &mut info,
        );
        let work: RECT = info.rcWork;
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;

        let dialog = CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            class,
            w!("Weather city"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(hinstance.into()),
            None,
        )
        .ok()?;

        let font: HFONT = CreateFontW(
            -px(12.0),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::FONT_CHARSET(1),
            windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
            windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
            windows::Win32::Graphics::Gdi::FONT_QUALITY(5), // ClearType
            0,
            w!("Segoe UI"),
        );
        let child = |class: PCWSTR,
                     text: &str,
                     style: u32,
                     id: usize,
                     bx: f32,
                     by: f32,
                     bw: f32,
                     bh: f32| {
            let hwnd = CreateWindowExW(
                Default::default(),
                class,
                &HSTRING::from(text),
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | style,
                ),
                px(bx),
                px(by),
                px(bw),
                px(bh),
                Some(dialog),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
                Some(hinstance.into()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            hwnd
        };
        child(
            w!("STATIC"),
            "City for weather (leave empty to turn weather off):",
            0,
            0,
            14.0,
            12.0,
            312.0,
            20.0,
        );
        let edit = child(
            w!("EDIT"),
            current,
            WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
            ID_EDIT,
            14.0,
            36.0,
            306.0,
            24.0,
        );
        child(
            w!("BUTTON"),
            "OK",
            WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
            ID_OK,
            152.0,
            74.0,
            80.0,
            26.0,
        );
        child(
            w!("BUTTON"),
            "Cancel",
            WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
            ID_CANCEL,
            240.0,
            74.0,
            80.0,
            26.0,
        );

        RESULT.with(|r| *r.borrow_mut() = None);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dialog, SW_SHOW);
        let _ = SetForegroundWindow(dialog);
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1))); // EM_SETSEL: select all

        let mut msg = MSG::default();
        while IsWindow(Some(dialog)).as_bool() && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(dialog, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let _ = EnableWindow(owner, true);
        let _ = DeleteObject(font.into());
        RESULT.with(|r| r.borrow_mut().take()).flatten()
    }
}

unsafe extern "system" fn prompt_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                if id == ID_OK {
                    let edit = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(
                        Some(hwnd),
                        ID_EDIT as i32,
                    )
                    .unwrap_or_default();
                    let len = GetWindowTextLengthW(edit).max(0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let n = GetWindowTextW(edit, &mut buf).max(0) as usize;
                    let text = String::from_utf16_lossy(&buf[..n]);
                    RESULT.with(|r| *r.borrow_mut() = Some(Some(text)));
                    let _ = DestroyWindow(hwnd);
                } else if id == ID_CANCEL {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WS_EX_TOOLWINDOW};

    /// Opens the prompt for a few seconds (for a visual check), then closes it as Cancel.
    /// Run manually: `cargo test city_prompt_opens -- --ignored`
    #[test]
    #[ignore]
    fn city_prompt_opens_and_cancels() {
        unsafe {
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .expect("owner window");
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(4));
                if let Ok(dialog) = FindWindowW(w!("PulseMonitorCityPrompt"), PCWSTR::null()) {
                    let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            });
            assert_eq!(
                prompt_city(owner, "London"),
                None,
                "closing the prompt cancels"
            );
            let _ = DestroyWindow(owner);
        }
    }
}
