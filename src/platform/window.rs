//! Frameless, focus-free, DPI-aware Windows 11 widget window and message loop.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CREATE, WM_DESTROY,
    WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

use crate::hardware::SystemTelemetrySource;
use crate::monitoring::poller::TelemetryPoller;
use crate::monitoring::{MonitorState, TelemetryCache};
use crate::platform::acrylic;
use crate::settings::AppConfig;
use crate::ui::animator::UiAnimator;
use crate::ui::renderer::D2DRenderer;
use crate::ui::theme::{self, COMPACT_HEIGHT, EXPANDED_HEIGHT, WIDGET_WIDTH};

const TIMER_ANIM: usize = 2;
const TIMER_RECOVER: usize = 3;
const ANIM_FRAME_MS: u32 = 16;
/// Retry interval for rebuilding the renderer while the GPU driver is still resetting.
const RECOVER_RETRY_MS: u32 = 1000;
const WM_APP_TELEMETRY: u32 = WM_APP + 1;

const MENU_TOGGLE_VIEW: u32 = 1001;
const MENU_TOGGLE_PAUSE: u32 = 1002;
const MENU_EXIT: u32 = 1003;

struct WidgetApp {
    hwnd: HWND,
    dpi: f32,
    acrylic_active: bool,
    expanded: bool,
    cache: TelemetryCache,
    poller: Option<TelemetryPoller>,
    monitor: MonitorState,
    animator: UiAnimator,
    /// `None` after a device loss until a rebuild succeeds.
    renderer: Option<D2DRenderer>,
    anim_timer_running: bool,
    recover_timer_running: bool,
    dragging: bool,
    pending_toggle_click: bool,
    tracking_mouse_leave: bool,
    drag_start_cursor: POINT,
    drag_start_win_pos: POINT,
    last_phys_w: u32,
    last_phys_h: u32,
    start_time: Instant,
}

impl WidgetApp {
    fn now_ms(&self) -> u64 {
        self.start_time.elapsed().as_millis() as u64
    }

    fn logical_height(&self) -> f32 {
        let p = self.animator.expand_progress();
        COMPACT_HEIGHT + (EXPANDED_HEIGHT - COMPACT_HEIGHT) * p
    }

    fn dip_to_px(&self, dip: f32) -> i32 {
        (dip * self.dpi / 96.0).round() as i32
    }

    fn px_to_dip(&self, px: i32) -> f32 {
        px as f32 * 96.0 / self.dpi
    }

    fn current_phys_size(&self) -> (u32, u32) {
        let w = self.dip_to_px(WIDGET_WIDTH).max(1) as u32;
        let h = self.dip_to_px(self.logical_height()).max(1) as u32;
        (w, h)
    }

    fn sync_window_size_if_needed(&mut self) {
        let (phys_w, phys_h) = self.current_phys_size();
        if phys_w != self.last_phys_w || phys_h != self.last_phys_h {
            self.last_phys_w = phys_w;
            self.last_phys_h = phys_h;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    phys_w as i32,
                    phys_h as i32,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.resize_renderer(phys_w, phys_h);
        }
    }

    /// Resizes the swap chain. Any failure (typically device removal) drops the
    /// renderer so the next frame rebuilds it at the current size.
    fn resize_renderer(&mut self, phys_w: u32, phys_h: u32) {
        if let Some(renderer) = self.renderer.as_ref()
            && renderer.resize(phys_w, phys_h, self.dpi).is_err()
        {
            self.renderer = None;
        }
    }

    fn is_paused(&self) -> bool {
        self.poller.as_ref().is_some_and(TelemetryPoller::is_paused)
    }

    /// Draws one frame, recovering from GPU device loss (driver update, TDR,
    /// sleep/resume, RDP). On failure the renderer is rebuilt once immediately;
    /// if that also fails, rebuilding is retried on a slow timer, never per frame.
    fn render(&mut self) {
        if self.renderer.is_none() {
            if self.recover_timer_running {
                return; // Waiting for the retry timer.
            }
            if !self.try_rebuild_renderer() {
                self.schedule_recovery();
                return;
            }
        }

        if self.draw_frame().is_ok() {
            return;
        }

        if self.try_rebuild_renderer() && self.draw_frame().is_ok() {
            return;
        }
        self.renderer = None;
        self.schedule_recovery();
    }

    fn draw_frame(&mut self) -> Result<()> {
        self.sync_window_size_if_needed();
        let logical_h = self.logical_height();
        let paused = self.is_paused();
        let Some(renderer) = self.renderer.as_mut() else {
            return Err(E_FAIL.into());
        };
        renderer.render(
            &self.monitor,
            &self.animator,
            self.acrylic_active,
            paused,
            logical_h,
        )
    }

