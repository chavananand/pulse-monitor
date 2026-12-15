//! Direct2D + DirectWrite + DirectComposition hardware-accelerated widget renderer.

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
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat, IDWriteTypography,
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
use windows_numerics::Vector2;

use crate::monitoring::{MonitorState, RingHistory, SPARKLINE_CAPACITY};
use crate::ui::animator::UiAnimator;
use crate::ui::theme::{
    self, CARD_RADIUS, COMPACT_CARD_HEIGHT, EXPANDED_CARD_HEIGHT, HIGH_LOAD_THRESHOLD,
    OUTER_PAD_TOP, OUTER_PAD_X, Palette, SECTION_GAP, SECTION_TOP_Y, WIDGET_WIDTH,
    WINDOW_CORNER_RADIUS,
};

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

pub struct D2DRenderer {
    d2d_factory: ID2D1Factory1,
    d2d_ctx: ID2D1DeviceContext,
    dwrite_factory: IDWriteFactory,
    swap_chain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    round_stroke: ID2D1StrokeStyle,
    brushes: Brushes,
    styles: TextStyles,
    scratch_str: String,
    scratch_utf16: Vec<u16>,
    spark_buf: [f32; SPARKLINE_CAPACITY],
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
                _dcomp_visual: dcomp_visual,
                round_stroke,
                brushes,
                styles,
                scratch_str: String::with_capacity(64),
                scratch_utf16: Vec::with_capacity(64),
                spark_buf: [0.0; SPARKLINE_CAPACITY],
            })
        }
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

    unsafe fn draw_progress_bar(
        &self,
        x: f32,
        y: f32,
        w: f32,
        pct: f32,
        accent: &ID2D1SolidColorBrush,
    ) {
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
                self.d2d_ctx.FillRoundedRectangle(&fill, accent);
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
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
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
                match snap.cpu.temperature_c {
                    Some(t) => {
                        let _ = write!(self.scratch_str, "{:.0}°C", t);
                        self.brushes.text_secondary.clone()
                    }
                    None => {
                        self.scratch_str.push_str("N/A");
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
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
                        self.scratch_str.push_str("N/A");
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent_color = if anim_pct >= HIGH_LOAD_THRESHOLD {
                Palette::WARN_ACCENT
            } else {
                Palette::CPU_ACCENT
            };
            let bar_brush = if anim_pct >= HIGH_LOAD_THRESHOLD {
                &self.brushes.warn_accent
            } else {
                &self.brushes.cpu_accent
            };
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, bar_brush);

            if expand > 0.25 {
                let alpha = ((expand - 0.25) / 0.75).clamp(0.0, 1.0);
                let label = if initialized {
                    snap.cpu.name.as_deref().unwrap_or("Processor")
                } else {
                    "Initializing sensors…"
                };
                self.draw_expanded_details(
                    inner_x,
                    y + 36.0,
                    inner_w,
                    initialized,
                    label,
                    snap.cpu.clock_mhz,
                    snap.cpu.power_watts,
                    &state.cpu_history,
                    accent_color,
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
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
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
                match snap.gpu.temperature_c {
                    Some(t) => {
                        let _ = write!(self.scratch_str, "{:.0}°C", t);
                    }
                    None => self.scratch_str.push_str("N/A"),
                }
                match (snap.gpu.vram_used_gb(), snap.gpu.vram_total_gb()) {
                    (Some(u), Some(tot)) => {
                        let _ = write!(self.scratch_str, "  ·  {:.1} / {:.0} GB", u, tot);
                    }
                    (None, Some(tot)) => {
                        let _ = write!(self.scratch_str, "  ·  N/A / {:.0} GB", tot);
                    }
                    _ => self.scratch_str.push_str("  ·  N/A"),
                }
                if snap.gpu.temperature_c.is_some() || snap.gpu.vram_total_mb.is_some() {
                    self.brushes.text_secondary.clone()
                } else {
                    self.brushes.text_muted.clone()
                }
            };
            self.draw_scratch_text(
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
                        self.scratch_str.push_str("N/A");
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent_color = if anim_pct >= HIGH_LOAD_THRESHOLD {
                Palette::WARN_ACCENT
            } else {
                Palette::GPU_ACCENT
            };
            let bar_brush = if anim_pct >= HIGH_LOAD_THRESHOLD {
                &self.brushes.warn_accent
            } else {
                &self.brushes.gpu_accent
            };
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, bar_brush);

            if expand > 0.25 {
                let alpha = ((expand - 0.25) / 0.75).clamp(0.0, 1.0);
                let label = if initialized {
                    snap.gpu.name.as_deref().unwrap_or("Graphics Adapter")
                } else {
                    "Initializing sensors…"
                };
                self.draw_expanded_details(
                    inner_x,
                    y + 36.0,
                    inner_w,
                    initialized,
                    label,
                    snap.gpu.clock_mhz,
                    snap.gpu.power_watts,
                    &state.gpu_history,
                    accent_color,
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
        unsafe {
            let x = OUTER_PAD_X;
            self.draw_card_frame(x, y, w, h);

            let inner_x = x + 10.0;
            let inner_w = w - 20.0;

            self.draw_text(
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
                    _ => {
                        self.scratch_str.push_str("N/A");
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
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
                        self.scratch_str.push_str("N/A");
                        self.brushes.text_muted.clone()
                    }
                }
            };
            self.draw_scratch_text(
                inner_x + inner_w - 64.0,
                y + 5.0,
                64.0,
                20.0,
                &self.styles.value_right.clone(),
                &val_brush,
                true,
            )?;

            let accent_color = if anim_pct >= HIGH_LOAD_THRESHOLD {
                Palette::WARN_ACCENT
            } else {
                Palette::RAM_ACCENT
            };
            let bar_brush = if anim_pct >= HIGH_LOAD_THRESHOLD {
                &self.brushes.warn_accent
            } else {
                &self.brushes.ram_accent
            };
            self.draw_progress_bar(inner_x, y + 27.5, inner_w, anim_pct, bar_brush);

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
                } else {
                    match (snap.memory.used_gb(), snap.memory.total_gb()) {
                        (Some(u), Some(tot)) => {
                            let free = (tot - u).max(0.0);
                            let _ = write!(self.scratch_str, "{:.1} GB free", free);
                        }
                        _ => self.scratch_str.push_str("N/A"),
                    }
                }
                self.draw_scratch_text(
                    inner_x + inner_w - 110.0,
                    y + 36.0,
                    110.0,
                    15.0,
                    &self.styles.detail_right.clone(),
                    &detail_brush,
                    true,
                )?;

                self.draw_sparkline(
                    inner_x,
                    y + 53.0,
                    inner_w,
                    19.0,
                    &state.ram_history,
                    accent_color,
                    alpha,
                )?;
            }

            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_expanded_details(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        initialized: bool,
        chip_name: &str,
        clock_mhz: Option<u32>,
        power_watts: Option<f32>,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        accent: D2D1_COLOR_F,
        alpha: f32,
    ) -> Result<()> {
        unsafe {
            let mut left_color = Palette::TEXT_MUTED;
            left_color.a *= alpha;
            let scratch_brush = self.brushes.scratch.clone();
            scratch_brush.SetColor(&left_color);

            self.draw_text(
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
                match clock_mhz {
                    Some(mhz) if mhz >= 1000 => {
                        let _ = write!(self.scratch_str, "{:.2} GHz", mhz as f32 / 1000.0);
                    }
                    Some(mhz) => {
                        let _ = write!(self.scratch_str, "{} MHz", mhz);
                    }
                    None => self.scratch_str.push_str("N/A"),
                }
                self.scratch_str.push_str("  ·  ");
                match power_watts {
                    Some(w) => {
                        let _ = write!(self.scratch_str, "{:.0} W", w);
                    }
                    None => self.scratch_str.push_str("N/A"),
                }
            }
            self.draw_scratch_text(
                x + w - 116.0,
                y,
                116.0,
                15.0,
                &self.styles.detail_right.clone(),
                &scratch_brush,
                true,
            )?;

            self.draw_sparkline(x, y + 17.0, w, 19.0, history, accent, alpha)?;
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_sparkline(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        history: &RingHistory<SPARKLINE_CAPACITY>,
        accent: D2D1_COLOR_F,
        alpha: f32,
    ) -> Result<()> {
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

            let step_x = w / (SPARKLINE_CAPACITY - 1) as f32;
            let start_x = x + (SPARKLINE_CAPACITY - count) as f32 * step_x;
            let bottom_y = y + h;

            let mut stroke_color = accent;
            stroke_color.a *= 0.85 * alpha;
            self.brushes.scratch.SetColor(&stroke_color);
            let stroke_brush = &self.brushes.scratch;

            let mut top_fill = accent;
            top_fill.a = 0.20 * alpha;
            let mut bottom_fill = accent;
            bottom_fill.a = 0.0;
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: top_fill,
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: bottom_fill,
                },
            ];
            let stop_coll = ID2D1RenderTarget::CreateGradientStopCollection(
                &self.d2d_ctx,
                &stops,
                windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let grad_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { x, y },
                endPoint: Vector2 { x, y: bottom_y },
            };
            let fill_brush =
                self.d2d_ctx
                    .CreateLinearGradientBrush(&grad_props, None, &stop_coll)?;

            // Build smoothed stroke + closed fill geometries
            let line_geo = self.d2d_factory.CreatePathGeometry()?;
            let fill_geo = self.d2d_factory.CreatePathGeometry()?;
            let line_sink = line_geo.Open()?;
            let fill_sink = fill_geo.Open()?;

            let point_at = |i: usize| -> Vector2 {
                let val = self.spark_buf[i].clamp(0.0, 100.0) / 100.0;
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

            self.d2d_ctx.FillGeometry(&fill_geo, &fill_brush, None);
            self.d2d_ctx
                .DrawGeometry(&line_geo, stroke_brush, 1.35, Some(&self.round_stroke));
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_text(
        &mut self,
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
        unsafe { self.draw_scratch_text(x, y, max_w, max_h, format, brush, tabular) }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_scratch_text(
        &mut self,
        x: f32,
        y: f32,
        max_w: f32,
        max_h: f32,
        format: &IDWriteTextFormat,
        brush: &ID2D1SolidColorBrush,
        tabular: bool,
    ) -> Result<()> {
        self.scratch_utf16.clear();
        self.scratch_utf16.extend(self.scratch_str.encode_utf16());

        unsafe {
            let layout =
                self.dwrite_factory
                    .CreateTextLayout(&self.scratch_utf16, format, max_w, max_h)?;
            if tabular {
                layout.SetTypography(
                    &self.styles.tabular,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: self.scratch_utf16.len() as u32,
                    },
                )?;
            }
            self.d2d_ctx.DrawTextLayout(
                Vector2 { x, y },
                &layout,
                brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            Ok(())
        }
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
}
