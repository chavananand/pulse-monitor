//! Visual design tokens: restrained dark glass palette, typography, and layout geometry.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub const WIDGET_WIDTH: f32 = 304.0;
pub const COMPACT_HEIGHT: f32 = 168.0;
pub const EXPANDED_HEIGHT: f32 = 292.0;

pub const OUTER_PAD_X: f32 = 12.0;
pub const OUTER_PAD_TOP: f32 = 10.0;
pub const SECTION_TOP_Y: f32 = 36.0;
pub const SECTION_GAP: f32 = 5.0;

pub const COMPACT_CARD_HEIGHT: f32 = 38.0;
pub const EXPANDED_CARD_HEIGHT: f32 = 78.0;
pub const CARD_RADIUS: f32 = 7.0;
pub const WINDOW_CORNER_RADIUS: f32 = 8.0;

pub const TOGGLE_RECT_RIGHT_INSET: f32 = 10.0;
pub const TOGGLE_WIDTH: f32 = 26.0;
pub const TOGGLE_HEIGHT: f32 = 20.0;

pub const HIGH_LOAD_THRESHOLD: f32 = 85.0;

pub const FONT_PRIMARY: &str = "Segoe UI Variable Text";
pub const FONT_FALLBACK: &str = "Segoe UI";

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub struct Palette;

impl Palette {
    // Backdrop tint over Windows 11 Acrylic (and rich opaque-ish fallback when disabled)
    pub const BACKDROP_ACRYLIC: D2D1_COLOR_F = rgba(16, 18, 24, 0.72);
    pub const BACKDROP_FALLBACK: D2D1_COLOR_F = rgba(18, 20, 27, 0.94);

    // Subtle glass edges and card wells
    pub const OUTER_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.11);
    pub const CARD_BG: D2D1_COLOR_F = rgba(255, 255, 255, 0.035);
    pub const CARD_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.055);
    pub const HOVER_PILL: D2D1_COLOR_F = rgba(255, 255, 255, 0.09);

    // Text hierarchy
    pub const TEXT_PRIMARY: D2D1_COLOR_F = rgba(243, 244, 246, 0.96);
    pub const TEXT_SECONDARY: D2D1_COLOR_F = rgba(156, 163, 175, 0.88);
    pub const TEXT_MUTED: D2D1_COLOR_F = rgba(115, 123, 138, 0.80);

    // Progress tracks
    pub const TRACK_BG: D2D1_COLOR_F = rgba(255, 255, 255, 0.085);

    // Restrained macOS-inspired accents
    pub const CPU_ACCENT: D2D1_COLOR_F = rgba(96, 165, 250, 0.95);
    pub const GPU_ACCENT: D2D1_COLOR_F = rgba(52, 211, 153, 0.95);
    pub const RAM_ACCENT: D2D1_COLOR_F = rgba(167, 139, 250, 0.95);
    pub const WARN_ACCENT: D2D1_COLOR_F = rgba(245, 158, 11, 0.95);
    pub const LIVE_DOT: D2D1_COLOR_F = rgba(52, 211, 153, 0.90);
}

#[derive(Debug, Clone, Copy)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

pub fn toggle_button_rect() -> RectF {
    let right = WIDGET_WIDTH - TOGGLE_RECT_RIGHT_INSET;
    let left = right - TOGGLE_WIDTH;
    let top = OUTER_PAD_TOP;
    let bottom = top + TOGGLE_HEIGHT;
    RectF {
        left,
        top,
        right,
        bottom,
    }
}
