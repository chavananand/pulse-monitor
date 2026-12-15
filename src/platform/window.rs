//! Frameless, focus-free, DPI-aware Windows 11 widget window and message loop.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint,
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
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GWLP_USERDATA, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, HWND_BOTTOM, HWND_TOPMOST, IDC_ARROW, IDYES, KillTimer,
    LoadCursorW, MA_NOACTIVATE, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO,
    MESSAGEBOX_STYLE, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenuEx, TranslateMessage, WINDOWPOS,
    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_NULL, WM_PAINT,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::hardware::SystemTelemetrySource;
use crate::monitoring::poller::TelemetryPoller;
use crate::monitoring::{MonitorState, TelemetryCache};
use crate::platform::occlusion::{self, OcclusionHooks, TIMER_OCCLUSION};
use crate::platform::system_theme::SystemTheme;
use crate::platform::tray::TrayIcon;
use crate::platform::weather::{self, WeatherService, condition_text};
use crate::platform::{acrylic, autostart};
use crate::platform::{city_dialog, clock};
use crate::settings::{AppConfig, TemperatureUnit, ViewMode, WeatherPlace, WindowLayer};
use crate::ui::animator::UiAnimator;
use crate::ui::renderer::{D2DRenderer, HeaderText};
use crate::ui::theme::{
    self, COMPACT_HEIGHT, EXPANDED_HEIGHT, MINI_HEIGHT, ThemeColors, WIDGET_WIDTH,
};

const TIMER_ANIM: usize = 2;
const TIMER_RECOVER: usize = 3;
/// While covered, re-check coverage this often in case a window event was missed.
const TIMER_OCCLUSION_FALLBACK: usize = 5;
const OCCLUSION_FALLBACK_MS: u32 = 2000;
const ANIM_FRAME_MS: u32 = 16;
/// Retry interval for rebuilding the renderer while the GPU driver is still resetting.
const RECOVER_RETRY_MS: u32 = 1000;

const WM_APP_TELEMETRY: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
/// A new weather reading is available.
const WM_APP_WEATHER: u32 = WM_APP + 3;
/// Fires on each minute boundary to update the clock.
const TIMER_CLOCK: usize = 6;

const MENU_TOGGLE_VISIBILITY: u32 = 1001;
const MENU_TOGGLE_CLICK_THROUGH: u32 = 1004;
const MENU_TOGGLE_AUTOSTART: u32 = 1005;
const MENU_TOGGLE_PAUSE: u32 = 1006;
const MENU_EXIT: u32 = 1007;

const MENU_OPACITY_100: u32 = 1101;
const MENU_OPACITY_92: u32 = 1102;
const MENU_OPACITY_80: u32 = 1103;
const MENU_OPACITY_65: u32 = 1104;
const MENU_OPACITY_50: u32 = 1105;

const MENU_INTERVAL_1000: u32 = 1201;
const MENU_INTERVAL_1500: u32 = 1202;
const MENU_INTERVAL_2000: u32 = 1203;

const MENU_LAYER_DESKTOP: u32 = 1301;
const MENU_LAYER_ON_TOP: u32 = 1302;

const MENU_VIEW_MINI: u32 = 1401;
const MENU_VIEW_COMPACT: u32 = 1402;
const MENU_VIEW_EXPANDED: u32 = 1403;

const MENU_WEATHER_CITY: u32 = 1501;
const MENU_UNIT_C: u32 = 1502;
const MENU_UNIT_F: u32 = 1503;

const OPACITY_PRESETS: &[(u32, f32, PCWSTR)] = &[
    (MENU_OPACITY_100, 1.00, w!("100%")),
    (MENU_OPACITY_92, 0.92, w!("92%")),
    (MENU_OPACITY_80, 0.80, w!("80%")),
    (MENU_OPACITY_65, 0.65, w!("65%")),
    (MENU_OPACITY_50, 0.50, w!("50%")),
];

const INTERVAL_PRESETS: &[(u32, u64, PCWSTR)] = &[
    (MENU_INTERVAL_1000, 1000, w!("1.0 s")),
    (MENU_INTERVAL_1500, 1500, w!("1.5 s")),
    (MENU_INTERVAL_2000, 2000, w!("2.0 s")),
];

/// Whether the widget is pinned to the desktop. Read by `wnd_proc` without borrowing
/// the app, so bottom-of-stack enforcement also applies to re-entrant messages.
static DESKTOP_LAYER: AtomicBool = AtomicBool::new(false);

