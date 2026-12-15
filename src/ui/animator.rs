//! Bounded cubic ease-out interpolator so animations settle cleanly to 0% idle CPU.

use crate::hardware::HardwareSnapshot;

const METRIC_DURATION_MS: u64 = 260;
const EXPAND_DURATION_MS: u64 = 220;
const HOVER_DURATION_MS: u64 = 140;

#[derive(Debug, Clone, Copy)]
struct Tween {
    start: f32,
    current: f32,
    target: f32,
    start_ms: u64,
    duration_ms: u64,
    active: bool,
}

impl Tween {
    fn new(initial: f32, duration_ms: u64) -> Self {
        Self {
            start: initial,
            current: initial,
            target: initial,
            start_ms: 0,
            duration_ms,
            active: false,
        }
    }

    fn set_target(&mut self, target: f32, now_ms: u64) {
        if (self.target - target).abs() < 0.001 && !self.active {
            return;
        }
        if (self.current - target).abs() < 0.001 {
            self.current = target;
            self.target = target;
            self.active = false;
            return;
        }
        self.start = self.current;
        self.target = target;
        self.start_ms = now_ms;
        self.active = true;
    }

    fn advance(&mut self, now_ms: u64) -> bool {
        if !self.active {
            return false;
        }
        let elapsed = now_ms.saturating_sub(self.start_ms);
        if elapsed >= self.duration_ms {
            self.current = self.target;
            self.active = false;
            return false;
        }
        let t = elapsed as f32 / self.duration_ms as f32;
        let eased = 1.0 - (1.0 - t).powi(3);
        self.current = self.start + (self.target - self.start) * eased;
        true
    }
}

#[derive(Debug, Clone)]
pub struct UiAnimator {
    cpu_pct: Tween,
    gpu_pct: Tween,
    ram_pct: Tween,
    expand_progress: Tween,
    toggle_hover: Tween,
    /// Pointer anywhere over the widget: reveals the expand handle.
    widget_hover: Tween,
}

impl UiAnimator {
    pub fn new(expanded: bool) -> Self {
        let initial_expand = if expanded { 1.0 } else { 0.0 };
        Self {
            cpu_pct: Tween::new(0.0, METRIC_DURATION_MS),
            gpu_pct: Tween::new(0.0, METRIC_DURATION_MS),
            ram_pct: Tween::new(0.0, METRIC_DURATION_MS),
            expand_progress: Tween::new(initial_expand, EXPAND_DURATION_MS),
            toggle_hover: Tween::new(0.0, HOVER_DURATION_MS),
            widget_hover: Tween::new(0.0, HOVER_DURATION_MS),
        }
    }

    pub fn set_snapshot(&mut self, snapshot: &HardwareSnapshot, now_ms: u64) {
        self.cpu_pct
            .set_target(snapshot.cpu.utilization_pct.unwrap_or(0.0), now_ms);
        self.gpu_pct
            .set_target(snapshot.gpu.utilization_pct.unwrap_or(0.0), now_ms);
        self.ram_pct
            .set_target(snapshot.memory.utilization_pct.unwrap_or(0.0), now_ms);
    }

    pub fn set_expanded(&mut self, expanded: bool, now_ms: u64) {
        self.expand_progress
            .set_target(if expanded { 1.0 } else { 0.0 }, now_ms);
    }

    pub fn set_toggle_hovered(&mut self, hovered: bool, now_ms: u64) {
        self.toggle_hover
            .set_target(if hovered { 1.0 } else { 0.0 }, now_ms);
    }

    pub fn set_widget_hovered(&mut self, hovered: bool, now_ms: u64) {
        self.widget_hover
            .set_target(if hovered { 1.0 } else { 0.0 }, now_ms);
    }

    /// Advances active tweens; returns `true` if another animation frame is needed.
    pub fn advance(&mut self, now_ms: u64) -> bool {
        let mut active = false;
        active |= self.cpu_pct.advance(now_ms);
        active |= self.gpu_pct.advance(now_ms);
        active |= self.ram_pct.advance(now_ms);
        active |= self.expand_progress.advance(now_ms);
        active |= self.toggle_hover.advance(now_ms);
        active |= self.widget_hover.advance(now_ms);
        active
    }

    pub fn cpu_pct(&self) -> f32 {
        self.cpu_pct.current
    }

    pub fn gpu_pct(&self) -> f32 {
        self.gpu_pct.current
    }

    pub fn ram_pct(&self) -> f32 {
        self.ram_pct.current
    }

    pub fn expand_progress(&self) -> f32 {
        self.expand_progress.current
    }

    pub fn toggle_hover(&self) -> f32 {
        self.toggle_hover.current
    }

    pub fn widget_hover(&self) -> f32 {
        self.widget_hover.current
    }

    pub fn is_animating(&self) -> bool {
        self.cpu_pct.active
            || self.gpu_pct.active
            || self.ram_pct.active
            || self.expand_progress.active
            || self.toggle_hover.active
            || self.widget_hover.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animator_settles_after_duration() {
        let mut anim = UiAnimator::new(false);
        anim.set_expanded(true, 100);
        assert!(anim.advance(200));
        assert!(anim.expand_progress() > 0.0 && anim.expand_progress() < 1.0);
        assert!(!anim.advance(400));
        assert_eq!(anim.expand_progress(), 1.0);
    }
}