    /// Replaces the renderer with a fresh one bound to the same HWND.
    fn try_rebuild_renderer(&mut self) -> bool {
        // The old renderer must release its composition target before a new one can bind.
        self.renderer = None;
        let (phys_w, phys_h) = self.current_phys_size();
        match D2DRenderer::new(self.hwnd, phys_w, phys_h, self.dpi) {
            Ok(renderer) => {
                self.renderer = Some(renderer);
                self.last_phys_w = phys_w;
                self.last_phys_h = phys_h;
                self.stop_recovery_timer();
                true
            }
            Err(_) => false,
        }
    }

    fn schedule_recovery(&mut self) {
        if !self.recover_timer_running {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_RECOVER, RECOVER_RETRY_MS, None);
            }
            self.recover_timer_running = true;
        }
    }

    fn stop_recovery_timer(&mut self) {
        if self.recover_timer_running {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_RECOVER);
            }
            self.recover_timer_running = false;
        }
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_timer_running {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_ANIM, ANIM_FRAME_MS, None);
            }
            self.anim_timer_running = true;
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_timer_running {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            }
            self.anim_timer_running = false;
        }
    }

    fn on_telemetry_ready(&mut self) {
        // Clone state under brief mutex lock, then release before animating/rendering.
        let latest = self.cache.snapshot_clone();
        self.monitor = latest;
        if self.monitor.initialized {
            let now = self.now_ms();
            self.animator.set_snapshot(&self.monitor.snapshot, now);
            if self.animator.is_animating() {
                self.ensure_anim_timer();
            }
        }
        self.render();
    }

    fn toggle_expanded(&mut self) {
        let now = self.now_ms();
        self.expanded = !self.expanded;
        self.animator.set_expanded(self.expanded, now);
        self.ensure_anim_timer();
        self.render();
    }

    fn toggle_paused(&mut self) {
        if let Some(poller) = self.poller.as_ref() {
            if poller.is_paused() {
                poller.resume();
            } else {
                poller.pause();
            }
        }
        self.render();
    }

    fn show_context_menu(&mut self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let view_flags = MF_STRING
                | if self.expanded {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let _ = AppendMenuW(
                menu,
                view_flags,
                MENU_TOGGLE_VIEW as usize,
                w!("Expanded View"),
            );

            let pause_flags = MF_STRING
                | if self.is_paused() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            let _ = AppendMenuW(
                menu,
                pause_flags,
                MENU_TOGGLE_PAUSE as usize,
                w!("Pause Polling"),
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, w!("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);

            match cmd.0 as u32 {
                MENU_TOGGLE_VIEW => self.toggle_expanded(),
                MENU_TOGGLE_PAUSE => self.toggle_paused(),
                MENU_EXIT => {
                    let _ = DestroyWindow(self.hwnd);
                }
                _ => {}
            }
        }
    }
}

pub fn run(config: AppConfig) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("PulseMonitorWidgetClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let sys_dpi = GetDpiForSystem().max(96) as f32;
        let expanded = !config.compact_view;
        let initial_logical_h = if expanded {
            EXPANDED_HEIGHT
        } else {
            COMPACT_HEIGHT
        };
        let init_w = (WIDGET_WIDTH * sys_dpi / 96.0).round() as i32;
        let init_h = (initial_logical_h * sys_dpi / 96.0).round() as i32;
        let (init_x, init_y) = default_top_right_position(init_w, sys_dpi);

        let ex_style =
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("Pulse Monitor"),
            WS_POPUP,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?;

        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let phys_w = (WIDGET_WIDTH * dpi / 96.0).round().max(1.0) as u32;
        let phys_h = (initial_logical_h * dpi / 96.0).round().max(1.0) as u32;
        if phys_w as i32 != init_w || phys_h as i32 != init_h {
            let (nx, ny) = default_top_right_position(phys_w as i32, dpi);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                nx,
                ny,
                phys_w as i32,
                phys_h as i32,
                SWP_NOACTIVATE,
            );
        }

        let acrylic_active = acrylic::configure_backdrop(hwnd);
        let renderer = D2DRenderer::new(hwnd, phys_w, phys_h, dpi)?;

        let hwnd_raw = hwnd.0 as usize;
        let poll_interval = Duration::from_millis(config.poll_interval_ms);
        let poller = TelemetryPoller::spawn(SystemTelemetrySource::new, poll_interval, move || {
            let target = HWND(hwnd_raw as *mut core::ffi::c_void);
            let _ = PostMessageW(Some(target), WM_APP_TELEMETRY, WPARAM(0), LPARAM(0));
        });
        let cache = poller.cache();

        let app = Box::new(WidgetApp {
            hwnd,
            dpi,
            acrylic_active,
            expanded,
            cache,
            poller: Some(poller),
            monitor: MonitorState::default(),
            animator: UiAnimator::new(expanded),
            renderer: Some(renderer),
            anim_timer_running: false,
            recover_timer_running: false,
            dragging: false,
            pending_toggle_click: false,
            tracking_mouse_leave: false,
            drag_start_cursor: POINT::default(),
            drag_start_win_pos: POINT::default(),
            last_phys_w: phys_w,
            last_phys_h: phys_h,
            start_time: Instant::now(),
        });

        let app_ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);

        // Render subtle loading state immediately while background thread initializes sensors.
        (*app_ptr).render();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Ok(())
    }
}

