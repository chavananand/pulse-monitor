//! Detects when other windows completely cover the widget, so it can stop polling and
//! drawing while nobody can see it.
//!
//! Checks run on Windows' own window events (foreground change, minimize/restore,
//! show/hide, end of a move or resize, cloak/uncloak), coalesced into one check per
//! 150 ms. Object location changes are deliberately not hooked: they also fire for
//! every mouse move system-wide and would cost more than pausing saves. A check that
//! misses an event only delays pausing; while covered, the window re-checks on a slow
//! timer so it can never stay frozen once revealed.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_UNCLOAKED,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART,
    EVENT_SYSTEM_MOVESIZEEND, EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor,
    GetLayeredWindowAttributes, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, SetTimer,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

/// Timer id the window uses for occlusion checks.
pub const TIMER_OCCLUSION: usize = 4;
/// Delay that coalesces a burst of window events into one check.
const CHECK_DELAY_MS: u32 = 150;

static WIDGET_HWND: AtomicIsize = AtomicIsize::new(0);
static CHECK_PENDING: AtomicBool = AtomicBool::new(false);

/// Whether `target` is entirely covered by `covers`.
pub fn fully_covered(target: RECT, covers: &[RECT]) -> bool {
    if is_empty(target) {
        return false;
    }
    let mut visible = vec![target];
    for cover in covers.iter().copied().filter(|r| !is_empty(*r)) {
        let mut next = Vec::with_capacity(visible.len() * 2);
        for piece in visible {
            subtract(piece, cover, &mut next);
        }
        visible = next;
        if visible.is_empty() {
            return true;
        }
    }
    false
}

fn is_empty(r: RECT) -> bool {
    r.right <= r.left || r.bottom <= r.top
}

/// Pushes the parts of `a` outside `b` (up to four rectangles) onto `out`.
fn subtract(a: RECT, b: RECT, out: &mut Vec<RECT>) {
    let overlap = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    if is_empty(overlap) {
        out.push(a);
        return;
    }
    let parts = [
        RECT {
            bottom: overlap.top,
            ..a
        }, // above
        RECT {
            top: overlap.bottom,
            ..a
        }, // below
        RECT {
            top: overlap.top,
            bottom: overlap.bottom,
            right: overlap.left,
            ..a
        }, // left
        RECT {
            top: overlap.top,
            bottom: overlap.bottom,
            left: overlap.right,
            ..a
        }, // right
    ];
    out.extend(parts.into_iter().filter(|r| !is_empty(*r)));
}

/// Whether windows above `hwnd` in the z-order hide it completely. Ignores windows that
/// are invisible, minimized, cloaked (other virtual desktops, suspended UWP apps),
/// click-through overlays, and the widget's own process.
pub fn is_fully_covered(hwnd: HWND) -> bool {
    let mut target = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut target) }.is_err() {
        return false;
    }
    let mut scan = Scan {
        widget: hwnd,
        own_pid: std::process::id(),
        covers: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(collect_covers), LPARAM(&raw mut scan as isize));
    }
    fully_covered(target, &scan.covers)
}

struct Scan {
    widget: HWND,
    own_pid: u32,
    covers: Vec<RECT>,
}

/// `EnumWindows` lists top-level windows from the top of the z-order down; everything
/// before the widget is above it.
unsafe extern "system" fn collect_covers(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let scan = &mut *(lparam.0 as *mut Scan);
        if hwnd == scan.widget {
            return BOOL(0); // Reached the widget: stop.
        }
        if let Some(rect) = covering_rect(hwnd, scan.own_pid) {
            scan.covers.push(rect);
        }
        BOOL(1)
    }
}

unsafe fn covering_rect(hwnd: HWND, own_pid: u32) -> Option<RECT> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == own_pid {
            return None;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ex_style & WS_EX_TRANSPARENT.0 as isize != 0 {
            return None; // Click-through overlays don't hide what's under them.
        }
        if ex_style & WS_EX_LAYERED.0 as isize != 0 && !layered_window_is_opaque(hwnd) {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        // The visible frame, without the invisible resize borders and drop shadow.
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut rect).ok()?;
        }
        Some(rect)
    }
}

