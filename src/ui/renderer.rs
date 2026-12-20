//! Direct2D + DirectWrite + DirectComposition hardware-accelerated widget renderer.
//!
//! Design: three open rows on one glass plate. Each row is a label, a large light
//! numeral and a live trace of recent history whose color follows load (see `theme`).
//!
//! Hot-path rule: drawing a frame creates no COM objects. Text layouts are cached per
//! on-screen slot and rebuilt only when their string changes; trace geometry is cached
//! per row in local coordinates and rebuilt only when its samples change; colors change
//! per frame through `SetColor` on long-lived brushes.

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
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout, IDWriteTypography,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2,
    IDXGISurface, IDXGISwapChain1,
};
use windows::core::{HSTRING, Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::hardware::{CpuMetrics, GpuMetrics, MemoryMetrics};
use crate::monitoring::{MonitorState, RingHistory, SPARKLINE_CAPACITY};
use crate::ui::animator::UiAnimator;
use crate::ui::theme::{
    self, COMPACT_HEIGHT, HEADER_HEIGHT, MINI_COL_GAP, MINI_HEADER_TOP, MINI_HEIGHT,
    MINI_STRIP_TOP, MINI_TRACE_HEIGHT, PAD_X, ROW_DETAIL_HEIGHT, ROW_GAP, ROW_HEIGHT, SHEEN_DEPTH,
    TOP_PAD, TRACE_HEIGHT, ThemeColors, WIDGET_WIDTH, WINDOW_CORNER_RADIUS, ambient_warmth,
};

/// Headline value shown when its sensor is unavailable. Secondary fields are omitted
/// instead, so the widget never shows "N/A".
const NO_VALUE: &str = "—";
/// Gap between secondary fields: two en spaces, so fields read as separate figures.
const PART_SEPARATOR: &str = "\u{2002}\u{2002}";
/// Size of the "%" after a numeral: small, so the number carries the row.
const VALUE_SUFFIX_SIZE: f32 = 13.0;
/// "%" size after a mini-view numeral.
const MINI_SUFFIX_SIZE: f32 = 10.5;
/// Load-tinted fills prepared per theme; the nearest one is used for a trace.
const TINT_STEPS: usize = 9;

/// Appends `part` to `out`, preceded by a separator when `out` already has content.
fn push_part(out: &mut String, part: std::fmt::Arguments<'_>) {
    if !out.is_empty() {
        out.push_str(PART_SEPARATOR);
    }
    let _ = out.write_fmt(part);
}

/// CPU meta line: temperature (when a sensor exists), clock and package power.
fn format_cpu_meta(out: &mut String, cpu: &CpuMetrics) {
    if let Some(t) = cpu.temperature_c {
        push_part(out, format_args!("{t:.0}°C"));
    }
    format_clock_power(out, cpu.clock_mhz, cpu.power_watts);
}

/// GPU meta line: temperature and VRAM, each only when available.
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

/// RAM meta line: used of total.
fn format_ram_meta(out: &mut String, mem: &MemoryMetrics) {
    if let (Some(used), Some(total)) = (mem.used_gb(), mem.total_gb()) {
        push_part(out, format_args!("{used:.1} / {total:.0} GB"));
    }
}

/// Clock and power, each only when available.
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

// Rows: select per-row text slots and trace caches.
const ROW_CPU: usize = 0;
const ROW_GPU: usize = 1;
const ROW_RAM: usize = 2;
const ROW_COUNT: usize = 3;

// Text slots. Each on-screen text position owns one cached layout, and always uses
// the same format, box size and typography, so only its string can invalidate it.
const FIELD_LABEL: usize = 0;
const FIELD_META: usize = 1;
const FIELD_VALUE: usize = 2;
const FIELD_DETAIL_LEFT: usize = 3;
const FIELD_DETAIL_RIGHT: usize = 4;
const FIELD_MINI_LABEL: usize = 5;
const FIELD_MINI_VALUE: usize = 6;
const FIELDS_PER_ROW: usize = 7;
const ROW_SLOTS: usize = ROW_COUNT * FIELDS_PER_ROW;
const SLOT_TIME: usize = ROW_SLOTS;
const SLOT_DATE: usize = ROW_SLOTS + 1;
const SLOT_TEMP: usize = ROW_SLOTS + 2;
const SLOT_CONDITION: usize = ROW_SLOTS + 3;
const TEXT_SLOT_COUNT: usize = ROW_SLOTS + 4;

/// What the header shows. Strings are prepared by the window when they change (once a
/// minute for the clock, every 30 minutes for weather), never per frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeaderText<'a> {
    /// "21:48" or "9:48 PM".
    pub time: &'a str,
    /// "Tue 15 Dec".
    pub date: &'a str,
    /// "18°"; empty when weather is off or stale.
    pub temperature: &'a str,
    /// "Partly cloudy".
    pub condition: &'a str,
}

const fn row_slot(row: usize, field: usize) -> usize {
    row * FIELDS_PER_ROW + field
}

struct Brushes {
    plate_acrylic: ID2D1SolidColorBrush,
    plate_fallback: ID2D1SolidColorBrush,
    /// Light across the top of the plate, (0,0) to (0, SHEEN_DEPTH).
    sheen: ID2D1LinearGradientBrush,
    /// Outer edge, brighter at the top, (0,0) to (0, COMPACT_HEIGHT).
    edge: ID2D1LinearGradientBrush,
    inner_edge: ID2D1SolidColorBrush,
    hover_pill: ID2D1SolidColorBrush,
    ink: ID2D1SolidColorBrush,
    mist: ID2D1SolidColorBrush,
    faint: ID2D1SolidColorBrush,
    baseline: ID2D1SolidColorBrush,
    /// Recolored per draw: trace strokes and the status dot.
    accent: ID2D1SolidColorBrush,
    /// Recolored per draw: details text faded in during the expand animation.
    scratch: ID2D1SolidColorBrush,
    /// Load-tinted areas under traces, (0,0) to (0, TRACE_HEIGHT) in local space, one
    /// per step along the load scale; see `tint_index`.
    trace_tints: [ID2D1LinearGradientBrush; TINT_STEPS],
    /// Warm overlays for ambient warmth, faded in with `SetOpacity`.
    warm_sheen: ID2D1LinearGradientBrush,
    warm_edge: ID2D1LinearGradientBrush,
}