/// Set when the user closes the widget. In desktop mode the desktop window owns the
/// widget, and Windows destroys owned windows with their owner when Explorer
/// restarts; this flag tells that apart from a real exit.
static USER_EXIT: AtomicBool = AtomicBool::new(false);

/// Why the message loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExit {
    /// The user chose Exit.
    UserExit,
    /// The window was destroyed by something else, typically an Explorer restart
    /// taking the desktop window that owns the widget. The caller should start again.
    ShellRestarted,
}

struct WidgetApp {
    hwnd: HWND,
    dpi: f32,
    acrylic_active: bool,
    /// Palette for the current Windows theme and accent.
    colors: ThemeColors,
    visible: bool,
    manual_pause: bool,
    /// Other windows hide the widget completely: polling and drawing are paused.
    covered: bool,
    /// Header strings, rebuilt only when the minute or the weather changes.
    time_text: String,
    date_text: String,
    weather_temp: String,
    weather_condition: &'static str,
    weather: WeatherService,
    /// Window event hooks that trigger coverage checks; unhooked on drop.
    _occlusion_hooks: OcclusionHooks,
    config: AppConfig,
    tray: TrayIcon,
    taskbar_created_msg: u32,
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

    fn is_mini(&self) -> bool {
        self.config.view == ViewMode::Mini
    }

    fn logical_height(&self) -> f32 {
        if self.is_mini() {
            return MINI_HEIGHT;
        }
        let p = self.animator.expand_progress();
        COMPACT_HEIGHT + (EXPANDED_HEIGHT - COMPACT_HEIGHT) * p
    }

    /// Whether a point (DIPs) is on the expand handle. Mini view has no handle.
    fn on_expand_handle(&self, x_dip: f32, y_dip: f32) -> bool {
        !self.is_mini() && theme::toggle_button_rect(self.logical_height()).contains(x_dip, y_dip)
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
        if !self.visible || self.covered {
            return;
        }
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
        let mini = self.is_mini();
        let Some(renderer) = self.renderer.as_mut() else {
            return Err(E_FAIL.into());
        };
        renderer.render(
            &self.monitor,
            &self.animator,
            self.acrylic_active,
            paused,
            logical_h,
            mini,
            &HeaderText {
                time: &self.time_text,
                date: &self.date_text,
                temperature: &self.weather_temp,
                condition: self.weather_condition,
            },
        )
    }

