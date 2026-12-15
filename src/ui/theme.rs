//! Visual design tokens: "pulse lines" on glass.
//!
//! Three open rows on one acrylic plate. Each row is a quiet label, a large light
//! numeral, and a live trace of its recent history. Color is information: a trace is
//! calm (the Windows accent) at low load and warms through amber to coral as load
//! rises, the same scale for every metric. Dark and light glass follow the Windows
//! app theme.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::platform::system_theme::{Rgb, SystemTheme, is_warm_hue};

pub const WIDGET_WIDTH: f32 = 300.0;
pub const PAD_X: f32 = 16.0;
pub const WINDOW_CORNER_RADIUS: f32 = 8.0;

/// Space above the header.
pub const TOP_PAD: f32 = 12.0;
/// Header band: time and day on the left, weather on the right.
pub const HEADER_HEIGHT: f32 = 26.0;
/// One metric row in compact view: label, numeral, meta line and trace.
pub const ROW_HEIGHT: f32 = 50.0;
/// Extra height per row in expanded view, for the details line.
pub const ROW_DETAIL_HEIGHT: f32 = 18.0;
pub const ROW_GAP: f32 = 8.0;
/// Space below the last row; the expand handle appears here on hover.
pub const BOTTOM_PAD: f32 = 16.0;
/// Height of a row's trace band, at the bottom of the row.
pub const TRACE_HEIGHT: f32 = 16.0;
/// Depth of the light sheen at the top of the plate.
pub const SHEEN_DEPTH: f32 = 64.0;

/// Mini view: the header, then one strip with three columns.
pub const MINI_HEADER_TOP: f32 = 8.0;
pub const MINI_STRIP_TOP: f32 = 28.0;
pub const MINI_HEIGHT: f32 = MINI_STRIP_TOP + 48.0;
pub const MINI_COL_GAP: f32 = 14.0;
pub const MINI_TRACE_HEIGHT: f32 = 9.0;

pub const COMPACT_HEIGHT: f32 =
    TOP_PAD + HEADER_HEIGHT + 3.0 * ROW_HEIGHT + 2.0 * ROW_GAP + BOTTOM_PAD;
pub const EXPANDED_HEIGHT: f32 = COMPACT_HEIGHT + 3.0 * ROW_DETAIL_HEIGHT;

pub const TOGGLE_WIDTH: f32 = 30.0;
pub const TOGGLE_HEIGHT: f32 = 14.0;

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

/// Every color the widget draws with, for one theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeColors {
    /// Tint over Windows Acrylic; denser fallback when transparency is off.
    pub plate_acrylic: D2D1_COLOR_F,
    pub plate_fallback: D2D1_COLOR_F,
    /// Light catching the top of the plate, fading out by `SHEEN_DEPTH`.
    pub sheen_top: D2D1_COLOR_F,
    /// Outer edge, brighter at the top where light hits the glass.
    pub edge_top: D2D1_COLOR_F,
    pub edge_bottom: D2D1_COLOR_F,
    /// Faint line just inside the edge, for the thickness of the glass.
    pub inner_edge: D2D1_COLOR_F,
    pub hover_pill: D2D1_COLOR_F,
    /// Numerals: the strongest thing on the plate.
    pub ink: D2D1_COLOR_F,
    /// Row labels.
    pub mist: D2D1_COLOR_F,
    /// Meta and details lines, missing values, the expand handle.
    pub faint: D2D1_COLOR_F,
    /// Floor line under each trace, so an idle trace still has a ground.
    pub baseline: D2D1_COLOR_F,
    /// Opacity at the top of the load-tinted area under a trace; fades to clear.
    pub trace_tint_alpha: f32,
    /// Opacity of the warm sheen and edge at full ambient warmth.
    pub warmth_alpha: f32,
    /// Load scale.
    pub calm: D2D1_COLOR_F,
    pub warm: D2D1_COLOR_F,
    pub hot: D2D1_COLOR_F,
}

/// Teal used for "calm" when the accent is unavailable or itself warm.
const DARK_CALM: D2D1_COLOR_F = rgba(124, 207, 196, 1.0);
const LIGHT_CALM: D2D1_COLOR_F = rgba(14, 128, 116, 1.0);

impl ThemeColors {
    /// Colors for the current Windows theme and accent.
    pub fn for_system(system: SystemTheme) -> Self {
        let accent = system.accent.filter(|c| !is_warm_hue(*c)).map(rgb_color);
        if system.light {
            Self::light(accent)
        } else {
            Self::dark(accent)
        }
    }