/// Which prepared tint matches a load.
fn tint_index(pct: f32) -> usize {
    let pct = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    ((pct / 100.0) * (TINT_STEPS - 1) as f32).round() as usize
}

struct TextStyles {
    label: IDWriteTextFormat,
    meta: IDWriteTextFormat,
    value: IDWriteTextFormat,
    detail_left: IDWriteTextFormat,
    detail_right: IDWriteTextFormat,
    mini_label: IDWriteTextFormat,
    mini_value: IDWriteTextFormat,
    header_time: IDWriteTextFormat,
    header_date: IDWriteTextFormat,
    header_temp: IDWriteTextFormat,
    header_condition: IDWriteTextFormat,
    tabular: IDWriteTypography,
}

/// Last string drawn in a text slot and its layout.
#[derive(Default)]
struct CachedText {
    text: String,
    layout: Option<IDWriteTextLayout>,
}

/// Trace geometry in local coordinates, keyed by the samples it was built from.
struct SparkCache {
    data: [f32; SPARKLINE_CAPACITY],
    count: usize,
    width: f32,
    height: f32,
    line: Option<ID2D1PathGeometry>,
    fill: Option<ID2D1PathGeometry>,
}

impl Default for SparkCache {
    fn default() -> Self {
        Self {
            data: [0.0; SPARKLINE_CAPACITY],
            count: 0,
            width: 0.0,
            height: 0.0,
            line: None,
            fill: None,
        }
    }
}

impl SparkCache {
    fn matches(&self, samples: &[f32], width: f32, height: f32) -> bool {
        self.line.is_some()
            && self.width == width
            && self.height == height
            && self.data[..self.count] == *samples
    }
}

/// Counts of objects created while drawing, used by tests to prove caching works.
#[cfg(test)]
#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct RenderStats {
    text_layouts_built: usize,
    sparklines_built: usize,
}

/// Where one metric row sits, and how far the expand animation has progressed.
#[derive(Clone, Copy)]
struct RowFrame {
    row: usize,
    y: f32,
    expand: f32,
    /// Opacity of the meta line: quiet when idle, shown on hover or when expanded.
    meta_alpha: f32,
}

impl RowFrame {
    fn width() -> f32 {
        WIDGET_WIDTH - PAD_X * 2.0
    }

    /// Opacity of the details line: hidden until a quarter into the expand animation.
    fn detail_alpha(self) -> f32 {
        ((self.expand - 0.25) / 0.75).clamp(0.0, 1.0)
    }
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
    colors: ThemeColors,
    brushes: Brushes,
    styles: TextStyles,
    scratch_str: String,
    scratch_utf16: Vec<u16>,
    spark_buf: [f32; SPARKLINE_CAPACITY],
    text_cache: [CachedText; TEXT_SLOT_COUNT],
    spark_cache: [SparkCache; ROW_COUNT],
    #[cfg(test)]
    stats: RenderStats,
}