    /// Replaces the renderer with a fresh one bound to the same HWND.
    fn try_rebuild_renderer(&mut self) -> bool {
        // The old renderer must release its composition target before a new one can bind.
        self.renderer = None;
        let (phys_w, phys_h) = self.current_phys_size();
        match D2DRenderer::new(self.hwnd, phys_w, phys_h, self.dpi, self.colors) {
            Ok(mut renderer) => {
                let _ = renderer.set_opacity(self.config.opacity);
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

    fn persist_config(&self) {
        let _ = self.config.save();
    }

    fn save_current_position(&mut self) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_ok() {
            self.config.window_x = Some(rect.left);
            self.config.window_y = Some(rect.top);
            self.persist_config();
        }
    }

    fn update_tray_tooltip(&self) {
        let tip = match (self.visible, self.config.click_through) {
            (false, _) => "Pulse Monitor (Hidden)",
            (true, true) => "Pulse Monitor (Click-Through)",
            (true, false) => "Pulse Monitor",
        };
        self.tray.update_tooltip(tip);
    }

    fn on_telemetry_ready(&mut self) {
        if !self.visible {
            return;
        }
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

    /// Expand handle: switches between compact and expanded.
    fn toggle_expanded(&mut self) {
        let next = if self.config.view == ViewMode::Expanded {
            ViewMode::Compact
        } else {
            ViewMode::Expanded
        };
        self.set_view(next);
    }

    /// Compact and expanded animate into each other; mini switches instantly.
    fn set_view(&mut self, view: ViewMode) {
        let now = self.now_ms();
        self.config.view = view;
        self.animator.set_expanded(view == ViewMode::Expanded, now);
        self.ensure_anim_timer();
        self.render();
        self.persist_config();
    }

    fn toggle_manual_pause(&mut self) {
        self.manual_pause = !self.manual_pause;
        self.update_poller_state();
        self.render();
    }

    /// Updates the clock strings and schedules the next tick on the next minute.
    fn refresh_clock(&mut self) {
        let now = clock::now();
        let time = clock::time_text(&now);
        if time != self.time_text {
            self.time_text = time;
            self.date_text = clock::date_text(&now);
        }
        unsafe {
            SetTimer(
                Some(self.hwnd),
                TIMER_CLOCK,
                clock::ms_until_next_minute(&now),
                None,
            );
        }
    }

    /// Updates the weather strings from the latest reading (empty when weather is off
    /// or the last reading is too old to show).
    fn refresh_weather_text(&mut self) {
        match self.weather.current() {
            Some(reading) => {
                let value = self
                    .config
                    .temperature_unit
                    .convert_celsius(reading.temperature_c);
                self.weather_temp = format!("{value:.0}°");
                self.weather_condition = condition_text(reading.code);
            }
            None => {
                self.weather_temp.clear();
                self.weather_condition = "";
            }
        }
    }

    fn set_temperature_unit(&mut self, unit: TemperatureUnit) {
        self.config.temperature_unit = unit;
        self.refresh_weather_text();
        self.render();
        self.persist_config();
    }

    /// Switches the weather to `place`, or turns it off with `None`.
    fn set_weather_place(&mut self, place: Option<WeatherPlace>) {
        self.weather
            .set_location(place.as_ref().map(|p| (p.latitude, p.longitude)));
        self.config.weather = place;
        self.refresh_weather_text();
        self.render();
        self.persist_config();
    }

    /// Sensors are read only while someone can see the result: shown, not paused from
    /// the menu, and not completely covered by other windows.
    fn update_poller_state(&self) {
        if let Some(poller) = self.poller.as_ref() {
            if self.visible && !self.manual_pause && !self.covered {
                poller.resume();
            } else {
                poller.pause();
            }
        }
    }

    /// Re-checks whether other windows hide the widget completely, pausing or resuming
    /// polling and drawing on a change.
    fn check_occlusion(&mut self) {
        let covered = self.visible && occlusion::is_fully_covered(self.hwnd);
        if covered != self.covered {
            self.covered = covered;
            if covered {
                self.stop_anim_timer();
            }
            self.update_poller_state();
            let title = if covered {
                w!("Pulse Monitor (paused: covered)")
            } else {
                w!("Pulse Monitor")
            };
            unsafe {
                let _ = SetWindowTextW(self.hwnd, title);
            }
            if !covered {
                self.render();
            }
        }
        unsafe {
            if self.covered {
                SetTimer(
                    Some(self.hwnd),
                    TIMER_OCCLUSION_FALLBACK,
                    OCCLUSION_FALLBACK_MS,
                    None,
                );
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_OCCLUSION_FALLBACK);
            }
        }
    }

    fn toggle_visibility(&mut self) {
        self.visible = !self.visible;
        unsafe {
            if self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.covered = false;
                self.update_poller_state();
                self.render();
                occlusion::schedule_check(self.hwnd);
            } else {
                self.stop_anim_timer();
                self.update_poller_state();
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.update_tray_tooltip();
    }

    fn set_layer(&mut self, layer: WindowLayer) {
        self.config.layer = layer;
        apply_layer(self.hwnd, layer);
        self.persist_config();
        occlusion::schedule_check(self.hwnd);
    }

    fn toggle_click_through(&mut self) {
        self.config.click_through = !self.config.click_through;
        apply_click_through(self.hwnd, self.config.click_through);
        self.update_tray_tooltip();
        self.persist_config();
    }

    fn set_opacity(&mut self, opacity: f32) {
        self.config.opacity = opacity.clamp(0.45, 1.0);
        if let Some(renderer) = self.renderer.as_mut() {
            let _ = renderer.set_opacity(self.config.opacity);
        }
        self.persist_config();
    }

    fn set_poll_interval(&mut self, interval_ms: u64) {
        self.config.poll_interval_ms = interval_ms;
        if let Some(poller) = self.poller.as_ref() {
            poller.set_interval(Duration::from_millis(interval_ms));
        }
        self.persist_config();
    }

    fn toggle_autostart(&mut self) {
        let target = !autostart::is_enabled();
        if autostart::set_enabled(target).is_ok() {
            self.config.start_with_windows = target;
            self.persist_config();
        }
    }
}

pub fn run(config: AppConfig) -> Result<RunExit> {
    let config = config.sanitized();
    USER_EXIT.store(false, Ordering::SeqCst);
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
        let expanded = config.view == ViewMode::Expanded;
        let initial_logical_h = match config.view {
            ViewMode::Mini => MINI_HEIGHT,
            ViewMode::Compact => COMPACT_HEIGHT,
            ViewMode::Expanded => EXPANDED_HEIGHT,
        };
        let init_w = (WIDGET_WIDTH * sys_dpi / 96.0).round() as i32;
        let init_h = (initial_logical_h * sys_dpi / 96.0).round() as i32;
        let (init_x, init_y) = resolve_initial_position(&config, init_w, init_h, sys_dpi);

        let mut ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        if config.layer == WindowLayer::OnTop {
            ex_style |= WS_EX_TOPMOST;
        }
        if config.click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }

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
            let (nx, ny) = resolve_initial_position(&config, phys_w as i32, phys_h as i32, dpi);
            let _ = SetWindowPos(
                hwnd,
                None,
                nx,
                ny,
                phys_w as i32,
                phys_h as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        apply_layer(hwnd, config.layer);

        let system_theme = SystemTheme::read();
        let colors = ThemeColors::for_system(system_theme);
        let acrylic_active = acrylic::configure_backdrop(hwnd, !system_theme.light);
        let mut renderer = D2DRenderer::new(hwnd, phys_w, phys_h, dpi, colors)?;
        let _ = renderer.set_opacity(config.opacity);

        let tray = TrayIcon::new(hwnd, WM_APP_TRAY, "Pulse Monitor");
        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

        let hwnd_raw = hwnd.0 as usize;
        let poll_interval = Duration::from_millis(config.poll_interval_ms);
        let poller = TelemetryPoller::spawn(SystemTelemetrySource::new, poll_interval, move || {
            let target = HWND(hwnd_raw as *mut core::ffi::c_void);
            let _ = PostMessageW(Some(target), WM_APP_TELEMETRY, WPARAM(0), LPARAM(0));
        });
        let cache = poller.cache();
        let weather = WeatherService::spawn(
            config.weather.as_ref().map(|p| (p.latitude, p.longitude)),
            move || {
                let target = HWND(hwnd_raw as *mut core::ffi::c_void);
                let _ = PostMessageW(Some(target), WM_APP_WEATHER, WPARAM(0), LPARAM(0));
            },
        );

        let app = Box::new(RefCell::new(WidgetApp {
            hwnd,
            dpi,
            acrylic_active,
            colors,
            visible: true,
            manual_pause: false,
            covered: false,
            time_text: String::new(),
            date_text: String::new(),
            weather_temp: String::new(),
            weather_condition: "",
            weather,
            _occlusion_hooks: occlusion::install_hooks(hwnd),
            config,
            tray,
            taskbar_created_msg,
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
        }));

        // `run()` keeps ownership; the window holds only a shared pointer, valid until
        // `WM_DESTROY` clears it. The box outlives every `wnd_proc` call.
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &raw const *app as isize);

        {
            let mut borrowed = app.borrow_mut();
            borrowed.update_tray_tooltip();
            borrowed.refresh_clock();
            borrowed.render();
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // Start paused if the widget comes up already hidden behind windows.
        occlusion::schedule_check(hwnd);

        let mut msg = MSG::default();
        // GetMessageW returns -1 on error, which must end the loop too.
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // If the loop ended without WM_DESTROY, detach before the app is dropped.
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        // Dropping the app stops the poller (joins its thread), removes the tray icon, and releases the renderer.
        drop(app);
        Ok(if USER_EXIT.load(Ordering::SeqCst) {
            RunExit::UserExit
        } else {
            RunExit::ShellRestarted
        })
    }
}

/// Waits up to `timeout` for Explorer's desktop window to exist again after a restart,
/// so a re-created widget can be owned by it. Returns whether it appeared.
pub fn wait_for_shell(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }.is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Places the widget in its window layer.
///
/// Desktop: the widget is owned by Explorer's desktop window (`Progman`) and kept at the
/// bottom of the window stack. Being owned by the desktop is what keeps it visible on
/// Show Desktop (Win+D), which otherwise hides every unowned window; staying at the
/// bottom keeps it below all normal windows.
///
/// On top: no owner, topmost.
fn apply_layer(hwnd: HWND, layer: WindowLayer) {
    unsafe {
        match layer {
            WindowLayer::Desktop => {
                // Set first: the WM_WINDOWPOSCHANGING handler then pins every z-order change.
                DESKTOP_LAYER.store(true, Ordering::SeqCst);
                let owner = FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default();
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
                // HWND_BOTTOM also clears topmost status.
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            WindowLayer::OnTop => {
                DESKTOP_LAYER.store(false, Ordering::SeqCst);
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

fn apply_click_through(hwnd: HWND, click_through: bool) {
    unsafe {
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_TRANSPARENT.0 as isize;
        if click_through {
            style |= flag;
        } else {
            style &= !flag;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

unsafe fn resolve_initial_position(
    config: &AppConfig,
    win_w: i32,
    win_h: i32,
    dpi: f32,
) -> (i32, i32) {
    unsafe {
        if let (Some(x), Some(y)) = (config.window_x, config.window_y) {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                return clamp_to_work_area(x, y, win_w, win_h, info.rcWork);
            }
        }
        default_top_right_position(win_w, dpi)
    }
}

fn clamp_to_work_area(x: i32, y: i32, win_w: i32, win_h: i32, work: RECT) -> (i32, i32) {
    let max_x = (work.right - win_w).max(work.left);
    let max_y = (work.bottom - win_h).max(work.top);
    (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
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

/// How `wnd_proc` finishes a message after the app borrow is released.
enum Reply {
    Handled(LRESULT),
    /// Forward to `DefWindowProcW` (which may send further messages to this window).
    Default,
    /// Move the window to this screen position (drag). `SetWindowPos` can synchronously
    /// send `WM_DPICHANGED` when crossing monitors, so it must run unborrowed.
    MoveTo(POINT),
}

fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

impl WidgetApp {
    /// Handles one message while `self` is mutably borrowed.
    ///
    /// Rule: nothing in here may call an API that runs a modal message loop
    /// (menus, dialogs) or whose synchronously-sent messages we need to handle.
    /// Such calls are returned as a `Reply` and performed by `wnd_proc` after
    /// the borrow is dropped. Messages that re-enter during a borrow are sent to
    /// `DefWindowProcW`.
    unsafe fn handle_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Reply {
        unsafe {
            if self.taskbar_created_msg != 0 && msg == self.taskbar_created_msg {
                self.tray.add("Pulse Monitor");
                self.update_tray_tooltip();
                apply_layer(self.hwnd, self.config.layer);
                return Reply::Handled(LRESULT(0));
            }

            match msg {
                WM_PAINT => {
                    self.render();
                    Reply::Default
                }

                WM_APP_WEATHER => {
                    self.refresh_weather_text();
                    self.render();
                    Reply::Handled(LRESULT(0))
                }

                WM_APP_TELEMETRY => {
                    self.on_telemetry_ready();
                    Reply::Handled(LRESULT(0))
                }

                WM_APP_TRAY => {
                    let event = (lparam.0 & 0xFFFF) as u32;
                    if event == WM_LBUTTONUP {
                        self.toggle_visibility();
                    }
                    Reply::Handled(LRESULT(0))
                }

                WM_TIMER => {
                    if wparam.0 == TIMER_ANIM {
                        let now = self.now_ms();
                        let still_running = self.animator.advance(now);
                        self.render();
                        if !still_running {
                            self.stop_anim_timer();
                        }
                    } else if wparam.0 == TIMER_RECOVER {
                        if self.try_rebuild_renderer() {
                            self.render();
                        }
                    } else if wparam.0 == TIMER_OCCLUSION {
                        let _ = KillTimer(Some(self.hwnd), TIMER_OCCLUSION);
                        occlusion::check_started();
                        self.check_occlusion();
                    } else if wparam.0 == TIMER_OCCLUSION_FALLBACK {
                        self.check_occlusion();
                    } else if wparam.0 == TIMER_CLOCK {
                        self.refresh_clock();
                        // A reading can age out between weather updates.
                        self.refresh_weather_text();
                        self.render();
                    }
                    Reply::Handled(LRESULT(0))
                }

                WM_LBUTTONDOWN => {
                    let (x_px, y_px) = lparam_point(lparam);
                    let (x_dip, y_dip) = (self.px_to_dip(x_px), self.px_to_dip(y_px));

                    if self.on_expand_handle(x_dip, y_dip) {
                        self.pending_toggle_click = true;
                    } else {
                        self.pending_toggle_click = false;
                        self.dragging = true;
                        let _ = GetCursorPos(&mut self.drag_start_cursor);
                        let mut rect = RECT::default();
                        let _ = GetWindowRect(self.hwnd, &mut rect);
                        self.drag_start_win_pos = POINT {
                            x: rect.left,
                            y: rect.top,
                        };
                    }
                    SetCapture(self.hwnd);
                    Reply::Handled(LRESULT(0))
                }

                WM_MOUSEMOVE => {
                    if self.dragging {
                        let mut cursor = POINT::default();
                        if GetCursorPos(&mut cursor).is_ok() {
                            return Reply::MoveTo(POINT {
                                x: self.drag_start_win_pos.x + cursor.x - self.drag_start_cursor.x,
                                y: self.drag_start_win_pos.y + cursor.y - self.drag_start_cursor.y,
                            });
                        }
                        return Reply::Handled(LRESULT(0));
                    }

                    if !self.tracking_mouse_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            self.tracking_mouse_leave = true;
                        }
                    }

                    let (x_px, y_px) = lparam_point(lparam);
                    let hovered = self.on_expand_handle(self.px_to_dip(x_px), self.px_to_dip(y_px));
                    let now = self.now_ms();
                    self.animator.set_toggle_hovered(hovered, now);
                    self.animator.set_widget_hovered(true, now);
                    if self.animator.is_animating() {
                        self.ensure_anim_timer();
                    }
                    Reply::Handled(LRESULT(0))
                }

                WM_MOUSELEAVE => {
                    self.tracking_mouse_leave = false;
                    let now = self.now_ms();
                    self.animator.set_toggle_hovered(false, now);
                    self.animator.set_widget_hovered(false, now);
                    if self.animator.is_animating() {
                        self.ensure_anim_timer();
                    }
                    Reply::Handled(LRESULT(0))
                }

                WM_LBUTTONUP => {
                    let (x_px, y_px) = lparam_point(lparam);
                    let (x_dip, y_dip) = (self.px_to_dip(x_px), self.px_to_dip(y_px));

                    if self.dragging {
                        self.dragging = false;
                        let _ = ReleaseCapture();
                        self.save_current_position();
                        occlusion::schedule_check(self.hwnd);
                    } else if self.pending_toggle_click {
                        self.pending_toggle_click = false;
                        let _ = ReleaseCapture();
                        if self.on_expand_handle(x_dip, y_dip) {
                            self.toggle_expanded();
                        }
                    }
                    Reply::Handled(LRESULT(0))
                }

                WM_DPICHANGED => {
                    let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32 as f32;
                    self.dpi = new_dpi.max(96.0);
                    let suggested = &*(lparam.0 as *const RECT);
                    let (phys_w, phys_h) = self.current_phys_size();
                    self.last_phys_w = phys_w;
                    self.last_phys_h = phys_h;
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        phys_w as i32,
                        phys_h as i32,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    self.resize_renderer(phys_w, phys_h);
                    self.render();
                    Reply::Handled(LRESULT(0))
                }

                WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                    // Light/dark mode and accent changes arrive here: follow them live.
                    let system_theme = SystemTheme::read();
                    self.colors = ThemeColors::for_system(system_theme);
                    self.acrylic_active =
                        acrylic::configure_backdrop(self.hwnd, !system_theme.light);
                    if let Some(renderer) = self.renderer.as_mut() {
                        let _ = renderer.set_theme(self.colors);
                    }
                    self.render();
                    Reply::Handled(LRESULT(0))
                }

                _ => Reply::Default,
            }
        }
    }
}

/// Shows the context menu and applies the chosen command.
///
/// `TrackPopupMenuEx` runs a modal message loop that keeps dispatching telemetry,
/// timer and paint messages to `wnd_proc`, so the app must not be borrowed while
/// it runs: state is read before and the command applied after, each in a short borrow.
unsafe fn run_context_menu(hwnd: HWND, cell: &RefCell<WidgetApp>) {
    let Ok((visible, view, paused, layer, click_through, opacity, interval_ms, unit, has_weather)) =
        cell.try_borrow().map(|app| {
            (
                app.visible,
                app.config.view,
                app.manual_pause,
                app.config.layer,
                app.config.click_through,
                app.config.opacity,
                app.config.poll_interval_ms,
                app.config.temperature_unit,
                app.config.weather.is_some(),
            )
        })
    else {
        return;
    };
    let autostart_on = autostart::is_enabled();

    let cmd = unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let Ok(opacity_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(menu);
            return;
        };
        let Ok(interval_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(opacity_menu);
            let _ = DestroyMenu(menu);
            return;
        };
        let Ok(layer_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(interval_menu);
            let _ = DestroyMenu(opacity_menu);
            let _ = DestroyMenu(menu);
            return;
        };
        let Ok(view_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(layer_menu);
            let _ = DestroyMenu(interval_menu);
            let _ = DestroyMenu(opacity_menu);
            let _ = DestroyMenu(menu);
            return;
        };
        let Ok(unit_menu) = CreatePopupMenu() else {
            let _ = DestroyMenu(view_menu);
            let _ = DestroyMenu(layer_menu);
            let _ = DestroyMenu(interval_menu);
            let _ = DestroyMenu(opacity_menu);
            let _ = DestroyMenu(menu);
            return;
        };

        let check = |on: bool| MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED };

        let vis_label = if visible {
            w!("Hide to Tray")
        } else {
            w!("Show Widget")
        };
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_VISIBILITY as usize, vis_label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        for (id, mode, label) in [
            (MENU_VIEW_MINI, ViewMode::Mini, w!("Mini")),
            (MENU_VIEW_COMPACT, ViewMode::Compact, w!("Compact")),
            (MENU_VIEW_EXPANDED, ViewMode::Expanded, w!("Expanded")),
        ] {
            let _ = AppendMenuW(view_menu, check(view == mode), id as usize, label);
        }
        let _ = AppendMenuW(menu, MF_POPUP, view_menu.0 as usize, w!("View"));
        let _ = AppendMenuW(
            layer_menu,
            check(layer == WindowLayer::Desktop),
            MENU_LAYER_DESKTOP as usize,
            w!("On Desktop"),
        );
        let _ = AppendMenuW(
            layer_menu,
            check(layer == WindowLayer::OnTop),
            MENU_LAYER_ON_TOP as usize,
            w!("Always on Top"),
        );
        let _ = AppendMenuW(menu, MF_POPUP, layer_menu.0 as usize, w!("Placement"));
        let _ = AppendMenuW(
            menu,
            check(click_through),
            MENU_TOGGLE_CLICK_THROUGH as usize,
            w!("Click-Through"),
        );

        for &(id, preset, label) in OPACITY_PRESETS {
            let active = (opacity - preset).abs() < 0.03;
            let _ = AppendMenuW(opacity_menu, check(active), id as usize, label);
        }
        let _ = AppendMenuW(menu, MF_POPUP, opacity_menu.0 as usize, w!("Opacity"));

        for &(id, preset_ms, label) in INTERVAL_PRESETS {
            let _ = AppendMenuW(
                interval_menu,
                check(interval_ms == preset_ms),
                id as usize,
                label,
            );
        }
        let _ = AppendMenuW(
            menu,
            MF_POPUP,
            interval_menu.0 as usize,
            w!("Refresh Interval"),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let city_label = if has_weather {
            w!("Weather City…")
        } else {
            w!("Show Weather…")
        };
        let _ = AppendMenuW(menu, MF_STRING, MENU_WEATHER_CITY as usize, city_label);
        let _ = AppendMenuW(
            unit_menu,
            check(unit == TemperatureUnit::Celsius),
            MENU_UNIT_C as usize,
            w!("Celsius (°C)"),
        );
        let _ = AppendMenuW(
            unit_menu,
            check(unit == TemperatureUnit::Fahrenheit),
            MENU_UNIT_F as usize,
            w!("Fahrenheit (°F)"),
        );
        let _ = AppendMenuW(menu, MF_POPUP, unit_menu.0 as usize, w!("Temperature Unit"));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            check(autostart_on),
            MENU_TOGGLE_AUTOSTART as usize,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(
            menu,
            check(paused),
            MENU_TOGGLE_PAUSE as usize,
            w!("Pause Polling"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, w!("Exit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        // Per Win32 TrackPopupMenu guidance, post WM_NULL so clicking outside dismisses cleanly.
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        // DestroyMenu recursively frees submenus (view, layer, opacity, interval, unit).
        let _ = DestroyMenu(menu);
        cmd.0 as u32
    };

    if cmd == MENU_EXIT {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if cmd == MENU_WEATHER_CITY {
        unsafe { choose_weather_city(hwnd, cell) };
        return;
    }

    let Ok(mut app) = cell.try_borrow_mut() else {
        return;
    };

    match cmd {
        MENU_TOGGLE_VISIBILITY => app.toggle_visibility(),
        MENU_VIEW_MINI => app.set_view(ViewMode::Mini),
        MENU_VIEW_COMPACT => app.set_view(ViewMode::Compact),
        MENU_VIEW_EXPANDED => app.set_view(ViewMode::Expanded),
        MENU_LAYER_DESKTOP => app.set_layer(WindowLayer::Desktop),
        MENU_LAYER_ON_TOP => app.set_layer(WindowLayer::OnTop),
        MENU_TOGGLE_CLICK_THROUGH => app.toggle_click_through(),
        MENU_TOGGLE_AUTOSTART => app.toggle_autostart(),
        MENU_TOGGLE_PAUSE => app.toggle_manual_pause(),
        MENU_UNIT_C => app.set_temperature_unit(TemperatureUnit::Celsius),
        MENU_UNIT_F => app.set_temperature_unit(TemperatureUnit::Fahrenheit),
        _ => {
            if let Some(&(_, preset, _)) = OPACITY_PRESETS.iter().find(|&&(id, _, _)| id == cmd) {
                app.set_opacity(preset);
            } else if let Some(&(_, preset_ms, _)) =
                INTERVAL_PRESETS.iter().find(|&&(id, _, _)| id == cmd)
            {
                app.set_poll_interval(preset_ms);
            }
        }
    }
}

/// Asks for a city, looks it up and confirms the match before switching the weather to
/// it. An empty entry turns weather off. Runs without borrowing the app: the prompt and
/// message boxes pump messages that reach `wnd_proc`.
unsafe fn choose_weather_city(hwnd: HWND, cell: &RefCell<WidgetApp>) {
    let current = cell
        .try_borrow()
        .ok()
        .and_then(|app| app.config.weather.as_ref().map(|p| p.label.clone()))
        .unwrap_or_default();
    let Some(entered) = city_dialog::prompt_city(hwnd, &current) else {
        return; // Cancelled.
    };
    let entered = entered.trim();
    if entered.is_empty() {
        if let Ok(mut app) = cell.try_borrow_mut() {
            app.set_weather_place(None);
        }
        return;
    }
    // Typing the same place again just keeps it.
    if entered == current {
        return;
    }

    let place = match weather::find_place(entered) {
        Ok(Some(place)) => place,
        Ok(None) => {
            notify(
                hwnd,
                &format!(
                    "No city called \"{entered}\" was found. Check the spelling and try again."
                ),
                MB_ICONINFORMATION,
            );
            return;
        }
        Err(err) => {
            notify(
                hwnd,
                &format!(
                    "Couldn't look up the city: {err}\n\nCheck your internet connection and try again."
                ),
                MB_ICONERROR,
            );
            return;
        }
    };
    let question = format!("Show weather for {}?", place.label);
    let answer = unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(question),
            w!("Pulse Monitor"),
            MB_YESNO | MB_ICONQUESTION,
        )
    };
    if answer != IDYES {
        return;
    }
    if let Ok(mut app) = cell.try_borrow_mut() {
        app.set_weather_place(Some(WeatherPlace {
            label: place.label,
            latitude: place.latitude,
            longitude: place.longitude,
        }));
    }
}

fn notify(hwnd: HWND, text: &str, icon: MESSAGEBOX_STYLE) {
    unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(text),
            w!("Pulse Monitor"),
            MB_OK | icon,
        );
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        // Stateless replies: answered without app state, so they are correct even re-entrantly.
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => return LRESULT(1), // HTCLIENT
            WM_CLOSE => {
                // Every user exit path (menu, tray) closes through here.
                USER_EXIT.store(true, Ordering::SeqCst);
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_WINDOWPOSCHANGING if DESKTOP_LAYER.load(Ordering::SeqCst) => {
                // Pinned to the desktop: any z-order change lands at the bottom, so
                // clicks, drags and other apps can never lift the widget over windows.
                let pos = &mut *(lparam.0 as *mut WINDOWPOS);
                if !pos.flags.contains(SWP_NOZORDER) {
                    pos.hwndInsertAfter = HWND_BOTTOM;
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_DESTROY => {
                // Detach only. `run()` owns the app and drops it after the message loop
                // exits, so no handler frame up the stack can observe it being freed.
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WidgetApp>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        // Shared reference only: `RefCell` arbitrates mutable access at runtime,
        // so re-entrant calls can never create aliasing `&mut WidgetApp`.
        let cell = &*ptr;

        if msg == WM_RBUTTONUP
            || (msg == WM_APP_TRAY && {
                let ev = (lparam.0 & 0xFFFF) as u32;
                ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU
            })
        {
            run_context_menu(hwnd, cell);
            return LRESULT(0);
        }

        let reply = match cell.try_borrow_mut() {
            Ok(mut app) => app.handle_message(msg, wparam, lparam),
            // Re-entered while another handler holds the app (e.g. messages sent
            // synchronously by SetWindowPos or SetCapture): default handling.
            Err(_) => Reply::Default,
        };

        match reply {
            Reply::Handled(result) => result,
            Reply::Default => DefWindowProcW(hwnd, msg, wparam, lparam),
            Reply::MoveTo(pos) => {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    pos.x,
                    pos.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                LRESULT(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_to_work_area_keeps_offscreen_window_visible() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(clamp_to_work_area(-200, -50, 304, 168, work), (0, 0));
        assert_eq!(clamp_to_work_area(2500, 1500, 304, 168, work), (1616, 872));
    }
}
