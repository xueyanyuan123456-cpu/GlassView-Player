//! Liquid-glass panel rendering: Direct2D drawing into per-panel
//! DirectComposition swap chains, animated with IDCompositionAnimation
//! (compositor thread, refresh-rate driven — no per-frame timers).
//!
//! Glass material: clear translucent gradient fill (not milky frosted),
//! bright specular top edge, thin light border, layered soft shadow.
//! True backdrop blur/refraction would need sampling the video texture
//! through a custom shader pass; this stage uses high-quality
//! translucency over the live video, which reads as clear glass.

use crate::gesture::format_time;
use crate::ui::{self, Hit, PlaylistItem, Rect};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionAnimation, IDCompositionDevice, IDCompositionVisual, IDCompositionVisual3,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows_numerics::Vector2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn widez(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
fn d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}
fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: d2d_rect(r), radiusX: radius, radiusY: radius }
}

/// Snapshot of everything the panels draw, built by the app each redraw.
pub struct UiSnapshot<'a> {
    pub paused: bool,
    pub pos: f64,
    pub dur: f64,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub filename: String,
    pub playlist: &'a [PlaylistItem],
    pub current_index: Option<usize>,
    pub sort_label: &'a str,
    pub scroll_px: f32,
    pub hover: Hit,
    pub pressed: Hit,
    pub hold_speed: f64,
    pub click_seek_seconds: f64,
    pub amf_frc_enabled: bool,
    pub has_file: bool,
}

/// One floating glass panel: a DComp visual + its own composition
/// swap chain, drawn with D2D in panel-local coordinates.
pub struct Panel {
    pub visual: IDCompositionVisual,
    swap_chain: IDXGISwapChain1,
    pub rect: Rect, // current layout rect in client coordinates
}

pub struct GlassRenderer {
    log_path: std::path::PathBuf,
    error_logged: std::cell::Cell<bool>,
    d2d: ID2D1DeviceContext,
    text_normal: IDWriteTextFormat,
    text_small: IDWriteTextFormat,
    text_title: IDWriteTextFormat,
    text_center: IDWriteTextFormat,
}