impl D2DRenderer {
    pub fn new(
        hwnd: HWND,
        phys_w: u32,
        phys_h: u32,
        dpi: f32,
        colors: ThemeColors,
    ) -> Result<Self> {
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
            let brushes = create_brushes(&d2d_ctx, &colors)?;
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
                colors,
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

    /// Switches palette (light/dark, accent). Solid brushes are recolored in place;
    /// the three gradient brushes are rebuilt. Only runs when Windows' theme changes.
    pub fn set_theme(&mut self, colors: ThemeColors) -> Result<()> {
        if colors == self.colors {
            return Ok(());
        }
        unsafe {
            self.brushes = create_brushes(&self.d2d_ctx, &colors)?;
        }
        self.colors = colors;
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

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        acrylic_active: bool,
        paused: bool,
        logical_height: f32,
        mini: bool,
        header: &HeaderText<'_>,
    ) -> Result<()> {
        unsafe {
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let warmth = ambient_warmth(peak_load(state, animator));
            self.draw_plate(acrylic_active, logical_height, warmth);

            if mini {
                self.draw_header(MINI_HEADER_TOP, header)?;
                self.draw_mini(state, animator, paused)?;
                return self.present();
            }
            self.draw_header(TOP_PAD, header)?;

            let expand = animator.expand_progress();
            let meta_alpha = animator.widget_hover().max(expand);
            let step = ROW_HEIGHT + ROW_DETAIL_HEIGHT * expand + ROW_GAP;
            let frame = |row: usize| RowFrame {
                row,
                y: TOP_PAD + HEADER_HEIGHT + step * row as f32,
                expand,
                meta_alpha,
            };
            self.draw_cpu_row(state, animator, frame(ROW_CPU))?;
            self.draw_status_dot(
                row_slot(ROW_CPU, FIELD_LABEL),
                PAD_X,
                frame(ROW_CPU).y,
                state.initialized,
                paused,
            );
            self.draw_gpu_row(state, animator, frame(ROW_GPU))?;
            self.draw_ram_row(state, animator, frame(ROW_RAM))?;
            self.draw_expand_handle(
                logical_height,
                expand,
                animator.widget_hover(),
                animator.toggle_hover(),
            );
            self.present()
        }
    }

    unsafe fn present(&self) -> Result<()> {
        unsafe {
            self.d2d_ctx.EndDraw(None, None)?;
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()?;
            self.dcomp_device.Commit()?;
            Ok(())
        }
    }

    /// Mini view: CPU, GPU and RAM side by side, each a label, a numeral and a short
    /// trace with its "now" dot.
    unsafe fn draw_mini(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        paused: bool,
    ) -> Result<()> {
        let snap = &state.snapshot;
        let init = state.initialized;
        let columns = [
            (
                ROW_CPU,
                "CPU",
                snap.cpu.utilization_pct.map(|_| animator.cpu_pct()),
                &state.cpu_history,
            ),
            (
                ROW_GPU,
                "GPU",
                snap.gpu.utilization_pct.map(|_| animator.gpu_pct()),
                &state.gpu_history,
            ),
            (
                ROW_RAM,
                "RAM",
                snap.memory.utilization_pct.map(|_| animator.ram_pct()),
                &state.ram_history,
            ),
        ];
        let col_w = (WIDGET_WIDTH - PAD_X * 2.0 - MINI_COL_GAP * 2.0) / 3.0;
        unsafe {
            for (i, (row, label, pct, history)) in columns.into_iter().enumerate() {
                let pct = if init { pct } else { None };
                let x = PAD_X + i as f32 * (col_w + MINI_COL_GAP);
                self.draw_text(
                    row_slot(row, FIELD_MINI_LABEL),
                    label,
                    x,
                    MINI_STRIP_TOP + 10.0,
                    40.0,
                    16.0,
                    &self.styles.mini_label.clone(),
                    &self.brushes.mist.clone(),
                    false,
                )?;

                self.scratch_str.clear();
                let brush = match pct {
                    Some(p) => {
                        let _ = write!(self.scratch_str, "{:.0}%", p);
                        self.brushes.ink.clone()
                    }
                    None => {
                        self.scratch_str.push_str(NO_VALUE);
                        self.brushes.faint.clone()
                    }
                };
                self.draw_scratch_text(
                    row_slot(row, FIELD_MINI_VALUE),
                    x + col_w - 60.0,
                    MINI_STRIP_TOP + 3.0,
                    60.0,
                    28.0,
                    &self.styles.mini_value.clone(),
                    &brush,
                    true,
                )?;

                let trace_y = MINI_HEIGHT - MINI_TRACE_HEIGHT - 8.0;
                self.draw_trace_at(
                    row,
                    x,
                    trace_y,
                    col_w,
                    MINI_TRACE_HEIGHT,
                    history,
                    pct,
                    false,
                )?;
            }
            self.draw_status_dot(
                row_slot(ROW_CPU, FIELD_MINI_LABEL),
                PAD_X,
                MINI_STRIP_TOP + 10.0,
                init,
                paused,
            );
        }
        Ok(())
    }

    /// Glass plate: tint, a sheen of light across the top, an edge that is brightest
    /// where the light hits, and a faint inner line for the thickness of the glass.
    unsafe fn draw_plate(&self, acrylic_active: bool, height: f32, warmth: f32) {
        let rounded = |inset: f32| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: inset,
                top: inset,
                right: WIDGET_WIDTH - inset,
                bottom: height - inset,
            },
            radiusX: WINDOW_CORNER_RADIUS - inset,
            radiusY: WINDOW_CORNER_RADIUS - inset,
        };
        unsafe {
            let plate = rounded(0.0);
            let tint = if acrylic_active {
                &self.brushes.plate_acrylic
            } else {
                &self.brushes.plate_fallback
            };
            self.d2d_ctx.FillRoundedRectangle(&plate, tint);
            self.d2d_ctx
                .FillRoundedRectangle(&plate, &self.brushes.sheen);
            self.d2d_ctx
                .DrawRoundedRectangle(&rounded(0.5), &self.brushes.edge, 1.0, None);
            self.d2d_ctx
                .DrawRoundedRectangle(&rounded(1.5), &self.brushes.inner_edge, 1.0, None);

            // Ambient warmth: under heavy load the light on the glass turns amber.
            if warmth > 0.01 {
                self.brushes.warm_sheen.SetOpacity(warmth);
                self.brushes.warm_edge.SetOpacity(warmth);
                self.d2d_ctx
                    .FillRoundedRectangle(&plate, &self.brushes.warm_sheen);
                self.d2d_ctx.DrawRoundedRectangle(
                    &rounded(0.5),
                    &self.brushes.warm_edge,
                    1.0,
                    None,
                );
            }
        }
    }

    /// Header band at `y`: time, then the day in a quieter tone; weather right-aligned
    /// (temperature, then condition). Every piece is its own cached text slot, so the
    /// header rebuilds a layout only when the minute or the weather changes.
    unsafe fn draw_header(&mut self, y: f32, header: &HeaderText<'_>) -> Result<()> {
        let w = RowFrame::width();
        unsafe {
            self.draw_text(
                SLOT_TIME,
                header.time,
                PAD_X,
                y,
                110.0,
                22.0,
                &self.styles.header_time.clone(),
                &self.brushes.ink.clone(),
                true,
            )?;
            let time_w = self.text_width(SLOT_TIME);
            self.draw_text(
                SLOT_DATE,
                header.date,
                PAD_X + time_w + 8.0,
                y + 3.5,
                150.0,
                18.0,
                &self.styles.header_date.clone(),
                &self.brushes.mist.clone(),
                false,
            )?;

            if header.temperature.is_empty() {
                return Ok(());
            }
            let right = PAD_X + w;
            self.draw_text(
                SLOT_CONDITION,
                header.condition,
                right - 150.0,
                y + 3.5,
                150.0,
                18.0,
                &self.styles.header_condition.clone(),
                &self.brushes.faint.clone(),
                false,
            )?;
            let cond_w = self.text_width(SLOT_CONDITION);
            let gap = if header.condition.is_empty() {
                0.0
            } else {
                7.0
            };
            self.draw_text(
                SLOT_TEMP,
                header.temperature,
                right - cond_w - gap - 70.0,
                y,
                70.0,
                22.0,
                &self.styles.header_temp.clone(),
                &self.brushes.ink.clone(),
                true,
            )
        }
    }

    /// Width of the text last drawn in a slot (0 if none).
    fn text_width(&self, slot: usize) -> f32 {
        let Some(layout) = self.text_cache[slot].layout.as_ref() else {
            return 0.0;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_err() {
            return 0.0;
        }
        metrics.widthIncludingTrailingWhitespace
    }

    /// Status dot just after the "CPU" label (the label drawn in `label_slot` at
    /// `x`, `y`): calm when live, warm when paused, faint while the first sample is pending.
    unsafe fn draw_status_dot(
        &self,
        label_slot: usize,
        x: f32,
        y: f32,
        initialized: bool,
        paused: bool,
    ) {
        let Some(label) = self.text_cache[label_slot].layout.as_ref() else {
            return;
        };
        unsafe {
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if label.GetMetrics(&mut metrics).is_err() {
                return;
            }
            let color = if paused {
                self.colors.warm
            } else if initialized {
                self.colors.calm
            } else {
                self.colors.faint
            };
            self.brushes.accent.SetColor(&color);
            let dot = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: Vector2 {
                    x: x + metrics.left + metrics.width + 7.0,
                    y: y + metrics.height * 0.5 + 0.5,
                },
                radiusX: 2.5,
                radiusY: 2.5,
            };
            self.d2d_ctx.FillEllipse(&dot, &self.brushes.accent);
        }
    }

    /// Expand handle, centered in the bottom padding: a chevron that appears only while
    /// the pointer is over the widget, with a pill when the handle itself is hovered.
    unsafe fn draw_expand_handle(
        &self,
        height: f32,
        expand: f32,
        widget_hover: f32,
        toggle_hover: f32,
    ) {
        if widget_hover <= 0.01 {
            return;
        }
        let tr = theme::toggle_button_rect(height);
        unsafe {
            if toggle_hover > 0.01 {
                self.brushes
                    .hover_pill
                    .SetOpacity(toggle_hover * widget_hover);
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: tr.left,
                        top: tr.top,
                        right: tr.right,
                        bottom: tr.bottom,
                    },
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.d2d_ctx
                    .FillRoundedRectangle(&pill, &self.brushes.hover_pill);
            }

            // Chevron flips smoothly from down (compact) to up (expanded).
            let mut color = if toggle_hover > 0.5 {
                self.colors.ink
            } else {
                self.colors.faint
            };
            color.a *= widget_hover;
            self.brushes.scratch.SetColor(&color);
            let cx = (tr.left + tr.right) * 0.5;
            let cy = (tr.top + tr.bottom) * 0.5;
            let dy = 2.0 * (1.0 - 2.0 * expand);
            let dx = 4.0;
            let left = Vector2 {
                x: cx - dx,
                y: cy - dy * 0.5,
            };
            let mid = Vector2 {
                x: cx,
                y: cy + dy * 0.5,
            };
            let right = Vector2 {
                x: cx + dx,
                y: cy - dy * 0.5,
            };
            self.d2d_ctx
                .DrawLine(left, mid, &self.brushes.scratch, 1.3, &self.round_stroke);
            self.d2d_ctx
                .DrawLine(mid, right, &self.brushes.scratch, 1.3, &self.round_stroke);
        }
    }

    unsafe fn draw_cpu_row(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        frame: RowFrame,
    ) -> Result<()> {
        let cpu = &state.snapshot.cpu;
        let value = state
            .initialized
            .then(|| cpu.utilization_pct.map(|_| animator.cpu_pct()));
        unsafe {
            self.draw_row_head(frame, "CPU", value.flatten())?;
            self.scratch_str.clear();
            if state.initialized {
                format_cpu_meta(&mut self.scratch_str, cpu);
            }
            self.draw_row_meta(frame)?;
            self.draw_trace(frame, &state.cpu_history, value.flatten())?;
            if frame.detail_alpha() > 0.0 {
                let name = cpu.name.as_deref().unwrap_or("");
                self.draw_detail(frame, FIELD_DETAIL_LEFT, name)?;
                self.scratch_str.clear();
                if let Some(pct) = cpu.busiest_thread_pct {
                    let _ = write!(self.scratch_str, "Busiest thread {pct:.0}%");
                }
                self.draw_scratch_detail(frame, FIELD_DETAIL_RIGHT)?;
            }
        }
        Ok(())
    }

    unsafe fn draw_gpu_row(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        frame: RowFrame,
    ) -> Result<()> {
        let gpu = &state.snapshot.gpu;
        let value = state
            .initialized
            .then(|| gpu.utilization_pct.map(|_| animator.gpu_pct()));
        unsafe {
            self.draw_row_head(frame, "GPU", value.flatten())?;
            self.scratch_str.clear();
            if state.initialized {
                format_gpu_meta(&mut self.scratch_str, gpu);
            }
            self.draw_row_meta(frame)?;
            self.draw_trace(frame, &state.gpu_history, value.flatten())?;
            if frame.detail_alpha() > 0.0 {
                let name = gpu.name.as_deref().unwrap_or("");
                self.draw_detail(frame, FIELD_DETAIL_LEFT, name)?;
                self.scratch_str.clear();
                format_clock_power(&mut self.scratch_str, gpu.clock_mhz, gpu.power_watts);
                self.draw_scratch_detail(frame, FIELD_DETAIL_RIGHT)?;
            }
        }
        Ok(())
    }

    unsafe fn draw_ram_row(
        &mut self,
        state: &MonitorState,
        animator: &UiAnimator,
        frame: RowFrame,
    ) -> Result<()> {
        let mem = &state.snapshot.memory;
        let value = state
            .initialized
            .then(|| mem.utilization_pct.map(|_| animator.ram_pct()));
        unsafe {
            self.draw_row_head(frame, "RAM", value.flatten())?;
            self.scratch_str.clear();
            if state.initialized {
                format_ram_meta(&mut self.scratch_str, mem);
            }
            self.draw_row_meta(frame)?;
            self.draw_trace(frame, &state.ram_history, value.flatten())?;
            if frame.detail_alpha() > 0.0 {
                self.scratch_str.clear();
                if let (Some(used), Some(total)) = (mem.used_gb(), mem.total_gb()) {
                    let _ = write!(self.scratch_str, "{:.1} GB free", (total - used).max(0.0));
                }
                self.draw_scratch_detail(frame, FIELD_DETAIL_LEFT)?;
            }
        }
        Ok(())
    }

    /// Row label at left and the numeral at right ("28%", or a faint dash with no data).
    unsafe fn draw_row_head(
        &mut self,
        frame: RowFrame,
        label: &str,
        pct: Option<f32>,
    ) -> Result<()> {
        let RowFrame { row, y, .. } = frame;
        let w = RowFrame::width();
        unsafe {
            self.draw_text(
                row_slot(row, FIELD_LABEL),
                label,
                PAD_X,
                y,
                60.0,
                18.0,
                &self.styles.label.clone(),
                &self.brushes.mist.clone(),
                false,
            )?;

            self.scratch_str.clear();
            let brush = match pct {
                Some(p) => {
                    let _ = write!(self.scratch_str, "{:.0}%", p);
                    self.brushes.ink.clone()
                }
                None => {
                    self.scratch_str.push_str(NO_VALUE);
                    self.brushes.faint.clone()
                }
            };
            self.draw_scratch_text(
                row_slot(row, FIELD_VALUE),
                PAD_X + w - 140.0,
                y - 6.0,
                140.0,
                36.0,
                &self.styles.value.clone(),
                &brush,
                true,
            )
        }
    }

    /// Meta line under the label, from `scratch_str`. Quiet when idle: hidden in compact
    /// view until the pointer is over the widget.
    unsafe fn draw_row_meta(&mut self, frame: RowFrame) -> Result<()> {
        if frame.meta_alpha < 0.01 {
            return Ok(());
        }
        let mut color = self.colors.faint;
        color.a *= frame.meta_alpha;
        unsafe {
            self.brushes.scratch.SetColor(&color);
            self.draw_scratch_text(
                row_slot(frame.row, FIELD_META),
                PAD_X,
                frame.y + 17.0,
                190.0,
                16.0,
                &self.styles.meta.clone(),
                &self.brushes.scratch.clone(),
                true,
            )
        }
    }

    unsafe fn draw_detail(&mut self, frame: RowFrame, field: usize, text: &str) -> Result<()> {
        self.scratch_str.clear();
        self.scratch_str.push_str(text);
        unsafe { self.draw_scratch_detail(frame, field) }
    }

    /// Expanded-only details line below the trace, faded in with the expand animation.
    unsafe fn draw_scratch_detail(&mut self, frame: RowFrame, field: usize) -> Result<()> {
        let w = RowFrame::width();
        let y = frame.y + ROW_HEIGHT + 1.0;
        let mut color = self.colors.faint;
        color.a *= frame.detail_alpha();
        unsafe {
            self.brushes.scratch.SetColor(&color);
            let brush = self.brushes.scratch.clone();
            if field == FIELD_DETAIL_LEFT {
                let format = self.styles.detail_left.clone();
                self.draw_scratch_text(
                    row_slot(frame.row, field),
                    PAD_X,
                    y,
                    w * 0.62,
                    15.0,
                    &format,
                    &brush,
                    false,
                )
            } else {
                let format = self.styles.detail_right.clone();
                self.draw_scratch_text(
                    row_slot(frame.row, field),
                    PAD_X + w - 130.0,
                    y,
                    130.0,
                    15.0,
                    &format,
                    &brush,
                    true,
                )
            }
        }
    }

    /// A row's trace in the full views, along the bottom of the row.
    unsafe fn draw_trace(
        &mut self,
        frame: RowFrame,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        pct: Option<f32>,
    ) -> Result<()> {
        let h = TRACE_HEIGHT;
        let y = frame.y + ROW_HEIGHT - h - 1.0;
        unsafe {
            self.draw_trace_at(
                frame.row,
                PAD_X,
                y,
                RowFrame::width(),
                h,
                history,
                pct,
                true,
            )
        }
    }

    /// Recent history as a smoothed line on a faint floor, colored by current load, with
    /// (when `filled`) a load-tinted area beneath.
    /// Geometry lives in local space and is cached per row, so moving or recoloring never
    /// rebuilds it; only new samples or a new size do.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_trace_at(
        &mut self,
        row: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        pct: Option<f32>,
        filled: bool,
    ) -> Result<()> {
        unsafe {
            self.d2d_ctx.DrawLine(
                Vector2 { x, y: y + h - 0.5 },
                Vector2 {
                    x: x + w,
                    y: y + h - 0.5,
                },
                &self.brushes.baseline,
                1.0,
                None,
            );

            let count = history.write_ordered(&mut self.spark_buf);
            if count < 2 {
                return Ok(());
            }

            let samples = &self.spark_buf[..count];
            let cache = &mut self.spark_cache[row];
            if !cache.matches(samples, w, h) {
                let (line, fill) = build_trace_geometry(&self.d2d_factory, samples, w, h)?;
                cache.data[..count].copy_from_slice(samples);
                cache.count = count;
                cache.width = w;
                cache.height = h;
                cache.line = Some(line);
                cache.fill = Some(fill);
                #[cfg(test)]
                {
                    self.stats.sparklines_built += 1;
                }
            }
            let cache = &self.spark_cache[row];
            let (Some(line), Some(fill)) = (cache.line.as_ref(), cache.fill.as_ref()) else {
                return Ok(());
            };

            let load = pct.unwrap_or(0.0);
            let mut color = self.colors.load_color(load);

            self.d2d_ctx.SetTransform(&Matrix3x2::translation(x, y));
            if filled {
                self.d2d_ctx
                    .FillGeometry(fill, &self.brushes.trace_tints[tint_index(load)], None);
            }
            color.a = 0.92;
            self.brushes.accent.SetColor(&color);
            self.d2d_ctx
                .DrawGeometry(line, &self.brushes.accent, 1.4, Some(&self.round_stroke));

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
    /// Value slots get their trailing "%" set small.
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
                let len = self.scratch_utf16.len() as u32;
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
                            length: len,
                        },
                    )?;
                }
                let suffix_size = match slot % FIELDS_PER_ROW {
                    _ if slot >= ROW_SLOTS => None,
                    FIELD_VALUE => Some(VALUE_SUFFIX_SIZE),
                    FIELD_MINI_VALUE => Some(MINI_SUFFIX_SIZE),
                    _ => None,
                };
                if let Some(size) = suffix_size
                    && self.scratch_str.ends_with('%')
                {
                    let suffix = DWRITE_TEXT_RANGE {
                        startPosition: len - 1,
                        length: 1,
                    };
                    layout.SetFontSize(size, suffix)?;
                    layout.SetFontWeight(DWRITE_FONT_WEIGHT_NORMAL, suffix)?;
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

/// Builds the smoothed stroke and closed area-fill geometries for a trace in local
/// space: origin at the top-left of a `w` x `h` box, newest sample at the right edge.
unsafe fn build_trace_geometry(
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

/// Vertical two-stop gradient from `top` at y = 0 to `bottom` at y = `depth`, clamped
/// beyond. Built once per theme.
unsafe fn create_vertical_gradient(
    ctx: &ID2D1DeviceContext,
    top: D2D1_COLOR_F,
    bottom: D2D1_COLOR_F,
    depth: f32,
) -> Result<ID2D1LinearGradientBrush> {
    unsafe {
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
            endPoint: Vector2 { x: 0.0, y: depth },
        };
        ctx.CreateLinearGradientBrush(&props, None, &stop_coll)
    }
}

/// `color` with alpha 0, for gradients that fade out.
fn clear(color: D2D1_COLOR_F) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: 0.0, ..color }
}