    pub fn dark(calm: Option<D2D1_COLOR_F>) -> Self {
        Self {
            plate_acrylic: rgba(12, 14, 18, 0.62),
            plate_fallback: rgba(16, 18, 23, 0.94),
            sheen_top: rgba(255, 255, 255, 0.06),
            edge_top: rgba(255, 255, 255, 0.20),
            edge_bottom: rgba(255, 255, 255, 0.06),
            inner_edge: rgba(255, 255, 255, 0.035),
            hover_pill: rgba(255, 255, 255, 0.08),
            ink: rgba(241, 243, 245, 0.96),
            mist: rgba(163, 172, 184, 0.92),
            faint: rgba(112, 121, 134, 0.90),
            baseline: rgba(255, 255, 255, 0.07),
            trace_tint_alpha: 0.20,
            warmth_alpha: 0.22,
            calm: calm.unwrap_or(DARK_CALM),
            warm: rgba(240, 193, 119, 1.0),
            hot: rgba(240, 138, 126, 1.0),
        }
    }

    pub fn light(calm: Option<D2D1_COLOR_F>) -> Self {
        Self {
            plate_acrylic: rgba(246, 247, 249, 0.66),
            plate_fallback: rgba(243, 244, 246, 0.96),
            sheen_top: rgba(255, 255, 255, 0.45),
            edge_top: rgba(255, 255, 255, 0.85),
            edge_bottom: rgba(0, 0, 0, 0.10),
            inner_edge: rgba(255, 255, 255, 0.40),
            hover_pill: rgba(0, 0, 0, 0.06),
            ink: rgba(24, 28, 33, 0.95),
            mist: rgba(74, 84, 96, 0.95),
            faint: rgba(104, 113, 125, 0.95),
            baseline: rgba(0, 0, 0, 0.09),
            trace_tint_alpha: 0.16,
            warmth_alpha: 0.30,
            calm: calm.unwrap_or(LIGHT_CALM),
            warm: rgba(196, 128, 22, 1.0),
            hot: rgba(205, 78, 64, 1.0),
        }
    }