impl GlassRenderer {
    pub fn new(dxgi_device: &IDXGIDevice, log_path: std::path::PathBuf) -> windows::core::Result<Self> {
        unsafe {
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = factory.CreateDevice(dxgi_device)?;
            let d2d = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let make = |size: f32, weight: DWRITE_FONT_WEIGHT, center: bool| {
                let family = widez("Microsoft YaHei UI");
                let locale = widez("zh-CN");
                let fmt = dwrite.CreateTextFormat(
                    PCWSTR(family.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    PCWSTR(locale.as_ptr()),
                )?;
                fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                if center {
                    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                } else {
                    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                }
                Ok::<_, windows::core::Error>(fmt)
            };
            Ok(Self {
                log_path,
                error_logged: std::cell::Cell::new(false),
                d2d,
                text_normal: make(13.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
                text_small: make(11.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
                text_title: make(15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
                text_center: make(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?,
            })
        }
    }

    fn brush(&self, c: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.d2d.CreateSolidColorBrush(&c, None).ok() }
    }

    fn fill_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.FillRoundedRectangle(&rounded(r, radius), &b) };
        }
    }
    fn stroke_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F, width: f32) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.DrawRoundedRectangle(&rounded(r, radius), &b, width, None) };
        }
    }
    fn fill_circle(&self, cx: f32, cy: f32, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: radius, radiusY: radius };
            unsafe { self.d2d.FillEllipse(&e, &b) };
        }
    }
    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: D2D1_COLOR_F, width: f32) {
        if let Some(b) = self.brush(c) {
            unsafe {
                self.d2d.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, &b, width, None)
            };
        }
    }
    fn text(&self, s: &str, r: Rect, fmt: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            let w = wide(s);
            unsafe {
                self.d2d.DrawText(
                    &w,
                    fmt,
                    &d2d_rect(r),
                    &b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            };
        }
    }

    /// Clear-glass material: layered shadow, translucent vertical
    /// gradient, specular top edge, thin bright border.
    fn glass_panel(&self, r: Rect, radius: f32) {
        // Soft shadow: a few expanding, fading rounded rects below.
        for i in 0..4 {
            let grow = i as f32 * 3.0;
            let shadow = Rect::new(r.x - grow, r.y - grow + 6.0, r.w + grow * 2.0, r.h + grow * 2.0);
            self.fill_rounded(shadow, radius + grow, color(0.0, 0.0, 0.0, 0.055));
        }
        // Gradient fill: light from above, clear (low alpha) overall.
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: color(1.0, 1.0, 1.0, 0.20) },
                D2D1_GRADIENT_STOP { position: 0.45, color: color(0.85, 0.92, 1.0, 0.10) },
                D2D1_GRADIENT_STOP { position: 1.0, color: color(0.10, 0.14, 0.22, 0.22) },
            ];
            if let Ok(collection) =
                windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(&self.d2d, &stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: r.x, Y: r.y },
                    endPoint: Vector2 { X: r.x, Y: r.bottom() },
                };
                if let Ok(brush) = self.d2d.CreateLinearGradientBrush(&props, None, &collection) {
                    self.d2d.FillRoundedRectangle(&rounded(r, radius), &brush);
                }
            }
        }
        // Dark tint for text legibility over bright video.
        self.fill_rounded(r, radius, color(0.04, 0.06, 0.10, 0.16));
        // Border + specular top edge (the liquid-glass rim light).
        self.stroke_rounded(r.inset(0.5, 0.5), radius, color(1.0, 1.0, 1.0, 0.34), 1.0);
        let inset = radius * 0.9;
        self.line(r.x + inset, r.y + 1.0, r.right() - inset, r.y + 1.0, color(1.0, 1.0, 1.0, 0.75), 1.4);
        self.line(r.x + inset, r.bottom() - 1.0, r.right() - inset, r.bottom() - 1.0, color(1.0, 1.0, 1.0, 0.14), 1.0);
    }

    fn button_bg(&self, r: Rect, hit: Hit, snap: &UiSnapshot) {
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        if snap.pressed == hit {
            self.fill_circle(cx, cy, r.w.min(r.h) / 2.0 - 1.0, color(1.0, 1.0, 1.0, 0.30));
        } else if snap.hover == hit {
            self.fill_circle(cx, cy, r.w.min(r.h) / 2.0 - 1.0, color(1.0, 1.0, 1.0, 0.16));
        }
    }

    fn log_once(&self, msg: String) {
        if !self.error_logged.replace(true) {
            append_log(&self.log_path, &msg);
        }
    }

    /// Begin drawing into a panel swap chain; returns false on failure.
    fn begin(&self, panel: &Panel) -> bool {
        unsafe {
            let surface = match panel.swap_chain.GetBuffer::<IDXGISurface>(0) {
                Ok(surface) => surface,
                Err(e) => {
                    self.log_once(format!("glass: GetBuffer failed: {e}"));
                    return false;
                }
            };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bitmap = match self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)) {
                Ok(bitmap) => bitmap,
                Err(e) => {
                    self.log_once(format!("glass: CreateBitmapFromDxgiSurface failed: {e}"));
                    return false;
                }
            };
            self.d2d.SetTarget(&bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            true
        }
    }

    fn end(&self, panel: &Panel) {
        unsafe {
            if let Err(e) = self.d2d.EndDraw(None, None) {
                self.log_once(format!("glass: EndDraw failed: {e}"));
            }
            self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            let hr = panel.swap_chain.Present(0, DXGI_PRESENT(0));
            if hr.is_err() {
                self.log_once(format!("glass: Present failed: {hr:?}"));
            }
        }
    }

    pub fn draw_control_bar(&self, panel: &Panel, bar: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        // Panel-local coordinates: bar at origin.
        let local = Rect::new(1.0, 1.0, bar.w - 2.0, bar.h - 2.0);
        self.glass_panel(local, 30.0);
        let c = ui::control_layout(Rect::new(0.0, 0.0, bar.w, bar.h));
        let white = color(1.0, 1.0, 1.0, 0.95);
        let dim = color(1.0, 1.0, 1.0, 0.65);

        // Play / pause
        self.button_bg(c.play, Hit::Play, snap);
        let (cx, cy) = (c.play.x + c.play.w / 2.0, c.play.y + c.play.h / 2.0);
        self.stroke_rounded(c.play.inset(3.0, 3.0), 19.0, color(1.0, 1.0, 1.0, 0.35), 1.0);
        if snap.paused || !snap.has_file {
            // Triangle
            self.line(cx - 5.0, cy - 9.0, cx - 5.0, cy + 9.0, white, 3.0);
            self.line(cx - 5.0, cy - 9.0, cx + 10.0, cy, white, 3.0);
            self.line(cx - 5.0, cy + 9.0, cx + 10.0, cy, white, 3.0);
        } else {
            self.fill_rounded(Rect::new(cx - 8.0, cy - 9.0, 5.5, 18.0), 2.0, white);
            self.fill_rounded(Rect::new(cx + 2.5, cy - 9.0, 5.5, 18.0), 2.0, white);
        }
        // Prev / next
        for (rect, hit, dir) in [(c.prev, Hit::Prev, -1.0f32), (c.next, Hit::Next, 1.0f32)] {
            self.button_bg(rect, hit, snap);
            let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            self.line(cx - dir * 6.0, cy - 7.0, cx - dir * 6.0, cy + 7.0, white, 2.6);
            self.line(cx + dir * 7.0, cy - 7.0, cx - dir * 4.0, cy, white, 2.6);
            self.line(cx + dir * 7.0, cy + 7.0, cx - dir * 4.0, cy, white, 2.6);
            self.line(cx + dir * 8.0, cy - 7.0, cx + dir * 8.0, cy + 7.0, white, 2.6);
        }
        // Time labels
        let time_rect = Rect::new(c.next.right() + 6.0, 0.0, 112.0, bar.h);
        self.text(
            &format!("{} / {}", format_time(snap.pos), format_time(snap.dur)),
            time_rect,
            &self.text_small,
            dim,
        );
        // Progress track
        let frac = if snap.dur > 0.0 { (snap.pos / snap.dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let track = Rect::new(c.progress.x, bar.h / 2.0 - 2.5, c.progress.w, 5.0);
        self.fill_rounded(track, 2.5, color(1.0, 1.0, 1.0, 0.22));
        if frac > 0.0 {
            self.fill_rounded(Rect::new(track.x, track.y, track.w * frac, 5.0), 2.5, color(0.55, 0.85, 1.0, 0.95));
        }
        let knob_x = track.x + track.w * frac;
        self.fill_circle(knob_x, bar.h / 2.0, 7.0, color(1.0, 1.0, 1.0, 0.35));
        self.fill_circle(knob_x, bar.h / 2.0, 4.5, white);
        // Volume
        let (vx, vy) = (c.volume.x + 10.0, bar.h / 2.0);
        self.line(vx - 4.0, vy - 3.0, vx, vy - 3.0, white, 2.4);
        self.line(vx, vy - 3.0, vx + 5.0, vy - 7.0, white, 2.4);
        self.line(vx, vy + 3.0, vx + 5.0, vy + 7.0, white, 2.4);
        self.line(vx - 4.0, vy + 3.0, vx, vy + 3.0, white, 2.4);
        if snap.muted {
            self.line(vx + 8.0, vy - 5.0, vx + 16.0, vy + 5.0, color(1.0, 0.45, 0.45, 0.95), 2.2);
            self.line(vx + 16.0, vy - 5.0, vx + 8.0, vy + 5.0, color(1.0, 0.45, 0.45, 0.95), 2.2);
        }
        let vtrack = Rect::new(c.volume.x + 30.0, bar.h / 2.0 - 2.0, c.volume.w - 34.0, 4.0);
        self.fill_rounded(vtrack, 2.0, color(1.0, 1.0, 1.0, 0.22));
        let vfrac = (snap.volume / 130.0).clamp(0.0, 1.0) as f32;
        self.fill_rounded(Rect::new(vtrack.x, vtrack.y, vtrack.w * vfrac, 4.0), 2.0, color(0.55, 0.85, 1.0, 0.9));
        self.fill_circle(vtrack.x + vtrack.w * vfrac, bar.h / 2.0, 4.0, white);
        // Speed pill
        self.button_bg(c.speed, Hit::Speed, snap);
        self.stroke_rounded(c.speed, 16.0, color(1.0, 1.0, 1.0, 0.30), 1.0);
        self.text(&format!("{:.2}x", snap.speed), c.speed, &self.text_center, white);
        // Sidebar toggle (list icon), settings (gear), fullscreen (corners)
        self.button_bg(c.sidebar_toggle, Hit::SidebarToggle, snap);
        let (cx, cy) = (c.sidebar_toggle.x + 18.0, bar.h / 2.0);
        for i in -1..=1 {
            let y = cy + i as f32 * 6.0;
            self.fill_circle(cx - 8.0, y, 1.8, white);
            self.line(cx - 3.0, y, cx + 9.0, y, white, 2.2);
        }
        self.button_bg(c.settings_btn, Hit::SettingsButton, snap);
        let (cx, cy) = (c.settings_btn.x + 18.0, bar.h / 2.0);
        self.fill_circle(cx, cy, 4.0, white);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            self.line(
                cx + a.cos() * 6.5,
                cy + a.sin() * 6.5,
                cx + a.cos() * 9.5,
                cy + a.sin() * 9.5,
                white,
                2.4,
            );
        }
        self.button_bg(c.fullscreen, Hit::Fullscreen, snap);
        let (cx, cy) = (c.fullscreen.x + 18.0, bar.h / 2.0);
        for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            self.line(cx + sx * 9.0, cy + sy * 4.0, cx + sx * 9.0, cy + sy * 9.0, white, 2.4);
            self.line(cx + sx * 4.0, cy + sy * 9.0, cx + sx * 9.0, cy + sy * 9.0, white, 2.4);
        }
        self.end(panel);
    }

    pub fn draw_sidebar(&self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        let local = Rect::new(1.0, 1.0, sidebar.w - 2.0, sidebar.h - 2.0);
        self.glass_panel(local, 24.0);
        let white = color(1.0, 1.0, 1.0, 0.95);
        let dim = color(1.0, 1.0, 1.0, 0.60);
        self.text("当前文件夹", Rect::new(18.0, 8.0, sidebar.w - 120.0, 28.0), &self.text_title, white);
        self.text(
            &format!("{} 个视频 · {}", snap.playlist.len(), snap.sort_label),
            Rect::new(18.0, 34.0, sidebar.w - 120.0, 22.0),
            &self.text_small,
            dim,
        );
        // Sort + close buttons (top right)
        let sort_btn = Rect::new(sidebar.w - 92.0, 14.0, 36.0, 36.0);
        let close_btn = Rect::new(sidebar.w - 50.0, 14.0, 36.0, 36.0);
        self.button_bg(sort_btn, Hit::SidebarSort, snap);
        self.stroke_rounded(sort_btn, 18.0, color(1.0, 1.0, 1.0, 0.30), 1.0);
        let (cx, cy) = (sort_btn.x + 18.0, sort_btn.y + 18.0);
        self.line(cx - 7.0, cy - 5.0, cx + 7.0, cy - 5.0, white, 2.2);
        self.line(cx - 4.0, cy, cx + 4.0, cy, white, 2.2);
        self.line(cx - 1.5, cy + 5.0, cx + 1.5, cy + 5.0, white, 2.2);
        self.button_bg(close_btn, Hit::SidebarClose, snap);
        self.stroke_rounded(close_btn, 18.0, color(1.0, 1.0, 1.0, 0.30), 1.0);
        let (cx, cy) = (close_btn.x + 18.0, close_btn.y + 18.0);
        self.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, white, 2.2);
        self.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, white, 2.2);

        // Items (clipped to list area)
        unsafe {
            self.d2d.PushAxisAlignedClip(
                &d2d_rect(Rect::new(6.0, ui::SIDEBAR_HEADER_H, sidebar.w - 12.0, sidebar.h - ui::SIDEBAR_HEADER_H - 8.0)),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }
        for (i, item) in snap.playlist.iter().enumerate() {
            let y = ui::SIDEBAR_HEADER_H + i as f32 * ui::SIDEBAR_ITEM_H - snap.scroll_px;
            if y + ui::SIDEBAR_ITEM_H < ui::SIDEBAR_HEADER_H || y > sidebar.h {
                continue;
            }
            let row = Rect::new(10.0, y + 3.0, sidebar.w - 20.0, ui::SIDEBAR_ITEM_H - 6.0);
            let is_current = snap.current_index == Some(i);
            if is_current {
                self.fill_rounded(row, 14.0, color(1.0, 1.0, 1.0, 0.18));
                self.stroke_rounded(row, 14.0, color(1.0, 1.0, 1.0, 0.40), 1.0);
            } else if snap.hover == Hit::SidebarItem(i) {
                self.fill_rounded(row, 14.0, color(1.0, 1.0, 1.0, 0.09));
            }
            // Thumbnail placeholder: gradient-ish glass tile + play glyph.
            let thumb = Rect::new(row.x + 8.0, row.y + 7.0, 64.0, row.h - 14.0);
            self.fill_rounded(thumb, 9.0, color(0.35, 0.55, 0.85, 0.35));
            self.fill_rounded(
                Rect::new(thumb.x, thumb.y, thumb.w, thumb.h * 0.45),
                9.0,
                color(1.0, 1.0, 1.0, 0.14),
            );
            self.stroke_rounded(thumb, 9.0, color(1.0, 1.0, 1.0, 0.35), 1.0);
            let (tcx, tcy) = (thumb.x + thumb.w / 2.0, thumb.y + thumb.h / 2.0);
            if is_current && !snap.paused {
                self.fill_rounded(Rect::new(tcx - 6.0, tcy - 7.0, 4.0, 14.0), 1.5, white);
                self.fill_rounded(Rect::new(tcx + 2.0, tcy - 7.0, 4.0, 14.0), 1.5, white);
            } else {
                self.line(tcx - 4.0, tcy - 7.0, tcx - 4.0, tcy + 7.0, white, 2.6);
                self.line(tcx - 4.0, tcy - 7.0, tcx + 8.0, tcy, white, 2.6);
                self.line(tcx - 4.0, tcy + 7.0, tcx + 8.0, tcy, white, 2.6);
            }
            self.text(
                &item.name,
                Rect::new(thumb.right() + 12.0, row.y + 4.0, row.right() - thumb.right() - 20.0, 26.0),
                &self.text_normal,
                if is_current { white } else { color(1.0, 1.0, 1.0, 0.85) },
            );
            self.text(
                &ui::format_size(item.size),
                Rect::new(thumb.right() + 12.0, row.y + 28.0, 120.0, 20.0),
                &self.text_small,
                dim,
            );
        }
        unsafe { self.d2d.PopAxisAlignedClip() };
        if snap.playlist.is_empty() {
            self.text(
                "打开一个视频后，这里显示同文件夹的视频",
                Rect::new(18.0, ui::SIDEBAR_HEADER_H + 12.0, sidebar.w - 36.0, 44.0),
                &self.text_small,
                dim,
            );
        }
        self.end(panel);
    }

    pub fn draw_capsule(&self, panel: &Panel, capsule: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        let local = Rect::new(1.0, 1.0, capsule.w - 2.0, capsule.h - 2.0);
        self.glass_panel(local, 20.0);
        self.fill_circle(22.0, capsule.h / 2.0, 11.0, color(1.0, 1.0, 1.0, 0.16));
        self.stroke_rounded(Rect::new(11.0, capsule.h / 2.0 - 11.0, 22.0, 22.0), 11.0, color(1.0, 1.0, 1.0, 0.35), 1.0);
        let (cx, cy) = (22.0, capsule.h / 2.0);
        self.line(cx - 3.0, cy - 5.0, cx - 3.0, cy + 5.0, color(1.0, 1.0, 1.0, 0.95), 2.2);
        self.line(cx - 3.0, cy - 5.0, cx + 5.0, cy, color(1.0, 1.0, 1.0, 0.95), 2.2);
        self.line(cx - 3.0, cy + 5.0, cx + 5.0, cy, color(1.0, 1.0, 1.0, 0.95), 2.2);
        let label = if snap.has_file { snap.filename.clone() } else { "拖入视频开始播放".to_string() };
        self.text(
            &label,
            Rect::new(42.0, 0.0, capsule.w - 54.0, capsule.h),
            &self.text_normal,
            color(1.0, 1.0, 1.0, 0.92),
        );
        self.end(panel);
    }

    pub fn draw_settings(&self, panel: &Panel, rect: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        self.glass_panel(local, 24.0);
        let white = color(1.0, 1.0, 1.0, 0.95);
        let dim = color(1.0, 1.0, 1.0, 0.62);
        self.text("设置", Rect::new(20.0, 6.0, 120.0, 36.0), &self.text_title, white);
        let rows: [(&str, String, &str); ui::SETTINGS_ROWS] = [
            ("长按右键倍速", format!("{:.2}x", snap.hold_speed), "点击切换"),
            ("单击快进/快退", format!("{:.0} 秒", snap.click_seek_seconds), "点击切换"),
            ("AMD 插帧 amf_frc", if snap.amf_frc_enabled { "开".into() } else { "关".into() }, "需重启播放生效"),
            ("侧边栏排序", snap.sort_label.to_string(), "点击切换"),
        ];
        for (i, (label, value, hint)) in rows.iter().enumerate() {
            let y = ui::SETTINGS_HEADER_H + i as f32 * ui::SETTINGS_ROW_H;
            let row = Rect::new(12.0, y + 4.0, rect.w - 24.0, ui::SETTINGS_ROW_H - 8.0);
            if snap.hover == Hit::SettingsRow(i) {
                self.fill_rounded(row, 14.0, color(1.0, 1.0, 1.0, 0.10));
            }
            self.text(label, Rect::new(24.0, y + 2.0, 170.0, 26.0), &self.text_normal, white);
            self.text(hint, Rect::new(24.0, y + 26.0, 170.0, 20.0), &self.text_small, dim);
            // Value pill on the right
            let pill = Rect::new(rect.w - 116.0, y + 10.0, 92.0, 32.0);
            self.fill_rounded(pill, 16.0, color(1.0, 1.0, 1.0, 0.14));
            self.stroke_rounded(pill, 16.0, color(1.0, 1.0, 1.0, 0.32), 1.0);
            self.text(value, pill, &self.text_center, white);
        }
        self.text(
            "改动即时保存到 data/config/settings.json",
            Rect::new(20.0, rect.h - 34.0, rect.w - 40.0, 22.0),
            &self.text_small,
            dim,
        );
        self.end(panel);
    }
}