fn with_alpha(color: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..color }
}

/// One load-tinted area fill per step along the load scale, for the current theme.
unsafe fn create_trace_tints(
    ctx: &ID2D1DeviceContext,
    c: &ThemeColors,
) -> Result<[ID2D1LinearGradientBrush; TINT_STEPS]> {
    let mut tints = Vec::with_capacity(TINT_STEPS);
    for i in 0..TINT_STEPS {
        let pct = 100.0 * i as f32 / (TINT_STEPS - 1) as f32;
        let color = c.load_color(pct);
        tints.push(unsafe {
            create_vertical_gradient(
                ctx,
                with_alpha(color, c.trace_tint_alpha),
                clear(color),
                TRACE_HEIGHT,
            )?
        });
    }
    Ok(tints
        .try_into()
        .unwrap_or_else(|_| unreachable!("exactly TINT_STEPS brushes")))
}

/// Peak animated load across the metrics that have a value; drives ambient warmth.
fn peak_load(state: &MonitorState, animator: &UiAnimator) -> f32 {
    if !state.initialized {
        return 0.0;
    }
    let snap = &state.snapshot;
    [
        snap.cpu.utilization_pct.map(|_| animator.cpu_pct()),
        snap.gpu.utilization_pct.map(|_| animator.gpu_pct()),
        snap.memory.utilization_pct.map(|_| animator.ram_pct()),
    ]
    .into_iter()
    .flatten()
    .fold(0.0, f32::max)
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

unsafe fn create_brushes(ctx: &ID2D1DeviceContext, c: &ThemeColors) -> Result<Brushes> {
    unsafe {
        let solid = |color: &D2D1_COLOR_F| ctx.CreateSolidColorBrush(color, None);
        Ok(Brushes {
            plate_acrylic: solid(&c.plate_acrylic)?,
            plate_fallback: solid(&c.plate_fallback)?,
            sheen: create_vertical_gradient(ctx, c.sheen_top, clear(c.sheen_top), SHEEN_DEPTH)?,
            edge: create_vertical_gradient(ctx, c.edge_top, c.edge_bottom, COMPACT_HEIGHT)?,
            inner_edge: solid(&c.inner_edge)?,
            hover_pill: solid(&c.hover_pill)?,
            ink: solid(&c.ink)?,
            mist: solid(&c.mist)?,
            faint: solid(&c.faint)?,
            baseline: solid(&c.baseline)?,
            accent: solid(&c.calm)?,
            scratch: solid(&c.faint)?,
            trace_tints: create_trace_tints(ctx, c)?,
            warm_sheen: create_vertical_gradient(
                ctx,
                with_alpha(c.warm, c.warmth_alpha),
                clear(c.warm),
                SHEEN_DEPTH,
            )?,
            warm_edge: create_vertical_gradient(
                ctx,
                with_alpha(c.warm, (c.warmth_alpha * 2.5).min(1.0)),
                clear(c.warm),
                COMPACT_HEIGHT,
            )?,
        })
    }
}

/// Text format in `family`, falling back to Segoe UI where Segoe UI Variable is missing.
unsafe fn make_format(
    dwrite: &IDWriteFactory,
    family: &str,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    align: DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let create = |name: &str| {
            dwrite.CreateTextFormat(
                &HSTRING::from(name),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )
        };
        let fmt = create(family).or_else(|_| create(theme::FONT_FALLBACK))?;
        fmt.SetTextAlignment(align)?;
        fmt.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(fmt)
    }
}

