//! Direct2D + DirectWrite + DirectComposition hardware-accelerated widget renderer.
//!
//! Hot-path rule: drawing a frame creates no COM objects. Text layouts are cached per
//! on-screen slot and rebuilt only when their string changes; sparkline geometry is
//! cached per series in local coordinates and rebuilt only when its samples change;
//! gradient brushes are created once per accent.

use std::fmt::Write as _;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_QUADRATIC_BEZIER_SEGMENT, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory, ID2D1Factory1,
    ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionEffectGroup, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat, IDWriteTextLayout, IDWriteTypography,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2,
    IDXGISurface, IDXGISwapChain1,
};
use windows::core::{Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::hardware::GpuMetrics;
use crate::monitoring::{MonitorState, RingHistory, SPARKLINE_CAPACITY};
use crate::ui::animator::UiAnimator;
use crate::ui::theme::{
    self, CARD_RADIUS, COMPACT_CARD_HEIGHT, EXPANDED_CARD_HEIGHT, HIGH_LOAD_THRESHOLD,
    OUTER_PAD_TOP, OUTER_PAD_X, Palette, SECTION_GAP, SECTION_TOP_Y, WIDGET_WIDTH,
    WINDOW_CORNER_RADIUS,
};

/// Headline value shown when its sensor is unavailable. Secondary fields are omitted
/// instead, so the widget never shows "N/A".
const NO_VALUE: &str = "—";
/// Separator between secondary fields, e.g. "61°C  ·  5.2 / 8 GB".
const PART_SEPARATOR: &str = "  ·  ";

/// Appends `part` to `out`, preceded by a separator when `out` already has content.
fn push_part(out: &mut String, part: std::fmt::Arguments<'_>) {
    if !out.is_empty() {
        out.push_str(PART_SEPARATOR);
    }
    let _ = out.write_fmt(part);
}

/// GPU inline metadata: temperature and VRAM, each only when available.
fn format_gpu_meta(out: &mut String, gpu: &GpuMetrics) {
    if let Some(t) = gpu.temperature_c {
        push_part(out, format_args!("{t:.0}°C"));
    }
    match (gpu.vram_used_gb(), gpu.vram_total_gb()) {
        (Some(used), Some(total)) => push_part(out, format_args!("{used:.1} / {total:.0} GB")),
        (None, Some(total)) => push_part(out, format_args!("{total:.0} GB")),
        _ => {}
    }
}

/// Expanded detail line: clock and power, each only when available.
fn format_clock_power(out: &mut String, clock_mhz: Option<u32>, power_watts: Option<f32>) {
    match clock_mhz {
        Some(mhz) if mhz >= 1000 => {
            push_part(out, format_args!("{:.2} GHz", mhz as f32 / 1000.0));
        }
        Some(mhz) => push_part(out, format_args!("{mhz} MHz")),
        None => {}
    }
    if let Some(watts) = power_watts {
        push_part(out, format_args!("{watts:.0} W"));
    }
}

/// Sparkline height in DIPs. Fixed so gradient brushes can be built once in local space.
const SPARK_HEIGHT: f32 = 19.0;

// Card indices: select per-card text slots and sparkline caches.
const CARD_CPU: usize = 0;
const CARD_GPU: usize = 1;
const CARD_RAM: usize = 2;
const CARD_COUNT: usize = 3;

// Text slots. Each on-screen text position owns one cached layout, and always uses
// the same format, box size and typography, so only its string can invalidate it.
const SLOT_HEADER: usize = 0;
const FIELD_LABEL: usize = 0;
const FIELD_META: usize = 1;
const FIELD_VALUE: usize = 2;
const FIELD_DETAIL_LEFT: usize = 3;
const FIELD_DETAIL_RIGHT: usize = 4;
const FIELDS_PER_CARD: usize = 5;
const TEXT_SLOT_COUNT: usize = 1 + CARD_COUNT * FIELDS_PER_CARD;

const fn card_slot(card: usize, field: usize) -> usize {
    1 + card * FIELDS_PER_CARD + field
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Accent {
    Cpu,
    Gpu,
    Ram,
    Warn,
}

impl Accent {
    /// Card accent, switching to the warning accent under high load.
    fn for_load(normal: Accent, pct: f32) -> Accent {
        if pct >= HIGH_LOAD_THRESHOLD {
            Accent::Warn
        } else {
            normal
        }
    }

    fn color(self) -> D2D1_COLOR_F {
        match self {
            Accent::Cpu => Palette::CPU_ACCENT,
            Accent::Gpu => Palette::GPU_ACCENT,
            Accent::Ram => Palette::RAM_ACCENT,
            Accent::Warn => Palette::WARN_ACCENT,
        }
    }
}

#[derive(Clone, Copy)]
struct CardLayout {
    y: f32,
    w: f32,
    h: f32,
    expand: f32,
}

struct Brushes {
    backdrop_acrylic: ID2D1SolidColorBrush,
    backdrop_fallback: ID2D1SolidColorBrush,
    outer_border: ID2D1SolidColorBrush,
    card_bg: ID2D1SolidColorBrush,
    card_border: ID2D1SolidColorBrush,
    hover_pill: ID2D1SolidColorBrush,
    text_primary: ID2D1SolidColorBrush,
    text_secondary: ID2D1SolidColorBrush,
    text_muted: ID2D1SolidColorBrush,
    track_bg: ID2D1SolidColorBrush,
    cpu_accent: ID2D1SolidColorBrush,
    gpu_accent: ID2D1SolidColorBrush,
    ram_accent: ID2D1SolidColorBrush,
    warn_accent: ID2D1SolidColorBrush,
    live_dot: ID2D1SolidColorBrush,
    scratch: ID2D1SolidColorBrush,
    /// Sparkline area fills, top (0,0) to bottom (0, SPARK_HEIGHT) in local space.
    cpu_fill: ID2D1LinearGradientBrush,
    gpu_fill: ID2D1LinearGradientBrush,
    ram_fill: ID2D1LinearGradientBrush,
    warn_fill: ID2D1LinearGradientBrush,
}

impl Brushes {
    fn accent(&self, accent: Accent) -> &ID2D1SolidColorBrush {
        match accent {
            Accent::Cpu => &self.cpu_accent,
            Accent::Gpu => &self.gpu_accent,
            Accent::Ram => &self.ram_accent,
            Accent::Warn => &self.warn_accent,
        }
    }

    fn fill(&self, accent: Accent) -> &ID2D1LinearGradientBrush {
        match accent {
            Accent::Cpu => &self.cpu_fill,
            Accent::Gpu => &self.gpu_fill,
            Accent::Ram => &self.ram_fill,
            Accent::Warn => &self.warn_fill,
        }
    }
}

struct TextStyles {
    header: IDWriteTextFormat,
    section_label: IDWriteTextFormat,
    inline_meta: IDWriteTextFormat,
    value_right: IDWriteTextFormat,
    detail_left: IDWriteTextFormat,
    detail_right: IDWriteTextFormat,
    tabular: IDWriteTypography,
}

/// Last string drawn in a text slot and its layout.
#[derive(Default)]
struct CachedText {
    text: String,
    layout: Option<IDWriteTextLayout>,
}

/// Sparkline geometry in local coordinates, keyed by the samples it was built from.
struct SparkCache {
    data: [f32; SPARKLINE_CAPACITY],
    count: usize,
    width: f32,
    line: Option<ID2D1PathGeometry>,
    fill: Option<ID2D1PathGeometry>,
}

impl Default for SparkCache {
    fn default() -> Self {
        Self {
            data: [0.0; SPARKLINE_CAPACITY],
            count: 0,
            width: 0.0,
            line: None,
            fill: None,
        }
    }
}

impl SparkCache {
    fn matches(&self, samples: &[f32], width: f32) -> bool {
        self.line.is_some() && self.width == width && self.data[..self.count] == *samples
    }
}

/// Counts of objects created while drawing, used by tests to prove caching works.
#[cfg(test)]
#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct RenderStats {
    text_layouts_built: usize,
    sparklines_built: usize,
}

pub struct D2DRenderer {
    d2d_factory: ID2D1Factory1,
    d2d_ctx: ID2D1DeviceContext,
    dwrite_factory: IDWriteFactory,
    swap_chain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    opacity_effect: IDCompositionEffectGroup,
    last_opacity: f32,
    round_stroke: ID2D1StrokeStyle,
    brushes: Brushes,
    styles: TextStyles,
    scratch_str: String,
    scratch_utf16: Vec<u16>,
    spark_buf: [f32; SPARKLINE_CAPACITY],
    text_cache: [CachedText; TEXT_SLOT_COUNT],
    spark_cache: [SparkCache; CARD_COUNT],
    #[cfg(test)]
    stats: RenderStats,
}

impl D2DRenderer {
    pub fn new(hwnd: HWND, phys_w: u32, phys_h: u32, dpi: f32) -> Result<Self> {
        unsafe {
            let d3d_device = create_d3d_device()?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let dxgi_adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter.GetParent()?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device: ID2D1Device = d2d_factory.CreateDevice(&dxgi_device)?;
            let d2d_ctx: ID2D1DeviceContext =
                d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let dcomp_visual = dcomp_device.CreateVisual()?;

            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: phys_w.max(1),
                Height: phys_h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain =
                dxgi_factory.CreateSwapChainForComposition(&d3d_device, &sc_desc, None)?;
            dcomp_visual.SetContent(&swap_chain)?;
            let opacity_effect = dcomp_device.CreateEffectGroup()?;
            opacity_effect.SetOpacity2(1.0)?;
            dcomp_visual.SetEffect(&opacity_effect)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;

            bind_backbuffer(&d2d_ctx, &swap_chain, dpi)?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round_stroke = ID2D1Factory::CreateStrokeStyle(&d2d_factory, &stroke_props, None)?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brushes = create_brushes(&d2d_ctx)?;
            let styles = create_text_styles(&dwrite_factory)?;

            Ok(Self {
                d2d_factory,
                d2d_ctx,
                dwrite_factory,
                swap_chain,
                dcomp_device,
                dcomp_target,
                dcomp_visual,
                opacity_effect,
                last_opacity: 1.0,
                round_stroke,
                brushes,
                styles,
                scratch_str: String::with_capacity(64),
                scratch_utf16: Vec::with_capacity(64),
                spark_buf: [0.0; SPARKLINE_CAPACITY],
                text_cache: std::array::from_fn(|_| CachedText::default()),
                spark_cache: std::array::from_fn(|_| SparkCache::default()),
                #[cfg(test)]
                stats: RenderStats::default(),
            })
        }
    }

    pub fn set_opacity(&mut self, opacity: f32) -> Result<()> {
        let clamped = opacity.clamp(0.45, 1.0);
        if (clamped - self.last_opacity).abs() < 0.001 {
            return Ok(());
        }
        unsafe {
            self.opacity_effect.SetOpacity2(clamped)?;
            self.dcomp_device.Commit()?;
        }
        self.last_opacity = clamped;
        Ok(())
    }

    pub fn resize(&self, phys_w: u32, phys_h: u32, dpi: f32) -> Result<()> {
        unsafe {
            self.d2d_ctx.SetTarget(None);
            self.swap_chain.ResizeBuffers(
                2,
                phys_w.max(1),
                phys_h.max(1),
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            bind_backbuffer(&self.d2d_ctx, &self.swap_chain, dpi)?;
            Ok(())
        }
    }

    pub fn render(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        acrylic_active: bool,
        paused: bool,
        logical_height: f32,
    ) -> Result<()> {
        unsafe {
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let expand = animator.expand_progress();

            // 1. Background glass plate & 1px inner hairline border
            let bg_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: WIDGET_WIDTH,
                    bottom: logical_height,
                },
                radiusX: WINDOW_CORNER_RADIUS,
                radiusY: WINDOW_CORNER_RADIUS,
            };
            let bg_brush = if acrylic_active {
                &self.brushes.backdrop_acrylic
            } else {
                &self.brushes.backdrop_fallback
            };
            self.d2d_ctx.FillRoundedRectangle(&bg_rect, bg_brush);

            let border_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: WIDGET_WIDTH - 0.5,
                    bottom: logical_height - 0.5,
                },
                radiusX: WINDOW_CORNER_RADIUS - 0.5,
                radiusY: WINDOW_CORNER_RADIUS - 0.5,
            };
            self.d2d_ctx
                .DrawRoundedRectangle(&border_rect, &self.brushes.outer_border, 1.0, None);

            // 2. Header
            self.draw_header(animator.toggle_hover(), expand, state.initialized, paused)?;

            // 3. Three primary metric sections
            let card_h =
                COMPACT_CARD_HEIGHT + (EXPANDED_CARD_HEIGHT - COMPACT_CARD_HEIGHT) * expand;
            let card_w = WIDGET_WIDTH - OUTER_PAD_X * 2.0;

            let y_cpu = SECTION_TOP_Y;
            let y_gpu = y_cpu + card_h + SECTION_GAP;
            let y_ram = y_gpu + card_h + SECTION_GAP;

            let cpu_layout = CardLayout {
                y: y_cpu,
                w: card_w,
                h: card_h,
                expand,
            };
            let gpu_layout = CardLayout {
                y: y_gpu,
                ..cpu_layout
            };
            let ram_layout = CardLayout {
                y: y_ram,
                ..cpu_layout
            };
            self.draw_cpu_section(state, animator, cpu_layout)?;
            self.draw_gpu_section(state, animator, gpu_layout)?;
            self.draw_ram_section(state, animator, ram_layout)?;

            self.d2d_ctx.EndDraw(None, None)?;
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()?;
            self.dcomp_device.Commit()?;
            Ok(())
        }
    }

    unsafe fn draw_header(
        &mut self,
        toggle_hover: f32,
        expand: f32,
        initialized: bool,
        paused: bool,
    ) -> Result<()> {
        unsafe {
            // Subtle status indicator dot (mint when live, amber when paused, muted while sampling)
            let dot_center = Vector2 {
                x: OUTER_PAD_X + 3.0,
                y: OUTER_PAD_TOP + 10.0,
            };
            let dot = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: dot_center,
                radiusX: 2.5,
                radiusY: 2.5,
            };
            let dot_brush = if paused {
                &self.brushes.warn_accent
            } else if initialized {
                &self.brushes.live_dot
            } else {
                &self.brushes.text_muted
            };
            self.d2d_ctx.FillEllipse(&dot, dot_brush);

            // Minimal wordmark
            self.draw_text(
                SLOT_HEADER,
                "PULSE",
                OUTER_PAD_X + 11.0,
                OUTER_PAD_TOP + 2.5,
                80.0,
                16.0,
                &self.styles.header.clone(),
                &self.brushes.text_secondary.clone(),
                false,
            )?;

            // Compact / Expanded toggle button
            let tr = theme::toggle_button_rect();
            if toggle_hover > 0.01 {
                self.brushes.hover_pill.SetOpacity(toggle_hover);
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: tr.left,
                        top: tr.top,
                        right: tr.right,
                        bottom: tr.bottom,
                    },
                    radiusX: 5.0,
                    radiusY: 5.0,
                };
                self.d2d_ctx
                    .FillRoundedRectangle(&pill, &self.brushes.hover_pill);
            }

            // Vector chevron that smoothly flips from down (compact) to up (expanded)
            let cx = (tr.left + tr.right) * 0.5;
            let cy = (tr.top + tr.bottom) * 0.5;
            let dy = 2.0 * (1.0 - 2.0 * expand); // +2 when down, -2 when up
            let dx = 3.8;
            let stroke_brush = if toggle_hover > 0.5 {
                &self.brushes.text_primary
            } else {
                &self.brushes.text_secondary
            };

            self.d2d_ctx.DrawLine(
                Vector2 {
                    x: cx - dx,
                    y: cy - dy * 0.5,
                },
                Vector2 {
                    x: cx,
                    y: cy + dy * 0.5,
                },
                stroke_brush,
                1.35,
                &self.round_stroke,
            );
            self.d2d_ctx.DrawLine(
                Vector2 {
                    x: cx,
                    y: cy + dy * 0.5,
                },
                Vector2 {
                    x: cx + dx,
                    y: cy - dy * 0.5,
                },
                stroke_brush,
                1.35,
                &self.round_stroke,
            );

            Ok(())
        }
    }

    unsafe fn draw_card_frame(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: CARD_RADIUS,
                radiusY: CARD_RADIUS,
            };
            self.d2d_ctx
                .FillRoundedRectangle(&rr, &self.brushes.card_bg);
            self.d2d_ctx
                .DrawRoundedRectangle(&rr, &self.brushes.card_border, 1.0, None);
        }
    }

    unsafe fn draw_progress_bar(&self, x: f32, y: f32, w: f32, pct: f32, accent: Accent) {
        unsafe {
            let h = 3.5;
            let r = h * 0.5;
            let track = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: r,
                radiusY: r,
            };
            self.d2d_ctx
                .FillRoundedRectangle(&track, &self.brushes.track_bg);

            let clamped = pct.clamp(0.0, 100.0);
            if clamped > 0.4 {
                let fill_w = (w * (clamped / 100.0)).max(h);
                let fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + fill_w.min(w),
                        bottom: y + h,
                    },
                    radiusX: r,
                    radiusY: r,
                };
                self.d2d_ctx
                    .FillRoundedRectangle(&fill, self.brushes.accent(accent));
            }
        }
    }

    unsafe fn draw_cpu_section(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        layout: CardLayout,
    ) -> Result<()> {
        let CardLayout { y, w, h, expand } = layout;
        let snap = &state.snapshot;
        let initialized = state.initialized;
        let card = CARD_CPU;
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
                card_slot(card, FIELD_LABEL),
                "CPU",
                inner_x,
                y + 6.5,
                34.0,
                18.0,
                &self.styles.section_label.clone(),
                &self.brushes.text_primary.clone(),
                false,
            )?;

            // Temperature inline next to CPU label
            self.scratch_str.clear();
            let temp_brush = if !initialized {
                self.scratch_str.push_str("Sampling…");
                self.brushes.text_muted.clone()
            } else {
                if let Some(t) = snap.cpu.temperature_c {
                    let _ = write!(self.scratch_str, "{:.0}°C", t);
                }
                self.brushes.text_secondary.clone()
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_META),
                inner_x + 34.0,
                y + 7.5,
                80.0,
                16.0,
                &self.styles.inline_meta.clone(),
                &temp_brush,
                true,
            )?;

            // Utilization % right-aligned
            let anim_pct = if initialized { animator.cpu_pct() } else { 0.0 };
            self.scratch_str.clear();
            let val_brush = if !initialized {
                self.scratch_str.push_str("···");
                self.brushes.text_muted.clone()
            } else {
                match snap.cpu.utilization_pct {
                    Some(_) => {
                        let _ = write!(self.scratch_str, "{:.0}%", anim_pct);
                        self.brushes.text_primary.clone()
                    }
                    None => {
                        self.scratch_str.push_str(NO_VALUE);
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_VALUE),
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent = Accent::for_load(Accent::Cpu, anim_pct);
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, accent);

            if expand > 0.25 {
                let alpha = ((expand - 0.25) / 0.75).clamp(0.0, 1.0);
                let label = if initialized {
                    snap.cpu.name.as_deref().unwrap_or("Processor")
                } else {
                    "Initializing sensors…"
                };
                self.draw_expanded_details(
                    card,
                    inner_x,
                    y + 36.0,
                    inner_w,
                    initialized,
                    label,
                    snap.cpu.clock_mhz,
                    snap.cpu.power_watts,
                    &state.cpu_history,
                    accent,
                    alpha,
                )?;
            }

            Ok(())
        }
    }

    unsafe fn draw_gpu_section(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        layout: CardLayout,
    ) -> Result<()> {
        let CardLayout { y, w, h, expand } = layout;
        let snap = &state.snapshot;
        let initialized = state.initialized;
        let card = CARD_GPU;
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
                card_slot(card, FIELD_LABEL),
                "GPU",
                inner_x,
                y + 6.5,
                34.0,
                18.0,
                &self.styles.section_label.clone(),
                &self.brushes.text_primary.clone(),
                false,
            )?;

            // Temp + VRAM inline
            self.scratch_str.clear();
            let meta_brush = if !initialized {
                self.scratch_str.push_str("Sampling…");
                self.brushes.text_muted.clone()
            } else {
                format_gpu_meta(&mut self.scratch_str, &snap.gpu);
                self.brushes.text_secondary.clone()
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_META),
                inner_x + 34.0,
                y + 7.5,
                172.0,
                16.0,
                &self.styles.inline_meta.clone(),
                &meta_brush,
                true,
            )?;

            let anim_pct = if initialized { animator.gpu_pct() } else { 0.0 };
            self.scratch_str.clear();
            let val_brush = if !initialized {
                self.scratch_str.push_str("···");
                self.brushes.text_muted.clone()
            } else {
                match snap.gpu.utilization_pct {
                    Some(_) => {
                        let _ = write!(self.scratch_str, "{:.0}%", anim_pct);
                        self.brushes.text_primary.clone()
                    }
                    None => {
                        self.scratch_str.push_str(NO_VALUE);
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_VALUE),
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent = Accent::for_load(Accent::Gpu, anim_pct);
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, accent);

            if expand > 0.25 {
                let alpha = ((expand - 0.25) / 0.75).clamp(0.0, 1.0);
                let label = if initialized {
                    snap.gpu.name.as_deref().unwrap_or("Graphics Adapter")
                } else {
                    "Initializing sensors…"
                };
                self.draw_expanded_details(
                    card,
                    inner_x,
                    y + 36.0,
                    inner_w,
                    initialized,
                    label,
                    snap.gpu.clock_mhz,
                    snap.gpu.power_watts,
                    &state.gpu_history,
                    accent,
                    alpha,
                )?;
            }

            Ok(())
        }
    }

    unsafe fn draw_ram_section(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        layout: CardLayout,
    ) -> Result<()> {
        let CardLayout { y, w, h, expand } = layout;
        let snap = &state.snapshot;
        let initialized = state.initialized;
        let card = CARD_RAM;
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
                card_slot(card, FIELD_LABEL),
                "RAM",
                inner_x,
                y + 6.5,
                34.0,
                18.0,
                &self.styles.section_label.clone(),
                &self.brushes.text_primary.clone(),
                false,
            )?;

            self.scratch_str.clear();
            let meta_brush = if !initialized {
                self.scratch_str.push_str("Sampling…");
                self.brushes.text_muted.clone()
            } else {
                match (snap.memory.used_gb(), snap.memory.total_gb()) {
                    (Some(u), Some(tot)) => {
                        let _ = write!(self.scratch_str, "{:.1} / {:.0} GB", u, tot);
                        self.brushes.text_secondary.clone()
                    }
                    _ => self.brushes.text_muted.clone(),
                }
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_META),
                inner_x + 36.0,
                y + 7.5,
                156.0,
                16.0,
                &self.styles.inline_meta.clone(),
                &meta_brush,
                true,
            )?;

            let anim_pct = if initialized { animator.ram_pct() } else { 0.0 };
            self.scratch_str.clear();
            let val_brush = if !initialized {
                self.scratch_str.push_str("···");
                self.brushes.text_muted.clone()
            } else {
                match snap.memory.utilization_pct {
                    Some(_) => {
                        let _ = write!(self.scratch_str, "{:.0}%", anim_pct);
                        self.brushes.text_primary.clone()
                    }
                    None => {
                        self.scratch_str.push_str(NO_VALUE);
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                card_slot(card, FIELD_VALUE),
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent = Accent::for_load(Accent::Ram, anim_pct);
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, accent);

            if expand > 0.25 {
                let alpha = ((expand - 0.25) / 0.75).clamp(0.0, 1.0);
                let mut detail_color = Palette::TEXT_MUTED;
                detail_color.a *= alpha;
                let detail_brush = self.brushes.scratch.clone();
                detail_brush.SetColor(&detail_color);

                let left_label = if initialized {
                    "Physical Memory"
                } else {
                    "Initializing sensors…"
                };
                self.draw_text(
                    card_slot(card, FIELD_DETAIL_LEFT),
                    left_label,
                    inner_x,
                    y + 36.0,
                    140.0,
                    15.0,
                    &self.styles.detail_left.clone(),
                    &detail_brush,
                    false,
                )?;

                self.scratch_str.clear();
                if !initialized {
                    self.scratch_str.push_str("···");
                } else if let (Some(u), Some(tot)) = (snap.memory.used_gb(), snap.memory.total_gb())
                {
                    let free = (tot - u).max(0.0);
                    let _ = write!(self.scratch_str, "{:.1} GB free", free);
                }
                self.draw_scratch_text(
                    card_slot(card, FIELD_DETAIL_RIGHT),
                    inner_x + inner_w - 110.0,
                    y + 36.0,
                    110.0,
                    15.0,
                    &self.styles.detail_right.clone(),
                    &detail_brush,
                    true,
                )?;

                self.draw_sparkline(
                    card,
                    inner_x,
                    y + 53.0,
                    inner_w,
                    &state.ram_history,
                    accent,
                    alpha,
                )?;
            }

            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_expanded_details(
        &mut self,
        card: usize,
        x: f32,
        y: f32,
        w: f32,
        initialized: bool,
        chip_name: &str,
        clock_mhz: Option<u32>,
        power_watts: Option<f32>,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        accent: Accent,
        alpha: f32,
    ) -> Result<()> {
        unsafe {
            let mut left_color = Palette::TEXT_MUTED;
            left_color.a *= alpha;
            let scratch_brush = self.brushes.scratch.clone();
            scratch_brush.SetColor(&left_color);

            self.draw_text(
                card_slot(card, FIELD_DETAIL_LEFT),
                chip_name,
                x,
                y,
                148.0,
                15.0,
                &self.styles.detail_left.clone(),
                &scratch_brush,
                false,
            )?;

            let mut right_color = Palette::TEXT_SECONDARY;
            right_color.a *= alpha;
            scratch_brush.SetColor(&right_color);

            self.scratch_str.clear();
            if !initialized {
                self.scratch_str.push_str("···");
            } else {
                format_clock_power(&mut self.scratch_str, clock_mhz, power_watts);
            }
            self.draw_scratch_text(
                card_slot(card, FIELD_DETAIL_RIGHT),
                x + w - 116.0,
                y,
                116.0,
                15.0,
                &self.styles.detail_right.clone(),
                &scratch_brush,
                true,
            )?;

            self.draw_sparkline(card, x, y + 17.0, w, history, accent, alpha)?;
            Ok(())
        }
    }

    /// Draws a sparkline at (`x`, `y`). Geometry lives in local space and is cached per
    /// card, so moving (expand animation) or fading never rebuilds it; only new samples do.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sparkline(
        &mut self,
        card: usize,
        x: f32,
        y: f32,
        w: f32,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        accent: Accent,
        alpha: f32,
    ) -> Result<()> {
        let h = SPARK_HEIGHT;
        unsafe {
            let count = history.write_ordered(&mut self.spark_buf);
            if count < 2 {
                let mut base_color = Palette::TRACK_BG;
                base_color.a *= alpha;
                self.brushes.scratch.SetColor(&base_color);
                self.d2d_ctx.DrawLine(
                    Vector2 { x, y: y + h - 1.0 },
                    Vector2 {
                        x: x + w,
                        y: y + h - 1.0,
                    },
                    &self.brushes.scratch,
                    1.0,
                    Some(&self.round_stroke),
                );
                return Ok(());
            }

            let samples = &self.spark_buf[..count];
            let cache = &mut self.spark_cache[card];
            if !cache.matches(samples, w) {
                let (line, fill) = build_sparkline_geometry(&self.d2d_factory, samples, w, h)?;
                cache.data[..count].copy_from_slice(samples);
                cache.count = count;
                cache.width = w;
                cache.line = Some(line);
                cache.fill = Some(fill);
                #[cfg(test)]
                {
                    self.stats.sparklines_built += 1;
                }
            }
            let cache = &self.spark_cache[card];
            let (Some(line), Some(fill)) = (cache.line.as_ref(), cache.fill.as_ref()) else {
                return Ok(());
            };

            let fill_brush = self.brushes.fill(accent);
            fill_brush.SetOpacity(alpha);

            let mut stroke_color = accent.color();
            stroke_color.a *= 0.85 * alpha;
            self.brushes.scratch.SetColor(&stroke_color);

            self.d2d_ctx.SetTransform(&Matrix3x2::translation(x, y));
            self.d2d_ctx.FillGeometry(fill, fill_brush, None);
            self.d2d_ctx
                .DrawGeometry(line, &self.brushes.scratch, 1.35, Some(&self.round_stroke));
            self.d2d_ctx.SetTransform(&Matrix3x2::identity());
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_text(
        &mut self,
        slot: usize,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        max_h: f32,
        format: &IDWriteTextFormat,
        brush: &ID2D1SolidColorBrush,
        tabular: bool,
    ) -> Result<()> {
        self.scratch_str.clear();
        self.scratch_str.push_str(text);
        unsafe { self.draw_scratch_text(slot, x, y, max_w, max_h, format, brush, tabular) }
    }

    /// Draws `scratch_str` in `slot`, rebuilding the slot's layout only if the text changed.
    /// A slot must always be drawn with the same format, box size and `tabular` flag.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_scratch_text(
        &mut self,
        slot: usize,
        x: f32,
        y: f32,
        max_w: f32,
        max_h: f32,
        format: &IDWriteTextFormat,
        brush: &ID2D1SolidColorBrush,
        tabular: bool,
    ) -> Result<()> {
        unsafe {
            let entry = &mut self.text_cache[slot];
            if entry.layout.is_none() || entry.text != self.scratch_str {
                self.scratch_utf16.clear();
                self.scratch_utf16.extend(self.scratch_str.encode_utf16());
                let layout = self.dwrite_factory.CreateTextLayout(
                    &self.scratch_utf16,
                    format,
                    max_w,
                    max_h,
                )?;
                if tabular {
                    layout.SetTypography(
                        &self.styles.tabular,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: self.scratch_utf16.len() as u32,
                        },
                    )?;
                }
                entry.text.clear();
                entry.text.push_str(&self.scratch_str);
                entry.layout = Some(layout);
                #[cfg(test)]
                {
                    self.stats.text_layouts_built += 1;
                }
            }

            if let Some(layout) = self.text_cache[slot].layout.as_ref() {
                self.d2d_ctx.DrawTextLayout(
                    Vector2 { x, y },
                    layout,
                    brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            Ok(())
        }
    }
}

/// Builds the smoothed stroke and closed area-fill geometries for a sparkline in local
/// space: origin at the top-left of a `w` x `h` box, newest sample at the right edge.
unsafe fn build_sparkline_geometry(
    factory: &ID2D1Factory1,
    samples: &[f32],
    w: f32,
    h: f32,
) -> Result<(ID2D1PathGeometry, ID2D1PathGeometry)> {
    unsafe {
        let count = samples.len();
        let step_x = w / (SPARKLINE_CAPACITY - 1) as f32;
        let start_x = (SPARKLINE_CAPACITY - count) as f32 * step_x;
        let bottom_y = h;

        let line_geo = factory.CreatePathGeometry()?;
        let fill_geo = factory.CreatePathGeometry()?;
        let line_sink = line_geo.Open()?;
        let fill_sink = fill_geo.Open()?;

        let point_at = |i: usize| -> Vector2 {
            let val = samples[i].clamp(0.0, 100.0) / 100.0;
            Vector2 {
                x: start_x + i as f32 * step_x,
                y: bottom_y - val * (h - 2.0) - 1.0,
            }
        };

        let p0 = point_at(0);
        line_sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
        fill_sink.BeginFigure(
            Vector2 {
                x: p0.x,
                y: bottom_y,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        fill_sink.AddLine(p0);

        for i in 1..count {
            let prev = point_at(i - 1);
            let curr = point_at(i);
            let mid = Vector2 {
                x: (prev.x + curr.x) * 0.5,
                y: (prev.y + curr.y) * 0.5,
            };
            if i == 1 {
                line_sink.AddLine(mid);
                fill_sink.AddLine(mid);
            } else {
                let seg = D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: prev,
                    point2: mid,
                };
                line_sink.AddQuadraticBezier(&seg);
                fill_sink.AddQuadraticBezier(&seg);
            }
        }

        let last = point_at(count - 1);
        line_sink.AddLine(last);
        fill_sink.AddLine(last);
        fill_sink.AddLine(Vector2 {
            x: last.x,
            y: bottom_y,
        });

        line_sink.EndFigure(D2D1_FIGURE_END_OPEN);
        fill_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        line_sink.Close()?;
        fill_sink.Close()?;
        Ok((line_geo.into(), fill_geo.into()))
    }
}

/// Vertical area-fill gradient for one accent: 20% accent at the top fading to clear,
/// spanning (0,0)-(0,SPARK_HEIGHT) in the sparkline's local space. Fade-in is applied
/// per draw with `SetOpacity`, so the brush never needs rebuilding.
unsafe fn create_spark_fill(
    ctx: &ID2D1DeviceContext,
    accent: Accent,
) -> Result<ID2D1LinearGradientBrush> {
    unsafe {
        let mut top = accent.color();
        top.a = 0.20;
        let mut bottom = accent.color();
        bottom.a = 0.0;
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: top,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: bottom,
            },
        ];
        let stop_coll = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { x: 0.0, y: 0.0 },
            endPoint: Vector2 {
                x: 0.0,
                y: SPARK_HEIGHT,
            },
        };
        ctx.CreateLinearGradientBrush(&props, None, &stop_coll)
    }
}