/// Whether a layered window really hides what is behind it. Errs toward "not opaque":
/// a wrong "covered" would freeze a widget that is in plain sight, while a wrong
/// "visible" only keeps it polling. Invisible overlays (e.g. NVIDIA's full-screen
/// "GeForce Overlay", alpha 0), translucent and color-keyed windows, and per-pixel
/// layered windows (whose shape cannot be known) do not count.
unsafe fn layered_window_is_opaque(hwnd: HWND) -> bool {
    let mut key = Default::default();
    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let readable = unsafe {
        GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags))
    }
    .is_ok();
    readable && flags.0 & LWA_COLORKEY.0 == 0 && (flags.0 & LWA_ALPHA.0 == 0 || alpha == 255)
}

/// Installed event hooks; unhooked on drop.
pub struct OcclusionHooks(Vec<HWINEVENTHOOK>);

impl Drop for OcclusionHooks {
    fn drop(&mut self) {
        for hook in self.0.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        WIDGET_HWND.store(0, Ordering::SeqCst);
    }
}

/// Hooks the window events after which coverage can change; each schedules a check on
/// `hwnd` via `TIMER_OCCLUSION`.
pub fn install_hooks(hwnd: HWND) -> OcclusionHooks {
    WIDGET_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE), // destroy, show, hide
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    let hooks = ranges
        .into_iter()
        .filter_map(|(min, max)| {
            let hook = unsafe {
                SetWinEventHook(
                    min,
                    max,
                    None,
                    Some(on_window_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            (!hook.is_invalid()).then_some(hook)
        })
        .collect();
    OcclusionHooks(hooks)
}

/// Marks the pending check as handled; call when `TIMER_OCCLUSION` fires.
pub fn check_started() {
    CHECK_PENDING.store(false, Ordering::SeqCst);
}

/// Schedules a coverage check unless one is already pending, so a burst of events
/// costs one check.
pub fn schedule_check(hwnd: HWND) {
    if !CHECK_PENDING.swap(true, Ordering::SeqCst) {
        unsafe {
            SetTimer(Some(hwnd), TIMER_OCCLUSION, CHECK_DELAY_MS, None);
        }
    }
}

unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only whole top-level windows matter (OBJID_WINDOW, CHILDID_SELF); this skips
    // cursor, caret and child-control events.
    if id_object != 0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return;
    }
    let widget = WIDGET_HWND.load(Ordering::SeqCst);
    if widget != 0 {
        schedule_check(HWND(widget as *mut core::ffi::c_void));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn one_window_over_everything_covers() {
        assert!(fully_covered(r(100, 100, 400, 300), &[r(0, 0, 1920, 1080)]));
    }

    #[test]
    fn partial_overlap_leaves_widget_visible() {
        assert!(!fully_covered(r(100, 100, 400, 300), &[r(0, 0, 300, 1080)]));
        assert!(!fully_covered(r(100, 100, 400, 300), &[]));
    }

    #[test]
    fn several_windows_together_can_cover() {
        let target = r(100, 100, 400, 300);
        let left_half = r(0, 0, 250, 1080);
        let right_half = r(250, 0, 1920, 1080);
        assert!(fully_covered(target, &[left_half, right_half]));
        let top = r(0, 0, 1920, 200);
        let bottom_gap = r(0, 210, 1920, 1080);
        assert!(
            !fully_covered(target, &[top, bottom_gap]),
            "a 10 px strip still shows"
        );
    }

    #[test]
    fn empty_rects_are_ignored() {
        assert!(!fully_covered(r(0, 0, 0, 0), &[r(0, 0, 100, 100)]));
        assert!(!fully_covered(r(0, 0, 50, 50), &[r(10, 10, 10, 10)]));
    }
}