unsafe fn create_text_styles(dwrite: &IDWriteFactory) -> Result<TextStyles> {
    unsafe {
        let text = theme::FONT_TEXT;
        let display = theme::FONT_DISPLAY;
        let label = make_format(
            dwrite,
            text,
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let meta = make_format(
            dwrite,
            text,
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let value = make_format(
            dwrite,
            display,
            27.0,
            DWRITE_FONT_WEIGHT_LIGHT,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let detail_left = make_format(
            dwrite,
            text,
            10.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let detail_right = make_format(
            dwrite,
            text,
            10.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;

        let mini_label = make_format(
            dwrite,
            text,
            11.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let mini_value = make_format(
            dwrite,
            display,
            20.0,
            DWRITE_FONT_WEIGHT_LIGHT,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;

        let header_time = make_format(
            dwrite,
            display,
            15.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let header_date = make_format(
            dwrite,
            text,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let header_temp = make_format(
            dwrite,
            display,
            15.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let header_condition = make_format(
            dwrite,
            text,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;

        let tabular: IDWriteTypography = dwrite.CreateTypography()?;
        tabular.AddFontFeature(DWRITE_FONT_FEATURE {
            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
            parameter: 1,
        })?;

        Ok(TextStyles {
            label,
            meta,
            value,
            detail_left,
            detail_right,
            mini_label,
            mini_value,
            header_time,
            header_date,
            header_temp,
            header_condition,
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

            let first = D2DRenderer::new(hwnd, 64, 64, 96.0, ThemeColors::dark(None))
                .expect("first renderer");
            assert!(
                D2DRenderer::new(hwnd, 64, 64, 96.0, ThemeColors::dark(None)).is_err(),
                "an HWND must reject a second composition target while the first is alive"
            );
            drop(first);

            let mut second = D2DRenderer::new(hwnd, 64, 64, 96.0, ThemeColors::dark(None))
                .expect("rebuild after drop must succeed");
            second
                .render(
                    &MonitorState::default(),
                    &UiAnimator::new(false),
                    false,
                    false,
                    64.0,
                    false,
                    &HeaderText::default(),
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
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);

            r.render(
                &state,
                &anim,
                false,
                false,
                292.0,
                false,
                &HeaderText::default(),
            )
            .expect("first frame");
            assert!(r.stats.text_layouts_built > 0);
            assert_eq!(r.stats.sparklines_built, 3, "one trace per row");

            let before = r.stats;
            for _ in 0..5 {
                r.render(
                    &state,
                    &anim,
                    false,
                    false,
                    292.0,
                    false,
                    &HeaderText::default(),
                )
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
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let mut anim = UiAnimator::new(false);
            anim.set_snapshot(&state.snapshot, 0);
            anim.advance(10_000);
            anim.set_expanded(true, 0);

            let mut built_during_animation = 0;
            let mut t = 0;
            while anim.advance(t) || t == 0 {
                r.render(
                    &state,
                    &anim,
                    false,
                    false,
                    292.0,
                    false,
                    &HeaderText::default(),
                )
                .expect("frame");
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
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let mut state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);
            r.render(
                &state,
                &anim,
                false,
                false,
                292.0,
                false,
                &HeaderText::default(),
            )
            .expect("first frame");

            let gpu_label_layout = r.text_cache[row_slot(ROW_GPU, FIELD_LABEL)].layout.clone();
            let cpu_label_layout = r.text_cache[row_slot(ROW_CPU, FIELD_LABEL)].layout.clone();
            let sparks_before = r.stats.sparklines_built;

            push_sample(&mut state, 30.0); // Same value: displayed text stays the same.
            r.render(
                &state,
                &anim,
                false,
                false,
                292.0,
                false,
                &HeaderText::default(),
            )
            .expect("second frame");

            assert_eq!(r.stats.sparklines_built, sparks_before + 3);
            assert_eq!(
                r.text_cache[row_slot(ROW_GPU, FIELD_LABEL)].layout,
                gpu_label_layout
            );
            assert_eq!(
                r.text_cache[row_slot(ROW_CPU, FIELD_LABEL)].layout,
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
        assert_eq!(out, "61°C\u{2002}\u{2002}5.0 / 8 GB");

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
        assert_eq!(out, "3.98 GHz\u{2002}\u{2002}49 W");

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
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let mut state = MonitorState::default();
            state.update(crate::hardware::HardwareSnapshot::default());
            let anim = settled_animator(&state);

            r.render(
                &state,
                &anim,
                false,
                false,
                292.0,
                false,
                &HeaderText::default(),
            )
            .expect("frame");

            for (slot, cached) in r.text_cache.iter().enumerate() {
                assert!(
                    !cached.text.contains("N/A"),
                    "slot {slot} drew {:?}",
                    cached.text
                );
            }
            let cpu_value = &r.text_cache[row_slot(ROW_CPU, FIELD_VALUE)].text;
            assert_eq!(cpu_value, NO_VALUE, "missing headline value shows a dash");

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn cpu_meta_shows_clock_and_power_and_temperature_when_present() {
        let mut out = String::new();
        format_cpu_meta(&mut out, &CpuMetrics::default());
        assert_eq!(out, "");

        let cpu = CpuMetrics {
            clock_mhz: Some(4022),
            power_watts: Some(51.2),
            ..Default::default()
        };
        format_cpu_meta(&mut out, &cpu);
        assert_eq!(out, "4.02 GHz\u{2002}\u{2002}51 W");

        out.clear();
        let with_temp = CpuMetrics {
            temperature_c: Some(64.0),
            ..cpu
        };
        format_cpu_meta(&mut out, &with_temp);
        assert_eq!(out, "64°C\u{2002}\u{2002}4.02 GHz\u{2002}\u{2002}51 W");
    }

    #[test]
    fn expanded_cpu_row_shows_busiest_thread() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let slot = row_slot(ROW_CPU, FIELD_DETAIL_RIGHT);
            let mut state = state_with_samples(&[60.0]);
            state.snapshot.cpu.name = Some("Intel Core i5-12400F".into());
            for (core, want) in [
                (Some(97.4), "Busiest thread 97%"),
                (Some(100.0), "Busiest thread 100%"),
                (None, ""),
            ] {
                state.snapshot.cpu.busiest_thread_pct = core;
                let anim = settled_animator(&state);
                r.render(
                    &state,
                    &anim,
                    false,
                    false,
                    292.0,
                    false,
                    &HeaderText::default(),
                )
                .expect("frame");
                assert_eq!(r.text_cache[slot].text, want);
                let name = r.text_width(row_slot(ROW_CPU, FIELD_DETAIL_LEFT));
                assert!(
                    name + r.text_width(slot) + 8.0 <= RowFrame::width(),
                    "overlaps CPU name"
                );
            }
            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn nothing_on_the_widget_uses_middle_dot_separators() {
        let mut out = String::new();
        format_clock_power(&mut out, Some(4022), Some(51.0));
        format_gpu_meta(
            &mut out,
            &GpuMetrics {
                temperature_c: Some(40.0),
                vram_total_mb: Some(8192),
                ..Default::default()
            },
        );
        assert!(!out.contains('·'), "{out}");
    }

    /// Switching theme rebuilds only the brushes: no text layout or trace geometry.
    #[test]
    fn theme_switch_keeps_cached_text_and_traces() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);
            r.render(
                &state,
                &anim,
                true,
                false,
                250.0,
                false,
                &HeaderText::default(),
            )
            .expect("dark frame");
            let before = r.stats;

            r.set_theme(ThemeColors::light(None)).expect("switch theme");
            r.render(
                &state,
                &anim,
                true,
                false,
                250.0,
                false,
                &HeaderText::default(),
            )
            .expect("light frame");
            assert_eq!(
                r.stats, before,
                "theme switch must not rebuild text or traces"
            );
            assert_eq!(r.colors, ThemeColors::light(None));

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn tint_index_spans_the_load_scale() {
        assert_eq!(tint_index(0.0), 0);
        assert_eq!(tint_index(100.0), TINT_STEPS - 1);
        assert_eq!(tint_index(50.0), (TINT_STEPS - 1) / 2);
        assert_eq!(tint_index(f32::NAN), 0);
        assert_eq!(tint_index(250.0), TINT_STEPS - 1);
    }

    /// Mini view draws every metric, never "N/A", and caches like the full views.
    #[test]
    fn mini_view_draws_and_caches() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0, 30.0]);
            let anim = settled_animator(&state);

            r.render(
                &state,
                &anim,
                true,
                false,
                MINI_HEIGHT,
                true,
                &HeaderText::default(),
            )
            .expect("mini frame");
            assert_eq!(r.stats.sparklines_built, 3, "one mini trace per metric");
            for row in [ROW_CPU, ROW_GPU, ROW_RAM] {
                let value = &r.text_cache[row_slot(row, FIELD_MINI_VALUE)].text;
                assert_eq!(value, "30%");
            }

            let before = r.stats;
            r.render(
                &state,
                &anim,
                true,
                false,
                MINI_HEIGHT,
                true,
                &HeaderText::default(),
            )
            .expect("repeat mini frame");
            assert_eq!(r.stats, before, "unchanged mini frames reuse everything");

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// Heavy load warms the glass; the frame still creates no new objects.
    #[test]
    fn warm_frames_reuse_cached_objects() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[90.0, 95.0, 98.0]);
            let anim = settled_animator(&state);
            assert!(ambient_warmth(peak_load(&state, &anim)) > 0.9);

            r.render(
                &state,
                &anim,
                true,
                false,
                250.0,
                false,
                &HeaderText::default(),
            )
            .expect("warm frame");
            let before = r.stats;
            r.render(
                &state,
                &anim,
                true,
                false,
                250.0,
                false,
                &HeaderText::default(),
            )
            .expect("repeat warm frame");
            assert_eq!(r.stats, before);

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// Compact view hides meta lines until hovered; expanded view always shows them.
    #[test]
    fn meta_lines_are_quiet_when_idle() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let mut state = state_with_samples(&[10.0, 20.0]);
            state.snapshot.memory.used_mb = Some(8 * 1024);
            state.snapshot.memory.total_mb = Some(16 * 1024);
            let mut compact = UiAnimator::new(false);
            compact.set_snapshot(&state.snapshot, 0);
            compact.advance(10_000);

            r.render(
                &state,
                &compact,
                true,
                false,
                196.0,
                false,
                &HeaderText::default(),
            )
            .expect("idle frame");
            assert!(
                r.text_cache[row_slot(ROW_RAM, FIELD_META)].layout.is_none(),
                "idle compact view draws no meta line"
            );

            compact.set_widget_hovered(true, 0);
            compact.advance(10_000);
            r.render(
                &state,
                &compact,
                true,
                false,
                196.0,
                false,
                &HeaderText::default(),
            )
            .expect("hovered frame");
            assert_eq!(
                r.text_cache[row_slot(ROW_RAM, FIELD_META)].text,
                "8.0 / 16 GB"
            );

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// The header draws time, date and weather, and the clock text is never shrunk
    /// like a "%" suffix.
    #[test]
    fn header_draws_time_date_and_weather() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0, 20.0]);
            let anim = settled_animator(&state);
            let header = HeaderText {
                time: "21:48",
                date: "Tue 15 Dec",
                temperature: "18°",
                condition: "Partly cloudy",
            };
            r.render(&state, &anim, true, false, 274.0, false, &header)
                .expect("frame");
            assert_eq!(r.text_cache[SLOT_TIME].text, "21:48");
            assert_eq!(r.text_cache[SLOT_DATE].text, "Tue 15 Dec");
            assert_eq!(r.text_cache[SLOT_TEMP].text, "18°");
            assert_eq!(r.text_cache[SLOT_CONDITION].text, "Partly cloudy");

            let before = r.stats;
            r.render(&state, &anim, true, false, 274.0, false, &header)
                .expect("same minute");
            assert_eq!(r.stats, before, "an unchanged header rebuilds nothing");

            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn weather_hidden_when_unavailable() {
        unsafe {
            let hwnd = test_window();
            let mut r =
                D2DRenderer::new(hwnd, 304, 292, 96.0, ThemeColors::dark(None)).expect("renderer");
            let state = state_with_samples(&[10.0]);
            let anim = settled_animator(&state);
            let header = HeaderText {
                time: "21:48",
                date: "Tue 15 Dec",
                ..Default::default()
            };
            r.render(&state, &anim, true, false, 274.0, false, &header)
                .expect("frame");
            assert!(r.text_cache[SLOT_TEMP].layout.is_none());
            drop(r);
            let _ = DestroyWindow(hwnd);
        }
    }
}