impl Drop for D2DRenderer {
    fn drop(&mut self) {
        // Detach from the HWND before the COM objects are released, so a
        // replacement renderer can bind a new composition target to the same
        // window (an HWND accepts only one DirectComposition target at a time).
        // Errors are ignored: after device loss these calls may fail harmlessly.
        unsafe {
            self.d2d_ctx.SetTarget(None);
            let _ = self.dcomp_visual.SetEffect(None);
            let _ = self.dcomp_target.SetRoot(None);
            let _ = self.dcomp_device.Commit();
        }
    }
}

unsafe fn create_d3d_device() -> Result<ID3D11Device> {
    unsafe {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
        let mut device = None;
        let hw = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        );
        if hw.is_ok()
            && let Some(dev) = device
        {
            return Ok(dev);
        }
        let mut warp_device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            windows::Win32::Foundation::HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut warp_device),
            None,
            None,
        )?;
        Ok(warp_device.expect("WARP D3D11 device should be created"))
    }
}

unsafe fn bind_backbuffer(
    d2d_ctx: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
    dpi: f32,
) -> Result<()> {
    unsafe {
        let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        let bitmap = d2d_ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
        d2d_ctx.SetTarget(&bitmap);
        d2d_ctx.SetDpi(dpi, dpi);
        Ok(())
    }
}