/// Create a panel visual + swap chain as a child of `root`.
pub fn create_panel(
    dcomp: &IDCompositionDevice,
    factory: &IDXGIFactory2,
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    root: &IDCompositionVisual,
    rect: Rect,
) -> windows::core::Result<Panel> {
    unsafe {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: rect.w.max(2.0) as u32,
            Height: rect.h.max(2.0) as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = factory.CreateSwapChainForComposition(device, &desc, None)?;
        let visual = dcomp.CreateVisual()?;
        visual.SetContent(&swap_chain)?;
        visual.SetOffsetX2(rect.x)?;
        visual.SetOffsetY2(rect.y)?;
        // Z-order gotcha: with a NULL reference visual, insertAbove=TRUE
        // puts the child BELOW all siblings and FALSE puts it ABOVE all
        // (MSDN IDCompositionVisual::AddVisual). Panels must be on top
        // of the video visual, so insertAbove=FALSE here.
        root.AddVisual(&visual, false, None)?;
        Ok(Panel { visual, swap_chain, rect })
    }
}

impl Panel {
    pub fn resize(&mut self, rect: Rect) -> windows::core::Result<()> {
        let size_changed =
            (rect.w - self.rect.w).abs() > 0.5 || (rect.h - self.rect.h).abs() > 0.5;
        self.rect = rect;
        if size_changed {
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0,
                    rect.w.max(2.0) as u32,
                    rect.h.max(2.0) as u32,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        Ok(())
    }
    pub fn set_offset(&self, x: f32, y: f32) {
        unsafe {
            let _ = self.visual.SetOffsetX2(x);
            let _ = self.visual.SetOffsetY2(y);
        }
    }
    pub fn set_opacity(&self, opacity: f32) {
        if let Ok(visual2) = self.visual.cast::<IDCompositionVisual3>() {
            unsafe {
                let _ = visual2.SetOpacity2(opacity.clamp(0.0, 1.0));
            }
        }
    }
}

/// Ease-out cubic value at time t (seconds) — matches the DComp
/// polynomial below, so interruption can resume from the current value.
pub fn ease_out_value(from: f32, to: f32, elapsed_s: f32, duration_s: f32) -> f32 {
    if duration_s <= 0.0 {
        return to;
    }
    let u = (elapsed_s / duration_s).clamp(0.0, 1.0);
    let f = 1.0 - (1.0 - u).powi(3);
    from + (to - from) * f
}

fn ease_out_animation(
    dcomp: &IDCompositionDevice,
    from: f32,
    to: f32,
    duration_ms: u32,
) -> Option<IDCompositionAnimation> {
    let t = duration_ms as f64 / 1000.0;
    if t <= 0.0 {
        return None;
    }
    let d = (to - from) as f64;
    unsafe {
        let anim = dcomp.CreateAnimation().ok()?;
        // value(t) = from + d*(3u - 3u^2 + u^3), u = t/T
        anim.AddCubic(0.0, from, (d * 3.0 / t) as f32, (d * -3.0 / (t * t)) as f32, (d / (t * t * t)) as f32)
            .ok()?;
        anim.End(t, to).ok()?;
        Some(anim)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum AnimProp {
    OffsetX,
    OffsetY,
    Opacity,
}

/// Animate one visual property on the compositor thread.
pub fn animate(
    dcomp: &IDCompositionDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    duration_ms: u32,
) {
    unsafe {
        match ease_out_animation(dcomp, from, to, duration_ms) {
            Some(anim) => {
                let _ = match prop {
                    AnimProp::OffsetX => visual.SetOffsetX(&anim),
                    AnimProp::OffsetY => visual.SetOffsetY(&anim),
                    AnimProp::Opacity => match visual.cast::<IDCompositionVisual3>() {
                        Ok(v2) => v2.SetOpacity(&anim),
                        Err(e) => Err(e),
                    },
                };
            }
            None => {
                let _ = match prop {
                    AnimProp::OffsetX => visual.SetOffsetX2(to),
                    AnimProp::OffsetY => visual.SetOffsetY2(to),
                    AnimProp::Opacity => match visual.cast::<IDCompositionVisual3>() {
                        Ok(v2) => v2.SetOpacity2(to),
                        Err(e) => Err(e),
                    },
                };
            }
        }
        let _ = dcomp.Commit();
    }
}

/// Append one line to the portable app log (data/logs/app.log).
pub fn append_log(path: &std::path::Path, msg: &str) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}