unsafe fn default_top_right_position(win_w: i32, dpi: f32) -> (i32, i32) {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let margin = (18.0 * dpi / 96.0).round() as i32;
            let x = info.rcWork.right - win_w - margin;
            let y = info.rcWork.top + margin;
            return (x, y);
        }
        (100, 100)
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_CREATE {
            return LRESULT(0);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetApp;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let app = &mut *ptr;

        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),

            WM_NCHITTEST => LRESULT(1), // HTCLIENT

            WM_PAINT => {
                app.render();
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            WM_APP_TELEMETRY => {
                app.on_telemetry_ready();
                LRESULT(0)
            }

            WM_TIMER => {
                if wparam.0 == TIMER_ANIM {
                    let now = app.now_ms();
                    let still_running = app.animator.advance(now);
                    app.render();
                    if !still_running {
                        app.stop_anim_timer();
                    }
                } else if wparam.0 == TIMER_RECOVER && app.try_rebuild_renderer() {
                    app.render();
                }
                LRESULT(0)
            }

            WM_LBUTTONDOWN => {
                let x_px = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let x_dip = app.px_to_dip(x_px);
                let y_dip = app.px_to_dip(y_px);

                if theme::toggle_button_rect().contains(x_dip, y_dip) {
                    app.pending_toggle_click = true;
                    SetCapture(hwnd);
                } else {
                    app.pending_toggle_click = false;
                    app.dragging = true;
                    let _ = GetCursorPos(&mut app.drag_start_cursor);
                    let mut rect = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rect);
                    app.drag_start_win_pos = POINT {
                        x: rect.left,
                        y: rect.top,
                    };
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }

            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                if app.dragging {
                    let mut cursor = POINT::default();
                    if GetCursorPos(&mut cursor).is_ok() {
                        let dx = cursor.x - app.drag_start_cursor.x;
                        let dy = cursor.y - app.drag_start_cursor.y;
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            app.drag_start_win_pos.x + dx,
                            app.drag_start_win_pos.y + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                } else {
                    if !app.tracking_mouse_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            app.tracking_mouse_leave = true;
                        }
                    }

                    let x_dip = app.px_to_dip(x_px);
                    let y_dip = app.px_to_dip(y_px);
                    let hovered = theme::toggle_button_rect().contains(x_dip, y_dip);
                    let now = app.now_ms();
                    app.animator.set_toggle_hovered(hovered, now);
                    if app.animator.is_animating() {
                        app.ensure_anim_timer();
                    }
                }
                LRESULT(0)
            }

            WM_MOUSELEAVE => {
                app.tracking_mouse_leave = false;
                let now = app.now_ms();
                app.animator.set_toggle_hovered(false, now);
                if app.animator.is_animating() {
                    app.ensure_anim_timer();
                }
                LRESULT(0)
            }

            WM_LBUTTONUP => {
                let x_px = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let x_dip = app.px_to_dip(x_px);
                let y_dip = app.px_to_dip(y_px);

                if app.dragging {
                    app.dragging = false;
                    let _ = ReleaseCapture();
                } else if app.pending_toggle_click {
                    app.pending_toggle_click = false;
                    let _ = ReleaseCapture();
                    if theme::toggle_button_rect().contains(x_dip, y_dip) {
                        app.toggle_expanded();
                    }
                }
                LRESULT(0)
            }

            WM_RBUTTONUP => {
                app.show_context_menu();
                LRESULT(0)
            }

            WM_DPICHANGED => {
                let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32 as f32;
                app.dpi = new_dpi.max(96.0);
                let suggested = &*(lparam.0 as *const RECT);
                let (phys_w, phys_h) = app.current_phys_size();
                app.last_phys_w = phys_w;
                app.last_phys_h = phys_h;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    phys_w as i32,
                    phys_h as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.resize_renderer(phys_w, phys_h);
                app.render();
                LRESULT(0)
            }

            WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                app.acrylic_active = acrylic::configure_backdrop(hwnd);
                app.render();
                LRESULT(0)
            }

            WM_DESTROY => {
                app.stop_anim_timer();
                app.stop_recovery_timer();
                if let Some(mut poller) = app.poller.take() {
                    poller.stop();
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                PostQuitMessage(0);
                LRESULT(0)
            }

            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