unsafe fn create_brushes(ctx: &ID2D1DeviceContext) -> Result<Brushes> {
    unsafe {
        Ok(Brushes {
            backdrop_acrylic: ctx.CreateSolidColorBrush(&Palette::BACKDROP_ACRYLIC, None)?,
            backdrop_fallback: ctx.CreateSolidColorBrush(&Palette::BACKDROP_FALLBACK, None)?,
            outer_border: ctx.CreateSolidColorBrush(&Palette::OUTER_BORDER, None)?,
            card_bg: ctx.CreateSolidColorBrush(&Palette::CARD_BG, None)?,
            card_border: ctx.CreateSolidColorBrush(&Palette::CARD_BORDER, None)?,
            hover_pill: ctx.CreateSolidColorBrush(&Palette::HOVER_PILL, None)?,
            text_primary: ctx.CreateSolidColorBrush(&Palette::TEXT_PRIMARY, None)?,
            text_secondary: ctx.CreateSolidColorBrush(&Palette::TEXT_SECONDARY, None)?,
            text_muted: ctx.CreateSolidColorBrush(&Palette::TEXT_MUTED, None)?,
            track_bg: ctx.CreateSolidColorBrush(&Palette::TRACK_BG, None)?,
            cpu_accent: ctx.CreateSolidColorBrush(&Palette::CPU_ACCENT, None)?,
            gpu_accent: ctx.CreateSolidColorBrush(&Palette::GPU_ACCENT, None)?,
            ram_accent: ctx.CreateSolidColorBrush(&Palette::RAM_ACCENT, None)?,
            warn_accent: ctx.CreateSolidColorBrush(&Palette::WARN_ACCENT, None)?,
            live_dot: ctx.CreateSolidColorBrush(&Palette::LIVE_DOT, None)?,
            scratch: ctx.CreateSolidColorBrush(&Palette::TEXT_PRIMARY, None)?,
            cpu_fill: create_spark_fill(ctx, Accent::Cpu)?,
            gpu_fill: create_spark_fill(ctx, Accent::Gpu)?,
            ram_fill: create_spark_fill(ctx, Accent::Ram)?,
            warn_fill: create_spark_fill(ctx, Accent::Warn)?,
        })
    }
}

