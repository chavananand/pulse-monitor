//! Visual design tokens: "pulse lines" on dark glass.
//!
//! Three open rows (no cards) on one acrylic plate. Each row is a quiet label, a large
//! light numeral, and a live trace of its recent history. Color is information, not
//! decoration: a trace is calm teal at low load and warms through amber to coral as
//! load rises, the same scale for every metric.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub const WIDGET_WIDTH: f32 = 300.0;
pub const PAD_X: f32 = 16.0;
pub const WINDOW_CORNER_RADIUS: f32 = 8.0;

/// Slim top strip holding the status dot and the expand chevron.
pub const HEADER_HEIGHT: f32 = 20.0;
/// One metric row in compact view: label, numeral, meta line and trace.
pub const ROW_HEIGHT: f32 = 50.0;
/// Extra height per row in expanded view, for the details line.
pub const ROW_DETAIL_HEIGHT: f32 = 18.0;
pub const ROW_GAP: f32 = 8.0;
pub const BOTTOM_PAD: f32 = 10.0;
/// Height of a row's trace band, at the bottom of the row.
pub const TRACE_HEIGHT: f32 = 16.0;

pub const COMPACT_HEIGHT: f32 = HEADER_HEIGHT + 3.0 * ROW_HEIGHT + 2.0 * ROW_GAP + BOTTOM_PAD;
pub const EXPANDED_HEIGHT: f32 = COMPACT_HEIGHT + 3.0 * ROW_DETAIL_HEIGHT;

pub const TOGGLE_RECT_RIGHT_INSET: f32 = 8.0;
pub const TOGGLE_WIDTH: f32 = 24.0;
pub const TOGGLE_HEIGHT: f32 = 18.0;
pub const TOGGLE_TOP: f32 = 2.0;

/// Body text: labels, meta and details.
pub const FONT_TEXT: &str = "Segoe UI Variable Text";
/// Numerals: the display optical size reads cleaner at large sizes and light weights.
pub const FONT_DISPLAY: &str = "Segoe UI Variable Display";
/// Windows 10 and older Windows 11 builds without Segoe UI Variable.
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
    /// Smoke tint over Windows 11 Acrylic; denser fallback when transparency is off.
    pub const PLATE_ACRYLIC: D2D1_COLOR_F = rgba(12, 14, 18, 0.62);
    pub const PLATE_FALLBACK: D2D1_COLOR_F = rgba(16, 18, 23, 0.94);
    pub const OUTER_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.08);
    pub const HOVER_PILL: D2D1_COLOR_F = rgba(255, 255, 255, 0.08);

    /// Numerals: the brightest thing on the plate.
    pub const INK: D2D1_COLOR_F = rgba(241, 243, 245, 0.96);
    /// Row labels.
    pub const MIST: D2D1_COLOR_F = rgba(163, 172, 184, 0.92);
    /// Meta and details lines, missing values.
    pub const FAINT: D2D1_COLOR_F = rgba(112, 121, 134, 0.90);
    /// Floor line under each trace, so an idle trace still has a ground.
    pub const BASELINE: D2D1_COLOR_F = rgba(255, 255, 255, 0.07);
    /// Top of the area under a trace; fades to clear at the baseline.
    pub const TRACE_FILL_TOP: D2D1_COLOR_F = rgba(255, 255, 255, 0.10);

    /// Load scale, shared by every metric.
    pub const CALM: D2D1_COLOR_F = rgba(124, 207, 196, 1.0);
    pub const WARM: D2D1_COLOR_F = rgba(240, 193, 119, 1.0);
    pub const HOT: D2D1_COLOR_F = rgba(240, 138, 126, 1.0);
}

/// Load (0-100 %) to trace color: calm up to 55 %, warming to amber by 78 %, coral by
/// 95 %. Continuous, so an animated value never snaps between colors.
pub fn load_color(pct: f32) -> D2D1_COLOR_F {
    const STOPS: [(f32, D2D1_COLOR_F); 4] = [
        (0.0, Palette::CALM),
        (55.0, Palette::CALM),
        (78.0, Palette::WARM),
        (95.0, Palette::HOT),
    ];
    let pct = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    for pair in STOPS.windows(2) {
        let ((p0, c0), (p1, c1)) = (pair[0], pair[1]);
        if pct <= p1 {
            let t = ((pct - p0) / (p1 - p0)).clamp(0.0, 1.0);
            return lerp_color(c0, c1, t);
        }
    }
    Palette::HOT
}

fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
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
    RectF {
        left: right - TOGGLE_WIDTH,
        top: TOGGLE_TOP,
        right,
        bottom: TOGGLE_TOP + TOGGLE_HEIGHT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: D2D1_COLOR_F, b: D2D1_COLOR_F) -> bool {
        (a.r - b.r).abs() < 1e-4 && (a.g - b.g).abs() < 1e-4 && (a.b - b.b).abs() < 1e-4
    }

    #[test]
    fn load_color_follows_calm_warm_hot_scale() {
        assert!(same(load_color(0.0), Palette::CALM));
        assert!(same(load_color(40.0), Palette::CALM));
        assert!(same(load_color(78.0), Palette::WARM));
        assert!(same(load_color(95.0), Palette::HOT));
        assert!(same(load_color(100.0), Palette::HOT));
        assert!(same(load_color(f32::NAN), Palette::CALM));
    }

    #[test]
    fn load_color_is_continuous() {
        let mut prev = load_color(0.0);
        for i in 1..=1000 {
            let c = load_color(i as f32 / 10.0);
            let jump = (c.r - prev.r).abs() + (c.g - prev.g).abs() + (c.b - prev.b).abs();
            assert!(jump < 0.02, "color jumps at {}%", i as f32 / 10.0);
            prev = c;
        }
    }

    #[test]
    fn heights_fit_rows() {
        assert_eq!(COMPACT_HEIGHT, 196.0);
        assert_eq!(EXPANDED_HEIGHT, 250.0);
    }
}
