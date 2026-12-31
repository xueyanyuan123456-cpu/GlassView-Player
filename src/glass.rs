//! Liquid-glass panel rendering: Direct2D drawing into per-panel
//! DirectComposition swap chains, animated with IDCompositionAnimation
//! (compositor thread, refresh-rate driven — no per-frame timers).
//!
//! Glass material: ModernGlass-style shader (glass_shader.rs) over
//! a blurred backdrop of the video; the glass-opacity slider drives
//! the tint on all surfaces. The D2D tint fill remains as fallback.
//! All
//! sizes are physical pixels; base sizes multiply by
//! `UiSnapshot::scale`.

use crate::gesture::format_time;
use crate::glass_shader::{MorphParams, shared_texture, GlassFx, GlassParams, SharedTexture};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use crate::ui::{self, Hit, PlaylistItem, Rect};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BORDER_MODE_HARD, D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry,
    ID2D1SolidColorBrush, CLSID_D2D1GaussianBlur, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW as D2D1_BMP_NO_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_MAP_OPTIONS_READ,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, DCompositionCreateDevice2, DCompositionCreateDevice3,
    IDCompositionAnimation, IDCompositionDesktopDevice, IDCompositionDevice,
    IDCompositionDevice2, IDCompositionDevice3, IDCompositionRectangleClip,
    IDCompositionScaleTransform,
    IDCompositionTarget, IDCompositionVisual,
    IDCompositionVisual3,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGIKeyedMutex, IDXGIResource1, IDXGISurface, IDXGISwapChain1,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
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
#[derive(Clone)]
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
    pub thumb_size: crate::settings::ThumbSize,
    pub show_filename: bool,
    pub show_file_size: bool,
    pub playback_mode: crate::settings::PlaybackMode,
    pub sidebar_visible: bool,
    pub fullscreen: bool,
    /// In-memory thumbnails by file path (never written to disk).
    pub thumbs: &'a std::collections::HashMap<std::path::PathBuf, std::sync::Arc<ThumbPixels>>,
    /// Video aspect ratios (w/h) by path, kept separately from
    /// the pixel LRU so row heights never jump back to the
    /// placeholder when pixels are evicted.
    pub thumb_aspects: &'a std::collections::HashMap<std::path::PathBuf, f32>,
    /// Variable sidebar row heights (physical px), shared by
    /// drawing, hit testing, scrolling and the scrollbar.
    pub sidebar_row_heights: &'a [f32],
    pub click_seek_seconds: f64,
    pub wheel_scroll_multiplier: f64,
    /// Sidebar middle-click autoscroll anchor, sidebar-local
    /// physical px; None when autoscroll is off. Drawn as a
    /// mask + anchor marker over the list.
    pub autoscroll_anchor: Option<(f32, f32)>,
    /// Current file is favorited.
    pub current_favorited: bool,
    /// The star is on its own animation layers right now.
    pub star_animating: bool,
    /// build-new 88: unfavorite bubble replaces the outer
    /// ring; skip the button glass circle while it lives.
    pub favorite_bubble: bool,
    /// build-new 37 Apple pop scale per float button [star, gear].
    pub float_scale: [f32; 2],
    /// Sidebar shows the favorites list instead of the folder.
    pub favorites_mode: bool,
    /// build-new 90: real folder name for the sidebar title.
    pub folder_name: String,
    /// build-new 75: search open/morphing hides its button.
    pub search_button_hidden: bool,
    pub amf_frc_enabled: bool,
    pub start_fullscreen: bool,
    pub ui_hide_seconds: f64,
    pub glass_opacity: f64,
    pub glass_refraction: f64,
    pub glass_dispersion: f64,
    /// Hover level 0..1 of the current and the previous target.
    pub hover_t: f32,
    pub prev_hover: Hit,
    pub prev_t: f32,
    pub glass_frost: f64,
    pub glass_render_scale: f64,
    pub sidebar_pinned: bool,
    /// 0 = main settings, 1 = glass sub-page.
    pub settings_page: u8,
    pub thumb_disk_cache: bool,
    pub favorites_name: &'a str,
    pub fav_folders: &'a [String],
    pub settings_scroll: f32,
    /// build-new 105: F6 tuning panel scroll + hover row.
    pub tuning_scroll: f32,
    pub tuning_hover: Option<usize>,
    /// Name input (or its morph) owns the "+" button.
    pub folder_naming: bool,
    pub folder_error: &'a str,
    pub cache_secs: f64,
    pub thumb_cache_mb: f64,
    pub live_rewind_gb: f64,
    pub popup_anim_mode: crate::settings::PopupAnimMode,
    pub normal_anim_duration: f64,
    pub dust_duration: f64,
    pub apple_anim_duration: f64,
    /// (page,row,text,select-all: first keystroke replaces).
    pub settings_edit: Option<(u8, usize, &'a str, bool)>,
    /// Control-bar auto-hide mode on (eye button active state).
    pub control_autohide: bool,
    /// Progress knob pressed/dragging (glass knob enlarges).
    pub seek_active: bool,
    pub has_file: bool,
    /// build-new 107: menu can reveal the current file in
    /// Explorer (false with no file / live .m3u).
    pub can_locate: bool,
    /// build-new 107: menu page (0 items, 1 favorites folders,
    /// the settings page-3 component hosted in the menu).
    pub menu_page: u8,
    pub menu_fav_scroll: f32,
    /// Animated menu hover glass block top (panel-local px)
    /// and its fade level; None = no hover block.
    pub menu_hover_y: Option<f32>,
    pub menu_hover_alpha: f32,
    /// DPI scale factor (1.0 = 96 DPI); rects are physical pixels.
    pub scale: f32,
    /// Window is maximized: window button shows the restore glyph.
    pub maximized: bool,
    /// Media page (build-new 16): subtitle/audio state + lens.
    pub subtitle_enabled: bool,
    pub subtitle_label: String,
    pub subtitle_hint: String,
    pub audio_label: String,
    pub audio_hint: String,
    pub magnifier_enabled: bool,
    pub magnifier_square: bool,
    pub magnifier_size: f64,
    pub magnifier_zoom: f64,
    /// build-new 64 animation inputs.
    /// build-new 68: a separate visual draws the playing frame.
    pub native_highlight: bool,
    pub icon_swap_t: f32,
    pub press_hit: Hit,
    pub press_scale: f32,
}

impl UiSnapshot<'_> {
    pub fn level(&self, hit: Hit) -> f32 {
        if self.pressed == hit {
            1.0
        } else if self.hover == hit {
            self.hover_t
        } else if self.prev_hover == hit {
            self.prev_t
        } else {
            0.0
        }
    }
}

// Unified dark-glass palette: white text on tinted blur.
// `ink` is the primary foreground (white); `muted` is the
// plugin's secondary text color #AEB7C4.
/// Glass toggle knob position 0..1 with a short ease-out.
fn toggle_t(from: f32, on: bool, started: std::time::Instant) -> f32 {
    let target = if on { 1.0 } else { 0.0 };
    let p = (started.elapsed().as_secs_f32() / crate::tuning::get().anim_toggle_s).clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - p).powi(3);
    from + (target - from) * e
}

fn ink(a: f32) -> D2D1_COLOR_F {
    color(1.0, 1.0, 1.0, a)
}
fn muted(a: f32) -> D2D1_COLOR_F {
    color(0xAE as f32 / 255.0, 0xB7 as f32 / 255.0, 0xC4 as f32 / 255.0, a)
}
fn white(a: f32) -> D2D1_COLOR_F {
    color(1.0, 1.0, 1.0, a)
}
fn accent(a: f32) -> D2D1_COLOR_F {
    color(0.04, 0.52, 1.0, a) // system blue
}

/// One decoded thumbnail frame, BGRA8 tightly packed, top row
/// first, alpha opaque. Held only in memory.
pub struct ThumbPixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// One floating glass panel: a DComp visual + its own composition
/// swap chain, drawn with D2D in panel-local coordinates.
pub struct Panel {
    pub visual: IDCompositionVisual,
    /// Optional clipping parent visual (sidebar content layer):
    /// parent sits at the list viewport with a clip rect, the
    /// panel visual itself is offset by the scroll animation.
    pub parent: Option<IDCompositionVisual>,
    /// Rounded rectangle clip on the parent (sidebar content):
    /// bottom corners follow the frame's 30px radius so the
    /// square content layer cannot leak past the curve.
    clip: Option<IDCompositionRectangleClip>,
    clip_bottom_radius: (f32, f32),
    swap_chain: IDXGISwapChain1,
    chain_w: f32,
    chain_h: f32,
    pub rect: Rect, // current layout rect in client coordinates
    name: &'static str,
    log_path: std::path::PathBuf,
    /// Bitmask of DComp failure kinds already logged for this
    /// panel, so a persistent failure is recorded once instead
    /// of flooding app.log on every settle/toggle.
    logged_failures: std::cell::Cell<u8>,
}

/// Text formats for one DPI scale. The *_ellipsis variants are
/// single-line with character trimming + "…" sign, so long file
/// names truncate instead of wrapping over the row below.
#[derive(Clone)]
struct TextFormats {
    small: IDWriteTextFormat,
    title: IDWriteTextFormat,
    center: IDWriteTextFormat,
    normal_ellipsis: IDWriteTextFormat,
    small_ellipsis: IDWriteTextFormat,
    title_ellipsis: IDWriteTextFormat,
    time_bold: IDWriteTextFormat,
    settings_label: IDWriteTextFormat,
    menu_label: IDWriteTextFormat,
    menu_hint: IDWriteTextFormat,
}

struct Backdrop {
    /// Blurred frame (rows per ui::backdrop_rows; sampled by shader).
    blurred: SharedTexture,
    /// Unblurred frame for clear glass and the lens rim.
    sharp: SharedTexture,
    /// Unblurred downscale, reused per capture.
    scratch: ID2D1Bitmap1,
    src_w: u32,
    src_h: u32,
    blurred_rows: u32,
    sharp_rows: u32,
}

/// ModernGlass look at 50% render scale on 1440p: 270 blurred /
/// 720 sharp rows, Gaussian sigma 3 (scaled with blurred rows so
/// frost strength stays constant as resolution changes).

/// build-new 27: NT handles + publish generation handed to
/// the dust thread. The dust overlay keeps its OWN D3D11
/// device (build-new 26 same-device sharing removed the
/// main GPU device when particles faulted); it opens these
/// shared textures and copies whichever slot the UI thread
/// last published into a private texture (build-new 28:
/// sampling the shared slot directly flickered, because
/// the writer could overwrite it while the reader's GPU
/// was still sampling). `published` is a monotonic
/// generation whose parity is the slot index, so the
/// reader can tell a fresh publish of the same slot from
/// no publish. Keyed mutex protocol per slot: writer
/// AcquireSync(0) -> draw -> ReleaseSync(1); reader
/// AcquireSync(1) -> copy to private -> ReleaseSync(0).
pub struct LiveDustHandles {
    pub handles: [usize; 2],
    pub published: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

struct LiveSlot {
    _tex: ID3D11Texture2D,
    bitmap: ID2D1Bitmap1,
    mutex: IDXGIKeyedMutex,
}

struct LiveSlots {
    slots: [LiveSlot; 2],
    published: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    next: usize,
    writing: Option<usize>,
    /// Monotonic publish generation; parity = slot index
    /// (slots strictly alternate on successful publishes).
    generation: usize,
}

/// Which slice of the settings panel one draw paints
/// (build-new 99): Full is the old single-panel composite
/// (capture paths), Base is glass/header/close only, and
/// Content is the overscan row layer that scrolls by DComp
/// offset with zero per-frame D2D work.
#[derive(Clone, Copy)]
enum SettingsDrawMode {
    Full,
    Base,
    /// `live_knobs` (build-new 106): slider knobs live on
    /// their own layer redrawn per scroll frame, so the
    /// content layer must not paint them (frozen refraction
    /// under a live knob would double-draw).
    Content { base_scroll: f32, overscan: f32, live_knobs: bool, clip_top: f32 },
}

/// Slider fill fraction for one settings row (build-new 106:
/// shared by the row draw and the live knob layer so the
/// knob can never disagree with its track).
fn settings_slider_frac(snap: &UiSnapshot, i: usize) -> f32 {
    match (snap.settings_page, i) {
        (2, ui::MEDIA_MAG_SIZE_ROW) => (snap.magnifier_size - 160.0) / 1440.0,
        (2, ui::MEDIA_MAG_ZOOM_ROW) => (snap.magnifier_zoom - 1.5) / 2.5,
        (2, ui::MEDIA_CACHE_SECS_ROW) => (snap.cache_secs - 10.0) / 590.0,
        (2, ui::MEDIA_THUMB_CAP_ROW) => (snap.thumb_cache_mb - 100.0) / 400.0,
        (2, ui::MEDIA_LIVE_REWIND_ROW) => (snap.live_rewind_gb - 2.0) / 18.0,
        (_, ui::REFRACTION_SLIDER_ROW) => snap.glass_refraction / 2.0,
        (_, ui::DISPERSION_SLIDER_ROW) => snap.glass_dispersion,
        (_, ui::FROST_SLIDER_ROW) => snap.glass_frost,
        (_, ui::RENDER_SCALE_SLIDER_ROW) => (snap.glass_render_scale - 0.5) / 0.5,
        (_, ui::GLASS_NORMAL_DURATION_ROW) => (snap.normal_anim_duration - 0.10) / 0.50,
        (_, ui::GLASS_DUST_DURATION_ROW) => (snap.dust_duration - 0.3) / 1.7,
        (_, ui::GLASS_APPLE_DURATION_ROW) => (snap.apple_anim_duration - 0.10) / 0.90,
        _ => snap.glass_opacity / 0.95,
    }.clamp(0.0, 1.0) as f32
}

pub struct GlassRenderer {
    log_path: std::path::PathBuf,
    d2d_factory: ID2D1Factory1,
    error_logged: std::cell::Cell<bool>,
    d2d: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    /// Cached formats keyed by scale bits; rebuilt only when the
    /// DPI scale changes, not on every 120ms control-bar redraw.
    formats: std::cell::RefCell<Option<(u32, TextFormats)>>,
    /// D2D bitmaps created from in-memory thumbnails, keyed by
    /// path, with LRU order (oldest first) for bounded eviction.
    /// Latest blurred video backdrop (quarter-resolution),
    /// captured from the video swap chain back buffer by
    /// `capture_backdrop`; panels sample the region behind
    /// themselves. None until the first capture (tint-only
    /// fallback, alpha floor keeps text readable).
    backdrop: std::cell::RefCell<Option<Backdrop>>,
    device: ID3D11Device,
    fx: std::cell::RefCell<Option<GlassFx>>,
    /// Refraction, dispersion (from the latest snapshot).
    lens: std::cell::Cell<(f32, f32, f32)>,
    /// build-new 68: x origin of the current target; every
    /// SetTransform must add it (merged drag panel).
    base_x: std::cell::Cell<f32>,
    /// build-new 68: playing-row frame lives on its own visual.
    native_hl: std::cell::Cell<bool>,
    /// Whether the last panel used the shader or the fallback.
    shader_active: std::cell::Cell<bool>,
    thumb_bitmaps: std::cell::RefCell<(
        std::collections::HashMap<std::path::PathBuf, windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
        std::collections::VecDeque<std::path::PathBuf>,
    )>,
    /// build-new 23 dust-appear capture: next begin() draws into
    /// an offscreen texture instead of the panel swap chain,
    /// end() reads the pixels back (premultiplied BGRA, panel
    /// only, transparent corners) for the particle overlay.
    capture_armed: std::cell::Cell<bool>,
    /// build-new 108: true while a capture/live draw is in
    /// flight (arm consumed by begin), so baked hover etc.
    /// still paint into the offscreen panel image.
    capture_draw_active: std::cell::Cell<bool>,
    capture_size: std::cell::Cell<Option<(u32, u32)>>,
    capture_target: std::cell::RefCell<Option<SharedTexture>>,
    captured: std::cell::RefCell<Option<(u32, u32, Vec<u8>)>>,
    /// build-new 27 live shared-texture slots for dust.
    live: std::cell::RefCell<Option<LiveSlots>>,
    live_armed: std::cell::Cell<bool>,
    /// Apple morph: the next draw goes into this texture with
    /// the glass left out (content layer only).
    content_armed: std::cell::Cell<Option<(u32, u32)>>,
    content_target: std::cell::RefCell<Option<SharedTexture>>,
    content_only: std::cell::Cell<bool>,
    /// build-new 44: knob circles recorded during a content
    /// capture, replayed by PSMorph as true glass SDFs.
    content_knobs: std::cell::RefCell<Vec<[f32; 4]>>,
    /// Next stroke_rounded is a content-layer knob rim the
    /// morph shader redraws itself; skip the D2D copy.
    suppress_knob_stroke: std::cell::Cell<bool>,
    /// Glass toggle knob animation per (page,row): (on, started, from_t).
    toggle_anim: std::cell::RefCell<std::collections::HashMap<(u8, usize), (bool, std::time::Instant, f32)>>,
}

impl GlassRenderer {
    pub fn new(dxgi_device: &IDXGIDevice, log_path: std::path::PathBuf) -> windows::core::Result<Self> {
        unsafe {
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = factory.CreateDevice(dxgi_device)?;
            let d2d = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let device: ID3D11Device = dxgi_device.cast()?;
            let fx = match GlassFx::new(&device) {
                Ok(fx) => Some(fx),
                Err(e) => {
                    append_log(&log_path, &format!("glass shader unavailable: {e}"));
                    None
                }
            };
            let renderer = Self {
                log_path,
                d2d_factory: factory,
                error_logged: std::cell::Cell::new(false),
                d2d,
                dwrite,
                formats: std::cell::RefCell::new(None),
                backdrop: std::cell::RefCell::new(None),
                device,
                fx: std::cell::RefCell::new(fx),
                lens: std::cell::Cell::new((1.0, 0.2, 0.6)),
                base_x: std::cell::Cell::new(0.0),
                native_hl: std::cell::Cell::new(false),
                shader_active: std::cell::Cell::new(false),
                thumb_bitmaps: std::cell::RefCell::new((std::collections::HashMap::new(), std::collections::VecDeque::new())),
                content_armed: std::cell::Cell::new(None),
                content_target: std::cell::RefCell::new(None),
                content_only: std::cell::Cell::new(false),
                content_knobs: std::cell::RefCell::new(Vec::new()),
                suppress_knob_stroke: std::cell::Cell::new(false),
                capture_armed: std::cell::Cell::new(false),
                capture_draw_active: std::cell::Cell::new(false),
                capture_size: std::cell::Cell::new(None),
                capture_target: std::cell::RefCell::new(None),
                captured: std::cell::RefCell::new(None),
                live: std::cell::RefCell::new(None),
                live_armed: std::cell::Cell::new(false),
                toggle_anim: std::cell::RefCell::new(std::collections::HashMap::new()),
            };
            // Fail fast at startup if text formats cannot be created.
            renderer.make_formats(1.0)?;
            Ok(renderer)
        }
    }

    fn make_formats(&self, scale: f32) -> windows::core::Result<TextFormats> {
        let s = ui::sane_scale(scale);
        unsafe {
            let make = |size: f32, weight: DWRITE_FONT_WEIGHT, center: bool, ellipsis: bool| {
                let family = widez("Microsoft YaHei UI");
                let locale = widez("zh-CN");
                let fmt = self.dwrite.CreateTextFormat(
                    PCWSTR(family.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * s,
                    PCWSTR(locale.as_ptr()),
                )?;
                fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                if center {
                    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                } else {
                    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                }
                if ellipsis {
                    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    let sign = self.dwrite.CreateEllipsisTrimmingSign(&fmt)?;
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    fmt.SetTrimming(&trimming, &sign)?;
                }
                Ok::<_, windows::core::Error>(fmt)
            };
            Ok(TextFormats {
                small: make(11.5, DWRITE_FONT_WEIGHT_NORMAL, false, false)?,
                title: make(16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, false)?,
                center: make(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false)?,
                normal_ellipsis: make(13.5, DWRITE_FONT_WEIGHT_NORMAL, false, true)?,
                small_ellipsis: make(11.5, DWRITE_FONT_WEIGHT_NORMAL, false, true)?,
                title_ellipsis: make(17.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, true)?,
                // Playback time: larger + semibold (user build #27).
                time_bold: make(15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, true)?, // 62: NO_WRAP, never fold h:mm:ss
                settings_label: make(15.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, true)?,
                // build-new 40: menu labels 14.5 semibold (user).
                menu_label: make(14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, true)?,
                menu_hint: make(13.0, DWRITE_FONT_WEIGHT_BOLD, false, true)?,
            })
        }
    }

    /// Formats for `scale`, from cache when unchanged. COM clones
    /// are cheap refcount bumps, so callers hold their own set.
    fn formats(&self, scale: f32) -> Option<TextFormats> {
        let s = ui::sane_scale(scale);
        let key = s.to_bits();
        if let Some((cached_key, formats)) = &*self.formats.borrow() {
            if *cached_key == key {
                return Some(formats.clone());
            }
        }
        match self.make_formats(s) {
            Ok(formats) => {
                *self.formats.borrow_mut() = Some((key, formats.clone()));
                Some(formats)
            }
            Err(e) => {
                self.log_once(format!("glass: CreateTextFormat failed: {e}"));
                None
            }
        }
    }

    pub fn has_backdrop(&self) -> bool { self.backdrop.borrow().is_some() }

    fn brush(&self, c: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.d2d.CreateSolidColorBrush(&c, None).ok() }
    }