unsafe fn create_text_styles(dwrite: &IDWriteFactory) -> Result<TextStyles> {
    unsafe {
        let make_fmt = |size: f32,
                        weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                        align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT|
         -> Result<IDWriteTextFormat> {
            let primary: Vec<u16> = theme::FONT_PRIMARY
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let fmt = dwrite
                .CreateTextFormat(
                    windows::core::PCWSTR(primary.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .or_else(|_| {
                    let fb: Vec<u16> = theme::FONT_FALLBACK
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    dwrite.CreateTextFormat(
                        windows::core::PCWSTR(fb.as_ptr()),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("en-us"),
                    )
                })?;
            fmt.SetTextAlignment(align)?;
            fmt.SetWordWrapping(
                windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP,
            )?;
            Ok(fmt)
        };

        let header = make_fmt(
            10.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let section_label = make_fmt(
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let inline_meta = make_fmt(
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let value_right = make_fmt(
            14.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let detail_left = make_fmt(
            10.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let detail_right = make_fmt(
            10.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;

        let tabular: IDWriteTypography = dwrite.CreateTypography()?;
        tabular.AddFontFeature(DWRITE_FONT_FEATURE {
            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
            parameter: 1,
        })?;

        Ok(TextStyles {
            header,
            section_label,
            inline_meta,
            value_right,
            detail_left,
            detail_right,
            tabular,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::MonitorState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    /// Device-lost recovery drops the renderer and builds a new one on the same HWND.
    /// That only works if the old DirectComposition target is fully released first.
    #[test]
    fn renderer_can_be_rebuilt_on_same_hwnd_after_drop() {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                64,
                64,
                None,
                None,
                None,
                None,
            )
            .expect("test window");

            let first = D2DRenderer::new(hwnd, 64, 64, 96.0).expect("first renderer");
            assert!(
                D2DRenderer::new(hwnd, 64, 64, 96.0).is_err(),
                "an HWND must reject a second composition target while the first is alive"
            );
            drop(first);

            let mut second =
                D2DRenderer::new(hwnd, 64, 64, 96.0).expect("rebuild after drop must succeed");
            second
                .render(
                    &MonitorState::default(),
                    &UiAnimator::new(false),
                    false,
                    false,
                    64.0,
                )
                .expect("rebuilt renderer must draw");

            drop(second);
            let _ = DestroyWindow(hwnd);
        }
    }

    fn test_window() -> HWND {
        unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                304,
                292,
                None,
                None,
                None,
                None,
            )
            .expect("test window")
        }
    }

    fn state_with_samples(values: &[f32]) -> MonitorState {
        let mut state = MonitorState::default();
        for &v in values {
            push_sample(&mut state, v);
        }
        state
    }

    fn push_sample(state: &mut MonitorState, v: f32) {
        let mut snap = crate::hardware::HardwareSnapshot::default();
        snap.cpu.utilization_pct = Some(v);
        snap.gpu.utilization_pct = Some(v);
        snap.memory.utilization_pct = Some(v);
        state.update(snap);
    }

    /// Settled animator: expanded view, metric tweens finished at the snapshot values.
    fn settled_animator(state: &MonitorState) -> UiAnimator {
        let mut anim = UiAnimator::new(true);
        anim.set_snapshot(&state.snapshot, 0);
        anim.advance(10_000);
        anim
    }

    /// A frame identical to the previous one must not create any text layout or geometry.
    #[test]
    fn repeated_frame_creates_no_layouts_or_geometry() {
        unsafe {
            let hwnd = test_window();
            let mut r = D2DRenderer::new(hwnd, 304, 292, 96.0).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);

            r.render(&state, &anim, false, false, 292.0)
                .expect("first frame");
            assert!(r.stats.text_layouts_built > 0);
            assert_eq!(r.stats.sparklines_built, 3, "one sparkline per card");

            let before = r.stats;
            for _ in 0..5 {
                r.render(&state, &anim, false, false, 292.0)
                    .expect("repeat frame");
            }
            assert_eq!(
                r.stats, before,
                "unchanged frames must reuse every cached object"
            );

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// Moving and fading (expand animation) must reuse sparkline geometry.
    #[test]
    fn expand_animation_reuses_sparkline_geometry() {
        unsafe {
            let hwnd = test_window();
            let mut r = D2DRenderer::new(hwnd, 304, 292, 96.0).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let mut anim = UiAnimator::new(false);
            anim.set_snapshot(&state.snapshot, 0);
            anim.advance(10_000);
            anim.set_expanded(true, 0);

            let mut built_during_animation = 0;
            let mut t = 0;
            while anim.advance(t) || t == 0 {
                r.render(&state, &anim, false, false, 292.0).expect("frame");
                built_during_animation = r.stats.sparklines_built;
                t += 16;
            }
            assert_eq!(
                built_during_animation, 3,
                "each sparkline is built once, then moved and faded without rebuilding"
            );

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// A new sample rebuilds only what changed: the three sparklines, never static labels.
    #[test]
    fn new_sample_rebuilds_sparklines_but_not_static_labels() {
        unsafe {
            let hwnd = test_window();
            let mut r = D2DRenderer::new(hwnd, 304, 292, 96.0).expect("renderer");
            let mut state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);
            r.render(&state, &anim, false, false, 292.0)
                .expect("first frame");

            let header_layout = r.text_cache[SLOT_HEADER].layout.clone();
            let cpu_label_layout = r.text_cache[card_slot(CARD_CPU, FIELD_LABEL)]
                .layout
                .clone();
            let sparks_before = r.stats.sparklines_built;

            push_sample(&mut state, 30.0); // Same value: displayed text stays the same.
            r.render(&state, &anim, false, false, 292.0)
                .expect("second frame");

            assert_eq!(r.stats.sparklines_built, sparks_before + 3);
            assert_eq!(r.text_cache[SLOT_HEADER].layout, header_layout);
            assert_eq!(
                r.text_cache[card_slot(CARD_CPU, FIELD_LABEL)].layout,
                cpu_label_layout
            );

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn gpu_meta_omits_missing_fields() {
        let mut out = String::new();
        format_gpu_meta(&mut out, &GpuMetrics::default());
        assert_eq!(out, "");

        let gpu = GpuMetrics {
            temperature_c: Some(61.0),
            vram_used_mb: Some(5 * 1024),
            vram_total_mb: Some(8 * 1024),
            ..Default::default()
        };
        out.clear();
        format_gpu_meta(&mut out, &gpu);
        assert_eq!(out, "61°C  ·  5.0 / 8 GB");

        let total_only = GpuMetrics {
            vram_total_mb: Some(8 * 1024),
            ..Default::default()
        };
        out.clear();
        format_gpu_meta(&mut out, &total_only);
        assert_eq!(out, "8 GB");
    }

    #[test]
    fn clock_power_omits_missing_fields() {
        let mut out = String::new();
        format_clock_power(&mut out, None, None);
        assert_eq!(out, "");

        format_clock_power(&mut out, Some(3985), Some(48.8));
        assert_eq!(out, "3.98 GHz  ·  49 W");

        out.clear();
        format_clock_power(&mut out, None, Some(18.2));
        assert_eq!(out, "18 W");

        out.clear();
        format_clock_power(&mut out, Some(850), None);
        assert_eq!(out, "850 MHz");
    }

    /// With every sensor missing, no text slot may say "N/A".
    #[test]
    fn widget_never_draws_na_when_sensors_are_missing() {
        unsafe {
            let hwnd = test_window();
            let mut r = D2DRenderer::new(hwnd, 304, 292, 96.0).expect("renderer");
            let mut state = MonitorState::default();
            state.update(crate::hardware::HardwareSnapshot::default());
            let anim = settled_animator(&state);

            r.render(&state, &anim, false, false, 292.0).expect("frame");

            for (slot, cached) in r.text_cache.iter().enumerate() {
                assert!(
                    !cached.text.contains("N/A"),
                    "slot {slot} drew {:?}",
                    cached.text
                );
            }
            let cpu_value = &r.text_cache[card_slot(CARD_CPU, FIELD_VALUE)].text;
            assert_eq!(cpu_value, NO_VALUE, "missing headline value shows a dash");

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }
}