    /// Load (0-100 %) to trace color: calm up to 55 %, warming to amber by 78 %, coral
    /// by 95 %. Continuous, so an animated value never snaps between colors.
    pub fn load_color(&self, pct: f32) -> D2D1_COLOR_F {
        let stops = [
            (0.0, self.calm),
            (55.0, self.calm),
            (78.0, self.warm),
            (95.0, self.hot),
        ];
        let pct = if pct.is_finite() {
            pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        for pair in stops.windows(2) {
            let ((p0, c0), (p1, c1)) = (pair[0], pair[1]);
            if pct <= p1 {
                let t = ((pct - p0) / (p1 - p0)).clamp(0.0, 1.0);
                return lerp_color(c0, c1, t);
            }
        }
        self.hot
    }
}

/// How warm the glass looks: 0 below 60 % peak load, rising smoothly to 1 at 95 %.
pub fn ambient_warmth(peak_pct: f32) -> f32 {
    if !peak_pct.is_finite() {
        return 0.0;
    }
    let t = ((peak_pct - 60.0) / 35.0).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rgb_color(c: Rgb) -> D2D1_COLOR_F {
    rgba(c.0, c.1, c.2, 1.0)
}

/// Blends two colors around the color wheel (shortest way), so blue to amber passes
/// through green and yellow instead of muddy grey. Saturation, lightness and alpha
/// blend linearly.
fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let (ha, sa, la) = rgb_to_hsl(a);
    let (hb, sb, lb) = rgb_to_hsl(b);
    let mut dh = hb - ha;
    if dh > 180.0 {
        dh -= 360.0;
    } else if dh < -180.0 {
        dh += 360.0;
    }
    let h = (ha + dh * t).rem_euclid(360.0);
    let (r, g, bl) = hsl_to_rgb(h, sa + (sb - sa) * t, la + (lb - la) * t);
    D2D1_COLOR_F {
        r,
        g,
        b: bl,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Hue in degrees, saturation and lightness in 0..=1.
fn rgb_to_hsl(c: D2D1_COLOR_F) -> (f32, f32, f32) {
    let max = c.r.max(c.g).max(c.b);
    let min = c.r.min(c.g).min(c.b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == c.r {
        60.0 * ((c.g - c.b) / d).rem_euclid(6.0)
    } else if max == c.g {
        60.0 * ((c.b - c.r) / d + 2.0)
    } else {
        60.0 * ((c.r - c.g) / d + 4.0)
    };
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c * 0.5;
    let (r, g, b) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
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

/// Expand handle: centered in the bottom padding of a widget `height` DIPs tall.
pub fn toggle_button_rect(height: f32) -> RectF {
    let left = (WIDGET_WIDTH - TOGGLE_WIDTH) * 0.5;
    let top = height - BOTTOM_PAD + (BOTTOM_PAD - TOGGLE_HEIGHT) * 0.5;
    RectF {
        left,
        top,
        right: left + TOGGLE_WIDTH,
        bottom: top + TOGGLE_HEIGHT,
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
        let c = ThemeColors::dark(None);
        assert!(same(c.load_color(0.0), c.calm));
        assert!(same(c.load_color(40.0), c.calm));
        assert!(same(c.load_color(78.0), c.warm));
        assert!(same(c.load_color(95.0), c.hot));
        assert!(same(c.load_color(100.0), c.hot));
        assert!(same(c.load_color(f32::NAN), c.calm));
    }

    #[test]
    fn load_color_is_continuous() {
        for colors in [ThemeColors::dark(None), ThemeColors::light(None)] {
            let mut prev = colors.load_color(0.0);
            for i in 1..=1000 {
                let c = colors.load_color(i as f32 / 10.0);
                let jump = (c.r - prev.r).abs() + (c.g - prev.g).abs() + (c.b - prev.b).abs();
                assert!(jump < 0.02, "color jumps at {}%", i as f32 / 10.0);
                prev = c;
            }
        }
    }

    #[test]
    fn accent_becomes_calm_unless_it_is_warm() {
        let blue = SystemTheme {
            light: false,
            accent: Some(Rgb(0x4C, 0xC2, 0xFF)),
        };
        assert!(same(
            ThemeColors::for_system(blue).calm,
            rgba(0x4C, 0xC2, 0xFF, 1.0)
        ));

        let orange = SystemTheme {
            light: false,
            accent: Some(Rgb(0xF7, 0x63, 0x0C)),
        };
        assert!(same(ThemeColors::for_system(orange).calm, DARK_CALM));
    }

    #[test]
    fn light_mode_uses_dark_ink() {
        let light = ThemeColors::for_system(SystemTheme {
            light: true,
            accent: None,
        });
        assert!(light.ink.r < 0.2, "dark text on light glass");
        assert!(same(light.calm, LIGHT_CALM));
    }

    /// Blue accent to amber must stay vivid on the way: no grey middle.
    #[test]
    fn calm_to_warm_blend_stays_saturated() {
        let colors = ThemeColors::dark(Some(rgba(0x4C, 0xC2, 0xFF, 1.0)));
        for pct in [60.0, 63.0, 66.0, 70.0, 74.0] {
            let (_, s, _) = rgb_to_hsl(colors.load_color(pct));
            assert!(s > 0.6, "{pct}% is washed out (saturation {s:.2})");
        }
    }

    #[test]
    fn hsl_round_trips() {
        for c in [
            rgba(0x4C, 0xC2, 0xFF, 1.0),
            rgba(240, 193, 119, 1.0),
            rgba(14, 128, 116, 1.0),
        ] {
            let (h, s, l) = rgb_to_hsl(c);
            let (r, g, b) = hsl_to_rgb(h, s, l);
            assert!((r - c.r).abs() < 1e-4 && (g - c.g).abs() < 1e-4 && (b - c.b).abs() < 1e-4);
        }
    }

    #[test]
    fn ambient_warmth_starts_at_60_and_saturates_at_95() {
        assert_eq!(ambient_warmth(10.0), 0.0);
        assert_eq!(ambient_warmth(60.0), 0.0);
        assert!(ambient_warmth(78.0) > 0.3 && ambient_warmth(78.0) < 0.7);
        assert_eq!(ambient_warmth(95.0), 1.0);
        assert_eq!(ambient_warmth(100.0), 1.0);
        assert_eq!(ambient_warmth(f32::NAN), 0.0);
    }

    #[test]
    fn heights_fit_rows_and_handle_sits_in_bottom_pad() {
        assert_eq!(COMPACT_HEIGHT, 220.0);
        assert_eq!(EXPANDED_HEIGHT, 274.0);
        assert_eq!(MINI_HEIGHT, 76.0);
        let r = toggle_button_rect(COMPACT_HEIGHT);
        assert!(r.top >= COMPACT_HEIGHT - BOTTOM_PAD && r.bottom <= COMPACT_HEIGHT);
        assert!(((r.left + r.right) * 0.5 - WIDGET_WIDTH * 0.5).abs() < 0.01);
    }
}