    fn fill_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.FillRoundedRectangle(&rounded(r, radius), &b) };
        }
    }
    fn stroke_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F, width: f32) {
        if self.suppress_knob_stroke.replace(false) {
            return;
        }
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.DrawRoundedRectangle(&rounded(r, radius), &b, width, None) };
        }
    }
    fn fill_rect(&self, r: Rect, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.FillRectangle(&d2d_rect(r), &b) };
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

    /// Text with a soft dark shadow — legibility floor for white
    /// text on dark glass over bright frames.
    fn text_shadowed(&self, s: &str, r: Rect, fmt: &IDWriteTextFormat, c: D2D1_COLOR_F, scale: f32) {
        let off = (1.0 * scale).max(0.5);
        self.text(s, Rect::new(r.x, r.y + off, r.w, r.h), fmt, color(0.0, 0.0, 0.0, 0.45));
        self.text(s, r, fmt, c);
    }

    fn gradient_brush(
        &self,
        r: Rect,
        stops: &[D2D1_GRADIENT_STOP],
    ) -> Option<windows::Win32::Graphics::Direct2D::ID2D1LinearGradientBrush> {
        unsafe {
            let collection = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                &self.d2d,
                stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: r.x, Y: r.y },
                endPoint: Vector2 { X: r.x, Y: r.bottom() },
            };
            self.d2d.CreateLinearGradientBrush(&props, None, &collection).ok()
        }
    }

    fn fill_rounded_gradient(&self, r: Rect, radius: f32, stops: &[D2D1_GRADIENT_STOP]) {
        if let Some(brush) = self.gradient_brush(r, stops) {
            unsafe { self.d2d.FillRoundedRectangle(&rounded(r, radius), &brush) };
        }
    }

    /// Capture the current video frame as the blurred glass
    /// backdrop: downscale the swap-chain back buffer to
    /// quarter resolution, then D2D Gaussian blur (D2D effects
    /// on the sampled frame).
    /// Called throttled (~25Hz, UI visible only) BEFORE Present
    /// while the back buffer still holds the frame. GPU-only;
    /// failure leaves the previous backdrop (or tint-only).
    pub fn capture_backdrop(
        &self,
        back_buffer: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        src_w: u32,
        src_h: u32,
        render_scale: f64,
    ) -> bool {
        if src_w < 8 || src_h < 8 {
            return false;
        }
        let (qh, sh) = ui::backdrop_rows(src_h, render_scale);
        let qw = ((src_w as u64 * qh as u64 / src_h as u64) as u32).max(2);
        unsafe {
            // mpv may leave the back buffer bound as render target,
            // which would make it read back as empty.
            if let Ok(context) = self.device.GetImmediateContext() {
                context.OMSetRenderTargets(None, None);
            }
            let surface: IDXGISurface = match back_buffer.cast() {
                Ok(s) => s,
                Err(_) => return false,
            };
            let src_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let src = match self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&src_props)) {
                Ok(b) => b,
                Err(e) => {
                    self.log_once(format!("backdrop: CreateBitmapFromDxgiSurface failed: {e}"));
                    return false;
                }
            };
            // Reuse quarter-res bitmaps while the size is stable.
            let mut slot = self.backdrop.borrow_mut();
            let reuse = slot.as_ref().map(|b| {
                b.src_w == src_w && b.src_h == src_h
                    && b.blurred_rows == qh && b.sharp_rows == sh
            }).unwrap_or(false);
            if !reuse {
                let tgt_props = D2D1_BITMAP_PROPERTIES1 {
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    ..src_props
                };
                let size = D2D_SIZE_U { width: qw, height: qh };
                let sw = ((src_w as u64 * sh as u64 / src_h as u64) as u32).max(2);
                let (Ok(sharp), Ok(scratch), Ok(blurred)) = (
                    shared_texture(&self.device, &self.d2d, sw, sh, D2D1_BITMAP_OPTIONS_TARGET),
                    self.d2d.CreateBitmap(size, None, 0, &tgt_props),
                    shared_texture(&self.device, &self.d2d, qw, qh, D2D1_BITMAP_OPTIONS_TARGET),
                ) else {
                    self.log_once("backdrop: bitmap creation failed".into());
                    return false;
                };
                *slot = Some(Backdrop { blurred, sharp, scratch, src_w, src_h, blurred_rows: qh, sharp_rows: sh });
            }
            let bd = slot.as_ref().unwrap();
            // 0) Clear-glass source.
            let sharp_size = bd.sharp.bitmap.GetSize();
            self.d2d.SetTarget(&bd.sharp.bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 1.0)));
            self.d2d.DrawBitmap(
                &src,
                Some(&d2d_rect(Rect::new(0.0, 0.0, sharp_size.width, sharp_size.height))),
                1.0,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
            if self.d2d.EndDraw(None, None).is_err() {
                self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
                return false;
            }
            // 1) Downscale frame -> scratch.
            self.d2d.SetTarget(&bd.scratch);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 1.0)));
            self.d2d.DrawBitmap(
                &src,
                Some(&d2d_rect(Rect::new(0.0, 0.0, qw as f32, qh as f32))),
                1.0,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
            if self.d2d.EndDraw(None, None).is_err() {
                self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
                return false;
            }
            // 2) Gaussian blur scratch -> bitmap.
            let effect = match self.d2d.CreateEffect(&CLSID_D2D1GaussianBlur) {
                Ok(e) => e,
                Err(e) => {
                    self.log_once(format!("backdrop: CreateEffect(blur) failed: {e}"));
                    return false;
                }
            };
            effect.SetInput(0, &bd.scratch, true);
            // Sigma scales with blurred rows: same visual frost
            // at any render scale (3.0 at the 270-row baseline).
            let stddev = 3.0f32 * qh as f32 / 270.0;
            let _ = effect.SetValue(
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &stddev.to_ne_bytes(),
            );
            let border = D2D1_BORDER_MODE_HARD.0;
            let _ = effect.SetValue(
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &border.to_ne_bytes(),
            );
            self.d2d.SetTarget(&bd.blurred.bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 1.0)));
            let Ok(output) = effect.GetOutput() else {
                self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
                return false;
            };
            self.d2d.DrawImage(
                &output, None, None,
                D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            let ok = self.d2d.EndDraw(None, None).is_ok();
            self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            ok
        }
    }

    /// Draw the blurred backdrop region behind a panel: `client`
    /// is the panel's rect in window client coordinates (where
    /// it sits over the video), `local` the same rect in panel
    /// drawing coordinates. Rounded-corner clipped via a D2D
    /// layer mask so no square corners leak past the rim.
    fn draw_backdrop(&self, client: Rect, local: Rect, radius: f32) {
        let slot = self.backdrop.borrow();
        let Some(bd) = slot.as_ref() else { return };
        if bd.src_w == 0 || bd.src_h == 0 {
            return;
        }
        // Source region in backdrop coordinates.
        let down = bd.src_h as f32 / bd.blurred_rows.max(1) as f32;
        let src = Rect::new(client.x / down, client.y / down, client.w / down, client.h / down);
        unsafe {
            let geo: Option<ID2D1Geometry> = self
                .d2d_factory
                .CreateRoundedRectangleGeometry(&rounded(local, radius))
                .ok()
                .and_then(|g| g.cast().ok());
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: d2d_rect(local),
                geometricMask: std::mem::ManuallyDrop::new(geo),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2 {
                    M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0,
                },
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.d2d.PushLayer(&params, None::<&windows::Win32::Graphics::Direct2D::ID2D1Layer>);
            // PushLayer copies the mask; release our reference
            // (ManuallyDrop would leak one COM ref per redraw).
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
            windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::DrawBitmap(
                &self.d2d, &bd.blurred.bitmap,
                Some(&d2d_rect(local)),
                1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&d2d_rect(src)),
            );
            self.d2d.PopLayer();
        }
    }

    /// Shader glass (refraction, rim light). False when the shader
    /// or the backdrop is unavailable.
    /// build-new 31: same shader pass drawn at an offset inside
    /// a larger target (float-pair union overlay). `r` stays
    /// button-local for the shader; only the blit moves.
    fn draw_liquid_glass_at(&self, client: Rect, r: Rect, radius: f32, scale: f32, opacity: f64, dest_x: f32, dest_y: f32) -> bool {
        self.draw_liquid_glass_knob(client, r, radius, scale, opacity, dest_x, dest_y, false)
    }

    fn draw_liquid_glass_knob(&self, client: Rect, r: Rect, radius: f32, scale: f32, opacity: f64, dest_x: f32, dest_y: f32, knob: bool) -> bool {
        let slot = self.backdrop.borrow();
        let Some(bd) = slot.as_ref() else { return false };
        let mut fx = self.fx.borrow_mut();
        let Some(fx) = fx.as_mut() else { return false };
        let params = GlassParams {
            client: [client.x, client.y, client.w, client.h],
            shape: [r.x, r.y, r.w, r.h],
            frame_radius_unit: [bd.src_w as f32, bd.src_h as f32, radius, scale],
            look: [
                // Knob: encode -(conc + 2), shader drops rim light.
                if knob { -(ui::glass_concentration(opacity) + 2.0) }
                else { ui::glass_concentration(opacity) },
                self.lens.get().2,
                self.lens.get().0,
                self.lens.get().1,
            ],
            tune: crate::tuning::get().glass_uniform(),
        };
        let Some(bitmap) = fx.render(&self.d2d, &bd.blurred.srv, &bd.sharp.srv, &params) else {
            self.log_once("glass: shader pass failed".into());
            return false;
        };
        let dest = Rect::new(dest_x, dest_y, client.w.ceil(), client.h.ceil());
        unsafe {
            self.d2d.DrawBitmap(
                &bitmap,
                Some(&d2d_rect(dest)),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
            // Same-sized panels reuse the texture: submit now.
            if self.d2d.Flush(None, None).is_err() {
                return false;
            }
        }
        true
    }

    /// Unified modernz dark glass, ONE geometry layer: blurred
    /// backdrop clipped to `r`, ONE tint fill (sheen folded into
    /// the gradient stops), ONE concentric hairline stroke.
    /// Build #30 window pill read as a double layer because this
    /// drew backdrop + tint + sheen fills, two rim strokes and a
    /// specular line, all near-coincident on a 40px pill.
    /// `client` locates the panel over the video for backdrop
    /// sampling; `r` is panel-local. Single source: every layer
    /// below uses exactly `r` / `radius`.
    fn glass_panel(&self, client: Rect, r: Rect, radius: f32, scale: f32, opacity: f64) {
        self.glass_panel_at(client, r, radius, scale, opacity, 0.0, 0.0)
    }

    /// build-new 31: glass_panel inside a larger target; `r` is
    /// target-local (offset included), shader shape stays
    /// button-local, blit lands at (dest_x, dest_y).
    fn glass_panel_at(&self, client: Rect, r: Rect, radius: f32, scale: f32, opacity: f64, dest_x: f32, dest_y: f32) {
        if self.content_only.get() {
            return;
        }
        let s = ui::sane_scale(scale);
        // build-new 110: shader shape must sit at the same
        // rect the caller strokes/fills, expressed in bitmap
        // coordinates (r relative to the blit dest). The old
        // hard-coded (1,1) only matched panels whose local
        // rect starts at (1,1); the hover layer local is
        // (0,0,w,h), so its shader rim landed 1px inside the
        // D2D stroke on the top/left and clipped on the
        // right/bottom: the double-edge ghost.
        let shape = Rect::new(r.x - dest_x, r.y - dest_y, r.w, r.h);
        let shader = self.draw_liquid_glass_at(client, shape, radius, s, opacity, dest_x, dest_y);
        self.shader_active.set(shader);
        if shader {
            return;
        }
        self.draw_backdrop(client, r, radius);
        let a = ui::glass_tint_alpha(opacity);
        // Top stop lightened (sheen), bottom stop deeper tint.
        let top = color(0.16, 0.17, 0.20, a);
        // Bottom stop deeper, but proportional: at 0%
        // concentration both stops are fully transparent
        // (build-new 8 zero base; was a+0.05, never zero).
        let bottom = color(0x17 as f32 / 255.0, 0x18 as f32 / 255.0, 0x1C as f32 / 255.0,
            (a * 1.2).min(0.92));
        self.fill_rounded_gradient(r, radius, &[
            D2D1_GRADIENT_STOP { position: 0.0, color: top },
            D2D1_GRADIENT_STOP { position: 1.0, color: bottom },
        ]);
        // Single concentric hairline: inset rect, radius shrunk
        // by the same inset so arcs stay concentric.
        let inset = 0.5 * s;
        self.stroke_rounded(
            r.inset(inset, inset), (radius - inset).max(0.0), white(0.20), 1.0 * s);
    }



    /// build-new 40: true liquid-glass knob. A small shader pass
    /// (only the knob's bounding square) runs shade() over the
    /// backdrop, so the knob refracts the video like the panels
    /// instead of being a D2D white circle. `panel_client` is the
    /// panel rect in window px; (cx, cy, kr) are panel-local.
    /// False = caller draws the D2D fallback (content capture /
    /// no backdrop / shader unavailable).
    fn glass_knob(&self, panel_client: Rect, cx: f32, cy: f32, kr: f32, scale: f32, opacity: f64) -> bool {
        if kr <= 0.0 {
            return false;
        }
        if self.content_only.get() {
            // build-new 44: no fill here; PSMorph shades this
            // circle with the landed knob's exact parameters.
            let mut knobs = self.content_knobs.borrow_mut();
            if knobs.len() < 12 {
                knobs.push([cx, cy, kr, 0.0]);
            }
            return false;
        }
        let d = (kr * 2.0).ceil();
        let (lx, ly) = (cx - d / 2.0, cy - d / 2.0);
        let client = Rect::new(panel_client.x + lx, panel_client.y + ly, d, d);
        // Concentration follows the dark-base slider, same as
        // the panels (build-new 41; was fixed 0.62, read black).
        self.draw_liquid_glass_knob(client, Rect::new(0.0, 0.0, d, d), d / 2.0, scale, opacity, lx, ly, true)
    }

    /// Knob fallback when the shader pass is unavailable.
    fn knob_fallback(&self) -> Option<D2D1_COLOR_F> {
        // build-new 44: in the morph content layer draw NO knob
        // fill or rim at all. PSMorph replays the recorded
        // circle as a glass SDF with the landed knob's shade
        // parameters (43's transparent hole showed panel glass,
        // whose small-radius refraction differs and jumped at
        // handoff). Dust capture is not content_only, so
        // particles still get the true shader knob directly.
        if self.content_only.get() {
            None
        } else {
            Some(white(0.08))
        }
    }

    /// Fill a knob whose shader pass was unavailable, honouring
    /// the content-layer transparency above.
    fn fill_knob_fallback(&self, cx: f32, cy: f32, kr: f32) {
        if self.content_only.get() {
            // Caller strokes the rim next; the morph shader
            // draws it at the same alpha/sharpness instead.
            self.suppress_knob_stroke.set(true);
        }
        if let Some(c) = self.knob_fallback() {
            self.fill_circle(cx, cy, kr, c);
        }
    }

    /// Magnifier lens (build-new 16): clear magnified sharp
    /// backdrop inside a glass rim (refraction + dispersion,
    /// same shader family as the panels). `rect` is the lens
    /// in client px; the panel swap chain is exactly that
    /// size, drawn in local coords. Fallback (no shader):
    /// D2D scaled sharp region clipped to the lens shape.
    pub fn draw_magnifier(&self, panel: &Panel, rect: Rect, snap: &UiSnapshot) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, (rect.w - 2.0).max(1.0), (rect.h - 2.0).max(1.0));
        let radius = if snap.magnifier_square { 28.0 * s } else { local.w.min(local.h) / 2.0 };
        let mut drawn = false;
        {
            let slot = self.backdrop.borrow();
            if let Some(bd) = slot.as_ref() {
                let mut fx = self.fx.borrow_mut();
                if let Some(fx) = fx.as_mut() {
                    let params = GlassParams {
                        client: [rect.x, rect.y, rect.w, rect.h],
                        shape: [local.x, local.y, local.w, local.h],
                        frame_radius_unit: [bd.src_w as f32, bd.src_h as f32, radius, s],
                        look: [
                            snap.magnifier_zoom as f32,
                            0.0,
                            snap.glass_refraction as f32,
                            snap.glass_dispersion as f32,
                        ],
                        tune: crate::tuning::get().glass_uniform(),
                    };
                    if let Some(bitmap) = fx.render_magnifier(&self.d2d, &bd.sharp.srv, &params) {
                        unsafe {
                            self.d2d.DrawBitmap(
                                &bitmap,
                                Some(&d2d_rect(Rect::new(0.0, 0.0, rect.w.ceil(), rect.h.ceil()))),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                None,
                                None,
                            );
                            drawn = self.d2d.Flush(None, None).is_ok();
                        }
                    }
                }
                if !drawn {
                    // Fallback: scaled sharp region, shape-clipped.
                    let zoom = snap.magnifier_zoom.max(1.01) as f32;
                    let down = bd.src_h as f32 / bd.sharp_rows.max(1) as f32;
                    let cx = (rect.x + rect.w / 2.0) / down;
                    let cy = (rect.y + rect.h / 2.0) / down;
                    let sw = rect.w / zoom / down;
                    let sh = rect.h / zoom / down;
                    let src = Rect::new(cx - sw / 2.0, cy - sh / 2.0, sw, sh);
                    unsafe {
                        let geo: Option<ID2D1Geometry> = self
                            .d2d_factory
                            .CreateRoundedRectangleGeometry(&rounded(local, radius))
                            .ok()
                            .and_then(|g| g.cast().ok());
                        let params = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: d2d_rect(local),
                            geometricMask: std::mem::ManuallyDrop::new(geo),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: windows_numerics::Matrix3x2 {
                                M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0,
                            },
                            opacity: 1.0,
                            opacityBrush: std::mem::ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                        };
                        self.d2d.PushLayer(&params, None::<&windows::Win32::Graphics::Direct2D::ID2D1Layer>);
                        drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
                        windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::DrawBitmap(
                            &self.d2d, &bd.sharp.bitmap,
                            Some(&d2d_rect(local)),
                            1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            Some(&d2d_rect(src)),
                        );
                        self.d2d.PopLayer();
                    }
                    drawn = true;
                }
            }
        }
        if drawn {
            // Hairline rim over the shader edge (same single
            // concentric stroke as the fallback glass).
            let inset = 0.5 * s;
            self.stroke_rounded(
                local.inset(inset, inset), (radius - inset).max(0.0), white(0.35), 1.0 * s);
        }
        self.end(panel);
    }

    fn button_bg_dark(&self, r: Rect, hit: Hit, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let base = r.w.min(r.h) / 2.0 - 1.0 * s;
        if snap.pressed == hit {
            self.fill_circle(cx, cy, base * 0.97, white(0.40));
        } else if snap.level(hit) > 0.0 {
            self.fill_circle(cx, cy, base, white(0.30 * snap.level(hit)));
        }
    }

    /// Button with hover feedback: highlight disc, 10% larger
    /// icon and a soft glow, faded in over 120 ms.
    fn icon_button(&self, r: Rect, hit: Hit, snap: &UiSnapshot, draw: &dyn Fn(D2D1_COLOR_F)) {
        let s = ui::sane_scale(snap.scale);
        self.button_bg_dark(r, hit, snap);
        let t = snap.level(hit);
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        // build-new 66: press scale is multiplied INTO
        // hover_icon's transform; setting it here was
        // overwritten by hover_icon's own SetTransform,
        // so prev/next, eye, sidebar, fullscreen never
        // actually bounced.
        let k = if snap.press_hit == hit { snap.press_scale } else { 1.0 };
        self.hover_icon(cx, cy, t, s, k, draw);
    }

    fn hover_icon(&self, cx: f32, cy: f32, t: f32, s: f32, press_k: f32, draw: &dyn Fn(D2D1_COLOR_F)) {
        let k = (1.0 + 0.10 * t) * press_k;
        let place = |dx: f32, dy: f32| unsafe {
            self.d2d.SetTransform(&windows_numerics::Matrix3x2 {
                M11: k, M12: 0.0, M21: 0.0, M22: k,
                M31: cx * (1.0 - k) + dx + self.base_x.get(), M32: cy * (1.0 - k) + dy,
            });
        };
        if t > 0.0 {
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                place(a.cos() * 2.0 * s, a.sin() * 2.0 * s);
                draw(white(0.13 * t));
            }
        }
        place(0.0, 0.0);
        draw(white(0.96 + 0.04 * t));
        self.reset_transform();
    }

    fn button_bg(&self, r: Rect, hit: Hit, snap: &UiSnapshot) {
        self.button_bg_dark(r, hit, snap);
    }

    /// Hover/press fill for wide pill buttons (speed pill,
    /// sidebar favorites): capsule covering the whole ellipse
    /// instead of a center disc (build-new 6). Same white
    /// alphas as `button_bg_dark`; pressed shrinks slightly
    /// (emil press feedback), radius stays h/2 so the fill
    /// matches the stroked outline exactly.
    fn pill_button_bg(&self, r: Rect, hit: Hit, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        // build-new 67: fill alpha + inset follow the press
        // spring depth instead of jumping 0.30 -> 0.40 in
        // one frame (pill flash over live blurred video).
        let base = 0.30 * snap.level(hit);
        if snap.press_hit == hit {
            let depth = ((1.0 - snap.press_scale) / 0.08).clamp(0.0, 1.0);
            let inset = 1.0 * s * depth;
            let rr = r.inset(inset, inset);
            self.fill_rounded(rr, rr.h / 2.0,
                white(base + (0.40 - base) * depth));
        } else if base > 0.0 {
            self.fill_rounded(r, r.h / 2.0, white(base));
        }
    }

    /// build-new 65: press rebound scale for any button.
    fn press_k(&self, snap: &UiSnapshot, hit: Hit) -> f32 {
        if snap.press_hit == hit { snap.press_scale } else { 1.0 }
    }
    fn set_scale_transform(&self, cx: f32, cy: f32, k: f32) {
        unsafe { self.d2d.SetTransform(&windows_numerics::Matrix3x2 {
            M11: k, M12: 0.0, M21: 0.0, M22: k,
            M31: cx * (1.0 - k) + self.base_x.get(), M32: cy * (1.0 - k) }); }
    }
    fn reset_transform(&self) {
        unsafe { self.d2d.SetTransform(&windows_numerics::Matrix3x2 {
            M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: self.base_x.get(), M32: 0.0 }); }
    }

    fn log_once(&self, msg: String) {
        if !self.error_logged.replace(true) {
            append_log(&self.log_path, &msg);
        }
    }

    /// Arm a one-shot offscreen capture: the next draw call
    /// renders the panel into a texture and reads it back
    /// instead of presenting. Used by dust-appear so particles
    /// carry the panel itself, never the video behind it.
    pub fn begin_capture(&self) {
        *self.captured.borrow_mut() = None;
        self.capture_size.set(None);
        self.capture_armed.set(true);
    }

    /// True while the next draw is redirected to a capture,
    /// live-dust, or morph-content target. Split-layer redraws
    /// must collapse to the old single full draw then, or the
    /// first layer would consume the arm and capture only part
    /// of the panel (build-new 99).
    pub fn any_capture_armed(&self) -> bool {
        self.capture_armed.get()
            || self.live_armed.get()
            || self.content_armed.get().is_some()
    }

    /// build-new 108: only morph/page content captures need
    /// the split layers hidden (the shader replays content
    /// in the base panel). Dust capture/live draws are
    /// offscreen; hiding layers for them blanked the options
    /// for a frame at assemble land and dissolve start.
    pub fn content_capture_armed(&self) -> bool {
        self.content_armed.get().is_some()
    }

    /// Width of input-bar text in the exact title_ellipsis
    /// format draw_input_bar uses, for IME caret placement.
    pub fn measure_input_text(&self, text: &str, scale: f32, max_w: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Some(fmt) = self.formats(scale) else { return 0.0 };
        let wide_text = wide(text);
        let s = ui::sane_scale(scale);
        let _ = max_w;
        unsafe {
            // Natural width; callers cap the caret themselves
            // (build-new 101: composition prefix included).
            self.dwrite.CreateTextLayout(
                &wide_text, &fmt.title_ellipsis, 8192.0, 28.0 * s)
        }
        .map(|layout| {
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = unsafe { layout.GetMetrics(&mut m) };
            m.width
        })
        .unwrap_or(0.0)
    }

    /// build-new 31: capture into an explicit size (float-pair
    /// union rect, larger than either button panel).
    pub fn begin_capture_sized(&self, w: u32, h: u32) {
        *self.captured.borrow_mut() = None;
        self.capture_size.set(Some((w.max(2), h.max(2))));
        self.capture_armed.set(true);
    }

    /// Take the captured pixels (w, h, premultiplied BGRA).
    pub fn take_capture(&self) -> Option<(u32, u32, Vec<u8>)> {
        // Disarm even if the draw bailed before begin(), so a
        // stale arm can never capture an unrelated panel later.
        self.capture_armed.set(false);
        self.capture_size.set(None);
        self.captured.borrow_mut().take()
    }

    /// build-new 27: create the double-buffered shared
    /// textures and arm the next draw into slot 0. Caller
    /// draws the surface once, then hands the handles to
    /// dust. None = shared path unavailable, caller falls
    /// back to build-new 25 static capture.
    pub fn begin_live(&self, w: u32, h: u32) -> Option<LiveDustHandles> {
        self.end_live();
        if w < 2 || h < 2 { return None; }
        let make_slot = |this: &Self| -> Option<(LiveSlot, usize)> {
            unsafe {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w, Height: h, MipLevels: 1, ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0
                        | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0
                        | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
                };
                let mut tex = None;
                this.device.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
                let tex = tex?;
                let mutex: IDXGIKeyedMutex = tex.cast().ok()?;
                let resource: IDXGIResource1 = tex.cast().ok()?;
                let handle = resource.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    windows::core::PCWSTR::null(),
                ).ok()?;
                let surface: IDXGISurface = tex.cast().ok()?;
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0, dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bitmap = match this.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)) {
                    Ok(b) => b,
                    Err(_) => { let _ = CloseHandle(handle); return None; }
                };
                Some((LiveSlot { _tex: tex, bitmap, mutex }, handle.0 as usize))
            }
        };
        let (slot0, handle0) = make_slot(self)?;
        let (slot1, handle1) = match make_slot(self) {
            Some(v) => v,
            None => {
                unsafe { let _ = CloseHandle(HANDLE(handle0 as *mut _)); }
                return None;
            }
        };
        let published = std::sync::Arc::new(
            std::sync::atomic::AtomicUsize::new(0));
        *self.live.borrow_mut() = Some(LiveSlots {
            slots: [slot0, slot1],
            published: published.clone(),
            next: 0, writing: None, generation: 0,
        });
        self.live_armed.set(true);
        Some(LiveDustHandles { handles: [handle0, handle1], published })
    }

    /// Arm the next draw into the back live slot (12 ms tick).
    pub fn arm_live_update(&self) -> bool {
        if self.live.borrow().is_some() {
            self.live_armed.set(true);
            true
        } else { false }
    }


    /// Drop the writer side. The dust thread holds its own
    /// opened references, so this never invalidates a frame
    /// it is sampling; it just stops new publishes.
    pub fn end_live(&self) {
        self.live_armed.set(false);
        *self.live.borrow_mut() = None;
    }

    /// Arm the next draw to produce only the content layer of
    /// a w x h panel (transparent where the glass would be).
    pub fn begin_content(&self, w: u32, h: u32) {
        self.content_knobs.borrow_mut().clear();
        self.suppress_knob_stroke.set(false);
        self.content_target.borrow_mut().take();
        self.content_armed.set(Some((w.max(2), h.max(2))));
    }

    /// Knob circles recorded by the last content capture.
    pub fn take_content_knobs(&self) -> Vec<[f32; 4]> {
        std::mem::take(&mut *self.content_knobs.borrow_mut())
    }

    pub fn take_content(&self) -> Option<SharedTexture> {
        self.content_armed.set(None);
        self.content_only.set(false);
        self.content_target.borrow_mut().take()
    }

    /// Fully transparent texture for "no icon".
    pub fn blank_content(&self) -> Option<SharedTexture> {
        self.begin_content(2, 2);
        let (w, h) = self.content_armed.take()?;
        let t = shared_texture(&self.device, &self.d2d, w, h, D2D1_BITMAP_OPTIONS_TARGET).ok()?;
        unsafe {
            self.d2d.SetTarget(&t.bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            self.d2d.EndDraw(None, None).ok()?;
            self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
        }
        Some(t)
    }

    /// Draw and present one morph frame. `client` is the
    /// overlay rect in window pixels. The error names the step.
    /// No D2D Flush here: nothing is bound between EndDraw and
    /// this call, and Flush then fails (same trap as build-new 24;
    /// build-new 35 fell back to the normal fade because of it).
    pub fn draw_morph(
        &self,
        swap_chain: &IDXGISwapChain1,
        client: Rect,
        popup: &SharedTexture,
        icon: &SharedTexture,
        morph: &MorphParams,
        scale: f32,
        opacity: f64,
    ) -> Result<(), String> {
        self.draw_morph_inner(swap_chain, client, popup, icon, morph, scale, opacity, false)
    }

    /// build-new 45: one settings page-transition frame into
    /// the settings panel's own swap chain. The panel (glass)
    /// never moves; old/new content layers slide inside it.
    /// `client` is the settings rect in window pixels.
    pub fn draw_settings_page(
        &self,
        panel: &Panel,
        client: Rect,
        old_page: &SharedTexture,
        new_page: &SharedTexture,
        morph: &MorphParams,
        scale: f32,
        opacity: f64,
    ) -> Result<(), String> {
        self.draw_morph_inner(&panel.swap_chain, client, old_page, new_page,
                              morph, scale, opacity, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_morph_inner(
        &self,
        swap_chain: &IDXGISwapChain1,
        client: Rect,
        popup: &SharedTexture,
        icon: &SharedTexture,
        morph: &MorphParams,
        scale: f32,
        opacity: f64,
        page: bool,
    ) -> Result<(), String> {
        let slot = self.backdrop.borrow();
        let bd = slot.as_ref().ok_or("no backdrop captured yet")?;
        let fx = self.fx.borrow();
        let fx = fx.as_ref().ok_or("glass shader unavailable")?;
        let glass = GlassParams {
            client: [client.x, client.y, client.w, client.h],
            shape: [0.0; 4],
            frame_radius_unit: [bd.src_w as f32, bd.src_h as f32, morph.radii_field[0], scale],
            look: [
                ui::glass_concentration(opacity),
                self.lens.get().2,
                self.lens.get().0,
                self.lens.get().1,
            ],
            tune: crate::tuning::get().glass_uniform(),
        };
        unsafe {
            let back = swap_chain.GetBuffer::<ID3D11Texture2D>(0)
                .map_err(|e| format!("GetBuffer: {e}"))?;
            let mut rtv = None;
            self.device.CreateRenderTargetView(&back, None, Some(&mut rtv))
                .map_err(|e| format!("CreateRenderTargetView: {e}"))?;
            let rtv = rtv.ok_or("no render target view")?;
            let textures = [&bd.blurred.srv, &bd.sharp.srv, &popup.srv, &icon.srv];
            let drawn = if page {
                fx.render_page(&rtv, client.w as u32, client.h as u32,
                               textures, &glass, morph)
            } else {
                fx.render_morph(&rtv, client.w as u32, client.h as u32,
                                textures, &glass, morph)
            };
            if !drawn {
                return Err(format!("{} shader: {}",
                    if page { "page" } else { "morph" },
                    fx.morph_error.as_deref().unwrap_or("missing")));
            }
            swap_chain.Present(0, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0))
                .ok()
                .map_err(|e| format!("Present: {e}"))
        }
    }

    /// Begin drawing into a panel swap chain; returns false on failure.
    fn begin(&self, panel: &Panel) -> bool {
        if let Some((w, h)) = self.content_armed.take() {
            let Ok(t) = shared_texture(&self.device, &self.d2d, w, h, D2D1_BITMAP_OPTIONS_TARGET)
            else {
                // build-new 56: failed draw clears every arm.
                self.live_armed.set(false);
                self.capture_armed.set(false);
                self.capture_size.set(None);
                return false;
            };
            unsafe {
                self.d2d.SetTarget(&t.bitmap);
                self.d2d.BeginDraw();
                self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            }
            *self.content_target.borrow_mut() = Some(t);
            self.content_only.set(true);
            return true;
        }
        if self.live_armed.replace(false) {
            let mut live = self.live.borrow_mut();
            let Some(live) = live.as_mut() else {
                self.capture_armed.set(false);
                self.capture_size.set(None);
                return false;
            };
            let slot = live.next;
            // Writer takes key 0; timeout 0 so a busy reader
            // skips this tick instead of stalling the UI.
            if unsafe { live.slots[slot].mutex.AcquireSync(0, 0) }.is_err() {
                self.capture_armed.set(false);
                self.capture_size.set(None);
                return false;
            }
            self.capture_draw_active.set(true);
            live.writing = Some(slot);
            live.next = slot ^ 1;
            unsafe {
                self.d2d.SetTarget(&live.slots[slot].bitmap);
                self.d2d.BeginDraw();
                self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            }
            return true;
        }
        if self.capture_armed.replace(false) {
            let (w, h) = self.capture_size.take().unwrap_or_else(|| (
                panel.rect.w.max(2.0).round() as u32,
                panel.rect.h.max(2.0).round() as u32));
            match shared_texture(&self.device, &self.d2d, w, h,
                                 D2D1_BITMAP_OPTIONS_TARGET) {
                Ok(target) => {
                    unsafe {
                        self.d2d.SetTarget(&target.bitmap);
                        self.d2d.BeginDraw();
                        self.d2d.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
                    }
                    *self.capture_target.borrow_mut() = Some(target);
                    self.capture_draw_active.set(true);
                    return true;
                }
                Err(e) => {
                    self.log_once(format!("glass: capture target failed: {e}"));
                    return false;
                }
            }
        }
        unsafe {
            let surface = match panel.swap_chain.GetBuffer::<IDXGISurface>(0) {
                Ok(surface) => surface,
                Err(e) => {
                    self.log_once(format!("glass: GetBuffer failed: {e}"));
                    self.content_armed.set(None);
                    self.live_armed.set(false);
                    self.capture_armed.set(false);
                    self.capture_size.set(None);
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
                    self.content_armed.set(None);
                    self.live_armed.set(false);
                    self.capture_armed.set(false);
                    self.capture_size.set(None);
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
        self.capture_draw_active.set(false);
        if self.content_only.replace(false) {
            unsafe {
                if let Err(e) = self.d2d.EndDraw(None, None) {
                    self.log_once(format!("glass: content EndDraw failed: {e}"));
                }
                self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            }
            return;
        }
        // build-new 27 live slot: publish instead of Present.
        {
            let mut live = self.live.borrow_mut();
            if let Some(live) = live.as_mut() {
                if let Some(slot) = live.writing.take() {
                    unsafe {
                        if let Err(e) = self.d2d.EndDraw(None, None) {
                            self.log_once(format!("glass: live EndDraw failed: {e}"));
                        }
                        self.d2d.SetTarget(
                            None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
                        if let Ok(ctx) = self.device.GetImmediateContext() {
                            ctx.Flush();
                        }
                        let _ = live.slots[slot].mutex.ReleaseSync(1);
                    }
                    debug_assert_eq!(live.generation % 2, slot);
                    live.published.store(
                        live.generation,
                        std::sync::atomic::Ordering::Release);
                    live.generation = live.generation.wrapping_add(1);
                    return;
                }
            }
        }
        unsafe {
            if let Err(e) = self.d2d.EndDraw(None, None) {
                self.log_once(format!("glass: EndDraw failed: {e}"));
            }
            self.d2d.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            if let Some(target) = self.capture_target.borrow_mut().take() {
                // Offscreen capture readback (build-new 24 fix).
                // Build-new 23 called d2d.Flush AFTER EndDraw +
                // SetTarget(None): no target bound, Flush failed
                // and the whole readback silently fell back to
                // the normal animation (app.log: capture
                // readback failed). EndDraw already submits, so
                // no Flush here. Primary path: D2D CPU_READ
                // bitmap CopyFromBitmap + Map. Fallback: D3D11
                // staging CopyResource + Map. Every step logs
                // its HRESULT (never log_once-swallowed).
                let size = target.bitmap.GetSize();
                let (w, h) = (size.width.round() as u32, size.height.round() as u32);
                let log = |step: &str, e: &windows::core::Error| {
                    append_log(&self.log_path,
                        &format!("glass: capture {step} failed: {e}"));
                };
                let readback = (|| -> Option<Vec<u8>> {
                    // Path 1: CPU_READ bitmap.
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BMP_NO_DRAW,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    match self.d2d.CreateBitmap(
                        D2D_SIZE_U { width: w, height: h }, None, 0, &props) {
                        Ok(cpu) => {
                            match cpu.CopyFromBitmap(None, &target.bitmap, None) {
                                Ok(()) => match cpu.Map(D2D1_MAP_OPTIONS_READ) {
                                    Ok(mapped) => {
                                        let row_bytes = (w * 4) as usize;
                                        let mut pixels = vec![0u8; row_bytes * h as usize];
                                        for y in 0..h as usize {
                                            let src = mapped.bits
                                                .add(y * mapped.pitch as usize);
                                            pixels[y * row_bytes..(y + 1) * row_bytes]
                                                .copy_from_slice(
                                                    std::slice::from_raw_parts(src, row_bytes));
                                        }
                                        let _ = cpu.Unmap();
                                        return Some(pixels);
                                    }
                                    Err(e) => log("cpu bitmap Map", &e),
                                },
                                Err(e) => log("CopyFromBitmap", &e),
                            }
                        }
                        Err(e) => log("CreateBitmap CPU_READ", &e),
                    }
                    // Path 2: D3D11 staging texture.
                    let context = match self.device.GetImmediateContext() {
                        Ok(c) => c,
                        Err(e) => { log("GetImmediateContext", &e); return None; }
                    };
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    if let Err(e) = self.device.CreateTexture2D(
                        &desc, None, Some(&mut staging)) {
                        log("CreateTexture2D staging", &e);
                        return None;
                    }
                    let staging = staging?;
                    context.CopyResource(&staging, &target.tex);
                    context.Flush();
                    let mut mapped = Default::default();
                    if let Err(e) = context.Map(
                        &staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) {
                        log("staging Map", &e);
                        return None;
                    }
                    let row_bytes = (w * 4) as usize;
                    let mut pixels = vec![0u8; row_bytes * h as usize];
                    for y in 0..h as usize {
                        let src = (mapped.pData as *const u8)
                            .add(y * mapped.RowPitch as usize);
                        pixels[y * row_bytes..(y + 1) * row_bytes]
                            .copy_from_slice(std::slice::from_raw_parts(src, row_bytes));
                    }
                    context.Unmap(&staging, 0);
                    Some(pixels)
                })();
                match readback {
                    Some(pixels) => *self.captured.borrow_mut() = Some((w, h, pixels)),
                    None => append_log(&self.log_path,
                        "glass: capture readback failed (all paths)"),
                }
                return;
            }
            let hr = panel.swap_chain.Present(0, DXGI_PRESENT(0));
            if hr.is_err() {
                self.log_once(format!("glass: Present failed: {hr:?}"));
            }
        }
    }

    /// modernz replica (user screenshot = modern_glass_zh):
    /// dark translucent glass, radius 28, filename row, seek
    /// row (white bold times, thin track, green knob
    /// #2E741B/#76AC32, fg #F7E1E2 bg #999), button row with
    /// wide spacing. Icon glyphs unchanged, only style/color/
    /// layout. Colors from script-opts/modernz.conf.
    pub fn draw_control_bar(&self, panel: &Panel, bar: Rect, snap: &UiSnapshot) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        let Some(fmt) = self.formats(snap.scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, bar.w - 2.0, bar.h - 2.0);
        self.glass_panel(bar, local, 34.0 * s, s, snap.glass_opacity);
        let c = ui::control_layout(Rect::new(0.0, 0.0, bar.w, bar.h), s);
        let fg = white(0.96);
        // Filename row
        if !snap.filename.is_empty() {
            self.text(&snap.filename, c.title, &fmt.title_ellipsis, fg);
        }
        // Seek row: bold larger times both sides
        self.text(&format_time(snap.pos), c.time_left, &fmt.time_bold, fg);
        self.text(&format_time(snap.dur), c.time_right, &fmt.time_bold, fg);
        let frac = if snap.dur > 0.0 { (snap.pos / snap.dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let seek_cy = c.progress.y + c.progress.h / 2.0;
        let track = Rect::new(c.progress.x, seek_cy - 2.0 * s, c.progress.w, 4.0 * s);
        self.fill_rounded(track, 2.0 * s, color(0.60, 0.60, 0.60, 0.55));
        if frac > 0.0 {
            self.fill_rounded(
                Rect::new(track.x, track.y, (track.w * frac).max(4.0 * s), 4.0 * s),
                2.0 * s,
                color(0xF7 as f32 / 255.0, 0xE1 as f32 / 255.0, 0xE2 as f32 / 255.0, 0.95),
            );
        }
        // Glass knob (user build #28, replaces the green dot):
        // translucent white sphere, soft shadow, bright rim,
        // specular highlight upper-left; enlarges on hover and
        // again while pressed/dragging (immediate feedback).
        let knob_x = track.x + track.w * frac;
        let kr = ui::seek_knob_radius(
            s, snap.hover == Hit::Progress, snap.seek_active);
        // Liquid-glass lens knob (build-new 39): soft shadow,
        // translucent body, inner refraction offset toward the
        // light, chromatic rim hints and a bright specular dot.
        // Radius already grows on hover / drag (seek_knob_radius).
        self.fill_circle(knob_x, seek_cy + 2.0 * s, kr * 1.08, color(0.0, 0.0, 0.0, 0.38));
        if !self.glass_knob(bar, knob_x, seek_cy, kr, s, snap.glass_opacity) {
            self.fill_knob_fallback(knob_x, seek_cy, kr);
        }
        self.stroke_rounded(
            Rect::new(knob_x - kr, seek_cy - kr, kr * 2.0, kr * 2.0),
            kr, white(0.55), 1.3 * s);
        // Button row
        let btn_cy = c.play.y + c.play.h / 2.0;
        // Volume left: speaker glyph + thin track
        let (vx, vy) = (c.volume.x + 10.0 * s, btn_cy);
        self.set_scale_transform(vx, vy, self.press_k(snap, Hit::Volume));
        self.line(vx - 4.0 * s, vy - 3.0 * s, vx, vy - 3.0 * s, fg, 2.4 * s);
        self.line(vx, vy - 3.0 * s, vx + 5.0 * s, vy - 7.0 * s, fg, 2.4 * s);
        self.line(vx, vy + 3.0 * s, vx + 5.0 * s, vy + 7.0 * s, fg, 2.4 * s);
        self.line(vx - 4.0 * s, vy + 3.0 * s, vx, vy + 3.0 * s, fg, 2.4 * s);
        if snap.muted {
            let red = color(1.0, 0.45, 0.45, 0.95);
            self.line(vx + 8.0 * s, vy - 5.0 * s, vx + 16.0 * s, vy + 5.0 * s, red, 2.2 * s);
            self.line(vx + 16.0 * s, vy - 5.0 * s, vx + 8.0 * s, vy + 5.0 * s, red, 2.2 * s);
        }
        self.reset_transform();
        let vtrack = Rect::new(c.volume.x + 30.0 * s, btn_cy - 2.0 * s, c.volume.w - 34.0 * s, 4.0 * s);
        self.fill_rounded(vtrack, 2.0 * s, white(0.30));
        let vfrac = (snap.volume / 130.0).clamp(0.0, 1.0) as f32;
        self.fill_rounded(Rect::new(vtrack.x, vtrack.y, vtrack.w * vfrac, 4.0 * s), 2.0 * s, fg);
        self.fill_circle(vtrack.x + vtrack.w * vfrac, btn_cy, 4.5 * s, fg);
        // Prev / play / next center (glyphs unchanged)
        for (rect, hit, dir) in [(c.prev, Hit::Prev, -1.0f32), (c.next, Hit::Next, 1.0f32)] {
            let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            self.icon_button(rect, hit, snap, &|fg| {
                self.line(cx - dir * 6.0 * s, cy - 7.0 * s, cx - dir * 6.0 * s, cy + 7.0 * s, fg, 2.6 * s);
                self.line(cx + dir * 7.0 * s, cy - 7.0 * s, cx - dir * 4.0 * s, cy, fg, 2.6 * s);
                self.line(cx + dir * 7.0 * s, cy + 7.0 * s, cx - dir * 4.0 * s, cy, fg, 2.6 * s);
                self.line(cx + dir * 8.0 * s, cy - 7.0 * s, cx + dir * 8.0 * s, cy + 7.0 * s, fg, 2.6 * s);
            });
        }
        let (cx, cy) = (c.play.x + c.play.w / 2.0, c.play.y + c.play.h / 2.0);
        let swap = snap.icon_swap_t.clamp(0.0, 1.0);
        let draw_glyph = |paused: bool, alpha: f32, k: f32| {
            if alpha <= 0.01 { return; }
            let fg = white(0.96 * alpha);
            unsafe { self.d2d.SetTransform(&windows_numerics::Matrix3x2 {
                M11: k, M12: 0.0, M21: 0.0, M22: k,
                M31: cx * (1.0 - k), M32: cy * (1.0 - k) }); }
            if paused {
                self.line(cx - 5.0 * s, cy - 9.0 * s, cx - 5.0 * s, cy + 9.0 * s, fg, 3.0 * s);
                self.line(cx - 5.0 * s, cy - 9.0 * s, cx + 10.0 * s, cy, fg, 3.0 * s);
                self.line(cx - 5.0 * s, cy + 9.0 * s, cx + 10.0 * s, cy, fg, 3.0 * s);
            } else {
                self.fill_rounded(Rect::new(cx - 8.0 * s, cy - 9.0 * s, 5.5 * s, 18.0 * s), 2.0 * s, fg);
                self.fill_rounded(Rect::new(cx + 2.5 * s, cy - 9.0 * s, 5.5 * s, 18.0 * s), 2.0 * s, fg);
            }
            unsafe { self.d2d.SetTransform(&windows_numerics::Matrix3x2 {
                M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 }); }
        };
        self.button_bg_dark(c.play, Hit::Play, snap);
        let cur_paused = snap.paused || !snap.has_file;
        let pk = self.press_k(snap, Hit::Play);
        if swap < 1.0 { draw_glyph(!cur_paused, 1.0 - swap, (1.0 - 0.15 * swap) * pk); }
        draw_glyph(cur_paused, swap.max(0.01), (0.85 + 0.15 * swap) * pk);
        // Right cluster: favorites star, speed pill, auto-hide
        // eye, list, fullscreen (gear floated out in build-new 24). Star is
        // yellow-filled when the current file is favorited or
        // favorites mode is open (HIG: state visible); click
        // reuses the sidebar favorites entry. Eye active state
        // is a filled accent disc + slash.
        // Same capsule as the sidebar favorites entry
        // (build-new 12): pill fill + outline + star + label,
        // not a square icon button.
        self.pill_button_bg(c.favorites, Hit::ControlFavorites, snap);
        self.stroke_rounded(c.favorites, c.favorites.h / 2.0, white(0.18), 1.0 * s);
        self.set_scale_transform(c.favorites.x + c.favorites.w / 2.0, btn_cy,
            self.press_k(snap, Hit::ControlFavorites));
        self.draw_star(
            c.favorites.x + 18.0 * s, btn_cy, 10.0 * s,
            if snap.favorites_mode || snap.current_favorited { 1.0 } else { 0.0 });
        self.reset_transform();
        {
            let label = Rect::new(c.favorites.x + 29.0 * s, c.favorites.y, 45.0 * s, c.favorites.h);
            self.hover_icon(label.x + label.w / 2.0, label.y + label.h / 2.0,
                snap.level(Hit::ControlFavorites), s, self.press_k(snap, Hit::ControlFavorites), &|fg| {
                    self.text("Saved", label, &fmt.center, fg);
                });
        }
        if snap.control_autohide {
            let (cx, cy) = (c.auto_hide.x + c.auto_hide.w / 2.0, btn_cy);
            self.fill_circle(cx, cy, 19.0 * s, accent(0.90));
        }
        let cx = c.auto_hide.x + c.auto_hide.w / 2.0;
        self.icon_button(c.auto_hide, Hit::AutoHideToggle, snap, &|fg| {
            // Eye outline: two arcs approximated by line segments.
            let (w2, h2) = (10.0 * s, 6.0 * s);
            for i in 0..8 {
                let a0 = i as f32 / 8.0 * std::f32::consts::PI;
                let a1 = (i + 1) as f32 / 8.0 * std::f32::consts::PI;
                self.line(cx - a0.cos() * w2, btn_cy - a0.sin() * h2,
                          cx - a1.cos() * w2, btn_cy - a1.sin() * h2, fg, 2.2 * s);
                self.line(cx - a0.cos() * w2, btn_cy + a0.sin() * h2,
                          cx - a1.cos() * w2, btn_cy + a1.sin() * h2, fg, 2.2 * s);
            }
            self.fill_circle(cx, btn_cy, 3.2 * s, fg);
            if snap.control_autohide {
                self.line(cx - 9.0 * s, btn_cy + 9.0 * s,
                          cx + 9.0 * s, btn_cy - 9.0 * s, fg, 2.4 * s);
            }
        });
        self.pill_button_bg(c.speed, Hit::Speed, snap);
        self.stroke_rounded(c.speed, c.speed.h / 2.0, white(0.25), 1.0 * s);
        {
            let (cx, cy) = (c.speed.x + c.speed.w / 2.0, c.speed.y + c.speed.h / 2.0);
            // build-new 67: always hover_icon, press scale
            // multiplied in. The old branch dropped glow +
            // hover magnification the instant pk left 1.0
            // and toggled back as the rebound oscillated
            // across 1.0: repeated flash.
            let pk = self.press_k(snap, Hit::Speed);
            self.hover_icon(cx, cy, snap.level(Hit::Speed), s, pk, &|fg| {
                self.text(&format!("{:.2}x", snap.speed), c.speed, &fmt.center, fg);
            });
        }
        // Sidebar switch active state: filled accent disc,
        // same as the auto-hide eye (build-new 15; HIG state
        // visible, consistent active treatment).
        if snap.sidebar_visible {
            self.fill_circle(c.sidebar_toggle.x + c.sidebar_toggle.w / 2.0, btn_cy, 19.0 * s, accent(0.90));
        }
        let cx = c.sidebar_toggle.x + c.sidebar_toggle.w / 2.0;
        self.icon_button(c.sidebar_toggle, Hit::SidebarToggle, snap, &|fg| {
            for i in -1..=1 {
                let y = btn_cy + i as f32 * 6.0 * s;
                self.fill_circle(cx - 8.0 * s, y, 1.8 * s, fg);
                self.line(cx - 3.0 * s, y, cx + 9.0 * s, y, fg, 2.2 * s);
            }
        });
        let cx = c.fullscreen.x + c.fullscreen.w / 2.0;
        self.icon_button(c.fullscreen, Hit::Fullscreen, snap, &|fg| {
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                self.line(cx + sx * 9.0 * s, btn_cy + sy * 4.0 * s, cx + sx * 9.0 * s, btn_cy + sy * 9.0 * s, fg, 2.4 * s);
                self.line(cx + sx * 4.0 * s, btn_cy + sy * 9.0 * s, cx + sx * 9.0 * s, btn_cy + sy * 9.0 * s, fg, 2.4 * s);
            }
        });
        self.end(panel);
    }

    /// Sidebar glass backdrop panel (below content): blurred
    /// backdrop + tint + rim, redrawn on backdrop capture.
    pub fn draw_sidebar_backdrop(&self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        self.draw_sidebar_backdrop_inner(sidebar, snap);
        self.end(panel);
    }

    fn draw_sidebar_backdrop_inner(&self, sidebar: Rect, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, sidebar.w - 2.0, sidebar.h - 2.0);
        self.glass_panel(sidebar, local, 30.0 * s, s, snap.glass_opacity);
    }

    /// build-new 53: glass scrollbar knob. `client` is its
    /// presented rect in window px (backdrop sampling). One
    /// look in every state: no colour change while dragging.
    pub fn draw_scroll_knob(&self, panel: &Panel, client: Rect, snap: &UiSnapshot) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        self.draw_scroll_knob_inner(client, 0.0, 0.0, snap);
        self.end(panel);
    }

    /// Knob at panel-local (ox, oy); client is window px.
    fn draw_scroll_knob_inner(&self, client: Rect, ox: f32, oy: f32, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let r = Rect::new(ox + 1.0, oy + 1.0, client.w - 2.0, client.h - 2.0);
        self.glass_panel_at(client, r, r.w / 2.0, s, snap.glass_opacity, ox, oy);
        self.fill_rounded(r, r.w / 2.0, white(0.05));
    }

    pub fn draw_sidebar(&self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        self.draw_sidebar_inner(sidebar, snap);
        self.end(panel);
    }

    fn draw_sidebar_inner(&self, sidebar: Rect, snap: &UiSnapshot) {
        let Some(fmt) = self.formats(snap.scale) else { return };
        let s = ui::sane_scale(snap.scale);
        let header_h = ui::sidebar_header_h(s);
        let local = Rect::new(1.0, 1.0, sidebar.w - 2.0, sidebar.h - 2.0);
        // Frame only: header text/buttons + scrollbar. NO
        // outline stroke here: the backdrop panel already
        // draws the rim, and a second
        // outline from this layer read as a double UI layer
        // whenever the two rects differed by a pixel (#28).
        let _ = local;
        let fg = ink(0.92);
        self.text_shadowed(
            if snap.favorites_mode { snap.favorites_name } else if snap.folder_name.is_empty() { "当前文件夹" } else { &snap.folder_name },
            Rect::new(18.0 * s, 8.0 * s, sidebar.w - 282.0 * s, 28.0 * s),
            &fmt.title_ellipsis,
            fg,
            s,
        );
        self.text(
            &format!("{} 个视频 · {}", snap.playlist.len(), snap.sort_label),
            Rect::new(18.0 * s, 36.0 * s, sidebar.w - 282.0 * s, 22.0 * s),
            &fmt.small_ellipsis,
            muted(0.95),
        );
        // Favorites-mode toggle (star, yellow when active).
        let fav_btn = ui::sidebar_favorites_button(
            Rect::new(0.0, 0.0, sidebar.w, sidebar.h), s);
        self.pill_button_bg(fav_btn, Hit::SidebarFavorites, snap);
        self.stroke_rounded(fav_btn, fav_btn.h / 2.0, white(0.18), 1.0 * s);
        self.set_scale_transform(fav_btn.x + fav_btn.w / 2.0, fav_btn.y + fav_btn.h / 2.0,
            self.press_k(snap, Hit::SidebarFavorites));
        self.draw_star(
            fav_btn.x + 18.0 * s, fav_btn.y + 18.0 * s, 10.0 * s,
            if snap.favorites_mode { 1.0 } else { 0.0 });
        self.reset_transform();
        {
            let label = Rect::new(fav_btn.x + 29.0 * s, fav_btn.y, 45.0 * s, fav_btn.h);
            self.hover_icon(label.x + label.w / 2.0, label.y + label.h / 2.0,
                snap.level(Hit::SidebarFavorites), s, self.press_k(snap, Hit::SidebarFavorites), &|fg| {
                    self.text("Saved", label, &fmt.center, fg);
                });
        }
        // Sort + close buttons (top right), positions shared with hit test
        let (sort_btn, close_btn) =
            ui::sidebar_header_buttons(Rect::new(0.0, 0.0, sidebar.w, sidebar.h), s);
        // build-new 73: search button (magnifier) Saved | pin.
        let search_btn = ui::sidebar_search_button(
            Rect::new(0.0, 0.0, sidebar.w, sidebar.h), s);
        // build-new 75: like the gear, the search button is
        // absorbed (hidden) while search is open/morphing.
        if !snap.search_button_hidden {
        self.button_bg(search_btn, Hit::SidebarSearch, snap);
        self.stroke_rounded(search_btn, 18.0 * s, white(0.18), 1.0 * s);
        {
            let (cx, cy) = (search_btn.x + 17.0 * s, search_btn.y + 17.0 * s);
            self.set_scale_transform(search_btn.x + 18.0 * s, search_btn.y + 18.0 * s,
                self.press_k(snap, Hit::SidebarSearch));
            self.stroke_rounded(Rect::new(cx - 6.5 * s, cy - 6.5 * s, 13.0 * s, 13.0 * s),
                6.5 * s, fg, 2.2 * s);
            self.line(cx + 4.5 * s, cy + 4.5 * s, cx + 9.5 * s, cy + 9.5 * s, fg, 2.6 * s);
            self.reset_transform();
        }
        }
        let pin = ui::sidebar_pin_button(Rect::new(0.0, 0.0, sidebar.w, sidebar.h), s);
        if snap.sidebar_pinned {
            self.fill_rounded(pin, 18.0 * s, accent(0.85));
        }
        self.button_bg(pin, Hit::SidebarPin, snap);
        self.stroke_rounded(pin, 18.0 * s, white(0.18), 1.0 * s);
        let (cx, cy) = (pin.x + 18.0 * s, pin.y + 18.0 * s);
        self.set_scale_transform(cx, cy, self.press_k(snap, Hit::SidebarPin));
        self.fill_rounded(Rect::new(cx - 5.0 * s, cy - 9.0 * s, 10.0 * s, 8.0 * s), 2.0 * s, fg);
        self.line(cx - 8.0 * s, cy + 1.0 * s, cx + 8.0 * s, cy + 1.0 * s, fg, 2.4 * s);
        self.line(cx, cy + 1.0 * s, cx, cy + 10.0 * s, fg, 1.8 * s);
        self.reset_transform();
        self.button_bg(sort_btn, Hit::SidebarSort, snap);
        self.stroke_rounded(sort_btn, 18.0 * s, white(0.18), 1.0 * s);
        let (cx, cy) = (sort_btn.x + 18.0 * s, sort_btn.y + 18.0 * s);
        self.set_scale_transform(cx, cy, self.press_k(snap, Hit::SidebarSort));
        self.line(cx - 7.0 * s, cy - 5.0 * s, cx + 7.0 * s, cy - 5.0 * s, fg, 2.2 * s);
        self.line(cx - 4.0 * s, cy, cx + 4.0 * s, cy, fg, 2.2 * s);
        self.line(cx - 1.5 * s, cy + 5.0 * s, cx + 1.5 * s, cy + 5.0 * s, fg, 2.2 * s);
        self.reset_transform();
        self.button_bg(close_btn, Hit::SidebarClose, snap);
        self.stroke_rounded(close_btn, 18.0 * s, white(0.18), 1.0 * s);
        let (cx, cy) = (close_btn.x + 18.0 * s, close_btn.y + 18.0 * s);
        self.set_scale_transform(cx, cy, self.press_k(snap, Hit::SidebarClose));
        self.line(cx - 5.0 * s, cy - 5.0 * s, cx + 5.0 * s, cy + 5.0 * s, fg, 2.2 * s);
        self.line(cx + 5.0 * s, cy - 5.0 * s, cx - 5.0 * s, cy + 5.0 * s, fg, 2.2 * s);
        self.reset_transform();

        unsafe {
            self.d2d.PushAxisAlignedClip(
                &d2d_rect(Rect::new(
                    6.0 * s,
                    header_h,
                    sidebar.w - 12.0 * s,
                    sidebar.h - header_h - 8.0 * s,
                )),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }
        // Drag-to-resize handle hint on the left edge.
        let handle_y = sidebar.h / 2.0;
        let handle_c = if snap.hover == Hit::SidebarResize { accent(0.85) } else { ink(0.25) };
        self.fill_rounded(
            Rect::new(2.5 * s, handle_y - 22.0 * s, 3.5 * s, 44.0 * s),
            1.75 * s,
            handle_c,
        );
        // Scrollbar: slim glass track + pill thumb on the
        // right edge, draggable (hit geometry shared via ui.rs).
        // The knob is its own panel (draw_scroll_knob).
        if let Some((track, _thumb, _hit)) = ui::sidebar_scrollbar(
            Rect::new(0.0, 0.0, sidebar.w, sidebar.h),
            snap.scroll_px,
            snap.sidebar_row_heights,
            s,
        ) {
            self.fill_rounded(track, track.w / 2.0, ink(0.08));
        }
        unsafe { self.d2d.PopAxisAlignedClip() };
        // Middle-click autoscroll: translucent mask over the
        // list + anchor marker (glass pill, up/down chevrons).
        // Instant state indication, no animation (high-frequency
        // surface; emil-design-eng).
        if let Some((ax, ay)) = snap.autoscroll_anchor {
            self.fill_rounded(
                Rect::new(6.0 * s, header_h, sidebar.w - 12.0 * s,
                    (sidebar.h - header_h - 8.0 * s).max(0.0)),
                24.0 * s, color(0.0, 0.0, 0.0, 0.20));
            let r = 17.0 * s;
            self.fill_circle(ax, ay, r, color(0.09, 0.09, 0.11, 0.88));
            self.stroke_rounded(
                Rect::new(ax - r, ay - r, r * 2.0, r * 2.0), r, white(0.35), 1.2 * s);
            let fg2 = ink(0.85);
            // Up / down chevrons + center dot.
            self.line(ax - 6.0 * s, ay - 5.0 * s, ax, ay - 11.0 * s, fg2, 2.2 * s);
            self.line(ax, ay - 11.0 * s, ax + 6.0 * s, ay - 5.0 * s, fg2, 2.2 * s);
            self.line(ax - 6.0 * s, ay + 5.0 * s, ax, ay + 11.0 * s, fg2, 2.2 * s);
            self.line(ax, ay + 11.0 * s, ax + 6.0 * s, ay + 5.0 * s, fg2, 2.2 * s);
            self.fill_circle(ax, ay, 2.2 * s, fg2);
        }
        if snap.playlist.is_empty() {
            self.text(
                if snap.favorites_mode {
                    "暂无收藏，点左上角星标收藏当前视频"
                } else {
                    "打开一个视频后，这里显示同文件夹的视频"
                },
                Rect::new(18.0 * s, header_h + 12.0 * s, sidebar.w - 36.0 * s, 44.0 * s),
                &fmt.small,
                muted(0.95),
            );
        }
    }


    /// Sidebar rows only, into the overscan content layer.
    /// `base_scroll` is the scroll offset the buffer was drawn
    /// for; the DComp child offset carries (display - base), so
    /// wheel/autoscroll motion never redraws. Thumbnail arrivals
    /// redraw this layer only and cannot stall the animation.
    pub fn draw_sidebar_content(
        &self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot,
        base_scroll: f32, overscan: f32,
    ) {
        if !self.begin(panel) {
            return;
        }
        // Captures (content_only) keep the frame baked in.
        self.native_hl.set(snap.native_highlight && !self.content_only.get());
        self.draw_sidebar_content_inner(sidebar, snap, base_scroll, overscan);
        self.native_hl.set(false);
        self.end(panel);
    }

    /// Thumbnail placeholder, used as the fade-off cover.
    pub fn draw_cover(&self, panel: &Panel, w: f32, h: f32, scale: f32) {
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(scale);
        let r = Rect::new(0.0, 0.0, w, h);
        self.fill_rounded(r, 9.0 * s, color(0.16, 0.17, 0.20, 1.0));
        self.fill_rounded(Rect::new(0.0, 0.0, w, h * 0.45), 9.0 * s, white(0.10));
        // build-new 81: no thumbnail stroke (double line with
        // the current-row frame).
        self.end(panel);
    }

    /// One list row on its own surface (sort slide).
    pub fn draw_row(&self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot, index: usize) {
        if !self.begin(panel) {
            return;
        }
        self.draw_sidebar_rows(sidebar, snap, 0.0, 0.0, Some(index));
        self.end(panel);
    }

    /// Favorite transition glyphs: 0 yellow, 1 white, 2 ring.
    pub fn draw_star_layer(&self, panel: &Panel, side: f32, radius: f32, kind: usize) {
        if !self.begin(panel) {
            return;
        }
        let c = side / 2.0;
        match kind {
            0 => self.draw_star(c, c, radius, 1.0),
            1 => self.draw_star(c, c, radius, 0.0),
            _ => {
                let gold = color(1.0, 0.84, 0.10, 0.95);
                let r = radius * 1.75;
                self.stroke_rounded(Rect::new(c - r, c - r, r * 2.0, r * 2.0), r, gold, radius * 0.16);
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::FRAC_PI_4 + 0.39;
                    self.fill_circle(c + a.cos() * radius * 2.3, c + a.sin() * radius * 2.3,
                        radius * 0.15, gold);
                }
            }
        }
        self.end(panel);
    }

    /// build-new 87: glass bubble for unfavorite. Same UI
    /// liquid-glass shader pass as the panels/buttons
    /// (draw_liquid_glass_knob: backdrop refraction,
    /// dispersion, rim light), redrawn every DwmFlush tick
    /// with a growing radius so refraction is recomputed
    /// live, never a scaled dead picture. No burst, no
    /// droplets: grows with the star wobble, layer opacity
    /// fades it away. `center_client` is window px for
    /// backdrop sampling; panel-local centre is side/2.
    pub fn draw_glass_bubble(&self, panel: &Panel, side: f32,
                             center_client: (f32, f32), r: f32,
                             scale: f32, opacity: f64,
                             hover_fill: bool) {
        if r <= 1.0 || !self.begin(panel) {
            return;
        }
        let c = side / 2.0;
        let d = (r * 2.0).ceil();
        let client = Rect::new(center_client.0 - d / 2.0,
                               center_client.1 - d / 2.0, d, d);
        let drawn = self.draw_liquid_glass_knob(
            client, Rect::new(0.0, 0.0, d, d), d / 2.0,
            scale, opacity, c - d / 2.0, c - d / 2.0, false);
        if !drawn {
            self.fill_circle(c, c, r, color(0.75, 0.90, 1.0, 0.10));
            self.stroke_rounded(Rect::new(c - r, c - r, r * 2.0, r * 2.0), r,
                color(0.85, 0.95, 1.0, 0.85), (r * 0.06).max(1.0));
        }
        // build-new 92: the 10% hover fill rides inside the
        // bubble (same white as the button surface) so it
        // does not pop in at the handoff frame.
        if hover_fill {
            self.fill_circle(c, c, r, white(0.10));
        }
        self.end(panel);
    }

    /// build-new 68: the playing-row frame, drawn once into its
    /// own surface; movement is a compositor offset animation.
    pub fn draw_highlight(&self, panel: &Panel, w: f32, h: f32, scale: f32) {
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(scale);
        let r = Rect::new(1.0, 1.0, (w - 2.0).max(0.0), (h - 2.0).max(0.0));
        // build-new 83: 2% white fill + rim (82 rim-only read
        // too faint; 2% barely washes the thumbnail).
        let hl = crate::tuning::get();
        self.fill_rounded(r, 14.0 * s, white(hl.hl_fill));
        self.stroke_rounded(r, 14.0 * s, white(hl.hl_stroke), 1.2 * s);
        self.end(panel);
    }

    /// build-new 72: one of three highlight pieces (0 top cap,
    /// 1 stretchy middle, 2 bottom cap). Caps are drawn as a
    /// rounded rect twice the cap height, clipped by their own
    /// surface, so corners/stroke never deform; only the
    /// middle scales vertically and the bottom cap translates.
    /// Height therefore morphs on the compositor with zero
    /// ResizeBuffers and zero per-frame redraw.
    pub fn draw_highlight_part(&self, panel: &Panel, w: f32, cap: f32, scale: f32, part: u8) {
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(scale);
        let iw = (w - 2.0).max(0.0);
        match part {
            0 => {
                let r = Rect::new(1.0, 1.0, iw, (cap * 2.0 - 2.0).max(0.0));
                let hl = crate::tuning::get();
                self.fill_rounded(r, 14.0 * s, white(hl.hl_fill));
                self.stroke_rounded(r, 14.0 * s, white(hl.hl_stroke), 1.2 * s);
            }
            2 => {
                let r = Rect::new(1.0, 1.0 - cap, iw, (cap * 2.0 - 2.0).max(0.0));
                let hl = crate::tuning::get();
                self.fill_rounded(r, 14.0 * s, white(hl.hl_fill));
                self.stroke_rounded(r, 14.0 * s, white(hl.hl_stroke), 1.2 * s);
            }
            _ => {
                let uh = panel.rect.h.max(1.0);
                // Middle fill: plain rect (caps own the corners);
                // ScaleY stretch keeps the 2% wash uniform.
                let hl = crate::tuning::get();
                self.fill_rounded(Rect::new(1.0, 0.0, iw, uh), 0.0, white(hl.hl_fill));
                self.line(1.0, 0.0, 1.0, uh, white(hl.hl_stroke), 1.2 * s);
                self.line(w - 1.0, 0.0, w - 1.0, uh, white(hl.hl_stroke), 1.2 * s);
            }
        }
        self.end(panel);
    }

    /// build-new 74: search capsule below the header. Glass
    /// is the SAME glass_panel path as the right-click menu
    /// and the control bar (backdrop blur + glass_tint_alpha
    /// concentration from settings) -- no separate alpha
    /// formula. Content capture (morph) skips the glass and
    /// keeps only icon/text, exactly like menu/settings.
    pub fn draw_search_bar(&self, panel: &Panel, client: Rect,
                           text: &str, comp: &str, comp_cursor: usize,
                           scale: f32, glass_opacity: f64) {
        self.draw_input_bar(panel, client, text, comp, comp_cursor,
                            scale, glass_opacity, "搜索", true);
    }

    /// Search capsule body, also used for the folder name input.
    /// build-new 101: `comp` is the IME composition string,
    /// drawn inline after the committed text with an underline
    /// (like a real edit control) instead of the IME's own
    /// floating box; `comp_cursor` is a char index into `comp`.
    pub fn draw_input_bar(&self, panel: &Panel, client: Rect, text: &str,
                          comp: &str, comp_cursor: usize, scale: f32,
                          glass_opacity: f64, placeholder: &str, magnifier: bool) {
        if !self.begin(panel) { return; }
        let Some(fmt) = self.formats(scale) else { return };
        let s = ui::sane_scale(scale);
        let (w, h) = (client.w, client.h);
        let local = Rect::new(1.0, 1.0, (w - 2.0).max(0.0), (h - 2.0).max(0.0));
        self.glass_panel(client, local, local.h / 2.0, s, glass_opacity);
        let fg = ink(0.92);
        let (cx, cy) = (30.0 * s, h / 2.0 - 1.0 * s);
        if magnifier {
            self.stroke_rounded(Rect::new(cx - 8.0 * s, cy - 8.0 * s, 16.0 * s, 16.0 * s),
                8.0 * s, fg, 2.6 * s);
            self.line(cx + 5.5 * s, cy + 5.5 * s, cx + 11.5 * s, cy + 11.5 * s, fg, 3.2 * s);
        }
        let tx = if magnifier { 56.0 * s } else { 24.0 * s };
        let avail = (w - 110.0 * s).max(10.0);
        let text_y = (h - 28.0 * s) / 2.0;
        let measure = |t: &str| -> f32 {
            if t.is_empty() { return 0.0; }
            let wide_text = wide(t);
            // Natural width (no ellipsis clamp) so the
            // truncation loop above sees true overflow.
            unsafe { self.dwrite.CreateTextLayout(&wide_text, &fmt.title_ellipsis, 8192.0, 28.0 * s) }
                .map(|layout| {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    let _ = unsafe { layout.GetMetrics(&mut m) };
                    m.width
                }).unwrap_or(0.0)
        };
        // Caret offset from tx; placeholder keeps it at tx.
        let mut caret_off = 0.0f32;
        if text.is_empty() && comp.is_empty() {
            self.text(placeholder, Rect::new(tx, text_y, avail, 28.0 * s),
                &fmt.title_ellipsis, muted(0.85));
        } else {
            // build-new 101: committed + composition must fit
            // the capsule without covering the close glyph.
            // Drop leading committed chars first (the tail and
            // the composition stay visible, like an edit
            // control scrolling); only if the composition
            // alone overflows, drop its leading chars too and
            // shift the cursor with them.
            let mut shown_text = text;
            let mut shown_comp = comp;
            let mut cursor = comp_cursor.min(comp.chars().count());
            let mut comp_w = measure(shown_comp);
            let mut text_w = measure(shown_text);
            while text_w + comp_w > avail && !shown_text.is_empty() {
                let cut = shown_text.char_indices().nth(1)
                    .map(|(i, _)| i).unwrap_or(shown_text.len());
                shown_text = &shown_text[cut..];
                text_w = measure(shown_text);
            }
            while comp_w > avail && !shown_comp.is_empty() {
                let cut = shown_comp.char_indices().nth(1)
                    .map(|(i, _)| i).unwrap_or(shown_comp.len());
                shown_comp = &shown_comp[cut..];
                cursor = cursor.saturating_sub(1);
                comp_w = measure(shown_comp);
            }
            if !shown_text.is_empty() {
                self.text(shown_text, Rect::new(tx, text_y, avail, 28.0 * s),
                    &fmt.title_ellipsis, fg);
            }
            if !shown_comp.is_empty() {
                let comp_x = tx + text_w;
                self.text(shown_comp, Rect::new(comp_x, text_y, avail, 28.0 * s),
                    &fmt.title_ellipsis, fg);
                // Underline marks the uncommitted composition.
                self.line(comp_x, h / 2.0 + 12.5 * s,
                          (comp_x + comp_w).min(w - 44.0 * s),
                          h / 2.0 + 12.5 * s, fg, 1.6 * s);
            }
            let comp_prefix: String = shown_comp.chars().take(cursor).collect();
            caret_off = text_w + measure(&comp_prefix);
        }
        // build-new 75: blinking input caret after the text
        // (before placeholder when empty), ~530ms phase;
        // backdrop tick redraws the resting capsule.
        // build-new 101: solid while composing, so the
        // composition cursor never blinks away mid-edit.
        let blink_on = !comp.is_empty() || std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.as_millis() / crate::tuning::get().anim_caret_blink_ms as u128) % 2 == 0).unwrap_or(true);
        if blink_on {
            let caret_x = (tx + caret_off + 2.0 * s).min(w - 44.0 * s);
            self.line(caret_x, h / 2.0 - 11.0 * s, caret_x, h / 2.0 + 11.0 * s, fg, 2.0 * s);
        }
        let (xx, xy) = (w - 24.0 * s, h / 2.0);
        let xc = muted(0.9);
        self.line(xx - 5.0 * s, xy - 5.0 * s, xx + 5.0 * s, xy + 5.0 * s, xc, 2.2 * s);
        self.line(xx + 5.0 * s, xy - 5.0 * s, xx - 5.0 * s, xy + 5.0 * s, xc, 2.2 * s);
        self.end(panel);
    }

    /// "+" glyph alone: morph source for the name input.
    pub fn draw_plus_icon(&self, panel: &Panel, w: f32, h: f32, scale: f32) {
        if !self.begin(panel) { return; }
        let s = ui::sane_scale(scale);
        let fg = ink(0.92);
        let (cx, cy, a) = (w / 2.0 - 1.0 * s, h / 2.0 - 1.0 * s, h * 0.24);
        self.line(cx - a, cy, cx + a, cy, fg, 3.0 * s);
        self.line(cx, cy - a, cx, cy + a, fg, 3.0 * s);
        self.end(panel);
    }

    /// build-new 74: search button glyph alone, captured as
    /// the morph source icon (the button the neck joins to).
    pub fn draw_search_icon(&self, panel: &Panel, w: f32, h: f32, scale: f32) {
        if !self.begin(panel) { return; }
        let s = ui::sane_scale(scale);
        let fg = ink(0.92);
        let (cx, cy) = (w / 2.0 - 1.0 * s, h / 2.0 - 1.0 * s);
        self.stroke_rounded(Rect::new(cx - 6.5 * s, cy - 6.5 * s, 13.0 * s, 13.0 * s),
            6.5 * s, fg, 2.2 * s);
        self.line(cx + 4.5 * s, cy + 4.5 * s, cx + 9.5 * s, cy + 9.5 * s, fg, 2.6 * s);
        self.end(panel);
    }

    fn draw_sidebar_content_inner(
        &self, sidebar: Rect, snap: &UiSnapshot,
        base_scroll: f32, overscan: f32,
    ) {
        self.draw_sidebar_rows(sidebar, snap, base_scroll, overscan, None);
    }

    fn draw_sidebar_rows(
        &self, sidebar: Rect, snap: &UiSnapshot,
        base_scroll: f32, overscan: f32, only: Option<usize>,
    ) {
        let Some(fmt) = self.formats(snap.scale) else { return };
        let s = ui::sane_scale(snap.scale);
        let fg = ink(0.92);
        // No background fill: the backdrop below carries
        // the glass; rows float on it.
        // Only rows intersecting the viewport: a 1000+ item folder
        // must not walk (or thumbnail-lookup) the whole playlist on
        // every redraw/scroll tick.
        // Rows intersecting the overscan buffer around the
        // viewport: drawn once per rebase, then the compositor
        // slides them with the offset animation.
        let visible = ui::sidebar_visible_range(
            Rect::new(0.0, 0.0, sidebar.w, sidebar.h + overscan * 2.0),
            base_scroll - overscan,
            snap.sidebar_row_heights,
            s,
        );
        let visible = match only { Some(i) => i..i + 1, None => visible };
        for i in visible {
            let item = &snap.playlist[i];
            let item_h = snap.sidebar_row_heights.get(i).copied().unwrap_or_else(|| {
                ui::sidebar_row_height(
                    sidebar.w,
                    snap.thumb_size,
                    snap.show_filename,
                    snap.show_file_size,
                    snap.thumb_aspects.get(&item.path).copied(),
                    s,
                )
            });
            let y = if only.is_some() { 0.0 } else {
                overscan + ui::sidebar_row_top(snap.sidebar_row_heights, i) - base_scroll
            };
            // Right gutter reserved for the scrollbar thumb.
            let row = Rect::new(10.0 * s, y + 3.0 * s, sidebar.w - 28.0 * s, item_h - 6.0 * s);
            let is_current = snap.current_index == Some(i);
            if is_current && !self.native_hl.get() {
                // Current row frame (build-new 42): translucent
                // bright fill + white rim, NO backdrop sampling.
                // Rows are pre-drawn into the overscan content
                // layer and slid by the compositor, so sampled
                // pixels bake in and smear against the video
                // while scrolling (41 glass frame looked stuck).
                // build-new 83: baked highlight 2% fill + rim
                let hl = crate::tuning::get();
                self.fill_rounded(row, 14.0 * s, white(hl.hl_fill));
                self.stroke_rounded(row, 14.0 * s, white(hl.hl_stroke * (0.45 / 0.55)), 1.0 * s);
            } else if !is_current && snap.hover == Hit::SidebarItem(i) {
                self.fill_rounded(row, 14.0 * s, white(0.09));
            }
            // Thumbnail at the video's OWN aspect ratio, whole
            // frame: width fixed (content width when stacked),
            // height = width / aspect. No crop, no stretch, no
            // frosted bars. Unknown aspect uses a 16:9 placeholder
            // box until the frame arrives.
            let stacked = snap.thumb_size.stacked();
            let aspect = snap
                .thumbs
                .get(&item.path)
                .map(|px| px.width as f32 / px.height.max(1) as f32)
                .or_else(|| snap.thumb_aspects.get(&item.path).copied());
            let thumb = ui::sidebar_thumb_rect(row, snap.thumb_size, aspect, s);
            // build-new 58: live channels leave the thumbnail
            // slot completely transparent (no fill/stroke/badge).
            if item.url.is_some() {
                // fall through to text only
            } else {
            let drew_thumb = snap
                .thumbs
                .get(&item.path)
                .map(|px| self.draw_thumb_bitmap_alpha(&item.path, px, thumb, 9.0 * s, 1.0))
                .unwrap_or(false);
            if !drew_thumb {
                self.fill_rounded(thumb, 9.0 * s, color(0.16, 0.17, 0.20, 1.0));
                self.fill_rounded(
                    Rect::new(thumb.x, thumb.y, thumb.w, thumb.h * 0.45),
                    9.0 * s,
                    white(0.10),
                );
            }
            // build-new 81: thumbnail stroke removed entirely;
            // only the current-row frame outlines the row.
            if is_current {
                // Playing/paused badge on the thumbnail corner.
                let (tcx, tcy) = (thumb.x + 14.0 * s, thumb.bottom() - 14.0 * s);
                self.fill_circle(tcx, tcy, 10.0 * s, color(0.05, 0.06, 0.08, 0.55));
                if snap.paused {
                    self.line(tcx - 3.0 * s, tcy - 5.0 * s, tcx - 3.0 * s, tcy + 5.0 * s, white(0.95), 2.2 * s);
                    self.line(tcx - 3.0 * s, tcy - 5.0 * s, tcx + 6.0 * s, tcy, white(0.95), 2.2 * s);
                    self.line(tcx - 3.0 * s, tcy + 5.0 * s, tcx + 6.0 * s, tcy, white(0.95), 2.2 * s);
                } else {
                    self.fill_rounded(Rect::new(tcx - 5.0 * s, tcy - 6.0 * s, 3.5 * s, 12.0 * s), 1.5 * s, white(0.95));
                    self.fill_rounded(Rect::new(tcx + 1.5 * s, tcy - 6.0 * s, 3.5 * s, 12.0 * s), 1.5 * s, white(0.95));
                }
            }
            }
            // Text lines per settings toggles; single-line ellipsis.
            let (text_x, text_w, mut ty) = if stacked {
                (
                    row.x + 10.0 * s,
                    (row.w - 20.0 * s).max(0.0),
                    thumb.bottom() + 4.0 * s,
                )
            } else {
                // Text starts after the full slot (not the possibly
                // cap-shrunk image) so it never overlaps or jumps.
                let text_x = row.x + 8.0 * s
                    + ui::sidebar_thumb_slot_w(sidebar.w, snap.thumb_size, s)
                    + 12.0 * s;
                (
                    text_x,
                    (row.right() - text_x - 10.0 * s).max(0.0),
                    row.y + ((row.h - 46.0 * s) / 2.0).max(4.0 * s),
                )
            };
            if snap.show_filename {
                self.text_shadowed(
                    &item.name,
                    Rect::new(text_x, ty, text_w, 24.0 * s),
                    &fmt.normal_ellipsis,
                    if is_current { fg } else { ink(0.88) },
                    s,
                );
                ty += 25.0 * s;
            }
            if snap.show_file_size {
                // build-new 90: favorites rows label the file's
                // own folder (name only, no path) beside the
                // size, in the same size text.
                let size_label = if snap.favorites_mode {
                    match item.path.parent().and_then(|p| p.file_name()) {
                        Some(name) => format!("{} · {}", ui::format_size(item.size),
                            name.to_string_lossy()),
                        None => ui::format_size(item.size),
                    }
                } else {
                    ui::format_size(item.size)
                };
                self.text(
                    &size_label,
                    Rect::new(text_x, ty, text_w, 20.0 * s),
                    &fmt.small_ellipsis,
                    muted(0.92),
                );
            }
        }
    }

    /// build-new 60: sidebar as ONE panel, one begin/end, one
    /// Present: glass backdrop + rows + frame + scrollbar knob
    /// drawn back-to-front into a single swap chain. Used while
    /// drag-resizing so every mouse move re-lays-out and
    /// re-renders at the true width (native, no stretch) and
    /// DWM can never composite mixed-width layers (no ghost).
    /// Normal state keeps the trio (compositor scroll).
    pub fn draw_sidebar_merged(
        &self, panel: &Panel, sidebar: Rect, snap: &UiSnapshot,
        display_scroll: f32, knob: Option<Rect>,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        // build-new 61: chain is preallocated to max width;
        // draw right-aligned so the right edge never moves.
        let ox = (panel.chain_w() - sidebar.w).max(0.0);
        self.base_x.set(ox);
        self.reset_transform();
        let s = ui::sane_scale(snap.scale);
        self.draw_sidebar_backdrop_inner(sidebar, snap);
        // Rows clipped to the content viewport (below header);
        // overscan = header height shifts row origin to match.
        let header_h = ui::sidebar_header_h(s);
        unsafe {
            self.d2d.PushAxisAlignedClip(
                &d2d_rect(Rect::new(
                    2.0 * s, header_h,
                    (sidebar.w - 4.0 * s).max(0.0),
                    (sidebar.h - header_h - 8.0 * s).max(0.0),
                )),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }
        self.draw_sidebar_content_inner(sidebar, snap, display_scroll, header_h);
        unsafe { self.d2d.PopAxisAlignedClip() };
        self.draw_sidebar_inner(sidebar, snap);
        if let Some(k) = knob {
            let client = Rect::new(sidebar.x + k.x, sidebar.y + k.y, k.w, k.h);
            self.draw_scroll_knob_inner(client, k.x, k.y, snap);
        }
        self.base_x.set(0.0);
        self.reset_transform();
        self.end(panel);
    }

    /// Five-point star path filled at (cx, cy); `t` lerps the
    /// fill white/ink -> yellow (QuickView star white->yellow).
    fn draw_star(&self, cx: f32, cy: f32, radius: f32, t: f32) {
        use windows::Win32::Graphics::Direct2D::Common::{
            D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
        };
        let t = t.clamp(0.0, 1.0);
        // White at rest on dark glass; favorited is full yellow.
        let c = color(1.0, 1.0 - 0.16 * t, 1.0 - 0.90 * t, 0.92);
        let Some(brush) = self.brush(c) else { return };
        let Ok(geo) = (unsafe { self.d2d_factory.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geo.Open() }) else { return };
        unsafe {
            for i in 0..10 {
                let r = if i % 2 == 0 { radius } else { radius * 0.45 };
                let ang = -std::f32::consts::FRAC_PI_2
                    + i as f32 * std::f32::consts::PI / 5.0;
                let pt = Vector2 { X: cx + r * ang.cos(), Y: cy + r * ang.sin() };
                if i == 0 {
                    sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED);
                } else {
                    sink.AddLine(pt);
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.d2d.FillGeometry(&geo, &brush, None);
        }
    }

    /// Classic 8-tooth gear (build-new 37, candidate 1):
    /// filled toothed outline with a punched centre hole via
    /// alternate fill. Replaces the sun/brightness glyph.
    fn draw_gear(&self, cx: f32, cy: f32, radius: f32) {
        use windows::Win32::Graphics::Direct2D::Common::{
            D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
        };
        let Some(brush) = self.brush(ink(0.92)) else { return };
        let Ok(geo) = (unsafe { self.d2d_factory.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geo.Open() }) else { return };
        unsafe {
            sink.SetFillMode(windows::Win32::Graphics::Direct2D::Common::D2D1_FILL_MODE_ALTERNATE);
            for i in 0..32 {
                let r = if i % 4 == 1 || i % 4 == 2 { radius } else { radius * 0.76 };
                let a = i as f32 * std::f32::consts::PI / 16.0;
                let pt = Vector2 { X: cx + r * a.cos(), Y: cy + r * a.sin() };
                if i == 0 { sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED); }
                else { sink.AddLine(pt); }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            for i in 0..24 {
                let a = i as f32 * std::f32::consts::PI / 12.0;
                let pt = Vector2 { X: cx + radius * 0.34 * a.cos(), Y: cy + radius * 0.34 * a.sin() };
                if i == 0 { sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED); }
                else { sink.AddLine(pt); }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.d2d.FillGeometry(&geo, &brush, None);
        }
    }

    /// Floating favorite button: dark-glass circle + star.
    /// Hover/press feedback is immediate; the star color/pop
    /// transition runs on separate compositor layers from the app
    /// timer at display rate.
    pub fn draw_favorite_button(&self, panel: &Panel, rect: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        self.favorite_content(rect, 0.0, 0.0, snap);
        self.end(panel);
    }

    /// Star button content at (ox, oy) inside the current
    /// target (build-new 31 float-pair union overlay).
    fn favorite_content(&self, rect: Rect, ox: f32, oy: f32, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let k = snap.float_scale[0].clamp(0.05, 1.2);
        let (cw, ch) = ((rect.w - 2.0) * k, (rect.h - 2.0) * k);
        let local = Rect::new(ox + (rect.w - cw) / 2.0, oy + (rect.h - ch) / 2.0, cw, ch);
        // build-new 88: during unfavorite the outer ring is
        // gone; the live glass bubble (star layer) grows past
        // it and springs back to exactly this circle.
        if !snap.favorite_bubble {
            self.glass_panel_at(rect, local, local.h / 2.0, s, snap.glass_opacity, ox, oy);
        }
        if !snap.favorite_bubble
            && (snap.hover == Hit::FavoriteButton || snap.pressed == Hit::FavoriteButton) {
            self.fill_rounded(local, local.h / 2.0, white(0.10));
        }
        if !snap.star_animating {
            // Star scales with the (user-resizable) button edge.
            // Optical size: solid star reads larger than the gear
            // at equal bounds; 11.5 vs gear 12.5 balances weight.
            self.draw_star(ox + rect.w / 2.0, oy + rect.h / 2.0, rect.w * (11.5 / 46.0) * k,
                if snap.current_favorited { 1.0 } else { 0.0 });
        }
    }

    /// Floating settings (gear) button (build-new 24): same
    /// glass circle as the favorite star, gear glyph scaled
    /// with the (user-resizable) button edge.
    pub fn draw_settings_button(&self, panel: &Panel, rect: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        self.settings_btn_content(rect, 0.0, 0.0, snap);
        self.end(panel);
    }

    /// Gear button content at (ox, oy) inside the current
    /// target (build-new 31 float-pair union overlay).
    fn settings_btn_content(&self, rect: Rect, ox: f32, oy: f32, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let k = snap.float_scale[1].clamp(0.05, 1.2);
        let (cw, ch) = ((rect.w - 2.0) * k, (rect.h - 2.0) * k);
        let local = Rect::new(ox + (rect.w - cw) / 2.0, oy + (rect.h - ch) / 2.0, cw, ch);
        self.glass_panel_at(rect, local, local.h / 2.0, s, snap.glass_opacity, ox, oy);
        if snap.hover == Hit::SettingsButton || snap.pressed == Hit::SettingsButton {
            self.fill_rounded(local, local.h / 2.0, white(0.10));
        }
        let (cx, cy) = (ox + rect.w / 2.0, oy + rect.h / 2.0);
        self.draw_gear(cx, cy, rect.w * (12.5 / 46.0) * k);
        let _ = s;
    }

    /// build-new 31: both floating buttons in ONE target sized
    /// to their union rect, for the single dust overlay. The
    /// caller arms live/capture first; begin/end run once.
    pub fn draw_float_pair(&self,
        fav: Option<(&Panel, Rect)>,
        gear: Option<(&Panel, Rect)>,
        union: Rect, snap: &UiSnapshot) {
        let Some(first) = fav.map(|(p, _)| p).or_else(|| gear.map(|(p, _)| p))
            else { return };
        if !self.begin(first) {
            return;
        }
        if let Some((_, rect)) = fav {
            self.favorite_content(rect, rect.x - union.x, rect.y - union.y, snap);
        }
        if let Some((_, rect)) = gear {
            self.settings_btn_content(rect, rect.x - union.x, rect.y - union.y, snap);
        }
        self.end(first);
    }

    pub fn draw_capsule(&self, panel: &Panel, capsule: Rect, snap: &UiSnapshot) {
        let Some(fmt) = self.formats(snap.scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, capsule.w - 2.0, capsule.h - 2.0);
        self.glass_panel(capsule, local, local.h / 2.0, s, snap.glass_opacity);
        let fg = ink(0.92);
        // Fill only, no stroke rim (double-ring, build #30).
        self.fill_circle(22.0 * s, capsule.h / 2.0, 11.0 * s, white(0.10));
        let (cx, cy) = (22.0 * s, capsule.h / 2.0);
        self.line(cx - 3.0 * s, cy - 5.0 * s, cx - 3.0 * s, cy + 5.0 * s, fg, 2.2 * s);
        self.line(cx - 3.0 * s, cy - 5.0 * s, cx + 5.0 * s, cy, fg, 2.2 * s);
        self.line(cx - 3.0 * s, cy + 5.0 * s, cx + 5.0 * s, cy, fg, 2.2 * s);
        let label = if snap.has_file { snap.filename.as_str() } else { "拖入视频开始播放" };
        self.text_shadowed(
            label,
            Rect::new(42.0 * s, 0.0, (capsule.w - 56.0 * s).max(0.0), capsule.h),
            &fmt.title_ellipsis,
            fg,
            s,
        );
        self.end(panel);
    }

    pub fn draw_settings(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_settings_inner(panel, rect, client, snap, SettingsDrawMode::Full);
    }

    /// Glass base + header + close button only; the row layer
    /// above it is untouched, so backdrop ticks stay cheap
    /// while settings is open (build-new 99).
    pub fn draw_settings_base(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_settings_inner(panel, rect, client, snap, SettingsDrawMode::Base);
    }

    /// Rows only, pre-rendered around `base_scroll` with
    /// `overscan` above/below the viewport, exactly like the
    /// sidebar content layer. `client` must already be shifted
    /// by the caller so glass knobs sample the backdrop at
    /// their drawn (base) position.
    pub fn draw_settings_content(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
        base_scroll: f32, overscan: f32, live_knobs: bool,
    ) {
        self.draw_settings_inner(
            panel, rect, client, snap,
            SettingsDrawMode::Content { base_scroll, overscan, live_knobs, clip_top: 0.0 });
    }

    /// build-new 106: slider knobs alone on their own layer
    /// (clipped to the row viewport by the caller), redrawn
    /// every scroll frame at the presented scroll so the
    /// glass refraction resamples the backdrop at the knob's
    /// real position instead of riding frozen in the content
    /// layer. Same glass_knob shader + rim as the rows.
    /// `rect`/`client` are the whole panel (local / window);
    /// the layer buffer starts at the viewport top, so knob
    /// centres shift up by the header height.
    pub fn draw_settings_knobs(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let header_h = ui::settings_header_h(s);
        let row_h = ui::settings_row_pitch(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        let view = ui::settings_scrolled(
            Rect::new(0.0, 0.0, rect.w, rect.h), snap.settings_scroll);
        let buf_client = Rect::new(client.x, client.y + header_h, rect.w, rect.h);
        let rows = match snap.settings_page {
            1 => ui::GLASS_PAGE_ROWS,
            2 => ui::MEDIA_PAGE_ROWS,
            _ => 0,
        };
        for i in 0..rows {
            let is_slider = (snap.settings_page == 1 && ui::is_slider_row(i))
                || (snap.settings_page == 2 && ui::is_media_slider_row(i));
            if !is_slider {
                continue;
            }
            let y = header_h + i as f32 * row_h - snap.settings_scroll;
            if y + row_h <= header_h || y >= rect.h - 8.0 * s {
                continue;
            }
            let track = ui::slider_track(view, i, s);
            let cx = track.x + track.w * settings_slider_frac(snap, i);
            let cy = track.y + track.h / 2.0 - header_h;
            if !self.glass_knob(buf_client, cx, cy, 9.0 * s, s, snap.glass_opacity) {
                self.fill_knob_fallback(cx, cy, 9.0 * s);
            }
            self.stroke_rounded(
                Rect::new(cx - 9.0 * s, cy - 9.0 * s, 18.0 * s, 18.0 * s),
                9.0 * s, white(0.55), 1.0 * s);
        }
        self.end(panel);
    }

    /// build-new 108: hover glass block alone on its own
    /// layer (menu rows, settings rows, sub-pages share this
    /// one component). The layer is row-sized and rides the
    /// base panel under the content text; the caller moves it
    /// by DComp offset and repaints only this small block per
    /// frame, so refraction resamples at the real position
    /// (106 knob-layer recipe) instead of redrawing the whole
    /// menu/settings panel. `row` is panel-local, `client`
    /// the row rect in window px, alpha via layer opacity.
    pub fn draw_hover_glass(
        &self, panel: &Panel, row: Rect, client: Rect, snap: &UiSnapshot,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(0.0, 0.0, row.w, row.h);
        let radius = if row.h > 40.0 * s { 14.0 * s } else { 10.0 * s };
        self.glass_panel_at(client, local, radius, s, snap.glass_opacity, 0.0, 0.0);
        let hl = crate::tuning::get();
        self.fill_rounded(local, radius, white(hl.hl_fill));
        // build-new 110: stroke inset by half its width so
        // the full line sits inside the row-sized layer
        // (a centred stroke on the layer edge clips half
        // away on every side) and concentric with the
        // shader rim: one edge, no ghost.
        let inset = 0.6 * s;
        self.stroke_rounded(local.inset(inset, inset),
            (radius - inset).max(0.0), white(hl.hl_stroke), 1.2 * s);
        self.end(panel);
    }

    /// build-new 109: chevron/plus circle whites offset-bound
    /// to the shared highlight params (fill = hl_fill+0.10,
    /// hover +0.18, stroke = hl_stroke-0.25, clamped 0..1).
    /// Defaults reproduce 12%/20%/30% exactly; dragging the
    /// F6 highlight sliders moves every circle live.
    fn chevron_whites(&self, hov: bool) -> (f32, f32) {
        let hl = crate::tuning::get();
        let fill = (hl.hl_fill + if hov { 0.18 } else { 0.10 }).clamp(0.0, 1.0);
        let stroke = (hl.hl_stroke - 0.25).clamp(0.0, 1.0);
        (fill, stroke)
    }

    /// Scrollbar thumb alone on its own small panel, so it can
    /// ride the same DComp offset animation as the rows.
    pub fn draw_settings_scroll_thumb(&self, panel: &Panel, w: f32, h: f32, scale: f32) {
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(scale);
        self.fill_rounded(Rect::new(0.0, 0.0, w, h), 1.5 * s, white(0.35));
        self.end(panel);
    }

    /// build-new 105: F6 tuning panel. Same glass panel,
    /// header, close button, row geometry, slider track/fill
    /// and glass_knob as the settings page; rows come from
    /// tuning::PANEL (20 sliders + reset row). Modes mirror
    /// settings: Full for capture, Base for backdrop ticks,
    /// Content for the overscan scroll layer.
    pub fn draw_tuning(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_tuning_inner(panel, rect, client, snap, SettingsDrawMode::Full);
    }

    pub fn draw_tuning_base(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_tuning_inner(panel, rect, client, snap, SettingsDrawMode::Base);
    }

    pub fn draw_tuning_content(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
        base_scroll: f32, overscan: f32, live_knobs: bool,
    ) {
        self.draw_tuning_inner(
            panel, rect, client, snap,
            SettingsDrawMode::Content { base_scroll, overscan, live_knobs, clip_top: 0.0 });
    }

    /// build-new 106: F6 panel slider knobs on their own
    /// layer, same recipe as draw_settings_knobs.
    pub fn draw_tuning_knobs(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let header_h = ui::settings_header_h(s);
        let row_h = ui::settings_row_pitch(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        let view = ui::settings_scrolled(
            Rect::new(0.0, 0.0, rect.w, rect.h), snap.tuning_scroll);
        let buf_client = Rect::new(client.x, client.y + header_h, rect.w, rect.h);
        for (i, pp) in crate::tuning::PANEL.iter().enumerate() {
            let y = header_h + i as f32 * row_h - snap.tuning_scroll;
            if y + row_h <= header_h || y >= rect.h - 8.0 * s {
                continue;
            }
            let (min, max, _def) = crate::tuning::panel_range(pp.key)
                .unwrap_or((0.0, 1.0, 0.0));
            let value = crate::tuning::panel_value(pp.key);
            let frac = if max > min {
                ((value - min) / (max - min)).clamp(0.0, 1.0)
            } else { 0.0 };
            let track = ui::slider_track(view, i, s);
            let cx = track.x + track.w * frac;
            let cy = track.y + track.h / 2.0 - header_h;
            if !self.glass_knob(buf_client, cx, cy, 9.0 * s, s, snap.glass_opacity) {
                self.fill_knob_fallback(cx, cy, 9.0 * s);
            }
            self.stroke_rounded(
                Rect::new(cx - 9.0 * s, cy - 9.0 * s, 18.0 * s, 18.0 * s),
                9.0 * s, white(0.55), 1.0 * s);
        }
        self.end(panel);
    }

    fn draw_tuning_inner(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
        mode: SettingsDrawMode,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        let Some(fmt) = self.formats(snap.scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let header_h = ui::settings_header_h(s);
        let row_h = ui::settings_row_pitch(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        let fg = ink(0.92);
        if !matches!(mode, SettingsDrawMode::Content { .. }) {
            self.glass_panel(client, local, 28.0 * s, s, snap.glass_opacity);
            self.text(
                "调试参数",
                Rect::new(20.0 * s, 6.0 * s, 220.0 * s, 36.0 * s),
                &fmt.title,
                fg,
            );
            let close = ui::settings_close_rect(Rect::new(0.0, 0.0, rect.w, rect.h), s);
            if snap.hover == Hit::TuningClose || snap.pressed == Hit::TuningClose {
                self.fill_rounded(close, close.h / 2.0, white(0.12));
            }
            let (cx, cy, g) = (close.x + close.w / 2.0, close.y + close.h / 2.0, 6.0 * s);
            self.line(cx - g, cy - g, cx + g, cy + g, fg, 1.8 * s);
            self.line(cx + g, cy - g, cx - g, cy + g, fg, 1.8 * s);
        }
        if matches!(mode, SettingsDrawMode::Base) {
            self.end(panel);
            return;
        }
        let panel_local = Rect::new(0.0, 0.0, rect.w, rect.h);
        let (eff_scroll, clip) = match mode {
            SettingsDrawMode::Content { base_scroll, overscan, .. } => (
                header_h + base_scroll - overscan,
                Rect::new(0.0, 0.0, rect.w,
                    (rect.h - header_h - 8.0 * s).max(1.0) + overscan * 2.0),
            ),
            _ => (
                snap.tuning_scroll,
                Rect::new(0.0, header_h, rect.w,
                    (rect.h - header_h - 8.0 * s).max(1.0)),
            ),
        };
        let view = ui::settings_scrolled(panel_local, eff_scroll);
        unsafe {
            self.d2d.PushAxisAlignedClip(&d2d_rect(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let rows = crate::tuning::PANEL.len() + 1; // + reset row
        for i in 0..rows {
            let y = header_h + i as f32 * row_h - eff_scroll;
            if y + row_h <= clip.y || y >= clip.bottom() { continue; }
            let row = ui::settings_row_rect(view, i, s);
            // build-new 109: layered content gets the shared
            // hover-glass layer under the text; flat fill only
            // bakes into Full draws (capture/fallback).
            if snap.tuning_hover == Some(i)
                && !matches!(mode, SettingsDrawMode::Content { .. }) {
                self.fill_rounded(row, 14.0 * s, white(0.09));
            }
            if i == crate::tuning::PANEL.len() {
                // Reset row: same value pill as settings rows.
                self.text("恢复默认", Rect::new(24.0 * s, y, 192.0 * s, row_h),
                    &fmt.settings_label, fg);
                let pill_h = (32.0 * s).min((row_h - 8.0 * s).max(18.0 * s));
                let pill = Rect::new(rect.w - 116.0 * s, y + (row_h - pill_h) / 2.0, 92.0 * s, pill_h);
                let hov = snap.tuning_hover == Some(i);
                self.fill_rounded(pill, 16.0 * s, white(if hov { 0.24 } else { 0.14 }));
                self.stroke_rounded(pill, 16.0 * s, white(0.20), 1.0 * s);
                self.text("重置23项", pill, &fmt.center, fg);
                continue;
            }
            let pp = &crate::tuning::PANEL[i];
            // build-new 121: wider label box so the longest
            // label (Saved切换时长) is never clipped; the
            // value text and slider track stay where they were.
            self.text(pp.label, Rect::new(24.0 * s, y, 180.0 * s, row_h),
                &fmt.settings_label, fg);
            let (min, max, _def) = crate::tuning::panel_range(pp.key)
                .unwrap_or((0.0, 1.0, 0.0));
            let value = crate::tuning::panel_value(pp.key);
            let frac = if max > min {
                ((value - min) / (max - min)).clamp(0.0, 1.0)
            } else { 0.0 };
            // Identical slider drawing to the settings page.
            let track = ui::slider_track(view, i, s);
            let cy = track.y + track.h / 2.0;
            self.fill_rounded(Rect::new(track.x, cy - 2.5 * s, track.w, 5.0 * s), 2.5 * s,
                white(0.22));
            self.fill_rounded(Rect::new(track.x, cy - 2.5 * s, track.w * frac, 5.0 * s), 2.5 * s,
                accent(0.90));
            // build-new 106: with a live knob layer the knob
            // is painted there per scroll frame, not frozen
            // into this content layer.
            if !matches!(mode, SettingsDrawMode::Content { live_knobs: true, .. }) {
                if !self.glass_knob(client, track.x + track.w * frac, cy, 9.0 * s, s, snap.glass_opacity) {
                    self.fill_knob_fallback(track.x + track.w * frac, cy, 9.0 * s);
                }
                self.stroke_rounded(Rect::new(track.x + track.w * frac - 9.0 * s, cy - 9.0 * s, 18.0 * s, 18.0 * s), 9.0 * s, white(0.55), 1.0 * s);
            }
            let text = format!("{:.*}", pp.decimals, value);
            self.text(&text, Rect::new(track.x - 52.0 * s, track.y, 48.0 * s, track.h), &fmt.center, fg);
            // Divider between the glass group and animation group.
            if i == 8 {
                self.line(24.0 * s, y + row_h - 1.0 * s, rect.w - 24.0 * s,
                    y + row_h - 1.0 * s, white(0.14), 1.0 * s);
            }
        }
        unsafe { self.d2d.PopAxisAlignedClip(); }
        let max = ui::settings_max_scroll(rect.h, rows, s);
        if matches!(mode, SettingsDrawMode::Full) && max > 0.5 {
            let thumb = (clip.h * clip.h / (clip.h + max)).max(24.0 * s).min(clip.h);
            let ty = clip.y + (clip.h - thumb) * (snap.tuning_scroll / max).clamp(0.0, 1.0);
            self.fill_rounded(Rect::new(rect.w - 8.0 * s, ty, 3.0 * s, thumb), 1.5 * s, white(0.35));
        }
        self.end(panel);
    }

    fn draw_settings_inner(
        &self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
        mode: SettingsDrawMode,
    ) {
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        let Some(fmt) = self.formats(snap.scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let header_h = ui::settings_header_h(s);
        let row_h = ui::settings_row_pitch(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        let fg = ink(0.92);
        if !matches!(mode, SettingsDrawMode::Content { .. }) {
        let corner = if snap.menu_page == 1 { 20.0 } else { 28.0 } * s;
        self.glass_panel(client, local, corner, s, snap.glass_opacity);
        self.text(
            match snap.settings_page {
                1 => "玻璃外观",
                2 => "字幕·放大镜·缓存",
                3 => "选择收藏夹",
                _ => "设置",
            },
            Rect::new(20.0 * s, 6.0 * s, 220.0 * s, 36.0 * s),
            &fmt.title,
            fg,
        );
        // Header close (x) button; geometry shared with hit
        // testing via ui::settings_close_rect (panel-local here).
        let close = ui::settings_close_rect(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        if snap.hover == Hit::SettingsClose || snap.pressed == Hit::SettingsClose {
            self.fill_rounded(close, close.h / 2.0, white(0.12));
        }
        let (cx, cy, g) = (close.x + close.w / 2.0, close.y + close.h / 2.0, 6.0 * s);
        self.line(cx - g, cy - g, cx + g, cy + g, fg, 1.8 * s);
        self.line(cx + g, cy - g, cx - g, cy + g, fg, 1.8 * s);
        }
        if matches!(mode, SettingsDrawMode::Base) {
            self.end(panel);
            return;
        }
        let main_rows: [(&str, String, &str); ui::SETTINGS_ROWS] = [
            ("长按→键倍速", format!("{:.2}x", snap.hold_speed), "点击切换 · 中键输入"),
            ("方向键快进/快退", format!("{:.0} 秒", snap.click_seek_seconds), "点击切换 · 中键输入"),
            ("AMD 插帧", if snap.amf_frc_enabled { "开".into() } else { "关".into() }, "即时生效"),
            ("侧边栏排序", snap.sort_label.to_string(), "点击切换"),
            ("缩略图大小", snap.thumb_size.label().to_string(), "点击切换"),
            ("显示文件名", if snap.show_filename { "开".into() } else { "关".into() }, "点击切换"),
            ("显示文件大小", if snap.show_file_size { "开".into() } else { "关".into() }, "点击切换"),
            ("播放模式", snap.playback_mode.label().to_string(), "点击切换"),
            ("侧边栏滚轮距离", {
                let v = snap.wheel_scroll_multiplier;
                if (v - v.round()).abs() < 0.01 { format!("{v:.0}x") } else { format!("{v:.1}x") }
            }, "点击切换 · 中键输入"),
            ("启动时窗口全屏", if snap.start_fullscreen { "开".into() } else { "关".into() }, "铺满工作区·保留任务栏"),
            ("界面自动隐藏", {
                let v = snap.ui_hide_seconds;
                if (v - v.round()).abs() < 0.01 { format!("{v:.0} 秒") } else { format!("{v:.1} 秒") }
            }, "点击切换 · 中键输入"),
            ("玻璃外观", "›".to_string(), "深色底·磨砂·折射·色散"),
            ("字幕·放大镜·缓存", "›".to_string(), "轨道·放大镜·缓存"),
            ("选择收藏夹", "›".to_string(), "多个收藏夹"),
        ];
        let pct = |v: f64| format!("{:.0}%", v * 100.0);
        let glass_rows: [(&str, String, &str); ui::GLASS_PAGE_ROWS] = [
            ("返回", "‹".to_string(), "回到设置"),
            ("深色底浓度", pct(snap.glass_opacity), "0% 最通透 · 中键输入"),
            ("磨砂强度", pct(snap.glass_frost), "0% 通透"),
            ("边缘折射强度", pct(snap.glass_refraction), "拖动滑块"),
            ("边缘色散", pct(snap.glass_dispersion), "拖动滑块"),
            ("渲染分辨率", pct(snap.glass_render_scale), "50% 流畅 · 100% 原生 · 中键输入"),
            ("恢复默认", "重置".to_string(), "仅玻璃外观"),
            ("弹窗动画", String::new(), "Apple=液态变形"),
            ("普通时长", format!("{:.2}s", snap.normal_anim_duration), "拖动滑块 · 中键输入"),
            ("消散时长", format!("{:.2}s", snap.dust_duration), "拖动滑块 · 中键输入"),
            ("Apple时长", format!("{:.2}s", snap.apple_anim_duration), "拖动滑块 · 中键输入"),
        ];
        let media_rows: [(&str, String, &str); ui::MEDIA_PAGE_ROWS] = [
            ("返回", "‹".to_string(), "回到设置"),
            ("字幕", if snap.subtitle_enabled { "开".into() } else { "关".into() }, "外挂字幕自动加载"),
            ("字幕轨道", snap.subtitle_label.clone(), &snap.subtitle_hint),
            ("音轨", snap.audio_label.clone(), &snap.audio_hint),
            ("放大镜", if snap.magnifier_enabled { "开".into() } else { "关".into() }, "视频区中键开关"),
            ("放大镜形状", if snap.magnifier_square { "正方形".into() } else { "圆形".into() }, "点击切换"),
            ("放大镜大小", format!("{:.0}", snap.magnifier_size), "拖动滑块 · 中键输入"),
            ("放大倍率", format!("{:.1}x", snap.magnifier_zoom), "拖动滑块 · 中键输入"),
            ("缩略图缓存", if snap.thumb_disk_cache { "开".into() } else { "关".into() }, "存到程序目录"),
            ("播放缓存", format!("{:.0}秒", snap.cache_secs), "拖动滑块 · 中键输入"),
            ("缩略图上限", format!("{:.0}MB", snap.thumb_cache_mb), "100–500MB"),
            ("直播回看上限", format!("{:.0}GB", snap.live_rewind_gb), "2–20GB · 内存"),
        ];
        let mut folder_rows: Vec<(&str, String, &str)> = Vec::new();
        if snap.settings_page == 3 {
            folder_rows.push(("返回", "‹".to_string(), ""));
            let create = if snap.folder_error.is_empty() { "创建新收藏夹" } else { snap.folder_error };
            folder_rows.push((create, "+".to_string(), ""));
            for name in snap.fav_folders {
                let selected = name.to_lowercase() == snap.favorites_name.to_lowercase();
                folder_rows.push((name, if selected { "✓".to_string() } else { String::new() }, ""));
            }
        }
        let rows: &[(&str, String, &str)] = match snap.settings_page {
            3 => &folder_rows,
            1 => &glass_rows,
            2 => &media_rows,
            _ => &main_rows,
        };
        let panel_local = Rect::new(0.0, 0.0, rect.w, rect.h);
        // Content layer: row i lands at overscan + i*pitch -
        // base_scroll in buffer pixels, independent of the
        // presented scroll; the DComp offset does the rest.
        let (eff_scroll, clip) = match mode {
            SettingsDrawMode::Content { base_scroll, overscan, clip_top, .. } => (
                header_h + base_scroll - overscan,
                Rect::new(0.0, clip_top, rect.w,
                    (rect.h - header_h - 8.0 * s).max(1.0) + overscan * 2.0),
            ),
            _ => (
                snap.settings_scroll,
                Rect::new(0.0, header_h, rect.w,
                    (rect.h - header_h - 8.0 * s).max(1.0)),
            ),
        };
        let view = ui::settings_scrolled(panel_local, eff_scroll);
        unsafe {
            self.d2d.PushAxisAlignedClip(&d2d_rect(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        for (i, (label, value, hint)) in rows.iter().enumerate() {
            let y = header_h + i as f32 * row_h - eff_scroll;
            // Fully hidden rows draw nothing (no stray knobs).
            if y + row_h <= clip.y || y >= clip.bottom() { continue; }
            let row = ui::settings_row_rect(view, i, s);
            // build-new 108: layered content gets the live
            // hover-glass layer under the text; the flat fill
            // only bakes into Full draws (capture/fallback).
            if snap.hover == Hit::SettingsRow(i)
                && !matches!(mode, SettingsDrawMode::Content { .. }) {
                self.fill_rounded(row, 14.0 * s, white(0.09));
            }
            // build-new 39: no hint sub-line; larger semibold
            // label vertically centred in the row (HIG hierarchy).
            let _ = hint;
            // build-new 40: slider rows reserve label|value|track
            // columns (no overlap); other rows get a wider label
            // box so long names are never squeezed.
            let is_slider = (snap.settings_page == 1 && ui::is_slider_row(i))
                || (snap.settings_page == 2 && ui::is_media_slider_row(i));
            self.text(
                label,
                Rect::new(24.0 * s, y, if is_slider { 100.0 * s } else { 192.0 * s }, row_h),
                &fmt.settings_label,
                fg,
            );
            if snap.settings_page == 3 && i >= ui::FOLDERS_CREATE_ROW {
                if i == ui::FOLDERS_CREATE_ROW {
                    if snap.folder_naming { continue; }
                    let btn = ui::folders_create_button(view, s);
                    let hov = snap.hover == Hit::SettingsRow(i);
                    let (cf, cs) = self.chevron_whites(hov);
                    self.fill_rounded(btn, btn.h / 2.0, white(cf));
                    self.stroke_rounded(btn, btn.h / 2.0, white(cs), 1.0 * s);
                    let (cx, cy, a) = (btn.x + btn.w / 2.0, btn.y + btn.h / 2.0, btn.h * 0.24);
                    self.line(cx - a, cy, cx + a, cy, fg, 3.0 * s);
                    self.line(cx, cy - a, cx, cy + a, fg, 3.0 * s);
                } else if value == "✓" {
                    let (cx, cy) = (rect.w - 42.0 * s, y + row_h / 2.0);
                    self.line(cx - 7.0 * s, cy, cx - 2.0 * s, cy + 5.0 * s, accent(0.95), 3.0 * s);
                    self.line(cx - 2.0 * s, cy + 5.0 * s, cx + 8.0 * s, cy - 6.0 * s, accent(0.95), 3.0 * s);
                }
                continue;
            }
            let editing = snap.settings_edit.filter(|(pg,r,_,_)| *pg==snap.settings_page && *r==i);
            let value = if let Some((_,_,txt,_))=editing { format!("{txt}|") } else { value.clone() };
            let edit_selected = editing.map(|(_,_,_,sel)| sel).unwrap_or(false);
            if snap.settings_page == 1 && i == ui::GLASS_ANIM_MODE_ROW {
                // Three-segment mode switch (build-new 23):
                // selected = accent fill (state visible, HIG),
                // Apple greyed as a later-version placeholder.
                let modes = [
                    (crate::settings::PopupAnimMode::Normal, "普通"),
                    (crate::settings::PopupAnimMode::Dust, "消散"),
                    (crate::settings::PopupAnimMode::Apple, "Apple"),
                ];
                for (seg, (mode, text)) in modes.iter().enumerate() {
                    let r = ui::anim_mode_segment_rect(view, seg, s);
                    let selected = snap.popup_anim_mode == *mode;
                    self.fill_rounded(r, 10.0 * s,
                        if selected { accent(0.90) } else { white(0.14) });
                    self.stroke_rounded(r, 10.0 * s,
                        if selected { accent(0.95) } else { white(0.16) }, 1.0 * s);
                    self.text(text, r, &fmt.center, fg);
                }
                continue;
            }
            if (snap.settings_page == 1 && ui::is_slider_row(i))
                || (snap.settings_page == 2 && ui::is_media_slider_row(i)) {
                // Slider instead of value pill: track + fill + knob,
                // geometry shared with drag via ui::glass_slider_track.
                let track = ui::slider_track(view, i, s);
                let cy = track.y + track.h / 2.0;
                let frac = settings_slider_frac(snap, i);
                self.fill_rounded(Rect::new(track.x, cy - 2.5 * s, track.w, 5.0 * s), 2.5 * s,
                    white(0.22));
                self.fill_rounded(Rect::new(track.x, cy - 2.5 * s, track.w * frac, 5.0 * s), 2.5 * s,
                    accent(0.90));
                // build-new 106: with a live knob layer the knob
                // is painted there per scroll frame, not frozen
                // into this content layer.
                if !matches!(mode, SettingsDrawMode::Content { live_knobs: true, .. }) {
                    if !self.glass_knob(client, track.x + track.w * frac, cy, 9.0 * s, s, snap.glass_opacity) {
                        self.fill_knob_fallback(track.x + track.w * frac, cy, 9.0 * s);
                    }
                    self.stroke_rounded(Rect::new(track.x + track.w * frac - 9.0 * s, cy - 9.0 * s, 18.0 * s, 18.0 * s), 9.0 * s, white(0.55), 1.0 * s);
                }
                self.text(&value, Rect::new(track.x - 52.0 * s, track.y, 48.0 * s, track.h), &fmt.center, fg);
                continue;
            }
            // build-new 39: on/off rows get an Apple-style glass
            // toggle (left off, right on, no green track; glass
            // knob slides with a short ease). Sub-page rows get a
            // bold glass chevron button. Others keep the pill.
            let toggle_on: Option<bool> = match (snap.settings_page, i) {
                (0, 2) => Some(snap.amf_frc_enabled),
                (0, 5) => Some(snap.show_filename),
                (0, 6) => Some(snap.show_file_size),
                (0, 9) => Some(snap.start_fullscreen),
                (2, ui::MEDIA_SUB_TOGGLE_ROW) => Some(snap.subtitle_enabled),
                (2, ui::MEDIA_THUMB_CACHE_ROW) => Some(snap.thumb_disk_cache),
                (2, ui::MEDIA_MAG_TOGGLE_ROW) => Some(snap.magnifier_enabled),
                _ => None,
            };
            if let Some(on) = toggle_on {
                let tw = 58.0 * s;
                let th = (32.0 * s).min((row_h - 8.0 * s).max(20.0 * s));
                let track = Rect::new(rect.w - 24.0 * s - tw, y + (row_h - th) / 2.0, tw, th);
                let target = if on { 1.0f32 } else { 0.0 };
                let t = {
                    let mut map = self.toggle_anim.borrow_mut();
                    let key = (snap.settings_page, i);
                    let entry = map.entry(key).or_insert((on, std::time::Instant::now(), target));
                    if entry.0 != on {
                        let cur = toggle_t(entry.2, entry.0, entry.1);
                        *entry = (on, std::time::Instant::now(), cur);
                    }
                    toggle_t(entry.2, entry.0, entry.1)
                };
                self.fill_rounded(track, th / 2.0, white(0.10 + 0.10 * t));
                self.stroke_rounded(track, th / 2.0, white(0.28), 1.0 * s);
                let kr = th / 2.0 - 3.0 * s;
                let kx = track.x + 3.0 * s + kr + (tw - 6.0 * s - kr * 2.0) * t;
                let ky = track.y + th / 2.0;
                self.fill_circle(kx, ky + 1.5 * s, kr, color(0.0, 0.0, 0.0, 0.35));
                if !self.glass_knob(client, kx, ky, kr, s, snap.glass_opacity) {
                    self.fill_knob_fallback(kx, ky, kr);
                }
                self.stroke_rounded(Rect::new(kx - kr, ky - kr, kr * 2.0, kr * 2.0), kr, white(0.55), 1.1 * s);
                continue;
            }
            if value == "›" || value == "‹" {
                let d = (36.0 * s).min((row_h - 6.0 * s).max(22.0 * s));
                let btn = Rect::new(rect.w - 24.0 * s - d, y + (row_h - d) / 2.0, d, d);
                let hov = snap.hover == Hit::SettingsRow(i);
                let (cf, cs) = self.chevron_whites(hov);
                self.fill_rounded(btn, d / 2.0, white(cf));
                self.stroke_rounded(btn, d / 2.0, white(cs), 1.0 * s);
                let (cx, cy, a) = (btn.x + d / 2.0, btn.y + d / 2.0, d * 0.20);
                let dir = if value == "›" { 1.0 } else { -1.0 };
                self.line(cx - a * dir, cy - a * 1.5, cx + a * dir, cy, fg, 3.2 * s);
                self.line(cx + a * dir, cy, cx - a * dir, cy + a * 1.5, fg, 3.2 * s);
                continue;
            }
            // Value pill on the right
            let pill_h = (32.0 * s).min((row_h - 8.0 * s).max(18.0 * s));
            let pill = Rect::new(rect.w - 116.0 * s, y + (row_h - pill_h) / 2.0, 92.0 * s, pill_h);
            self.fill_rounded(pill, 16.0 * s,
                if edit_selected { accent(0.55) }
                else if editing.is_some() { white(0.28) } else { white(0.14) });
            self.stroke_rounded(pill, 16.0 * s, if editing.is_some() { accent(0.95) } else { white(0.20) }, if editing.is_some() {2.0*s} else {1.0*s});
            self.text(&value, pill, &fmt.center, fg);
        }
        unsafe { self.d2d.PopAxisAlignedClip(); }
        let max = ui::settings_max_scroll(rect.h, rows.len(), s);
        if matches!(mode, SettingsDrawMode::Full) && max > 0.5 {
            let thumb = (clip.h * clip.h / (clip.h + max)).max(24.0 * s).min(clip.h);
            let ty = clip.y + (clip.h - thumb) * (snap.settings_scroll / max).clamp(0.0, 1.0);
            self.fill_rounded(Rect::new(rect.w - 8.0 * s, ty, 3.0 * s, thumb), 1.5 * s, white(0.35));
        }
        self.end(panel);
    }


    /// Draw an in-memory thumbnail whole into `dest`, which the
    /// caller sized to the video's native aspect ratio: full
    /// source frame, no crop, no stretch, no bars. Creates/caches
    /// the D2D bitmap on first use (LRU, bounded).
    fn draw_thumb_bitmap_alpha(
        &self,
        path: &std::path::Path,
        px: &ThumbPixels,
        dest: Rect,
        radius: f32,
        alpha: f32,
    ) -> bool {
        use windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED;
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
        };
        if px.width == 0 || px.height == 0 || dest.w <= 0.0 || dest.h <= 0.0 {
            return false;
        }
        let bitmap = {
            let mut cache = self.thumb_bitmaps.borrow_mut();
            let (map, order) = &mut *cache;
            match map.get(path) {
                Some(b) => {
                    let b = b.clone();
                    // LRU touch: visible bitmaps survive eviction.
                    if let Some(pos) = order.iter().position(|p| p == path) {
                        order.remove(pos);
                    }
                    order.push_back(path.to_path_buf());
                    b
                }
                None => {
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                        width: px.width,
                        height: px.height,
                    };
                    let created = unsafe {
                        windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateBitmap(
                            &self.d2d,
                            size,
                            Some(px.bgra.as_ptr() as *const std::ffi::c_void),
                            px.width * 4,
                            &props,
                        )
                    };
                    match created {
                        Ok(b) => {
                            // Bounded GPU-side cache: evict oldest,
                            // never clear-all (that made every
                            // visible thumb recreate after 128).
                            while map.len() >= 96 {
                                match order.pop_front() {
                                    Some(old) => {
                                        map.remove(&old);
                                    }
                                    None => break,
                                }
                            }
                            map.insert(path.to_path_buf(), b.clone());
                            order.push_back(path.to_path_buf());
                            b
                        }
                        Err(_) => return false,
                    }
                }
            }
        };
        let src = Rect::new(0.0, 0.0, px.width as f32, px.height as f32);
        unsafe {
            // Axis clip to the thumb rect; rim stroke drawn by caller.
            let _ = radius;
            self.d2d.PushAxisAlignedClip(&d2d_rect(dest), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::DrawBitmap(
                &self.d2d,
                &bitmap,
                Some(&d2d_rect(dest)),
                alpha.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&d2d_rect(src)),
            );
            self.d2d.PopAxisAlignedClip();
        }
        true
    }

    /// F5 playback-data overlay (PotPlayer-style): dark glass,
    /// label/value rows. Click-through — the app never hit-tests
    /// this panel, so video gestures work right through it.
    pub fn draw_stats(
        &self,
        panel: &Panel,
        rect: Rect,
        client: Rect,
        lines: &[(String, String)],
        scale: f32,
        glass_opacity: f64,
    ) {
        let Some(fmt) = self.formats(scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(scale);
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        self.glass_panel(client, local, 24.0 * s, s, glass_opacity);
        self.text_shadowed(
            "播放信息",
            Rect::new(18.0 * s, 10.0 * s, rect.w - 90.0 * s, 28.0 * s),
            &fmt.title,
            ink(0.92),
            s,
        );
        self.text(
            "F5 关闭",
            Rect::new(rect.w - 78.0 * s, 12.0 * s, 62.0 * s, 24.0 * s),
            &fmt.small_ellipsis,
            muted(0.95),
        );
        self.line(
            18.0 * s,
            44.0 * s,
            rect.w - 18.0 * s,
            44.0 * s,
            white(0.14),
            1.0 * s,
        );
        // Adaptive row height: every row always fits; the old
        // fixed 23px silently truncated bottom rows on short
        // windows / scale > 1 (ui::stats_row_h).
        let row_h = ui::stats_row_h(rect.h, lines.len(), s);
        let label_w = 108.0 * s;
        for (i, (label, value)) in lines.iter().enumerate() {
            let y = 50.0 * s + i as f32 * row_h;
            self.text(
                label,
                Rect::new(18.0 * s, y, label_w, row_h),
                &fmt.small_ellipsis,
                muted(0.98),
            );
            self.text(
                value,
                Rect::new(18.0 * s + label_w, y, rect.w - 36.0 * s - label_w, row_h),
                &fmt.small_ellipsis,
                ink(0.92),
            );
        }
        self.end(panel);
    }

    /// Right-click context menu (dark glass, white text). Item order
    /// must match app::menu_activate indices 0..ui::MENU_ITEMS.
    /// build-new 107: page 1 is the settings favorites-folder
    /// page (page 3) hosted verbatim in the menu panel: same
    /// draw, rows, create button and check mark.
    pub fn draw_menu(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_menu_inner(panel, rect, client, snap, SettingsDrawMode::Full);
    }

    /// build-new 108: menu glass base only (hover layer and
    /// content text layer ride above it, like settings 99).
    pub fn draw_menu_base(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        self.draw_menu_inner(panel, rect, client, snap, SettingsDrawMode::Base);
    }

    /// build-new 108: menu text/separators only, transparent,
    /// on the content layer above the hover glass.
    pub fn draw_menu_content(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot) {
        let s = ui::sane_scale(snap.scale);
        let header = ui::settings_header_h(s);
        self.draw_menu_inner(panel, rect, client, snap,
            SettingsDrawMode::Content {
                base_scroll: snap.menu_fav_scroll,
                overscan: header,
                live_knobs: false,
                clip_top: header,
            });
    }

    fn draw_menu_inner(&self, panel: &Panel, rect: Rect, client: Rect, snap: &UiSnapshot,
                       mode: SettingsDrawMode) {
        if snap.menu_page == 1 {
            let mut s = snap.clone();
            s.settings_page = 3;
            s.settings_scroll = snap.menu_fav_scroll;
            if !matches!(s.hover, Hit::SettingsRow(_) | Hit::SettingsClose) {
                s.hover = Hit::None;
            }
            if !matches!(s.pressed, Hit::SettingsRow(_) | Hit::SettingsClose) {
                s.pressed = Hit::None;
            }
            self.draw_settings_inner(panel, rect, client, &s, mode);
            return;
        }
        self.lens.set((snap.glass_refraction as f32, snap.glass_dispersion as f32, snap.glass_frost as f32));
        let Some(fmt) = self.formats(snap.scale) else { return };
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        if !matches!(mode, SettingsDrawMode::Content { .. }) {
            self.glass_panel(client, local, 20.0 * s, s, snap.glass_opacity);
        }
        if matches!(mode, SettingsDrawMode::Base) {
            self.end(panel);
            return;
        }
        let fg = ink(0.92);
        let items: [(String, String); ui::MENU_ITEMS] = [
            (if snap.paused || !snap.has_file { "播放".into() } else { "暂停".into() }, String::new()),
            ("打开文件…".into(), String::new()),
            ("打开文件所在位置".into(), String::new()),
            ("播放倍速".into(), format!("{:.2}x", snap.speed)),
            ("AMD 插帧".into(), if snap.amf_frc_enabled { "开".into() } else { "关".into() }),
            ("播放模式".into(), snap.playback_mode.label().into()),
            ("切换收藏夹".into(), "›".into()),
            ("设置…".into(), String::new()),
            (if snap.fullscreen { "退出全屏".into() } else { "全屏".into() }, String::new()),
            ("退出".into(), String::new()),
        ];
        // build-new 107: hover is a true glass block (same
        // shader/material as the menu panel, so every F6 glass
        // parameter moves it) plus the shared highlight white
        // fill/stroke, sliding between rows on the spring tick.
        if let Some(hy) = snap.menu_hover_y.filter(|_|
            matches!(mode, SettingsDrawMode::Full)) {
            let row = Rect::new(8.0 * s, hy, rect.w - 16.0 * s, ui::MENU_ITEM_H * s - 4.0 * s);
            let row_client = Rect::new(client.x + row.x, client.y + row.y, row.w, row.h);
            self.glass_panel_at(row_client, row, 10.0 * s, s, snap.glass_opacity, row.x, row.y);
            let hl = crate::tuning::get();
            let a = snap.menu_hover_alpha.clamp(0.0, 1.0);
            self.fill_rounded(row, 10.0 * s, white(hl.hl_fill * a));
            let inset = 0.6 * s;
            self.stroke_rounded(row.inset(inset, inset),
                (10.0 * s - inset).max(0.0), white(hl.hl_stroke * a), 1.2 * s);
        }
        for (i, (label, hint)) in items.iter().enumerate() {
            let y = ui::MENU_PAD * s + i as f32 * ui::MENU_ITEM_H * s;
            let row = Rect::new(8.0 * s, y + 2.0 * s, rect.w - 16.0 * s, ui::MENU_ITEM_H * s - 4.0 * s);
            let hovered = snap.hover == Hit::MenuItem(i) || snap.pressed == Hit::MenuItem(i);
            let disabled = i == 2 && !snap.can_locate;
            let text_c = if disabled { muted(0.45) } else if hovered { white(0.98) } else { fg };
            let hint_c = if hovered { white(0.85) } else { muted(0.9) };
            self.text(
                label,
                Rect::new(row.x + 14.0 * s, row.y, row.w - 90.0 * s, row.h),
                &fmt.menu_label,
                text_c,
            );
            if hint == "›" {
                // build-new 109: same round chevron button as
                // settings sub-page entries, whites offset-
                // bound to the highlight params.
                let d = (36.0 * s).min((row.h - 6.0 * s).max(22.0 * s));
                let btn = Rect::new(row.right() - 14.0 * s - d,
                    row.y + (row.h - d) / 2.0, d, d);
                let (cf, cs) = self.chevron_whites(hovered);
                self.fill_rounded(btn, d / 2.0, white(cf));
                self.stroke_rounded(btn, d / 2.0, white(cs), 1.0 * s);
                let (cx, cy, a) = (btn.x + d / 2.0, btn.y + d / 2.0, d * 0.20);
                self.line(cx - a, cy - a * 1.5, cx + a, cy, fg, 3.2 * s);
                self.line(cx + a, cy, cx - a, cy + a * 1.5, fg, 3.2 * s);
            } else if !hint.is_empty() {
                let hint_rect = Rect::new(row.right() - 84.0 * s, row.y, 70.0 * s, row.h);
                self.text(hint, hint_rect, &fmt.menu_hint, hint_c);
            }
            // Separators: file group / state group / system.
            if i == 2 || i == 6 {
                self.line(
                    16.0 * s,
                    y + ui::MENU_ITEM_H * s,
                    rect.w - 16.0 * s,
                    y + ui::MENU_ITEM_H * s,
                    white(0.14),
                    1.0 * s,
                );
            }
        }
        self.end(panel);
    }

    /// Window controls: three glass circles in a pill, same material
    /// as the capsule. Hover fill is white for minimize/maximize
    /// like every other button (build-new 6, user request; was
    /// modernz green/yellow), close keeps its red; pressed is
    /// brighter and slightly smaller.
    pub fn draw_window_controls(&self, panel: &Panel, rect: Rect, snap: &UiSnapshot) {
        if !self.begin(panel) {
            return;
        }
        let s = ui::sane_scale(snap.scale);
        let local = Rect::new(1.0, 1.0, rect.w - 2.0, rect.h - 2.0);
        self.glass_panel(rect, local, local.h / 2.0, s, snap.glass_opacity);
        let w = ui::window_control_layout(Rect::new(0.0, 0.0, rect.w, rect.h), s);
        // (button rect, hit, hover tint)
        let buttons = [
            (w.min, Hit::WinMin, color(1.0, 1.0, 1.0, 1.0)),
            (w.max, Hit::WinMax, color(1.0, 1.0, 1.0, 1.0)),
            (w.close, Hit::WinClose, color(0xF4 as f32 / 255.0, 0x5C as f32 / 255.0, 0x5B as f32 / 255.0, 1.0)),
        ];
        for (btn, hit, tint) in buttons {
            let (cx, cy) = (btn.x + btn.w / 2.0, btn.y + btn.h / 2.0);
            let base = btn.w / 2.0 - 1.0 * s;
            let pressed = snap.pressed == hit;
            let t = snap.level(hit);
            let radius = if pressed { base * 0.94 } else { base * (1.0 + 0.06 * t) };
            self.fill_circle(cx, cy, radius, white(0.08 * (1.0 - t)));
            if t > 0.0 {
                // White hover at the shared button alpha
                // (button_bg_dark 0.30); close red stays strong.
                let alpha = if hit == Hit::WinClose { 0.95 } else { 0.30 };
                self.fill_circle(cx, cy, radius, color(tint.r, tint.g, tint.b, alpha * t));
            }
            // No circle stroke: fill edge is the only rim
            // (fill+stroke read as a double ring, build #30).
            // Glyphs white on dark glass (plugin window controls).
            let g = 5.5 * s;
            let lw = 1.7 * s;
            self.hover_icon(cx, cy, t, s, self.press_k(snap, hit), &|fg| {
            match hit {
                Hit::WinMin => {
                    self.line(cx - g, cy, cx + g, cy, fg, lw);
                }
                Hit::WinMax if snap.maximized => {
                    // Restore: two overlapping squares.
                    let o = 2.2 * s;
                    self.stroke_rounded(
                        Rect::new(cx - g + o, cy - g, g * 2.0 - o, g * 2.0 - o),
                        1.5 * s,
                        fg,
                        lw,
                    );
                    self.stroke_rounded(
                        Rect::new(cx - g, cy - g + o, g * 2.0 - o, g * 2.0 - o),
                        1.5 * s,
                        fg,
                        lw,
                    );
                }
                Hit::WinMax => {
                    self.stroke_rounded(Rect::new(cx - g, cy - g, g * 2.0, g * 2.0), 1.5 * s, fg, lw);
                }
                Hit::WinClose => {
                    self.line(cx - g, cy - g, cx + g, cy + g, fg, lw);
                    self.line(cx + g, cy - g, cx - g, cy + g, fg, lw);
                }
                _ => {}
            }
            });
        }
        self.end(panel);
    }
}


/// DirectComposition device, modern path first.
///
/// The legacy `DCompositionCreateDevice` + `IDCompositionDevice`
/// path creates visuals that do NOT support
/// `IDCompositionVisual3` (app.log: every panel
/// `visual3_ok=false`, opacity/visibility/animation calls all
/// failing silently — the ghost-panel root cause). Visual3 is
/// only reachable when the device is created through
/// `DCompositionCreateDevice3` (IDCompositionDevice3) or
/// `DCompositionCreateDevice2` (IDCompositionDesktopDevice):
/// their `CreateVisual` (via IDCompositionDevice2) returns
/// visuals that QI to Visual3. The desktop interface is still
/// required for HWND targets, so the modern variant holds both
/// (same underlying object, QI'd — the Chromium dc_layer_tree
/// pattern). Any failure falls back one rung, logged, so the
/// player still presents exactly as before on old systems.
pub enum DcompDevice {
    Modern {
        device: IDCompositionDevice2,
        desktop: IDCompositionDesktopDevice,
        // Kept alive when created via CreateDevice3; the other
        // interfaces are QI views of the same object.
        _device3: Option<IDCompositionDevice3>,
    },
    Legacy(IDCompositionDevice),
}

impl DcompDevice {
    pub fn create(dxgi: &IDXGIDevice, log_path: &std::path::Path) -> windows::core::Result<Self> {
        unsafe {
            // Rung 1: Device3 + QI desktop.
            match DCompositionCreateDevice3::<_, IDCompositionDevice3>(dxgi) {
                Ok(device3) => match device3.cast::<IDCompositionDesktopDevice>() {
                    Ok(desktop) => {
                        append_log(log_path, "dcomp device: CreateDevice3 + DesktopDevice");
                        let device = device3.cast::<IDCompositionDevice2>()?;
                        return Ok(Self::Modern { device, desktop, _device3: Some(device3) });
                    }
                    Err(e) => append_log(log_path,
                        &format!("dcomp CreateDevice3 desktop QI failed: {e}; trying CreateDevice2")),
                },
                Err(e) => append_log(log_path,
                    &format!("dcomp CreateDevice3 failed: {e}; trying CreateDevice2")),
            }
            // Rung 2: CreateDevice2 straight to the desktop device.
            match DCompositionCreateDevice2::<_, IDCompositionDesktopDevice>(dxgi) {
                Ok(desktop) => {
                    append_log(log_path, "dcomp device: CreateDevice2 + DesktopDevice");
                    let device = desktop.cast::<IDCompositionDevice2>()?;
                    return Ok(Self::Modern { device, desktop, _device3: None });
                }
                Err(e) => append_log(log_path,
                    &format!("dcomp CreateDevice2 failed: {e}; falling back to legacy device")),
            }
            // Rung 3: legacy device (presents fine; Visual3
            // opacity/visibility/animation unavailable).
            let legacy: IDCompositionDevice = DCompositionCreateDevice(dxgi)?;
            append_log(log_path, "dcomp device: legacy IDCompositionDevice (visual3 unavailable)");
            Ok(Self::Legacy(legacy))
        }
    }

    pub fn create_target_for_hwnd(
        &self, hwnd: windows::Win32::Foundation::HWND,
    ) -> windows::core::Result<IDCompositionTarget> {
        unsafe {
            match self {
                Self::Modern { desktop, .. } => desktop.CreateTargetForHwnd(hwnd, true),
                Self::Legacy(device) => device.CreateTargetForHwnd(hwnd, true),
            }
        }
    }

    pub fn create_visual(&self) -> windows::core::Result<IDCompositionVisual> {
        unsafe {
            match self {
                // Visual2 from a modern device QIs to Visual3;
                // hand back the base interface (same object).
                Self::Modern { device, .. } => device.CreateVisual()?.cast(),
                Self::Legacy(device) => device.CreateVisual(),
            }
        }
    }

    pub fn create_rectangle_clip(&self) -> windows::core::Result<IDCompositionRectangleClip> {
        unsafe {
            match self {
                Self::Modern { device, .. } => device.CreateRectangleClip(),
                Self::Legacy(device) => device.CreateRectangleClip(),
            }
        }
    }

    pub fn create_animation(&self) -> windows::core::Result<IDCompositionAnimation> {
        unsafe {
            match self {
                Self::Modern { device, .. } => device.CreateAnimation(),
                Self::Legacy(device) => device.CreateAnimation(),
            }
        }
    }

    fn create_scale_transform(&self) -> windows::core::Result<IDCompositionScaleTransform> {
        unsafe {
            match self {
                Self::Modern { device, .. } => device.CreateScaleTransform(),
                Self::Legacy(device) => device.CreateScaleTransform(),
            }
        }
    }

    /// Piecewise cubic (Catmull-Rom) through (seconds, value).
    fn keyframes(&self, keys: &[(f32, f32)]) -> windows::core::Result<IDCompositionAnimation> {
        let anim = self.create_animation()?;
        let slope = |i: usize| -> f32 {
            if i == 0 || i + 1 >= keys.len() { return 0.0; }
            let (a, b, c) = (keys[i - 1], keys[i], keys[i + 1]);
            if a.1 == b.1 || b.1 == c.1 { 0.0 } else { (c.1 - a.1) / (c.0 - a.0) }
        };
        for i in 0..keys.len().saturating_sub(1) {
            let (t0, v0) = keys[i];
            let (t1, v1) = keys[i + 1];
            let h = t1 - t0;
            if h <= 0.0 { continue; }
            let delta = (v1 - v0) / h;
            let (m0, m1) = if keys.len() == 2 { (delta, delta) } else { (slope(i), slope(i + 1)) };
            let quad = (3.0 * delta - 2.0 * m0 - m1) / h;
            let cubic = (m0 + m1 - 2.0 * delta) / (h * h);
            unsafe { anim.AddCubic(t0 as f64, v0, m0, quad, cubic)?; }
        }
        let last = keys.last().copied().unwrap_or((0.0, 0.0));
        unsafe { anim.End(last.0 as f64, last.1)?; }
        Ok(anim)
    }

    pub fn animate_scale(&self, visual: &IDCompositionVisual, cx: f32, cy: f32,
                         keys: &[(f32, f32)]) -> windows::core::Result<()> {
        let anim = self.keyframes(keys)?;
        let transform = self.create_scale_transform()?;
        unsafe {
            transform.SetCenterX2(cx)?;
            transform.SetCenterY2(cy)?;
            transform.SetScaleX(&anim)?;
            transform.SetScaleY(&anim)?;
            visual.SetTransform(&transform)
        }
    }

    /// build-new 72: vertical-only scale (highlight middle).
    /// Ease-out cubic, no commit: caller commits once with
    /// the matching offset animations.
    pub fn animate_scale_y(&self, visual: &IDCompositionVisual, from: f32, to: f32,
                           duration_ms: u32) -> windows::core::Result<()> {
        let anim = ease_out_animation(self, from, to, duration_ms)
            .ok_or_else(|| windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_INVALIDARG))?;
        let transform = self.create_scale_transform()?;
        unsafe {
            transform.SetCenterX2(0.0)?;
            transform.SetCenterY2(0.0)?;
            transform.SetScaleX2(1.0)?;
            transform.SetScaleY(&anim)?;
            visual.SetTransform(&transform)
        }
    }

    pub fn set_scale_y(&self, visual: &IDCompositionVisual, value: f32)
        -> windows::core::Result<()> {
        let transform = self.create_scale_transform()?;
        unsafe {
            transform.SetCenterX2(0.0)?;
            transform.SetCenterY2(0.0)?;
            transform.SetScaleX2(1.0)?;
            transform.SetScaleY2(value)?;
            visual.SetTransform(&transform)
        }
    }

    /// build-new 83: non-uniform scale keyframes (star pin
    /// squash-and-stretch), centred like animate_scale.
    pub fn animate_scale_xy(&self, visual: &IDCompositionVisual, cx: f32, cy: f32,
                            keys_x: &[(f32, f32)], keys_y: &[(f32, f32)])
        -> windows::core::Result<()> {
        let anim_x = self.keyframes(keys_x)?;
        let anim_y = self.keyframes(keys_y)?;
        let transform = self.create_scale_transform()?;
        unsafe {
            transform.SetCenterX2(cx)?;
            transform.SetCenterY2(cy)?;
            transform.SetScaleX(&anim_x)?;
            transform.SetScaleY(&anim_y)?;
            visual.SetTransform(&transform)
        }
    }

    pub fn animate_offset_x(&self, visual: &IDCompositionVisual, keys: &[(f32, f32)])
        -> windows::core::Result<()> {
        let anim = self.keyframes(keys)?;
        unsafe { visual.SetOffsetX(&anim) }
    }

    pub fn animate_offset_y(&self, visual: &IDCompositionVisual, keys: &[(f32, f32)])
        -> windows::core::Result<()> {
        let anim = self.keyframes(keys)?;
        unsafe { visual.SetOffsetY(&anim) }
    }

    pub fn animate_opacity(&self, visual: &IDCompositionVisual, keys: &[(f32, f32)])
        -> windows::core::Result<()> {
        let anim = self.keyframes(keys)?;
        let visual: IDCompositionVisual3 = visual.cast()?;
        unsafe { visual.SetOpacity(&anim) }
    }

    pub fn commit(&self) -> windows::core::Result<()> {
        unsafe {
            match self {
                Self::Modern { device, .. } => device.Commit(),
                Self::Legacy(device) => device.Commit(),
            }
        }
    }
}

/// Pin a bare visual's offset/opacity (sidebar root: the
/// backdrop/content/frame trio share ONE parent visual, so
/// their geometry can never diverge into a double layer).
pub fn set_visual_offset(visual: &IDCompositionVisual, x: f32, y: f32, _log_path: &std::path::Path) {
    unsafe {
        // Static value below replaces any animation; this call
            // reports E_INVALIDARG harmlessly.
            let _ = visual.SetOffsetX(None::<&IDCompositionAnimation>);
        // Static value below replaces any animation; this call
            // reports E_INVALIDARG harmlessly.
            let _ = visual.SetOffsetY(None::<&IDCompositionAnimation>);
        let _ = visual.SetOffsetX2(x);
        let _ = visual.SetOffsetY2(y);
    }
}
pub fn set_visual_opacity(visual: &IDCompositionVisual, opacity: f32) {
    if let Ok(v3) = visual.cast::<IDCompositionVisual3>() {
        unsafe {
            let _ = v3.SetOpacity(None::<&IDCompositionAnimation>);
            let _ = v3.SetOpacity2(opacity.clamp(0.0, 1.0));
        }
    }
}

/// Create a panel visual + swap chain as a child of `root`.
pub fn create_panel(
    dcomp: &DcompDevice,
    factory: &IDXGIFactory2,
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    root: &IDCompositionVisual,
    rect: Rect,
    name: &'static str,
    log_path: std::path::PathBuf,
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
        let visual = dcomp.create_visual()?;
        visual.SetContent(&swap_chain)?;
        visual.SetOffsetX2(rect.x)?;
        visual.SetOffsetY2(rect.y)?;
        // Z-order gotcha: with a NULL reference visual, insertAbove=TRUE
        // puts the child BELOW all siblings and FALSE puts it ABOVE all
        // (MSDN IDCompositionVisual::AddVisual). Panels must be on top
        // of the video visual, so insertAbove=FALSE here.
        root.AddVisual(&visual, false, None)?;
        Ok(Panel {
            visual,
            parent: None,
            clip: None,
            clip_bottom_radius: (0.0, 0.0),
            swap_chain,
            chain_w: rect.w.max(2.0),
            chain_h: rect.h.max(2.0),
            rect,
            name,
            log_path,
            logged_failures: std::cell::Cell::new(0),
        })
    }
}

/// Create a panel whose visual is a child of a clipping parent
/// visual at `rect` (the sidebar list viewport). The swap chain
/// is `content_h` tall (viewport + overscan above/below) so the
/// compositor can animate the child offset through the overscan
/// without any redraw; the parent clip keeps rows inside the
/// viewport. Scrolling then costs zero D2D work per frame —
/// transform-only on the compositor thread (animation-performance).
pub fn create_panel_clipped(
    dcomp: &DcompDevice,
    factory: &IDXGIFactory2,
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    root: &IDCompositionVisual,
    rect: Rect,
    content_h: f32,
    clip_bottom_radius: (f32, f32),
    name: &'static str,
    log_path: std::path::PathBuf,
) -> windows::core::Result<Panel> {
    unsafe {
        let parent = dcomp.create_visual()?;
        parent.SetOffsetX2(rect.x)?;
        parent.SetOffsetY2(rect.y)?;
        // Rounded bottom corners matching the sidebar frame
        // curve: an axis-aligned clip let the square white
        // content layer leak past the bottom radius (straight
        // corner strip in the build #24 screenshot). Fall back
        // to the square clip if rectangle clips are refused.
        let clip = match dcomp.create_rectangle_clip() {
            Ok(clip) => {
                let _ = clip.SetLeft2(0.0);
                let _ = clip.SetTop2(0.0);
                let _ = clip.SetRight2(rect.w);
                let _ = clip.SetBottom2(rect.h);
                let _ = clip.SetBottomLeftRadiusX2(clip_bottom_radius.0);
                let _ = clip.SetBottomLeftRadiusY2(clip_bottom_radius.1);
                let _ = clip.SetBottomRightRadiusX2(clip_bottom_radius.0);
                let _ = clip.SetBottomRightRadiusY2(clip_bottom_radius.1);
                match parent.SetClip(&clip) {
                    Ok(()) => Some(clip),
                    Err(e) => {
                        append_log(&log_path, &format!(
                            "dcomp panel={name} SetClip(rectangle) failed: {e}; square clip"));
                        let sq = D2D_RECT_F { left: 0.0, top: 0.0, right: rect.w, bottom: rect.h };
                        parent.SetClip2(&sq)?;
                        None
                    }
                }
            }
            Err(e) => {
                append_log(&log_path, &format!(
                    "dcomp panel={name} CreateRectangleClip failed: {e}; square clip"));
                let sq = D2D_RECT_F { left: 0.0, top: 0.0, right: rect.w, bottom: rect.h };
                parent.SetClip2(&sq)?;
                None
            }
        };
        root.AddVisual(&parent, false, None)?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: rect.w.max(2.0) as u32,
            Height: content_h.max(2.0) as u32,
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
        let visual = dcomp.create_visual()?;
        visual.SetContent(&swap_chain)?;
        parent.AddVisual(&visual, false, None)?;
        Ok(Panel {
            visual,
            parent: Some(parent),
            clip,
            clip_bottom_radius,
            swap_chain,
            chain_w: rect.w.max(2.0),
            chain_h: content_h.max(2.0),
            rect,
            name,
            log_path,
            logged_failures: std::cell::Cell::new(0),
        })
    }
}

impl Panel {
    /// Resize a clipped content panel: viewport rect + taller
    /// swap chain (viewport + overscan). Updates parent offset
    /// and clip to the new viewport.
    pub fn resize_clipped(&mut self, rect: Rect, content_h: f32, clip_bottom_radius: (f32, f32)) -> windows::core::Result<()> {
        self.clip_bottom_radius = clip_bottom_radius;
        if let Some(parent) = &self.parent {
            unsafe {
                parent.SetOffsetX2(rect.x)?;
                parent.SetOffsetY2(rect.y)?;
                if let Some(clip) = &self.clip {
                    let _ = clip.SetLeft2(0.0);
                    let _ = clip.SetTop2(0.0);
                    let _ = clip.SetRight2(rect.w);
                    let _ = clip.SetBottom2(rect.h);
                    let _ = clip.SetBottomLeftRadiusX2(clip_bottom_radius.0);
                    let _ = clip.SetBottomLeftRadiusY2(clip_bottom_radius.1);
                    let _ = clip.SetBottomRightRadiusX2(clip_bottom_radius.0);
                    let _ = clip.SetBottomRightRadiusY2(clip_bottom_radius.1);
                } else {
                    let sq = D2D_RECT_F { left: 0.0, top: 0.0, right: rect.w, bottom: rect.h };
                    parent.SetClip2(&sq)?;
                }
            }
        }
        let size_changed = (rect.w - self.chain_w).abs() > 0.5
            || (content_h - self.chain_h).abs() > 0.5;
        if size_changed {
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0, rect.w.max(2.0) as u32, content_h.max(2.0) as u32,
                    DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        if size_changed {
            self.chain_w = rect.w.max(2.0);
            self.chain_h = content_h.max(2.0);
        }
        self.rect = Rect::new(rect.x, rect.y, rect.w, content_h);
        Ok(())
    }

    pub fn resize(&mut self, rect: Rect) -> windows::core::Result<()> {
        let size_changed =
            (rect.w - self.chain_w).abs() > 0.5 || (rect.h - self.chain_h).abs() > 0.5;
        if size_changed {
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0,
                    rect.w.round().max(2.0) as u32,
                    rect.h.round().max(2.0) as u32,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            self.chain_w = rect.w.round().max(2.0);
            self.chain_h = rect.h.round().max(2.0);
        }
        self.rect = rect;
        Ok(())
    }

    /// build-new 61: grow-only preallocation. The swap chain
    /// is sized once to the maximum the drag can reach and
    /// never shrinks during the drag, so per-frame previews
    /// do ZERO ResizeBuffers. Content is drawn right-aligned
    /// in the chain and the visual offset compensates.
    pub fn resize_prealloc(&mut self, rect: Rect, alloc_w: f32, alloc_h: f32)
        -> windows::core::Result<()>
    {
        let want_w = alloc_w.round().max(rect.w).max(2.0);
        let want_h = alloc_h.round().max(rect.h).max(2.0);
        if want_w > self.chain_w + 0.5 || want_h > self.chain_h + 0.5 {
            let new_w = want_w.max(self.chain_w);
            let new_h = want_h.max(self.chain_h);
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0, new_w as u32, new_h as u32,
                    DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            self.chain_w = new_w;
            self.chain_h = new_h;
        }
        self.rect = rect;
        Ok(())
    }

    pub fn chain_w(&self) -> f32 { self.chain_w }
    pub fn clip_parent(&self) -> Option<&IDCompositionVisual> { self.parent.as_ref() }
    /// Log a DComp failure once per kind per panel. Silent
    /// failure here is what made ghost panels undiagnosable:
    /// logic closed, pixels stayed, nothing in the log.
    fn log_failure(&self, bit: u8, what: &str, err: &windows::core::Error) {
        if self.logged_failures.get() & bit == 0 {
            self.logged_failures.set(self.logged_failures.get() | bit);
            append_log(
                &self.log_path,
                &format!("dcomp panel={} {what} failed: {err}", self.name),
            );
        }
    }

    /// Startup self-check: does this visual support the
    /// IDCompositionVisual3 interface that opacity/visibility
    /// depend on? Logged by the app for every panel.
    pub fn visual3_ok(&self) -> bool {
        self.visual.cast::<IDCompositionVisual3>().is_ok()
    }

    pub fn set_offset(&self, x: f32, y: f32) {
        unsafe {
            // Clear any running animation first: a static value set
            // while an animation owns the property can be ignored
            // by the compositor, leaving the visual at the
            // animation's end value (ghost panel: logic closed,
            // pixels still on screen — build #9 menu).
            // Static value below replaces any animation; this call
            // reports E_INVALIDARG harmlessly.
            let _ = self.visual.SetOffsetX(None::<&IDCompositionAnimation>);
            // Static value below replaces any animation; this call
            // reports E_INVALIDARG harmlessly.
            let _ = self.visual.SetOffsetY(None::<&IDCompositionAnimation>);
            if let Err(e) = self.visual.SetOffsetX2(x) {
                self.log_failure(4, "SetOffsetX2", &e);
            }
            if let Err(e) = self.visual.SetOffsetY2(y) {
                self.log_failure(8, "SetOffsetY2", &e);
            }
        }
    }
    pub fn set_opacity(&self, opacity: f32) {
        match self.visual.cast::<IDCompositionVisual3>() {
            Ok(visual3) => unsafe {
                if let Err(e) = visual3.SetOpacity(None::<&IDCompositionAnimation>) {
                    self.log_failure(16, "clear opacity animation", &e);
                }
                if let Err(e) = visual3.SetOpacity2(opacity.clamp(0.0, 1.0)) {
                    self.log_failure(32, "SetOpacity2", &e);
                }
            },
            Err(e) => self.log_failure(64, "cast IDCompositionVisual3 (opacity)", &e),
        }
    }
    /// Hard visibility switch, independent of opacity/animation
    /// state. Closed modal panels are pinned invisible
    /// synchronously so a failed fade can never leave a ghost
    /// settings/stats panel painted over the video.
    pub fn set_visible(&self, visible: bool) {
        match self.visual.cast::<IDCompositionVisual3>() {
            Ok(visual3) => unsafe {
                if let Err(e) = visual3.SetVisible(visible) {
                    self.log_failure(128, "SetVisible", &e);
                }
            },
            Err(e) => self.log_failure(64, "cast IDCompositionVisual3 (visible)", &e),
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
    let t = crate::tuning::get();
    let f = t.anim_ease_a * u + t.anim_ease_b * u * u + t.anim_ease_c * u * u * u;
    from + (to - from) * f
}

fn ease_out_animation(
    dcomp: &DcompDevice,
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
        let anim = dcomp.create_animation().ok()?;
        // value(t) = from + d*(a*u + b*u^2 + c*u^3), u = t/T
        // (build-new 103 tuning coefficients, default 3/-3/1)
        let tune = crate::tuning::get();
        anim.AddCubic(0.0, from, (d * tune.anim_ease_a as f64 / t) as f32,
            (d * tune.anim_ease_b as f64 / (t * t)) as f32,
            (d * tune.anim_ease_c as f64 / (t * t * t)) as f32)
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

/// Smoothstep cubic: value = from + d*(3u^2 - 2u^3), the
/// exact complement of the dust shader's handoff fade-out
/// (1 - smoothstep), so panel + particles sum constant.
fn smoothstep_animation(
    dcomp: &DcompDevice,
    from: f32,
    to: f32,
    delay_ms: u32,
    duration_ms: u32,
) -> Option<IDCompositionAnimation> {
    let t = duration_ms as f64 / 1000.0;
    if t <= 0.0 {
        return None;
    }
    let delay = delay_ms as f64 / 1000.0;
    let d = (to - from) as f64;
    unsafe {
        let anim = dcomp.create_animation().ok()?;
        if delay > 0.0 {
            // Hold `from` until the handoff instant.
            anim.AddCubic(0.0, from, 0.0, 0.0, 0.0).ok()?;
        }
        anim.AddCubic(delay, from, 0.0,
            (d * 3.0 / (t * t)) as f32,
            (d * -2.0 / (t * t * t)) as f32).ok()?;
        anim.End(delay + t, to).ok()?;
        Some(anim)
    }
}

fn linear_animation(
    dcomp: &DcompDevice,
    from: f32,
    to: f32,
    duration_ms: u32,
) -> Option<IDCompositionAnimation> {
    let t = duration_ms as f64 / 1000.0;
    if t <= 0.0 {
        return None;
    }
    unsafe {
        let anim = dcomp.create_animation().ok()?;
        // Constant velocity segment (autoscroll): the compositor
        // interpolates at refresh rate between retargets.
        anim.AddCubic(0.0, from, ((to - from) as f64 / t) as f32, 0.0, 0.0).ok()?;
        anim.End(t, to).ok()?;
        Some(anim)
    }
}

/// Linear compositor segment (constant velocity), retargeted
/// each autoscroll tick from the current presentation value.
pub fn animate_linear(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    duration_ms: u32,
    log_path: &std::path::Path,
) {
    animate_inner(dcomp, visual, prop, from, to, duration_ms, log_path, Curve::Linear);
}

/// Smoothstep segment starting after a delay, scheduled at
/// assemble start so the panel fade-in begins exactly when
/// the particle shader starts its handoff fade-out — no
/// 16 ms timer polling error at the crossfade (build-new 30).
/// Holds `from` during the delay.
pub fn animate_smoothstep_delayed(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    delay_ms: u32,
    duration_ms: u32,
    log_path: &std::path::Path,
) {
    animate_inner_delayed(dcomp, visual, prop, from, to, delay_ms, duration_ms, log_path, Curve::Smoothstep);
}

#[derive(Clone, Copy, PartialEq)]
enum Curve { Linear, EaseOut, Smoothstep }

/// Animate one visual property on the compositor thread.
pub fn animate(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    duration_ms: u32,
    log_path: &std::path::Path,
) {
    animate_inner(dcomp, visual, prop, from, to, duration_ms, log_path, Curve::EaseOut);
}

/// build-new 72: same ease-out animation, but NO commit.
/// Several properties (highlight offset + height pieces)
/// are armed first, then the caller commits exactly once,
/// so they start on the same compositor frame.
pub fn animate_deferred(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    duration_ms: u32,
    log_path: &std::path::Path,
) {
    animate_inner_delayed_commit(dcomp, visual, prop, from, to, 0, duration_ms,
        log_path, Curve::EaseOut, false);
}

fn animate_inner(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    duration_ms: u32,
    log_path: &std::path::Path,
    curve: Curve,
) {
    animate_inner_delayed(dcomp, visual, prop, from, to, 0, duration_ms, log_path, curve);
}

fn animate_inner_delayed(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    delay_ms: u32,
    duration_ms: u32,
    log_path: &std::path::Path,
    curve: Curve,
) {
    animate_inner_delayed_commit(dcomp, visual, prop, from, to, delay_ms,
        duration_ms, log_path, curve, true);
}

fn animate_inner_delayed_commit(
    dcomp: &DcompDevice,
    visual: &IDCompositionVisual,
    prop: AnimProp,
    from: f32,
    to: f32,
    delay_ms: u32,
    duration_ms: u32,
    log_path: &std::path::Path,
    curve: Curve,
    commit: bool,
) {
    // Never swallow a failed animation silently: if setting the
    // animation or committing fails, pin the static final value so
    // visual state cannot diverge from logical state (the
    // "ghost menu" failure: closed in logic, still on screen).
    let set_static = |visual: &IDCompositionVisual| unsafe {
        let result = match prop {
            AnimProp::OffsetX => visual.SetOffsetX2(to),
            AnimProp::OffsetY => visual.SetOffsetY2(to),
            AnimProp::Opacity => match visual.cast::<IDCompositionVisual3>() {
                Ok(v2) => v2.SetOpacity2(to),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = result {
            append_log(log_path, &format!("dcomp animate set_static failed: {e}"));
        }
    };
    unsafe {
        match match curve {
            Curve::Linear => linear_animation(dcomp, from, to, duration_ms),
            Curve::EaseOut => ease_out_animation(dcomp, from, to, duration_ms),
            Curve::Smoothstep => smoothstep_animation(dcomp, from, to, delay_ms, duration_ms),
        } {
            Some(anim) => {
                let result = match prop {
                    AnimProp::OffsetX => visual.SetOffsetX(&anim),
                    AnimProp::OffsetY => visual.SetOffsetY(&anim),
                    AnimProp::Opacity => match visual.cast::<IDCompositionVisual3>() {
                        Ok(v2) => v2.SetOpacity(&anim),
                        Err(e) => Err(e),
                    },
                };
                if let Err(e) = result {
                    append_log(log_path, &format!("dcomp animate set failed: {e}"));
                    set_static(visual);
                }
            }
            None => set_static(visual),
        }
        if !commit {
            return;
        }
        if let Err(e) = dcomp.commit() {
            append_log(log_path, &format!("dcomp animate Commit failed: {e}"));
            set_static(visual);
            if let Err(e) = dcomp.commit() {
                append_log(log_path, &format!("dcomp animate retry Commit failed: {e}"));
            }
        }
    }
}

/// Warn/error gate (build-new 12): routine info lines
/// (state changes, geometry, speed ramps) are dropped;
/// only messages that read as a warning or an error are
/// kept. mpv's own log is already msg-level all=warn.
fn is_warn_or_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    [
        "fail", "error", "warn", "unavailable", "mismatch",
        "unreadable", "watchdog", "ignored", "legacy",
        "falling back", "trying", "square clip", "not saving",
        "invalid", "denied", "timeout", "underrun", "missing",
        "cannot", "could not", "no such", "stale", "retry",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Append one line to the portable app log (data/logs/app.log).
/// Warn/error only; a single file past 1 MiB keeps only its
/// newest half so runtime growth stays bounded too.
pub fn append_log(path: &std::path::Path, msg: &str) {
    use std::io::Write;
    if !is_warn_or_error(msg) {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    const CAP: u64 = 1024 * 1024;
    if std::fs::metadata(path).map(|m| m.len() > CAP).unwrap_or(false) {
        if let Ok(bytes) = std::fs::read(path) {
            let keep = &bytes[bytes.len() / 2..];
            let start = keep.iter().position(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
            let _ = std::fs::write(path, &keep[start..]);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let t = START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64();
        let _ = writeln!(f, "[{t:9.3}] {msg}");
    }
}


#[cfg(test)]
mod morph_gpu_tests {
    //! Runs on the Windows CI runner with the WARP software
    //! adapter: real shader compiler, real D2D/D3D calls.
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;

    #[test]
    fn first_morph_frame_reaches_the_back_buffer() {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut device), None, None).expect("WARP device");
            let device = device.unwrap();
            let dxgi: IDXGIDevice = device.cast().unwrap();
            let glass = GlassRenderer::new(&dxgi,
                std::env::temp_dir().join("gv-morph-test.log")).expect("renderer");
            {
                let fx = glass.fx.borrow();
                let fx = fx.as_ref().expect("glass shaders compile");
                assert_eq!(fx.morph_error, None);
            }
            let context = device.GetImmediateContext().unwrap();
            let video_desc = D3D11_TEXTURE2D_DESC {
                Width: 640, Height: 360, MipLevels: 1, ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0, MiscFlags: 0,
            };
            let mut video = None;
            device.CreateTexture2D(&video_desc, None, Some(&mut video)).unwrap();
            let video = video.unwrap();
            let mut video_rtv = None;
            device.CreateRenderTargetView(&video, None, Some(&mut video_rtv)).unwrap();
            context.ClearRenderTargetView(&video_rtv.unwrap(), &[0.2, 0.4, 0.6, 1.0]);
            assert!(glass.capture_backdrop(&video, 640, 360, 1.0), "backdrop");

            let factory: IDXGIFactory2 = dxgi.GetAdapter().unwrap().GetParent().unwrap();
            let chain = factory.CreateSwapChainForComposition(&device, &DXGI_SWAP_CHAIN_DESC1 {
                Width: 320, Height: 240,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            }, None).expect("composition swap chain");

            let content = glass.blank_content().expect("content");
            let icon = glass.blank_content().expect("icon");
            let params = MorphParams {
                pop_box: [60.0, 40.0, 200.0, 160.0],
                src_box: [250.0, 190.0, 40.0, 40.0],
                radii_field: [28.0, 20.0, 20.0, 10.0],
                content_look: [0.5, 2.0, 1.0, 1.0],
                content_size: [200.0, 160.0, 2.0, 2.0],
                fade: [1.0, 1.0, 0.0, 0.0],
                knobs: {
                    let mut k = [[0.0; 4]; 12];
                    k[0] = [100.0, 80.0, 13.0, 0.0];
                    k
                },
                mtune: crate::tuning::get().morph_uniform(),
                hover_box: [0.0; 4],
                hover_look: [0.0; 4],
            };
            // Draw, then again, as the tick loop does.
            for _ in 0..3 {
                glass.draw_morph(&chain, Rect::new(10.0, 10.0, 320.0, 240.0),
                    &content, &icon, &params, 1.0, 0.0).expect("morph frame");
            }
            // build-new 45: PSPage compiles and renders too
            // (old/new content layers + a knob per page).
            let page_params = MorphParams {
                pop_box: [1.0, 1.0, 318.0, 238.0],
                src_box: [0.0; 4],
                radii_field: [28.0, 0.0, 0.0, 0.0],
                content_look: [0.5, 1.0, 4.0, 0.0],
                content_size: [320.0, 240.0, 320.0, 240.0],
                fade: [1.0, 2.0, 320.0, 0.0],
                knobs: {
                    let mut k = [[0.0; 4]; 12];
                    k[0] = [80.0, 120.0, 13.0, 0.0];
                    k[1] = [240.0, 120.0, 13.0, 1.0];
                    k
                },
                mtune: crate::tuning::get().morph_uniform(),
                hover_box: [0.0; 4],
                hover_look: [0.0; 4],
            };
            glass.draw_morph_inner(&chain, Rect::new(10.0, 10.0, 320.0, 240.0),
                &content, &icon, &page_params, 1.0, 0.0, true)
                .expect("page frame");

            let back: ID3D11Texture2D = chain.GetBuffer(0).unwrap();
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            back.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap();
            let staging = staging.unwrap();
            context.CopyResource(&staging, &back);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let alpha = |x: usize, y: usize| {
                *(map.pData as *const u8).add(y * map.RowPitch as usize + x * 4 + 3)
            };
            let (inside, outside) = (alpha(160, 120), alpha(5, 5));
            context.Unmap(&staging, 0);
            assert_eq!((inside, outside), (255, 0), "glass inside, clear outside");
        }
    }
}
