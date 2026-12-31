//! Native Win32 window + D3D11 device + DirectComposition visual tree,
//! plus stage-2 playback controls (minimal playable prototype).
//!
//! Controls (liquid-glass UI comes later; this stage proves playback):
//! - Drag & drop a file, command-line file, or Ctrl+O / O file dialog
//! - Space / K / left click on video: pause toggle;
//!   middle click on video: magnifier toggle (build-new 16)
//!   (immediate; a double click undoes the first toggle and goes
//!   fullscreen, so playback state never flips twice)
//! - Right click on video: glass context menu (modal: while open
//!   only menu items respond; a left tap outside exits it, Esc too)
//! - Settings (S / gear / menu) and the F5 stats overlay are the
//!   same kind of independent popup window as the menu (own HWND
//!   + SetCapture, synchronous hide, click-outside/Esc closes);
//!   the three popups are mutually exclusive. As in-window DComp
//!   panels they ghosted (logic closed, pixels stayed, clicks
//!   dead) — the popup HWND makes that impossible.
//! - Right arrow: short press seek forward, hold (>=400ms)
//!   hold-speed until release; left arrow seek back
//! - Up/down + mouse wheel: volume, M: mute
//! - F / double click: fullscreen, Esc: leave fullscreen
//! - F5: playback-data overlay (fps/codec/bitrate/hwdec/drops…),
//!   click-through, Esc also closes it
//! - Borderless window (WS_OVERLAPPEDWINDOW + WM_NCCALCSIZE): glass
//!   window buttons top-right, drag from the top 20% band to move
//!   the window (dragging below it does nothing), double-click the
//!   top strip to maximize/restore, edges resize
//! - Title shows file + position; feedback is the glass UI only
//!   (mpv OSD disabled: osd-level=0, osd-bar=no; subtitles unaffected)

use crate::favorites::{same_path, FavoritesStore};
use crate::gesture::{self, Button, Gesture, Press};
use crate::glass::{self, AnimProp, DcompDevice, GlassRenderer, Panel, ThumbPixels, UiSnapshot};
use crate::thumbs::ThumbWorker;
use crate::glass_shader::{MorphParams, SharedTexture};
use crate::morph::{Motion as MorphMotion, PageMotion};
use crate::ui::{self, Hit, Layout, PlaylistItem};
use crate::mpv_ffi::*;
use crate::paths::PortablePaths;
use crate::settings::{PlaybackMode, PopupAnimMode, Settings};
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{IDCompositionRectangleClip, IDCompositionTarget, IDCompositionVisual, IDCompositionVisual3};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE, DXGI_USAGE_RENDER_TARGET_OUTPUT, DXGI_USAGE_SHADER_INPUT,
};
use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmFlush};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplaySettingsW, GetMonitorInfoW, GetStockObject, MonitorFromRect,
    MonitorFromWindow, ScreenToClient, UpdateWindow, ValidateRect, BLACK_BRUSH, DEVMODEW,
    ENUM_CURRENT_SETTINGS, HBRUSH, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::Ime::{
    ImmAssociateContext, ImmGetCompositionStringW, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
    CANDIDATEFORM, COMPOSITIONFORM, CFS_CANDIDATEPOS, CFS_POINT,
    GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, ISC_SHOWUICANDIDATEWINDOW,
    ISC_SHOWUICOMPOSITIONWINDOW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetDoubleClickTime, GetFocus, GetKeyState, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_DOWN, VK_ESCAPE,
    VK_D, VK_F, VK_F5, VK_F6, VK_K, VK_L, VK_LEFT, VK_M, VK_O, VK_PROCESSKEY, VK_RIGHT, VK_S, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog, HDROP,
    FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Build identifier injected by CI (GV_BUILD_ID=<commit sha>);
/// local builds show "dev". Shown in the F5 overlay first row and
/// the window title so the user can tell builds apart at a glance.
pub const BUILD_ID: &str = match option_env!("GV_BUILD_ID") {
    Some(id) => id,
    None => "dev",
};

#[path = "app_native.rs"]
mod app_native;
#[path = "app_morph.rs"]
mod app_morph;
#[path = "app_folders.rs"]
mod app_folders;
const WM_MPV_FRAME: u32 = WM_APP + 1;
const WM_MPV_EVENT: u32 = WM_APP + 2;
const WM_THUMB_READY: u32 = WM_APP + 3;
/// build-new 45: settings page spring tick (WM_APP + 4 is morph).
const WM_PAGE_TICK: u32 = WM_APP + 5;
/// build-new 49: star/gear Apple pop tick, same DwmFlush
/// compositor clock as morph/page (240 Hz), not WM_TIMER.
const WM_FLOAT_TICK: u32 = WM_APP + 6;
/// build-new 61: sidebar drag frame tick (DwmFlush coalescing).
const WM_SIDEBAR_TICK: u32 = WM_APP + 7;
/// build-new 63: sidebar favorites/folder page spring tick.
const WM_SIDEBAR_PAGE_TICK: u32 = WM_APP + 8;
/// build-new 65: spring tick for 64's small animations
/// (magnifier/thumb/sort/highlight/icon/press/favorite),
/// DwmFlush 240 Hz like morph/page/float, not WM_TIMER.
const WM_SPRING_TICK: u32 = WM_APP + 9;
const WM_SETTINGS_SCROLL_TICK: u32 = WM_APP + 10;
const TIMER_KEY_HOLD: usize = 2;
const TIMER_TITLE: usize = 3;
const TIMER_UI: usize = 4;
const TIMER_HIDE_UI: usize = 5;
const TIMER_ANIM: usize = 6; // 16ms: autoscroll + star transition
const TIMER_HOVER: usize = 90;
const TIMER_SPEED_RAMP: usize = 8; // 8ms hold-speed ramp steps
const TIMER_POPUP_EXIT: usize = 9; // build-new 18: finish popup exit animation
const TIMER_CURSOR_HIDE: usize = 10; // build-new 22: eye-mode 0.5s idle cursor hide
/// Hover fade durations in seconds.
const HOVER_IN: f32 = 0.18;
/// Backdrop capture follows rendered frames (12 ms cap, as in
/// build-new 7): uniform per-frame cost paces smoothly, while
/// a 40 ms cap made periodic frame-time spikes (build-new 8).
const BACKDROP_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(12);
/// build-new 29: dust assemble handoff crossfade. The real
/// panel fades in over the last 120 ms with the SAME
/// smoothstep curve the particle overlay fades out with
/// (dust.hlsl), so panel + particle opacity sums to a
/// constant instead of bumping then dipping (the build-new
/// 28 residual handoff flicker: smoothstep vs linear).
// build-new 104: handoff ms in tuning.json (dust_handoff_ms).
const HOVER_OUT: f32 = 0.25;
/// Not exported by the windows crate bindings used here.
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy)]
struct SpeedRamp { from: f64, to: f64, step: u32 }
// build-new 103: ramp steps/step-ms live in tuning.json.

#[derive(Clone, Copy, PartialEq)]
enum DragMode { None, Progress, Volume, SidebarResize, SidebarScroll, FavoriteBtn, SettingsBtn }

/// Sidebar middle-click autoscroll (QuickView style): anchor
/// fixed at press point, pointer distance drives velocity.
#[derive(Clone, Copy)]
struct Autoscroll {
    anchor_x: f32, anchor_y: f32, cur_y: f32, last: Instant,
    /// Smoothed velocity (px/s) + integrated scroll position:
    /// timer only updates these; presentation is a DComp linear
    /// segment retargeted per tick (compositor interpolates at
    /// refresh rate, zero D2D redraw while scrolling).
    vel: f32, pos: f32, last_frame: Instant,
}

/// In-flight DComp animation, tracked so interruption resumes from
/// the current presentation value instead of jumping.
struct FloatPop { motion: MorphMotion, last: Instant }

/// build-new 45: settings page-to-page Apple spring. Both
/// pages' content layers (no glass) are captured once; every
/// compositor frame PSPage slides them inside the stationary
/// glass panel. Logical page flips at click time, so hit
/// testing already targets the destination and a back tap
/// mid-flight reverses from the current position/speed.
struct PageAnim {
    /// Host popup (Settings pages, or Menu items<->favorites).
    kind: PopupKind,
    from: u8,
    to: u8,
    /// +1 entering a sub-page, -1 returning.
    dir: f32,
    motion: PageMotion,
    old: SharedTexture,
    new: SharedTexture,
    /// Knob circles, w = page (0 old, 1 new).
    knobs: Vec<[f32; 4]>,
    rect: ui::Rect,
    /// build-new 112: in-shader hover row (destination page),
    /// refreshed per tick from the physical cursor.
    hover_box: [f32; 4],
    hover_look: [f32; 4],
    last: Instant,
    running: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
}
/// build-new 115: sidebar favorites/folder pages are two
/// long-lived real layer trees over one stationary backdrop.
/// No page screenshots, no merged/PSPage handoff: the spring
/// only moves/fades the two page roots inside a stationary
/// rounded clip, and settling merely pins offsets/opacity, so
/// there is no layer-ownership swap left to flash.
struct SidebarPageAnim {
    to: bool,
    motion: PageMotion,
    /// build-new 118: physical endpoint poses (folder,
    /// favorites) for the side-by-side slide; reversal retraces the
    /// same interpolation by flipping the spring target.
    from_pose: crate::morph::SidebarPose,
    to_pose: crate::morph::SidebarPose,
    /// Endpoint-pair direction fixed at slide start;
    /// reversal retraces it (a.to flips, this does not).
    enter_favorites: bool,
    last: Instant,
    running: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
}

/// One sidebar page's logical state. The active page lives in
/// the App fields (existing code paths); the inactive page is
/// parked here and swapped in whole on a Saved toggle, so
/// list/scroll/current-row state can never bleed across pages.
#[derive(Default)]
struct SidebarPageState {
    favorites_mode: bool,
    live_mode: bool,
    playlist: Vec<ui::PlaylistItem>,
    current_index: Option<usize>,
    gap_index: Option<usize>,
    row_heights: Vec<f32>,
    scroll: f32,
    scroll_display: f32,
    scroll_base: f32,
    scroll_anim: Option<AnimState>,
    layout_pending: bool,
    scroll_settle_at: Option<Instant>,
    scroll_dir: f32,
    scroll_grab_offset: f32,
    thumb_window_key: Option<(usize, usize, usize)>,
    /// Data identity (folder path / favorites name / m3u path):
    /// same identity keeps the scroll anchor across a refresh,
    /// a new identity re-centres on the current file.
    identity: String,
    initialized: bool,
}

/// One sidebar page's layer tree: root visual (offset/opacity
/// animated) holding content (+thumb covers, sort rows,
/// highlight), frame/header and the scroll knob. The inactive
/// page is parked here; the active page's pieces live in the
/// App fields and are swapped with these on a Saved toggle.
#[derive(Default)]
struct SidebarPageLayers {
    root: Option<IDCompositionVisual>,
    frame: Option<Panel>,
    content: Option<Panel>,
    knob: std::cell::RefCell<Option<Panel>>,
    covers: std::cell::RefCell<Vec<(Panel, Option<(PathBuf, Instant)>)>>,
    rows: std::cell::RefCell<Vec<Panel>>,
    rows_busy: std::cell::Cell<bool>,
    highlight: std::cell::RefCell<Option<Panel>>,
    highlight_parts: std::cell::RefCell<Vec<Panel>>,
    highlight_geom: std::cell::Cell<Option<(f32, f32)>>,
    highlight_style: std::cell::Cell<Option<(f32, f32)>>,
    highlight_hold: std::cell::Cell<bool>,
    highlight_move: std::cell::Cell<Option<HighlightMove>>,
}
#[derive(Clone, Copy)]
struct AnimState { started: Instant, from: f32, to: f32, duration_ms: u32, linear: bool }
impl AnimState {
    fn current(&self) -> f32 {
        if self.linear {
            let u = (self.started.elapsed().as_secs_f32()
                / (self.duration_ms as f32 / 1000.0)).clamp(0.0, 1.0);
            self.from + (self.to - self.from) * u
        } else {
            glass::ease_out_value(self.from, self.to, self.started.elapsed().as_secs_f32(), self.duration_ms as f32 / 1000.0)
        }
    }
    fn active(&self) -> bool {
        self.started.elapsed().as_millis() < self.duration_ms as u128
    }
}

#[derive(Clone, Copy)]
struct PressState {
    button: Button,
    started: Instant,
    x: i32,
    y: i32,
    /// Press started on the top title strip: drag moves the window,
    /// a plain click does nothing (no pause toggle).
    suppress_click: bool,
    /// Press started in the top 20% band: dragging moves the
    /// window. Below the band a drag does nothing (user spec).
    drag_window: bool,
}

/// The three modal popups. All share one implementation
/// (ensure_popup/show_popup/close_popup + popup_wnd_proc):
/// a top-level layered WS_POPUP with its own DComp target,
/// SetCapture+SetFocus while open; menu/settings animate
/// out click-through (build-new 18), stats hides at once.
/// Settings/F5 used to be panels in the main
/// window's visual tree and ghosted exactly like the old
/// menu did; as popup HWNDs visual and logical state are
/// the same thing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PopupKind { Menu, Settings, Stats, Tuning }

/// build-new 51: whose capture a pointer-drag cleanup may
/// release. Build-new 50 released ANY of our windows'
/// capture, so a delayed popup-exit cleanup stole the
/// capture of a popup opened in the meantime (menu ->
/// settings self-closed ~280ms later) and could cancel a
/// fresh main-window drag. Cleanup now names its owner:
/// Main = main-window drag, Popup(kind) = that popup,
/// All = hard dismiss (everything closes anyway).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CaptureOwner { Main, Popup(PopupKind), All }

impl PopupKind {
    fn index(self) -> usize {
        match self {
            PopupKind::Menu => 0,
            PopupKind::Settings => 1,
            PopupKind::Stats => 2,
            PopupKind::Tuning => 3,
        }
    }
    fn name(self) -> &'static str {
        match self {
            PopupKind::Menu => "menu",
            PopupKind::Settings => "settings",
            PopupKind::Stats => "stats",
            PopupKind::Tuning => "tuning",
        }
    }
}

/// build-new 27: surface feeding the live shared texture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DustSurface { Menu, Settings, Tuning, Float(usize), FloatPair }

struct DustLive {
    surface: DustSurface,
    rect: ui::Rect,
    until: Instant,
    last: Instant,
}

/// build-new 18: in-flight popup enter/exit animation, tracked
/// per kind so an exit can be interrupted by reopening the same
/// popup (resume from the current presentation value instead of
/// snapping) and so the watchdog can tell a legitimately fading
/// popup from a ghost. Menu/settings only; stats stays instant.
#[derive(Clone, Copy)]
struct PopupAnim {
    exiting: bool,
    /// build-new 23: dust assemble in flight; panel is shown
    /// invisible (input captured, clicks swallowed) while the
    /// particle overlay plays, then revealed at the deadline.
    assembling: bool,
    started: Instant,
    duration_ms: u32,
    from_offset_y: f32,
    from_opacity: f32,
    to_offset_y: f32,
    to_opacity: f32,
}

impl PopupAnim {
    fn current(&self) -> (f32, f32) {
        let e = self.started.elapsed().as_secs_f32();
        let d = self.duration_ms as f32 / 1000.0;
        (
            glass::ease_out_value(self.from_offset_y, self.to_offset_y, e, d),
            glass::ease_out_value(self.from_opacity, self.to_opacity, e, d),
        )
    }
    fn deadline(&self) -> Instant {
        self.started + std::time::Duration::from_millis(self.duration_ms as u64)
    }
}

/// build-new 108: one hover-glass block state shared by menu
/// rows, menu favorites page, settings and its sub-pages.
#[derive(Clone, Copy)]
struct HoverGlass {
    kind: PopupKind,
    row: Option<usize>,
    from: ui::Rect,
    to: ui::Rect,
    started: Instant,
    a_from: f32,
    a_to: f32,
}

struct PopupWindow {
    hwnd: HWND,
    _target: IDCompositionTarget,
    _root: IDCompositionVisual,
    panel: Panel,
    /// build-new 99 (settings only): overscan row layer and
    /// scrollbar thumb, children of `panel` so popup
    /// offset/opacity animations carry them along. RefCell:
    /// resized from &self redraws, like the sidebar knob.
    content: std::cell::RefCell<Option<Panel>>,
    /// build-new 106: live slider-knob layer above the rows
    /// (below the thumb), redrawn per scroll frame so knob
    /// refraction resamples instead of riding frozen.
    knobs: std::cell::RefCell<Option<Panel>>,
    scroll_thumb: std::cell::RefCell<Option<Panel>>,
    /// build-new 108: hover glass layer between base and
    /// content (menu + settings), row-sized, moved by offset.
    hover: std::cell::RefCell<Option<Panel>>,
}

/// build-new 77: observed-property cache. Hot properties are
/// subscribed once (mpv_observe_property) and read from here;
/// the UI thread never blocks on the mpv core lock during
/// load/seek/animation. Cold stats properties stay sync.
#[derive(Default)]
struct PropCache {
    doubles: std::collections::HashMap<&'static str, f64>,
    flags: std::collections::HashMap<&'static str, bool>,
    strings: std::collections::HashMap<&'static str, String>,
    /// Last time-pos notification (value, received-at) for
    /// local-clock extrapolation between notifications.
    pos_at: Option<(f64, Instant)>,
}

const HOT_DOUBLES: &[&str] = &["time-pos", "duration", "speed", "volume", "demuxer-cache-duration"];
const HOT_FLAGS: &[&str] = &["pause", "seeking", "eof-reached", "mute", "paused-for-cache"];
const HOT_STRINGS: &[&str] = &["demuxer-cache-state"];

struct App {
    paths: PortablePaths,
    settings: Settings,
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    dcomp_device: DcompDevice,
    _dcomp_target: IDCompositionTarget,
    root_visual: IDCompositionVisual,
    _video_visual: IDCompositionVisual,
    glass: Option<GlassRenderer>,
    panel_control: Option<Panel>,
    panel_sidebar: Option<Panel>,
    /// Sidebar rows in an overscan content layer under a
    /// clipping parent: scroll animates the child offset on
    /// the compositor, redraws only on rebase/thumb arrival.
    panel_sidebar_content: Option<Panel>,
    /// Scrollbar knob (RefCell: resized from &self redraws).
    panel_scroll_knob: std::cell::RefCell<Option<Panel>>,
    /// Sidebar glass backdrop (blur+tint) BELOW the content
    /// layer; mirrors the sidebar frame's offset/opacity.
    panel_sidebar_backdrop: Option<Panel>,
    /// build-new 60: single merged sidebar panel used ONLY
    /// while drag-resizing (backdrop+content+frame+knob in
    /// one Present, true-width realtime layout). Hidden in
    /// normal state; trio keeps compositor scrolling.
    panel_sidebar_merged: Option<Panel>,
    /// Single parent visual for backdrop+content+frame: one
    /// offset/opacity animation moves all three, so their
    /// geometry can never diverge into a double layer (#28).
    sidebar_root: Option<IDCompositionVisual>,
    /// build-new 115: stationary rounded clip both real pages
    /// slide inside; the clip never moves with a page.
    _sidebar_pages_clip: Option<IDCompositionVisual>,
    sidebar_pages_clip_obj: Option<IDCompositionRectangleClip>,
    /// build-new 115: active page root + parked inactive page.
    sidebar_page_root: Option<IDCompositionVisual>,
    inactive_sidebar_page: SidebarPageLayers,
    inactive_sidebar_state: SidebarPageState,
    sidebar_page_identity: String,
    sidebar_page_initialized: bool,
    /// Sidebar-resize drag state: (panel width at drag
    /// start, settings width at drag start). While Some,
    /// the merged panel renders realtime at the true width
    /// (build-new 60); release settles, cancel reverts.
    sidebar_drag_base: Option<(f32, u32)>,
    /// build-new 61: latest drag width awaiting the next
    /// DwmFlush frame; mouse moves only record, tick renders.
    sidebar_drag_pending: Option<u32>,
    /// build-new 66: true while drag settle/cancel relayouts
    /// the hidden trio; merged stays the visible owner until
    /// the atomic flip, so no commit can show both.
    sidebar_settling: bool,
    /// build-new 67: merged panel is actually on screen
    /// (drag preview or page slide). Ownership follows
    /// pixels, not the armed drag state: button-down arms
    /// sidebar_drag_base before the first preview shows
    /// merged, and guards keyed on the armed state alone
    /// left the visible trio stale / let mixed frames out.
    sidebar_merged_shown: bool,
    sidebar_tick: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    /// Live rewind window tracking (build-new 61).
    live_start_pos: std::cell::Cell<Option<f64>>,
    live_edge_pos: std::cell::Cell<f64>,
    live_started_at: std::cell::Cell<Option<Instant>>,
    /// Last backdrop capture instant (throttle ~25Hz).
    last_backdrop_capture: Option<Instant>,
    /// Magnifier lens panel (build-new 16), created FIRST so
    /// every glass UI panel stays above it; follows the mouse.
    panel_magnifier: Option<Panel>,
    magnifier_enabled: bool,
    /// build-new 64: magnifier fade/scale (started, opening).
    magnifier_anim: Option<(Instant, bool, f32)>,
    spring_tick: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    magnifier_closing: bool,
    magnifier_rect: ui::Rect,
    last_magnifier_draw: Option<Instant>,
    panel_capsule: Option<Panel>,
    panel_favorite: Option<Panel>,
    panel_settings_btn: Option<Panel>,
    panel_window: Option<Panel>,
    /// Single parent visual for the window-button pill (same
    /// fix as sidebar_root): the panel lives at local (0,0)
    /// under this root and ONLY the root carries offset/opacity,
    /// so pill geometry has one source and cannot split into
    /// the offset double frame seen in build #29.
    window_root: Option<IDCompositionVisual>,
    /// DXGI factory kept for creating the menu popup's swap chain.
    factory: IDXGIFactory2,
    /// Context menu: a SEPARATE top-level layered popup window
    /// (own HWND + own DComp target + SetCapture), not a panel in
    /// the main window's visual tree. Created lazily on first
    /// open, reused after. `menu_rect` (client coords, for
    /// positioning only) is Some exactly while the popup is
    /// open: close clears it first, then the HWND fades out
    /// click-through under timer+watchdog (no ghost menu).
    menu_popup: Option<PopupWindow>,
    menu_rect: Option<ui::Rect>,
    /// Settings popup (same infrastructure as the menu);
    /// `settings_open` is true exactly while it is shown.
    settings_popup: Option<PopupWindow>,
    /// build-new 38: dynamic settings rect anchored at gear.
    settings_rect: Option<ui::Rect>,
    /// F5 stats popup; `stats_open` likewise.
    stats_popup: Option<PopupWindow>,
    /// build-new 105: F6 tuning panel popup + state. Same
    /// layered-scroll recipe as settings (content overscan
    /// layer + DComp OffsetY), independent scroll state.
    tuning_popup: Option<PopupWindow>,
    tuning_rect: Option<ui::Rect>,
    tuning_open: bool,
    tuning_scroll: f32,
    tuning_scroll_anim: Option<AnimState>,
    tuning_scroll_tick: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    tuning_scroll_base: std::cell::Cell<f32>,
    tuning_drag: Option<usize>,
    tuning_hover: Option<usize>,
    /// build-new 106: last slider-row press (row, when, x, y)
    /// for manual double-click detection (the popup class has
    /// no CS_DBLCLKS): a second press on the same row inside
    /// the OS double-click time/distance resets that one
    /// parameter instead of starting a drag.
    tuning_last_click: Option<(usize, Instant, i32, i32)>,
    /// Reentrancy guard: hiding a popup fires capture/focus
    /// messages that would otherwise re-enter its close path.
    closing_popup: Option<PopupKind>,
    /// build-new 18: per-kind enter/exit animation state.
    popup_anims: [Option<PopupAnim>; 4],
    /// Physical/logical pixel ratio (dpi / 96), per-monitor aware V2.
    /// Effective UI scale (DPI x window-size factor, ui::ui_scale).
    scale: f32,
    /// Raw DPI scale; `scale` is derived from it + client size.
    dpi_scale: f32,
    /// Sidebar enabled (settings.sidebar_visible) but only
    /// REVEALED while the pointer is at the right edge / inside
    /// it. Disabled = never reveals (user spec build #24).
    sidebar_revealed: bool,
    /// Window bar independently revealed in control auto-hide
    /// mode (build-new 13, same model as the sidebar): pointer
    /// in the top-right apron pops the window buttons out
    /// without waking the control bar.
    window_revealed: bool,
    /// build-new 24: floating star / gear independently
    /// revealed in eye mode (same model as window bar).
    favorite_revealed: bool,
    settings_btn_revealed: bool,
    /// Dust assemble deadlines for the floating buttons
    /// (panel invisible until particles land).
    float_dust_until: [Option<Instant>; 2],
    /// build-new 37 Apple elastic pop per float button.
    float_pop: [Option<FloatPop>; 2],
    /// build-new 49: DwmFlush tick thread (running, pending)
    /// driving float_pop; None when no pop is in flight.
    float_tick: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    toggle_anim_until: Option<Instant>,
    dust_live: Option<DustLive>,
    /// build-new 34 hosted dust visual in the main tree +
    /// removal deadline. Particles render on their own
    /// device into a chain mounted here, sharing the main
    /// composition clock with the panels (handoff flash).
    dust_host: Option<(IDCompositionVisual, Instant)>,
    /// Apple mode stand-in layer while a popup morphs.
    morph: Option<app_morph::MorphRun>,
    /// build-new 45: settings page transition in flight.
    page_anim: Option<PageAnim>,
    /// build-new 63: sidebar page transition in flight.
    sidebar_page_anim: Option<SidebarPageAnim>,
    /// Right-click point the menu grows out of.
    menu_anchor: (f32, f32),
    /// build-new 107: menu page (0 items, 1 favorites folders
    /// hosted from settings page 3) + its wheel scroll.
    menu_page: u8,
    menu_fav_scroll: f32,
    /// build-new 108: hover glass block (all popups share).
    hover_glass: Option<HoverGlass>,
    /// build-new 112: same block state for the in-shader hover
    /// (morph overlay + page slide), lerped on the CPU per tick.
    shader_hover: Option<HoverGlass>,
    /// After enabling via Tab/button the sidebar reveals as
    /// feedback; grace period stops the next mouse move
    /// (pointer still at the button / screen center) from
    /// retracting it before the user can reach it. Cleared
    /// once the pointer enters the sidebar.
    sidebar_grace_until: Option<Instant>,
    /// One-shot favorites exception (build-new 15): sidebar
    /// switch off, but control-bar favorites popped it out.
    /// Cleared on retract so the right edge stays dead.
    sidebar_temp_reveal: bool,
    /// Dragging the glass-opacity slider in settings popup.
    /// Settings slider row being dragged.
    slider_drag: Option<usize>,
    /// Middle-click numeric edit in settings:
    /// (page,row,text,select-all). Select-all = the current
    /// value is highlighted; first keystroke replaces it.
    settings_edit: Option<(u8, usize, String, bool)>,
    /// Last pointer position (client px), for auto-hide mode
    /// bottom-zone decisions on toggle.
    last_mouse: (i32, i32),
    /// When the current hover target was entered (fade-in).
    hover_since: Instant,
    /// Target being faded out, and its level when left.
    prev_hover: Hit,
    prev_level: f32,
    /// Level the current target started from.
    hover_from: f32,
    settings_page: u8,
    /// Cursor currently hidden with the auto-hidden UI.
    cursor_hidden: bool,
    layout: Layout,
    playlist: Vec<PlaylistItem>,
    /// In-memory folder scan cache (build-new 14): (dir, dir
    /// mtime, items). Switching videos in the same folder
    /// reuses it instead of re-statting 1000+ files on the HDD;
    /// a changed dir mtime (add/remove/rename) rescans. Never
    /// written to disk.
    folder_cache: Option<(PathBuf, Option<std::time::SystemTime>, Vec<PlaylistItem>)>,
    current_index: Option<usize>,
    /// Scroll target (wheel/autoscroll/drag destination).
    sidebar_scroll: f32,
    /// Scroll value currently presented (animation in flight).
    sidebar_scroll_display: f32,
    /// Scroll offset the content buffer was drawn for.
    sidebar_scroll_base: f32,
    sidebar_scroll_anim: Option<AnimState>,
    /// Build-new 7 scroll freeze: thumbnail aspects arriving
    /// while scrolling are cached but row-height relayout is
    /// deferred until settle, so drain never clears the DComp
    /// scroll animation or shifts the layout mid-flight.
    sidebar_layout_pending: bool,
    sidebar_scroll_settle_at: Option<Instant>,
    /// Last scroll direction (+1 down / -1 up) for directional
    /// thumbnail prefetch.
    sidebar_scroll_dir: f32,
    /// Pointer offset inside the scrollbar thumb while dragging it
    /// (grab point respected: thumb never snaps to pointer center
    /// unless the track itself was pressed).
    sidebar_scroll_grab_offset: f32,
    hover: Hit,
    pressed_hit: Hit,
    ui_visible: bool,
    /// build-new 116: true only while a sidebar-origin action
    /// (row click load, Saved, search, sort, pin, close) is
    /// executing synchronously. In eye mode it suppresses the
    /// suite wake those paths used to trigger via load_file /
    /// toggle_sidebar; drag-drop, keyboard and startup loads
    /// never set it and keep waking as before.
    sidebar_action: bool,
    settings_open: bool,
    /// F5 playback-data overlay (click-through, stays up while
    /// the rest of the UI auto-hides).
    stats_open: bool,
    stats_lines: Vec<(String, String)>,
    stats_refreshed: Option<Instant>,
    /// Frames presented so far, and the last once-a-second
    /// sample (time, presents, drops) with the rates from it.
    presents: u64,
    stats_mark: Option<(Instant, u64, i64)>,
    stats_rates: Option<(f64, f64)>,
    drag_mode: DragMode,
    speed: f64,
    /// User-chosen base speed (menu/control cycle). Hold-speed
    /// restores THIS, never the current speed: if a previous
    /// hold ever stuck, capturing self.speed at engage would
    /// make restore == hold speed and the bug self-perpetuating
    /// (build #16 still stuck after keyup+watchdog fixes).
    base_speed: f64,
    /// framedrop mode last sent to mpv; set_speed only sends
    /// the command when the mode actually changes (flipping it
    /// mid-GOP on every speed change stuttered).
    framedrop_mode: &'static str,
    /// Active hold-speed ramp: 12 steps x 8 ms (build-new 10).
    speed_ramp: Option<SpeedRamp>,
    /// Actual-rate measurement sample (wall instant, time-pos,
    /// frame-drop-count) for the once-a-second rate log that
    /// proves whether real playback rate matches the speed
    /// property (build #18: property restored to 1.00 yet the
    /// user still saw fast-forward).
    rate_sample: Option<(Instant, f64, i64)>,
    /// Last set_speed instant; rate log stays verbose for 10s
    /// after any speed change (hold engage/release window).
    last_speed_change: Option<Instant>,
    /// Progress-bar drag preview position (seconds). While
    /// dragging, only the bar/time label move; the exact seek
    /// fires once on release (HDD: per-mousemove exact seeks
    /// thrashed the head). None when not dragging.
    seek_preview: Option<f64>,
    /// build-new 48: after a progress-bar seek fires on release,
    /// mpv settles asynchronously; until it does, time-pos still
    /// reports the OLD position and the bar visibly bounced back
    /// (scraped/fragmented MP4s with sparse keyframes settle in
    /// hundreds of ms, worst on large jumps). Hold the target
    /// (target, position-at-release, fired-at) for display until
    /// mpv confirms. Cell because snapshot() is &self.
    pending_seek: std::cell::Cell<Option<(f64, f64, Instant)>>,
    /// mpv property names whose read error was already logged
    /// for the F5 overlay (first failure only, no log flood).
    stats_rc_logged: std::cell::RefCell<std::collections::HashSet<&'static str>>,
    /// build-new 77: observed property cache + async command
    /// reply bookkeeping (userdata -> command text for error logs).
    prop_cache: std::cell::RefCell<PropCache>,
    cmd_pending: std::cell::RefCell<std::collections::HashMap<u64, String>>,
    /// build-new 80: AMF toggle reply ids -> optimistic target.
    /// The vf command is async; calibrating from a vf readback
    /// in the same instant read the OLD chain and overwrote
    /// the toggle back (menu looked broken, state inverted).
    amf_pending: std::cell::RefCell<std::collections::HashMap<u64, bool>>,
    /// build-new 88: AMF auto-disable reason for the current
    /// file (>1080p pixels or container fps >= 50), only
    /// checked while the user switch is on. User switch
    /// (settings) and actual mount are separate layers:
    /// mounted = user on && auto-disable reason is None.
    amf_auto_disabled: Option<String>,
    amf_mounted: bool,
    /// build-new 80: optimistic track selection (kind -> id)
    /// so rapid cycle clicks advance instead of re-reading the
    /// not-yet-applied selected flag.
    track_pending: std::cell::RefCell<std::collections::HashMap<&'static str, i64>>,
    sidebar_anim: Option<AnimState>,
    settle_at: Option<Instant>,
    logged_no_glass: std::cell::Cell<bool>,
    control_anim: Option<AnimState>,
    mpv: Option<MpvPlayer>,
    width: u32,
    height: u32,
    current_file: Option<PathBuf>,
    press: Option<PressState>,
    /// Last completed left click on video (for double-click
    /// detection; the pause toggle already fired immediately).
    last_left_click: Option<(Instant, i32, i32)>,
    /// Right-arrow key state for short-press seek vs hold-speed.
    right_key: Option<RightKeyState>,
    /// In-memory sidebar thumbnails (never written to disk).
    thumbs: std::collections::HashMap<PathBuf, std::sync::Arc<ThumbPixels>>,
    /// Video aspect ratios (w/h) by path. Kept apart from the
    /// pixel LRU: evicting pixels must not reset a row to the
    /// 16:9 placeholder height (layout jump). Memory only.
    thumb_aspects: std::collections::HashMap<PathBuf, f32>,
    /// Variable sidebar row heights (physical px) at native
    /// thumbnail aspect; single source for draw/hit/scroll.
    sidebar_row_heights: Vec<f32>,
    /// LRU order (oldest first) + total pixel bytes for the
    /// bounded in-memory thumbnail cache.
    thumb_order: std::collections::VecDeque<PathBuf>,
    thumb_bytes: usize,
    /// build-new 64 animation state.
    /// Thumbnails that arrived and still need their fade-in.
    thumb_fade: std::cell::RefCell<std::collections::HashSet<PathBuf>>,
    native: app_native::NativeLayers,
    panel_highlight: std::cell::RefCell<Option<Panel>>,
    /// build-new 72: top cap / stretchy middle / bottom cap
    /// child layers of the highlight root. Height morphs by
    /// compositor scale+offset, never ResizeBuffers.
    highlight_parts: std::cell::RefCell<Vec<Panel>>,
    /// (width, cap height) the parts were last drawn at.
    highlight_geom: std::cell::Cell<Option<(f32, f32)>>,
    /// build-new 107: (hl_fill, hl_stroke) the parts were
    /// last drawn with; F6 edits redraw the parts live.
    highlight_style: std::cell::Cell<Option<(f32, f32)>>,
    scroll_ms_override: Option<u32>,
    highlight_hold: std::cell::Cell<bool>,
    highlight: std::cell::Cell<Option<HighlightMove>>,
    icon_state: std::cell::Cell<Option<(bool, Instant)>>,
    pressed_at: Option<Instant>,
    released_hit: Hit,
    released_at: Option<Instant>,
    /// build-new 67: press scale at the moment of release;
    /// rebound starts here, not hard-coded 0.92, so a quick
    /// tap no longer flash-shrinks on release.
    released_from: f32,
    /// Failed extractions: (attempts, last failure). Retried
    /// after a cool-down so a slow HDD does not blank a row forever.
    thumb_failed: std::collections::HashMap<PathBuf, (u8, Instant)>,
    /// Extraction is held until this instant after a file load
    /// (pushed out to +400 ms once the first frame is up).
    thumb_hold: Option<Instant>,
    /// Earliest time a failed thumbnail may be retried.
    thumb_retry_at: Option<Instant>,
    /// Favorites size/mtime, so switching videos does no stats.
    favorite_meta: std::cell::RefCell<std::collections::HashMap<PathBuf, (u64, Option<std::time::SystemTime>)>>,
    mpv_log_lines: u32,
    /// Started on first use (menu dust effect).
    dust: Option<crate::dust::Dust>,
    thumb_worker: Option<ThumbWorker>,
    /// Last submitted visible window (first, last, playlist len);
    /// identical windows are not resubmitted on every scroll tick.
    thumb_window_key: Option<(usize, usize, usize)>,
    fullscreen: bool,
    saved_rect: RECT,
    saved_style: i32,
    saved_maximized: bool,
    /// First click on the top strip, waiting for a possible second
    /// click (maximize/restore) within the double-click window.
    pending_top_click: Option<(Instant, i32, i32)>,
    favorites: FavoritesStore,
    favorites_mode: bool,
    /// Folder page cache + wheel offset.
    fav_folders: Vec<String>,
    /// Per page, so page-slide captures stay correct.
    settings_scroll: [f32; 4],
    settings_scroll_anim: Option<AnimState>,
    settings_scroll_tick: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    /// build-new 99: scroll offset the settings content layer
    /// was pre-rendered around, and for which page. Cell:
    /// redraw_settings is &self.
    settings_scroll_base: std::cell::Cell<f32>,
    settings_scroll_base_page: std::cell::Cell<u8>,
    /// New-folder name input (settings popup).
    name_open: bool,
    /// build-new 107: popup hosting the name capsule
    /// (Settings page 3 or the menu favorites page).
    name_host: PopupKind,
    name_text: String,
    name_error: &'static str,
    name_panel: std::cell::RefCell<Option<Panel>>,
    name_panel_host: std::cell::Cell<Option<PopupKind>>,
    /// build-new 74: sidebar search.
    search_open: bool,
    search_text: String,
    /// build-new 101: IME composition string + cursor (char
    /// index), shared by the name and search capsules (only
    /// one is open at a time), drawn inline underlined.
    ime_comp: String,
    ime_comp_cursor: usize,
    /// build-new 102: result chars already inserted from
    /// GCS_RESULTSTR; an echoing WM_IME_CHAR/WM_CHAR for the
    /// same chars within 500ms is swallowed (no double commit).
    ime_swallow: String,
    ime_swallow_at: Option<Instant>,
    search_backup: Option<Vec<PlaylistItem>>,
    panel_search: std::cell::RefCell<Option<Panel>>,
    /// build-new 58: playlist is m3u live channels (read-only:
    /// no cache, no favorites, no thumbnails, no resume).
    live_mode: bool,
    /// Folder playlist saved while favorites view replaces it.
    /// Position left behind when the playing item is un-favorited
    /// inside the favorites view, so prev/next stay in place.
    gap_index: Option<usize>,
    /// Keeps the "open failed" title from being overwritten.
    load_failed: bool,
    /// Settings as last saved by this instance (multi-instance merge).
    saved_settings: std::cell::RefCell<Settings>,
    autoscroll: Option<Autoscroll>,
    /// Star transition start; progress derived in snapshot.
    favorite_anim: Option<Instant>,
    /// Seconds the current star animation owns the glyph
    /// (dust unfavorite 1.25, pin/unpin 0.65).
    favorite_anim_dur: f32,
    /// build-new 87: unfavorite glass bubble is live; the
    /// spring tick redraws it (growing radius, live glass).
    favorite_bubble: bool,
    /// build-new 90: stepless wheel zoom of star/gear.
    /// Wheel only moves the target; the DwmFlush spring tick
    /// eases the real size there, redrawing just that button
    /// (live glass at the true size, no relayout per notch).
    float_zoom: Option<FloatZoom>,
    /// Favorite button drag (QuickView): grab offset inside the
    /// button + press point; movement past threshold = drag
    /// (move + persist), below = click (toggle favorite).
    fav_grab: Option<(f32, f32)>,
    fav_press: (i32, i32),
    fav_dragged: bool,
    /// eof-reached edge latch (keep-open swallows END_FILE).
    eof_seen: bool,
    /// The next left-button-up belongs to a menu click that was
    /// already handled on button-down; swallow it so it cannot
    /// pause / activate a stale control underneath.
    swallow_left_up: bool,
}

/// build-new 90: in-flight stepless float-button zoom.
struct FloatZoom {
    /// 0 = star, 1 = gear.
    which: usize,
    target: f32,
    center: (f32, f32),
    last_wheel: Instant,
    last_tick: Instant,
}

/// build-new 48: has a pending progress seek settled enough to
/// hand the bar back to mpv's time-pos? Close to target, or
/// seeking finished and playback left the old position (keyframe
/// landing may sit seconds before the target), or timeout so a
/// failed seek never freezes the bar at the target.
fn pending_seek_settled(target: f64, old: f64, pos: f64, seeking: bool, elapsed: f64) -> bool {
    elapsed >= 2.5
        || (pos - target).abs() < 1.0
        || (!seeking && elapsed > 0.15 && (pos - old).abs() > 1.0)
}

/// build-new 61: parse mpv demuxer-cache-state seekable-ranges
/// (node string form varies: [{start=1.0, end=2.0}] or JSON).
/// Returns the widest (start, end) window found.
fn parse_seekable_ranges(text: &str) -> Option<(f64, f64)> {
    fn numbers_after(text: &str, key: &str) -> Vec<f64> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(i) = rest.find(key) {
            let after = &rest[i + key.len()..];
            let after = after.trim_start_matches(|c: char| {
                c == '"' || c == ':' || c == '=' || c.is_whitespace()
            });
            let num: String = after.chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                .collect();
            if let Ok(v) = num.parse::<f64>() { out.push(v); }
            rest = &rest[i + key.len()..];
        }
        out
    }
    // build-new 62: only the seekable-ranges segment; scanning
    // the whole cache-state also caught cache-start/cache-end
    // on a different (absolute/DVR) time axis -> fake 10h window.
    let seg = match text.find("seekable-ranges") {
        Some(i) => &text[i..],
        None => text,
    };
    let seg = match seg.find(']') {
        Some(i) => &seg[..i],
        None => seg,
    };
    let starts = numbers_after(seg, "start");
    let ends = numbers_after(seg, "end");
    let start = starts.into_iter().fold(f64::INFINITY, f64::min);
    let end = ends.into_iter().fold(f64::NEG_INFINITY, f64::max);
    if start.is_finite() && end.is_finite() && end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Clamp a live seek target into the retained window: a
/// target in already-evicted territory lands on the nearest
/// retained point (window start + small keyframe margin).
fn clamp_live_target(target: f64, window: (f64, f64)) -> f64 {
    target.clamp(window.0 + 0.5, (window.1 - 0.5).max(window.0 + 0.5))
}

struct RightKeyState {
    engaged: bool,
    prev_speed: f64,
}

struct MpvPlayer {
    loaded: LoadedMpv,
    handle: *mut mpv_handle,
    render: *mut mpv_render_context,
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                // build-new 17: quit first, then terminate on a
                // detached thread. terminate_destroy waits for
                // mpv core/audio threads; on the UI thread a
                // stuck audio output (seen with mp3) froze the
                // whole window on close. Process exit does not
                // wait for this thread.
                if let Ok(c) = CString::new("quit") {
                    (self.loaded.api.command_string)(self.handle, c.as_ptr());
                }
            }
            if !self.render.is_null() {
                (self.loaded.api.render_context_free)(self.render);
            }
            if !self.handle.is_null() {
                let terminate = self.loaded.api.terminate_destroy;
                let handle = self.handle as usize;
                std::thread::spawn(move || {
                    terminate(handle as *mut mpv_handle);
                });
            }
        }
    }
}

/// Refill the demuxer cache once it drops below this.
fn cache_hysteresis(secs: f64) -> f64 {
    (secs / 2.0).min(30.0)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Refresh rate (Hz) of the monitor the window is on, via the
/// current display mode. None when it cannot be determined
/// (mpv then keeps its own estimate).
fn display_refresh_hz(hwnd: HWND) -> Option<f64> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
            return None;
        }
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
        .as_bool()
        {
            return None;
        }
        let hz = mode.dmDisplayFrequency;
        // 0/1 mean "default" in DEVMODE, not a real rate.
        if hz > 1 {
            Some(hz as f64)
        } else {
            None
        }
    }
}

fn set_option(api: &MpvApi, handle: *mut mpv_handle, name: &str, value: &str) -> i32 {
    if let (Ok(n), Ok(v)) = (CString::new(name), CString::new(value)) {
        unsafe { (api.set_option_string)(handle, n.as_ptr(), v.as_ptr()) }
    } else {
        -1
    }
}

/// Split an mpv command string into argv for
/// mpv_command_async. Double quotes group, backslash
/// escapes the next char inside quotes, a leading `raw`
/// prefix is dropped (argv form needs no raw marker).
fn split_mpv_command(cmd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut has = false;
    let mut chars = cmd.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => { in_q = !in_q; has = true; }
            '\\' if in_q => {
                if let Some(n) = chars.next() { cur.push(n); }
                has = true;
            }
            c if c.is_whitespace() && !in_q => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => { cur.push(c); has = true; }
        }
    }
    if has || !cur.is_empty() { out.push(cur); }
    if out.first().map(|a| a == "raw").unwrap_or(false) {
        out.remove(0);
    }
    out
}

fn error_text(api: &MpvApi, code: i32) -> String {
    let ptr = unsafe { (api.error_string)(code) };
    if ptr.is_null() {
        return format!("error {code}");
    }
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Sidebar list viewport (below header, above bottom inset).
fn sidebar_content_rect(sidebar: ui::Rect, scale: f32) -> ui::Rect {
    let s = ui::sane_scale(scale);
    ui::Rect::new(
        sidebar.x,
        sidebar.y + ui::sidebar_header_h(s),
        sidebar.w,
        (sidebar.h - ui::sidebar_header_h(s) - 8.0 * s).max(2.0),
    )
}

/// Overscan above/below the viewport in the content buffer:
/// one big wheel step (72 * 5x multiplier) fits inside, so
/// normal scrolling never rebases mid-animation.
fn sidebar_overscan(scale: f32) -> f32 {
    900.0 * ui::sane_scale(scale)
}

/// Settings row viewport in panel-local coords: below the
/// header, above the bottom inset (the old draw clip).
fn settings_content_rect(rect: ui::Rect, scale: f32) -> ui::Rect {
    let s = ui::sane_scale(scale);
    let header = ui::settings_header_h(s);
    ui::Rect::new(0.0, header, rect.w, (rect.h - header - 8.0 * s).max(2.0))
}

/// IME composition/candidate messages. While naming or
/// searching these must reach DefWindowProcW so the IME can
/// compose and commit Chinese text as WM_CHAR; swallowing
/// them was build-new 98's "cannot type Chinese" bug.
fn is_ime_message(msg: u32) -> bool {
    matches!(msg,
        WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION
        | WM_IME_COMPOSITION | WM_IME_CHAR | WM_IME_NOTIFY
        | WM_IME_SETCONTEXT | WM_IME_CONTROL
        | WM_IME_COMPOSITIONFULL | WM_IME_REQUEST)
}

/// Bottom corner radii for the sidebar content clip: frame
/// radius 30, content viewport ends 8 above the frame bottom,
/// so the clip ellipse shares the frame curve's center
/// (rx=30, ry=30-8=22, all x scale).
fn sidebar_clip_radius(scale: f32) -> (f32, f32) {
    let s = ui::sane_scale(scale);
    (30.0 * s, 22.0 * s)
}

/// build-new 68: playing-frame position in list coordinates.
#[derive(Clone, Copy)]
struct HighlightMove {
    from: f32,
    to: f32,
    /// build-new 72: frame height rides the same ease-out
    /// cubic and duration as the position.
    from_h: f32,
    to_h: f32,
    base: f32,
    started: Instant,
    ms: u32,
}

// build-new 103: centre/highlight ms lives in tuning.json.

impl App {
    fn new(hwnd: HWND, paths: PortablePaths, mut settings: Settings) -> windows::core::Result<Self> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [D3D_FEATURE_LEVEL_11_0];
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None::<*mut D3D_FEATURE_LEVEL>,
                Some(&mut context),
            )?;
        }
        let device = device.unwrap();
        let context = context.unwrap();

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = unsafe { dxgi_device.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };

        // Per-monitor DPI: layout/mouse are physical pixels; the
        // sidebar width setting is logical and ui::compute_layout
        // scales it internally, so pass it unscaled.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi_scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).clamp(0.5, 4.0) };
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        let (init_w, init_h) = (
            (client.right - client.left).max(2) as u32,
            (client.bottom - client.top).max(2) as u32,
        );
        // Unified UI scale (DPI x window-size factor).
        let scale = ui::ui_scale(dpi_scale, init_w as f32, init_h as f32);
        // Migrate absolute favorite-button position to ratios
        // (old logical px were at raw DPI scale).
        if settings.favorite_btn_x_ratio < 0.0 && settings.favorite_btn_x >= 0.0 {
            settings.favorite_btn_x_ratio =
                (settings.favorite_btn_x * dpi_scale / init_w as f32).clamp(0.0, 1.0);
        }
        if settings.favorite_btn_y_ratio < 0.0 && settings.favorite_btn_y >= 0.0 {
            settings.favorite_btn_y_ratio =
                (settings.favorite_btn_y * dpi_scale / init_h as f32).clamp(0.0, 1.0);
        }

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: init_w,
            Height: init_h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            // SHADER_INPUT: the glass backdrop reads the back buffer.
                BufferUsage: DXGI_USAGE(
                    DXGI_USAGE_RENDER_TARGET_OUTPUT.0 | DXGI_USAGE_SHADER_INPUT.0),
            // 3 buffers: at high playback speed the render/Present
            // path must never stall waiting for a free buffer;
            // DWM still composites at vsync (no tearing).
            BufferCount: 3,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = unsafe { factory.CreateSwapChainForComposition(&device, &desc, None)? };

        let log_path = paths.logs.join("app.log");
        // Modern DComp device first (Visual3 opacity/visibility/
        // animation); legacy fallback inside, logged either way.
        let dcomp_device = DcompDevice::create(&dxgi_device, &log_path)?;
        let dcomp_target = dcomp_device.create_target_for_hwnd(hwnd)?;
        let root_visual = dcomp_device.create_visual()?;
        let video_visual = dcomp_device.create_visual()?;
        unsafe {
            video_visual.SetContent(&swap_chain)?;
            // NULL reference + insertAbove=TRUE = below all siblings (bottom).
            // The video must stay under every glass panel; see glass::create_panel.
            root_visual.AddVisual(&video_visual, true, None)?;
            dcomp_target.SetRoot(&root_visual)?;
            dcomp_device.commit()?;
        }
        let mut layout = ui::compute_layout(
            init_w as f32, init_h as f32, settings.sidebar_width_px as f32, scale);
        layout.favorite_btn = ui::favorite_btn_rect_ratio(
            layout.favorite_btn, settings.favorite_btn_x_ratio, settings.favorite_btn_y_ratio,
            settings.favorite_btn_size, init_w as f32, init_h as f32, scale);
        layout.settings_btn = ui::favorite_btn_rect_ratio(
            layout.settings_btn, settings.settings_btn_x_ratio, settings.settings_btn_y_ratio,
            settings.settings_btn_size, init_w as f32, init_h as f32, scale);
        let glass = match GlassRenderer::new(&dxgi_device, log_path.clone()) {
            Ok(g) => Some(g),
            Err(e) => {
                glass::append_log(&log_path, &format!("glass renderer init failed: {e}"));
                None
            }
        };
        let make_panel = |name: &'static str, rect: ui::Rect| match glass::create_panel(
            &dcomp_device, &factory, &device, &root_visual, rect, name, log_path.clone(),
        ) {
            Ok(panel) => {
                // Startup self-check: opacity/visibility need
                // IDCompositionVisual3; if QI fails here, ghost
                // panels are guaranteed and the log must say so.
                glass::append_log(&log_path, &format!(
                    "panel {name} created visual3_ok={}", panel.visual3_ok()));
                Some(panel)
            }
            Err(e) => {
                glass::append_log(&log_path, &format!("panel {name} creation failed: {e}"));
                None
            }
        };
        let mag_d = ui::magnifier_diameter(
            settings.magnifier_size, scale, init_w as f32, init_h as f32);
        let panel_magnifier = make_panel(
            "magnifier", ui::Rect::new(0.0, 0.0, mag_d, mag_d));
        if let Some(panel) = &panel_magnifier {
            panel.set_opacity(0.0);
            panel.set_visible(false);
        }
        let panel_control = make_panel("control", layout.control_bar);
        // Sidebar trio under ONE root visual (local rects):
        // backdrop (below), content, frame (above). The root
        // carries slide offset + opacity for all three.
        let sidebar_root = match dcomp_device.create_visual() {
            Ok(v) => {
                let _ = unsafe { root_visual.AddVisual(&v, false, None) };
                Some(v)
            }
            Err(e) => {
                glass::append_log(&log_path, &format!("sidebar root visual failed: {e}"));
                None
            }
        };
        let sidebar_local = ui::Rect::new(0.0, 0.0, layout.sidebar.w, layout.sidebar.h);
        let make_sidebar_panel = |name: &'static str| match &sidebar_root {
            Some(root) => match glass::create_panel(
                &dcomp_device, &factory, &device, root, sidebar_local, name, log_path.clone(),
            ) {
                Ok(panel) => Some(panel),
                Err(e) => {
                    glass::append_log(&log_path, &format!("panel {name} creation failed: {e}"));
                    None
                }
            },
            None => None,
        };
        let panel_sidebar_backdrop = make_sidebar_panel("sidebar-backdrop");
        // build-new 115: two long-lived real pages (folder +
        // favorites) over the ONE stationary backdrop above.
        // Both roots live inside a stationary rounded clip so a
        // sliding page can never leak past the sidebar corners;
        // the clip itself never moves with a page. Favorites is
        // created second = above folder, matching the old
        // PSPage layer order in both directions, so the slide
        // never reorders the tree.
        let make_visual = |parent: &IDCompositionVisual, name: &'static str| {
            match dcomp_device.create_visual() {
                Ok(v) => {
                    let _ = unsafe { parent.AddVisual(&v, false, None) };
                    Some(v)
                }
                Err(e) => {
                    glass::append_log(&log_path, &format!("{name} visual failed: {e}"));
                    None
                }
            }
        };
        let sidebar_pages_clip = sidebar_root.as_ref()
            .and_then(|root| make_visual(root, "sidebar-pages-clip"));
        let sidebar_pages_clip_obj = sidebar_pages_clip.as_ref().and_then(|clip_visual| {
            match dcomp_device.create_rectangle_clip() {
                Ok(clip) => {
                    let r = 30.0 * scale;
                    unsafe {
                        let _ = clip.SetLeft2(1.0);
                        let _ = clip.SetTop2(1.0);
                        let _ = clip.SetRight2((sidebar_local.w - 1.0).max(2.0));
                        let _ = clip.SetBottom2((sidebar_local.h - 1.0).max(2.0));
                        let _ = clip.SetTopLeftRadiusX2(r);
                        let _ = clip.SetTopLeftRadiusY2(r);
                        let _ = clip.SetTopRightRadiusX2(r);
                        let _ = clip.SetTopRightRadiusY2(r);
                        let _ = clip.SetBottomLeftRadiusX2(r);
                        let _ = clip.SetBottomLeftRadiusY2(r);
                        let _ = clip.SetBottomRightRadiusX2(r);
                        let _ = clip.SetBottomRightRadiusY2(r);
                        let _ = clip_visual.SetClip(&clip);
                    }
                    Some(clip)
                }
                Err(e) => {
                    glass::append_log(&log_path, &format!(
                        "sidebar pages clip failed: {e}; square clip"));
                    None
                }
            }
        });
        // build-new 69: animation layers, created once per page.
        let make_layer = |parent: &IDCompositionVisual, name: &'static str| glass::create_panel(
            &dcomp_device, &factory, &device, parent,
            ui::Rect::new(0.0, 0.0, 2.0, 2.0), name, log_path.clone(),
        ).ok().inspect(|panel| panel.set_visible(false));
        let content_rect = sidebar_content_rect(sidebar_local, scale);
        let make_page = |name: &'static str| -> SidebarPageLayers {
            let mut page = SidebarPageLayers::default();
            let Some(clip_visual) = &sidebar_pages_clip else { return page };
            page.root = make_visual(clip_visual, name);
            let Some(root) = &page.root else { return page };
            page.content = match glass::create_panel_clipped(
                &dcomp_device, &factory, &device, root, content_rect,
                content_rect.h + sidebar_overscan(scale) * 2.0,
                sidebar_clip_radius(scale),
                "sidebar-content", log_path.clone(),
            ) {
                Ok(panel) => {
                    panel.set_offset(0.0, -sidebar_overscan(scale));
                    Some(panel)
                }
                Err(e) => {
                    glass::append_log(&log_path, &format!(
                        "panel sidebar-content creation failed: {e}"));
                    None
                }
            };
            if let Some(content) = &page.content {
                page.covers.get_mut().extend((0..app_native::COVER_LAYERS)
                    .filter_map(|_| make_layer(&content.visual, "thumb-cover"))
                    .map(|p| (p, None)));
                if let Some(parent) = content.clip_parent() {
                    page.rows.get_mut().extend((0..app_native::ROW_LAYERS)
                        .filter_map(|_| make_layer(parent, "sort-row")));
                }
                // build-new 68: child of the content visual, so
                // it scrolls and clips with the rows.
                page.highlight = std::cell::RefCell::new(
                    glass::create_panel(
                        &dcomp_device, &factory, &device, &content.visual,
                        ui::Rect::new(0.0, 0.0, 2.0, 2.0),
                        "sidebar-highlight", log_path.clone(),
                    ).ok());
                if let Some(panel) = page.highlight.borrow().as_ref() {
                    panel.set_visible(false);
                }
                // build-new 72: three pieces under the highlight
                // root (top cap, stretchy middle, bottom cap).
                if let Some(hl) = page.highlight.borrow().as_ref() {
                    page.highlight_parts = std::cell::RefCell::new(
                        ["highlight-top", "highlight-mid", "highlight-bottom"]
                            .iter()
                            .filter_map(|n| make_layer(&hl.visual, n))
                            .collect());
                }
            }
            let make_page_panel = |panel_name: &'static str| {
                match glass::create_panel(
                    &dcomp_device, &factory, &device, root, sidebar_local,
                    panel_name, log_path.clone(),
                ) {
                    Ok(panel) => Some(panel),
                    Err(e) => {
                        glass::append_log(&log_path, &format!(
                            "panel {panel_name} creation failed: {e}"));
                        None
                    }
                }
            };
            page.frame = make_page_panel("sidebar");
            page.knob = std::cell::RefCell::new(make_page_panel("scroll-knob"));
            page
        };
        let folder_page = make_page("sidebar-page-folder");
        let favorites_page = make_page("sidebar-page-favorites");
        // Folder page starts active: its pieces move into the
        // App fields existing code paths use; favorites parks.
        let SidebarPageLayers {
            root: sidebar_page_root,
            frame: panel_sidebar,
            content: panel_sidebar_content,
            knob: panel_scroll_knob,
            covers: folder_covers,
            rows: folder_rows,
            rows_busy: folder_rows_busy,
            highlight: panel_highlight,
            highlight_parts,
            highlight_geom,
            highlight_style,
            highlight_hold,
            highlight_move: folder_highlight_move,
        } = folder_page;
        let mut native = app_native::NativeLayers {
            covers: folder_covers,
            rows: folder_rows,
            rows_busy: folder_rows_busy,
            star: Vec::new(),
        };
        // Parked page starts hidden; slide shows it.
        if let Some(root) = &favorites_page.root {
            glass::set_visual_opacity(root, 0.0);
            if let Ok(v3) = root.cast::<IDCompositionVisual3>() {
                unsafe { let _ = v3.SetVisible(false); }
            }
        }
        let inactive_sidebar_page = favorites_page;
        let panel_sidebar_merged = make_sidebar_panel("sidebar-merged");
        if let Some(panel) = &panel_sidebar_merged {
            panel.set_visible(false);
        }
        // build-new 74/115: search capsule is a stationary
        // layer over both pages (was a frame child; a page
        // slide must not carry it). Same local geometry.
        let panel_search = sidebar_root.as_ref().and_then(|root| {
            glass::create_panel(
                &dcomp_device, &factory, &device, root,
                ui::Rect::new(0.0, 0.0, 2.0, 2.0), "sidebar-search", log_path.clone(),
            ).ok()
        });
        if let Some(panel) = &panel_search { panel.set_visible(false); }
        let panel_capsule = make_panel("capsule", layout.capsule);
        let panel_favorite = make_panel("favorite", layout.favorite_btn);
        let panel_settings_btn = make_panel("settings-btn", layout.settings_btn);
        if let Some(button) = &panel_favorite {
            // build-new 89: create the ring/bubble layer FIRST
            // (later siblings sit above earlier ones), then the
            // yellow and white stars on top of it. The glass
            // bubble no longer covers the stars at 80% opacity,
            // so star brightness stays constant through the
            // unfavorite animation and matches the resting
            // button surface (star drawn over glass) at handoff.
            let ring = make_layer(&button.visual, "star-layer");
            let on = make_layer(&button.visual, "star-layer");
            let off = make_layer(&button.visual, "star-layer");
            if let (Some(on), Some(off), Some(ring)) = (on, off, ring) {
                native.star = vec![on, off, ring];
            }
        }
        // Settings/F5 are popup windows now (created lazily by
        // ensure_popup), not panels in this visual tree.
        // Created last: create_panel inserts above all siblings
        // (insertAbove=false), so window buttons stay topmost.
        // Panel under its own root visual at local (0,0); the
        // root alone is offset/faded (single-layer pill).
        let window_root = match dcomp_device.create_visual() {
            Ok(v) => {
                let _ = unsafe { root_visual.AddVisual(&v, false, None) };
                glass::set_visual_offset(
                    &v, layout.window_bar.x, layout.window_bar.y, &log_path);
                Some(v)
            }
            Err(e) => {
                glass::append_log(&log_path, &format!("window root visual failed: {e}"));
                None
            }
        };
        let window_local = ui::Rect::new(0.0, 0.0, layout.window_bar.w, layout.window_bar.h);
        let panel_window = match &window_root {
            Some(root) => match glass::create_panel(
                &dcomp_device, &factory, &device, root, window_local, "window", log_path.clone(),
            ) {
                Ok(panel) => Some(panel),
                Err(e) => {
                    glass::append_log(&log_path, &format!("panel window creation failed: {e}"));
                    None
                }
            },
            None => None,
        };
        {
            // Edge-reveal model: sidebar starts retracted even
            // when enabled; pointer to the right edge pops it.
            if let Some(root) = &sidebar_root {
                glass::set_visual_offset(
                    root,
                    layout.sidebar.x + layout.sidebar.w + ui::PANEL_MARGIN * scale,
                    layout.sidebar.y,
                    &log_path,
                );
                glass::set_visual_opacity(root, 0.0);
            }
        }
        if let Err(e) = dcomp_device.commit() {
            glass::append_log(&log_path, &format!("dcomp initial Commit failed: {e}"));
        }
        glass::append_log(&log_path, &format!(
            "favorites loaded count={} file={}",
            FavoritesStore::load(&paths.favorites_file(&settings.favorites_name)).count(),
            paths.favorites_file(&settings.favorites_name).display()));

        // A selected folder deleted outside the app keeps its
        // name (117); only an illegal stored name falls back.
        settings.favorites_name = crate::favorites::resolve_folder(
            &crate::favorites::list_folders(&paths.data_dir()), &settings.favorites_name);
        let favorites = FavoritesStore::load(&paths.favorites_file(&settings.favorites_name));

        Ok(Self {
            paths: paths.clone(),
            saved_settings: std::cell::RefCell::new(settings.clone()),
            settings,
            hwnd,
            device,
            context,
            swap_chain,
            dcomp_device,
            _dcomp_target: dcomp_target,
            root_visual,
            _video_visual: video_visual,
            glass,
            panel_magnifier,
            magnifier_enabled: false,
            magnifier_anim: None,
            spring_tick: None,
            magnifier_closing: false,
            magnifier_rect: ui::Rect::new(0.0, 0.0, mag_d, mag_d),
            last_magnifier_draw: None,
            panel_control,
            panel_sidebar,
            panel_sidebar_content,
            panel_scroll_knob,
            panel_sidebar_backdrop,
            panel_sidebar_merged,
            sidebar_root,
            _sidebar_pages_clip: sidebar_pages_clip,
            sidebar_pages_clip_obj,
            sidebar_page_root,
            inactive_sidebar_page,
            inactive_sidebar_state: SidebarPageState {
                favorites_mode: true,
                scroll_dir: 1.0,
                ..Default::default()
            },
            sidebar_page_identity: String::new(),
            sidebar_page_initialized: false,
            sidebar_drag_base: None,
            sidebar_drag_pending: None,
            sidebar_settling: false,
            sidebar_merged_shown: false,
            sidebar_tick: None,
            live_start_pos: std::cell::Cell::new(None),
            live_edge_pos: std::cell::Cell::new(0.0),
            live_started_at: std::cell::Cell::new(None),
            last_backdrop_capture: None,
            panel_capsule,
            panel_favorite,
            panel_settings_btn,
            panel_window,
            window_root,
            factory,
            menu_popup: None,
            menu_rect: None,
            settings_popup: None,
            settings_rect: None,
            stats_popup: None,
            tuning_popup: None,
            tuning_rect: None,
            tuning_open: false,
            tuning_scroll: 0.0,
            tuning_scroll_anim: None,
            tuning_scroll_tick: None,
            tuning_scroll_base: std::cell::Cell::new(0.0),
            tuning_drag: None,
            tuning_hover: None,
            tuning_last_click: None,
            closing_popup: None,
            popup_anims: [None, None, None, None],
            scale,
            dpi_scale,
            sidebar_revealed: false,
            window_revealed: false,
            favorite_revealed: false,
            settings_btn_revealed: false,
            float_dust_until: [None, None],
            float_pop: [None, None],
            float_tick: None,
            toggle_anim_until: None,
            dust_live: None,
            dust_host: None,
            morph: None,
            page_anim: None,
            sidebar_page_anim: None,
            menu_anchor: (0.0, 0.0),
            menu_page: 0,
            menu_fav_scroll: 0.0,
            hover_glass: None,
            shader_hover: None,
            sidebar_grace_until: None,
            sidebar_temp_reveal: false,
            slider_drag: None,
            settings_edit: None,
            last_mouse: (0, 0),
            hover_since: Instant::now(),
            prev_hover: Hit::None,
            prev_level: 0.0,
            hover_from: 0.0,
            settings_page: 0,
            cursor_hidden: false,
            layout,
            playlist: Vec::new(),
            folder_cache: None,
            current_index: None,
            sidebar_scroll: 0.0,
            sidebar_scroll_display: 0.0,
            sidebar_scroll_base: 0.0,
            sidebar_scroll_anim: None,
            sidebar_layout_pending: false,
            sidebar_scroll_settle_at: None,
            sidebar_scroll_dir: 1.0,
            sidebar_scroll_grab_offset: 0.0,
            hover: Hit::None,
            pressed_hit: Hit::None,
            ui_visible: true,
            sidebar_action: false,
            settings_open: false,
            stats_open: false,
            stats_lines: Vec::new(),
            stats_refreshed: None,
            presents: 0,
            stats_mark: None,
            stats_rates: None,
            drag_mode: DragMode::None,
            speed: 1.0,
            base_speed: 1.0,
            framedrop_mode: ui::framedrop_mode(1.0),
            speed_ramp: None,
            rate_sample: None,
            last_speed_change: None,
            seek_preview: None,
            pending_seek: std::cell::Cell::new(None),
            stats_rc_logged: std::cell::RefCell::new(std::collections::HashSet::new()),
            prop_cache: std::cell::RefCell::new(PropCache::default()),
            cmd_pending: std::cell::RefCell::new(std::collections::HashMap::new()),
            amf_pending: std::cell::RefCell::new(std::collections::HashMap::new()),
            amf_auto_disabled: None,
            amf_mounted: false,
            track_pending: std::cell::RefCell::new(std::collections::HashMap::new()),
            sidebar_anim: None,
            settle_at: None,
            logged_no_glass: std::cell::Cell::new(false),
            control_anim: None,
            mpv: None,
            width: init_w,
            height: init_h,
            current_file: None,
            press: None,
            last_left_click: None,
            right_key: None,
            thumbs: std::collections::HashMap::new(),
            thumb_aspects: std::collections::HashMap::new(),
            sidebar_row_heights: Vec::new(),
            thumb_order: std::collections::VecDeque::new(),
            thumb_bytes: 0,
            thumb_fade: Default::default(),
            native,
            panel_highlight,
            highlight_parts,
            highlight_geom,
            highlight_style,
            highlight: folder_highlight_move,
            scroll_ms_override: None,
            highlight_hold,
            icon_state: std::cell::Cell::new(None),
            pressed_at: None,
            released_hit: Hit::None,
            released_at: None,
            released_from: 0.92,
            thumb_failed: std::collections::HashMap::new(),
            thumb_hold: None,
            thumb_retry_at: None,
            favorite_meta: Default::default(),
            mpv_log_lines: 0,
            dust: Some(crate::dust::Dust::start(paths.logs.join("app.log"))),
            thumb_worker: None,
            thumb_window_key: None,
            fullscreen: false,
            saved_rect: RECT::default(),
            saved_style: 0,
            saved_maximized: false,
            pending_top_click: None,
            favorites,
            favorites_mode: false,
            fav_folders: Vec::new(),
            settings_scroll: [0.0; 4],
            settings_scroll_anim: None,
            settings_scroll_tick: None,
            settings_scroll_base: std::cell::Cell::new(0.0),
            settings_scroll_base_page: std::cell::Cell::new(255),
            name_open: false,
            name_host: PopupKind::Settings,
            name_text: String::new(),
            name_error: "",
            name_panel: Default::default(),
            name_panel_host: std::cell::Cell::new(None),
            search_open: false,
            search_text: String::new(),
            ime_comp: String::new(),
            ime_comp_cursor: 0,
            ime_swallow: String::new(),
            ime_swallow_at: None,
            search_backup: None,
            panel_search: std::cell::RefCell::new(panel_search),
            live_mode: false,
            gap_index: None,
            load_failed: false,
            autoscroll: None,
            favorite_anim: None,
            favorite_anim_dur: 1.25,
            favorite_bubble: false,
            float_zoom: None,
            fav_grab: None,
            fav_press: (0, 0),
            fav_dragged: false,
            eof_seen: false,
            swallow_left_up: false,
        })
    }

    fn init_mpv(&mut self, file: Option<PathBuf>) -> Result<(), String> {
        let loaded = load(&self.paths.libmpv_dll())?;
        let api = loaded.api;
        let version = unsafe { (api.client_api_version)() };
        let (major, minor) = (version >> 16, version & 0xffff);
        if major != 2 {
            return Err(format!(
                "libmpv client API {major}.{minor}, expected 2.x (pinned 0.42.0)"
            ));
        }
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("mpv_create returned null".to_string());
        }

        // Portable: every mpv-generated file stays in the app folder.
        // Redirect XDG/fontconfig caches too, so libass/fontconfig do not
        // fall back to %LOCALAPPDATA% or the user profile.
        std::env::set_var("XDG_CACHE_HOME", &self.paths.cache);
        std::env::set_var("XDG_CONFIG_HOME", &self.paths.config);
        set_option(&api, handle, "config", "yes");
        set_option(&api, handle, "config-dir", &self.paths.config.to_string_lossy());
        set_option(
            &api,
            handle,
            "watch-later-dir",
            &self.paths.watch_later.to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "gpu-shader-cache-dir",
            &self.paths.cache.join("shaders").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "icc-cache-dir",
            &self.paths.cache.join("icc").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "cache-dir",
            &self.paths.cache.join("demuxer").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "screenshot-dir",
            &self.paths.root.join("screenshots").to_string_lossy(),
        );
        set_option(&api, handle, "vo", "libmpv");
        set_option(&api, handle, "hwdec", "d3d11va");
        set_option(&api, handle, "d3d11va-zero-copy", "yes");
        // Frame pacing: video-sync=audio (mpv default). The
        // display-resample experiment (builds #13-#18) is
        // reverted: it needs REAL vsync timestamps, but the
        // libmpv render path here Presents with sync interval
        // 0 and reports the swap immediately, so mpv's display
        // timing estimate is garbage and its audio resample
        // factor drifted — build #18 log proved speed readback
        // restored to 1.00 on hold release while actual
        // playback stayed fast. With audio sync the audio
        // clock is master and speed changes take effect
        // exactly; framedrop still escalates to decoder+vo
        // above 1.5x so decode load cannot stall pacing.
        let log_path = self.paths.logs.join("app.log");
        // Multi-instance (build-new 14): count our own windows;
        // single instance keeps the verified 400/100 MiB caps.
        let instances = count_own_windows();
        let (demuxer_max, demuxer_back) = ui::demuxer_caps(instances);
        if instances > 1 {
            glass::append_log(&log_path, &format!(
                "multi-instance x{instances}: demuxer caps {demuxer_max}/{demuxer_back}"));
        }
        for (name, value) in [
            ("video-sync", "audio".to_string()),
            ("framedrop", ui::framedrop_mode(self.speed).to_string()),
            ("interpolation", "no".to_string()),
            // Resident scaletempo2: mpv's pitch correction
            // otherwise inserts/removes the filter at every
            // speed!=1 transition, rebuilding the audio chain
            // and stuttering video on hold-speed engage/release
            // (mpv-skipsilence's documented fix). With it already
            // in af, mpv does not insert a second copy.
            ("af", "scaletempo2".to_string()),
            // HDD: deep in-memory demuxer cache so seeks and
            // high-speed playback ride RAM, not head seeks.
            // cache-on-disk stays OFF (portable, no disk writes
            // beyond the app folder's own logs/config).
            // Less audio queued at the old speed when a held key
            // changes speed (less stutter and frame skipping).
            ("audio-buffer", "0.03".to_string()), // build-new 4: was 0.05 overriding patch 0.03 = residual 50ms
            ("cache", "yes".to_string()),
            ("cache-on-disk", "no".to_string()),
            ("demuxer-readahead-secs", format!("{:.0}", self.settings.cache_secs)),
            // build-new 52: cache-secs is what really bounds the
            // forward cache; hysteresis refills in bursts so an
            // HDD is not asked for small reads all the time.
            ("cache-secs", format!("{:.0}", self.settings.cache_secs)),
            ("demuxer-hysteresis-secs", format!("{:.0}", cache_hysteresis(self.settings.cache_secs))),
            ("demuxer-max-bytes", demuxer_max.to_string()),
            ("demuxer-max-back-bytes", demuxer_back.to_string()),
            // build-new 55: letterbox/pillarbox fill colour
            // from settings.json letterbox_color (hex, already
            // sanitized to #rrggbb, invalid = black).
            ("background-color", self.settings.letterbox_color.clone()),
            ("border-background", "color".to_string()),
        ] {
            let rc = set_option(&api, handle, name, &value);
            if rc < 0 {
                glass::append_log(&log_path, &format!(
                    "mpv option {name}={value} rejected rc={rc} {}", error_text(&api, rc)));
            }
        }
        if let Some(hz) = display_refresh_hz(self.hwnd) {
            let rc = set_option(&api, handle, "display-fps-override", &format!("{hz:.3}"));
            glass::append_log(&log_path, &format!(
                "display-fps-override={hz:.3} rc={rc}"));
        }
        set_option(&api, handle, "osc", "no");
        set_option(&api, handle, "input-default-bindings", "no");
        set_option(&api, handle, "input-vo-keyboard", "no");
        // Stay on the last frame at EOF; idle so the window survives
        // end-of-file and load failures instead of quitting.
        set_option(&api, handle, "keep-open", "yes");
        set_option(&api, handle, "idle", "yes");
        // No mpv OSD at all: osd-level=0 keeps subtitles only, and
        // osd-bar=no kills the seek/volume bar (the white strip seen
        // on seek/volume). All feedback is the glass UI; errors go
        // to the window title. Both are valid mpv 0.42 options.
        set_option(&api, handle, "osd-level", "0");
        set_option(&api, handle, "osd-bar", "no");
        // Subtitles (build-new 16): external files auto-load
        // (fuzzy name match), visibility from settings. Track
        // choice stays mpv's default until the user cycles it
        // in the media settings page.
        set_option(&api, handle, "sub-auto", "fuzzy");
        set_option(&api, handle, "sub-visibility",
            if self.settings.subtitle_enabled { "yes" } else { "no" });
        self.amf_mounted = self.settings.amf_frc_enabled;
        if self.settings.amf_frc_enabled {
            set_option(
                &api,
                handle,
                "vf",
                &format!("@amf:amf_frc=profile={}", self.settings.amf_frc_profile),
            );
        }

        let rc = unsafe { (api.initialize)(handle) };
        if rc < 0 {
            return Err(format!("mpv_initialize failed: {}", error_text(&api, rc)));
        }

        // build-new 19: no `log-file` (mpv forces at least -v -v on
        // it). Ask for warnings/errors only and append them to app.log.
        unsafe { (api.request_log_messages)(handle, c"warn".as_ptr()) };

        // build-new 77: subscribe hot properties; values land
        // in prop_cache via PROPERTY_CHANGE in drain_events.
        for (name, format) in HOT_DOUBLES.iter().map(|n| (*n, MPV_FORMAT_DOUBLE))
            .chain(HOT_FLAGS.iter().map(|n| (*n, MPV_FORMAT_FLAG)))
            .chain(HOT_STRINGS.iter().map(|n| (*n, MPV_FORMAT_STRING)))
        {
            if let Ok(cn) = CString::new(name) {
                let rc = unsafe { (api.observe_property)(handle, 0, cn.as_ptr(), format) };
                if rc < 0 {
                    glass::append_log(&log_path, &format!(
                        "mpv observe {name} rejected rc={rc} {}", error_text(&api, rc)));
                }
            }
        }

        let mut init = mpv_d3d11_init_params {
            device: self.device.as_raw(),
        };
        let api_type = CString::new(MPV_RENDER_API_TYPE_D3D11).unwrap();
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_D3D11_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut render: *mut mpv_render_context = std::ptr::null_mut();
        let rc = unsafe { (api.render_context_create)(&mut render, handle, params.as_mut_ptr()) };
        if rc < 0 || render.is_null() {
            return Err(format!(
                "mpv_render_context_create(d3d11) failed: {}",
                error_text(&api, rc)
            ));
        }

        unsafe {
            (api.render_context_set_update_callback)(
                render,
                Some(on_mpv_frame),
                self.hwnd.0 as *mut c_void,
            );
            (api.set_wakeup_callback)(handle, Some(on_mpv_event), self.hwnd.0 as *mut c_void);
        }

        self.mpv = Some(MpvPlayer { loaded, handle, render });
        glass::append_log(&log_path, &format!(
            "mpv af chain: {}", self.get_property_string("af").unwrap_or_else(|| "<unavailable>".into())));
        self.apply_playback_mode();
        self.set_volume(self.settings.volume);
        if self.settings.muted {
            self.set_property_flag("mute", true);
        }
        if let Some(file) = file {
            self.load_file(file);
        }
        Ok(())
    }

    // ---- mpv helpers -------------------------------------------------

    /// build-new 78: queue an mpv command asynchronously via
    /// the real mpv_command_async argv API. Hot commands
    /// (loadfile/seek) pass argument arrays directly, so
    /// paths/URLs need no quoting or escaping. Returns
    /// "queued", not "executed"; failures surface as
    /// COMMAND_REPLY in drain_events.
    fn command_args(&self, args: &[&str]) -> bool {
        self.command_args_id(args).is_some()
    }

    /// Same, but returns the reply userdata so callers that
    /// must calibrate after execution can match COMMAND_REPLY.
    fn command_args_id(&self, args: &[&str]) -> Option<u64> {
        use std::sync::atomic::AtomicU64;
        static NEXT_REPLY: AtomicU64 = AtomicU64::new(1);
        let Some(mpv) = &self.mpv else { return None };
        let mut cargs: Vec<CString> = Vec::with_capacity(args.len());
        for a in args {
            match CString::new(*a) {
                Ok(c) => cargs.push(c),
                Err(_) => return None,
            }
        }
        let mut ptrs: Vec<*const std::ffi::c_char> =
            cargs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let id = NEXT_REPLY.fetch_add(1, Ordering::Relaxed);
        let rc = unsafe {
            (mpv.loaded.api.command_async)(mpv.handle, id, ptrs.as_ptr())
        };
        let label = args.join(" ");
        if rc < 0 {
            self.log(&format!("mpv command '{label}' queue rejected rc={rc} {}",
                error_text(&mpv.loaded.api, rc)));
            return None;
        }
        let mut pending = self.cmd_pending.borrow_mut();
        if pending.len() > 256 { pending.clear(); }
        pending.insert(id, label);
        Some(id)
    }

    /// String form for low-frequency commands: split into
    /// argv (honouring double quotes / backslash escapes,
    /// dropping a leading `raw`) and queue via command_args.
    fn command(&self, cmd: &str) -> bool {
        let args = split_mpv_command(cmd);
        let refs: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
        if refs.is_empty() { return false; }
        self.command_args(&refs)
    }

    fn command_id(&self, cmd: &str) -> Option<u64> {
        let args = split_mpv_command(cmd);
        let refs: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
        if refs.is_empty() { return None; }
        self.command_args_id(&refs)
    }

    fn log(&self, msg: &str) {
        glass::append_log(&self.paths.logs.join("app.log"), msg);
    }

    /// DComp Commit with failure logging. A silently failed
    /// Commit is exactly how closed panels stayed on screen.
    fn commit_dcomp(&self, context: &str) {
        // build-new 67: during sidebar settle the merged
        // panel is still the sole visible owner while
        // relayout mutates root offset / trio geometry.
        // Any commit in that window (apply_panel_offsets,
        // float animate paths) submitted the misaligned
        // intermediate state = split sidebar. Defer every
        // commit; the settle flip commits once, atomically.
        if self.sidebar_settling {
            return;
        }
        if let Err(e) = self.dcomp_device.commit() {
            self.log(&format!("dcomp Commit failed ({context}): {e}"));
        }
    }

    fn set_property_double(&self, name: &str, value: f64) {
        // Optimistic cache: UI reads its own writes immediately;
        // the PROPERTY_CHANGE notification confirms/corrects.
        if let Some(key) = HOT_DOUBLES.iter().find(|n| **n == name) {
            self.prop_cache.borrow_mut().doubles.insert(key, value);
        }
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v = value;
                let rc = unsafe {
                    (mpv.loaded.api.set_property_async)(
                        mpv.handle,
                        0,
                        n.as_ptr(),
                        MPV_FORMAT_DOUBLE,
                        &mut v as *mut _ as *mut c_void,
                    )
                };
                if rc < 0 {
                    self.log(&format!(
                        "mpv set_property {name}={value} rejected rc={rc} {}",
                        error_text(&mpv.loaded.api, rc)));
                }
            }
        }
    }

    fn set_property_flag(&self, name: &str, value: bool) {
        if let Some(key) = HOT_FLAGS.iter().find(|n| **n == name) {
            self.prop_cache.borrow_mut().flags.insert(key, value);
        }
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v: i32 = if value { 1 } else { 0 };
                unsafe {
                    (mpv.loaded.api.set_property_async)(
                        mpv.handle,
                        0,
                        n.as_ptr(),
                        MPV_FORMAT_FLAG,
                        &mut v as *mut _ as *mut c_void,
                    );
                }
            }
        }
    }

    fn get_property_double(&self, name: &str) -> Option<f64> {
        self.get_property_double_rc(name).0
    }

    /// Same read, but also returns the mpv return code so the
    /// F5 overlay can log WHY a value shows as missing
    /// (unavailable vs unknown property) instead of a bare dash.
    fn get_property_double_rc(&self, name: &str) -> (Option<f64>, i32) {
        // build-new 77: hot doubles come from the observed
        // cache, never a sync core read. time-pos extrapolates
        // on the local clock between notifications so the bar
        // stays smooth at the (throttled) notify rate.
        if HOT_DOUBLES.contains(&name) {
            let cache = self.prop_cache.borrow();
            if name == "time-pos" {
                if let Some((pos, at)) = cache.pos_at {
                    let paused = cache.flags.get("pause").copied().unwrap_or(false);
                    let seeking = cache.flags.get("seeking").copied().unwrap_or(false);
                    if paused || seeking {
                        return (Some(pos), 0);
                    }
                    let speed = cache.doubles.get("speed").copied().unwrap_or(1.0);
                    let mut v = pos + at.elapsed().as_secs_f64() * speed;
                    if let Some(dur) = cache.doubles.get("duration") {
                        if *dur > 0.0 { v = v.min(*dur); }
                    }
                    return (Some(v), 0);
                }
                return (None, -1);
            }
            return (cache.doubles.get(name).copied(), 0);
        }
        let Some(mpv) = self.mpv.as_ref() else { return (None, -1) };
        let Ok(n) = CString::new(name) else { return (None, -1) };
        let mut v: f64 = 0.0;
        let rc = unsafe {
            (mpv.loaded.api.get_property)(
                mpv.handle,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut v as *mut _ as *mut c_void,
            )
        };
        if rc < 0 { (None, rc) } else { (Some(v), rc) }
    }

    fn get_property_flag(&self, name: &str) -> bool {
        if HOT_FLAGS.contains(&name) {
            return self.prop_cache.borrow().flags.get(name).copied().unwrap_or(false);
        }
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v: i32 = 0;
                let rc = unsafe {
                    (mpv.loaded.api.get_property)(
                        mpv.handle,
                        n.as_ptr(),
                        MPV_FORMAT_FLAG,
                        &mut v as *mut _ as *mut c_void,
                    )
                };
                return rc >= 0 && v != 0;
            }
        }
        false
    }

    fn get_property_string(&self, name: &str) -> Option<String> {
        self.get_property_string_rc(name).0
    }

    fn get_property_string_rc(&self, name: &str) -> (Option<String>, i32) {
        if HOT_STRINGS.contains(&name) {
            return (self.prop_cache.borrow().strings.get(name).cloned(), 0);
        }
        let Some(mpv) = self.mpv.as_ref() else { return (None, -1) };
        let Ok(n) = CString::new(name) else { return (None, -1) };
        let mut ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let rc = unsafe {
            (mpv.loaded.api.get_property)(
                mpv.handle,
                n.as_ptr(),
                MPV_FORMAT_STRING,
                &mut ptr as *mut _ as *mut c_void,
            )
        };
        if rc < 0 || ptr.is_null() {
            return (None, rc);
        }
        let value = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (mpv.loaded.api.free)(ptr as *mut c_void) };
        if value.is_empty() { (None, rc) } else { (Some(value), rc) }
    }

    fn get_property_int(&self, name: &str) -> Option<i64> {
        self.get_property_int_rc(name).0
    }

    fn get_property_int_rc(&self, name: &str) -> (Option<i64>, i32) {
        let Some(mpv) = self.mpv.as_ref() else { return (None, -1) };
        let Ok(n) = CString::new(name) else { return (None, -1) };
        let mut v: i64 = 0;
        let rc = unsafe {
            (mpv.loaded.api.get_property)(
                mpv.handle,
                n.as_ptr(),
                MPV_FORMAT_INT64,
                &mut v as *mut _ as *mut c_void,
            )
        };
        if rc < 0 { (None, rc) } else { (Some(v), rc) }
    }

    /// Log an F5 property read failure the first time it happens
    /// for that property (rc distinguishes unavailable from
    /// unknown); later refreshes stay quiet.
    fn log_stat_rc(&self, name: &'static str, rc: i32) {
        if rc < 0 && self.stats_rc_logged.borrow_mut().insert(name) {
            let text = match &self.mpv {
                Some(mpv) => error_text(&mpv.loaded.api, rc),
                None => "no mpv".to_string(),
            };
            self.log(&format!("stats property {name} unavailable rc={rc} {text}"));
        }
    }

    /// F5 overlay data: everything mpv exposes that PotPlayer's
    /// overlay shows. Missing properties render as "—" rather
    /// than hiding the row, so the panel shape stays stable.
    /// Once-a-second rates for the overlay. A stale mark (the
    /// overlay was closed) is replaced without averaging over it.
    fn sample_rates(&mut self) {
        let total = self.get_property_int("frame-drop-count").unwrap_or(0) as i64
            + self.get_property_int("decoder-frame-drop-count").unwrap_or(0) as i64;
        let mark = (Instant::now(), self.presents, total);
        let Some((at, presents, dropped)) = self.stats_mark else {
            self.stats_mark = Some(mark);
            return;
        };
        let secs = at.elapsed().as_secs_f64();
        if secs >= 1.0 {
            self.stats_rates = (secs < 2.0).then(|| (
                (self.presents - presents) as f64 / secs,
                (total - dropped).max(0) as f64 / secs,
            ));
            self.stats_mark = Some(mark);
        }
    }

    fn collect_stats(&mut self) -> Vec<(String, String)> {
        self.sample_rates();
        let rates = self.stats_rates;
        let dash = || "—".to_string();
        let fps = |name: &str| match self.get_property_double(name) {
            Some(v) if v > 0.0 => format!("{v:.2} fps"),
            _ => dash(),
        };
        let bitrate = |name: &str| match self.get_property_double(name) {
            Some(v) if v > 0.0 => {
                if v >= 1_000_000.0 {
                    format!("{:.2} Mbps", v / 1_000_000.0)
                } else {
                    format!("{:.0} kbps", v / 1000.0)
                }
            }
            _ => dash(),
        };
        // dw/dh are display dimensions (aspect-corrected);
        // w/h are storage dimensions and misreport anamorphic
        // or rotated video.
        let (dw, rc) = self.get_property_int_rc("video-params/dw");
        self.log_stat_rc("video-params/dw", rc);
        let (dh, rc) = self.get_property_int_rc("video-params/dh");
        self.log_stat_rc("video-params/dh", rc);
        let w = dw.or_else(|| self.get_property_int("width"));
        let h = dh.or_else(|| self.get_property_int("height"));
        let resolution = match (w, h) {
            (Some(w), Some(h)) if w > 0 && h > 0 => format!("{w} × {h}"),
            _ => dash(),
        };
        let codec = self.get_property_string("video-codec")
            .or_else(|| self.get_property_string("video-format"))
            .unwrap_or_else(dash);
        let hwdec = self.get_property_string("hwdec-current")
            .map(|v| if v == "no" { "软解".to_string() } else { v })
            .unwrap_or_else(dash);
        let (drops, rc) = self.get_property_int_rc("frame-drop-count");
        self.log_stat_rc("frame-drop-count", rc);
        let (decoder_drops, rc) = self.get_property_int_rc("decoder-frame-drop-count");
        self.log_stat_rc("decoder-frame-drop-count", rc);
        let mistimed = self.get_property_int("mistimed-frame-count");
        let audio_codec = self.get_property_string("audio-codec-name")
            .unwrap_or_else(dash);
        let samplerate = self.get_property_int("audio-params/samplerate")
            .map(|v| format!("{} Hz", v))
            .unwrap_or_else(dash);
        let channels = self.get_property_int("audio-params/channel-count")
            .map(|v| format!("{v} 声道"))
            .unwrap_or_else(dash);
        let cache_dur = self.get_property_double("demuxer-cache-duration");
        let buffering = self.get_property_flag("paused-for-cache");
        let cache = match cache_dur {
            Some(v) => format!(
                "{v:.1} s{}",
                if buffering { "（缓冲中）" } else { "" }
            ),
            None => dash(),
        };
        let avsync = self.get_property_double("avsync")
            .map(|v| format!("{:+.0} ms", v * 1000.0))
            .unwrap_or_else(dash);
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        let dur = self.get_property_double("duration").unwrap_or(0.0);
        vec![
            ("构建".into(), BUILD_ID.to_string()),
            ("文件".into(), self.current_file.as_ref()
                .and_then(|f| f.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(dash)),
            ("进度".into(), format!(
                "{} / {}{}",
                gesture::format_time(pos),
                gesture::format_time(dur),
                if self.get_property_flag("pause") { "（已暂停）" } else { "" }
            )),
            ("容器帧率".into(), fps("container-fps")),
            ("实际帧率".into(), fps("estimated-vf-fps")),
            ("呈现帧率".into(), rates.map(|r| format!("{:.1} fps", r.0)).unwrap_or_else(dash)),
            ("每秒掉帧".into(), rates.map(|r| format!("{:.0} 帧/秒", r.1)).unwrap_or_else(dash)),
            // display-fps is unavailable under vo=libmpv (it
            // needs a real VO); estimated-display-fps is the
            // value mpv actually paces display-resample with.
            ("显示刷新".into(), fps("estimated-display-fps")),
            ("分辨率".into(), resolution),
            ("AMF插帧".into(), if !self.settings.amf_frc_enabled {
                "关".to_string()
            } else if let Some(reason) = &self.amf_auto_disabled {
                format!("已自动禁用（{reason}）")
            } else {
                "开".to_string()
            }),
            ("视频编码".into(), codec),
            ("视频码率".into(), bitrate("video-bitrate")),
            ("音频码率".into(), bitrate("audio-bitrate")),
            ("硬解".into(), hwdec),
            ("丢帧".into(), match (drops, decoder_drops, mistimed) {
                (Some(d), Some(dd), Some(m)) => format!("{d}（解码 {dd}，mistimed {m}）"),
                (Some(d), Some(dd), None) => format!("{d}（解码 {dd}）"),
                (Some(d), None, Some(m)) => format!("{d}（mistimed {m}）"),
                (Some(d), None, None) => format!("{d}"),
                _ => dash(),
            }),
            ("音频编码".into(), audio_codec),
            ("采样率".into(), samplerate),
            ("声道".into(), channels),
            // Read speed back from mpv, not local state: if the
            // two ever diverge the overlay must show mpv's truth.
            ("播放速度".into(), format!("{:.2}x",
                self.get_property_double("speed").unwrap_or(self.speed))),
            ("视频同步".into(), self.get_property_string("video-sync").unwrap_or_else(dash)),
            ("丢帧策略".into(), self.get_property_string("framedrop").unwrap_or_else(dash)),
            ("刷新率覆盖".into(), match self.get_property_double("display-fps-override") {
                Some(v) if v > 0.0 => format!("{v:.2} Hz"),
                _ => dash(),
            }),
            ("音视频同步".into(), avsync),
            ("视频滤镜".into(), self.get_property_string("vf")
                .filter(|v| !v.is_empty()).unwrap_or_else(dash)),
            ("音频滤镜".into(), self.get_property_string("af").unwrap_or_else(dash)),
            ("缓存".into(), cache),
        ]
    }

    fn toggle_stats(&mut self) {
        self.set_stats_open(!self.stats_open, "toggle");
    }

    /// Single entry for F5 overlay visibility. The overlay is
    /// an independent popup window (like the menu): close is a
    /// synchronous ShowWindow(SW_HIDE), so it cannot ghost the
    /// way the in-window panel did. Keyboard-initiated: instant,
    /// no animation (animate skill). Every transition logs.
    fn set_stats_open(&mut self, open: bool, reason: &str) {
        let before = self.stats_open;
        if open && !before {
            // Mutual exclusion: opening stats closes the others.
            // A switch is not a user close: no dust, or it would
            // start only to be cancelled by show_popup below.
            self.close_menu_without_dust();
            self.set_settings_open_without_dust(false, "stats open");
            self.set_tuning_open_without_dust(false, "stats open");
            if !self.ensure_popup(PopupKind::Stats) {
                self.log(&format!("stats {before} -> {before} ({reason}: popup unavailable)"));
                return;
            }
            self.stats_open = true;
            self.stats_lines = self.collect_stats();
            self.stats_refreshed = Some(Instant::now());
            self.show_popup(PopupKind::Stats, self.layout.stats);
            self.redraw_stats();
        } else if !open && before {
            self.close_popup(PopupKind::Stats);
        }
        if before != self.stats_open {
            self.log(&format!("stats {before} -> {} ({reason})", self.stats_open));
        }
    }

    fn redraw_stats(&self) {
        if let (Some(glass), Some(popup)) = (&self.glass, &self.stats_popup) {
            if self.stats_open {
                let r = self.layout.stats;
                let local = ui::Rect::new(0.0, 0.0, r.w, r.h);
                glass.draw_stats(&popup.panel, local, r, &self.stats_lines, self.scale, self.settings.glass_opacity);
            }
        }
    }

    fn redraw_settings(&self) {
        self.redraw_settings_layers(true, true);
    }

    /// Backdrop-tick redraw: glass base only. The row layer
    /// is static between state changes (like the sidebar
    /// content), so the 12 ms tick no longer repaints every
    /// row and knob shader (build-new 99).
    fn redraw_settings_base_only(&self) {
        self.redraw_settings_layers(true, false);
    }

    /// Row layer only (wheel rebase / hover clear): the glass
    /// base underneath is untouched.
    pub(super) fn redraw_settings_content_only(&self) {
        self.redraw_settings_layers(false, true);
    }

    /// build-new 106: repaint the live knob layer at the
    /// presented scroll (snapshot carries scroll_now). Runs
    /// on every scroll tick frame and with every layered
    /// redraw; never while a capture is armed (the capture
    /// collapses to the full draw, knobs included) or while
    /// the page spring owns the panel.
    pub(super) fn redraw_settings_knobs(&self) {
        let (Some(glass), Some(popup)) = (&self.glass, &self.settings_popup) else {
            return;
        };
        if !self.settings_open || self.page_anim.is_some()
            || glass.any_capture_armed() {
            return;
        }
        let r = self.popup_rect(PopupKind::Settings);
        let local = ui::Rect::new(0.0, 0.0, r.w, r.h);
        let viewport = settings_content_rect(local, self.scale);
        if let Some(panel) = popup.knobs.borrow_mut().as_mut() {
            let _ = panel.resize_clipped(viewport, viewport.h,
                (28.0 * self.scale, 20.0 * self.scale));
            panel.set_offset(0.0, 0.0);
            glass.draw_settings_knobs(panel, local, r, &self.snapshot());
            panel.set_visible(true);
        }
    }

    fn redraw_settings_layers(&self, draw_base: bool, draw_content: bool) {
        // build-new 45: while the page spring runs, PSPage owns
        // the base panel pixels (240 Hz tick, latest backdrop);
        // a normal redraw (backdrop tick, hover) would stomp
        // the sliding frame with the landed page. The row layer
        // is hidden for the slide; settle/cancel redraws it.
        if self.page_anim.is_some() {
            self.redraw_name_resting();
            return;
        }
        let (Some(glass), Some(popup)) = (&self.glass, &self.settings_popup) else {
            return;
        };
        if !self.settings_open {
            return;
        }
        let r = self.popup_rect(PopupKind::Settings);
        let local = ui::Rect::new(0.0, 0.0, r.w, r.h);
        // Capture paths (dust / live dust / morph content) arm
        // the next draw: collapse to the old single full draw
        // so the capture is the whole panel, and never let the
        // name capsule consume the arm first.
        if glass.any_capture_armed() {
            // build-new 108: dust capture/live is offscreen, so
            // layers stay visible (hiding them blanked options
            // at assemble land / dissolve start). Only morph
            // content capture hides: its shader replays rows.
            if glass.content_capture_armed() {
                self.set_settings_layers_visible(false);
            }
            glass.draw_settings(&popup.panel, local, r, &self.snapshot());
            return;
        }
        self.redraw_name_resting();
        if popup.content.borrow().is_none() {
            // Layer creation failed at popup birth: old path.
            glass.draw_settings(&popup.panel, local, r, &self.snapshot());
            return;
        }
        let snap = self.snapshot();
        if draw_base {
            glass.draw_settings_base(&popup.panel, local, r, &snap);
        }
        if draw_content {
            let over = sidebar_overscan(self.scale);
            let page = self.settings_page.min(3);
            let base = if self.settings_scroll_anim.is_none()
                || self.settings_scroll_base_page.get() != page {
                // Settled: recenter the overscan buffer on the
                // target so the next wheel never rebases.
                let target = self.settings_scroll[page as usize]
                    .clamp(0.0, self.settings_max_scroll());
                self.settings_scroll_base.set(target);
                self.settings_scroll_base_page.set(page);
                target
            } else {
                self.settings_scroll_base.get()
            };
            let viewport = settings_content_rect(local, self.scale);
            let content_h = viewport.h + over * 2.0;
            // Knobs sample the backdrop at their drawn (base)
            // position: shift the client origin to match the
            // buffer coordinates the rows are painted in.
            let header = ui::settings_header_h(ui::sane_scale(self.scale));
            let content_client = ui::Rect::new(r.x, r.y - (over - header), r.w, r.h);
            if let Some(panel) = popup.content.borrow_mut().as_mut() {
                let _ = panel.resize_clipped(viewport, content_h,
                    (28.0 * self.scale, 20.0 * self.scale));
                glass.draw_settings_content(
                    panel, local, content_client, &snap, base, over,
                    popup.knobs.borrow().is_some());
                if self.settings_scroll_anim.is_none() {
                    panel.set_offset(0.0,
                        -(over + (self.settings_scroll_now() - base)));
                }
                panel.set_visible(true);
            }
            self.redraw_settings_knobs();
            self.sync_settings_scroll_thumb(false);
        }
        self.commit_dcomp("settings layers");
    }

    /// Place/draw the settings scrollbar thumb for the
    /// presented scroll. While a scroll animation owns its
    /// offset, only the pixels refresh; `pin` forces the
    /// offset (landing). Hidden when the page fits.
    pub(super) fn sync_settings_scroll_thumb(&self, pin: bool) {
        let (Some(glass), Some(popup)) = (&self.glass, &self.settings_popup) else {
            return;
        };
        let mut slot = popup.scroll_thumb.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let Some((ty, thumb_h)) =
            self.settings_thumb_geom(self.settings_scroll_now()) else {
            panel.set_visible(false);
            return;
        };
        let r = self.popup_rect(PopupKind::Settings);
        let rect = ui::Rect::new(r.w - 8.0 * self.scale, ty,
            3.0 * self.scale, thumb_h);
        let _ = panel.resize(rect);
        if pin || self.settings_scroll_anim.is_none() {
            panel.set_offset(rect.x, rect.y);
        }
        panel.set_visible(true);
        glass.draw_settings_scroll_thumb(panel, rect.w, rect.h, self.scale);
    }

    /// Show/hide the settings row layer + thumb together
    /// (hidden while the page spring owns the base panel).
    fn set_settings_layers_visible(&self, visible: bool) {
        if let Some(popup) = &self.settings_popup {
            if let Some(panel) = popup.content.borrow().as_ref() {
                panel.set_visible(visible);
            }
            if let Some(panel) = popup.knobs.borrow().as_ref() {
                panel.set_visible(visible);
            }
            if let Some(panel) = popup.scroll_thumb.borrow().as_ref() {
                panel.set_visible(visible
                    && self.settings_thumb_geom(self.settings_scroll_now()).is_some());
            }
            if !visible {
                if let Some(panel) = popup.hover.borrow().as_ref() {
                    panel.set_visible(false);
                }
            }
        }
        self.commit_dcomp("settings layers visible");
    }

    /// build-new 108: menu split layers visibility (page
    /// slide / morph capture own the base panel then).
    fn set_menu_layers_visible(&self, visible: bool) {
        if let Some(popup) = &self.menu_popup {
            if let Some(panel) = popup.content.borrow().as_ref() {
                panel.set_visible(visible);
            }
            if !visible {
                if let Some(panel) = popup.hover.borrow().as_ref() {
                    panel.set_visible(false);
                }
            }
        }
        self.commit_dcomp("menu layers visible");
    }

    // ---- build-new 105: F6 tuning panel ----
    // Top-anchored glass panel, 20 live sliders + reset.
    // Reuses the settings popup host end to end: morph neck
    // (app_morph), glass slider + glass_knob (glass.rs),
    // layered overscan scroll with DComp OffsetY (build-new
    // 99 recipe below), dust/normal fallbacks, capture/focus
    // cleanup. Only the scroll/drag state is its own.

    /// Panel geometry: top edge, horizontally centered.
    fn tuning_panel_rect(&self) -> ui::Rect {
        let s = ui::sane_scale(self.scale);
        let w = (520.0 * s).min((self.width as f32 - 32.0 * s).max(300.0 * s));
        let h = (680.0 * s).min((self.height as f32 * 0.86).max(320.0 * s));
        ui::Rect::new(((self.width as f32 - w) / 2.0).max(0.0), 0.0, w, h)
    }

    fn tuning_rows(&self) -> usize {
        crate::tuning::PANEL.len() + 1
    }

    fn tuning_max_scroll(&self) -> f32 {
        let h = self.popup_rect(PopupKind::Tuning).h;
        ui::settings_max_scroll(h, self.tuning_rows(), self.scale)
    }

    fn tuning_scroll_now(&self) -> f32 {
        let y = self.tuning_scroll_anim
            .map(|a| a.current())
            .unwrap_or(self.tuning_scroll);
        y.clamp(0.0, self.tuning_max_scroll())
    }

    fn tuning_view(&self, panel: ui::Rect) -> ui::Rect {
        ui::settings_scrolled(panel, self.tuning_scroll_now())
    }

    fn tuning_thumb_geom(&self, scroll: f32) -> Option<(f32, f32)> {
        let rect = self.popup_rect(PopupKind::Tuning);
        let s = ui::sane_scale(self.scale);
        let clip = settings_content_rect(
            ui::Rect::new(0.0, 0.0, rect.w, rect.h), self.scale);
        let max = self.tuning_max_scroll();
        if max <= 0.5 {
            return None;
        }
        let thumb = (clip.h * clip.h / (clip.h + max))
            .max(24.0 * s).min(clip.h);
        let ty = clip.y + (clip.h - thumb) * (scroll / max).clamp(0.0, 1.0);
        Some((ty, thumb))
    }

    fn redraw_tuning(&self) {
        self.redraw_tuning_layers(true, true);
    }

    fn redraw_tuning_base_only(&self) {
        self.redraw_tuning_layers(true, false);
    }

    fn redraw_tuning_content_only(&self) {
        self.redraw_tuning_layers(false, true);
    }

    /// build-new 106: tuning mirror of redraw_settings_knobs.
    fn redraw_tuning_knobs(&self) {
        let (Some(glass), Some(popup)) = (&self.glass, &self.tuning_popup) else {
            return;
        };
        if !self.tuning_open || glass.any_capture_armed() {
            return;
        }
        let r = self.popup_rect(PopupKind::Tuning);
        let local = ui::Rect::new(0.0, 0.0, r.w, r.h);
        let viewport = settings_content_rect(local, self.scale);
        if let Some(panel) = popup.knobs.borrow_mut().as_mut() {
            let _ = panel.resize_clipped(viewport, viewport.h,
                (28.0 * self.scale, 20.0 * self.scale));
            panel.set_offset(0.0, 0.0);
            glass.draw_tuning_knobs(panel, local, r, &self.snapshot());
            panel.set_visible(true);
        }
    }

    /// Mirror of redraw_settings_layers (build-new 99).
    fn redraw_tuning_layers(&self, draw_base: bool, draw_content: bool) {
        let (Some(glass), Some(popup)) = (&self.glass, &self.tuning_popup) else {
            return;
        };
        if !self.tuning_open {
            return;
        }
        let r = self.popup_rect(PopupKind::Tuning);
        let local = ui::Rect::new(0.0, 0.0, r.w, r.h);
        if glass.any_capture_armed() {
            if glass.content_capture_armed() {
                self.set_tuning_layers_visible(false);
            }
            glass.draw_tuning(&popup.panel, local, r, &self.snapshot());
            return;
        }
        if popup.content.borrow().is_none() {
            glass.draw_tuning(&popup.panel, local, r, &self.snapshot());
            return;
        }
        let snap = self.snapshot();
        if draw_base {
            glass.draw_tuning_base(&popup.panel, local, r, &snap);
        }
        if draw_content {
            let over = sidebar_overscan(self.scale);
            let base = if self.tuning_scroll_anim.is_none() {
                let target = self.tuning_scroll
                    .clamp(0.0, self.tuning_max_scroll());
                self.tuning_scroll_base.set(target);
                target
            } else {
                self.tuning_scroll_base.get()
            };
            let viewport = settings_content_rect(local, self.scale);
            let content_h = viewport.h + over * 2.0;
            let header = ui::settings_header_h(ui::sane_scale(self.scale));
            let content_client = ui::Rect::new(r.x, r.y - (over - header), r.w, r.h);
            if let Some(panel) = popup.content.borrow_mut().as_mut() {
                let _ = panel.resize_clipped(viewport, content_h,
                    (28.0 * self.scale, 20.0 * self.scale));
                glass.draw_tuning_content(
                    panel, local, content_client, &snap, base, over,
                    popup.knobs.borrow().is_some());
                if self.tuning_scroll_anim.is_none() {
                    panel.set_offset(0.0,
                        -(over + (self.tuning_scroll_now() - base)));
                }
                panel.set_visible(true);
            }
            self.redraw_tuning_knobs();
            self.redraw_hover_glass(PopupKind::Tuning);
            self.sync_tuning_scroll_thumb(false);
        }
        self.commit_dcomp("tuning layers");
    }

    fn sync_tuning_scroll_thumb(&self, pin: bool) {
        let (Some(glass), Some(popup)) = (&self.glass, &self.tuning_popup) else {
            return;
        };
        let mut slot = popup.scroll_thumb.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let Some((ty, thumb_h)) =
            self.tuning_thumb_geom(self.tuning_scroll_now()) else {
            panel.set_visible(false);
            return;
        };
        let r = self.popup_rect(PopupKind::Tuning);
        let rect = ui::Rect::new(r.w - 8.0 * self.scale, ty,
            3.0 * self.scale, thumb_h);
        let _ = panel.resize(rect);
        if pin || self.tuning_scroll_anim.is_none() {
            panel.set_offset(rect.x, rect.y);
        }
        panel.set_visible(true);
        glass.draw_settings_scroll_thumb(panel, rect.w, rect.h, self.scale);
    }

    fn set_tuning_layers_visible(&self, visible: bool) {
        if let Some(popup) = &self.tuning_popup {
            if let Some(panel) = popup.content.borrow().as_ref() {
                panel.set_visible(visible);
            }
            if let Some(panel) = popup.knobs.borrow().as_ref() {
                panel.set_visible(visible);
            }
            if let Some(panel) = popup.scroll_thumb.borrow().as_ref() {
                panel.set_visible(visible
                    && self.tuning_thumb_geom(self.tuning_scroll_now()).is_some());
            }
            if !visible {
                if let Some(panel) = popup.hover.borrow().as_ref() {
                    panel.set_visible(false);
                }
            }
        }
        self.commit_dcomp("tuning layers visible");
    }

    fn toggle_tuning(&mut self) {
        self.set_tuning_open(!self.tuning_open, "F6");
    }

    fn set_tuning_open(&mut self, open: bool, reason: &str) {
        self.set_tuning_open_inner(open, reason, true);
    }

    fn set_tuning_open_without_dust(&mut self, open: bool, reason: &str) {
        self.set_tuning_open_inner(open, reason, false);
    }

    /// Mirror of set_settings_open_inner: mutual exclusion,
    /// pre-draw twice, morph neck first, dust second, normal
    /// rise/fade last.
    fn set_tuning_open_inner(&mut self, open: bool, reason: &str, allow_dust: bool) {
        let before = self.tuning_open;
        if open && !before {
            self.close_menu_without_dust();
            self.set_settings_open_without_dust(false, "tuning open");
            self.set_stats_open(false, "tuning open");
            if !self.ensure_popup(PopupKind::Tuning) {
                self.log(&format!("tuning {before} -> {before} ({reason}: popup unavailable)"));
                return;
            }
            self.tuning_open = true;
            self.stop_tuning_scroll();
            self.tuning_scroll = 0.0;
            self.tuning_drag = None;
            self.tuning_hover = None;
            self.hover_glass = None;
            self.tuning_last_click = None;
            self.hover = Hit::None;
            self.wake_ui_for_popup();
            self.resample_backdrop_if_paused();
            let rect = self.tuning_panel_rect();
            self.tuning_rect = Some(rect);
            if let Some(popup) = self.tuning_popup.as_mut() {
                let _ = popup.panel.resize(ui::Rect::new(0.0, 0.0, rect.w, rect.h));
            }
            self.redraw_tuning();
            self.redraw_tuning();
            self.commit_dcomp("tuning pre-draw");
            unsafe { let _ = DwmFlush(); }
            let morph = self.try_morph_open(PopupKind::Tuning, rect);
            match morph.then_some(3.0)
                .or_else(|| self.try_dust_assemble(PopupKind::Tuning, rect)) {
                Some(duration) =>
                    self.show_popup_assembling(PopupKind::Tuning, rect, duration),
                None => {
                    self.show_popup(PopupKind::Tuning, rect);
                    self.redraw_tuning();
                }
            }
        } else if !open && before {
            self.close_popup_inner(PopupKind::Tuning, allow_dust);
        }
        if before != self.tuning_open {
            self.log(&format!("tuning {before} -> {} ({reason})", self.tuning_open));
        }
    }

    /// Row under the pointer, scroll applied; None = header /
    /// padding. Close button handled by caller geometry.
    fn tuning_row_at(&self, panel: ui::Rect, x: f32, y: f32) -> Option<usize> {
        ui::settings_in_view(panel, y, self.scale)
            .then(|| ui::settings_row_at(self.tuning_view(panel), x, y, self.scale))
            .flatten()
            .filter(|r| *r < self.tuning_rows())
    }

    /// Drag one slider: live value (glass uniforms read the
    /// tuning snapshot every draw; animation values are read
    /// at next trigger), panel + whole UI redrawn so glass
    /// changes show everywhere at once.
    fn set_tuning_slider(&mut self, row: usize, panel: ui::Rect, px: f32) {
        let Some(pp) = crate::tuning::PANEL.get(row) else { return };
        let Some((min, max, _)) = crate::tuning::panel_range(pp.key) else { return };
        let view = self.tuning_view(panel);
        let track = ui::slider_track(view, row, self.scale);
        let f = ui::track_fraction(track, px) as f32;
        crate::tuning::set_live(pp.key, min + (max - min) * f);
        self.redraw_tuning();
        // build-new 109: chevron/plus whites are offset-bound
        // to the highlight params; keep any open host in sync
        // while dragging (popups are mutually exclusive, so
        // this is normally a no-op safeguard).
        if self.settings_open { self.redraw_settings(); }
        if self.menu_rect.is_some() { self.redraw_menu(); }
        self.redraw_ui();
    }

    /// Release: atomic write-back to tuning.json.
    fn finish_tuning_drag(&mut self) {
        let Some(row) = self.tuning_drag.take() else { return };
        let ok = crate::tuning::persist();
        if let Some(pp) = crate::tuning::PANEL.get(row) {
            self.log(&format!(
                "tuning slider end row={row} {}={} persist={ok}",
                pp.key, crate::tuning::panel_value(pp.key)));
        }
    }

    /// build-new 106: is this press the second half of a
    /// double-click on the same slider row? OS double-click
    /// time and distance (DPI-aware), same row only.
    fn tuning_double_click(&self, row: usize, x: i32, y: i32) -> bool {
        let Some((last_row, when, cx, cy)) = self.tuning_last_click else {
            return false;
        };
        if last_row != row {
            return false;
        }
        let dbl_ms = unsafe { GetDoubleClickTime() } as u128;
        if when.elapsed().as_millis() > dbl_ms {
            return false;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let tol_x = (unsafe { GetSystemMetricsForDpi(SM_CXDOUBLECLK, dpi) } / 2).max(4);
        let tol_y = (unsafe { GetSystemMetricsForDpi(SM_CYDOUBLECLK, dpi) } / 2).max(4);
        (x - cx).abs() <= tol_x && (y - cy).abs() <= tol_y
    }

    /// build-new 106: double-click one slider row: that
    /// parameter alone back to default, live + persisted,
    /// every other value untouched. No marker dot (xue).
    fn tuning_reset_one(&mut self, row: usize) {
        let Some(pp) = crate::tuning::PANEL.get(row) else { return };
        let value = crate::tuning::reset_one(pp.key);
        let ok = crate::tuning::persist();
        self.log(&format!(
            "tuning reset one row={row} {}={value:?} persist={ok}", pp.key));
        self.redraw_tuning();
        self.redraw_ui();
    }

    fn tuning_reset(&mut self) {
        crate::tuning::reset_panel();
        let ok = crate::tuning::persist();
        self.log(&format!("tuning reset 20 params persist={ok}"));
        self.redraw_tuning();
        self.redraw_ui();
    }

    /// Wheel: identical distance/duration/ease and layered
    /// DComp OffsetY recipe as settings_wheel (build-new 99).
    fn tuning_wheel(&mut self, delta: i32) {
        if self.tuning_drag.is_some() {
            return;
        }
        let max = self.tuning_max_scroll();
        let step = (delta as f32 / 120.0) * crate::tuning::get().anim_wheel_step_px * self.scale
            * self.settings.wheel_scroll_multiplier as f32;
        let target = (self.tuning_scroll.min(max) - step).clamp(0.0, max);
        let from = self.tuning_scroll_now();
        if (target - from).abs() < 0.01 {
            return;
        }
        let had_hover = false; // 109: hover glass follows its row
        let duration_ms =
            (crate::tuning::get().anim_scroll_base_ms + (target - from).abs() * crate::tuning::get().anim_scroll_per_px).min(crate::tuning::get().anim_scroll_max_ms) as u32;
        let over = sidebar_overscan(self.scale);
        let layered = self.tuning_popup.as_ref()
            .map(|p| p.content.borrow().is_some()).unwrap_or(false);
        if layered {
            let base = self.tuning_scroll_base.get();
            if (target - base).abs() > over - 40.0 * self.scale
                || (from - base).abs() > over - 40.0 * self.scale {
                let new_base = target - (target - from).signum() * over * 0.35;
                self.tuning_scroll_base.set(new_base);
                self.redraw_tuning_content_only();
            } else if had_hover {
                self.redraw_tuning_content_only();
            }
            let base = self.tuning_scroll_base.get();
            if let Some(popup) = &self.tuning_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    panel.set_offset(0.0, -(over + (from - base)));
                }
                if let (Some(panel), Some((ty, _))) = (
                    popup.scroll_thumb.borrow().as_ref(),
                    self.tuning_thumb_geom(from),
                ) {
                    let r = self.popup_rect(PopupKind::Tuning);
                    panel.set_offset(r.w - 8.0 * self.scale, ty);
                }
            }
            self.commit_dcomp("tuning scroll pin");
            let log = self.paths.logs.join("app.log");
            if let Some(popup) = &self.tuning_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    glass::animate_deferred(
                        &self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                        -(over + (from - base)),
                        -(over + (target - base)),
                        duration_ms, &log);
                }
                if let (Some(panel), Some((ty_from, _)), Some((ty_to, _))) = (
                    popup.scroll_thumb.borrow().as_ref(),
                    self.tuning_thumb_geom(from),
                    self.tuning_thumb_geom(target),
                ) {
                    glass::animate_deferred(
                        &self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                        ty_from, ty_to, duration_ms, &log);
                }
            }
            self.commit_dcomp("tuning scroll");
        }
        self.tuning_scroll = target;
        self.tuning_scroll_anim = Some(AnimState {
            started: Instant::now(),
            from,
            to: target,
            duration_ms,
            linear: false,
        });
        self.start_tuning_scroll_tick();
    }

    fn start_tuning_scroll_tick(&mut self) {
        if self.tuning_scroll_tick.is_some() {
            return;
        }
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (run, pen, hwnd) = (running.clone(), pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while run.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pen.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_SETTINGS_SCROLL_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        self.tuning_scroll_tick = Some((running, pending));
    }

    fn on_tuning_scroll_tick(&mut self) {
        let Some((_, pending)) = &self.tuning_scroll_tick else { return };
        pending.store(false, Ordering::Release);
        if !self.tuning_open {
            self.stop_tuning_scroll_tick();
            return;
        }
        let done = self.tuning_scroll_anim
            .map(|a| a.started.elapsed().as_millis() >= a.duration_ms as u128)
            .unwrap_or(true);
        let layered = self.tuning_popup.as_ref()
            .map(|p| p.content.borrow().is_some()).unwrap_or(false);
        if done {
            self.stop_tuning_scroll();
            self.redraw_tuning();
        } else if !layered {
            self.redraw_tuning();
        } else {
            // build-new 106: live knob refraction per frame,
            // mirror of the settings scroll tick.
            self.redraw_tuning_knobs();
            self.follow_hover_glass(PopupKind::Tuning);
            self.commit_dcomp("tuning knob frame");
        }
    }

    fn stop_tuning_scroll_tick(&mut self) {
        self.tuning_scroll_anim = None;
        if let Some((running, _)) = self.tuning_scroll_tick.take() {
            running.store(false, Ordering::Release);
        }
    }

    fn stop_tuning_scroll(&mut self) {
        let was_animating = self.tuning_scroll_anim.is_some();
        self.stop_tuning_scroll_tick();
        if was_animating && self.tuning_open {
            let over = sidebar_overscan(self.scale);
            let base = self.tuning_scroll_base.get();
            if let Some(popup) = &self.tuning_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    panel.set_offset(0.0,
                        -(over + (self.tuning_scroll_now() - base)));
                }
            }
            self.sync_tuning_scroll_thumb(true);
            self.commit_dcomp("tuning scroll land");
        }
    }

    /// Point the IME composition + candidate windows at a
    /// self-drawn caret. Coordinates are client pixels of
    /// `hwnd`; without this the candidate box floats wherever
    /// the IME last left it (build-new 99).
    fn set_ime_caret(&self, hwnd: HWND, caret: (f32, f32), candidate: (f32, f32)) {
        unsafe {
            // build-new 100: both windows share the thread's
            // default HIMC (no per-window context was ever
            // created), and the IME interprets the form
            // coordinates in the client space of the window
            // the context is ASSOCIATED with, not the window
            // ImmGetContext was called on. Transfer the
            // association to the target window first, then
            // write exactly one set of coordinates in that
            // window's space. Writing both windows' spaces
            // into the shared HIMC (99) let the second write
            // (popup-local, ~36px) win and be read as
            // main-window coordinates: candidate box at the
            // far left edge.
            let mut source = hwnd;
            let mut himc = ImmGetContext(hwnd);
            if himc.is_invalid() && hwnd != self.hwnd {
                source = self.hwnd;
                himc = ImmGetContext(self.hwnd);
            }
            if himc.is_invalid() {
                return;
            }
            let _ = ImmAssociateContext(hwnd, himc);
            let comp = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: windows::Win32::Foundation::POINT {
                    x: caret.0.round() as i32,
                    y: caret.1.round() as i32,
                },
                rcArea: RECT::default(),
            };
            let _ = ImmSetCompositionWindow(himc, &comp);
            let cand = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_CANDIDATEPOS,
                ptCurrentPos: windows::Win32::Foundation::POINT {
                    x: candidate.0.round() as i32,
                    y: candidate.1.round() as i32,
                },
                rcArea: RECT::default(),
            };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(source, himc);
        }
    }

    /// Caret x inside an input capsule, mirroring
    /// draw_input_bar: text origin + measured width + 2,
    /// capped before the close glyph. build-new 101: the
    /// width includes the composition prefix up to the
    /// composition cursor, so the candidate window follows
    /// the inline caret while composing.
    fn input_caret_x(&self, bar: ui::Rect, text: &str, magnifier: bool) -> f32 {
        let s = ui::sane_scale(self.scale);
        let tx = if magnifier { 56.0 * s } else { 24.0 * s };
        let comp_prefix: String = self.ime_comp.chars()
            .take(self.ime_comp_cursor).collect();
        let shown = format!("{text}{comp_prefix}");
        let tw = self.glass.as_ref()
            .map(|g| g.measure_input_text(
                &shown, self.scale, (bar.w - 110.0 * s).max(10.0)))
            .unwrap_or(0.0);
        (bar.x + tx + tw + 2.0 * s).min(bar.right() - 44.0 * s)
    }

    /// Name capsule (build-new 100): write ONE position, in
    /// the client space of the window that actually holds
    /// focus (set_ime_caret transfers the shared HIMC
    /// association to match). Focus is forced to the
    /// settings popup when naming opens, but clicks can
    /// leave it on the main window; either way the
    /// composition/candidate boxes land beside the capsule
    /// instead of the far left edge (99 double-write bug).
    pub(super) fn update_name_ime(&self) {
        if !self.name_open {
            return;
        }
        let bar = self.name_bar_client();
        let caret_x = self.input_caret_x(bar, &self.name_text, false);
        let caret = (caret_x, bar.y + bar.h / 2.0);
        let candidate = (caret_x, bar.bottom() + 4.0 * self.scale);
        let popup_hwnd = self.popup_ref(self.name_host).map(|p| p.hwnd);
        let focus = unsafe { GetFocus() };
        if Some(focus) == popup_hwnd || (focus != self.hwnd && popup_hwnd.is_some()) {
            // Popup focus (or focus on neither, e.g. the IME
            // candidate window: naming belongs to the popup).
            let pop = self.popup_rect(self.name_host);
            self.set_ime_caret(popup_hwnd.unwrap(),
                (caret.0 - pop.x, caret.1 - pop.y),
                (candidate.0 - pop.x, candidate.1 - pop.y));
        } else {
            self.set_ime_caret(self.hwnd, caret, candidate);
        }
    }

    /// Search capsule: main-window client coordinates.
    pub(super) fn update_search_ime(&self) {
        if !self.search_open {
            return;
        }
        let bar = ui::sidebar_search_bar(self.layout.sidebar, self.scale);
        let caret_x = self.input_caret_x(bar, &self.search_text, true);
        self.set_ime_caret(self.hwnd,
            (caret_x, bar.y + bar.h / 2.0),
            (caret_x, bar.bottom() + 4.0 * self.scale));
    }

    /// build-new 101: ask the IME to keep its own composition
    /// window hidden (we draw the composition inline); the
    /// candidate window stays system-drawn. Sent once when a
    /// capsule opens, in case WM_IME_SETCONTEXT already ran
    /// with the floating-box flag before the capsule existed;
    /// handle_ime_message filters every later SETCONTEXT.
    fn ime_suppress_comp_window(&self, hwnd: HWND) {
        // Posted, not sent: no synchronous wnd_proc re-entry
        // while the open-click handler still holds &mut App.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_IME_SETCONTEXT,
                WPARAM(1), LPARAM(ISC_SHOWUICANDIDATEWINDOW as isize));
        }
    }

    fn clear_ime_comp(&mut self) {
        self.ime_comp.clear();
        self.ime_comp_cursor = 0;
    }

    /// Redraw whichever input capsule is open (composition
    /// state changed) and re-place the candidate window.
    fn refresh_input_capsule(&mut self) {
        if self.name_open {
            self.redraw_name_resting();
            self.update_name_ime();
        }
        if self.search_open {
            self.redraw_search_resting();
            self.update_search_ime();
        }
    }

    /// Read the current composition string + cursor from the
    /// IME context of `hwnd` into ime_comp / ime_comp_cursor.
    fn read_ime_comp(&mut self, hwnd: HWND) {
        unsafe {
            let mut source = hwnd;
            let mut himc = ImmGetContext(hwnd);
            if himc.is_invalid() && hwnd != self.hwnd {
                source = self.hwnd;
                himc = ImmGetContext(self.hwnd);
            }
            if himc.is_invalid() {
                return;
            }
            let bytes = ImmGetCompositionStringW(
                himc, GCS_COMPSTR, None, 0);
            let mut comp = String::new();
            let mut cursor_chars = 0usize;
            if bytes > 0 {
                let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
                let got = ImmGetCompositionStringW(
                    himc, GCS_COMPSTR,
                    Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                    bytes as u32);
                if got > 0 {
                    buf.truncate((got as usize).div_ceil(2));
                    // GCS_CURSORPOS counts WCHARs, not chars.
                    let cur_w = ImmGetCompositionStringW(
                        himc, GCS_CURSORPOS, None, 0);
                    let cur_w = if cur_w < 0 {
                        buf.len()
                    } else {
                        (cur_w as usize).min(buf.len())
                    };
                    cursor_chars = String::from_utf16_lossy(&buf[..cur_w])
                        .chars().count();
                    comp = String::from_utf16_lossy(&buf);
                }
            }
            let _ = ImmReleaseContext(source, himc);
            self.ime_comp = comp;
            self.ime_comp_cursor = cursor_chars
                .min(self.ime_comp.chars().count());
        }
    }

    /// build-new 102: read GCS_RESULTSTR (committed text) from
    /// the IME context of `hwnd`; empty when none.
    fn read_ime_result(&self, hwnd: HWND) -> String {
        unsafe {
            let mut source = hwnd;
            let mut himc = ImmGetContext(hwnd);
            if himc.is_invalid() && hwnd != self.hwnd {
                source = self.hwnd;
                himc = ImmGetContext(self.hwnd);
            }
            if himc.is_invalid() {
                return String::new();
            }
            let bytes = ImmGetCompositionStringW(
                himc, GCS_RESULTSTR, None, 0);
            let mut out = String::new();
            if bytes > 0 {
                let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
                let got = ImmGetCompositionStringW(
                    himc, GCS_RESULTSTR,
                    Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                    bytes as u32);
                if got > 0 {
                    buf.truncate((got as usize).div_ceil(2));
                    out = String::from_utf16_lossy(&buf);
                }
            }
            let _ = ImmReleaseContext(source, himc);
            out
        }
    }

    /// Insert committed IME text into whichever capsule is
    /// open, and arm the echo swallow for the same chars.
    fn commit_ime_result(&mut self, result: &str) {
        let text: String = result.chars()
            .filter(|c| !c.is_control()).collect();
        if text.is_empty() {
            return;
        }
        self.ime_swallow = text.clone();
        self.ime_swallow_at = Some(Instant::now());
        for ch in text.chars() {
            if self.name_open {
                self.name_char(ch);
            } else if self.search_open {
                self.search_char(ch);
            }
        }
    }

    /// True when `ch` is the echo of a just-committed result
    /// char (consumed once, 500ms window so a later legit
    /// keystroke of the same char is never eaten).
    pub(super) fn ime_echo_swallowed(&mut self, ch: char) -> bool {
        let fresh = self.ime_swallow_at
            .map(|at| at.elapsed().as_millis() < 500)
            .unwrap_or(false);
        if !fresh {
            self.ime_swallow.clear();
            self.ime_swallow_at = None;
            return false;
        }
        if self.ime_swallow.starts_with(ch) {
            self.ime_swallow.remove(0);
            if self.ime_swallow.is_empty() {
                self.ime_swallow_at = None;
            }
            return true;
        }
        false
    }

    /// build-new 101: inline composition. The composition
    /// string is read and drawn inside the capsule; the
    /// system floating composition box is suppressed by
    /// handling composition here (build-new 102), while the
    /// candidate window stays system-drawn beside the
    /// capsule. Commit is inserted from GCS_RESULTSTR with
    /// an echo swallow against WM_IME_CHAR/WM_CHAR, and
    /// composition keys (Esc,
    /// Backspace, arrows, Enter) are consumed by the IME as
    /// VK_PROCESSKEY, never reaching the capsule's own
    /// close/create handling.
    fn handle_ime_message(&mut self, hwnd: HWND, msg: u32,
                          wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_IME_SETCONTEXT => {
                // Filter EVERY setcontext while a capsule is
                // open: association transfers and activation
                // changes resend it with default flags.
                let flags = (lparam.0 as u32)
                    & !ISC_SHOWUICOMPOSITIONWINDOW
                    | ISC_SHOWUICANDIDATEWINDOW;
                unsafe {
                    DefWindowProcW(hwnd, msg, wparam,
                        LPARAM(flags as isize))
                }
            }
            // build-new 102: START/COMPOSITION/END are handled
            // here and NOT passed to DefWindowProcW: its default
            // handling draws the system composition floating
            // box, and Microsoft Pinyin (TSF compat layer)
            // ignores the ISC_SHOWUICOMPOSITIONWINDOW flag
            // cleared in SETCONTEXT, so 101 showed both the
            // inline composition and the system box. The
            // candidate window still comes from WM_IME_NOTIFY
            // via DefWindowProcW below.
            WM_IME_STARTCOMPOSITION => {
                self.clear_ime_comp();
                self.refresh_input_capsule();
                LRESULT(0)
            }
            WM_IME_COMPOSITION => {
                // Result first, then the (possibly new/empty)
                // composition string: one message can carry both.
                if lparam.0 as u32 & GCS_RESULTSTR.0 != 0 {
                    let result = self.read_ime_result(hwnd);
                    self.commit_ime_result(&result);
                }
                self.read_ime_comp(hwnd);
                // Candidate window follows the inline caret
                // on every composition change.
                self.refresh_input_capsule();
                LRESULT(0)
            }
            WM_IME_ENDCOMPOSITION => {
                self.clear_ime_comp();
                self.refresh_input_capsule();
                LRESULT(0)
            }
            // Echo of a result we already inserted: swallow so
            // the char never commits twice. A non-echo
            // WM_IME_CHAR still goes to DefWindowProcW and
            // becomes WM_CHAR as before (no lost text).
            WM_IME_CHAR if char::from_u32(wparam.0 as u32)
                .map(|ch| self.ime_echo_swallowed(ch))
                .unwrap_or(false) => {
                LRESULT(0)
            }
            // Defensive: an Esc delivered as WM_IME_CHAR while
            // composing must cancel composition only, never
            // close the capsule via WM_CHAR.
            WM_IME_CHAR if wparam.0 == 0x1b && !self.ime_comp.is_empty() => {
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Folder playlist via the in-memory scan cache. Cache
    /// hit requires same dir, unchanged dir mtime, and the
    /// file itself present (a just-added file forces rescan).
    fn playlist_for_file(&mut self, file: &std::path::Path) -> Vec<PlaylistItem> {
        let dir = file.parent().map(|d| d.to_path_buf());
        let mtime = dir.as_ref()
            .and_then(|d| std::fs::metadata(d).ok())
            .and_then(|m| m.modified().ok());
        if let (Some(dir), Some((cdir, cmtime, items))) = (&dir, &self.folder_cache) {
            if same_path(cdir, dir) && *cmtime == mtime
                && items.iter().any(|i| same_path(&i.path, &file)) {
                let mut items = items.clone();
                ui::sort_items(&mut items, self.settings.sidebar_sort);
                return items;
            }
        }
        let items = ui::scan_folder(file, self.settings.sidebar_sort);
        if let Some(dir) = dir {
            self.folder_cache = Some((dir, mtime, items.clone()));
        }
        items
    }

    fn load_m3u(&mut self, file: PathBuf) {
        self.close_search();
        let Ok(text) = std::fs::read_to_string(&file) else {
            self.log(&format!("m3u unreadable {}", file.display()));
            return;
        };
        let items = ui::parse_m3u(&text, &file);
        if items.is_empty() {
            self.log(&format!("m3u no channels {}", file.display()));
            return;
        }
        // build-new 115: live list lives on the folder page;
        // swap real pages if favorites was showing.
        self.stop_sidebar_page_anim(false);
        if self.favorites_mode {
            self.swap_sidebar_pages();
        }
        self.live_mode = true;
        self.playlist = items;
        self.current_file = Some(file);
        self.sidebar_page_identity = self.sidebar_page_identity_for(false);
        self.sidebar_page_initialized = true;
        self.pin_sidebar_pages();
        self.sidebar_scroll = 0.0;
        self.refresh_sidebar_row_heights();
        self.set_sidebar_revealed(true, "m3u");
        self.load_channel(0);
    }

    fn load_channel(&mut self, index: usize) {
        let Some(item) = self.playlist.get(index).cloned() else { return };
        let Some(url) = item.url.clone() else { return };
        // build-new 61: live rewind cache in RAM only.
        // demuxer-max-back-bytes is the retained-window cap
        // (settings 2-20 GB); mpv evicts oldest packets past
        // it. Forward cache stays small. No resume/favorites.
        self.live_start_pos.set(None);
        self.live_edge_pos.set(0.0);
        self.live_started_at.set(None);
        self.command("set cache yes");
        self.command("set cache-on-disk no");
        self.command(&format!(
            "set demuxer-max-back-bytes {}",
            (self.settings.live_rewind_gb * 1_073_741_824.0) as u64));
        self.command("set demuxer-max-bytes 419430400");
        self.command("set cache-secs 10");
        self.command("set demuxer-readahead-secs 10");
        self.command("set demuxer-hysteresis-secs 0");
        self.command("set demuxer-seekable-cache yes");
        self.command("set resume-playback no");
        self.pending_seek.set(None);
        self.command_args(&["loadfile", &url, "replace"]);
        self.set_property_flag("pause", false);
        self.eof_seen = false;
        self.load_failed = false;
        self.gap_index = None;
        self.current_index = Some(index);
        self.sync_sidebar_scroll(true);
        self.apply_panel_offsets();
        if !self.suite_wake_suppressed() {
            self.show_ui();
        }
        self.redraw_ui();
        self.set_title(&format!("{} - GlassView Player", item.name));
    }

    fn load_file(&mut self, file: PathBuf) {
        // build-new 58: m3u = live channel list, read-only.
        if self.search_open
            && !self.playlist.iter().any(|i| same_path(&i.path, &file)) {
            self.close_search();
        }
        if file.extension().and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("m3u")) {
            self.load_m3u(file);
            return;
        }
        if self.live_mode {
            // Leaving live: restore local-file cache behaviour
            // incl. the 100 MiB back-bytes cap (61).
            self.live_mode = false;
            self.live_start_pos.set(None);
            self.command("set cache yes");
            self.command("set demuxer-max-back-bytes 104857600");
            self.command("set demuxer-seekable-cache auto");
            self.apply_cache_secs();
        }
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.to_string_lossy().into_owned());
        let file_str = file.to_string_lossy().into_owned();
        self.pending_seek.set(None);
        self.eof_seen = false;
        self.load_failed = false;
        self.gap_index = None;
        if self.favorite_anim.is_some() {
            self.finish_star_anim();
        }
        self.cancel_row_anim();
        // build-new 68: same list = animate; new list = snap.
        let same_list = self.playlist.iter().any(|i| same_path(&i.path, &file));
        let was_favorites = self.favorites_mode;
        let old_scroll = self.sidebar_display_scroll();
        // build-new 77: same list (plain folder view, no
        // search filter) keeps playlist + row heights as-is;
        // rebuilding 1164 rows on every click was pure stall.
        // build-new 96: while searching, the clicked file is in
        // the filtered list; rebuilding would drop the filter.
        let keep_list = same_list && (self.search_open || !self.favorites_mode);
        if self.favorites_mode && !same_list {
            // Playing outside favorites exits favorites view:
            // swap to the folder real page (115), then rebuild.
            self.switch_sidebar_page(false);
        }
        if keep_list {
            // playlist unchanged
        } else if self.favorites_mode {
            self.playlist = self.favorites_items();
            self.refresh_sidebar_row_heights();
        } else {
            self.playlist = self.playlist_for_file(&file);
            self.refresh_sidebar_row_heights();
        }
        self.current_index = self.playlist.iter().position(|i| same_path(&i.path, &file));
        let slide = same_list && was_favorites == self.favorites_mode
            && self.sidebar_on_screen() && self.current_index.is_some();
        if !slide {
            self.highlight.set(None);
        }
        let mut target = None;
        if let Some(idx) = self.current_index.filter(|i| *i < self.sidebar_row_heights.len()) {
            let view = (self.layout.sidebar.h - ui::sidebar_header_h(self.scale)).max(0.0);
            let centered = ui::clamp_scroll(
                self.layout.sidebar,
                ui::sidebar_row_top(&self.sidebar_row_heights, idx)
                    - (view - self.sidebar_row_heights[idx]) / 2.0,
                &self.sidebar_row_heights, self.scale);
            if slide {
                // Far jumps start one viewport away so the
                // glide stays inside the pre-drawn buffer.
                self.sidebar_scroll = ui::clamp_scroll(
                    self.layout.sidebar, old_scroll.clamp(centered - view, centered + view),
                    &self.sidebar_row_heights, self.scale);
                target = Some(centered);
            } else {
                self.sidebar_scroll = centered;
            }
        }
        self.current_file = Some(file);
        if !self.favorites_mode {
            self.sidebar_page_identity = self.sidebar_page_identity_for(false);
            self.sidebar_page_initialized = true;
        }
        // 117: parked folder page header tracks the new
        // current folder even while favorites is showing.
        self.refresh_sidebar_headers();
        self.thumb_window_key = None;
        // Let the video open first; the 5 s cap covers files
        // that never report a first frame.
        self.thumb_hold = Some(Instant::now() + std::time::Duration::from_secs(5));
        self.sync_thumb_pause();
        if let Some(centered) = target {
            // Redraw at the old position without snapping the
            // frame, then glide list and frame together.
            self.highlight_hold.set(true);
            self.sync_sidebar_scroll(true);
            self.scroll_ms_override = Some(crate::tuning::get().anim_center_ms as u32);
            self.set_sidebar_scroll(centered, true);
            self.scroll_ms_override = None;
            self.highlight_hold.set(false);
            self.place_highlight(Some(crate::tuning::get().anim_center_ms as u32));
        } else {
            self.sync_sidebar_scroll(true);
        }
        // build-new 77: animation armed + committed first,
        // then the async loadfile queues behind it. Rapid
        // clicks queue multiple loadfiles; mpv replace means
        // only the last actually opens. Thumbnails defer to
        // poll_thumbs after the post-load hold (no sync
        // request on the click path).
        self.commit_dcomp("load_file animation arm");
        // build-new 79: warm the OS cache with the file header
        // on a side thread so mpv's open (far seek on an HDD)
        // hits cache for the container probe; also queue the
        // selected +/-2 thumbnails now (exempt from the hold)
        // instead of after the first frame.
        {
            let header_path = self.current_file.clone().unwrap_or_default();
            let _ = std::thread::Builder::new()
                .name("glassview-preread".into())
                .spawn(move || {
                    use std::io::Read;
                    if let Ok(mut f) = std::fs::File::open(&header_path) {
                        let mut buf = vec![0u8; 1 << 20];
                        let _ = f.read(&mut buf);
                    }
                });
        }
        self.request_thumbs();
        self.command_args(&["loadfile", &file_str, "replace"]);
        self.set_property_flag("pause", false);
        // Favorite button opacity was pinned 0 at startup (no
        // file yet) and show_ui() early-returns while the UI is
        // already visible, so it never came back (build #22:
        // favorites mode looked unimplemented - the button was
        // simply invisible). Re-apply offsets on every load.
        self.apply_panel_offsets();
        if !self.suite_wake_suppressed() {
            self.show_ui();
        }
        self.log(&format!(
            "favorite button visible={} rect=({:.0},{:.0},{:.0}x{:.0}) favorites={} mode={}",
            self.ui_visible, self.layout.favorite_btn.x, self.layout.favorite_btn.y,
            self.layout.favorite_btn.w, self.layout.favorite_btn.h,
            self.favorites.count(), self.favorites_mode));
        if slide {
            // Same list: sidebar content is animating on its
            // compositor layers; only control bar + header
            // need fresh pixels.
            self.redraw_control();
            self.redraw_sidebar_frame();
        } else {
            self.redraw_ui();
        }
        self.set_title(&format!("{name} - GlassView Player"));
    }

    fn set_title(&self, title: &str) {
        let w = wide(title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(w.as_ptr()));
        }
    }

    fn update_title(&self) {
        if self.load_failed {
            return;
        }
        if self.live_mode { return; }
        let Some(file) = &self.current_file else {
            return;
        };
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        let dur = self.get_property_double("duration").unwrap_or(0.0);
        let paused = if self.get_property_flag("pause") {
            " [已暂停]"
        } else {
            ""
        };
        self.set_title(&format!(
            "{name} - {} / {}{paused} - GlassView Player [{BUILD_ID}]",
            gesture::format_time(pos),
            gesture::format_time(dur)
        ));
    }

    fn toggle_pause(&mut self) {
        // keep-open holds the last frame; unpausing there would
        // re-pause at once, so restart from the beginning instead.
        // eof_seen stays set until check_eof observes eof=false.
        if self.current_file.is_some() && self.get_property_flag("eof-reached") {
            self.command_args(&["seek", "0", "absolute"]);
            self.set_property_flag("pause", false);
            self.update_title();
            self.redraw_ui();
            return;
        }
        let paused = self.get_property_flag("pause");
        self.set_property_flag("pause", !paused);
        self.update_title();
        self.redraw_ui();
    }

    /// build-new 61: retained live window (start, end) in
    /// stream time. Prefers mpv seekable-ranges; falls back
    /// to tracked start/edge (edge = pos + cache duration).
    fn live_window(&self) -> (f64, f64) {
        // build-new 62: clamp to what could actually have been
        // retained since tuning in. HLS seekable-ranges /
        // cache-duration can report the server DVR window or
        // an absolute time axis (fake ~10h after 33s watched),
        // which pinned the knob at the far left and made the
        // bar unclickable. Retained width can never exceed
        // wall-clock time since first frame + forward cache.
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        if pos > 0.0 && self.live_start_pos.get().is_none() {
            self.live_start_pos.set(Some(pos));
            self.live_started_at.set(Some(Instant::now()));
        }
        let first = self.live_start_pos.get().unwrap_or(pos);
        let watched = self.live_started_at.get()
            .map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        let max_edge = first + watched + 20.0;
        let cache_dur = self.get_property_double("demuxer-cache-duration")
            .unwrap_or(0.0).clamp(0.0, watched + 20.0);
        let edge = (pos + cache_dur).max(self.live_edge_pos.get())
            .max(pos).min(max_edge.max(pos));
        self.live_edge_pos.set(edge);
        let floor = (edge - watched - 20.0).max(first - 5.0).min(pos);
        if let Some(state) = self.get_property_string("demuxer-cache-state") {
            if let Some((s, e)) = parse_seekable_ranges(&state) {
                // Intersect with the plausible retained span;
                // a range on another time axis intersects to
                // nothing useful and is discarded.
                let s = s.max(floor);
                let e = e.min(edge.max(pos));
                if e > s && s <= pos && e >= pos {
                    return (s, e.max(pos + 0.5));
                }
            }
        }
        (floor.min(pos), edge.max(pos + 0.5))
    }

    fn seek_relative(&mut self, seconds: f64) {
        self.pending_seek.set(None);
        self.eof_seen = false;
        if self.live_mode {
            let pos = self.get_property_double("time-pos").unwrap_or(0.0);
            let target = clamp_live_target(pos + seconds, self.live_window());
            self.command_args(&["seek", &format!("{target:.3}"), "absolute+exact"]);
        } else {
            self.command_args(&["seek", &format!("{seconds}"), "relative", "exact"]);
        }
        self.redraw_control();
    }

    fn set_volume(&mut self, volume: f64) {
        let volume = gesture::clamp_volume(volume);
        self.settings.volume = volume;
        self.set_property_double("volume", volume);
    }

    fn adjust_volume(&mut self, delta: f64) {
        let current = self
            .get_property_double("volume")
            .unwrap_or(self.settings.volume);
        self.set_volume(current + delta);
        self.redraw_control();
    }

    fn toggle_mute(&mut self) {
        let muted = !self.get_property_flag("mute");
        self.settings.muted = muted;
        self.set_property_flag("mute", muted);
        self.redraw_control();
    }

    fn set_speed(&mut self, speed: f64) {
        self.speed_ramp = None;
        unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_SPEED_RAMP); }
        self.apply_speed(speed, true);
    }

    /// Hold-speed ramp: ~96 ms in 12 steps of 8 ms
    /// (build-new 10; was 12x16ms) instead of a 1x<->3x jump.
    /// First step applies
    /// immediately for responsiveness; releasing mid-ramp
    /// reverses from the current speed. Same logic at every
    /// resolution (no <=1080p framedrop special case).
    fn ramp_speed(&mut self, target: f64) {
        let target = ui::clamp_speed(target);
        if (target - self.speed).abs() < 0.001 {
            self.set_speed(target);
            return;
        }
        self.speed_ramp = Some(SpeedRamp { from: self.speed, to: target, step: 0 });
        self.log(&format!("speed ramp {:.2} -> {:.2}", self.speed, target));
        self.speed_ramp_tick();
    }

    fn speed_ramp_tick(&mut self) {
        let Some(mut ramp) = self.speed_ramp else { return };
        ramp.step += 1;
        let done = ramp.step >= crate::tuning::get().anim_speed_ramp_steps as u32;
        let speed = if done { ramp.to } else {
            ramp.from + (ramp.to - ramp.from) * ramp.step as f64 / crate::tuning::get().anim_speed_ramp_steps as u32 as f64
        };
        self.speed_ramp = if done { None } else { Some(ramp) };
        self.apply_speed(speed, done);
        if !done {
            unsafe { SetTimer(Some(self.hwnd), TIMER_SPEED_RAMP, crate::tuning::get().anim_speed_ramp_step_ms as u32, None); }
        }
    }

    fn apply_speed(&mut self, speed: f64, verbose: bool) {
        let speed = ui::clamp_speed(speed);
        // Unified framedrop at all resolutions; only send on
        // actual mode change (crossing 1.5x once during ramp).
        let mode = ui::framedrop_mode(speed);
        if mode != self.framedrop_mode && self.command(&format!("set framedrop {mode}")) {
            self.framedrop_mode = mode;
        }
        self.speed = speed;
        self.last_speed_change = Some(Instant::now());
        self.rate_sample = None;
        self.set_property_double("speed", speed);
        if verbose {
            // build-new 77: set is async; cache holds the
            // optimistic value, PROPERTY_CHANGE confirms.
            self.log(&format!("set_speed {speed:.2} queued (async)"));
        }
        self.sync_thumb_pause();
        if let Some(worker) = &self.thumb_worker {
            worker.set_throttled(speed > 1.0);
        }
        self.redraw_control();
    }

    /// Re-report the current monitor's refresh rate to mpv
    /// (display change / fullscreen move to another monitor).
    fn refresh_display_fps(&self) {
        if let Some(hz) = display_refresh_hz(self.hwnd) {
            self.command(&format!("set display-fps-override {hz:.3}"));
        }
    }

    /// Drain mpv events (called on the UI thread via WM_MPV_EVENT).
    fn drain_events(&mut self) {
        loop {
            let event = match &self.mpv {
                Some(mpv) => unsafe { (mpv.loaded.api.wait_event)(mpv.handle, 0.0) },
                None => return,
            };
            if event.is_null() {
                return;
            }
            let (event_id, error, reply, data) = unsafe { ((*event).event_id, (*event).error, (*event).reply_userdata, (*event).data) };
            match event_id {
                MPV_EVENT_NONE => return,
                MPV_EVENT_COMMAND_REPLY => {
                    let cmd = self.cmd_pending.borrow_mut().remove(&reply);
                    // build-new 80: AMF calibration happens here,
                    // after mpv actually executed the vf command.
                    let amf_target = self.amf_pending.borrow_mut().remove(&reply);
                    if let Some(target) = amf_target {
                        self.calibrate_amf(target, error);
                    }
                    if error < 0 {
                        let text = match &self.mpv {
                            Some(mpv) => error_text(&mpv.loaded.api, error),
                            None => format!("error {error}"),
                        };
                        self.log(&format!("mpv command '{}' failed rc={error} {text}",
                            cmd.as_deref().unwrap_or("?")));
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE if !data.is_null() => {
                    let prop = unsafe { &*(data as *const mpv_event_property) };
                    if !prop.name.is_null() {
                        let name = unsafe { std::ffi::CStr::from_ptr(prop.name) }
                            .to_string_lossy().into_owned();
                        let mut cache = self.prop_cache.borrow_mut();
                        match prop.format {
                            MPV_FORMAT_DOUBLE if !prop.data.is_null() => {
                                let v = unsafe { *(prop.data as *const f64) };
                                if let Some(key) = HOT_DOUBLES.iter().find(|n| **n == name) {
                                    cache.doubles.insert(key, v);
                                    if name == "time-pos" {
                                        cache.pos_at = Some((v, Instant::now()));
                                    }
                                }
                            }
                            MPV_FORMAT_FLAG if !prop.data.is_null() => {
                                let v = unsafe { *(prop.data as *const i32) } != 0;
                                if let Some(key) = HOT_FLAGS.iter().find(|n| **n == name) {
                                    cache.flags.insert(key, v);
                                }
                            }
                            MPV_FORMAT_STRING if !prop.data.is_null() => {
                                let ptr = unsafe { *(prop.data as *const *const std::ffi::c_char) };
                                if !ptr.is_null() {
                                    let v = unsafe { std::ffi::CStr::from_ptr(ptr) }
                                        .to_string_lossy().into_owned();
                                    if let Some(key) = HOT_STRINGS.iter().find(|n| **n == name) {
                                        cache.strings.insert(key, v);
                                    }
                                }
                            }
                            MPV_FORMAT_NONE => {
                                // Property became unavailable
                                // (e.g. duration between files).
                                if let Some(key) = HOT_DOUBLES.iter().find(|n| **n == name) {
                                    cache.doubles.remove(key);
                                    if name == "time-pos" { cache.pos_at = None; }
                                }
                                if let Some(key) = HOT_STRINGS.iter().find(|n| **n == name) {
                                    cache.strings.remove(key);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                MPV_EVENT_PLAYBACK_RESTART => {
                    // build-new 88: fallback if video params
                    // arrived late (streams); no-op when the
                    // user AMF switch is off or state unchanged.
                    self.check_amf_auto_disable();
                    self.render_frame_forced();
                    if self.thumb_hold.is_some() {
                        let soon = Instant::now() + std::time::Duration::from_millis(400);
                        self.thumb_hold = self.thumb_hold.map(|at| at.min(soon));
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    self.check_amf_auto_disable();
                    self.update_title();
                    self.render_frame();
                }
                MPV_EVENT_END_FILE => {
                    let (reason, end_error) = if data.is_null() {
                        (0, error)
                    } else {
                        let end = unsafe { &*(data as *const mpv_event_end_file) };
                        (end.reason, end.error)
                    };
                    if reason == MPV_END_FILE_REASON_ERROR {
                        let msg = match &self.mpv {
                            Some(mpv) => error_text(&mpv.loaded.api, end_error),
                            None => format!("error {end_error}"),
                        };
                        self.load_failed = true;
                        self.set_title(&format!("打开失败：{msg} - GlassView Player"));
                        let log = self.paths.logs.join("app.log");
                        glass::append_log(&log, &format!("load failed: {msg}"));
                    } else if reason == MPV_END_FILE_REASON_EOF {
                        // Sequential: advance in sidebar order.
                        // LoopOne never reaches here (loop-file=inf
                        // loops inside mpv). After the last item,
                        // keep-open holds the last frame and we stop.
                        let next = if self.settings.playback_mode == PlaybackMode::Sequential {
                            self.next_sequential()
                        } else {
                            None
                        };
                        match next {
                            Some(idx) => self.play_index(idx),
                            None => {
                                self.set_property_flag("pause", true);
                                self.update_title();
                                self.redraw_ui();
                            }
                        }
                    }
                }
                MPV_EVENT_LOG_MESSAGE if !data.is_null() => {
                    // Cap per session so a broken file cannot flood.
                    if self.mpv_log_lines < 500 {
                        self.mpv_log_lines += 1;
                        let m = unsafe { &*(data as *const mpv_event_log_message) };
                        let text = |p: *const std::ffi::c_char| if p.is_null() {
                            String::new()
                        } else {
                            unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
                        };
                        self.log(&format!("mpv warn/error {} [{}] {}",
                            text(m.level), text(m.prefix), text(m.text).trim_end()));
                    }
                }
                MPV_EVENT_SHUTDOWN => return,
                _ => {}
            }
        }
    }

    // ---- window / rendering ------------------------------------------

    fn render_frame(&mut self) {
        // Per-frame hold watchdog: WM_TIMER is low priority and
        // can starve behind frame messages at high speed, so
        // also poll the physical key on every frame.
        self.poll_hold_key("frame");
        self.render_frame_inner(false, false);
    }

    /// Force mpv to redraw the current frame even with no new-frame
    /// flag. Required after swap-chain ResizeBuffers (resize /
    /// fullscreen / DPI change): the back buffer is discarded, and
    /// while paused mpv produces no new frame, so the normal
    /// update-flag path would present black until playback resumes.
    /// mpv keeps the last frame and re-renders it at the new size
    /// when render is called explicitly.
    fn render_frame_forced(&mut self) {
        self.render_frame_inner(true, false);
    }

    /// build-new 82: Present one dark frame before the window
    /// is first shown, so DWM never composites the transparent
    /// video swap chain over the HWND background (white flash).
    fn present_dark_frame(&mut self) {
        if let Ok(tex) = unsafe { self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) } {
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if unsafe { self.device.CreateRenderTargetView(&tex, None, Some(&mut rtv)) }.is_ok() {
                if let Some(rtv) = rtv {
                    unsafe {
                        self.context.ClearRenderTargetView(&rtv, &[0.05, 0.05, 0.07, 1.0]);
                        let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
                    }
                }
            }
        }
    }

    /// build-new 32: forced render + unconditional backdrop
    /// capture, without the post-capture panel redraw. Used
    /// before opening menu/settings while paused: no glass
    /// surface is on screen yet, so the normal capture gate
    /// skipped the capture and the popup sampled a stale
    /// frame; and redrawing visible panels mid-open flashed.
    /// The caller draws the popup itself right after.
    fn render_frame_forced_capture(&mut self) {
        self.render_frame_inner(true, true);
    }

    fn render_frame_inner(&mut self, force: bool, force_capture: bool) {
        let back_buffer: ID3D11Texture2D = match unsafe { self.swap_chain.GetBuffer(0) } {
            Ok(tex) => tex,
            Err(_) => return,
        };
        // mpv renders straight to the swap-chain back buffer
        // (build #28 path; the #29 glass shader was removed
        // for performance - backdrop capture below is the
        // only glass cost, throttled ~25Hz, UI visible only).
        let target: &ID3D11Texture2D = &back_buffer;

        let mut rendered = false;
        if let Some(mpv) = &self.mpv {
            let flags = unsafe { (mpv.loaded.api.render_context_update)(mpv.render) };
            if force || flags & MPV_RENDER_UPDATE_FRAME != 0 {
                let mut fbo = mpv_d3d11_fbo {
                    tex: target.as_raw(),
                };
                let mut block: i32 = 0;
                let mut params = [
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_D3D11_FBO,
                        data: &mut fbo as *mut _ as *mut c_void,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                        data: &mut block as *mut _ as *mut c_void,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_INVALID,
                        data: std::ptr::null_mut(),
                    },
                ];
                unsafe {
                    (mpv.loaded.api.render_context_render)(mpv.render, params.as_mut_ptr());
                }
                rendered = true;
            }
        }
        if !rendered && !force && self.current_file.is_some() {
            // No new frame: do not Present. The old code presented
            // (sync interval 1) on every queued frame message, so
            // stale messages each blocked the UI thread for a
            // vsync — at high speed that queue never drained and
            // playback/input stuttered (build #10).
            return;
        }
        if !rendered && (force || self.current_file.is_none()) {
            // Idle: clear to a dark glass-friendly tone.
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if unsafe {
                self.device
                    .CreateRenderTargetView(target, None, Some(&mut rtv))
            }
            .is_ok()
            {
                if let Some(rtv) = rtv {
                    unsafe {
                        self.context
                            .ClearRenderTargetView(&rtv, &[0.05, 0.05, 0.07, 1.0]);
                    }
                }
            }
        }

        // Backdrop capture: sample the frame just rendered
        // (before Present flips the back buffer away), throttled
        // to ~25Hz and only while glass surfaces are on screen.
        // Quarter-res downscale + Gaussian blur is GPU work on
        // the D2D context; the 240Hz Present path is untouched
        // and playback never waits on it beyond the throttle.
        let mut backdrop_captured = false;
        if (rendered || force)
            && (force_capture
                || ((self.ui_visible || self.magnifier_enabled || self.settings.sidebar_pinned
                    || self.sidebar_on_screen() || self.window_on_screen()
                    || self.favorite_on_screen() || self.settings_btn_on_screen()
                    || self.popup_open().is_some() || self.stats_open
                    || self.dust_live.is_some() || self.morph.is_some())
                    && self.last_backdrop_capture
                        .map(|at| at.elapsed() >= BACKDROP_MIN_INTERVAL)
                        .unwrap_or(true)))
        {
            if let Some(glass) = &self.glass {
                backdrop_captured = glass.capture_backdrop(&back_buffer, self.width, self.height, self.settings.glass_render_scale);
                if backdrop_captured {
                    self.last_backdrop_capture = Some(Instant::now());
                }
            }
        }
        unsafe {
            // Sync interval 0: this is a composition swap chain,
            // DWM composites at vsync anyway (no tearing), and
            // Present(1) only blocked the UI thread waiting for
            // vblank/buffer space at high frame rates.
            let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
        }
        if rendered {
            self.presents += 1;
        }
        if let Some(mpv) = &self.mpv {
            unsafe { (mpv.loaded.api.render_context_report_swap)(mpv.render) };
        }
        if backdrop_captured {
            if !force_capture {
                self.redraw_backdrop_panels();
            }
            // build-new 27: 12 ms live shared-texture feed.
            self.tick_dust_live();
        }
    }

    fn is_maximized(&self) -> bool {
        !self.fullscreen && unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    /// build-new 60: sidebar-resize drag, NATIVE realtime.
    /// Every width change re-lays-out at the true width and
    /// renders the sidebar as ONE merged panel (backdrop +
    /// rows + frame + knob, single Present): text/thumbs are
    /// re-rendered, never stretched (59 frozen scale), and
    /// DWM cannot composite mixed-width layers (58 ghost).
    /// Trio+knob hide for the drag; visibility/offset commit
    /// AFTER the merged Present, so the switch is atomic.
    fn sidebar_drag_preview(&mut self) {
        self.cancel_row_anim();
        // build-new 66: merged host single-owner state machine.
        // Cancel the page slide WITHOUT flipping visibility;
        // this preview hides the trio, shows merged and
        // commits once, so DWM never sees both sidebars.
        // build-new 115: pin the logical target page; merged
        // is drag-width only now, never a page-slide host.
        self.stop_sidebar_page_anim(false);
        let _ = *self.sidebar_drag_base.get_or_insert(
            (self.layout.sidebar.w, self.settings.sidebar_width_px));
        self.layout.sidebar = ui::compute_layout(
            self.width as f32,
            self.height as f32,
            self.settings.sidebar_width_px as f32,
            self.scale,
        ).sidebar;
        self.refresh_sidebar_row_heights();
        self.sidebar_scroll = ui::clamp_scroll(
            self.layout.sidebar, self.sidebar_scroll,
            &self.sidebar_row_heights, self.scale);
        self.sidebar_scroll_display = self.sidebar_scroll;
        if let Some(root) = &self.sidebar_root {
            glass::set_visual_offset(
                root, self.layout.sidebar.x, self.layout.sidebar.y,
                &self.paths.logs.join("app.log"));
            glass::set_visual_opacity(root, 1.0);
        }
        self.set_sidebar_layers_visible(false);
        let local = ui::Rect::new(
            0.0, 0.0, self.layout.sidebar.w, self.layout.sidebar.h);
        // build-new 61: preallocate merged chain ONCE to the
        // max drag width (640 logical, capped by layout) and
        // never ResizeBuffers again during the drag. Content
        // draws right-aligned; visual offset compensates so
        // the right edge stays pinned.
        let alloc_w = (640.0 * self.scale)
            .min((self.width as f32 * 0.6).max(local.w))
            .max(local.w);
        let mut resize_err = None;
        if let Some(panel) = &mut self.panel_sidebar_merged {
            if let Err(e) = panel.resize_prealloc(local, alloc_w, local.h) {
                resize_err = Some(e.to_string());
            }
            panel.set_offset(-(panel.chain_w() - local.w).max(0.0), 0.0);
            panel.set_visible(true);
        }
        if let Some(e) = resize_err {
            self.log(&format!("sidebar merged resize failed: {e}"));
        }
        self.sidebar_merged_shown = true;
        self.draw_sidebar_merged();
        self.commit_dcomp("sidebar drag merged");
    }

    /// Backdrop + real page roots visibility (merged drag
    /// panel is the inverse). Inactive page shows only while
    /// a slide is in flight.
    fn set_sidebar_layers_visible(&self, visible: bool) {
        if let Some(panel) = &self.panel_sidebar_backdrop { panel.set_visible(visible); }
        if let Some(root) = &self.sidebar_page_root {
            Self::set_visual_visible(root, visible && !self.sidebar_merged_shown);
        }
        if let Some(root) = &self.inactive_sidebar_page.root {
            Self::set_visual_visible(root, visible
                && self.sidebar_page_anim.is_some()
                && !self.sidebar_merged_shown);
        }
        if let Some(panel) = self.panel_search.borrow().as_ref() {
            panel.set_visible(visible && self.search_open
                && !matches!(&self.morph, Some(m) if m.search));
        }
        if visible && self.search_open {
            self.redraw_search_resting();
        }
    }

    fn draw_sidebar_merged(&self) {
        let (Some(glass), Some(panel)) = (&self.glass, &self.panel_sidebar_merged)
        else { return };
        let snap = self.snapshot();
        let knob = self.scroll_knob_rect(self.sidebar_display_scroll());
        glass.draw_sidebar_merged(
            panel, self.layout.sidebar, &snap,
            self.sidebar_display_scroll(), knob);
    }

    /// Settle at the final width. Trio redraws (hidden) via
    /// relayout first, then visibility flips in one commit:
    /// merged -> trio with no mixed frame. MUST run before
    /// ReleaseCapture (51 trap: capture-changed cancel).
    fn sidebar_drag_settle(&mut self) {
        self.stop_sidebar_tick();
        // Apply the newest recorded width even if its frame
        // tick never ran before release.
        if let Some(w) = self.sidebar_drag_pending.take() {
            self.settings.sidebar_width_px = w;
        }
        if self.sidebar_drag_base.take().is_some() {
            self.save_settings();
            self.sidebar_settling = true;
            self.relayout();
            self.sidebar_settling = false;
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
            }
            self.set_sidebar_layers_visible(true);
            self.sidebar_merged_shown = false;
            self.commit_dcomp("sidebar drag settle");
            self.redraw_scroll_knob();
        }
    }

    /// Cancel: revert width, relayout trio hidden, flip back.
    fn sidebar_drag_cancel(&mut self) {
        self.stop_sidebar_tick();
        self.sidebar_drag_pending = None;
        if let Some((_, base_px)) = self.sidebar_drag_base.take() {
            self.settings.sidebar_width_px = base_px;
            self.sidebar_settling = true;
            self.relayout();
            self.sidebar_settling = false;
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
            }
            self.set_sidebar_layers_visible(true);
            self.sidebar_merged_shown = false;
            self.commit_dcomp("sidebar drag cancel");
            self.redraw_scroll_knob();
        }
    }

    /// build-new 61: DwmFlush frame tick for sidebar drag.
    /// Mouse moves only record the latest width; this tick
    /// renders at most once per compositor frame (240 Hz),
    /// dropping intermediate widths instead of queueing
    /// full redraws behind the pointer.
    fn ensure_sidebar_tick(&mut self) {
        if self.sidebar_tick.is_some() {
            return;
        }
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (run, pen, hwnd) = (running.clone(), pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while run.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pen.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_SIDEBAR_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        self.sidebar_tick = Some((running, pending));
    }

    fn stop_sidebar_tick(&mut self) {
        if let Some((running, _)) = self.sidebar_tick.take() {
            running.store(false, Ordering::Release);
        }
    }

    fn on_sidebar_tick(&mut self) {
        if let Some((_, pending)) = &self.sidebar_tick {
            pending.store(false, Ordering::Release);
        }
        if self.drag_mode != DragMode::SidebarResize {
            self.stop_sidebar_tick();
            return;
        }
        if let Some(w) = self.sidebar_drag_pending.take() {
            if w != self.settings.sidebar_width_px {
                self.settings.sidebar_width_px = w;
                self.sidebar_drag_preview();
            }
        }
    }

    fn relayout(&mut self) {
        self.cancel_row_anim();
        // build-new 63: relayout supersedes the page slide;
        // trio redraw below lands the logical page.
        self.stop_sidebar_page_anim(false);
        // A relayout supersedes any drag preview state; if a
        // drag was live (window resize mid-drag), restore the
        // trio so the merged panel never sticks.
        if self.sidebar_drag_base.take().is_some() {
            self.stop_sidebar_tick();
            self.sidebar_drag_pending = None;
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
            }
            self.set_sidebar_layers_visible(true);
            self.sidebar_merged_shown = false;
        }
        // build-new 66: outside drag/page/settle the merged
        // host is idle: hidden, offset pinned to zero.
        if !self.sidebar_settling && !self.sidebar_merged_shown {
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
                panel.set_offset(0.0, 0.0);
            }
        }
        // build-new 27: shared textures are size-bound.
        self.cancel_dust();
        // Native popups dismiss on resize/DPI change; keeping
        // the old rect would misalign drawing vs hit testing.
        if let Some(kind) = self.popup_open() {
            self.close_popup_without_dust(kind);
        }
        // Window size feeds the unified UI scale: fullscreen
        // and windowed share one size tier (ui::ui_scale).
        self.scale = ui::ui_scale(self.dpi_scale, self.width as f32, self.height as f32);
        self.layout = ui::compute_layout(
            self.width as f32,
            self.height as f32,
            self.settings.sidebar_width_px as f32, // logical; ui scales it
            self.scale,
        );
        self.layout.favorite_btn = ui::favorite_btn_rect_ratio(
            self.layout.favorite_btn, self.settings.favorite_btn_x_ratio,
            self.settings.favorite_btn_y_ratio, self.settings.favorite_btn_size,
            self.width as f32, self.height as f32, self.scale);
        self.layout.settings_btn = ui::favorite_btn_rect_ratio(
            self.layout.settings_btn, self.settings.settings_btn_x_ratio,
            self.settings.settings_btn_y_ratio, self.settings.settings_btn_size,
            self.width as f32, self.height as f32, self.scale);
        self.refresh_sidebar_row_heights();
        let log_path = self.paths.logs.join("app.log");
        let sidebar_local = ui::Rect::new(0.0, 0.0, self.layout.sidebar.w, self.layout.sidebar.h);
        for (name, panel, rect) in [
            ("control", &mut self.panel_control, self.layout.control_bar),
            ("sidebar", &mut self.panel_sidebar, sidebar_local),
            ("sidebar-backdrop", &mut self.panel_sidebar_backdrop, sidebar_local),
            ("capsule", &mut self.panel_capsule, self.layout.capsule),
            ("favorite", &mut self.panel_favorite, self.layout.favorite_btn),
            ("settings-btn", &mut self.panel_settings_btn, self.layout.settings_btn),
            ("window", &mut self.panel_window,
             ui::Rect::new(0.0, 0.0, self.layout.window_bar.w, self.layout.window_bar.h)),
        ] {
            if let Some(panel) = panel {
                if let Err(e) = panel.resize(rect) {
                    glass::append_log(&log_path, &format!("panel {name} ResizeBuffers failed: {e}"));
                }
            }
        }
        let content_rect = sidebar_content_rect(sidebar_local, self.scale);
        if let Some(panel) = &mut self.panel_sidebar_content {
            if let Err(e) = panel.resize_clipped(
                content_rect, content_rect.h + sidebar_overscan(self.scale) * 2.0,
                sidebar_clip_radius(self.scale)) {
                glass::append_log(&log_path, &format!("panel sidebar-content ResizeBuffers failed: {e}"));
            }
        }
        // build-new 115: inactive page resizes too (its
        // surfaces redraw on the next switch, before visible),
        // and the stationary pages clip follows the sidebar.
        if let Some(panel) = &mut self.inactive_sidebar_page.frame {
            if let Err(e) = panel.resize(sidebar_local) {
                glass::append_log(&log_path, &format!("panel sidebar-inactive ResizeBuffers failed: {e}"));
            }
        }
        if let Some(panel) = &mut self.inactive_sidebar_page.content {
            if let Err(e) = panel.resize_clipped(
                content_rect, content_rect.h + sidebar_overscan(self.scale) * 2.0,
                sidebar_clip_radius(self.scale)) {
                glass::append_log(&log_path, &format!("panel sidebar-content-inactive ResizeBuffers failed: {e}"));
            }
        }
        if let Some(clip) = &self.sidebar_pages_clip_obj {
            let r = 30.0 * self.scale;
            unsafe {
                let _ = clip.SetLeft2(1.0);
                let _ = clip.SetTop2(1.0);
                let _ = clip.SetRight2((sidebar_local.w - 1.0).max(2.0));
                let _ = clip.SetBottom2((sidebar_local.h - 1.0).max(2.0));
                let _ = clip.SetTopLeftRadiusX2(r);
                let _ = clip.SetTopLeftRadiusY2(r);
                let _ = clip.SetTopRightRadiusX2(r);
                let _ = clip.SetTopRightRadiusY2(r);
                let _ = clip.SetBottomLeftRadiusX2(r);
                let _ = clip.SetBottomLeftRadiusY2(r);
                let _ = clip.SetBottomRightRadiusX2(r);
                let _ = clip.SetBottomRightRadiusY2(r);
            }
        }
        self.apply_panel_offsets();
        {
            let wb = self.layout.window_bar;
            let w = ui::window_control_layout(
                ui::Rect::new(0.0, 0.0, wb.w, wb.h), self.scale);
            glass::append_log(&log_path, &format!(
                "geometry scale={:.3} window root_offset=({:.1},{:.1}) panel_rect={:?} pill_local=(1,1,{:.1}x{:.1}) btns min={:?} max={:?} close={:?} capsule={:?} favorite={:?} sidebar={:?}",
                self.scale, wb.x, wb.y,
                self.panel_window.as_ref().map(|p| p.rect),
                wb.w - 2.0, wb.h - 2.0, w.min, w.max, w.close,
                self.layout.capsule, self.layout.favorite_btn, self.layout.sidebar));
        }
        self.sync_sidebar_scroll(true);
        self.request_thumbs();
        self.sync_magnifier(true);
        self.redraw_ui();
        // build-new 22: resize / DPI / fullscreen switch
        // re-judges eye-mode visibility against the NEW
        // layout at the last pointer position (guards inside
        // freeze it during drags/popups).
        // build-new 67: float/eye updates animate via glass
        // (own internal commit); during settle that commit
        // would submit the intermediate split state.
        if !self.sidebar_settling {
            self.update_float_edge(self.last_mouse.0, self.last_mouse.1);
            self.update_eye_suite(self.last_mouse.0, self.last_mouse.1);
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let size_changed = width != self.width || height != self.height;
        self.width = width;
        self.height = height;
        if size_changed {
            unsafe {
                let _ = self.swap_chain.ResizeBuffers(
                    0,
                    width,
                    height,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                );
            }
        }
        // Always relayout: maximize/restore at the same pixel size
        // still needs the window-button icon (max vs restore) redrawn.
        self.relayout();
        // Paused frame must survive the resize (see render_frame_forced).
        self.render_frame_forced();
    }

    fn toggle_maximize(&mut self) {
        if self.fullscreen {
            self.toggle_fullscreen();
            return;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, if self.is_maximized() { SW_RESTORE } else { SW_MAXIMIZE });
        }
        self.redraw_ui();
    }

    fn toggle_fullscreen(&mut self) {
        unsafe {
            if self.fullscreen {
                self.fullscreen = false;
                // Restore the overlapped style without WS_MAXIMIZE;
                // re-maximize below if that is where we came from.
                // WS_VISIBLE is forced: entering fullscreen before
                // the first ShowWindow (old startup path) saved a
                // style without it, and restoring that made the
                // window vanish on manual exit — looked exactly
                // like a crash (build #25). Fall back to the
                // normal overlapped style if nothing sane saved.
                let mut style = (self.saved_style as u32) & !WS_MAXIMIZE.0;
                if style & WS_POPUP.0 != 0 || style == 0 {
                    style = WS_OVERLAPPEDWINDOW.0;
                }
                style |= WS_VISIBLE.0;
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, style as isize);
                // Validate the restore rect: a never-shown window
                // can report an empty rcNormalPosition, and a
                // zero/negative SetWindowPos size leaves an
                // invisible sliver. Fall back to a centered
                // default on the current monitor's work area.
                let (mut x, mut y) = (self.saved_rect.left, self.saved_rect.top);
                let (mut w, mut h) = (
                    self.saved_rect.right - self.saved_rect.left,
                    self.saved_rect.bottom - self.saved_rect.top,
                );
                if w < 320 || h < 240 {
                    let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
                        info.rcWork
                    } else {
                        RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
                    };
                    w = ((work.right - work.left) * 2 / 3).max(640);
                    h = ((work.bottom - work.top) * 2 / 3).max(360);
                    x = work.left + ((work.right - work.left) - w) / 2;
                    y = work.top + ((work.bottom - work.top) - h) / 2;
                    self.log(&format!(
                        "fullscreen exit: saved rect invalid, fallback {x},{y} {w}x{h}"));
                }
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    x, y, w, h,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                if self.saved_maximized {
                    let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
                }
                self.log(&format!(
                    "fullscreen exit -> window {x},{y} {w}x{h} maximized={}",
                    self.saved_maximized));
            } else {
                // rcNormalPosition is the restore rect even when the
                // window is currently maximized.
                let mut placement = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(self.hwnd, &mut placement).is_ok() {
                    self.saved_rect = placement.rcNormalPosition;
                } else {
                    let _ = GetWindowRect(self.hwnd, &mut self.saved_rect);
                }
                self.saved_maximized = IsZoomed(self.hwnd).as_bool();
                self.saved_style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as i32;
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    self.fullscreen = true;
                    let style = WS_POPUP | WS_VISIBLE;
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, style.0 as isize);
                    let r = info.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED,
                    );
                }
            }
        }
        self.redraw_ui();
        self.render_frame_forced();
    }

    fn open_file_dialog(&mut self) {
        // The modal dialog consumes the button-up that the menu
        // click was waiting to swallow; don't eat a later click.
        self.swallow_left_up = false;
        unsafe {
            let dialog: IFileOpenDialog =
                match CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
                    Ok(d) => d,
                    Err(_) => return,
                };
            let video_name = wide("视频文件");
            let video_spec = wide(
                "*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.mpg;*.mpeg;*.ts;*.m2ts;*.mts;*.vob;*.ogv;*.3gp;*.rmvb;*.asf;*.f4v;*.m4s;*.m3u;*.mp3;*.flac;*.wav;*.ogg;*.opus",
            );
            let all_name = wide("所有文件");
            let all_spec = wide("*.*");
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(video_name.as_ptr()),
                    pszSpec: PCWSTR(video_spec.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(all_name.as_ptr()),
                    pszSpec: PCWSTR(all_spec.as_ptr()),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            // Portable: do not add opened files to Windows recent docs.
            if let Ok(opts) = dialog.GetOptions() {
                let _ = dialog.SetOptions(opts | FOS_DONTADDTORECENT | FOS_FILEMUSTEXIST);
            }
            if dialog.Show(Some(self.hwnd)).is_err() {
                return; // cancelled
            }
            if let Ok(item) = dialog.GetResult() {
                if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    let path = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.0 as *const c_void));
                    if !path.is_empty() {
                        self.load_file(PathBuf::from(path));
                    }
                }
            }
        }
    }

    fn on_drop_files(&mut self, hdrop: HDROP) {
        unsafe {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            if count > 0 {
                let len = DragQueryFileW(hdrop, 0, None);
                let mut buf = vec![0u16; len as usize + 1];
                let copied = DragQueryFileW(hdrop, 0, Some(&mut buf));
                if copied > 0 {
                    let path = String::from_utf16_lossy(&buf[..copied as usize]);
                    self.load_file(PathBuf::from(path));
                }
            }
            DragFinish(hdrop);
        }
    }

    // ---- input ---------------------------------------------------------

    fn on_button_down(&mut self, button: Button, x: i32, y: i32, suppress_click: bool) {
        self.press = Some(PressState {
            button,
            started: Instant::now(),
            x,
            y,
            suppress_click,
            // Window drag only from the top 20% band.
            drag_window: ui::drag_window_allowed(y as f32, self.height as f32, self.fullscreen),
        });
        unsafe { SetCapture(self.hwnd) };
    }

    fn on_button_up(&mut self, button: Button, x: i32, y: i32) {
        // Modal menu: right/middle releases do nothing (the menu
        // no longer moves/closes on right click; only a left tap
        // outside or Esc exits it).
        if self.popup_open().is_some() && button != Button::Left {
            self.press = None;
            return;
        }
        let Some(press) = self.press.take() else {
            return;
        };
        unsafe { let _ = ReleaseCapture(); }
        if press.button != button || press.suppress_click {
            return;
        }
        let gesture = gesture::classify(Press {
            button,
            duration_ms: press.started.elapsed().as_millis() as u64,
            dx: ((x - press.x) as f32 / self.scale).round() as i32,
            dy: ((y - press.y) as f32 / self.scale).round() as i32,
        });
        match gesture {
            Gesture::TogglePause => {
                if button == Button::Left {
                    // Double click: undo the first click's pause
                    // toggle, then fullscreen. Single click toggles
                    // immediately (no double-click-window latency).
                    let dbl = unsafe { GetDoubleClickTime() } as u64;
                    if let Some((started, px, py)) = self.last_left_click.take() {
                        let gap = started.elapsed().as_millis() as u64;
                        let dx = ((x - px) as f32 / self.scale).round() as i32;
                        let dy = ((y - py) as f32 / self.scale).round() as i32;
                        if gesture::is_double_click(gap, dx, dy, dbl) {
                            self.toggle_pause();
                            self.toggle_fullscreen();
                            return;
                        }
                    }
                    self.last_left_click = Some((Instant::now(), x, y));
                }
                self.toggle_pause();
            }
            Gesture::ToggleMagnifier => {
                // build-new 83: middle-click the star pins /
                // unpins it (permanent show, like sidebar pin).
                // Press must also have started on the star.
                if self.favorite_on_screen()
                    && self.layout.favorite_btn.contains(x as f32, y as f32)
                    && self.layout.favorite_btn.contains(press.x as f32, press.y as f32) {
                    // build-new 90: locked during star animation.
                    if self.favorite_anim.is_none() {
                        self.toggle_favorite_pin();
                    }
                    return;
                }
                // Video area only (sidebar middle-click is
                // autoscroll, handled earlier; UI panels keep
                // their own middle-click meanings).
                let hit = self.hit_test(x as f32, y as f32);
                if hit == Hit::Video || hit == Hit::None {
                    self.toggle_magnifier();
                }
            }
            Gesture::ContextMenu => {
                // Menu already open: the popup owns input; a
                // right release reaching the main window means
                // capture was lost — dismiss, never reopen/move.
                if let Some(kind) = self.popup_open() {
                    self.close_popup(kind);
                    return;
                }
                self.open_menu(x, y)
            }
            Gesture::Ignored => {}
        }
    }

    /// Which modal popup is open, if any (they are mutually
    /// exclusive, so at most one).
    fn popup_open(&self) -> Option<PopupKind> {
        if self.menu_rect.is_some() {
            Some(PopupKind::Menu)
        } else if self.settings_open {
            Some(PopupKind::Settings)
        } else if self.stats_open {
            Some(PopupKind::Stats)
        } else if self.tuning_open {
            Some(PopupKind::Tuning)
        } else {
            None
        }
    }

    fn popup_slot(&mut self, kind: PopupKind) -> &mut Option<PopupWindow> {
        match kind {
            PopupKind::Menu => &mut self.menu_popup,
            PopupKind::Settings => &mut self.settings_popup,
            PopupKind::Stats => &mut self.stats_popup,
            PopupKind::Tuning => &mut self.tuning_popup,
        }
    }

    fn popup_ref(&self, kind: PopupKind) -> Option<&PopupWindow> {
        match kind {
            PopupKind::Menu => self.menu_popup.as_ref(),
            PopupKind::Settings => self.settings_popup.as_ref(),
            PopupKind::Stats => self.stats_popup.as_ref(),
            PopupKind::Tuning => self.tuning_popup.as_ref(),
        }
    }

    /// Popup size in client pixels (the rect it occupies over
    /// the main window; drawing/hit-testing use local coords).
    fn popup_rect(&self, kind: PopupKind) -> ui::Rect {
        match kind {
            PopupKind::Menu => self.menu_rect.unwrap_or_else(|| {
                ui::Rect::new(0.0, 0.0, ui::MENU_W * self.scale, ui::menu_height(self.scale))
            }),
            PopupKind::Settings => self.settings_rect.unwrap_or(self.layout.settings),
            PopupKind::Stats => self.layout.stats,
            PopupKind::Tuning => self.tuning_rect
                .unwrap_or_else(|| self.tuning_panel_rect()),
        }
    }

    /// Create a popup window on first use. Top-level layered
    /// WS_POPUP with its own DComp target; the dark-glass
    /// content is drawn into it exactly like the old in-window
    /// panels, but input and visibility belong to this HWND
    /// alone. All three popups share the window class and
    /// popup_wnd_proc, which dispatches by HWND.
    fn ensure_popup(&mut self, kind: PopupKind) -> bool {
        if self.popup_ref(kind).is_some() {
            return true;
        }
        let name = kind.name();
        let class_name = wide("GlassViewPopup");
        let title = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW, // NOT topmost: owner keeps it above main only
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0, 0, 2, 2,
                Some(self.hwnd),
                None,
                Some(HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default())),
                None,
            )
        };
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                self.log(&format!("{name} popup create failed: {e}"));
                return false;
            }
        };
        // The popup proc reaches the App through its userdata,
        // mirroring the main window.
        let app_ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr); }
        let target = match self.dcomp_device.create_target_for_hwnd(hwnd) {
            Ok(v) => v,
            Err(e) => {
                self.log(&format!("{name} popup DComp target failed: {e}"));
                return false;
            }
        };
        let root = match self.dcomp_device.create_visual() {
            Ok(v) => v,
            Err(_) => return false,
        };
        unsafe {
            if target.SetRoot(&root).is_err() {
                return false;
            }
        }
        let r = self.popup_rect(kind);
        let home = ui::Rect::new(0.0, 0.0, r.w, r.h);
        let panel = match glass::create_panel(
            &self.dcomp_device, &self.factory, &self.device, &root, home,
            name, self.paths.logs.join("app.log"),
        ) {
            Ok(panel) => panel,
            Err(e) => {
                self.log(&format!("{name} popup panel failed: {e}"));
                return false;
            }
        };
        panel.set_opacity(1.0);
        panel.set_visible(true);
        // build-new 99: settings rows live on their own
        // overscan layer (child of the base panel, so popup
        // enter/exit/page-fallback motion carries them), with
        // the scrollbar thumb above it. Creation failure just
        // leaves the old single-panel draw in place.
        // build-new 108: hover glass layer first (z: base <
        // hover < content text < knobs < thumb).
        let hover = if matches!(kind, PopupKind::Menu | PopupKind::Settings | PopupKind::Tuning) {
            let h = glass::create_panel(
                &self.dcomp_device, &self.factory, &self.device,
                &panel.visual, ui::Rect::new(8.0 * self.scale, 8.0 * self.scale,
                    (home.w - 16.0 * self.scale).max(2.0), 36.0 * self.scale),
                "hover-glass", self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("hover layer failed: {e}"))).ok();
            if let Some(panel) = &h {
                panel.set_visible(false);
            }
            h
        } else { None };
        let (content, knobs, scroll_thumb) = if matches!(kind, PopupKind::Settings | PopupKind::Tuning) {
            let viewport = settings_content_rect(home, self.scale);
            let over = sidebar_overscan(self.scale);
            let content = glass::create_panel_clipped(
                &self.dcomp_device, &self.factory, &self.device,
                &panel.visual, viewport, viewport.h + over * 2.0,
                (28.0 * self.scale, 20.0 * self.scale),
                if kind == PopupKind::Settings { "settings-content" } else { "tuning-content" }, self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("settings content layer failed: {e}"))).ok();
            if let Some(panel) = &content {
                panel.set_offset(0.0, -over);
                panel.set_visible(true);
            }
            // build-new 106: knob layer clipped to the same
            // viewport, buffer exactly viewport-sized (knobs
            // are repainted at the presented scroll, no
            // overscan). Hidden until the first layered redraw.
            let knobs = glass::create_panel_clipped(
                &self.dcomp_device, &self.factory, &self.device,
                &panel.visual, viewport, viewport.h,
                (28.0 * self.scale, 20.0 * self.scale),
                if kind == PopupKind::Settings { "settings-knobs" } else { "tuning-knobs" }, self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("knob layer failed: {e}"))).ok();
            if let Some(panel) = &knobs {
                panel.set_offset(0.0, 0.0);
                panel.set_visible(false);
            }
            let thumb_rect = ui::Rect::new(
                home.w - 8.0 * self.scale, viewport.y,
                3.0 * self.scale, 24.0 * self.scale);
            let scroll_thumb = glass::create_panel(
                &self.dcomp_device, &self.factory, &self.device,
                &panel.visual, thumb_rect,
                if kind == PopupKind::Settings { "settings-scroll-thumb" } else { "tuning-scroll-thumb" }, self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("settings scroll thumb failed: {e}"))).ok();
            if let Some(panel) = &scroll_thumb {
                panel.set_visible(false);
            }
            (content, knobs, scroll_thumb)
        } else if kind == PopupKind::Menu {
            // build-new 108: menu text layer above hover glass.
            let content = glass::create_panel(
                &self.dcomp_device, &self.factory, &self.device,
                &panel.visual, home, "menu-content",
                self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("menu content layer failed: {e}"))).ok();
            if let Some(panel) = &content {
                panel.set_offset(0.0, 0.0);
                panel.set_visible(true);
            }
            (content, None, None)
        } else {
            (None, None, None)
        };
        self.commit_dcomp("popup create");
        self.log(&format!("{name} popup created visual3_ok={}", panel.visual3_ok()));
        *self.popup_slot(kind) = Some(PopupWindow {
            hwnd, _target: target, _root: root, panel,
            content: std::cell::RefCell::new(content),
            knobs: std::cell::RefCell::new(knobs),
            scroll_thumb: std::cell::RefCell::new(scroll_thumb),
            hover: std::cell::RefCell::new(hover),
        });
        true
    }

    /// Animation family actually played (Apple falls back to
    /// Normal until build-new 24).
    fn popup_anim_mode(&self) -> PopupAnimMode {
        self.settings.popup_anim_mode.effective()
    }

    fn normal_anim_ms(&self) -> u32 {
        let s = if self.settings.normal_anim_duration.is_finite() {
            self.settings.normal_anim_duration.clamp(0.10, 0.60)
        } else {
            0.28
        };
        (s * 1000.0).round() as u32
    }

    fn dust_duration_s(&self) -> f32 {
        if self.settings.dust_duration.is_finite() {
            self.settings.dust_duration.clamp(0.3, 2.0) as f32
        } else {
            0.55
        }
    }

    fn popup_radius(&self, kind: PopupKind) -> Option<f32> {
        // Corner mask radius per panel: menu keeps build-new
        // 20's 18 (the effect the user approved), settings
        // uses its drawn 28 so corners do not capture the
        // backdrop/sidebar behind the panel.
        match kind {
            PopupKind::Menu => Some(18.0 * self.scale),
            PopupKind::Settings => Some(28.0 * self.scale),
            PopupKind::Stats => None,
            PopupKind::Tuning => Some(28.0 * self.scale),
        }
    }

    /// build-new 31: paused video produces no frames, so the
    /// backdrop can hold a stale frame (pre-pause / pre-seek)
    /// and popup glass maps onto the wrong picture. Resample
    /// the current frame before drawing menu/settings glass.
    fn resample_backdrop_if_paused(&mut self) {
        if self.current_file.is_some() && self.get_property_flag("pause") {
            self.last_backdrop_capture = None;
            self.render_frame_forced_capture();
        }
    }

    /// build-new 23 eye-mode fix: opening a popup must not wake
    /// the control suite. Eye off keeps the seconds behaviour
    /// (show + re-arm); eye on leaves suite visibility exactly
    /// as the pointer position left it, only the cursor is
    /// guaranteed visible over the popup.
    fn wake_ui_for_popup(&mut self) {
        if self.settings.control_autohide {
            self.restore_cursor();
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
        } else {
            self.show_ui();
        }
    }

    fn popup_assembling(&self, kind: PopupKind) -> bool {
        matches!(self.popup_anims[kind.index()], Some(a) if a.assembling)
    }

    fn show_popup(&mut self, kind: PopupKind, rect: ui::Rect) {
        self.show_popup_inner(kind, rect, None);
    }

    /// Dust assemble already playing on the overlay: show the
    /// popup invisible under it, capture input, reveal the
    /// real panel at the deadline (timer + watchdog).
    fn show_popup_assembling(&mut self, kind: PopupKind, rect: ui::Rect, duration_s: f32) {
        self.show_popup_inner(kind, rect, Some(duration_s));
    }

    /// Show a popup over the main window at `rect` (client
    /// coords), then capture ALL mouse input to it and take
    /// keyboard focus. From here every click anywhere lands in
    /// popup_wnd_proc: control = execute, padding = swallow,
    /// outside = dismiss only. Caller sets the logical open
    /// flag first so re-entrant messages see the open state.
    fn show_popup_inner(&mut self, kind: PopupKind, rect: ui::Rect,
                        assemble_s: Option<f32>) {
        // Cursor never idles away over a popup (build-new 22).
        self.restore_cursor();
        unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
        let mut origin = windows::Win32::Foundation::POINT {
            x: rect.x.round() as i32,
            y: rect.y.round() as i32,
        };
        unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
        let scale = self.scale;
        // build-new 18: menu + settings rise/fade in (same
        // ease-out family as control bar/sidebar, normal
        // duration slider since build-new 23, transform+opacity
        // only). Reopening mid-exit resumes from the current
        // presentation value. Stats (F5, keyboard-initiated)
        // stays instant. Dust assemble replaces the rise/fade:
        // panel invisible until the particles land.
        let animated = assemble_s.is_none(); // build-new 64: stats fades too
        let resume = if animated {
            self.popup_anims[kind.index()]
                .filter(|a| !a.assembling)
                .map(|a| a.current())
        } else {
            None
        };
        self.popup_anims[kind.index()] = None;
        if assemble_s.is_none() {
            self.cancel_dust();
        }
        self.set_popup_click_through(kind, false);
        let (start_offset, start_opacity) = if assemble_s.is_some() {
            (0.0, 0.0)
        } else if animated {
            resume.unwrap_or((14.0 * scale, 0.0))
        } else {
            (0.0, 1.0)
        };
        let popup_hwnd = if let Some(popup) = self.popup_slot(kind).as_mut() {
            let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
            let _ = popup.panel.resize(local);
            popup.panel.set_offset(0.0, start_offset);
            popup.panel.set_opacity(start_opacity);
            Some(popup.hwnd)
        } else { None };
        if assemble_s.is_some() && self.morph.is_none() {
            // build-new 112: dust assemble shows no hover
            // (xue: morph/normal only); clear any stale block
            // so the layer cannot ride the crossfade.
            if matches!(self.hover_glass, Some(a) if a.kind == kind) {
                self.hover_glass = None;
            }
            if let Some(popup) = self.popup_ref(kind) {
                if let Some(panel) = popup.hover.borrow().as_ref() {
                    panel.set_visible(false);
                }
            }
        }
        if assemble_s.is_some() {
            // Pin the transparent state in a committed frame
            // BEFORE the window becomes visible, so DComp can
            // never present one full-opacity frame (build-new 30).
            self.commit_dcomp("popup assemble transparent");
        }
        if let (Some(popup), Some(hwnd)) = (self.popup_ref(kind), popup_hwnd) {
            popup.panel.set_visible(true);
            unsafe {
                let _ = SetWindowPos(
                    hwnd, Some(HWND_TOP),
                    origin.x, origin.y,
                    rect.w.round() as i32, rect.h.round() as i32,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
            }
        }
        if let Some(duration_s) = assemble_s {
            // build-new 25: start the crossfade handoff 70 ms
            // before the overlay ends (panel fades in as the
            // particles fade out) instead of revealing at full
            // opacity under still-settling particles.
            let duration_ms = ((duration_s * 1000.0).round() as u64).max(1) as u32;
            // Schedule the crossfade NOW with a compositor delay
            // so it starts exactly at duration-handoff, the same
            // instant the shader starts fading particles out.
            // Timer polling started it up to 16 ms late (29 flash).
            if let Some(popup) = self.popup_ref(kind).filter(|_| self.morph.is_none()) {
                let log = self.paths.logs.join("app.log");
                glass::animate_smoothstep_delayed(
                    &self.dcomp_device, &popup.panel.visual,
                    AnimProp::Opacity, 0.0, 1.0,
                    duration_ms.saturating_sub(crate::tuning::get().dust_handoff_ms as u32),
                    crate::tuning::get().dust_handoff_ms as u32, &log);
            }
            self.popup_anims[kind.index()] = Some(PopupAnim {
                exiting: false,
                assembling: true,
                started: Instant::now(),
                duration_ms,
                from_offset_y: 0.0,
                from_opacity: 0.0,
                to_offset_y: 0.0,
                to_opacity: 1.0,
            });
            // 16 ms anim timer drives the handoff deadline
            // precisely; TIMER_POPUP_EXIT alone can lag a
            // full Windows timer tick (~15 ms) past it.
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        } else if animated {
            // Proportional duration when resuming mid-exit so
            // the remaining travel keeps the same pace.
            let full_ms = self.normal_anim_ms();
            let duration_ms = ((full_ms as f32 * (1.0 - start_opacity))
                .round() as u32)
                .clamp(90.min(full_ms), full_ms);
            if let Some(popup) = self.popup_ref(kind) {
                let log = self.paths.logs.join("app.log");
                glass::animate(&self.dcomp_device, &popup.panel.visual,
                    AnimProp::OffsetY, start_offset, 0.0, duration_ms, &log);
                glass::animate(&self.dcomp_device, &popup.panel.visual,
                    AnimProp::Opacity, start_opacity, 1.0, duration_ms, &log);
            }
            self.popup_anims[kind.index()] = Some(PopupAnim {
                exiting: false,
                assembling: false,
                started: Instant::now(),
                duration_ms,
                from_offset_y: start_offset,
                from_opacity: start_opacity,
                to_offset_y: 0.0,
                to_opacity: 1.0,
            });
            // build-new 111: normal rise/fade landing is
            // watched on the 16 ms timer so hover can appear
            // under a stationary pointer at the deadline.
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        }
        self.commit_dcomp("popup open");
        // build-new 112: normal rise/fade shows hover during
        // the animation too (child layer rides the panel
        // offset/opacity); morph/dust assemble paths keep
        // their own hover (shader / landing refresh).
        if assemble_s.is_none()
            && matches!(kind, PopupKind::Menu | PopupKind::Settings | PopupKind::Tuning)
        {
            self.refresh_hover_glass_at_cursor(kind);
        }
        self.arm_popup_exit_timer();
        if let Some(popup) = self.popup_ref(kind) {
            unsafe {
                SetCapture(popup.hwnd);
                let _ = SetFocus(Some(popup.hwnd));
            }
        }
        self.log(&format!(
            "{} popup open rect=({:.0},{:.0},{:.0}x{:.0})",
            kind.name(), rect.x, rect.y, rect.w, rect.h));
    }

    /// build-new 18: a fading-out popup must not eat clicks
    /// meant for the video underneath; WS_EX_TRANSPARENT makes
    /// it click-through for the exit, removed again on show.
    fn set_popup_click_through(&self, kind: PopupKind, through: bool) {
        if let Some(popup) = self.popup_ref(kind) {
            unsafe {
                let style = GetWindowLongPtrW(popup.hwnd, GWL_EXSTYLE);
                let next = if through {
                    style | WS_EX_TRANSPARENT.0 as isize
                } else {
                    style & !(WS_EX_TRANSPARENT.0 as isize)
                };
                if next != style {
                    SetWindowLongPtrW(popup.hwnd, GWL_EXSTYLE, next);
                    // Apply the exstyle change to hit-testing now.
                    let _ = SetWindowPos(
                        popup.hwnd, None, 0, 0, 0, 0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER
                            | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                }
            }
        }
    }

    /// Arm TIMER_POPUP_EXIT for the earliest in-flight exit or
    /// dust assemble; kill it when none remain. The 120 ms
    /// watchdog is the backstop if this timer is ever lost.
    fn arm_popup_exit_timer(&self) {
        let earliest = self.popup_anims.iter().flatten()
            .filter(|a| a.exiting || a.assembling)
            .map(|a| a.deadline())
            .min();
        unsafe {
            match earliest {
                Some(at) => {
                    let ms = at.saturating_duration_since(Instant::now())
                        .as_millis().max(1) as u32;
                    SetTimer(Some(self.hwnd), TIMER_POPUP_EXIT, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER_POPUP_EXIT);
                }
            }
        }
    }

    /// End an exit now: hide the HWND and pin the panel at the
    /// exit end state so no later show can flash stale pixels.
    fn finish_popup_exit(&mut self, kind: PopupKind) {
        let was_exiting = matches!(
            self.popup_anims[kind.index()], Some(a) if a.exiting);
        if !was_exiting {
            return;
        }
        self.popup_anims[kind.index()] = None;
        // build-new 51: delayed cleanup (exit animation end).
        // Only act if capture is still parked on THIS exiting
        // popup; by now another popup may own capture
        // (menu -> settings) or a fresh main drag may be
        // running (progress/star/gear) — neither is ours.
        if self.popup_ref(kind).map(|p| p.hwnd)
            == Some(unsafe { GetCapture() })
        {
            self.cancel_pointer_drag("popup exit done", CaptureOwner::Popup(kind));
        }
        if let Some(popup) = self.popup_ref(kind) {
            popup.panel.set_offset(0.0, 14.0 * self.scale);
            popup.panel.set_opacity(0.0);
            unsafe { let _ = ShowWindow(popup.hwnd, SW_HIDE); }
        }
        self.commit_dcomp("popup exit done");
        self.arm_popup_exit_timer();
    }

    /// Dust assemble deadline: reveal the real panel (redrawn
    /// fresh so hover/backdrop are current) and hand input back.
    fn finish_popup_assemble(&mut self, kind: PopupKind) {
        if !self.popup_assembling(kind) {
            return;
        }
        self.popup_anims[kind.index()] = None;
        if self.popup_open() == Some(kind) {
            // build-new 108: layers were never hidden for the
            // offscreen capture and ride the base opacity
            // crossfade, so landing only pins opacity in this
            // same commit; no redraw, no blank frame.
            if self.morph.is_none() {
                self.dust_live = None;
                if let Some(glass) = &self.glass { glass.end_live(); }
            }
            // Crossfade was scheduled at assemble start and is
            // complete by this deadline; just pin exact final
            // opacity.
            if let Some(popup) = self.popup_ref(kind) {
                popup.panel.set_offset(0.0, 0.0);
                popup.panel.set_visible(true);
                popup.panel.set_opacity(1.0);
            }
            self.commit_dcomp("popup assemble done");
            // build-new 111: morph/dust landing shows hover
            // under a stationary pointer without a mouse move.
            self.refresh_hover_glass_at_cursor(kind);
        }
        self.arm_popup_exit_timer();
    }

    /// build-new 23 dust appear: render the panel offscreen
    /// (panel pixels only, transparent corners), start the
    /// reverse particle overlay. Caller then shows the popup
    /// invisible via show_popup_assembling. False = fall back
    /// to the normal animation. Logical open state (menu_rect /
    /// settings_open) must already be set so redraw works.
    fn draw_dust_surface(&mut self, surface: DustSurface, rect: ui::Rect) {
        match surface {
            DustSurface::Menu => {
                let saved = self.menu_rect;
                self.menu_rect = Some(rect);
                self.redraw_menu();
                self.menu_rect = saved;
            }
            DustSurface::Settings => {
                let saved = self.settings_open;
                self.settings_open = true;
                self.redraw_settings();
                self.settings_open = saved;
            }
            DustSurface::Tuning => {
                let saved = self.tuning_open;
                self.tuning_open = true;
                self.redraw_tuning();
                self.tuning_open = saved;
            }
            DustSurface::FloatPair => {
                let snap = self.snapshot();
                if let Some(glass) = &self.glass {
                    glass.draw_float_pair(
                        self.panel_favorite.as_ref().map(|p| (p, self.layout.favorite_btn)),
                        self.panel_settings_btn.as_ref().map(|p| (p, self.layout.settings_btn)),
                        rect, &snap);
                }
            }
            DustSurface::Float(which) => {
                let snap = self.snapshot();
                if let Some(glass) = &self.glass {
                    if which == 0 {
                        if let Some(panel) = &self.panel_favorite {
                            glass.draw_favorite_button(panel, rect, &snap);
                        }
                    } else if let Some(panel) = &self.panel_settings_btn {
                        glass.draw_settings_button(panel, rect, &snap);
                    }
                }
            }
        }
    }

    /// build-new 33: draw the REAL panel(s) at the new rect,
    /// no live/capture redirect. Assemble paths draw into the
    /// shared texture / capture target only, so the panel
    /// swap chain kept pixels from the previous position;
    /// playback masked it via backdrop redraws, paused it
    /// froze (second right-click showed the first menu's
    /// glass). FloatPair must draw each button into its own
    /// panel, not the union content into the first panel.
    fn draw_real_surface(&mut self, surface: DustSurface, rect: ui::Rect) {
        match surface {
            DustSurface::FloatPair => {
                let snap = self.snapshot();
                if let Some(glass) = &self.glass {
                    if let Some(panel) = &self.panel_favorite {
                        glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap);
                    }
                    if let Some(panel) = &self.panel_settings_btn {
                        glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap);
                    }
                }
            }
            _ => self.draw_dust_surface(surface, rect),
        }
    }

    /// build-new 34: mount the particle chain as a visual
    /// on top of the main window tree. The chain is created
    /// on the dust worker's OWN device (isolation kept);
    /// only its presentation joins the main composition
    /// clock. Margin overflow clips at the window edge,
    /// unlike the legacy screen-wide overlay. None = caller
    /// uses the legacy overlay window unchanged.
    fn mount_dust_host(&mut self, rect: ui::Rect, duration: f32, drift_mul: f32)
        -> Option<(usize, u64)> {
        self.unmount_dust_host();
        let log = self.paths.logs.join("app.log");
        let dust = self.dust.get_or_insert_with(|| crate::dust::Dust::start(log));
        let margin = (200.0 * self.scale * drift_mul.max(1.0)) as i32;
        let canvas = ((rect.w.round() as i32 + margin * 2).max(2) as u32,
                      (rect.h.round() as i32 + margin * 2).max(2) as u32);
        let (raw, epoch) = dust.create_chain(canvas.0, canvas.1)?;
        let visual = match self.dcomp_device.create_visual() {
            Ok(v) => v,
            Err(e) => {
                self.log(&format!("dust host visual failed: {e}, overlay fallback"));
                unsafe { drop(IDXGISwapChain1::from_raw(raw as *mut _)); }
                return None;
            }
        };
        let mounted = unsafe {
            let chain = IDXGISwapChain1::from_raw(raw as *mut _);
            let ok = visual.SetContent(&chain).is_ok()
                && visual.SetOffsetX2(rect.x.round() - margin as f32).is_ok()
                && visual.SetOffsetY2(rect.y.round() - margin as f32).is_ok()
                && self.root_visual.AddVisual(&visual, false, None).is_ok();
            let _ = chain.into_raw();
            ok
        };
        if !mounted {
            self.log("dust host mount failed, overlay fallback");
            unsafe { drop(IDXGISwapChain1::from_raw(raw as *mut _)); }
            return None;
        }
        self.dust_host = Some((visual,
            Instant::now() + std::time::Duration::from_secs_f32(duration + 0.02)));
        self.commit_dcomp("dust host mount");
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        Some((raw, epoch))
    }

    fn unmount_dust_host(&mut self) {
        if let Some((visual, _)) = self.dust_host.take() {
            unsafe { let _ = self.root_visual.RemoveVisual(&visual); }
            self.commit_dcomp("dust host unmount");
        }
    }

    /// Static-pixel dust with hosted mount, legacy overlay
    /// retry on failure (pixels cloned only when hosted).
    fn dust_play_pixels(&mut self, pixels: Vec<u8>, rect: ui::Rect,
                        radius: f32, duration: f32, reverse: bool) -> bool {
        self.dust_play_pixels_cell(pixels, rect, radius, duration, reverse, 2.0)
    }

    fn dust_play_pixels_cell(&mut self, pixels: Vec<u8>, rect: ui::Rect,
                        radius: f32, duration: f32, reverse: bool,
                        cell_min: f32) -> bool {
        self.dust_play_pixels_drift(pixels, rect, radius, duration, reverse, cell_min, 1.0, crate::tuning::get().dust_fade_start)
    }

    fn dust_play_pixels_drift(&mut self, pixels: Vec<u8>, rect: ui::Rect,
                        radius: f32, duration: f32, reverse: bool,
                        cell_min: f32, drift_mul: f32, fade_start: f32) -> bool {
        let mut origin = windows::Win32::Foundation::POINT {
            x: rect.x.round() as i32, y: rect.y.round() as i32,
        };
        unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
        let screen = (origin.x, origin.y,
                      rect.w.round() as i32, rect.h.round() as i32);
        let host = self.mount_dust_host(rect, duration, drift_mul);
        let retry = if host.is_some() { Some(pixels.clone()) } else { None };
        let log = self.paths.logs.join("app.log");
        let ok = self.dust
            .get_or_insert_with(|| crate::dust::Dust::start(log.clone()))
            .play_pixels(pixels, screen, self.scale, radius, duration, reverse, cell_min, drift_mul, fade_start, host);
        if ok { return true; }
        self.unmount_dust_host();
        match retry {
            Some(pixels) => self.dust
                .get_or_insert_with(|| crate::dust::Dust::start(log))
                .play_pixels(pixels, screen, self.scale, radius, duration, reverse, cell_min, drift_mul, fade_start, None),
            None => false,
        }
    }

    /// Screenshot-capture dust (close dissolve / assemble
    /// fallback) with hosted mount, legacy retry on failure.
    fn dust_play_capture(&mut self, rect: ui::Rect, radius: f32,
                         duration: f32, reverse: bool) -> bool {
        let mut origin = windows::Win32::Foundation::POINT {
            x: rect.x.round() as i32, y: rect.y.round() as i32,
        };
        unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
        let screen = (origin.x, origin.y,
                      rect.w.round() as i32, rect.h.round() as i32);
        let host = self.mount_dust_host(rect, duration, 1.0);
        let log = self.paths.logs.join("app.log");
        let dust = self.dust
            .get_or_insert_with(|| crate::dust::Dust::start(log.clone()));
        let ok = if reverse {
            dust.play_reverse(screen, self.scale, radius, duration, host)
        } else {
            dust.play(screen, self.scale, radius, duration, host)
        };
        if ok { return true; }
        self.unmount_dust_host();
        if host.is_none() { return false; }
        let dust = self.dust
            .get_or_insert_with(|| crate::dust::Dust::start(log));
        if reverse {
            dust.play_reverse(screen, self.scale, radius, duration, None)
        } else {
            dust.play(screen, self.scale, radius, duration, None)
        }
    }

    /// build-new 27 live shared-texture dust. False = caller
    /// falls back to build-new 25 static capture; video and
    /// buttons are never touched by a failure here.
    fn try_live_dust(&mut self, surface: DustSurface, rect: ui::Rect,
                     radius: f32, duration: f32, reverse: bool) -> bool {
        // Appear: real panel first (build-new 33), then the
        // same pixels into the shared texture for particles.
        // Dissolve needs no pre-draw: panel pixels are current.
        if reverse {
            self.draw_real_surface(surface, rect);
        }
        let (w, h) = (rect.w.round() as u32, rect.h.round() as u32);
        let Some(glass) = &self.glass else { return false };
        let Some(live) = glass.begin_live(w, h) else {
            self.log("dust live: shared texture creation failed, static fallback");
            return false;
        };
        self.draw_dust_surface(surface, rect);
        let mut origin = windows::Win32::Foundation::POINT {
            x: rect.x.round() as i32, y: rect.y.round() as i32,
        };
        unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
        let log = self.paths.logs.join("app.log");
        let host = self.mount_dust_host(rect, duration, 1.0);
        let ok = self.dust
            .get_or_insert_with(|| crate::dust::Dust::start(log))
            .play_live(live.handles, live.published,
                       (origin.x, origin.y, w as i32, h as i32),
                       self.scale, radius, duration, reverse, host);
        if !ok {
            self.unmount_dust_host();
        }
        if ok {
            self.dust_live = Some(DustLive {
                surface, rect,
                until: Instant::now()
                    + std::time::Duration::from_secs_f32(duration),
                last: Instant::now(),
            });
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        } else {
            self.log("dust live: overlay open failed, static fallback");
            if let Some(glass) = &self.glass { glass.end_live(); }
        }
        ok
    }

    fn tick_dust_live(&mut self) {
        let Some(live) = &self.dust_live else { return };
        if Instant::now() >= live.until {
            let surface = live.surface;
            self.dust_live = None;
            if let Some(glass) = &self.glass { glass.end_live(); }
            // build-new 108: capture never hid the layers, so
            // expiry needs no restore redraw (that redraw was
            // itself a visible jump).
            let _ = surface;
            return;
        }
        if live.last.elapsed() < std::time::Duration::from_millis(12) {
            return;
        }
        let (surface, rect) = (live.surface, live.rect);
        if let Some(glass) = &self.glass {
            if glass.arm_live_update() {
                self.draw_dust_surface(surface, rect);
            }
        }
        if let Some(live) = &mut self.dust_live {
            live.last = Instant::now();
        }
    }

    fn cancel_dust(&mut self) {
        self.cancel_morph();
        if let Some(dust) = &self.dust { dust.cancel(); }
        self.unmount_dust_host();
        self.dust_live = None;
        if let Some(glass) = &self.glass { glass.end_live(); }
    }

    fn try_dust_assemble(&mut self, kind: PopupKind, rect: ui::Rect) -> Option<f32> {
        if self.popup_anim_mode() != PopupAnimMode::Dust {
            return None;
        }
        let radius = self.popup_radius(kind)?;
        let popup_hwnd = self.popup_ref(kind).map(|p| p.hwnd)?;
        unsafe {
            let front = GetForegroundWindow();
            if front != self.hwnd && front != popup_hwnd {
                return None;
            }
        }
        // Panel must be sized to the target rect before capture.
        if let Some(popup) = self.popup_slot(kind).as_mut() {
            let _ = popup.panel.resize(ui::Rect::new(0.0, 0.0, rect.w, rect.h));
        }
        // build-new 27: live shared texture first.
        {
            let surface = match kind {
                PopupKind::Menu => DustSurface::Menu,
                PopupKind::Settings => DustSurface::Settings,
                PopupKind::Tuning => DustSurface::Tuning,
                PopupKind::Stats => return None,
            };
            let duration = self.dust_duration_s();
            if self.try_live_dust(surface, rect, radius, duration, true) {
                return Some(duration);
            }
        }
        let captured = {
            let glass = self.glass.as_ref()?;
            glass.begin_capture();
            match kind {
                PopupKind::Menu => self.redraw_menu(),
                PopupKind::Settings => self.redraw_settings(),
                PopupKind::Tuning => self.redraw_tuning(),
                PopupKind::Stats => return None,
            }
            glass.take_capture()
        };
        let Some((w, h, pixels)) = captured else {
            // build-new 24 fallback: offscreen readback failed
            // (logged in glass.rs). Show the popup for one
            // frame, screenshot it like the close path, then
            // assemble from those pixels (corner mask cuts
            // the background). Caller hides it again via
            // show_popup_assembling.
            let mut origin = windows::Win32::Foundation::POINT {
                x: rect.x.round() as i32,
                y: rect.y.round() as i32,
            };
            unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
            if let Some(popup) = self.popup_slot(kind).as_mut() {
                popup.panel.set_offset(0.0, 0.0);
                popup.panel.set_opacity(1.0);
                popup.panel.set_visible(true);
                unsafe {
                    let _ = SetWindowPos(
                        popup.hwnd, Some(HWND_TOP), origin.x, origin.y,
                        rect.w.round() as i32, rect.h.round() as i32,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE);
                }
            }
            match kind {
                PopupKind::Menu => self.redraw_menu(),
                PopupKind::Settings => self.redraw_settings(),
                PopupKind::Tuning => self.redraw_tuning(),
                PopupKind::Stats => return None,
            }
            self.commit_dcomp("popup assemble screenshot fallback");
            let duration = self.dust_duration_s();
            let ok = self.dust_play_capture(rect, radius, duration, true);
            self.log(&format!(
                "dust assemble screenshot fallback kind={} ok={ok}", kind.name()));
            return if ok { Some(duration) } else { None };
        };
        let _ = (w, h);
        let duration = self.dust_duration_s();
        let ok = self.dust_play_pixels(pixels, rect, radius, duration, true);
        if ok { Some(duration) } else { None }
    }

    /// Copy the popup's on-screen pixels into the dust overlay.
    /// False (not visible, app in background, GPU trouble) keeps
    /// the normal fade.
    fn play_dust(&mut self, kind: PopupKind) -> bool {
        let Some(hwnd) = self.popup_ref(kind).map(|p| p.hwnd) else { return false };
        let mut rect = RECT::default();
        unsafe {
            let front = GetForegroundWindow();
            if (front != self.hwnd && front != hwnd)
                || !IsWindowVisible(hwnd).as_bool()
                || GetWindowRect(hwnd, &mut rect).is_err() {
                return false;
            }
        }
        let Some(radius) = self.popup_radius(kind) else { return false };
        let duration = self.dust_duration_s();
        // build-new 27 live first (client-coord rect for
        // backdrop sampling), screenshot static fallback.
        {
            let mut origin = windows::Win32::Foundation::POINT { x: 0, y: 0 };
            unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
            let client_rect = ui::Rect::new(
                (rect.left - origin.x) as f32, (rect.top - origin.y) as f32,
                (rect.right - rect.left) as f32,
                (rect.bottom - rect.top) as f32);
            let surface = match kind {
                PopupKind::Menu => DustSurface::Menu,
                PopupKind::Tuning => DustSurface::Tuning,
                _ => DustSurface::Settings,
            };
            if self.try_live_dust(surface, client_rect, radius, duration, false) {
                return true;
            }
        }
        let mut origin = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        unsafe { let _ = ClientToScreen(self.hwnd, &mut origin); }
        let client_rect = ui::Rect::new(
            (rect.left - origin.x) as f32, (rect.top - origin.y) as f32,
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32);
        self.dust_play_capture(client_rect, radius, duration, false)
    }

    /// build-new 18: menu/settings close with the reverse of
    /// their entrance (sink + fade, normal duration). Logical state
    /// clears FIRST and capture/focus hand back immediately, so
    /// input is never modal during the exit; the HWND stays
    /// visible only as a click-through fading shell, finished
    /// by TIMER_POPUP_EXIT (watchdog backstop in check_popups:
    /// past-deadline or foreground-lost exits hide at once, so
    /// pixels still cannot outlive logic beyond the animation).
    /// Stats stays a synchronous hide (keyboard surface).
    /// User-initiated close: dust may play (menu/settings).
    fn close_popup(&mut self, kind: PopupKind) {
        self.close_popup_inner(kind, true);
    }

    /// Switch/system close (mutual exclusion, resize, focus
    /// loss, watchdog, app close): never dust. The panel still
    /// gets the normal 280ms fade, and no screenshot is taken
    /// for an effect the next popup would cancel anyway.
    fn close_popup_without_dust(&mut self, kind: PopupKind) {
        self.close_popup_inner(kind, false);
    }

    fn close_popup_inner(&mut self, kind: PopupKind, allow_dust: bool) {
        let was_open = match kind {
            PopupKind::Menu => self.menu_rect.take().is_some(),
            PopupKind::Settings => std::mem::replace(&mut self.settings_open, false),
            PopupKind::Stats => std::mem::replace(&mut self.stats_open, false),
            PopupKind::Tuning => std::mem::replace(&mut self.tuning_open, false),
        };
        if !was_open || self.closing_popup == Some(kind) {
            // build-new 50: even a stale close must not leave
            // capture parked on a hidden popup. Build-new 51:
            // only when capture is actually parked on THIS
            // popup — a stale close while another popup is
            // open or a main drag runs must not touch them.
            if self.popup_ref(kind).map(|p| p.hwnd)
                == Some(unsafe { GetCapture() })
            {
                self.cancel_pointer_drag("popup close stale", CaptureOwner::Popup(kind));
            }
            return;
        }
        self.closing_popup = Some(kind);
        if matches!(self.hover_glass, Some(a) if a.kind == kind) {
            self.hover_glass = None;
        }
        // build-new 50: popup close force-releases capture
        // and drops any half-finished drag (gear-stick fix).
        self.cancel_pointer_drag("popup close", CaptureOwner::Popup(kind));
        if kind == PopupKind::Settings {
            // Page spring owns the panel pixels; end it so the
            // morph/dust capture below redraws the logical page
            // (build-new 45; stale-page flash class, cf. 43).
            self.stop_page_anim(false);
            self.end_name_input();
        }
        if kind == PopupKind::Menu {
            self.stop_page_anim(false);
            if self.name_host == PopupKind::Menu {
                self.end_name_input();
            }
            self.hover_glass = None;
        }
        if kind == PopupKind::Tuning {
            // Closing mid-drag must not lose the value.
            self.finish_tuning_drag();
            self.stop_tuning_scroll();
            self.tuning_hover = None;
        }
        if matches!(self.hover, Hit::MenuItem(_) | Hit::SettingsRow(_) | Hit::SettingsClose | Hit::TuningRow(_) | Hit::TuningClose) {
            self.hover = Hit::None;
        }
        // Closing mid-assemble: cancel the overlay and hide at
        // once; the panel was never visible, so there is
        // nothing to fade or dissolve (clean cancel, no ghost).
        let morphing = allow_dust && self.try_morph_close(kind);
        if morphing {
            self.popup_anims[kind.index()] = None;
            self.set_popup_click_through(kind, true);
        }
        // A plain close must still give the absorbed gear back.
        if kind == PopupKind::Settings && !morphing {
            if let Some(panel) = &self.panel_settings_btn {
                panel.set_visible(true);
            }
        }
        let assembling = self.popup_assembling(kind);
        if assembling {
            self.cancel_dust();
            // Cancel the scheduled handoff fade-in too, or it
            // would fire later on a hidden/reopened panel.
            if let Some(popup) = self.popup_ref(kind) {
                popup.panel.set_opacity(0.0);
            }
            self.popup_anims[kind.index()] = None;
        }
        let dusted = allow_dust
            && !assembling
            && matches!(kind, PopupKind::Menu | PopupKind::Settings | PopupKind::Tuning)
            && self.popup_anim_mode() == PopupAnimMode::Dust
            && self.play_dust(kind);
        let animated = !morphing && !dusted && !assembling
            && self.popup_ref(kind).is_some(); // build-new 64 stats fade
        if let Some(popup) = self.popup_ref(kind) {
            unsafe {
                if GetCapture() == popup.hwnd {
                    let _ = ReleaseCapture();
                }
                if !animated && !morphing && !dusted {
                    let _ = ShowWindow(popup.hwnd, SW_HIDE);
                }
                let _ = SetFocus(Some(self.hwnd));
            }
        }
        if animated {
            // Interrupt an entrance mid-flight from its current
            // value; proportional duration keeps the pace.
            let (cur_offset, cur_opacity) = self.popup_anims[kind.index()]
                .filter(|a| !a.assembling)
                .map(|a| a.current())
                .unwrap_or((0.0, 1.0));
            let full_ms = self.normal_anim_ms();
            let duration_ms = ((full_ms as f32 * cur_opacity)
                .round() as u32)
                .clamp(90.min(full_ms), full_ms);
            self.set_popup_click_through(kind, true);
            if let Some(popup) = self.popup_ref(kind) {
                let log = self.paths.logs.join("app.log");
                glass::animate(&self.dcomp_device, &popup.panel.visual,
                    AnimProp::OffsetY, cur_offset, 14.0 * self.scale,
                    duration_ms, &log);
                glass::animate(&self.dcomp_device, &popup.panel.visual,
                    AnimProp::Opacity, cur_opacity, 0.0, duration_ms, &log);
            }
            self.popup_anims[kind.index()] = Some(PopupAnim {
                exiting: true,
                assembling: false,
                started: Instant::now(),
                duration_ms,
                from_offset_y: cur_offset,
                from_opacity: cur_opacity,
                to_offset_y: 14.0 * self.scale,
                to_opacity: 0.0,
            });
            self.commit_dcomp("popup close");
            self.arm_popup_exit_timer();
        } else if dusted {
            // build-new 108: panel stays complete under the
            // particle layer and crossfades out over the
            // handoff window instead of vanishing before the
            // first particle frame (close flash). Exit timer
            // hides the HWND at the dust deadline.
            self.set_popup_click_through(kind, true);
            let duration_ms = ((self.dust_duration_s() * 1000.0).round() as u32).max(1);
            if let Some(popup) = self.popup_ref(kind) {
                let log = self.paths.logs.join("app.log");
                glass::animate(&self.dcomp_device, &popup.panel.visual,
                    AnimProp::Opacity, 1.0, 0.0,
                    crate::tuning::get().dust_handoff_ms as u32, &log);
            }
            self.popup_anims[kind.index()] = Some(PopupAnim {
                exiting: true,
                assembling: false,
                started: Instant::now(),
                duration_ms,
                from_offset_y: 0.0,
                from_opacity: 1.0,
                to_offset_y: 0.0,
                to_opacity: 0.0,
            });
            self.commit_dcomp("popup dust close crossfade");
            self.arm_popup_exit_timer();
        } else {
            self.popup_anims[kind.index()] = None;
        }
        self.closing_popup = None;
        self.log(&format!("{} popup close", kind.name()));
        self.redraw_ui();
        // build-new 22: suite position is re-judged on the
        // next pointer move (immediate evaluation here could
        // flicker during popup mutual-exclusion switches);
        // the idle-cursor rule resumes from this spot. A
        // popup opening right after kills the timer again.
        self.arm_cursor_hide_timer(self.last_mouse.0, self.last_mouse.1);
    }

    fn open_menu(&mut self, x: i32, y: i32) {
        // Mutual exclusion, clean input state, hold-speed
        // restore: same hygiene as before.
        self.set_settings_open_without_dust(false, "menu open");
        self.set_stats_open(false, "menu open");
        self.set_tuning_open_without_dust(false, "menu open");
        self.press = None;
        self.pressed_hit = Hit::None;
        self.drag_mode = DragMode::None;
        self.last_left_click = None;
        self.pending_top_click = None;
        self.end_hold_speed("menu open");
        unsafe { let _ = ReleaseCapture(); }
        if !self.ensure_popup(PopupKind::Menu) {
            return;
        }
        self.wake_ui_for_popup();
        self.resample_backdrop_if_paused();
        let rect = ui::menu_rect(
            self.width as f32, self.height as f32, x as f32, y as f32, self.scale);
        self.menu_rect = Some(rect);
        self.menu_anchor = (x as f32, y as f32);
        self.menu_page = 0;
        self.menu_fav_scroll = 0.0;
        self.hover_glass = None;
        self.hover = Hit::None;
        let morph = self.try_morph_open(PopupKind::Menu, rect);
        match morph.then_some(3.0).or_else(|| self.try_dust_assemble(PopupKind::Menu, rect)) {
            Some(duration) => self.show_popup_assembling(PopupKind::Menu, rect, duration),
            None => {
                self.show_popup(PopupKind::Menu, rect);
                self.redraw_menu();
            }
        }
        self.log(&format!("menu open at client=({x},{y})"));
    }

    fn close_menu(&mut self) {
        self.close_popup(PopupKind::Menu);
    }

    fn close_menu_without_dust(&mut self) {
        self.close_popup_without_dust(PopupKind::Menu);
    }

    fn redraw_menu(&self) {
        if let (Some(glass), Some(popup), Some(rect)) =
            (&self.glass, &self.menu_popup, self.menu_rect)
        {
            let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
            // build-new 108: layered like settings (base <
            // hover glass < content text). Capture paths and
            // page-slide frames collapse to the full draw;
            // morph content capture hides the split layers.
            if glass.any_capture_armed() || self.page_anim.is_some()
                || popup.content.borrow().is_none() {
                if glass.content_capture_armed() {
                    if let Some(panel) = popup.content.borrow().as_ref() {
                        panel.set_visible(false);
                    }
                    if let Some(panel) = popup.hover.borrow().as_ref() {
                        panel.set_visible(false);
                    }
                }
                glass.draw_menu(&popup.panel, local, rect, &self.snapshot());
                return;
            }
            let snap = self.snapshot();
            glass.draw_menu_base(&popup.panel, local, rect, &snap);
            if let Some(panel) = popup.content.borrow_mut().as_mut() {
                let _ = panel.resize(local);
                panel.set_offset(0.0, 0.0);
                glass.draw_menu_content(panel, local, rect, &snap);
                panel.set_visible(true);
            }
            self.redraw_hover_glass(PopupKind::Menu);
            self.commit_dcomp("menu layers");
        }
    }

    /// Menu item activation. Toggle items (speed / amf_frc /
    /// playback mode) keep the menu open and redraw it so the
    /// new value is visible in place — previously the menu
    /// closed instantly and the click looked like it did
    /// nothing. All other items close first, then execute.
    /// Every activation logs item + action + result.
    fn menu_activate(&mut self, index: usize) {
        // build-new 107 order: play / open / locate / speed /
        // AMF / mode / switch favorites / settings / fullscreen
        // / exit. Prev/next removed from the menu only.
        let (action, keep_open): (&str, bool) = match index {
            0 => ("toggle_pause", false),
            1 => ("open_file", false),
            2 => ("open_file_location", false),
            3 => ("cycle_speed", true),
            4 => ("toggle_amf_frc", true),
            5 => ("toggle_playback_mode", true),
            6 => ("switch_favorites", true),
            7 => ("settings", false),
            8 => ("toggle_fullscreen", false),
            9 => ("exit", false),
            _ => ("unknown", false),
        };
        if index == 2 && (self.live_mode || self.current_file.is_none()) {
            // Disabled row: no file to reveal (or live .m3u).
            self.log("menu action item=2 action=open_file_location disabled");
            return;
        }
        if index == 7 {
            // Menu -> settings is a popup switch, not a close:
            // no dust flash before settings opens.
            self.close_menu_without_dust();
        } else if !keep_open {
            self.close_menu();
        }
        match index {
            0 => self.toggle_pause(),
            1 => self.open_file_dialog(),
            2 => self.open_file_location(),
            3 => self.cycle_speed(),
            4 => self.settings_row_activate(2),
            5 => self.toggle_playback_mode(),
            6 => self.open_menu_folders(),
            7 => self.toggle_settings(),
            8 => self.toggle_fullscreen(),
            9 => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => {}
        }
        glass::append_log(&self.paths.logs.join("app.log"), &format!(
            "menu action item={index} action={action} keep_open={keep_open}              speed={:.2} amf_frc={} mode={} paused={}",
            self.speed,
            self.settings.amf_frc_enabled,
            self.settings.playback_mode.label(),
            self.get_property_flag("pause"),
        ));
        if keep_open && index != 6 {
            self.redraw_menu();
        }
    }

    /// Reveal the current file in Explorer, selected.
    fn open_file_location(&mut self) {
        let Some(file) = self.current_file.clone() else { return };
        if self.live_mode {
            return;
        }
        let wide_path = wide(&file.to_string_lossy());
        unsafe {
            let pidl = windows::Win32::UI::Shell::ILCreateFromPathW(
                PCWSTR(wide_path.as_ptr()));
            if pidl.is_null() {
                self.log(&format!("open file location: ILCreateFromPathW failed {}", file.display()));
                return;
            }
            let hr = windows::Win32::UI::Shell::SHOpenFolderAndSelectItems(
                pidl, None, 0);
            windows::Win32::UI::Shell::ILFree(Some(pidl));
            if hr.is_err() {
                self.log(&format!("open file location failed {hr:?} {}", file.display()));
            }
        }
    }

    /// Menu favorites page: same folder list/refresh as the
    /// settings sub-page, hosted in the menu panel.
    fn open_menu_folders(&mut self) {
        self.fav_folders = crate::favorites::list_folders(&self.paths.data_dir());
        // 117: opening the list never re-selects another
        // folder when the selected file is missing.
        self.menu_fav_scroll = 0.0;
        self.name_error = "";
        self.goto_menu_page(1, 1.0);
    }

    /// Top strip (capsule / window-button row and the blank area
    /// around them) acts as the title bar of the borderless window.
    fn is_top_zone(&self, y: i32) -> bool {
        (y as f32) <= self.layout.capsule.bottom() + 8.0 * self.scale
    }

    /// Hand the drag to the OS caption-move loop (Aero snap, shake,
    /// maximize-by-dragging all come free). Blocks until mouse-up;
    /// the press is already cleared so no click/seek fires after.
    fn start_window_drag(&mut self, x: i32, y: i32) {
        self.press = None;
        self.last_left_click = None;
        self.pending_top_click = None;
        unsafe {
            let _ = ReleaseCapture();
            let mut pt = windows::Win32::Foundation::POINT { x, y };
            let _ = ClientToScreen(self.hwnd, &mut pt);
            let lparam = LPARAM(((pt.y as isize) << 16) | (pt.x as isize & 0xffff));
            SendMessageW(self.hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(lparam));
        }
        self.redraw_ui();
    }

    /// Left press routing: window buttons / controls first, then the
    /// top title strip (drag + double-click maximize), then video
    /// gestures (click seek-back, double-click fullscreen).
    fn on_left_down(&mut self, x: i32, y: i32) {
        // An open context menu owns the click, on button-DOWN
        // (respond on press, not release — apple-design/emil):
        // - on an item: activate immediately;
        // - on menu padding: swallow, stay open;
        // - anywhere else (video / other panels): close only.
        // In every case the matching button-up is swallowed so it
        // cannot pause, drag the window, or activate what is under
        // the menu. Activation no longer depends on the release
        // landing on the exact same hit, which a stale capture or
        // a few px of pointer drift used to silently swallow.
        // Single routing decision (ui::route_click): while the
        // menu is open it is the absolute input owner — item
        // clicks activate, padding swallows, any outside click
        // (video, sidebar, settings underneath) only dismisses.
        // Menu open but the click reached the main window:
        // capture was lost. Dismiss only, swallow the up.
        if let Some(kind) = self.popup_open() {
            // Popup open but the click reached the main window:
            // capture was lost. Dismiss only, swallow the up.
            self.swallow_left_up = true;
            self.press = None;
            self.close_popup(kind);
            return;
        }
        let hit = self.hit_test(x as f32, y as f32);
        let on_top_panel = hit == Hit::Panel
            && (self.layout.capsule.contains(x as f32, y as f32)
                || self.layout.window_bar.contains(x as f32, y as f32));
        if hit != Hit::Video && hit != Hit::None && !on_top_panel {
            self.pending_top_click = None;
            self.on_ui_button_down(x, y);
            return;
        }
        if self.is_top_zone(y) {
            // A top-strip click never becomes seek-back/fullscreen.
            self.last_left_click = None;
            if let Some((started, px, py)) = self.pending_top_click.take() {
                let gap = started.elapsed().as_millis() as u64;
                let dbl = unsafe { GetDoubleClickTime() } as u64;
                let dx = ((x - px) as f32 / self.scale).round() as i32;
                let dy = ((y - py) as f32 / self.scale).round() as i32;
                if gesture::is_double_click(gap, dx, dy, dbl) {
                    self.toggle_maximize();
                    return;
                }
            }
            self.pending_top_click = Some((Instant::now(), x, y));
            self.on_button_down(Button::Left, x, y, true);
            return;
        }
        self.pending_top_click = None;
        self.on_button_down(Button::Left, x, y, false);
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_KEY_HOLD => {
                unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_KEY_HOLD); }
                // Right arrow still held at the threshold: engage
                // hold-speed, remember the speed to restore.
                if let Some(state) = &mut self.right_key {
                    if !state.engaged {
                        // Key already physically up (keyup lost
                        // before the threshold): treat as the
                        // short press it was, never engage.
                        if unsafe { GetAsyncKeyState(VK_RIGHT.0 as i32) } >= 0 {
                            self.on_key_up(VK_RIGHT.0);
                        } else {
                            state.engaged = true;
                            self.pending_seek.set(None);
                            state.prev_speed = self.base_speed;
                            let speed = self.settings.hold_speed;
                            let prev = state.prev_speed;
                            self.log(&format!(
                                "hold-speed start speed={speed:.2} prev={prev:.2}"));
                            self.ramp_speed(speed);
                        }
                    }
                }
            }
            TIMER_SPEED_RAMP => self.speed_ramp_tick(),
            TIMER_POPUP_EXIT => {
                for kind in [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning] {
                    match self.popup_anims[kind.index()] {
                        Some(a) if a.exiting && Instant::now() >= a.deadline() =>
                            self.finish_popup_exit(kind),
                        Some(a) if a.assembling && Instant::now() >= a.deadline() =>
                            self.finish_popup_assemble(kind),
                        _ => {}
                    }
                }
                self.arm_popup_exit_timer();
            }
            TIMER_TITLE => self.update_title(),
            TIMER_ANIM => self.on_anim_timer(),
            TIMER_HOVER => {
                if self.hover_since.elapsed().as_secs_f32() >= HOVER_OUT {
                    unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_HOVER); }
                }
                self.redraw_ui();
            }
            TIMER_UI => {
                // Hold-speed watchdog: WM_KEYUP can be lost
                // (modal popup gate/focus steal/UAC) leaving
                // hold-speed stuck on after release — the
                // reported bug. Poll the physical key; if it
                // is up while we still think it is held, run
                // the normal key-up path (restore prev speed,
                // or short-press seek if never engaged).
                self.poll_hold_key("timer");
                self.check_popups();
                if self.settings.sidebar_pinned && !self.sidebar_revealed {
                    self.set_sidebar_revealed(true, "pinned");
                    self.redraw_sidebar();
                }
                self.check_eof();
                self.poll_thumbs();
                self.measure_actual_rate();
                // Safety net: once a show/hide/slide animation should be
                // done, snap panels to their exact final offset/opacity so
                // a broken animation can never leave the UI invisible.
                self.finish_float_dust();
                if let Some(at) = self.settle_at {
                    if Instant::now() >= at {
                        self.settle_at = None;
                        self.apply_panel_offsets();
                        self.redraw_ui();
                    }
                }
                if self.ui_visible {
                    // Also while paused, so seek-while-paused moves
                    // the progress bar (no mpv OSD anymore).
                    self.redraw_control();
                }
                // F5 overlay refresh, throttled to ~3x/s so the
                // property reads never tax playback.
                if self.stats_open {
                    let due = self.stats_refreshed
                        .map(|at| at.elapsed() >= std::time::Duration::from_millis(333))
                        .unwrap_or(true);
                    if due {
                        self.stats_lines = self.collect_stats();
                        self.stats_refreshed = Some(Instant::now());
                        self.redraw_stats();
                    }
                }
            }
            TIMER_HIDE_UI => {
                unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_HIDE_UI); }
                // build-new 22: eye mode is position-driven; the
                // seconds timer must never hide the suite there
                // (a timer armed before toggling eye on lands
                // here and dies). Eye off keeps the exact
                // build-new 21 inactivity behaviour below.
                if !self.settings.control_autohide {
                    // Hover exemption (build-new 6): pointer resting
                    // on the control bar / sidebar (or any visible
                    // glass panel) never auto-hides. Re-arm and
                    // re-check; moving away lets the next expiry
                    // hide normally (mouse move also re-arms).
                    let hovering_panel = self.ui_visible
                        && self.over_visible_panel(self.last_mouse.0, self.last_mouse.1);
                    if self.drag_mode == DragMode::None && self.popup_open().is_none()
                        && !hovering_panel {
                        self.hide_ui();
                    } else {
                        // Menu/settings/drag in progress: check again
                        // later instead of letting the timer die (the
                        // UI would then never auto-hide again).
                        unsafe { SetTimer(Some(self.hwnd), TIMER_HIDE_UI, self.hide_ui_delay_ms(), None); }
                    }
                }
            }
            TIMER_CURSOR_HIDE => {
                unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
                // build-new 22: eye mode only. Pointer rested
                // 0.5s over video/non-chrome: hide just the
                // cursor. Any move restores it (on_mouse_move /
                // NC move); resting on chrome never hides it.
                if self.settings.control_autohide
                    && self.popup_open().is_none()
                    && self.drag_mode == DragMode::None
                    && self.press.is_none()
                    && self.autoscroll.is_none()
                    && !self.pointer_over_chrome(self.last_mouse.0, self.last_mouse.1)
                {
                    self.cursor_hidden = true;
                    unsafe { SetCursor(None); }
                }
            }
            _ => {}
        }
    }

    fn on_key(&mut self, vk: u16) {
        if self.autoscroll.is_some() {
            self.stop_autoscroll();
            if vk == VK_ESCAPE.0 { return; }
        }
        // Modal popup: every key is dead except Esc (exit
        // popup) and F6 closing the tuning panel.
        if self.popup_open().is_some() && vk != VK_ESCAPE.0
            && !(vk == VK_F6.0 && self.tuning_open) {
            return;
        }
        // build-new 74: while searching, keys belong to the
        // search field (WM_CHAR); only Esc closes.
        if self.search_open {
            if vk == VK_ESCAPE.0 { self.close_search(); }
            return;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match vk {
            v if v == VK_SPACE.0 || v == VK_K.0 => self.toggle_pause(),
            v if v == VK_LEFT.0 => self.seek_relative(-self.settings.click_seek_seconds),
            v if v == VK_RIGHT.0 => {
                // First press only (auto-repeat filtered in wnd_proc
                // for this key): start the hold timer. Short press
                // seeks on key-up; holding engages hold-speed.
                if self.right_key.is_none() {
                    // Self-heal a previously stuck hold: current
                    // speed differs from base with no hold active.
                    if (self.speed - self.base_speed).abs() > 0.01 {
                        self.log(&format!(
                            "hold-speed self-heal: speed={:.2} base={:.2}, restoring base",
                            self.speed, self.base_speed));
                        let base = self.base_speed;
                        self.set_speed(base);
                    }
                    self.log(&format!(
                        "hold-speed keydown base={:.2} hold={:.2}",
                        self.base_speed, self.settings.hold_speed));
                    self.right_key = Some(RightKeyState { engaged: false, prev_speed: self.base_speed });
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_KEY_HOLD, crate::tuning::get().beh_hold_ms as u32, None);
                    }
                }
            }
            v if v == VK_UP.0 => self.adjust_volume(5.0),
            v if v == VK_DOWN.0 => self.adjust_volume(-5.0),
            v if v == VK_M.0 => self.toggle_mute(),
            v if v == VK_F.0 => self.toggle_fullscreen(),
            v if v == VK_TAB.0 => self.toggle_stats(),
            v if v == VK_ESCAPE.0 => {
                if let Some(kind) = self.popup_open() {
                    match kind {
                        PopupKind::Settings => self.set_settings_open(false, "esc"),
                        PopupKind::Stats => self.set_stats_open(false, "esc"),
                        PopupKind::Menu => self.close_menu(),
                        PopupKind::Tuning => self.set_tuning_open(false, "esc"),
                    }
                } else if self.fullscreen {
                    self.toggle_fullscreen();
                }
            }
            v if v == VK_D.0 && ctrl => {
                self.log("favorite toggle via Ctrl+D");
                self.toggle_favorite_current();
            }
            v if v == VK_F5.0 || v == VK_L.0 => self.toggle_sidebar(),
            v if v == VK_F6.0 => self.toggle_tuning(),
            v if v == VK_S.0 => self.toggle_settings(),
            v if v == VK_O.0 => {
                let _ = ctrl;
                self.open_file_dialog();
            }
            _ => {}
        }
    }



    /// Once-a-second actual playback rate: time-pos delta over
    /// wall-clock delta. Logs while speed != 1, for 10s after
    /// any speed change, or whenever actual rate deviates from
    /// the speed property by >15% (the build #18 symptom:
    /// property 1.00, playback still fast). Seek jumps reset
    /// the sample instead of logging a bogus rate.
    fn measure_actual_rate(&mut self) {
        if self.mpv.is_none() || self.get_property_flag("pause") {
            self.rate_sample = None;
            return;
        }
        let Some(pos) = self.get_property_double("time-pos") else { return };
        let drops = self.get_property_double("frame-drop-count").unwrap_or(0.0) as i64;
        let now = Instant::now();
        if let Some((at, prev_pos, prev_drops)) = self.rate_sample {
            let wall = now.duration_since(at).as_secs_f64();
            if wall < 1.0 {
                return;
            }
            let delta = pos - prev_pos;
            self.rate_sample = Some((now, pos, drops));
            if delta < 0.0 || delta > wall * 4.0 {
                return; // seek, not playback
            }
            let actual = delta / wall;
            let recent = self.last_speed_change
                .map(|t| t.elapsed() < std::time::Duration::from_secs(10))
                .unwrap_or(false);
            if (self.speed - 1.0).abs() > 0.01 || recent
                || (actual - self.speed).abs() > self.speed * 0.15 {
                self.log(&format!(
                    "rate actual={actual:.2}x speed={:.2} avsync={} drops=+{}",
                    self.speed,
                    self.get_property_double("avsync")
                        .map(|v| format!("{v:.3}"))
                        .unwrap_or_else(|| "-".into()),
                    drops - prev_drops));
            }
        } else {
            self.rate_sample = Some((now, pos, drops));
        }
    }

    /// Physical-key watchdog, called from TIMER_UI and every
    /// rendered frame. High bit of GetAsyncKeyState = key down.
    fn poll_hold_key(&mut self, source: &str) {
        if self.right_key.is_some()
            && unsafe { GetAsyncKeyState(VK_RIGHT.0 as i32) } & (0x8000u16 as i16) == 0
        {
            self.log(&format!(
                "hold-speed watchdog ({source}): key physically up, restoring"));
            self.on_key_up(VK_RIGHT.0);
        }
    }

    fn on_key_up(&mut self, vk: u16) {
        if vk == VK_RIGHT.0 {
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_KEY_HOLD); }
            match self.right_key.take() {
                Some(state) if state.engaged => {
                    self.log(&format!(
                        "hold-speed end restore={:.2}", state.prev_speed));
                    self.ramp_speed(state.prev_speed);
                }
                Some(_state) => {
                    self.seek_relative(self.settings.click_seek_seconds);
                }
                None => {
                    self.log("hold-speed keyup with no active hold (ignored)");
                }
            }
        }
    }

    /// Restore hold-speed if engaged (focus loss / popup open /
    /// app deactivation): same end state as key-up, logged.
    fn end_hold_speed(&mut self, why: &str) {
        unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_KEY_HOLD); }
        if let Some(state) = self.right_key.take() {
            if state.engaged {
                self.log(&format!(
                    "hold-speed end ({why}) restore={:.2}", state.prev_speed));
                self.ramp_speed(state.prev_speed);
            }
        }
    }

    /// Focus loss must not leave hold-speed stuck on, a menu
    /// hanging open, or half-finished input state behind.
    fn on_focus_lost(&mut self) {
        // build-new 101: composition dies with focus; do not
        // leave a stale inline composition drawn.
        if !self.ime_comp.is_empty() {
            self.clear_ime_comp();
            self.refresh_input_capsule();
        }
        if let Some(panel) = &self.panel_magnifier {
            panel.set_visible(false);
        }
        self.restore_cursor();
        unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
        self.set_sidebar_revealed(false, "focus lost");
        self.set_window_revealed(false, "focus lost");
        self.set_float_revealed(0, false);
        self.set_float_revealed(1, false);
        // build-new 22: eye mode suite follows pointer
        // position; focus gone means pointer gone. Eye off
        // keeps the seconds behaviour untouched.
        if self.settings.control_autohide {
            self.hide_ui();
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
            self.restore_cursor();
        }
        self.stop_autoscroll();
        self.hard_dismiss_popups("focus lost");
        self.cancel_seek_preview();
        self.press = None;
        self.pressed_hit = Hit::None;
        self.drag_mode = DragMode::None;
        self.end_hold_speed("focus lost");
    }

    // ---- glass UI ------------------------------------------------------

    /// Displayed playback position: drag preview first, then a
    /// pending seek's target until mpv settles (build-new 48, no
    /// bounce back to the old position), then mpv's time-pos.
    fn display_pos(&self) -> f64 {
        if let Some(preview) = self.seek_preview {
            return preview;
        }
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        if let Some((target, old, fired)) = self.pending_seek.get() {
            if pending_seek_settled(
                target, old, pos,
                self.get_property_flag("seeking"),
                fired.elapsed().as_secs_f64(),
            ) {
                self.pending_seek.set(None);
            } else {
                return target;
            }
        }
        pos
    }

    fn snapshot(&self) -> UiSnapshot<'_> {
        // Track parsing only while the media page is showing:
        // snapshot() runs on every redraw/backdrop tick.
        let (sub_label, audio_label) = if self.settings_open && self.settings_page == 2 {
            (self.track_label("sub"), self.track_label("audio"))
        } else {
            ((String::new(), String::new()), (String::new(), String::new()))
        };
        // build-new 64: icon swap detection
        // (Cell state; snapshot is &self and runs every redraw).
        let paused_now = self.get_property_flag("pause");
        let icon_swap_t = match self.icon_state.get() {
            None => { self.icon_state.set(Some((paused_now, Instant::now() - std::time::Duration::from_secs(1)))); 1.0 }
            Some((prev, _at)) if prev != paused_now => {
                self.icon_state.set(Some((paused_now, Instant::now())));
                self.kick_spring_tick();
                0.0
            }
            Some((_, at)) => crate::morph::spring_progress(
                at.elapsed().as_secs_f32(), crate::tuning::get().anim_icon_response, crate::tuning::get().anim_icon_damping).clamp(0.0, 1.0),
        };
        let (press_hit, press_scale) = if self.pressed_hit != Hit::None {
            let e = self.pressed_at.map(|at| crate::morph::spring_progress(
                at.elapsed().as_secs_f32(), crate::tuning::get().anim_press_response, crate::tuning::get().anim_press_damping)).unwrap_or(1.0);
            (self.pressed_hit, 1.0 - crate::tuning::get().anim_press_depth * e.clamp(0.0, 1.0))
        } else if let Some(at) = self.released_at {
            // Underdamped spring: overshoots past 1.0, rebound.
            let e = crate::morph::spring_progress(at.elapsed().as_secs_f32(), crate::tuning::get().anim_release_response, crate::tuning::get().anim_release_damping);
            (self.released_hit,
             self.released_from + (1.0 - self.released_from) * e)
        } else { (Hit::None, 1.0) };
        UiSnapshot {
            paused: paused_now,
            // While dragging the progress bar the bar/label show
            // the pointer's preview position, not mpv's (the
            // seek only fires on release).
            pos: if self.live_mode {
                (self.display_pos() - self.live_window().0).max(0.0)
            } else {
                self.display_pos()
            },
            dur: if self.live_mode {
                let w = self.live_window();
                (w.1 - w.0).max(1.0)
            } else {
                self.get_property_double("duration").unwrap_or(0.0)
            },
            volume: self.settings.volume,
            muted: self.settings.muted,
            speed: self.speed,
            filename: self.current_file.as_ref()
                .and_then(|f| f.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            playlist: &self.playlist,
            current_index: self.current_index,
            sort_label: ui::sort_label(self.settings.sidebar_sort),
            scroll_px: self.sidebar_display_scroll(),
            hover: self.hover,
            hover_t: self.hover_level(),
            prev_hover: self.prev_hover,
            prev_t: self.fading_level(),
            glass_frost: self.settings.glass_frost,
            glass_render_scale: self.settings.glass_render_scale,
            sidebar_pinned: self.settings.sidebar_pinned,
            settings_page: self.settings_page,
            thumb_disk_cache: self.settings.thumb_disk_cache,
            cache_secs: self.settings.cache_secs,
            thumb_cache_mb: self.settings.thumb_cache_mb,
            live_rewind_gb: self.settings.live_rewind_gb,
            popup_anim_mode: self.settings.popup_anim_mode,
            normal_anim_duration: self.settings.normal_anim_duration,
            dust_duration: self.settings.dust_duration,
            apple_anim_duration: self.settings.apple_anim_duration,
            settings_edit: self.settings_edit.as_ref().map(|(pg,r,txt,sel)| (*pg,*r,txt.as_str(),*sel)),
            control_autohide: self.settings.control_autohide,
            glass_refraction: self.settings.glass_refraction,
            glass_dispersion: self.settings.glass_dispersion,
            pressed: self.pressed_hit,
            hold_speed: self.settings.hold_speed,
            thumb_size: self.settings.thumb_size,
            show_filename: self.settings.show_filename,
            show_file_size: self.settings.show_file_size,
            playback_mode: self.settings.playback_mode,
            sidebar_visible: self.settings.sidebar_visible,
            fullscreen: self.fullscreen,
            thumbs: &self.thumbs,
            thumb_aspects: &self.thumb_aspects,
            sidebar_row_heights: &self.sidebar_row_heights,
            click_seek_seconds: self.settings.click_seek_seconds,
            wheel_scroll_multiplier: self.settings.wheel_scroll_multiplier,
            autoscroll_anchor: self.autoscroll.map(|a| (
                a.anchor_x - self.layout.sidebar.x,
                a.anchor_y - self.layout.sidebar.y)),
            current_favorited: self.current_file.as_ref()
                .map(|f| self.favorites.contains(f)).unwrap_or(false),
            float_scale: [
                self.float_pop[0].as_ref().map(|p| p.motion.pop_scale()).unwrap_or(1.0),
                self.float_pop[1].as_ref().map(|p| p.motion.pop_scale()).unwrap_or(1.0),
            ],
            star_animating: self.favorite_anim.is_some(),
            favorite_bubble: self.favorite_bubble,
            favorites_mode: self.favorites_mode,
            favorites_name: &self.settings.favorites_name,
            fav_folders: &self.fav_folders,
            settings_scroll: self.settings_scroll_now(),
            tuning_scroll: self.tuning_scroll_now(),
            tuning_hover: self.tuning_hover,
            folder_naming: self.name_open || matches!(&self.morph, Some(m) if m.naming),
            folder_error: self.name_error,
            folder_name: crate::favorites::folder_title_for_file(
                self.current_file.as_deref()),
            search_button_hidden: self.search_open || matches!(&self.morph, Some(m) if m.search),
            amf_frc_enabled: self.settings.amf_frc_enabled,
            start_fullscreen: self.settings.start_fullscreen,
            ui_hide_seconds: self.settings.ui_hide_seconds,
            glass_opacity: self.settings.glass_opacity,
            seek_active: self.seek_preview.is_some()
                || self.pending_seek.get().is_some()
                || self.pressed_hit == Hit::Progress,
            has_file: self.current_file.is_some(),
            can_locate: !self.live_mode && self.current_file.is_some(),
            menu_page: if self.menu_rect.is_some() { self.menu_page } else { 0 },
            menu_fav_scroll: self.menu_fav_scroll,
            menu_hover_y: self.hover_glass_present(PopupKind::Menu)
                .filter(|_| self.menu_page == 0).map(|(r, _)| r.y),
            menu_hover_alpha: self.hover_glass_present(PopupKind::Menu)
                .map(|(_, a)| a).unwrap_or(0.0),
            scale: self.scale,
            maximized: self.is_maximized(),
            subtitle_enabled: self.settings.subtitle_enabled,
            subtitle_label: sub_label.0,
            subtitle_hint: sub_label.1,
            audio_label: audio_label.0,
            audio_hint: audio_label.1,
            magnifier_enabled: self.magnifier_enabled,
            magnifier_square: self.settings.magnifier_square,
            magnifier_size: self.settings.magnifier_size,
            magnifier_zoom: self.settings.magnifier_zoom,
            native_highlight: self.panel_highlight.borrow().is_some(),
            icon_swap_t,
            press_hit,
            press_scale,
        }
    }

    /// build-new 113: presented (on-screen) rects for glass
    /// backdrop sampling. The slide/rise animations translate
    /// the whole pre-drawn panel via DComp offset; sampling
    /// at the landed layout rect made the background image
    /// travel WITH the panel (the tree glued to the sidebar)
    /// instead of staying put like real glass. AnimState
    /// shares the DComp ease-out cubic, so current() is the
    /// presented origin; settled it equals the layout rect.
    fn sidebar_presented_rect(&self) -> ui::Rect {
        let mut r = self.layout.sidebar;
        if let Some(a) = &self.sidebar_anim {
            r.x = a.current();
        }
        r
    }

    fn control_presented_rect(&self) -> ui::Rect {
        let mut r = self.layout.control_bar;
        if let Some(a) = &self.control_anim {
            r.y = a.current();
        }
        r
    }

    /// Float buttons present at rounded offsets
    /// (apply_panel_offsets / drag); sample there, not at
    /// the unrounded layout origin.
    fn float_presented_rect(r: ui::Rect) -> ui::Rect {
        ui::Rect::new(r.x.round(), r.y.round(), r.w, r.h)
    }

    fn redraw_ui(&self) {
        let Some(glass) = &self.glass else {
            if !self.logged_no_glass.replace(true) {
                glass::append_log(
                    &self.paths.logs.join("app.log"),
                    "redraw_ui skipped: glass renderer unavailable",
                );
            }
            return;
        };
        let snap = self.snapshot();
        if self.magnifier_enabled {
            if let Some(panel) = &self.panel_magnifier {
                glass.draw_magnifier(panel, self.magnifier_rect, &snap);
            }
        }
        if let Some(panel) = &self.panel_control { glass.draw_control_bar(panel, self.control_presented_rect(), &snap); }
        // build-new 60: during resize drag the merged panel
        // is the sidebar; otherwise the trio.
        if self.sidebar_merged_shown && !self.sidebar_settling {
            self.draw_sidebar_merged();
        } else {
            // build-new 115: backdrop + active real page redraw
            // in place, slide or not; inactive page keeps its
            // own surfaces and only moves/fades as a root.
            if let Some(panel) = &self.panel_sidebar_backdrop { glass.draw_sidebar_backdrop(panel, self.sidebar_presented_rect(), &snap); }
            self.place_thumb_covers();
            if let Some(panel) = &self.panel_sidebar_content {
                glass.draw_sidebar_content(panel, self.layout.sidebar, &snap,
                    self.sidebar_scroll_base, sidebar_overscan(self.scale));
            }
            self.place_highlight(None);
            if let Some(panel) = &self.panel_sidebar { glass.draw_sidebar(panel, self.layout.sidebar, &snap); }
            self.redraw_scroll_knob();
        }
        if let Some(panel) = &self.panel_capsule { glass.draw_capsule(panel, self.layout.capsule, &snap); }
        self.redraw_search_resting();
        if let Some(panel) = &self.panel_favorite { glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap); }
        if let Some(panel) = &self.panel_settings_btn { glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap); }
        if let Some(panel) = &self.panel_window { glass.draw_window_controls(panel, self.layout.window_bar, &snap); }
        self.redraw_settings();
        self.redraw_tuning();
        self.redraw_stats();
        if let (Some(popup), Some(rect)) = (&self.menu_popup, self.menu_rect) {
            let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
            glass.draw_menu(&popup.panel, local, rect, &snap);
        }
    }

    /// build-new 49: redraw only star + gear panels (pop tick
    /// path); full redraw_ui per tick starved the 62 Hz timer.
    fn redraw_float_buttons(&self) {
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        if let Some(panel) = &self.panel_favorite { glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap); }
        if let Some(panel) = &self.panel_settings_btn { glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap); }
    }

    fn redraw_control(&self) {
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        if let Some(panel) = &self.panel_control { glass.draw_control_bar(panel, self.control_presented_rect(), &snap); }
    }

    /// Redraw only surfaces carrying the blurred backdrop
    /// (capture tick): control/capsule/star/window/sidebar
    /// backdrop + open popups. Content/frame are transparent
    /// over the backdrop and need no per-capture redraw.
    fn redraw_backdrop_panels(&self) {
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        if self.magnifier_enabled {
            if let Some(panel) = &self.panel_magnifier {
                glass.draw_magnifier(panel, self.magnifier_rect, &snap);
            }
        }
        // build-new 114: while a glass slide runs, the
        // DwmFlush tick owns control/float resampling at the
        // driven offset; this 12 ms path repainting them at
        // its own phase is exactly the stepped refresh.
        let control_sliding =
            self.control_anim.map(|a| a.active()).unwrap_or(false);
        let float_moving = self.float_zoom.is_some()
            || matches!(self.drag_mode,
                DragMode::FavoriteBtn | DragMode::SettingsBtn);
        // Only surfaces that are on screen: this runs per frame.
        if self.ui_visible {
            if !control_sliding {
                if let Some(panel) = &self.panel_control { glass.draw_control_bar(panel, self.control_presented_rect(), &snap); }
            }
            if let Some(panel) = &self.panel_capsule { glass.draw_capsule(panel, self.layout.capsule, &snap); }
            if !float_moving {
                if self.current_file.is_some() {
                    if let Some(panel) = &self.panel_favorite { glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap); }
                }
                if let Some(panel) = &self.panel_settings_btn { glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap); }
            }
            if let Some(panel) = &self.panel_window { glass.draw_window_controls(panel, self.layout.window_bar, &snap); }
        }
        if !self.ui_visible && !float_moving && self.favorite_on_screen() {
            if let Some(panel) = &self.panel_favorite { glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap); }
        }
        if !self.ui_visible && !float_moving && self.settings_btn_on_screen() {
            if let Some(panel) = &self.panel_settings_btn { glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap); }
        }
        if !self.ui_visible && self.window_on_screen() {
            if let Some(panel) = &self.panel_window { glass.draw_window_controls(panel, self.layout.window_bar, &snap); }
        }
        // build-new 113: retracting sidebar has
        // sidebar_revealed=false already; keep resampling
        // the backdrop at the presented x until it lands.
        if self.sidebar_on_screen()
            || self.sidebar_anim.map(|a| a.active()).unwrap_or(false) {
            if self.sidebar_merged_shown {
                // build-new 61: merged redraws ONLY on the
                // DwmFlush drag tick (latest backdrop sample
                // is picked up there); the 12 ms backdrop
                // path no longer presents merged on its own
                // unsynchronised rhythm.
            } else {
                // build-new 114: slide tick owns the backdrop
                // resample while the sidebar moves.
                if !self.sidebar_anim.map(|a| a.active()).unwrap_or(false) {
                    if let Some(panel) = &self.panel_sidebar_backdrop { glass.draw_sidebar_backdrop(panel, self.sidebar_presented_rect(), &snap); }
                }
                if self.sidebar_on_screen() {
                    if self.sidebar_page_anim.is_none() {
                        self.redraw_search_resting();
                    }
                    self.redraw_scroll_knob();
                    if self.sidebar_page_anim.is_some() {
                        let (_, ix, _, _) = self.sidebar_page_pose();
                        self.redraw_inactive_scroll_knob(ix);
                    }
                }
            }
        }
        // build-new 99: while the settings scroll animation
        // runs, the compositor owns the rows; the 12 ms
        // backdrop path must not repaint settings at all or
        // it fights the offset animation for the UI thread.
        // Settled, only the glass base tracks the backdrop.
        // build-new 107: while dust assembles, the base-only
        // tick would erase the captured options mid-handoff;
        // particles own the panel until finish restores layers.
        if self.settings_scroll_anim.is_none()
            && !self.popup_assembling(PopupKind::Settings) {
            self.redraw_settings_base_only();
            self.redraw_hover_glass(PopupKind::Settings);
        }
        if self.tuning_scroll_anim.is_none()
            && !self.popup_assembling(PopupKind::Tuning) {
            self.redraw_tuning_base_only();
            self.redraw_hover_glass(PopupKind::Tuning);
        }
        self.redraw_stats();
        if !self.popup_assembling(PopupKind::Menu) && self.page_anim.is_none() {
            if let (Some(popup), Some(rect)) = (&self.menu_popup, self.menu_rect) {
                let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
                // build-new 108: base only; content text and
                // hover glass are their own layers above.
                glass.draw_menu_base(&popup.panel, local, rect, &snap);
                self.redraw_hover_glass(PopupKind::Menu);
            }
        }
    }

    fn redraw_window_buttons(&self) {
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        if let Some(panel) = &self.panel_window {
            glass.draw_window_controls(panel, self.layout.window_bar, &snap);
        }
    }

    /// Put the playing frame on the current row. `slide_ms`
    /// glides it from wherever it is now; None keeps a running
    /// glide (retargeted if rows or buffer moved) or snaps.
    fn place_highlight(&self, slide_ms: Option<u32>) {
        let mut slot = self.panel_highlight.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let Some(glass) = &self.glass else { return };
        let mut parts = self.highlight_parts.borrow_mut();
        if parts.len() < 3 {
            return;
        }
        let Some(idx) = self.current_index.filter(|i| *i < self.sidebar_row_heights.len()) else {
            panel.set_visible(false);
            self.highlight.set(None);
            self.commit_dcomp("highlight hide");
            return;
        };
        let s = ui::sane_scale(self.scale);
        let to = ui::sidebar_row_top(&self.sidebar_row_heights, idx);
        let w = (self.layout.sidebar.w - 28.0 * s).max(2.0).round();
        let h = (self.sidebar_row_heights[idx] - 6.0 * s).max(2.0).round();
        let base = self.sidebar_scroll_base;
        // build-new 72: pieces are preallocated to the widest
        // sidebar and redrawn only when width/scale changes;
        // a row switch (any aspect) does ZERO ResizeBuffers
        // and ZERO redraw, so nothing can flash.
        let cap = (16.0 * s).round().max(4.0);
        let unit = (8.0 * s).round().max(2.0);
        let hl = crate::tuning::get();
        let style_changed = self.highlight_style.get()
            .is_none_or(|(f, s)| (f - hl.hl_fill).abs() > 0.0001
                || (s - hl.hl_stroke).abs() > 0.0001);
        let geom_changed = style_changed || self.highlight_geom.get()
            .is_none_or(|(gw, gc)| (gw - w).abs() > 0.5 || (gc - cap).abs() > 0.5);
        if geom_changed {
            let alloc_w = (640.0 * s).max(w);
            for (i, part) in parts.iter_mut().enumerate() {
                let ph = if i == 1 { unit } else { cap };
                if let Err(e) = part.resize_prealloc(
                    ui::Rect::new(0.0, 0.0, w, ph), alloc_w, ph) {
                    self.log(&format!("highlight part resize failed: {e}"));
                    return;
                }
                glass.draw_highlight_part(part, w, cap, self.scale, i as u8);
            }
            self.highlight_geom.set(Some((w, cap)));
            self.highlight_style.set(Some((hl.hl_fill, hl.hl_stroke)));
        }
        let prev = self.highlight.get();
        let y = |top: f32| sidebar_overscan(self.scale) + top + 3.0 * s - base;
        let x = (10.0 * s).round();
        // Pin the three pieces at a static frame height.
        let pin_pieces = |parts: &mut [Panel], height: f32| {
            parts[0].set_offset(0.0, 0.0);
            parts[1].set_offset(0.0, cap);
            let mid = ((height - cap * 2.0).max(0.0)) / unit;
            if let Err(e) = self.dcomp_device.set_scale_y(&parts[1].visual, mid) {
                self.log(&format!("highlight mid scale failed: {e}"));
            }
            parts[2].set_offset(0.0, height - cap);
            for part in parts.iter() {
                part.set_visible(true);
            }
        };
        // build-new 71+72: while a switch is being set up, pin
        // the frame to its OLD row and OLD height under the
        // new buffer base. No commit here: the caller's
        // content offset commits both together.
        if self.highlight_hold.get() {
            if let Some(m) = prev {
                let t = m.started.elapsed().as_secs_f32();
                let dur = m.ms as f32 / 1000.0;
                let at = glass::ease_out_value(m.from, m.to, t, dur);
                let at_h = glass::ease_out_value(m.from_h, m.to_h, t, dur);
                panel.set_offset(x, y(at));
                pin_pieces(&mut parts, at_h);
                panel.set_visible(true);
                self.highlight.set(Some(HighlightMove {
                    from: at, to: at, from_h: at_h, to_h: at_h,
                    base, ms: 0, ..m
                }));
            }
            return;
        }
        let rebased = prev.is_some_and(|m| (m.base - base).abs() >= 0.5);
        if slide_ms.is_none() && !geom_changed
            && prev.is_some_and(|m| (m.to - to).abs() < 0.5
                && (m.to_h - h).abs() < 0.5
                && (m.base - base).abs() < 0.5) {
            panel.set_visible(true);
            return;
        }
        let (current, current_h, remaining) = match prev {
            Some(m) => {
                let t = m.started.elapsed().as_secs_f32();
                let dur = m.ms as f32 / 1000.0;
                let left = m.ms.saturating_sub((t * 1000.0) as u32);
                (glass::ease_out_value(m.from, m.to, t, dur),
                 glass::ease_out_value(m.from_h, m.to_h, t, dur), left)
            }
            None => (to, h, 0),
        };
        // A height-only change (thumbnail aspect arriving for
        // the playing row) still morphs, never hard-jumps.
        let ms = slide_ms.unwrap_or(if (current_h - h).abs() > 0.5
            || (current - to).abs() > 0.5 {
            remaining.max(crate::tuning::get().anim_center_ms as u32)
        } else {
            remaining
        });
        panel.set_visible(true);
        if ms > 0 && prev.is_some()
            && ((current - to).abs() > 0.5 || (current_h - h).abs() > 0.5) {
            // Arm position + height first, commit ONCE: root
            // offset, bottom-cap offset and middle scale all
            // start on the same compositor frame, same curve,
            // same duration. Corners/stroke never deform.
            let log = self.paths.logs.join("app.log");
            parts[0].set_offset(0.0, 0.0);
            parts[1].set_offset(0.0, cap);
            for part in parts.iter() {
                part.set_visible(true);
            }
            let mid_from = ((current_h - cap * 2.0).max(0.0)) / unit;
            let mid_to = ((h - cap * 2.0).max(0.0)) / unit;
            if let Err(e) = self.dcomp_device.animate_scale_y(
                &parts[1].visual, mid_from, mid_to, ms) {
                self.log(&format!("highlight mid animate failed: {e}"));
                let _ = self.dcomp_device.set_scale_y(&parts[1].visual, mid_to);
            }
            glass::animate_deferred(&self.dcomp_device, &parts[2].visual,
                AnimProp::OffsetY, current_h - cap, h - cap, ms, &log);
            // Pin X (and the start Y) statically first:
            // set_offset clears any OffsetY animation, so the
            // glide is armed after it, exactly once.
            panel.set_offset(x, y(current));
            glass::animate_deferred(&self.dcomp_device, &panel.visual,
                AnimProp::OffsetY, y(current), y(to), ms, &log);
            if !rebased {
                self.commit_dcomp("highlight glide");
            }
        } else {
            panel.set_offset(x, y(to));
            pin_pieces(&mut parts, h);
            // A rebase commits together with the content offset.
            if !rebased {
                self.commit_dcomp("highlight place");
            }
        }
        self.highlight.set(Some(HighlightMove {
            from: current, to, from_h: current_h, to_h: h,
            base, started: Instant::now(), ms,
        }));
    }

    fn redraw_sidebar_frame(&self) {
        if self.sidebar_merged_shown && !self.sidebar_settling { return; }
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        if let Some(panel) = &self.panel_sidebar { glass.draw_sidebar(panel, self.layout.sidebar, &snap); }
        self.redraw_scroll_knob();
    }

    /// Knob rect (sidebar-local, 1px padded) for a scroll offset.
    fn scroll_knob_rect(&self, scroll: f32) -> Option<ui::Rect> {
        let sb = self.layout.sidebar;
        let (_, thumb, _) = ui::sidebar_scrollbar(
            ui::Rect::new(0.0, 0.0, sb.w, sb.h), scroll,
            &self.sidebar_row_heights, self.scale)?;
        Some(ui::Rect::new(thumb.x - 1.0, thumb.y - 1.0,
            (thumb.w + 2.0).round(), (thumb.h + 2.0).round()))
    }

    /// Draw the knob; move it only when no compositor
    /// animation owns its position.
    fn redraw_scroll_knob(&self) {
        // build-new 66: merged host owns the knob during
        // drag/page/settle; never force the trio knob visible.
        if self.sidebar_merged_shown || self.sidebar_settling { return; }
        let Some(glass) = &self.glass else { return };
        let mut slot = self.panel_scroll_knob.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let Some(rect) = self.scroll_knob_rect(self.sidebar_display_scroll()) else {
            panel.set_visible(false);
            return;
        };
        if let Err(e) = panel.resize(rect) {
            self.log(&format!("scroll knob resize failed: {e}"));
        }
        if self.sidebar_scroll_anim.is_none() {
            panel.set_offset(rect.x, rect.y);
        }
        panel.set_visible(true);
        let presented = self.sidebar_presented_rect();
        let (page_x, _, _, _) = self.sidebar_page_pose();
        let snap = self.snapshot();
        glass.draw_scroll_knob(panel, ui::Rect::new(
            presented.x + page_x + rect.x,
            presented.y + rect.y, rect.w, rect.h), &snap);
    }

    /// Same curve and duration as the list, on the compositor.
    fn animate_scroll_knob(&self, from: f32, to: f32, duration: u32, linear: bool) {
        let (Some(a), Some(b)) = (self.scroll_knob_rect(from), self.scroll_knob_rect(to)) else { return };
        let slot = self.panel_scroll_knob.borrow();
        let Some(panel) = slot.as_ref() else { return };
        let log = self.paths.logs.join("app.log");
        let run = if linear { glass::animate_linear } else { glass::animate };
        run(&self.dcomp_device, &panel.visual, AnimProp::OffsetY, a.y, b.y, duration, &log);
    }

    fn redraw_sidebar_content(&self) {
        if self.sidebar_merged_shown && !self.sidebar_settling { return; }
        let Some(glass) = &self.glass else { return };
        let snap = self.snapshot();
        self.place_thumb_covers();
        if let Some(panel) = &self.panel_sidebar_content {
            glass.draw_sidebar_content(panel, self.layout.sidebar, &snap,
                self.sidebar_scroll_base, sidebar_overscan(self.scale));
        }
        self.place_highlight(None);
    }

    fn redraw_sidebar(&self) {
        self.redraw_sidebar_content();
        self.redraw_sidebar_frame();
    }

    fn sidebar_display_scroll(&self) -> f32 {
        self.sidebar_scroll_anim
            .map(|a| a.current())
            .unwrap_or(self.sidebar_scroll_display)
    }

    fn set_content_offset(&self) {
        if let Some(panel) = &self.panel_sidebar_content {
            panel.set_offset(0.0,
                -(sidebar_overscan(self.scale)
                    + (self.sidebar_display_scroll() - self.sidebar_scroll_base)));
        }
        self.commit_dcomp("sidebar scroll offset");
    }

    /// Pin display=target; rebase the content buffer when the
    /// target leaves the overscan window (or when forced).
    fn sync_sidebar_scroll(&mut self, force_rebase: bool) {
        self.sidebar_scroll_anim = None;
        self.sidebar_scroll_display = self.sidebar_scroll;
        let over = sidebar_overscan(self.scale);
        if force_rebase || (self.sidebar_scroll - self.sidebar_scroll_base).abs() > over - 40.0 * self.scale {
            self.sidebar_scroll_base = self.sidebar_scroll;
            self.redraw_sidebar_content();
        }
        self.set_content_offset();
        self.redraw_sidebar_frame();
    }

    /// True while any sidebar scroll motion is in flight
    /// (wheel animation, middle-click autoscroll, scrollbar
    /// drag). Layout/backdrop/thumbnail work keys off this.
    fn sidebar_scrolling(&self) -> bool {
        self.autoscroll.is_some()
            || self.drag_mode == DragMode::SidebarScroll
            || self.sidebar_scroll_anim
                .map(|a| a.started.elapsed()
                    < std::time::Duration::from_millis(a.duration_ms as u64))
                .unwrap_or(false)
    }

    /// Mark scroll activity: remember direction, push the
    /// layout-settle deadline out, keep the anim timer alive
    /// and throttle thumbnail workers to one while scrolling
    /// (HDD seeks must not fight playback + scroll).
    fn note_sidebar_scroll(&mut self, dir: f32) {
        if dir.abs() > 0.01 { self.sidebar_scroll_dir = dir.signum(); }
        self.sidebar_scroll_settle_at =
            Some(Instant::now() + std::time::Duration::from_millis(crate::tuning::get().beh_thumb_settle_ms as u64));
        if let Some(worker) = &self.thumb_worker {
            worker.set_throttled(true);
        }
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
    }

    /// Apply deferred thumbnail-aspect row heights once the
    /// scroll has settled. Final rows still use the true
    /// aspect ratio; only the timing changed.
    fn settle_sidebar_layout(&mut self) {
        if !self.sidebar_layout_pending || self.sidebar_scrolling() {
            return;
        }
        if self.sidebar_scroll_settle_at
            .map(|at| Instant::now() < at).unwrap_or(false) {
            return;
        }
        self.sidebar_layout_pending = false;
        self.sidebar_scroll_settle_at = None;
        self.refresh_sidebar_row_heights();
        self.sync_sidebar_scroll(false);
        self.redraw_sidebar_content();
        self.redraw_sidebar_frame();
        if let Some(worker) = &self.thumb_worker {
            worker.set_throttled(self.speed > 1.0);
        }
        self.request_thumbs();
    }

    /// Native scroll: wheel retargets a DComp offset animation
    /// (compositor interpolates at refresh rate, zero D2D per
    /// frame); autoscroll/drag set the offset directly (1:1
    /// with the pointer, no easing lag - gestures skill).
    /// Redraw happens only on rebase or thumbnail arrival.
    fn set_sidebar_scroll(&mut self, target: f32, animate: bool) {
        let target = ui::clamp_scroll(
            self.layout.sidebar, target, &self.sidebar_row_heights, self.scale);
        if (target - self.sidebar_scroll).abs() < 0.01 && self.sidebar_scroll_anim.is_none() {
            return;
        }
        self.cancel_row_anim();
        let dir = target - self.sidebar_scroll;
        self.sidebar_scroll = target;
        self.note_sidebar_scroll(dir);
        self.request_thumbs();
        let over = sidebar_overscan(self.scale);
        if !animate {
            self.sync_sidebar_scroll(false);
            return;
        }
        let from = self.sidebar_display_scroll();
        // Rebase first if either end leaves the buffer, keeping
        // the presented position identical across the redraw.
        if (target - self.sidebar_scroll_base).abs() > over - 40.0 * self.scale
            || (from - self.sidebar_scroll_base).abs() > over - 40.0 * self.scale {
            self.sidebar_scroll_base =
                target - (target - from).signum() * over * 0.35;
            self.redraw_sidebar_content();
            self.sidebar_scroll_display = from;
            self.set_content_offset();
        }
        let dist = (target - from).abs();
        let duration = self.scroll_ms_override.take()
            .unwrap_or((crate::tuning::get().anim_scroll_base_ms + dist * crate::tuning::get().anim_scroll_per_px).min(crate::tuning::get().anim_scroll_max_ms) as u32);
        if let Some(panel) = &self.panel_sidebar_content {
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                -(over + (from - self.sidebar_scroll_base)),
                -(over + (target - self.sidebar_scroll_base)),
                duration, &self.paths.logs.join("app.log"));
        }
        self.animate_scroll_knob(from, target, duration, false);
        self.sidebar_scroll_anim = Some(AnimState {
            started: Instant::now(), from, to: target, duration_ms: duration, linear: false });
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        self.redraw_scroll_knob();
    }

    fn apply_panel_offsets(&self) {
        // build-new 116: while the suite show/hide animation is
        // in flight, do not pin control/capsule to their final
        // offset/opacity (a load or settle landing mid-fade
        // snapped them, reading as a flash). The settle timer
        // re-runs this after the animation lands.
        let suite_animating =
            self.control_anim.map(|a| a.active()).unwrap_or(false);
        if let Some(panel) = &self.panel_control {
            if !suite_animating {
                let y = if self.ui_visible { self.layout.control_bar.y } else { self.layout.control_bar.y + crate::tuning::get().beh_control_rise_px * self.scale };
                panel.set_offset(self.layout.control_bar.x, y);
                panel.set_opacity(if self.ui_visible { 1.0 } else { 0.0 });
            }
        }
        if let Some(panel) = &self.panel_capsule {
            panel.set_offset(self.layout.capsule.x, self.layout.capsule.y);
            if !suite_animating {
                panel.set_opacity(if self.ui_visible { 1.0 } else { 0.0 });
            }
        }
        if let Some(panel) = &self.panel_favorite {
            panel.set_offset(self.layout.favorite_btn.x.round(), self.layout.favorite_btn.y.round());
            if self.float_dust_until[0].is_none() && self.float_pop[0].is_none() {
                panel.set_opacity(if self.favorite_on_screen() { 1.0 } else { 0.0 });
            }
        }
        if let Some(panel) = &self.panel_settings_btn {
            panel.set_offset(self.layout.settings_btn.x.round(), self.layout.settings_btn.y.round());
            if self.float_dust_until[1].is_none() && self.float_pop[1].is_none() {
                panel.set_opacity(if self.settings_btn_on_screen() { 1.0 } else { 0.0 });
            }
        }
        if let Some(root) = &self.sidebar_root {
            // build-new 60: merged drag owns root offset.
            // build-new 67: during settle root may reset to
            // final geometry; commit is deferred to flip.
            if !self.sidebar_merged_shown || self.sidebar_settling {
            let x = if self.sidebar_revealed {
                self.layout.sidebar.x
            } else {
                self.layout.sidebar.x + self.layout.sidebar.w + ui::PANEL_MARGIN * self.scale
            };
            // build-new 116: same mid-animation rule for the
            // sidebar root; its reveal slide owns offset and
            // opacity until it lands, then settle pins finals.
            if !self.sidebar_anim.map(|a| a.active()).unwrap_or(false) {
                glass::set_visual_offset(root, x, self.layout.sidebar.y, &self.paths.logs.join("app.log"));
                glass::set_visual_opacity(
                    root, if self.sidebar_on_screen() { 1.0 } else { 0.0 });
            }
            }
        }
        if let Some(root) = &self.window_root {
            glass::set_visual_offset(
                root, self.layout.window_bar.x, self.layout.window_bar.y,
                &self.paths.logs.join("app.log"));
            glass::set_visual_opacity(root, if self.window_on_screen() { 1.0 } else { 0.0 });
        }
        // Single geometry source: child panels of a root stay at
        // local (0,0); only the root carries client offset. Pin
        // every relayout so a stray offset can never reappear as
        // a misaligned second pill (build #30).
        if let Some(panel) = &self.panel_window { panel.set_offset(0.0, 0.0); }
        if let Some(panel) = &self.panel_sidebar_backdrop { panel.set_offset(0.0, 0.0); }
        if let Some(panel) = &self.panel_sidebar { panel.set_offset(0.0, 0.0); }
        if let Some(panel) = &self.inactive_sidebar_page.frame {
            panel.set_offset(0.0, 0.0);
        }
        // build-new 115: landed pages pinned on every relayout
        // commit; a running slide owns the pose instead.
        if self.sidebar_page_anim.is_none() {
            self.pin_sidebar_pages();
        }
        // build-new 66: idle merged host pinned hidden at
        // (0,0) on every commit; drag/settle own it.
        if !self.sidebar_merged_shown && !self.sidebar_settling {
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
                panel.set_offset(0.0, 0.0);
            }
        }
        self.commit_dcomp("apply panel offsets");
    }

    /// Arm the settle safety net, keeping the EARLIEST deadline:
    /// later animations must not push back pinning an already
    /// closed panel invisible (that delay is the ghost-menu
    /// window where pixels outlive logic).
    fn arm_settle(&mut self, ms: u64) {
        let at = Instant::now() + std::time::Duration::from_millis(ms);
        // Latest wins (build-new 31): a long float dust/normal
        // animation must not be pinned mid-flight by the
        // control bar's shorter settle.
        self.settle_at = Some(match self.settle_at {
            Some(existing) if existing > at => existing,
            _ => at,
        });
    }

    fn hide_ui_delay_ms(&self) -> u32 {
        (self.settings.ui_hide_seconds.clamp(0.5, 60.0) * 1000.0).round() as u32
    }

    /// Restore the cursor if auto-hide hid it. Called on every
    /// UI wake, popup open (via show_ui) and focus loss, so the
    /// pointer can never stay invisible over other apps.
    fn restore_cursor(&mut self) {
        // build-new 56: magnifier owns the hidden cursor.
        if self.magnifier_enabled {
            self.cursor_hidden = true;
            unsafe { SetCursor(None); }
            return;
        }
        if self.cursor_hidden {
            self.cursor_hidden = false;
            unsafe {
                if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                    SetCursor(Some(c));
                }
            }
        }
    }

    /// build-new 22: pointer resting on visible chrome (suite
    /// surfaces while shown, revealed sidebar, window-button
    /// apron). Invisible surfaces do not count: resting where
    /// the capsule would be while the suite is hidden is
    /// resting over video.
    fn pointer_over_chrome(&self, x: i32, y: i32) -> bool {
        let (x, y) = (x as f32, y as f32);
        (self.ui_visible
            && ui::control_suite_keep(x, y, &self.layout, self.scale, self.current_file.is_some()))
            || (self.sidebar_on_screen()
                && self.layout.sidebar.expanded(14.0 * self.scale, 0.0).contains(x, y))
            || ui::window_edge_reveal(x, y, self.layout.window_bar, self.scale)
            || (self.favorite_on_screen()
                && self.layout.favorite_btn.expanded(14.0 * self.scale, 14.0 * self.scale).contains(x, y))
            || (self.settings_btn_on_screen()
                && self.layout.settings_btn.expanded(14.0 * self.scale, 14.0 * self.scale).contains(x, y))
    }

    /// build-new 22: eye-mode cursor rule. Movement shows the
    /// cursor (caller restored it); resting 0.5s over video
    /// hides only the cursor. Over chrome / popup / drag /
    /// press / autoscroll the cursor stays. Eye off: no-op
    /// beyond killing any stale timer (seconds rule owns it).
    fn arm_cursor_hide_timer(&self, x: i32, y: i32) {
        unsafe {
            if self.settings.control_autohide
                && self.popup_open().is_none()
                && self.drag_mode == DragMode::None
                && self.press.is_none()
                && self.autoscroll.is_none()
                && !self.pointer_over_chrome(x, y)
            {
                SetTimer(Some(self.hwnd), TIMER_CURSOR_HIDE, crate::tuning::get().beh_cursor_hide_ms as u32, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE);
            }
        }
    }

    /// build-new 22: evaluate eye-mode suite visibility from
    /// pointer position alone. Bottom wake zone shows; while
    /// shown, leaving every keep surface hides immediately
    /// (no grace timer, movement outside cannot postpone).
    /// Guards (popup/drag/press/autoscroll) freeze the state.
    /// build-new 116: hits that belong to the sidebar surface
    /// itself (SidebarToggle is the control-bar button, not
    /// sidebar-origin). Eye mode: these never wake the suite.
    fn is_sidebar_hit(hit: Hit) -> bool {
        matches!(hit, Hit::SidebarPin | Hit::SidebarSearch
            | Hit::SidebarItem(_) | Hit::SidebarSort
            | Hit::SidebarClose | Hit::SidebarFavorites
            | Hit::SidebarScrollbar | Hit::SidebarResize)
    }

    /// build-new 116: a sidebar-origin action is executing in
    /// eye mode, so suite wakes on its synchronous call chain
    /// (load_file / load_channel / toggle_sidebar) are skipped.
    fn suite_wake_suppressed(&self) -> bool {
        self.settings.control_autohide && self.sidebar_action
    }

    /// build-new 116: pointer is over the revealed sidebar
    /// (plus the usual 14px apron). The sidebar is an
    /// independent surface in eye mode: its lower part overlaps
    /// the bottom wake strip, but resting/operating there must
    /// neither wake the suite nor keep it up.
    fn pointer_in_sidebar(&self, x: i32, y: i32) -> bool {
        self.sidebar_on_screen()
            && self.layout.sidebar
                .expanded(14.0 * self.scale, 14.0 * self.scale)
                .contains(x as f32, y as f32)
    }

    fn update_eye_suite(&mut self, x: i32, y: i32) {
        if !self.settings.control_autohide
            || self.popup_open().is_some()
            || self.drag_mode != DragMode::None
            || self.press.is_some()
            || self.autoscroll.is_some()
        {
            return;
        }
        if self.pointer_in_sidebar(x, y) {
            // Entering the sidebar hides the suite once; staying
            // and operating there never re-wakes it (116).
            if self.ui_visible {
                self.hide_ui();
            }
        } else if ui::control_suite_wake(x as f32, y as f32, &self.layout, self.scale) {
            self.show_ui();
        } else if self.ui_visible
            && !ui::control_suite_keep(
                x as f32, y as f32, &self.layout, self.scale, self.current_file.is_some())
        {
            self.hide_ui();
        }
    }

    fn show_ui(&mut self) {
        self.restore_cursor();
        if self.settings.control_autohide {
            // Position-driven: no seconds timer. Keyboard /
            // wheel wakes stay up until the next pointer move
            // outside the keep zone; cursor idle rule still
            // applies from the last known position.
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_HIDE_UI); }
            self.arm_cursor_hide_timer(self.last_mouse.0, self.last_mouse.1);
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE);
                SetTimer(Some(self.hwnd), TIMER_HIDE_UI, self.hide_ui_delay_ms(), None);
            }
        }
        if self.ui_visible {
            // Already visible: still re-pin the floating buttons
            // (favorite opacity depends on current_file, which
            // may have just appeared - build #22 invisible star).
            if self.current_file.is_some() && self.float_dust_until[0].is_none() {
                if let Some(panel) = &self.panel_favorite {
                    panel.set_opacity(1.0);
                }
            }
            if self.float_dust_until[1].is_none() {
                if let Some(panel) = &self.panel_settings_btn {
                    panel.set_opacity(1.0);
                }
            }
            self.commit_dcomp("floating button pin");
            return;
        }
        self.ui_visible = true;
        // Control bar rises + fades in; capsule/sidebar fade. DComp
        // compositor animation, interruptible from current value.
        let from_y = self.control_anim.map(|a| a.current())
            .unwrap_or(self.layout.control_bar.y + crate::tuning::get().beh_control_rise_px * self.scale);
        let to_y = self.layout.control_bar.y;
        if let Some(panel) = &self.panel_control {
            // build-new 114: offset self-driven per vsync
            // with the glass resample (tick_glass_slide);
            // opacity stays on the compositor.
            panel.set_offset(self.layout.control_bar.x, from_y);
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
        self.control_anim = Some(AnimState { started: Instant::now(), from: from_y, to: to_y, duration_ms: crate::tuning::get().anim_control_bar_ms as u32, linear: false });
        self.ensure_spring_tick();
        self.arm_settle(crate::tuning::get().anim_control_bar_ms as u32 as u64 + 60);
        if let Some(panel) = &self.panel_capsule {
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
        if !self.window_revealed {
            if let Some(root) = &self.window_root {
                glass::animate(&self.dcomp_device, root, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
            }
        }
        // Floating buttons: eye mode follows the selected
        // popup animation (build-new 31: dust assemble /
        // normal fade, Apple falls back to normal) instead of
        // fading with the control bar; already independently
        // revealed buttons are left alone. Eye-off seconds
        // mode unchanged: fade with the suite.
        if self.settings.control_autohide {
            self.animate_float_suite(true);
        } else {
            self.float_dust_until = [None, None];
            if self.current_file.is_some() && !self.favorite_revealed
                && !self.settings.favorite_pinned {
                if let Some(panel) = &self.panel_favorite {
                    glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
                }
            }
            if !self.settings_btn_revealed {
                if let Some(panel) = &self.panel_settings_btn {
                    glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
                }
            }
        }
        // build-new 116: in eye mode the sidebar root opacity
        // is owned by the sidebar reveal animation alone;
        // waking the suite must not restart its fade (that
        // restart was part of the whole-UI flash). Eye off
        // keeps the suite-owned fade.
        if self.sidebar_revealed && !self.settings.control_autohide {
            if let Some(root) = &self.sidebar_root {
                glass::animate(&self.dcomp_device, root, AnimProp::Opacity, 0.0, 1.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
            }
        }
        // DComp fade/slide runs on the compositor; the timer
        // only drives autoscroll/star/settle bookkeeping.
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        // Paused video produces no frames: resample the backdrop now.
        if self.current_file.is_some() && self.get_property_flag("pause") {
            self.last_backdrop_capture = None;
            self.render_frame_forced();
        }
        self.redraw_ui();
    }

    /// Pointer over a visible glass surface (auto-hide mode
    /// must not yank the UI away mid-interaction).
    fn over_visible_panel(&self, x: i32, y: i32) -> bool {
        let (x, y) = (x as f32, y as f32);
        self.layout.control_bar.contains(x, y)
            || self.layout.capsule.contains(x, y)
            || self.layout.window_bar.contains(x, y)
            || (self.current_file.is_some() && self.layout.favorite_btn.contains(x, y))
            || self.layout.settings_btn.contains(x, y)
            || (self.sidebar_revealed && self.layout.sidebar.contains(x, y))
    }
    /// Sidebar counts as on screen when revealed and either
    /// the UI is up, it is pinned, or control auto-hide mode
    /// is on (build-new 6: sidebar logic independent of the
    /// control bar, so it can pop out while the bar is hidden).
    fn sidebar_on_screen(&self) -> bool {
        self.sidebar_revealed
            && (self.ui_visible || self.settings.sidebar_pinned
                || self.settings.control_autohide || self.sidebar_temp_reveal)
    }
    /// Window bar counts as on screen when the UI is up, or
    /// independently revealed in control auto-hide mode
    /// (build-new 13: close/min/max reachable without first
    /// waking the control bar at the bottom).
    fn window_on_screen(&self) -> bool {
        self.ui_visible
            || (self.settings.control_autohide && self.window_revealed)
    }
    /// Fade the window bar in/out on its own (interruptible
    /// DComp opacity, same timing as the rest of the chrome).
    fn set_window_revealed(&mut self, revealed: bool, why: &str) {
        if self.window_revealed == revealed {
            return;
        }
        self.window_revealed = revealed;
        if !revealed && matches!(self.hover, Hit::WinMin | Hit::WinMax | Hit::WinClose) {
            self.hover = Hit::None;
        }
        // While the full UI is up the bar is already opaque;
        // only animate when it is carrying itself.
        if !self.ui_visible {
            if let Some(root) = &self.window_root {
                glass::animate(&self.dcomp_device, root, AnimProp::Opacity,
                    if revealed { 0.0 } else { 1.0 },
                    if revealed { 1.0 } else { 0.0 },
                    crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
            }
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
            self.arm_settle(crate::tuning::get().anim_control_bar_ms as u32 as u64 + 60);
            if revealed {
                self.restore_cursor();
                // Paused video produces no frames: resample the
                // backdrop now so the glass is not frozen/black.
                if self.current_file.is_some() && self.get_property_flag("pause") {
                    self.last_backdrop_capture = None;
                    self.render_frame_forced();
                }
                if let Some(glass) = &self.glass {
                    let snap = self.snapshot();
                    if let Some(panel) = &self.panel_window {
                        glass.draw_window_controls(panel, self.layout.window_bar, &snap);
                    }
                }
            }
        }
        self.log(&format!("window revealed={revealed} ({why})"));
    }
    /// Pointer-position apron reveal, evaluated on mouse move
    /// (client + NC). Only in control auto-hide mode; normal
    /// mode the bar follows ui_visible as before.
    fn update_window_edge(&mut self, x: i32, y: i32) {
        if !self.settings.control_autohide
            || self.popup_open().is_some()
            || self.drag_mode != DragMode::None
            || self.press.is_some()
        {
            return;
        }
        let want = ui::window_edge_reveal(
            x as f32, y as f32, self.layout.window_bar, self.scale);
        if want != self.window_revealed {
            self.set_window_revealed(want, "edge");
        }
    }
    /// build-new 24: floating star/gear on screen when the
    /// suite is up, or independently revealed in eye mode
    /// (window-bar model). Star also needs a current file.
    fn favorite_on_screen(&self) -> bool {
        self.current_file.is_some()
            && (self.ui_visible || self.settings.favorite_pinned
                || (self.settings.control_autohide && self.favorite_revealed))
    }
    fn settings_btn_on_screen(&self) -> bool {
        self.ui_visible
            || (self.settings.control_autohide && self.settings_btn_revealed)
    }

    /// Reveal/retract one floating button (0=star, 1=gear)
    /// with the selected animation family: normal fade (normal
    /// duration), dust assemble/dissolve (dust duration),
    /// Apple falls back to normal until it lands. Interruptible:
    /// reversing cancels the overlay and animates back.
    fn set_float_revealed(&mut self, which: usize, revealed: bool) {
        if which == 0 && self.settings.favorite_pinned && !revealed {
            self.favorite_revealed = true;
            return;
        }
        let state = if which == 0 {
            &mut self.favorite_revealed
        } else {
            &mut self.settings_btn_revealed
        };
        if *state == revealed {
            return;
        }
        *state = revealed;
        if self.ui_visible {
            return; // suite already carries it
        }
        self.animate_float(which, revealed);
    }

    /// Animate one floating button in/out per the selected
    /// popup animation mode (dust / normal; Apple = normal).
    /// No ownership guard: suite wake/hide (build-new 31) and
    /// independent apron reveal share this path.
    fn animate_float(&mut self, which: usize, revealed: bool) {
        let rect = if which == 0 {
            self.layout.favorite_btn
        } else {
            self.layout.settings_btn
        };
        let log = self.paths.logs.join("app.log");
        let dust_mode = self.popup_anim_mode() == PopupAnimMode::Dust;
        if self.popup_anim_mode() == PopupAnimMode::Apple {
            self.animate_float_pop(which, revealed);
            return;
        }
        self.float_pop[which] = None;
        if self.float_pop.iter().all(|p| p.is_none()) { self.stop_float_tick(); }
        if revealed {
            self.restore_cursor();
            if self.current_file.is_some() && self.get_property_flag("pause") {
                self.last_backdrop_capture = None;
                self.render_frame_forced();
            }
            let mut assembled = false;
            if dust_mode {
                // Capture with the FINAL hover state: reveal is
                // triggered before this move's hover update, so
                // without this the particles carry the unhovered
                // button and the real panel pops brighter at
                // handoff (build-new 24 flash).
                if rect.contains(self.last_mouse.0 as f32, self.last_mouse.1 as f32) {
                    self.hover = if which == 0 {
                        Hit::FavoriteButton
                    } else {
                        Hit::SettingsButton
                    };
                    self.hover_from = 1.0;
                    self.hover_since =
                        Instant::now() - std::time::Duration::from_secs(1);
                }
                // build-new 27 live shared texture first.
                if self.try_live_dust(
                    DustSurface::Float(which), rect, rect.h / 2.0,
                    self.dust_duration_s(), true) {
                    assembled = true;
                    self.float_dust_until[which] = Some(
                        Instant::now() + std::time::Duration::from_millis(
                            (self.dust_duration_s() * 1000.0) as u64));
                }
                // Capture the button offscreen, particles fly in.
                let captured = if assembled { None } else {
                    let snap = self.snapshot();
                    match (&self.glass, which) {
                        (Some(glass), 0) => {
                            glass.begin_capture();
                            if let Some(panel) = &self.panel_favorite {
                                glass.draw_favorite_button(panel, rect, &snap);
                            }
                            glass.take_capture()
                        }
                        (Some(glass), _) => {
                            glass.begin_capture();
                            if let Some(panel) = &self.panel_settings_btn {
                                glass.draw_settings_button(panel, rect, &snap);
                            }
                            glass.take_capture()
                        }
                        _ => None,
                    }
                };
                if let Some((_w, _h, pixels)) = captured {
                    let duration = self.dust_duration_s();
                    assembled = self.dust_play_pixels(
                        pixels, rect, rect.h / 2.0, duration, true);
                    if assembled {
                        self.float_dust_until[which] = Some(
                            Instant::now()
                                + std::time::Duration::from_millis(
                                    (duration * 1000.0) as u64));
                        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
                    }
                }
            }
            if !assembled {
                self.float_dust_until[which] = None;
                let panel = if which == 0 {
                    &self.panel_favorite
                } else {
                    &self.panel_settings_btn
                };
                if let Some(panel) = panel {
                    glass::animate(&self.dcomp_device, &panel.visual,
                        AnimProp::Opacity, 0.0, 1.0,
                        if dust_mode { (self.dust_duration_s() * 1000.0) as u32 }
                        else { self.normal_anim_ms() }, &log);
                }
                self.arm_settle(
                    (if dust_mode { (self.dust_duration_s() * 1000.0) as u64 }
                     else { self.normal_anim_ms() as u64 }) + 60);
            } else if let Some(panel) = if which == 0 {
                &self.panel_favorite
            } else {
                &self.panel_settings_btn
            } {
                // Snap to the overlay's integer pixel grid so the
                // real button lands exactly under the particles.
                panel.set_offset(rect.x.round(), rect.y.round());
                panel.set_opacity(0.0);
                self.commit_dcomp("float assemble transparent");
                let total_ms = (self.dust_duration_s() * 1000.0) as u32;
                glass::animate_smoothstep_delayed(
                    &self.dcomp_device, &panel.visual,
                    AnimProp::Opacity, 0.0, 1.0,
                    total_ms.saturating_sub(crate::tuning::get().dust_handoff_ms as u32),
                    crate::tuning::get().dust_handoff_ms as u32, &log);
                unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
            }
            self.redraw_ui();
        } else {
            self.float_dust_until[which] = None;
            if matches!(self.hover, Hit::FavoriteButton | Hit::SettingsButton) {
                self.hover = Hit::None;
            }
            let mut dissolved = false;
            if dust_mode {
                dissolved = self.try_live_dust(
                    DustSurface::Float(which), rect, rect.h / 2.0,
                    self.dust_duration_s(), false);
            }
            if dust_mode && !dissolved {
                // Screenshot the on-screen button, particles fly out.
                let duration = self.dust_duration_s();
                dissolved = self.dust_play_capture(
                    rect, rect.h / 2.0, duration, false);
            }
            let panel = if which == 0 {
                &self.panel_favorite
            } else {
                &self.panel_settings_btn
            };
            if let Some(panel) = panel {
                if dissolved {
                    panel.set_opacity(0.0);
                } else {
                    glass::animate(&self.dcomp_device, &panel.visual,
                        AnimProp::Opacity, 1.0, 0.0,
                        if dust_mode { (self.dust_duration_s() * 1000.0) as u32 }
                        else { self.normal_anim_ms() }, &log);
                    self.arm_settle(
                        (if dust_mode { (self.dust_duration_s() * 1000.0) as u64 }
                         else { self.normal_anim_ms() as u64 }) + 60);
                }
            }
        }
        self.commit_dcomp("float reveal");
        self.log(&format!("float[{which}] revealed={revealed}"));
    }


    /// build-new 37 Apple elastic pop: spring scale overshoot
    /// on reveal, shrink on hide, interruptible via retarget
    /// (position + velocity preserved, morph.rs language).
    /// build-new 46: float buttons run at twice the speed of
    /// the other Apple animations (response halved); popup
    /// morph and settings page spring keep the slider value.
    fn animate_float_pop(&mut self, which: usize, revealed: bool) {
        self.float_dust_until[which] = None;
        if revealed { self.restore_cursor(); }
        if let Some(pop) = &mut self.float_pop[which] {
            pop.motion.retarget(revealed);
            pop.last = Instant::now();
        } else {
            self.float_pop[which] = Some(FloatPop {
                motion: MorphMotion::new(revealed, self.settings.apple_anim_duration as f32 * 0.5),
                last: Instant::now(),
            });
        }
        let panel = if which == 0 { &self.panel_favorite } else { &self.panel_settings_btn };
        if let Some(panel) = panel {
            let o = self.float_pop[which].as_ref().map(|p| p.motion.pop_opacity()).unwrap_or(0.0);
            panel.set_opacity(o);
        }
        self.ensure_float_tick();
        // 16 ms timer only as occlusion watchdog backstop.
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        self.redraw_float_buttons();
        self.commit_dcomp("float pop");
        self.log(&format!("float[{which}] pop revealed={revealed}"));
    }

    fn tick_float_pop(&mut self) -> bool {
        let mut active = false;
        for which in 0..2 {
            let Some(pop) = &mut self.float_pop[which] else { continue };
            let now = Instant::now();
            pop.motion.advance(now.duration_since(pop.last).as_secs_f32());
            pop.last = now;
            let done = pop.motion.settled();
            if done { pop.motion.finish(); }
            let (opacity, opening) = (pop.motion.pop_opacity(), pop.motion.opening());
            let panel = if which == 0 { &self.panel_favorite } else { &self.panel_settings_btn };
            if let Some(panel) = panel { panel.set_opacity(opacity); }
            if done {
                self.float_pop[which] = None;
                let panel = if which == 0 { &self.panel_favorite } else { &self.panel_settings_btn };
                if let Some(panel) = panel {
                    panel.set_opacity(if opening { 1.0 } else { 0.0 });
                }
            } else {
                active = true;
            }
        }
        if active || self.float_pop.iter().any(|p| p.is_some()) {
            self.redraw_float_buttons();
            self.commit_dcomp("float pop tick");
        }
        if self.float_pop.iter().all(|p| p.is_none()) {
            self.stop_float_tick();
        }
        active
    }

    /// build-new 49: one message per compositor frame
    /// (240 Hz here), same clock as morph/page ticks;
    /// WM_TIMER tops out near 64 Hz and made the pop judder
    /// next to the fluid settings morph.
    fn ensure_float_tick(&mut self) {
        if self.float_tick.is_some() {
            return;
        }
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (run, pen, hwnd) = (running.clone(), pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while run.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pen.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_FLOAT_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        self.float_tick = Some((running, pending));
    }

    fn stop_float_tick(&mut self) {
        if let Some((running, _)) = self.float_tick.take() {
            running.store(false, Ordering::Release);
        }
    }

    fn on_float_tick(&mut self) {
        if let Some((_, pending)) = &self.float_tick {
            pending.store(false, Ordering::Release);
        }
        self.tick_float_pop();
    }

    /// build-new 31: eye-mode suite wake/hide animates the
    /// floating star/gear with the selected popup animation
    /// (dust assemble/dissolve, normal fade; Apple = normal).
    /// Buttons already independently revealed stay untouched.
    /// Both buttons in dust mode play as ONE union overlay —
    /// the dust layer is single, a second submit would cancel
    /// the first button's particles mid-flight.
    fn animate_float_suite(&mut self, revealed: bool) {
        let mut targets: Vec<usize> = Vec::new();
        if self.current_file.is_some() && !self.favorite_revealed
            && !self.settings.favorite_pinned {
            targets.push(0);
        }
        if !self.settings_btn_revealed {
            targets.push(1);
        }
        if targets.is_empty() {
            return;
        }
        let dust_mode = self.popup_anim_mode() == PopupAnimMode::Dust;
        if !dust_mode || targets.len() == 1 {
            for which in targets {
                self.animate_float(which, revealed);
            }
            return;
        }
        // Dust pair over the union rect.
        let a = self.layout.favorite_btn;
        let b = self.layout.settings_btn;
        let x = a.x.min(b.x).round();
        let y = a.y.min(b.y).round();
        let union = ui::Rect::new(x, y,
            (a.right().max(b.right()) - x).round(),
            (a.bottom().max(b.bottom()) - y).round());
        // Buttons dragged far apart: a giant mostly-empty
        // overlay wastes the particle budget; fade instead.
        if union.w * union.h > 8.0 * (a.w * a.h + b.w * b.h) {
            self.log("float suite dust: buttons too far apart, fade fallback");
            for which in targets {
                self.animate_float(which, revealed);
            }
            return;
        }
        let log = self.paths.logs.join("app.log");
        let duration = self.dust_duration_s();
        let radius = a.h.min(b.h) / 2.0;
        if revealed {
            self.restore_cursor();
            self.resample_backdrop_if_paused();
            let mut assembled = self.try_live_dust(
                DustSurface::FloatPair, union, radius, duration, true);
            if !assembled {
                let captured = if self.glass.is_some() {
                    if let Some(glass) = &self.glass {
                        glass.begin_capture_sized(
                            union.w as u32, union.h as u32);
                    }
                    self.draw_dust_surface(DustSurface::FloatPair, union);
                    self.glass.as_ref().and_then(|g| g.take_capture())
                } else {
                    None
                };
                if let Some((_w, _h, pixels)) = captured {
                    assembled = self.dust_play_pixels(
                        pixels, union, radius, duration, true);
                    if assembled {
                        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
                    }
                }
            }
            if assembled {
                let until = Instant::now()
                    + std::time::Duration::from_millis((duration * 1000.0) as u64);
                self.float_dust_until = [Some(until), Some(until)];
                let total_ms = (duration * 1000.0) as u32;
                for (panel, rect) in [
                    (&self.panel_favorite, a),
                    (&self.panel_settings_btn, b),
                ] {
                    if let Some(panel) = panel {
                        panel.set_offset(rect.x.round(), rect.y.round());
                        panel.set_opacity(0.0);
                    }
                }
                self.commit_dcomp("float pair assemble transparent");
                for panel in [&self.panel_favorite, &self.panel_settings_btn] {
                    if let Some(panel) = panel {
                        glass::animate_smoothstep_delayed(
                            &self.dcomp_device, &panel.visual,
                            AnimProp::Opacity, 0.0, 1.0,
                            total_ms.saturating_sub(crate::tuning::get().dust_handoff_ms as u32),
                            crate::tuning::get().dust_handoff_ms as u32, &log);
                    }
                }
                unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
                self.arm_settle(total_ms as u64 + 60);
            } else {
                // Live + static both failed: dust-duration fade.
                self.float_dust_until = [None, None];
                for panel in [&self.panel_favorite, &self.panel_settings_btn] {
                    if let Some(panel) = panel {
                        glass::animate(&self.dcomp_device, &panel.visual,
                            AnimProp::Opacity, 0.0, 1.0,
                            (duration * 1000.0) as u32, &log);
                    }
                }
                self.arm_settle((duration * 1000.0) as u64 + 60);
            }
            self.redraw_ui();
        } else {
            self.float_dust_until = [None, None];
            if matches!(self.hover, Hit::FavoriteButton | Hit::SettingsButton) {
                self.hover = Hit::None;
            }
            // Live dissolve only: a screenshot of the union
            // would particle-ize the video between the buttons.
            let dissolved = self.try_live_dust(
                DustSurface::FloatPair, union, radius, duration, false);
            for panel in [&self.panel_favorite, &self.panel_settings_btn] {
                if let Some(panel) = panel {
                    if dissolved {
                        panel.set_opacity(0.0);
                    } else {
                        glass::animate(&self.dcomp_device, &panel.visual,
                            AnimProp::Opacity, 1.0, 0.0,
                            (duration * 1000.0) as u32, &log);
                    }
                }
            }
            if !dissolved {
                self.arm_settle((duration * 1000.0) as u64 + 60);
            }
        }
        self.commit_dcomp("float suite");
        self.log(&format!("float suite revealed={revealed} dust={dust_mode}"));
    }

    /// Pointer-apron reveal for the floating buttons, eye
    /// mode only (window-bar model, 14 logical px hysteresis
    /// apron). Popup/drag/press freeze it; own-button drag is
    /// handled by the caller keeping it revealed.
    fn update_float_edge(&mut self, x: i32, y: i32) {
        if !self.settings.control_autohide
            || self.popup_open().is_some()
            || self.drag_mode != DragMode::None
            || self.press.is_some()
        {
            return;
        }
        let apron = 14.0 * self.scale;
        let (x, y) = (x as f32, y as f32);
        // Pinned star never retracts on pointer leave.
        let want_fav = self.settings.favorite_pinned
            || (self.current_file.is_some()
                && self.layout.favorite_btn.expanded(apron, apron).contains(x, y));
        let want_set = self.layout.settings_btn.expanded(apron, apron).contains(x, y);
        if want_fav != self.favorite_revealed {
            self.set_float_revealed(0, want_fav);
        }
        if want_set != self.settings_btn_revealed {
            self.set_float_revealed(1, want_set);
        }
    }

    /// Dust assemble handoff for a floating button
    /// (build-new 25): redraw just this button first (fresh
    /// backdrop/hover), then fade the real panel in over
    /// DUST_HANDOFF_MS while the particle overlay fades out
    /// in the shader — no full-brightness double stack, no
    /// full redraw_ui after revealing.
    fn finish_float_dust(&mut self) {
        for which in 0..2 {
            if let Some(at) = self.float_dust_until[which] {
                if Instant::now() >= at {
                    self.float_dust_until[which] = None;
                    let on = if which == 0 {
                        self.favorite_on_screen()
                    } else {
                        self.settings_btn_on_screen()
                    };
                    // Crossfade scheduled at assemble start is
                    // complete now; pin final opacity only. The
                    // old code started the fade here via 16 ms
                    // polling AND arm_settle(handoff+60) pinned
                    // opacity=1 mid-fade via apply_panel_offsets
                    // (float_dust_until was already cleared) —
                    // that mid-fade jump was the flash.
                    let panel = if which == 0 {
                        &self.panel_favorite
                    } else {
                        &self.panel_settings_btn
                    };
                    if let Some(panel) = panel {
                        panel.set_opacity(if on { 1.0 } else { 0.0 });
                    }
                    self.commit_dcomp("float dust done");
                }
            }
        }
    }

    /// Eye button: toggle control-bar auto-hide mode.
    /// On (build-new 22): position-driven like the sidebar —
    /// judge by the pointer's current spot (keep zone shows,
    /// elsewhere hides at once; the eye click itself sits on
    /// the bar, so it normally stays up until the pointer
    /// leaves). Off: show and back to seconds inactivity.
    fn toggle_control_autohide(&mut self) {
        self.settings.control_autohide = !self.settings.control_autohide;
        self.save_settings();
        self.log(&format!("control autohide -> {}", self.settings.control_autohide));
        if self.settings.control_autohide {
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_HIDE_UI); }
            self.update_window_edge(self.last_mouse.0, self.last_mouse.1);
            self.update_float_edge(self.last_mouse.0, self.last_mouse.1);
            if ui::control_suite_keep(
                self.last_mouse.0 as f32, self.last_mouse.1 as f32,
                &self.layout, self.scale, self.current_file.is_some())
            {
                self.show_ui();
            } else {
                self.hide_ui();
            }
            self.arm_cursor_hide_timer(self.last_mouse.0, self.last_mouse.1);
        } else {
            // Back to ui_visible ownership; drop the independent
            // state so re-enabling later starts clean.
            self.window_revealed = false;
            self.favorite_revealed = false;
            self.settings_btn_revealed = false;
            self.float_dust_until = [None, None];
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
            self.show_ui();
        }
        self.redraw_ui();
    }

    fn hide_ui(&mut self) {
        if !self.ui_visible {
            return;
        }
        self.ui_visible = false;
        if self.settings.control_autohide {
            // build-new 22: suite hides by position while the
            // user is still moving/aiming — never yank the
            // cursor with it. The 0.5s idle rule owns the
            // cursor from here (chrome exemption inside).
            self.arm_cursor_hide_timer(self.last_mouse.0, self.last_mouse.1);
        } else {
            // Eye off (unchanged): cursor hides with the UI;
            // any pointer move wakes both (show_ui restores).
            // WM_SETCURSOR keeps it hidden until then.
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
            self.cursor_hidden = true;
            unsafe { SetCursor(None); }
        }
        let from_y = self.control_anim.map(|a| a.current()).unwrap_or(self.layout.control_bar.y);
        let to_y = self.layout.control_bar.y + crate::tuning::get().beh_control_rise_px * self.scale;
        if let Some(panel) = &self.panel_control {
            // build-new 114: offset self-driven (see show_ui).
            panel.set_offset(self.layout.control_bar.x, from_y);
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
        self.control_anim = Some(AnimState { started: Instant::now(), from: from_y, to: to_y, duration_ms: crate::tuning::get().anim_control_bar_ms as u32, linear: false });
        self.ensure_spring_tick();
        self.arm_settle(crate::tuning::get().anim_control_bar_ms as u32 as u64 + 60);
        if let Some(panel) = &self.panel_capsule {
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
        if !(self.settings.control_autohide && self.window_revealed) {
            if let Some(root) = &self.window_root {
                glass::animate(&self.dcomp_device, root, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
            }
        }
        if let Some(root) = self.sidebar_root.as_ref()
            .filter(|_| !self.settings.sidebar_pinned && !self.settings.control_autohide && !self.sidebar_temp_reveal) {
            glass::animate(&self.dcomp_device, root, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        if self.settings.control_autohide {
            // build-new 31: suite hiding dissolves/fades the
            // floating buttons per the selected animation;
            // independently revealed ones stay up.
            self.animate_float_suite(false);
            return;
        }
        if !self.settings.favorite_pinned {
            if let Some(panel) = &self.panel_favorite {
                glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
            }
        }
        if let Some(panel) = &self.panel_settings_btn {
            glass::animate(&self.dcomp_device, &panel.visual, AnimProp::Opacity, 1.0, 0.0, crate::tuning::get().anim_control_bar_ms as u32, &self.paths.logs.join("app.log"));
        }
    }

    // ---- subtitles / audio tracks / magnifier (build-new 16) ----

    /// Tracks of one kind ("sub"/"audio") from mpv track-list:
    /// (id, short label, hint, selected).
    fn tracks(&self, kind: &str) -> Vec<(i64, String, String, bool)> {
        let mut out = Vec::new();
        let count = self.get_property_int("track-list/count").unwrap_or(0);
        for i in 0..count {
            if self.get_property_string(&format!("track-list/{i}/type")).as_deref() != Some(kind) {
                continue;
            }
            let id = self.get_property_int(&format!("track-list/{i}/id")).unwrap_or(0);
            let lang = self.get_property_string(&format!("track-list/{i}/lang"));
            let title = self.get_property_string(&format!("track-list/{i}/title"));
            let external = self.get_property_flag(&format!("track-list/{i}/external"));
            let codec = self.get_property_string(&format!("track-list/{i}/codec"));
            let label = lang.unwrap_or_else(|| format!("#{id}"));
            let hint = title.unwrap_or_else(|| {
                if external {
                    "外挂字幕 · 点击切换".to_string()
                } else if let Some(c) = codec {
                    format!("{c} · 点击切换")
                } else {
                    "点击切换".to_string()
                }
            });
            let mut selected = self.get_property_flag(&format!("track-list/{i}/selected"));
            // build-new 80: an async set aid/sid may not be
            // applied yet; the optimistic pick wins so rapid
            // cycle clicks keep advancing.
            if let Some(pending) = self.track_pending.borrow().get(kind) {
                selected = *pending == id;
            }
            out.push((id, label, hint, selected));
        }
        out
    }

    /// (value, hint) for the media page track rows.
    fn track_label(&self, kind: &str) -> (String, String) {
        let tracks = self.tracks(kind);
        if tracks.is_empty() {
            return ("无".to_string(), "当前视频没有此轨道".to_string());
        }
        match tracks.iter().find(|t| t.3) {
            Some(t) => (t.1.clone(), t.2.clone()),
            None => ("未选".to_string(), "点击选择".to_string()),
        }
    }

    fn cycle_track(&mut self, kind: &str) {
        let tracks = self.tracks(kind);
        if tracks.is_empty() {
            return;
        }
        let cur = tracks.iter().position(|t| t.3);
        let next = match cur {
            Some(i) => &tracks[(i + 1) % tracks.len()],
            None => &tracks[0],
        };
        let prop = if kind == "sub" { "sid" } else { "aid" };
        self.command(&format!("set {prop} {}", next.0));
        let kind_key: &'static str = if kind == "sub" { "sub" } else { "audio" };
        self.track_pending.borrow_mut().insert(kind_key, next.0);
        if kind == "sub" && !self.settings.subtitle_enabled {
            // Picking a track implies wanting to see it.
            self.settings.subtitle_enabled = true;
            self.set_property_flag("sub-visibility", true);
            self.save_settings();
        }
        self.log(&format!("{kind} track -> {} ({})", next.0, next.1));
    }

    fn toggle_subtitles(&mut self) {
        self.settings.subtitle_enabled = !self.settings.subtitle_enabled;
        self.set_property_flag("sub-visibility", self.settings.subtitle_enabled);
        self.save_settings();
        self.log(&format!("subtitles={}", self.settings.subtitle_enabled));
    }

    fn toggle_magnifier(&mut self) {
        // build-new 64: fade + scale in/out (220 ms); closing
        // keeps the lens alive until the timer lands it.
        let cur_t = self.magnifier_anim_t();
        if self.magnifier_enabled && !self.magnifier_closing {
            self.magnifier_closing = true;
            self.magnifier_anim = Some((Instant::now(), false, cur_t));
            self.animate_magnifier(false, cur_t);
        } else {
            self.magnifier_enabled = true;
            self.magnifier_closing = false;
            self.magnifier_anim = Some((Instant::now(), true, cur_t));
            self.cursor_hidden = true;
            unsafe { SetCursor(None); }
            self.last_backdrop_capture = None;
            self.sync_magnifier(true);
            self.animate_magnifier(true, cur_t);
            if self.current_file.is_some() && self.get_property_flag("pause") {
                self.render_frame_forced();
            }
        }
        self.ensure_spring_tick();
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        self.log(&format!("magnifier={} closing={}", self.magnifier_enabled, self.magnifier_closing));
        self.redraw_ui();
    }

    fn magnifier_anim_t(&self) -> f32 {
        match self.magnifier_anim {
            // build-new 66: fully closed is 0, not 1; the old
            // check made opening animate 1.0 -> 1.0 (invisible).
            None => if self.magnifier_enabled && !self.magnifier_closing { 1.0 } else { 0.0 },
            Some((at, opening, from)) => {
                // build-new 67: response 0.32 -> 0.45,
                // ~40% slower open/close (xue request).
                let e = crate::morph::spring_progress(
                    at.elapsed().as_secs_f32(), crate::tuning::get().anim_magnifier_follow_response, crate::tuning::get().anim_magnifier_follow_damping);
                let target = if opening { 1.0 } else { 0.0 };
                (from + (target - from) * e).clamp(0.0, 1.0)
            }
        }
    }

    /// Position/size the lens panel at the pointer and redraw
    /// it. Mouse-move calls are throttled to ~8 ms (offset and
    /// redraw move together, so the magnified region never
    /// lags the rim); `force` bypasses the throttle (toggle,
    /// slider, relayout). Cost is one shader pass over the
    /// lens area sampling the existing sharp backdrop — no
    /// extra capture; backdrop refresh stays on the verified
    /// 12 ms path.
    fn sync_magnifier(&mut self, force: bool) {
        if !self.magnifier_enabled {
            return;
        }
        if !force {
            if let Some(at) = self.last_magnifier_draw {
                if at.elapsed() < std::time::Duration::from_millis(8) {
                    return;
                }
            }
        }
        // Quantize to 4px steps: slider drags then resize the
        // swap chain / shader target in steps, not per pixel.
        let d = (ui::magnifier_diameter(
            self.settings.magnifier_size, self.scale,
            self.width as f32, self.height as f32) / 4.0).round() * 4.0
            ;
        let (mx, my) = (
            self.last_mouse.0.clamp(0, self.width as i32),
            self.last_mouse.1.clamp(0, self.height as i32),
        );
        let rect = ui::Rect::new(mx as f32 - d / 2.0, my as f32 - d / 2.0, d, d);
        self.magnifier_rect = rect;
        let mut resize_err = None;
        if let Some(panel) = &mut self.panel_magnifier {
            if let Err(e) = panel.resize(rect) {
                resize_err = Some(e.to_string());
            }
            panel.set_offset(rect.x, rect.y);
            panel.set_visible(true);
        }
        if let Some(e) = resize_err {
            self.log(&format!("magnifier resize failed: {e}"));
        }
        self.commit_dcomp("magnifier move");
        self.last_magnifier_draw = Some(Instant::now());
        if let (Some(glass), Some(panel)) = (&self.glass, &self.panel_magnifier) {
            let snap = self.snapshot();
            glass.draw_magnifier(panel, rect, &snap);
        }
    }

    /// Enable/disable the sidebar (Tab / L / control button /
    /// menu / sidebar X). Enabled does NOT mean on screen:
    /// it pops out only at the right edge (edge-reveal model).
    /// Enabling reveals immediately as press feedback, then
    /// retracts when the pointer leaves; disabling retracts
    /// at once and it never appears until re-enabled.
    fn toggle_sidebar(&mut self) {
        self.sidebar_temp_reveal = false;
        // Closing a pinned sidebar unpins it.
        self.settings.sidebar_pinned = false;
        self.settings.sidebar_visible = !self.settings.sidebar_visible;
        self.save_settings();
        if !self.suite_wake_suppressed() {
            self.show_ui();
        }
        if self.settings.sidebar_visible {
            self.sidebar_grace_until =
                Some(Instant::now() + std::time::Duration::from_millis(crate::tuning::get().beh_sidebar_grace_ms as u64));
        } else {
            self.sidebar_grace_until = None;
        }
        self.set_sidebar_revealed(self.settings.sidebar_visible, "toggle");
        if self.settings.sidebar_visible {
            self.request_thumbs();
        }
        self.redraw_ui();
    }

    /// Slide the sidebar in/out (interruptible from the
    /// current presentation value; state changes instantly,
    /// animation only shows it - interrupt-ui).
    fn set_sidebar_revealed(&mut self, revealed: bool, why: &str) {
        // build-new 100: while the search capsule is open the
        // sidebar must not retract under the user. The IME
        // candidate window sits over the sidebar, so moving
        // onto it fires WM_MOUSELEAVE, clicking a candidate
        // can fire focus-lost, and the edge check sees the
        // pointer outside the apron: all three funnel here.
        // Only an explicit toggle (user disabling the
        // sidebar) still retracts mid-search. Closing the
        // search re-evaluates the edge (close_search).
        if !revealed && self.search_open && why != "toggle" {
            return;
        }
        if self.sidebar_revealed == revealed || (!revealed && self.settings.sidebar_pinned) {
            return;
        }
        if !revealed { self.sidebar_temp_reveal = false; }
        self.sidebar_revealed = revealed;
        self.thumb_window_key = None;
        if revealed {
            self.request_thumbs();
        } else if let Some(worker) = &self.thumb_worker {
            worker.prioritize(Vec::new());
        }
        let shown_x = self.layout.sidebar.x;
        let hidden_x = shown_x + self.layout.sidebar.w + ui::PANEL_MARGIN * self.scale;
        let from = self.sidebar_anim.map(|a| a.current())
            .unwrap_or(if revealed { hidden_x } else { shown_x });
        let to = if revealed { shown_x } else { hidden_x };
        if let Some(root) = &self.sidebar_root {
            // build-new 114: offset self-driven per vsync
            // with the backdrop resample (tick_glass_slide);
            // opacity stays on the compositor.
            glass::set_visual_offset(root, from, self.layout.sidebar.y,
                &self.paths.logs.join("app.log"));
            glass::animate(&self.dcomp_device, root, AnimProp::Opacity,
                if revealed { 0.0 } else { 1.0 },
                if revealed { 1.0 } else { 0.0 }, crate::tuning::get().anim_sidebar_ms as u32, &self.paths.logs.join("app.log"));
        }
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        self.sidebar_anim = Some(AnimState { started: Instant::now(), from, to, duration_ms: crate::tuning::get().anim_sidebar_ms as u32, linear: false });
        self.ensure_spring_tick();
        self.arm_settle(crate::tuning::get().anim_sidebar_ms as u32 as u64 + 60);
        self.log(&format!("sidebar revealed={revealed} ({why}) enabled={}", self.settings.sidebar_visible));
    }

    /// Pointer-position edge reveal, evaluated on mouse move.
    /// Guards against misfires: no reveal while dragging
    /// (progress/volume/resize/favorite), holding a press,
    /// autoscrolling, or a popup is open.
    fn update_sidebar_edge(&mut self, x: i32, y: i32) {
        if self.popup_open().is_some()
            || self.drag_mode != DragMode::None
            || self.press.is_some()
            || self.autoscroll.is_some()
        {
            return;
        }
        if self.sidebar_revealed && self.layout.sidebar.contains(x as f32, y as f32) {
            self.sidebar_grace_until = None;
        }
        if self.sidebar_revealed
            && self.sidebar_grace_until.map(|at| Instant::now() < at).unwrap_or(false)
        {
            return;
        }
        let want = ui::sidebar_edge_reveal(
            self.settings.sidebar_visible || self.sidebar_temp_reveal, self.sidebar_revealed,
            x as f32, y as f32, self.width as f32, self.layout.sidebar, self.scale);
        if want != self.sidebar_revealed {
            if !want { self.sidebar_temp_reveal = false; }
            self.set_sidebar_revealed(want, "edge");
            self.redraw_sidebar();
        }
    }

    fn toggle_settings(&mut self) {
        self.set_settings_open(!self.settings_open, "toggle");
    }

    /// Single entry for settings visibility. Settings is an
    /// independent popup window (like the menu): open shows it
    /// with capture+focus. As an
    /// in-window panel it ghosted (stuck on screen, rows and
    /// the x button dead) even with synchronous panel hiding;
    /// the popup HWND removes that whole failure class.
    /// build-new 17/18: enter and exit animate on the
    /// compositor (rise/sink + fade, normal duration); input state
    /// still flips synchronously, so clicks never lag.
    /// Every transition logs.
    fn set_settings_open(&mut self, open: bool, reason: &str) {
        self.set_settings_open_inner(open, reason, true);
    }

    fn set_settings_open_without_dust(&mut self, open: bool, reason: &str) {
        self.set_settings_open_inner(open, reason, false);
    }

    fn set_settings_open_inner(&mut self, open: bool, reason: &str, allow_dust: bool) {
        let before = self.settings_open;
        if open && !before {
            // Mutual exclusion with menu + stats. Opening
            // settings is a switch: the menu it closes must
            // not dust first.
            self.close_menu_without_dust();
            self.set_stats_open(false, "settings open");
            self.set_tuning_open_without_dust(false, "settings open");
            if !self.ensure_popup(PopupKind::Settings) {
                self.log(&format!("settings {before} -> {before} ({reason}: popup unavailable)"));
                return;
            }
            self.stop_page_anim(false);
            self.settings_open = true;
            self.settings_page = 0;
            self.stop_settings_scroll();
            self.settings_scroll = [0.0; 4];
            self.settings_edit = None;
            self.hover = Hit::None;
            self.wake_ui_for_popup();
            self.resample_backdrop_if_paused();
            let base = self.layout.settings;
            let rect = ui::anchored_settings_rect(
                self.layout.settings_btn, (base.w, base.h),
                (self.width as f32, self.height as f32),
                self.layout.control_bar.y - ui::PANEL_GAP * self.scale,
                self.scale);
            self.settings_rect = Some(rect);
            // Pre-draw page 0 into the real panel before any
            // show/morph/dust path, so stale sub-page pixels
            // from last time never flash (build-new 41). The
            // panel swap chain is double-buffered and each draw
            // Presents once, so draw TWICE to overwrite both
            // buffers, then commit + wait one compositor frame
            // before showing (build-new 42; one draw still
            // flashed the old sub-page from the front buffer).
            if let Some(popup) = self.settings_popup.as_mut() {
                let _ = popup.panel.resize(ui::Rect::new(0.0, 0.0, rect.w, rect.h));
            }
            self.redraw_settings();
            self.redraw_settings();
            self.commit_dcomp("settings pre-draw page0");
            unsafe { let _ = DwmFlush(); }
            let morph = self.try_morph_open(PopupKind::Settings, rect);
            match morph.then_some(3.0)
                .or_else(|| self.try_dust_assemble(PopupKind::Settings, rect)) {
                Some(duration) =>
                    self.show_popup_assembling(PopupKind::Settings, rect, duration),
                None => {
                    self.show_popup(PopupKind::Settings, rect);
                    self.redraw_settings();
                }
            }
        } else if !open && before {
            self.close_popup_inner(PopupKind::Settings, allow_dust);
        }
        if before != self.settings_open {
            self.log(&format!("settings {before} -> {} ({reason})", self.settings_open));
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Hit {
        // Main-window controls only. Menu/settings/stats are
        // popup windows with their own capture and hit testing
        // (popup_wnd_proc); while one is open the main window
        // is inert, so nothing here may route to them.
        if self.popup_open().is_some() {
            return Hit::None;
        }
        // Sidebar stays hittable while independently revealed
        // in control auto-hide mode (build-new 6).
        let sidebar_area = self.sidebar_on_screen()
            && self.layout.sidebar.contains(x, y);
        // Window buttons stay hittable while independently
        // revealed in control auto-hide mode (build-new 13).
        let window_area = self.window_on_screen()
            && self.layout.window_bar.contains(x, y);
        // Floating star/gear stay hittable while independently
        // revealed in eye mode (build-new 24).
        let float_area = (self.favorite_on_screen()
                && self.layout.favorite_btn.contains(x, y))
            || (self.settings_btn_on_screen()
                && self.layout.settings_btn.contains(x, y));
        if !self.ui_visible && !sidebar_area && !window_area && !float_area {
            return Hit::Video;
        }
        // Sidebar left-edge drag handle (before sidebar items).
        // Only while revealed: retracted sidebar owns no input.
        if self.sidebar_revealed {
            let sb = self.layout.sidebar;
            let handle_w = 10.0 * self.scale;
            if x >= sb.x - handle_w / 2.0 && x < sb.x + handle_w / 2.0
                && y >= sb.y && y < sb.bottom()
            {
                return Hit::SidebarResize;
            }
        }
        // Window buttons: exact rects from ui::window_control_layout
        // (same geometry glass draws); gaps fall through to Panel,
        // which on_left_down treats as title-strip blank area.
        if self.window_on_screen() && self.layout.window_bar.contains(x, y) {
            let w = ui::window_control_layout(self.layout.window_bar, self.scale);
            if w.min.contains(x, y) {
                return Hit::WinMin;
            }
            if w.max.contains(x, y) {
                return Hit::WinMax;
            }
            if w.close.contains(x, y) {
                return Hit::WinClose;
            }
            return Hit::Panel;
        }
        if self.favorite_on_screen() && self.layout.favorite_btn.contains(x, y) {
            return Hit::FavoriteButton;
        }
        if self.settings_btn_on_screen() && self.layout.settings_btn.contains(x, y) {
            return Hit::SettingsButton;
        }
        if !self.ui_visible {
            // Only independently revealed surfaces own input
            // while the suite is hidden.
            if sidebar_area || window_area {
                // fall through to sidebar/window handling below
            } else {
                return Hit::Video;
            }
        }
        if self.sidebar_revealed && self.layout.sidebar.contains(x, y) {
            let sb = self.layout.sidebar;
            if ui::sidebar_favorites_button(sb, self.scale).contains(x, y) {
                return Hit::SidebarFavorites;
            }
            if self.search_open {
                let bar = ui::sidebar_search_bar(sb, self.scale);
                if bar.contains(x, y) {
                    // Right-end x closes; rest of capsule swallows.
                    return if x > bar.right() - 44.0 * self.scale {
                        Hit::SidebarSearch
                    } else { Hit::Panel };
                }
            }
            if ui::sidebar_search_button(sb, self.scale).contains(x, y) {
                return Hit::SidebarSearch;
            }
            if ui::sidebar_pin_button(sb, self.scale).contains(x, y) {
                return Hit::SidebarPin;
            }
            let (sort_btn, close_btn) = ui::sidebar_header_buttons(sb, self.scale);
            if sort_btn.contains(x, y) {
                return Hit::SidebarSort;
            }
            if close_btn.contains(x, y) {
                return Hit::SidebarClose;
            }
            if let Some((_track, _thumb, hit_track)) = ui::sidebar_scrollbar(
                sb, self.sidebar_display_scroll(), &self.sidebar_row_heights, self.scale,
            ) {
                if hit_track.contains(x, y) {
                    return Hit::SidebarScrollbar;
                }
            }
            if let Some(i) = ui::sidebar_item_at(sb, self.sidebar_display_scroll(), x, y, &self.sidebar_row_heights, self.scale) {
                return Hit::SidebarItem(i);
            }
            return Hit::Panel;
        }
        if self.layout.control_bar.contains(x, y) {
            let c = ui::control_layout(self.layout.control_bar, self.scale);
            for (rect, hit) in [
                (c.play, Hit::Play), (c.prev, Hit::Prev), (c.next, Hit::Next),
                (c.progress, Hit::Progress), (c.volume, Hit::Volume), (c.favorites, Hit::ControlFavorites), (c.speed, Hit::Speed), (c.auto_hide, Hit::AutoHideToggle),
                (c.sidebar_toggle, Hit::SidebarToggle),
                (c.fullscreen, Hit::Fullscreen),
            ] {
                if rect.contains(x, y) {
                    return hit;
                }
            }
            return Hit::Panel;
        }
        if self.layout.capsule.contains(x, y) {
            return Hit::Panel;
        }
        Hit::Video
    }

    fn next_sequential(&self) -> Option<usize> {
        match (self.current_index, self.gap_index) {
            (None, Some(gap)) => (gap < self.playlist.len()).then_some(gap),
            (current, _) => ui::sequential_next(current, self.playlist.len()),
        }
    }

    fn play_index(&mut self, index: usize) {
        if self.live_mode {
            self.load_channel(index);
            return;
        }
        if let Some(item) = self.playlist.get(index).cloned() {
            self.load_file(item.path);
        }
    }

    fn play_relative(&mut self, delta: i32) {
        if self.playlist.is_empty() {
            return;
        }
        let cur = match (self.current_index, self.gap_index) {
            (Some(i), _) => i as i32,
            // The removed item sat at `gap`: its successor is there now.
            (None, Some(gap)) if delta > 0 => gap as i32 - 1,
            (None, Some(gap)) => gap as i32,
            (None, None) => 0,
        };
        let next = (cur + delta).clamp(0, self.playlist.len() as i32 - 1) as usize;
        if Some(next) != self.current_index {
            self.play_index(next);
        }
    }

    /// Push the playback mode into mpv: single-video loop is
    /// mpv's native `loop-file=inf` (seamless, no EOF round-trip);
    /// sequential leaves looping off and the host advances on EOF
    /// in sidebar order (see drain_events).
    fn apply_playback_mode(&self) {
        match self.settings.playback_mode {
            PlaybackMode::LoopOne => self.command("set loop-file inf"),
            PlaybackMode::Sequential => self.command("set loop-file no"),
        };
    }

    fn toggle_playback_mode(&mut self) {
        self.settings.playback_mode = self.settings.playback_mode.toggled();
        self.apply_playback_mode();
        self.save_settings();
        self.redraw_ui();
    }

    fn cycle_speed(&mut self) {
        const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];
        let idx = SPEEDS.iter().position(|s| (*s - self.base_speed).abs() < 0.01).unwrap_or(2);
        self.base_speed = SPEEDS[(idx + 1) % SPEEDS.len()];
        self.log(&format!("base speed -> {:.2}", self.base_speed));
        if self.right_key.as_ref().map(|s| s.engaged) != Some(true) {
            self.set_speed(self.base_speed);
        }
        self.redraw_control();
    }

    /// Toggle amf_frc with a labeled filter. The old disable
    /// sent `vf clr` with NO argument; mpv requires the
    /// argument always (`vf clr ""`), so the command was
    /// rejected and the filter stayed on (build #22: smooth
    /// when enabled, impossible to turn off). Labeled del +
    /// vf readback log prove removal; fallback clears the
    /// whole chain if the label is somehow absent.
    fn apply_amf_frc(&mut self, enabled: bool) {
        // build-new 88: this is the USER switch only. Actual
        // mount = user on && current file not auto-disabled;
        // sync_amf_mount reconciles the vf chain.
        self.settings.amf_frc_enabled = enabled;
        self.save_settings();
        if enabled {
            self.check_amf_auto_disable();
        } else {
            self.amf_auto_disabled = None;
            self.sync_amf_mount();
        }
    }

    /// build-new 88: >1080p (pixel count) or container
    /// fps >= 50 auto-disables AMF for this file. Reads
    /// properties mpv already parsed for playback (same
    /// ones the Tab stats use); zero cost when user off.
    fn check_amf_auto_disable(&mut self) {
        if !self.settings.amf_frc_enabled {
            return;
        }
        let w = self.get_property_int("video-params/dw")
            .or_else(|| self.get_property_int("width"));
        let h = self.get_property_int("video-params/dh")
            .or_else(|| self.get_property_int("height"));
        let fps = self.get_property_double("container-fps");
        let mut reasons = Vec::new();
        if let (Some(w), Some(h)) = (w, h) {
            if w > 0 && h > 0 && w * h > 1920 * 1080 {
                reasons.push(format!("分辨率 {w}×{h} > 1080p"));
            }
        }
        if let Some(fps) = fps {
            if fps >= 50.0 {
                reasons.push(format!("帧率 {fps:.2} ≥ 50"));
            }
        }
        let reason = if reasons.is_empty() { None }
            else { Some(reasons.join("，")) };
        if reason != self.amf_auto_disabled {
            self.log(&format!("amf auto-disable -> {reason:?}"));
            self.amf_auto_disabled = reason;
        }
        self.sync_amf_mount();
    }

    /// Reconcile the vf chain with the effective AMF state.
    /// Only sends a command when the mount state changes.
    fn sync_amf_mount(&mut self) {
        let want = self.settings.amf_frc_enabled
            && self.amf_auto_disabled.is_none();
        if want == self.amf_mounted {
            return;
        }
        let profile = self.settings.amf_frc_profile.clone();
        let cmd = if want {
            format!("vf set @amf:amf_frc=profile={profile}")
        } else {
            "vf del @amf".to_string()
        };
        // Optimistic (build-new 80): show target now,
        // calibrate_amf verifies on COMMAND_REPLY.
        self.amf_mounted = want;
        match self.command_id(&cmd) {
            Some(id) => {
                self.amf_pending.borrow_mut().insert(id, want);
                self.log(&format!(
                    "amf_frc mount={want} cmd={cmd:?} queued (optimistic)"));
            }
            None => {
                self.amf_mounted = !want;
                self.log(&format!(
                    "amf_frc mount={want} cmd={cmd:?} queue rejected, rolled back"));
            }
        }
    }

    /// Runs on COMMAND_REPLY for an AMF vf command: mpv has
    /// executed it, so a vf readback now tells the truth.
    /// Calibrates the MOUNT layer only; the user switch and
    /// auto-disable reason are never rewritten here.
    fn calibrate_amf(&mut self, target: bool, error: i32) {
        let vf = self.get_property_string("vf").unwrap_or_default();
        let active = vf.contains("amf_frc");
        if !target && active {
            self.log(&format!(
                "amf_frc del left filter in vf={vf:?}, clearing chain"));
            if let Some(id) = self.command_id("vf clr \"\"") {
                self.amf_pending.borrow_mut().insert(id, false);
            }
            return;
        }
        if active != target {
            self.log(&format!(
                "amf_frc calibrate target={target} error={error} vf={vf:?} active={active}, mount corrected"));
            self.amf_mounted = active;
            self.redraw_ui();
        } else {
            self.log(&format!(
                "amf_frc calibrated target={target} vf={vf:?}"));
        }
    }

    fn toggle_amf_hotkey(&mut self) {
        let target = !self.settings.amf_frc_enabled;
        self.apply_amf_frc(target);
        self.redraw_ui();
    }

    /// build-new 108: presented hover glass rect + alpha for
    /// one popup host. Slides between rows ease-out, fades at
    /// the edges; the layer itself is moved by DComp offset
    /// and repainted small per frame (never whole-panel).
    fn hover_glass_present(&self, kind: PopupKind) -> Option<(ui::Rect, f32)> {
        let a = self.hover_glass.filter(|a| a.kind == kind)?;
        let p = (a.started.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - p).powi(3);
        let alpha = a.a_from + (a.a_to - a.a_from) * e;
        if alpha <= 0.01 && p >= 1.0 {
            return None;
        }
        let lerp = |x: f32, y: f32| x + (y - x) * e;
        Some((ui::Rect::new(
            lerp(a.from.x, a.to.x), lerp(a.from.y, a.to.y),
            lerp(a.from.w, a.to.w), lerp(a.from.h, a.to.h)), alpha))
    }

    fn hover_glass_animating(&self) -> bool {
        matches!(self.hover_glass, Some(a)
            if a.started.elapsed().as_secs_f32() < 0.18)
    }

    /// Row rect (panel-local) the hover block targets.
    fn hover_row_rect(&self, kind: PopupKind, row: usize) -> Option<ui::Rect> {
        let s = ui::sane_scale(self.scale);
        match kind {
            PopupKind::Menu if self.menu_page == 0 => {
                if row == 2 && (self.live_mode || self.current_file.is_none()) {
                    return None;
                }
                let w = self.popup_rect(kind).w;
                Some(ui::Rect::new(8.0 * s,
                    ui::MENU_PAD * s + row as f32 * ui::MENU_ITEM_H * s + 2.0 * s,
                    w - 16.0 * s, ui::MENU_ITEM_H * s - 4.0 * s))
            }
            PopupKind::Menu => {
                let panel = ui::Rect::new(0.0, 0.0,
                    self.popup_rect(kind).w, self.popup_rect(kind).h);
                let view = ui::settings_scrolled(panel, self.menu_fav_scroll);
                Some(ui::settings_row_rect(view, row, s))
            }
            PopupKind::Settings => {
                let panel = ui::Rect::new(0.0, 0.0,
                    self.popup_rect(kind).w, self.popup_rect(kind).h);
                Some(ui::settings_row_rect(self.settings_view(panel), row, s))
            }
            PopupKind::Tuning => {
                let panel = ui::Rect::new(0.0, 0.0,
                    self.popup_rect(kind).w, self.popup_rect(kind).h);
                Some(ui::settings_row_rect(self.tuning_view(panel), row, s))
            }
            _ => None,
        }
    }

    /// Retarget the shared hover glass block (None = fade out
    /// in place). One block total: popups are mutually
    /// exclusive, so menu/settings/sub-pages share it.
    fn set_hover_glass(&mut self, kind: PopupKind, row: Option<usize>) {
        let cur = self.hover_glass_present(kind);
        let (from, cur_a) = match cur {
            Some((r, a)) => (r, a),
            None => (row.and_then(|i| self.hover_row_rect(kind, i))
                .unwrap_or(ui::Rect::new(0.0, 0.0, 1.0, 1.0)), 0.0),
        };
        match row.and_then(|i| self.hover_row_rect(kind, i).map(|r| (i, r))) {
            Some((i, to)) => {
                self.hover_glass = Some(HoverGlass {
                    kind, row: Some(i), from, to,
                    started: Instant::now(), a_from: cur_a, a_to: 1.0,
                });
            }
            None => {
                if cur_a <= 0.01 {
                    self.hover_glass = None;
                    self.redraw_hover_glass(kind);
                    return;
                }
                self.hover_glass = Some(HoverGlass {
                    kind, row: None, from, to: from,
                    started: Instant::now(), a_from: cur_a, a_to: 0.0,
                });
            }
        }
        self.redraw_hover_glass(kind);
        self.ensure_spring_tick();
        self.kick_spring_tick();
    }

    /// Repaint + reposition only the hover layer (106 recipe).
    fn redraw_hover_glass(&self, kind: PopupKind) {
        let (Some(glass), Some(popup)) = (&self.glass, self.popup_ref(kind))
        else { return };
        // build-new 112: during a page slide the content text
        // is painted into the base panel (PSPage) while this
        // layer sits ABOVE the base: showing it covered the
        // hover row glyphs (blank row until landing). The
        // in-shader hover under the text owns the slide.
        if matches!(&self.page_anim, Some(a) if a.kind == kind) {
            if let Some(panel) = popup.hover.borrow().as_ref() {
                panel.set_visible(false);
            }
            self.commit_dcomp("hover glass page slide hide");
            return;
        }
        let snap = self.snapshot();
        let mut slot = popup.hover.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        match self.hover_glass_present(kind) {
            Some((row, alpha)) => {
                let _ = panel.resize(ui::Rect::new(0.0, 0.0, row.w, row.h));
                panel.set_offset(row.x, row.y);
                panel.set_opacity(alpha);
                let origin = self.popup_rect(kind);
                let client = ui::Rect::new(
                    origin.x + row.x, origin.y + row.y, row.w, row.h);
                glass.draw_hover_glass(panel, row, client, &snap);
                panel.set_visible(true);
            }
            None => panel.set_visible(false),
        }
        self.commit_dcomp("hover glass");
    }


    /// Row routing shared by mouse-move, landing refresh and
    /// the in-shader hover (panel-local coords).
    pub(super) fn hover_row_at(&self, kind: PopupKind, x: f32, y: f32)
        -> Option<usize>
    {
        let rect = self.popup_rect(kind);
        let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
        if !local.contains(x, y) {
            return None;
        }
        let hit = match kind {
            PopupKind::Menu if self.menu_page == 1 => {
                match self.menu_folders_route(local, x, y) {
                    ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                    ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                    _ => Hit::None,
                }
            }
            PopupKind::Menu => match ui::menu_item_at(local, x, y, self.scale) {
                Some(i) => Hit::MenuItem(i),
                None => Hit::None,
            },
            PopupKind::Settings => match self.settings_route(local, x, y) {
                ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                _ => Hit::None,
            },
            PopupKind::Tuning => {
                if ui::settings_close_rect(local, self.scale).contains(x, y) {
                    Hit::TuningClose
                } else {
                    match self.tuning_row_at(local, x, y) {
                        Some(r) => Hit::TuningRow(r),
                        None => Hit::None,
                    }
                }
            }
            _ => Hit::None,
        };
        match hit {
            Hit::MenuItem(i) | Hit::SettingsRow(i) | Hit::TuningRow(i) => Some(i),
            _ => None,
        }
    }

    /// Physical cursor in main-window client px.
    pub(super) fn cursor_client(&self) -> Option<(f32, f32)> {
        let mut pt = windows::Win32::Foundation::POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err()
            || !unsafe { ScreenToClient(self.hwnd, &mut pt) }.as_bool()
        {
            return None;
        }
        Some((pt.x as f32, pt.y as f32))
    }

    /// build-new 112: in-shader hover uniform for one tick.
    /// Same 0.16 s ease-out slide/fade as the layer block,
    /// lerped here so morph/page frames just pass the rect.
    pub(super) fn shader_hover_uniform(
        &mut self, kind: PopupKind, row: Option<usize>,
    ) -> ([f32; 4], [f32; 4]) {
        let cur = self.shader_hover
            .filter(|a| a.kind == kind)
            .and_then(|a| {
                let p = (a.started.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
                let e = 1.0 - (1.0 - p).powi(3);
                let alpha = a.a_from + (a.a_to - a.a_from) * e;
                if alpha <= 0.01 && p >= 1.0 { None } else {
                    let lerp = |x: f32, y: f32| x + (y - x) * e;
                    Some((ui::Rect::new(
                        lerp(a.from.x, a.to.x), lerp(a.from.y, a.to.y),
                        lerp(a.from.w, a.to.w), lerp(a.from.h, a.to.h)), alpha))
                }
            });
        let target = row.and_then(|i| self.hover_row_rect(kind, i).map(|r| (i, r)));
        let same = matches!(self.shader_hover,
            Some(a) if a.kind == kind && a.row == row && a.a_to >= 1.0);
        if !same {
            match target {
                Some((i, to)) => {
                    let (from, a_from) = cur.unwrap_or((to, 0.0));
                    self.shader_hover = Some(HoverGlass {
                        kind, row: Some(i), from, to,
                        started: Instant::now(), a_from, a_to: 1.0,
                    });
                }
                None => {
                    if let Some((from, a_from)) = cur {
                        self.shader_hover = Some(HoverGlass {
                            kind, row: None, from, to: from,
                            started: Instant::now(), a_from, a_to: 0.0,
                        });
                    } else {
                        self.shader_hover = None;
                    }
                }
            }
        }
        // Recompute presented rect after any retarget.
        let Some(a) = self.shader_hover.filter(|a| a.kind == kind)
        else { return ([0.0; 4], [0.0; 4]) };
        let p = (a.started.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - p).powi(3);
        let alpha = a.a_from + (a.a_to - a.a_from) * e;
        if alpha <= 0.01 {
            return ([0.0; 4], [0.0; 4]);
        }
        let lerp = |x: f32, y: f32| x + (y - x) * e;
        let r = ui::Rect::new(
            lerp(a.from.x, a.to.x), lerp(a.from.y, a.to.y),
            lerp(a.from.w, a.to.w), lerp(a.from.h, a.to.h));
        let s = ui::sane_scale(self.scale);
        let radius = if r.h > 40.0 * s { 14.0 * s } else { 10.0 * s };
        let hl = crate::tuning::get();
        ([r.x, r.y, r.w, r.h], [alpha, radius, hl.hl_fill, hl.hl_stroke])
    }

    /// Page-slide hover: cursor in popup-local coords routed
    /// on the destination page (logical page already flipped).
    fn update_page_hover(&mut self, anim: &mut PageAnim) {
        let row = self.popup_ref(anim.kind).and_then(|popup| {
            let mut pt = windows::Win32::Foundation::POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err()
                || !unsafe { ScreenToClient(popup.hwnd, &mut pt) }.as_bool()
            {
                return None;
            }
            self.hover_row_at(anim.kind, pt.x as f32, pt.y as f32)
        });
        let (b, l) = self.shader_hover_uniform(anim.kind, row);
        anim.hover_box = b;
        anim.hover_look = l;
    }

    /// build-new 111: opening animations clear hover state and
    /// only mouse-move rebuilt it, so a stationary pointer got
    /// no hover glass after landing. Re-derive it from the
    /// physical cursor at the landing frame, through the same
    /// row routing as mouse-move; outside the panel clears any
    /// residue instead of leaving a stale block.
    fn refresh_hover_glass_at_cursor(&mut self, kind: PopupKind) {
        if self.popup_open() != Some(kind)
            || !matches!(kind, PopupKind::Menu | PopupKind::Settings | PopupKind::Tuning)
        {
            return;
        }
        let Some(hwnd) = self.popup_ref(kind).map(|p| p.hwnd) else { return };
        let mut pt = windows::Win32::Foundation::POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err()
            || !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool()
        {
            return;
        }
        let rect = self.popup_rect(kind);
        let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
        let (x, y) = (pt.x as f32, pt.y as f32);
        let hit = if !local.contains(x, y) {
            Hit::None
        } else {
            match kind {
                PopupKind::Menu if self.menu_page == 1 => {
                    match self.menu_folders_route(local, x, y) {
                        ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                        ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                        _ => Hit::None,
                    }
                }
                PopupKind::Menu => match ui::menu_item_at(local, x, y, self.scale) {
                    Some(i) => Hit::MenuItem(i),
                    None => Hit::None,
                },
                PopupKind::Settings => match self.settings_route(local, x, y) {
                    ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                    ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                    _ => Hit::None,
                },
                PopupKind::Tuning => {
                    if ui::settings_close_rect(local, self.scale).contains(x, y) {
                        Hit::TuningClose
                    } else {
                        match self.tuning_row_at(local, x, y) {
                            Some(r) => Hit::TuningRow(r),
                            None => Hit::None,
                        }
                    }
                }
                _ => Hit::None,
            }
        };
        let row = match hit {
            Hit::MenuItem(i) | Hit::SettingsRow(i) | Hit::TuningRow(i) => Some(i),
            _ => None,
        };
        let prev_hit = self.hover;
        let prev_tuning_hover = self.tuning_hover;
        self.hover = hit;
        if kind == PopupKind::Tuning {
            self.tuning_hover = row;
        }
        match row.and_then(|i| self.hover_row_rect(kind, i).map(|r| (i, r))) {
            Some((i, to)) => {
                // Landing frame shows it at full strength; an
                // already-correct block keeps its state (no
                // re-fade flicker when paths overlap).
                let already = matches!(self.hover_glass,
                    Some(a) if a.kind == kind && a.row == Some(i)
                        && a.a_to >= 1.0);
                if !already {
                    self.hover_glass = Some(HoverGlass {
                        kind, row: Some(i), from: to, to,
                        started: Instant::now(), a_from: 1.0, a_to: 1.0,
                    });
                }
                self.redraw_hover_glass(kind);
            }
            None => {
                if matches!(self.hover_glass, Some(a) if a.kind == kind) {
                    self.hover_glass = None;
                }
                self.redraw_hover_glass(kind);
            }
        }
        // Content-layer text/pill colours sync in the same
        // frame, mirroring the mouse-move path.
        if hit != prev_hit {
            match kind {
                PopupKind::Settings if self.settings_scroll_anim.is_none() => {
                    self.redraw_settings_content_only();
                }
                PopupKind::Tuning => {
                    let reset = crate::tuning::PANEL.len();
                    if (prev_tuning_hover == Some(reset))
                        != (self.tuning_hover == Some(reset))
                        && self.tuning_scroll_anim.is_none()
                    {
                        self.redraw_tuning_content_only();
                    }
                }
                _ => {}
            }
        }
    }

    /// Scroll moved the rows: keep the block glued to its row.
    fn follow_hover_glass(&mut self, kind: PopupKind) {
        let Some(mut a) = self.hover_glass.filter(|a| a.kind == kind)
        else { return };
        if let Some(rect) = a.row.and_then(|i| self.hover_row_rect(kind, i)) {
            a.from = rect;
            a.to = rect;
            self.hover_glass = Some(a);
            self.redraw_hover_glass(kind);
        }
    }

    fn hover_level(&self) -> f32 {
        let x = (self.hover_since.elapsed().as_secs_f32() / HOVER_IN).min(1.0);
        let eased = 1.0 - (1.0 - x).powi(3);
        self.hover_from + (1.0 - self.hover_from) * eased
    }

    fn fading_level(&self) -> f32 {
        let x = (self.hover_since.elapsed().as_secs_f32() / HOVER_OUT).min(1.0);
        self.prev_level * (1.0 - x) * (1.0 - x)
    }


    /// Numeric settings rows editable by middle-click manual input:
    /// (min, max, current display value). Glass page values are %.
    fn numeric_setting(&self, page: u8, row: usize) -> Option<(f64,f64,f64)> {
        let s=&self.settings;
        match (page,row) {
            (0,0)=>Some((0.25,3.0,s.hold_speed)),
            (0,1)=>Some((1.0,120.0,s.click_seek_seconds)),
            (0,8)=>Some((0.1,10.0,s.wheel_scroll_multiplier)),
            (0,10)=>Some((0.5,30.0,s.ui_hide_seconds)),
            (1,1)=>Some((0.0,95.0,s.glass_opacity*100.0)),
            (1,2)=>Some((0.0,100.0,s.glass_frost*100.0)),
            (1,3)=>Some((0.0,200.0,s.glass_refraction*100.0)),
            (1,4)=>Some((0.0,100.0,s.glass_dispersion*100.0)),
            (1,5)=>Some((50.0,100.0,s.glass_render_scale*100.0)),
            (1,8)=>Some((0.10,0.60,s.normal_anim_duration)),
            (1,9)=>Some((0.3,2.0,s.dust_duration)),
            (1,10)=>Some((0.10,1.0,s.apple_anim_duration)),
            (2,6)=>Some((160.0,1600.0,s.magnifier_size)),
            (2,7)=>Some((1.5,4.0,s.magnifier_zoom)),
            (2,9)=>Some((10.0,600.0,s.cache_secs)),
            (2,10)=>Some((100.0,500.0,s.thumb_cache_mb)),
            (2,11)=>Some((2.0,20.0,s.live_rewind_gb)),
            _=>None,
        }
    }
    fn begin_settings_edit(&mut self, row: usize) {
        if let Some((_,_,cur))=self.numeric_setting(self.settings_page,row) {
            let txt=if (cur-cur.round()).abs()<0.005 {format!("{cur:.0}")} else {format!("{cur:.2}")};
            // Select-all: typing replaces the current value
            // instead of appending to it (build-new 5).
            self.settings_edit=Some((self.settings_page,row,txt,true));
            self.focus_settings_popup();
            self.log(&format!("settings edit begin page={} row={row}",self.settings_page));
            self.redraw_settings();
        }
    }
    /// Force keyboard focus into the settings popup. The popup
    /// is shown SWP_NOACTIVATE and its proc used to swallow
    /// WM_MOUSEACTIVATE, so focus stayed on the main window
    /// whose modal gate ate every digit (build-new 4 bug:
    /// edit state entered, typing did nothing). Verify with
    /// GetFocus and log the result; the main-window gate also
    /// forwards edit keys as a second line of defence.
    fn focus_settings_popup(&mut self) {
        self.focus_popup(self.name_host);
    }

    fn focus_popup(&mut self, kind: PopupKind) {
        if let Some(popup) = self.popup_ref(kind) {
            let hwnd = popup.hwnd;
            unsafe {
                let _ = SetForegroundWindow(hwnd);
                let _ = SetActiveWindow(hwnd);
                SetCapture(hwnd);
                let _ = SetFocus(Some(hwnd));
                let focused = GetFocus() == hwnd;
                self.log(&format!("settings popup focus forced ok={focused}"));
            }
        }
    }
    /// One typed character into the numeric edit (shared by
    /// the popup proc and the main-window modal-gate forward).
    fn settings_edit_char(&mut self, ch: char) {
        if !(ch.is_ascii_digit() || ch == '.') { return; }
        if let Some((_,_,txt,sel)) = &mut self.settings_edit {
            if *sel { txt.clear(); *sel = false; }
            if txt.len() < 8 && !(ch=='.' && txt.contains('.')) { txt.push(ch); }
        }
        self.redraw_settings();
    }
    /// Edit control keys; returns true when consumed.
    fn settings_edit_key(&mut self, vk: u16) -> bool {
        if self.settings_edit.is_none() { return false; }
        match vk {
            0x0D => self.commit_settings_edit(),       // Enter
            v if v == VK_ESCAPE.0 => self.cancel_settings_edit(),
            0x08 => {                                    // Backspace
                if let Some((_,_,txt,sel)) = &mut self.settings_edit {
                    if *sel { txt.clear(); *sel = false; } else { txt.pop(); }
                }
                self.redraw_settings();
            }
            _ => return false,
        }
        true
    }
    fn commit_settings_edit(&mut self) {
        let Some((page,row,txt,_sel))=self.settings_edit.take() else {return};
        let Some((lo,hi,_))=self.numeric_setting(page,row) else {return};
        if let Ok(v)=txt.trim().parse::<f64>() {
            let v=v.clamp(lo,hi);
            match (page,row) {
                (0,0)=>self.settings.hold_speed=v,
                (0,1)=>self.settings.click_seek_seconds=v,
                (0,8)=>self.settings.wheel_scroll_multiplier=v,
                (0,10)=>{self.settings.ui_hide_seconds=v;self.show_ui();}
                (1,1)=>self.settings.glass_opacity=v/100.0,
                (1,2)=>self.settings.glass_frost=v/100.0,
                (1,3)=>self.settings.glass_refraction=v/100.0,
                (1,4)=>self.settings.glass_dispersion=v/100.0,
                (1,5)=>{self.settings.glass_render_scale=v/100.0;self.refresh_backdrop_now();}
                (1,8)=>self.settings.normal_anim_duration=v,
                (1,9)=>self.settings.dust_duration=v,
                (1,10)=>self.settings.apple_anim_duration=v,
                (2,6)=>{self.settings.magnifier_size=v;self.sync_magnifier(true);}
                (2,7)=>{self.settings.magnifier_zoom=v;}
                (2,9)=>{self.settings.cache_secs=v.round();self.apply_cache_secs();}
                (2,10)=>{self.settings.thumb_cache_mb=v.round();self.apply_thumb_cap();}
                (2,11)=>{self.settings.live_rewind_gb=v.round();self.apply_live_rewind();}
                _=>{}
            }
            self.save_settings();
            self.log(&format!("settings edit commit page={page} row={row} value={v}"));
        }
        self.redraw_settings(); self.redraw_ui();
    }
    fn cancel_settings_edit(&mut self){ self.settings_edit=None; self.redraw_settings(); }

    /// build-new 17 fallback: sub-page slide+fade on the
    /// compositor, used only when the page spring cannot run
    /// (no backdrop / shader unavailable).
    fn animate_settings_page(&self, dir: f32) {
        self.animate_popup_page(PopupKind::Settings, dir);
    }

    fn animate_popup_page(&self, kind: PopupKind, dir: f32) {
        if let Some(popup) = self.popup_ref(kind) {
            let log = self.paths.logs.join("app.log");
            let ms = self.normal_anim_ms();
            glass::animate(&self.dcomp_device, &popup.panel.visual,
                AnimProp::OffsetX, 18.0 * self.scale * dir, 0.0,
                ms, &log);
            glass::animate(&self.dcomp_device, &popup.panel.visual,
                AnimProp::Opacity, 0.35, 1.0, ms, &log);
            self.commit_dcomp("settings page");
        }
    }

    /// Capture one settings page's content layer (no glass,
    /// knobs recorded for the shader) exactly as the morph
    /// content capture does. Hover is cleared so neither page
    /// carries a frozen highlight into the slide.
    /// Capture one page's content in either host. Menu page 0
    /// is the item list, page 1 the favorites folders page.
    fn capture_page_content(
        &mut self,
        kind: PopupKind,
        page: u8,
        rect: ui::Rect,
    ) -> Option<(SharedTexture, Vec<[f32; 4]>)> {
        let glass = self.glass.as_ref()?;
        let (saved_page, saved_menu_page, saved_hover) =
            (self.settings_page, self.menu_page, self.hover);
        match kind {
            PopupKind::Menu => self.menu_page = page,
            _ => self.settings_page = page,
        }
        self.hover = Hit::None;
        glass.begin_content(rect.w.round() as u32, rect.h.round() as u32);
        match kind {
            PopupKind::Menu => self.redraw_menu(),
            _ => self.redraw_settings(),
        }
        let knobs = self.glass.as_ref()
            .map(|g| g.take_content_knobs()).unwrap_or_default();
        let content = self.glass.as_ref().and_then(|g| g.take_content());
        self.settings_page = saved_page;
        self.menu_page = saved_menu_page;
        self.hover = saved_hover;
        content.map(|c| (c, knobs))
    }

    /// build-new 45: navigate settings pages on the Apple
    /// spring (response = Apple slider, damping 0.75 enter /
    /// 0.8 back) in every popup animation mode — the mode
    /// slider governs popup open/close, page navigation is
    /// always this slide. The glass panel never moves; both
    /// content layers slide inside it, old page blurring and
    /// fading as it leaves. False = caller uses the fallback.
    fn start_settings_page_transition(&mut self, from: u8, to: u8, dir: f32) -> bool {
        self.start_page_transition(PopupKind::Settings, from, to, dir)
    }

    fn start_page_transition(&mut self, kind: PopupKind, from: u8, to: u8, dir: f32) -> bool {
        // Mid-flight reversal: same two pages, swap endpoints
        // and carry position + velocity through.
        if matches!(&self.page_anim, Some(a) if a.kind == kind && a.from == to && a.to == from) {
            if let Some(a) = self.page_anim.as_mut() {
                std::mem::swap(&mut a.old, &mut a.new);
                std::mem::swap(&mut a.from, &mut a.to);
                a.dir = dir;
                for knob in &mut a.knobs {
                    knob[3] = 1.0 - knob[3];
                }
                a.motion.reverse();
                a.last = Instant::now();
            }
            match kind {
                PopupKind::Menu => self.menu_page = to,
                _ => self.settings_page = to,
            }
            if let Some(mut a) = self.page_anim.take() {
                self.update_page_hover(&mut a);
                let _ = self.render_page_frame(&a);
                self.page_anim = Some(a);
            }
            return true;
        }
        self.stop_page_anim(false);
        if !self.glass.as_ref().map(|g| g.has_backdrop()).unwrap_or(false) {
            self.log("page: no backdrop yet, slide+fade fallback");
            return false;
        }
        let rect = self.popup_rect(kind);
        let Some((old, mut knobs)) = self.capture_page_content(kind, from, rect)
        else {
            self.log("page: old content capture failed, slide+fade fallback");
            return false;
        };
        let Some((new, new_knobs)) = self.capture_page_content(kind, to, rect)
        else {
            self.log("page: new content capture failed, slide+fade fallback");
            return false;
        };
        for knob in &mut knobs {
            knob[3] = 0.0;
        }
        knobs.extend(new_knobs.into_iter().map(|mut k| { k[3] = 1.0; k }));
        knobs.truncate(12);
        let mut anim = PageAnim {
            kind,
            from,
            to,
            dir,
            motion: PageMotion::new(dir > 0.0, self.settings.apple_anim_duration as f32),
            old,
            new,
            knobs,
            rect,
            hover_box: [0.0; 4],
            hover_look: [0.0; 4],
            last: Instant::now(),
            running: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicBool::new(false)),
        };
        // First frame before the logical flip is visible: at
        // progress 0 it is the old page, pixel-equal content.
        // The row layer hides first or it would cover the
        // sliding frame painted into the base panel.
        if kind == PopupKind::Settings {
            self.set_settings_layers_visible(false);
        }
        if kind == PopupKind::Menu {
            self.set_menu_layers_visible(false);
        }
        // Destination-page hover from the first slide frame.
        match kind {
            PopupKind::Menu => self.menu_page = to,
            _ => self.settings_page = to,
        }
        self.update_page_hover(&mut anim);
        match kind {
            PopupKind::Menu => self.menu_page = from,
            _ => self.settings_page = from,
        }
        if let Err(e) = self.render_page_frame(&anim) {
            self.log(&format!("page: first frame failed ({e}), slide+fade fallback"));
            if kind == PopupKind::Settings {
                self.set_settings_layers_visible(true);
            }
            if kind == PopupKind::Menu {
                self.set_menu_layers_visible(true);
            }
            return false;
        }
        self.commit_dcomp("settings page slide");
        match kind {
            PopupKind::Menu => self.menu_page = to,
            _ => self.settings_page = to,
        }
        // One message per compositor frame (240 Hz here),
        // same clock as the morph tick.
        let (running, pending, hwnd) =
            (anim.running.clone(), anim.pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while running.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pending.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_PAGE_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        self.page_anim = Some(anim);
        // 16 ms timer only as the occlusion watchdog backstop.
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        true
    }

    fn render_page_frame(&self, anim: &PageAnim) -> Result<(), String> {
        let glass = self.glass.as_ref().ok_or("no glass renderer")?;
        let popup = self.popup_ref(anim.kind).ok_or("no page popup")?;
        let rect = anim.rect;
        let mut knobs = [[0.0f32; 4]; 12];
        for (dst, src) in knobs.iter_mut().zip(&anim.knobs) {
            *dst = *src;
        }
        let params = MorphParams {
            pop_box: [1.0, 1.0, rect.w - 2.0, rect.h - 2.0],
            src_box: [0.0; 4],
            radii_field: [if anim.kind == PopupKind::Menu { 20.0 } else { 28.0 } * self.scale, 0.0, 0.0, 0.0],
            content_look: [anim.motion.progress(), anim.dir, crate::tuning::get().page_blur_px * self.scale, 0.0],
            content_size: [rect.w.round(), rect.h.round(),
                           rect.w.round(), rect.h.round()],
            fade: [1.0, anim.knobs.len().min(12) as f32, rect.w * crate::tuning::get().page_travel_frac, 0.0],
            knobs,
            mtune: crate::tuning::get().morph_uniform(),
            hover_box: anim.hover_box,
            hover_look: anim.hover_look,
        };
        glass.draw_settings_page(&popup.panel, rect, &anim.old, &anim.new,
                                 &params, self.scale, self.settings.glass_opacity)
    }

    pub(super) fn on_page_tick(&mut self) {
        let Some(mut anim) = self.page_anim.take() else { return };
        anim.pending.store(false, Ordering::Release);
        let host_open = match anim.kind {
            PopupKind::Menu => self.menu_rect.is_some(),
            _ => self.settings_open,
        };
        if !host_open {
            anim.running.store(false, Ordering::Release);
            return;
        }
        let now = Instant::now();
        anim.motion.advance(now.duration_since(anim.last).as_secs_f32());
        anim.last = now;
        let done = anim.motion.settled();
        if done {
            anim.motion.finish();
            // Landing frame: the real hover layer takes over
            // in the same tick; shader hover off so the two
            // never double up.
            anim.hover_look[0] = 0.0;
        } else {
            self.update_page_hover(&mut anim);
        }
        let drawn = self.render_page_frame(&anim);
        if let Err(e) = &drawn {
            self.log(&format!("page: frame failed ({e}), landing"));
        }
        if done || drawn.is_err() {
            anim.running.store(false, Ordering::Release);
            // Landed page redrawn normally: same glass, same
            // knob shade, hover highlight live again.
            match anim.kind {
                PopupKind::Menu => self.redraw_menu(),
                _ => self.redraw_settings(),
            }
            // build-new 111: page landing (favorites sub-page
            // included) also shows hover without a mouse move.
            self.refresh_hover_glass_at_cursor(anim.kind);
        } else {
            self.page_anim = Some(anim);
        }
    }

    /// End the page spring now (settle instantly). With
    /// `redraw`, the landed logical page is repainted; close
    /// paths pass false and repaint through their own capture.
    fn stop_page_anim(&mut self, redraw: bool) {
        if let Some(anim) = self.page_anim.take() {
            anim.running.store(false, Ordering::Release);
            if redraw {
                match anim.kind {
                    PopupKind::Menu => self.redraw_menu(),
                    _ => self.redraw_settings(),
                }
            }
        }
    }

    /// build-new 109: page flips must not inherit a naming
    /// morph overlay / resting capsule / hover block. The
    /// create-button morph finishing right before a back
    /// click left the back chevron duplicated in place until
    /// the morph watchdog retired it; clear every residue
    /// before capture so the back row is painted once, by
    /// the content layer / page frame only.
    fn clear_page_transition_residue(&mut self, kind: PopupKind) {
        if self.name_open || matches!(&self.morph, Some(m) if m.naming) {
            self.end_name_input();
        }
        if let Some(popup) = self.popup_ref(kind) {
            if let Some(panel) = popup.hover.borrow().as_ref() {
                panel.set_visible(false);
            }
        }
        self.commit_dcomp("page residue clear");
    }

    /// Menu page navigation (items <-> favorites), same
    /// PSPage spring as settings; fallback slide+fade.
    fn goto_menu_page(&mut self, to: u8, dir: f32) {
        let from = self.menu_page;
        if from == to {
            return;
        }
        self.hover_glass = None;
        self.hover = Hit::None;
        self.clear_page_transition_residue(PopupKind::Menu);
        if !self.start_page_transition(PopupKind::Menu, from, to, dir) {
            self.menu_page = to;
            self.redraw_menu();
            self.animate_popup_page(PopupKind::Menu, dir);
        }
    }

    /// Navigate or fall back: the one entry settings_click
    /// uses for every page change.
    fn goto_settings_page(&mut self, to: u8, dir: f32) {
        let from = self.settings_page;
        if from == to {
            return;
        }
        self.stop_settings_scroll();
        self.hover_glass = None;
        self.hover = Hit::None;
        self.clear_page_transition_residue(PopupKind::Settings);
        if !self.start_settings_page_transition(from, to, dir) {
            self.settings_page = to;
            self.redraw_settings();
            self.animate_settings_page(dir);
        }
    }

    /// A click on a settings row, on whichever page is showing.
    fn settings_click(&mut self, row: usize) {
        if self.settings_page == 3 {
            self.folders_click(row);
            return;
        }
        // Glass toggle knob slide (build-new 39): keep the
        // 16 ms anim timer alive while it eases.
        self.toggle_anim_until = Some(Instant::now() + std::time::Duration::from_millis(300));
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        if self.settings_page == 0 {
            if row == ui::GLASS_ENTRY_ROW {
                self.goto_settings_page(1, 1.0);
            } else if row == ui::FOLDERS_ENTRY_ROW {
                self.open_folders_page();
            } else if row == ui::MEDIA_ENTRY_ROW {
                self.goto_settings_page(2, 1.0);
            } else {
                // Acting on a row lands any page slide first,
                // so the change paints on the real page.
                self.stop_page_anim(true);
                self.settings_row_activate(row);
            }
            return;
        }
        if self.settings_page == 2 {
            if row == ui::MEDIA_BACK_ROW {
                self.goto_settings_page(0, -1.0);
                self.redraw_ui();
                return;
            }
            self.stop_page_anim(true);
            match row {
                ui::MEDIA_SUB_TOGGLE_ROW => self.toggle_subtitles(),
                ui::MEDIA_SUB_TRACK_ROW => self.cycle_track("sub"),
                ui::MEDIA_AUDIO_TRACK_ROW => self.cycle_track("audio"),
                ui::MEDIA_MAG_TOGGLE_ROW => self.toggle_magnifier(),
                ui::MEDIA_THUMB_CACHE_ROW => {
                    self.settings.thumb_disk_cache = !self.settings.thumb_disk_cache;
                    if let Some(worker) = &self.thumb_worker {
                        worker.set_disk_cache(self.settings.thumb_disk_cache);
                    }
                    self.save_settings();
                }
                ui::MEDIA_MAG_SHAPE_ROW => {
                    self.settings.magnifier_square = !self.settings.magnifier_square;
                    self.save_settings();
                    self.sync_magnifier(true);
                }
                _ => return,
            }
            self.redraw_settings();
            self.redraw_ui();
            return;
        }
        if row == ui::GLASS_BACK_ROW {
            self.goto_settings_page(0, -1.0);
            self.redraw_ui();
            return;
        }
        self.stop_page_anim(true);
        match row {
            ui::GLASS_RESET_ROW => {
                let d = Settings::default();
                self.settings.glass_opacity = d.glass_opacity;
                self.settings.glass_frost = d.glass_frost;
                self.settings.glass_refraction = d.glass_refraction;
                self.settings.glass_dispersion = d.glass_dispersion;
                self.settings.glass_render_scale = d.glass_render_scale;
                self.refresh_backdrop_now();
                self.save_settings();
            }
            // Segment clicks are routed by popup_wnd_proc with
            // the x coordinate; a bare row click does nothing.
            ui::GLASS_ANIM_MODE_ROW => {}
            _ => return,
        }
        self.redraw_settings();
        self.redraw_ui();
    }

    /// Segmented popup-animation mode: Normal / Dust / Apple.
    fn set_popup_anim_mode(&mut self, mode: PopupAnimMode) {
        if self.settings.popup_anim_mode != mode {
            self.settings.popup_anim_mode = mode;
            self.save_settings();
            self.log(&format!("popup anim mode -> {}", mode.label()));
        }
        self.redraw_settings();
        self.redraw_ui();
    }

    /// build-new 83: middle-click star = pin/unpin permanent
    /// show. No extra UI: state shows only through the pin /
    /// unpin star animation, ends exactly as before.
    fn toggle_favorite_pin(&mut self) {
        self.settings.favorite_pinned = !self.settings.favorite_pinned;
        let pinned = self.settings.favorite_pinned;
        if pinned { self.favorite_revealed = true; }
        self.save_settings();
        self.log(&format!("favorite pinned={pinned}"));
        let favorited = self.current_file.as_ref()
            .map(|f| self.favorites.contains(f)).unwrap_or(false);
        self.start_pin_anim(pinned, favorited);
        if !pinned && !self.favorite_on_screen() {
            // UI hidden: after the unpin wiggle the whole
            // button fades away (finish_star_anim pins 0).
            self.favorite_revealed = false;
        }
        self.redraw_float_buttons();
    }

    fn toggle_pin(&mut self) {
        self.settings.sidebar_pinned = !self.settings.sidebar_pinned;
        if self.settings.sidebar_pinned {
            self.set_sidebar_revealed(true, "pinned");
        }
        self.save_settings();
        self.log(&format!("sidebar pinned={}", self.settings.sidebar_pinned));
        self.redraw_ui();
    }

    /// build-new 50: single cleanup for a half-finished
    /// pointer press/drag. The gear could stick to the
    /// pointer when the button-up was swallowed by the
    /// popup modal gate / morph handoff: drag_mode stayed
    /// SettingsBtn, so every later move dragged the gear
    /// and clicks died until Alt-Tab hard-dismissed.
    /// Clear state BEFORE ReleaseCapture (it synchronously
    /// delivers WM_CAPTURECHANGED, which re-enters here;
    /// already-cleared state makes that a no-op).
    /// swallow_left_up is deliberately untouched: an
    /// outside click that closes a popup must still
    /// swallow its matching button-up.
    fn cancel_pointer_drag(&mut self, why: &str, owner: CaptureOwner) {
        // build-new 51: a popup-scoped cleanup must never
        // touch state/capture belonging to a different open
        // popup (mutual switching: closing A must not kill B).
        if let CaptureOwner::Popup(kind) = owner {
            if let Some(open) = self.popup_open() {
                if open != kind {
                    return;
                }
            }
        }
        // build-new 59: a cancelled frozen sidebar drag reverts.
        self.sidebar_drag_cancel();
        let had = self.press.is_some()
            || self.pressed_hit != Hit::None
            || self.drag_mode != DragMode::None
            || self.fav_grab.is_some()
            || self.slider_drag.is_some();
        self.press = None;
        self.pressed_hit = Hit::None;
        self.drag_mode = DragMode::None;
        self.fav_grab = None;
        self.fav_dragged = false;
        self.slider_drag = None;
        self.cancel_seek_preview();
        unsafe {
            // build-new 51: release only the owner's capture.
            let cap = GetCapture();
            let ours = match owner {
                CaptureOwner::Main => cap == self.hwnd,
                // build-new 53: an OPEN popup's capture is its
                // modal capture, not a drag capture. Releasing
                // it here fired WM_CAPTURECHANGED and closed
                // the settings page after a slider drag.
                CaptureOwner::Popup(kind) =>
                    self.popup_open() != Some(kind)
                        && self.popup_ref(kind).map(|p| p.hwnd) == Some(cap),
                CaptureOwner::All => cap == self.hwnd
                    || [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning]
                        .iter().any(|k| self.popup_ref(*k).map(|p| p.hwnd) == Some(cap)),
            };
            if ours {
                let _ = ReleaseCapture();
            }
        }
        if had {
            self.log(&format!("pointer drag cancelled ({why})"));
            self.redraw_ui();
        }
    }

    /// build-new 39: occlusion / deactivation hard dismiss.
    /// Covered windows stop getting compositor ticks, so a
    /// fading shell or morph can hang with capture held and
    /// the window unclosable. Clear logic, hide every popup
    /// HWND, release capture, cancel morph/dust at once.
    fn hard_dismiss_popups(&mut self, why: &str) {
        self.cancel_pointer_drag("hard dismiss popups", CaptureOwner::All);
        let had = self.popup_open().is_some()
            || self.popup_anims.iter().any(|a| a.is_some());
        self.stop_page_anim(false);
        self.cancel_dust();
        self.menu_rect = None;
        self.settings_open = false;
        self.stats_open = false;
        self.finish_tuning_drag();
        self.tuning_open = false;
        self.stop_tuning_scroll();
        self.settings_edit = None;
        self.end_name_input();
        for kind in [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning] {
            self.popup_anims[kind.index()] = None;
            if let Some(popup) = self.popup_ref(kind) {
                popup.panel.set_opacity(0.0);
                unsafe { let _ = ShowWindow(popup.hwnd, SW_HIDE); }
            }
            self.set_popup_click_through(kind, true);
        }
        unsafe {
            let cap = GetCapture();
            if cap == self.hwnd
                || [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning]
                    .iter().any(|k| self.popup_ref(*k).map(|p| p.hwnd) == Some(cap))
            {
                let _ = ReleaseCapture();
            }
        }
        if let Some(panel) = &self.panel_settings_btn {
            panel.set_visible(true);
        }
        self.commit_dcomp("hard dismiss popups");
        if had {
            self.log(&format!("popup hard dismiss ({why})"));
        }
    }

    /// Popups must never outlive our foreground status, and a
    /// visible popup must be a logically open one.
    fn check_popups(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        };
        let open = self.popup_open();
        let mut foreground_lost = false;
        if open.is_some()
            || self.popup_anims.iter().flatten().any(|a| a.exiting || a.assembling) {
            let mut pid = 0u32;
            let front = unsafe { GetForegroundWindow() };
            unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
            foreground_lost = !front.is_invalid() && pid != std::process::id();
        }
        if foreground_lost {
            let _ = open;
            self.hard_dismiss_popups("watchdog foreground lost");
            return;
        }
        for kind in [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning] {
            let Some(hwnd) = self.popup_ref(kind).map(|p| p.hwnd) else { continue };
            if self.popup_open() == Some(kind)
                || !unsafe { IsWindowVisible(hwnd) }.as_bool()
            {
                continue;
            }
            match self.popup_anims[kind.index()] {
                // Legitimate exit still inside its animation.
                Some(a) if a.exiting && Instant::now() < a.deadline() => {}
                // Exit overran (timer lost): finish it here.
                Some(a) if a.exiting => {
                    self.log("popup watchdog: finishing overrun popup exit");
                    self.finish_popup_exit(kind);
                }
                _ => {
                    self.log("popup watchdog: hiding stale popup window");
                    unsafe {
                        if GetCapture() == hwnd {
                            let _ = ReleaseCapture();
                        }
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    self.set_popup_click_through(kind, true);
                }
            }
        }
        // Dust assemble overran (timer lost): reveal the panel
        // rather than leaving an invisible modal popup.
        for kind in [PopupKind::Menu, PopupKind::Settings, PopupKind::Tuning] {
            if matches!(self.popup_anims[kind.index()],
                Some(a) if a.assembling
                    && Instant::now() >= a.deadline()
                        + std::time::Duration::from_millis(100))
            {
                self.log("popup watchdog: finishing overrun dust assemble");
                self.finish_popup_assemble(kind);
            }
        }
    }

    /// Render-scale changed: recapture backdrop at the new
    /// resolution immediately (realtime slider). Playing: next
    /// frame captures (throttle cleared). Paused/idle: force
    /// one render so the change is visible without playback.
    fn refresh_backdrop_now(&mut self) {
        if self.current_file.is_none() || self.get_property_flag("pause") {
            // Dragging fires many moves; cap forced recaptures
            // at the usual 12 ms backdrop interval.
            if self.last_backdrop_capture
                .map(|at| at.elapsed() >= BACKDROP_MIN_INTERVAL)
                .unwrap_or(true)
            {
                self.last_backdrop_capture = None;
                self.render_frame_forced();
            }
        } else {
            self.last_backdrop_capture = None;
        }
    }

    /// build-new 31: unthrottled backdrop resample for the
    /// render-scale slider release — the throttled drag path
    /// can swallow the final value, leaving backdrop rows at
    /// the previous scale (paused glass maps wrong).
    fn refresh_backdrop_force(&mut self) {
        self.last_backdrop_capture = None;
        if self.current_file.is_none() || self.get_property_flag("pause") {
            self.render_frame_forced();
        }
    }

    fn set_slider(&mut self, row: usize, panel: ui::Rect, px: f32) {
        let panel = self.settings_view(panel);
        let track = ui::slider_track(panel, row, self.scale);
        let f = ui::track_fraction(track, px) as f64;
        if self.settings_page == 2 {
            match row {
                ui::MEDIA_MAG_SIZE_ROW => {
                    self.settings.magnifier_size = 160.0 + 1440.0 * f;
                    self.sync_magnifier(true);
                }
                ui::MEDIA_MAG_ZOOM_ROW => {
                    self.settings.magnifier_zoom = 1.5 + 2.5 * f;
                }
                ui::MEDIA_CACHE_SECS_ROW => {
                    // 5 s steps; applied to mpv on release.
                    self.settings.cache_secs = ((10.0 + 590.0 * f) / 5.0).round() * 5.0;
                }
                ui::MEDIA_THUMB_CAP_ROW => {
                    self.settings.thumb_cache_mb = ((100.0 + 400.0 * f) / 10.0).round() * 10.0;
                }
                ui::MEDIA_LIVE_REWIND_ROW => {
                    self.settings.live_rewind_gb = (2.0 + 18.0 * f).round();
                }
                _ => {}
            }
            return;
        }
        match row {
            ui::GLASS_SLIDER_ROW => {
                self.settings.glass_opacity = ui::glass_opacity_at(panel, px, self.scale);
            }
            ui::REFRACTION_SLIDER_ROW => self.settings.glass_refraction = 2.0 * f,
            ui::DISPERSION_SLIDER_ROW => self.settings.glass_dispersion = f,
            ui::FROST_SLIDER_ROW => self.settings.glass_frost = f,
            ui::RENDER_SCALE_SLIDER_ROW => {
                self.settings.glass_render_scale = 0.5 + 0.5 * f;
                self.refresh_backdrop_now();
            }
            ui::GLASS_NORMAL_DURATION_ROW => {
                self.settings.normal_anim_duration = 0.10 + 0.50 * f;
            }
            ui::GLASS_DUST_DURATION_ROW => {
                self.settings.dust_duration = 0.3 + 1.7 * f;
            }
            ui::GLASS_APPLE_DURATION_ROW => {
                self.settings.apple_anim_duration = 0.10 + 0.90 * f;
            }
            _ => {}
        }
    }

    fn finish_slider_drag(&mut self) {
        let Some(row) = self.slider_drag.take() else { return };
        if self.settings_page == 1 && row == ui::RENDER_SCALE_SLIDER_ROW {
            self.refresh_backdrop_force();
            self.redraw_settings();
            self.redraw_ui();
        }
        if self.settings_page == 2 && row == ui::MEDIA_CACHE_SECS_ROW {
            self.apply_cache_secs();
        }
        if self.settings_page == 2 && row == ui::MEDIA_THUMB_CAP_ROW {
            self.apply_thumb_cap();
        }
        if self.settings_page == 2 && row == ui::MEDIA_LIVE_REWIND_ROW {
            self.apply_live_rewind();
        }
        self.save_settings();
        self.log(&format!("slider drag end page={} row={row}", self.settings_page));
    }

    /// Publish the thumbnail disk budget and trim off the UI thread.
    fn apply_thumb_cap(&self) {
        crate::thumb_cache::set_cap_mb(self.settings.thumb_cache_mb);
        let dir = self.paths.cache.join("thumbs");
        std::thread::spawn(move || crate::thumb_cache::prune(&dir, crate::thumb_cache::cap_bytes()));
    }

    /// build-new 64: cycle sort with FLIP row slide. Capture
    /// visible row tops, reorder, offsets decay in timer.
    fn cycle_sidebar_sort(&mut self) {
        self.cancel_row_anim();
        // build-new 65: record ALL rows' old tops. 64 recorded
        // only pre-sort visible rows; a full reorder flung them
        // off-screen and incoming rows had no offset, so the
        // slide happened where nobody could see it.
        let mut old_tops = std::collections::HashMap::new();
        for (i, item) in self.playlist.iter().enumerate() {
            old_tops.insert(item.path.clone(),
                ui::sidebar_row_top(&self.sidebar_row_heights, i));
        }
        let scroll = self.sidebar_scroll;
        self.settings.sidebar_sort = ui::next_sort(self.settings.sidebar_sort);
        ui::sort_items(&mut self.playlist, self.settings.sidebar_sort);
        if let Some(backup) = self.search_backup.as_mut() {
            ui::sort_items(backup, self.settings.sidebar_sort);
        }
        if let Some(file) = &self.current_file {
            self.current_index = self.playlist.iter().position(|i| same_path(&i.path, file));
        }
        self.gap_index = None;
        self.refresh_sidebar_row_heights();
        self.sidebar_scroll = scroll;
        self.sidebar_scroll_display = scroll;
        self.sidebar_scroll_base = scroll;
        self.thumb_window_key = None;
        self.request_thumbs();
        // Layers go up (and the list hides) before it redraws.
        self.highlight.set(None);
        self.sidebar_scroll_anim = None;
        self.animate_sort(&old_tops);
        self.redraw_sidebar();
        self.set_content_offset();
        self.redraw_scroll_knob();
    }

    fn settings_row_activate(&mut self, row: usize) {
        match row {
            0 => {
                const V: [f64; 4] = [1.5, 2.0, 2.5, 3.0]; // cap 3x
                let i = V.iter().position(|v| (*v - self.settings.hold_speed).abs() < 0.01).unwrap_or(1);
                self.settings.hold_speed = V[(i + 1) % V.len()];
            }
            1 => {
                const V: [f64; 5] = [3.0, 5.0, 10.0, 15.0, 30.0];
                let i = V.iter().position(|v| (*v - self.settings.click_seek_seconds).abs() < 0.01).unwrap_or(1);
                self.settings.click_seek_seconds = V[(i + 1) % V.len()];
            }
            2 => {
                let target = !self.settings.amf_frc_enabled;
                self.apply_amf_frc(target);
            }
            3 => { self.cycle_sidebar_sort(); }
            4 => {
                self.settings.thumb_size = self.settings.thumb_size.next();
                self.refresh_sidebar_row_heights();
                self.thumb_window_key = None;
                self.request_thumbs();
            }
            5 => {
                self.settings.show_filename = !self.settings.show_filename;
                self.refresh_sidebar_row_heights();
            }
            6 => {
                self.settings.show_file_size = !self.settings.show_file_size;
                self.refresh_sidebar_row_heights();
            }
            7 => {
                self.settings.playback_mode = self.settings.playback_mode.toggled();
                self.apply_playback_mode();
            }
            8 => {
                self.settings.wheel_scroll_multiplier =
                    crate::settings::next_wheel_scroll(self.settings.wheel_scroll_multiplier);
            }
            9 => {
                self.settings.start_fullscreen = !self.settings.start_fullscreen;
            }
            10 => {
                self.settings.ui_hide_seconds =
                    crate::settings::next_ui_hide(self.settings.ui_hide_seconds);
                // Re-arm with the new delay right away.
                self.show_ui();
            }
            _ => {}
        }
        self.save_settings();
        self.sync_sidebar_scroll(false);
        self.redraw_ui();
    }

    /// Returns true when the press landed on UI (video gestures skipped).
    fn on_ui_button_down(&mut self, x: i32, y: i32) -> bool {
        let hit = self.hit_test(x as f32, y as f32);
        if hit == Hit::Video || hit == Hit::None {
            return false;
        }
        // build-new 91: click stays live during a favorite/
        // pin animation (re-click feel); only drag, wheel
        // and middle-click are locked (guards in
        // drag_favorite_btn / on_wheel / ToggleMagnifier).
        if matches!(hit, Hit::FavoriteButton | Hit::SettingsButton) {
            self.stop_float_zoom();
        }
        // Floating star/gear in eye mode must not wake the
        // suite (build-new 24); build-new 116 adds every
        // sidebar-origin hit to the same rule.
        if !(self.settings.control_autohide
            && (matches!(hit, Hit::FavoriteButton | Hit::SettingsButton)
                || Self::is_sidebar_hit(hit))) {
            self.show_ui();
        }
        if matches!(hit, Hit::FavoriteButton | Hit::SidebarFavorites) {
            self.log(&format!(
                "favorite press hit={hit:?} x={x} y={y} mode={} count={}",
                self.favorites_mode, self.favorites.count()));
        }
        self.pressed_hit = hit;
        self.pressed_at = Some(Instant::now());
        self.ensure_spring_tick();
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        // Always reset first: a drag mode left over from an
        // interrupted drag must not turn this click into a drag.
        self.drag_mode = DragMode::None;
        match hit {
            Hit::SidebarResize => {
                self.drag_mode = DragMode::SidebarResize;
                self.sidebar_drag_base = Some(
                    (self.layout.sidebar.w, self.settings.sidebar_width_px));
            }
            Hit::Progress => {
                self.pending_seek.set(None);
                self.drag_mode = DragMode::Progress;
                // Thumbnail extraction reads the same HDD;
                // pause it for the whole drag + seek.
                if let Some(worker) = &self.thumb_worker {
                    worker.set_paused(true);
                }
                self.drag_progress(x as f32);
                self.log(&format!(
                    "progress press x={x} preview={:?} pos={:.3} dur={:.3}",
                    self.seek_preview,
                    self.get_property_double("time-pos").unwrap_or(-1.0),
                    self.get_property_double("duration").unwrap_or(-1.0),
                ));
            }
            Hit::Volume => {
                self.drag_mode = DragMode::Volume;
                self.drag_volume(x as f32);
            }
            Hit::SidebarScrollbar => {
                self.drag_mode = DragMode::SidebarScroll;
                if let Some((_track, thumb, _hit)) = ui::sidebar_scrollbar(
                    self.layout.sidebar, self.sidebar_scroll, &self.sidebar_row_heights,
                    self.scale,
                ) {
                    if thumb.contains(x as f32, y as f32) {
                        // Respect the grab point inside the thumb.
                        self.sidebar_scroll_grab_offset = y as f32 - thumb.y;
                    } else {
                        // Track press: center the thumb on the
                        // pointer immediately, then drag from there.
                        self.sidebar_scroll_grab_offset = thumb.h / 2.0;
                        self.drag_sidebar_scroll(y as f32);
                    }
                }
            }
            Hit::FavoriteButton => {
                // Arm drag; click-vs-drag decided by threshold
                // on move/up (QuickView floating button).
                self.drag_mode = DragMode::FavoriteBtn;
                self.fav_grab = Some((
                    x as f32 - self.layout.favorite_btn.x,
                    y as f32 - self.layout.favorite_btn.y));
                self.fav_press = (x, y);
                self.fav_dragged = false;
            }
            Hit::SettingsButton => {
                self.drag_mode = DragMode::SettingsBtn;
                self.fav_grab = Some((
                    x as f32 - self.layout.settings_btn.x,
                    y as f32 - self.layout.settings_btn.y));
                self.fav_press = (x, y);
                self.fav_dragged = false;
            }
            _ => {}
        }
        unsafe { SetCapture(self.hwnd); }
        if hit == Hit::SidebarScrollbar {
            self.redraw_sidebar();
        } else {
            self.redraw_ui();
        }
        true
    }

    /// Scrollbar drag: content follows the thumb 1:1 (no easing
    /// while the pointer is down), thumbnail priority follows the
    /// newly visible window.
    fn drag_sidebar_scroll(&mut self, y: f32) {
        let next = ui::sidebar_scroll_from_thumb_top(
            self.layout.sidebar,
            y - self.sidebar_scroll_grab_offset,
            &self.sidebar_row_heights,
            self.scale,
        );
        if (next - self.sidebar_scroll).abs() > 0.01 {
            self.set_sidebar_scroll(next, false);
        }
    }

    fn on_ui_button_up(&mut self, x: i32, y: i32) -> bool {
        if self.pressed_hit == Hit::None && self.drag_mode == DragMode::None {
            return false;
        }
        let pressed = self.pressed_hit;
        // build-new 67: rebound from the scale actually
        // reached, not hard-coded 0.92 (quick-tap flash).
        self.released_from = self.pressed_at.map(|at| {
            let e = crate::morph::spring_progress(
                at.elapsed().as_secs_f32(), crate::tuning::get().anim_press_response, crate::tuning::get().anim_press_damping);
            1.0 - crate::tuning::get().anim_press_depth * e.clamp(0.0, 1.0)
        }).unwrap_or(0.92);
        self.pressed_hit = Hit::None;
        self.pressed_at = None;
        self.released_hit = pressed;
        self.released_at = Some(Instant::now());
        self.ensure_spring_tick();
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        let was_drag = self.drag_mode != DragMode::None;
        self.drag_mode = DragMode::None;
        // Take the seek target BEFORE ReleaseCapture:
        // releasing capture synchronously delivers
        // WM_CAPTURECHANGED, whose handler cancels any pending
        // seek preview — taking it after meant the seek never
        // fired and the bar snapped back to the playing
        // position (the build-14 progress regression).
        let seek_target = if pressed == Hit::Progress {
            self.seek_preview.take()
        } else {
            None
        };
        // build-new 51: snapshot dragged BEFORE ReleaseCapture
        // (same pattern as seek_target): releasing synchronously
        // delivers WM_CAPTURECHANGED, whose cleanup clears
        // fav_dragged — reading it afterwards made every star/
        // gear drag look like a click (favorite toggled /
        // settings opened on drop, build-new 50 regression).
        let dragged = self.fav_dragged;
        // build-new 59: settle frozen sidebar drag BEFORE
        // ReleaseCapture (see sidebar_drag_settle).
        if pressed == Hit::SidebarResize {
            self.sidebar_drag_settle();
        }
        unsafe { let _ = ReleaseCapture(); }
        if was_drag {
            if pressed == Hit::FavoriteButton {
                if dragged {
                    self.save_settings();
                    self.log(&format!(
                        "favorite button moved x={:.0} y={:.0} size={:.0}",
                        self.settings.favorite_btn_x, self.settings.favorite_btn_y,
                        self.settings.favorite_btn_size));
                } else {
                    self.toggle_favorite_current();
                }
                self.fav_grab = None;
                self.fav_dragged = false;
                // build-new 25: final unthrottled resample so
                // the glass matches the drop position exactly.
                self.last_backdrop_capture = None;
                self.render_frame_forced();
                self.redraw_ui();
                return true;
            }
            if pressed == Hit::SettingsButton {
                if dragged {
                    self.save_settings();
                    self.log(&format!(
                        "settings button moved x={:.0} y={:.0} size={:.0}",
                        self.settings.settings_btn_x, self.settings.settings_btn_y,
                        self.settings.settings_btn_size));
                } else {
                    self.toggle_settings();
                }
                self.fav_grab = None;
                self.fav_dragged = false;
                // build-new 25: final unthrottled resample so
                // the glass matches the drop position exactly.
                self.last_backdrop_capture = None;
                self.render_frame_forced();
                self.redraw_ui();
                return true;
            }
            if pressed == Hit::SidebarResize {
                // Already settled before ReleaseCapture above;
                // this covers a base armed without a press hit.
                self.sidebar_drag_settle();
            }
            if pressed == Hit::Progress {
                // One exact seek, on release, to the previewed
                // position (even if released outside the bar:
                // capture kept the drag ours). This replaces
                // dozens of exact seeks per drag that thrashed
                // the HDD head.
                match seek_target {
                    Some(target) => {
                        let target = if self.live_mode {
                            clamp_live_target(target, self.live_window())
                        } else {
                            target
                        };
                        self.eof_seen = false;
                        let mode = if self.get_property_flag("pause") { "exact" } else { "keyframes" };
                        let cmd = format!("seek {target:.3} absolute+{mode}");
                        let old = self.get_property_double("time-pos").unwrap_or(0.0);
                        let ok = self.command_args(&["seek", &format!("{target:.3}"), &format!("absolute+{mode}")]);
                        if ok {
                            self.pending_seek.set(Some((target, old, Instant::now())));
                        }
                        self.log(&format!(
                            "progress release x={x} seek '{cmd}' ok={ok}                              time-pos={:.3} (async, settles after seek)",
                            self.get_property_double("time-pos").unwrap_or(-1.0),
                        ));
                    }
                    None => {
                        self.log(&format!(
                            "progress release x={x} no preview target (dur unknown?)"));
                    }
                }
                if let Some(worker) = &self.thumb_worker {
                    worker.set_paused(self.thumbs_should_pause());
                    worker.set_throttled(self.speed > 1.0);
                }
            }
            if pressed == Hit::SidebarScrollbar {
                self.request_thumbs();
                self.redraw_sidebar();
            } else {
                self.redraw_ui();
            }
            return true;
        }
        // Activate only if released over the same control.
        if self.hit_test(x as f32, y as f32) == pressed {
            // build-new 116: mark sidebar-origin activation so
            // its synchronous load/toggle chain cannot wake the
            // suite in eye mode. Cleared right after the match.
            self.sidebar_action = Self::is_sidebar_hit(pressed);
            match pressed {
                Hit::Play => self.toggle_pause(),
                Hit::Prev => self.play_relative(-1),
                Hit::Next => self.play_relative(1),
                Hit::AutoHideToggle => self.toggle_control_autohide(),
                Hit::Speed => self.cycle_speed(),
                Hit::SidebarToggle => self.toggle_sidebar(),
                Hit::SettingsButton => self.toggle_settings(),
                Hit::Fullscreen => self.toggle_fullscreen(),
                Hit::SidebarClose => self.toggle_sidebar(),
                Hit::SidebarFavorites => self.toggle_favorites_mode(),
                Hit::ControlFavorites => self.open_favorites_sidebar(),
                Hit::SidebarPin => self.toggle_pin(),
                Hit::SidebarSearch => self.toggle_search(),
                Hit::FavoriteButton => self.toggle_favorite_current(),
                Hit::SidebarSort => {
                    if self.live_mode {
                        self.sidebar_action = false;
                        return true;
                    }
                    self.cycle_sidebar_sort();
                    self.save_settings();
                    self.sync_sidebar_scroll(true);
                }
                Hit::SidebarItem(i) => self.play_index(i),
                Hit::SettingsRow(row) => self.settings_click(row),
                Hit::SettingsClose => self.set_settings_open(false, "close button"),
                Hit::MenuItem(i) => self.menu_activate(i),
                Hit::WinMin => unsafe { let _ = ShowWindow(self.hwnd, SW_MINIMIZE); },
                Hit::WinMax => self.toggle_maximize(),
                Hit::WinClose => unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                },
                _ => {}
            }
            self.sidebar_action = false;
        }
        self.redraw_ui();
        true
    }

    /// Progress drag = preview only (1:1 pointer tracking of
    /// the bar + time label, apple-design direct manipulation);
    /// NO seek command here. The single exact seek fires in
    /// on_ui_button_up. Per-mousemove exact seeks made HDD
    /// scrubbing load for seconds.
    fn drag_progress(&mut self, x: f32) {
        let c = ui::control_layout(self.layout.control_bar, self.scale);
        let frac = ui::track_fraction(c.progress, x);
        if self.live_mode {
            // Bar spans the retained window; dragging into
            // evicted territory clamps to its nearest point.
            let w = self.live_window();
            let target = w.0 + frac * (w.1 - w.0);
            self.seek_preview = Some(clamp_live_target(target, w));
        } else {
            let dur = self.get_property_double("duration").unwrap_or(0.0);
            if dur > 0.0 {
                self.seek_preview = Some(frac * dur);
            }
        }
        self.redraw_control();
    }

    /// Cancel an in-flight progress preview without seeking
    /// (capture/focus stolen mid-drag) and un-pause thumbnails.
    fn cancel_seek_preview(&mut self) {
        if let Some(target) = self.seek_preview.take() {
            self.log(&format!("progress preview cancelled target={target:.3}s"));
            if let Some(worker) = &self.thumb_worker {
                worker.set_paused(self.thumbs_should_pause());
                worker.set_throttled(self.speed > 1.0);
            }
            self.redraw_control();
        }
    }

    /// Favorite button drag: 1:1 pointer tracking past the
    /// click threshold; position persists on release.
    fn drag_favorite_btn(&mut self, x: i32, y: i32) {
        // build-new 92: dragging during the star animation
        // is allowed again -- the star layers are children
        // of the button visual and follow the parent offset,
        // and the bubble samples the live rect each tick.
        // (Wheel zoom stays locked: it changes the size the
        // animation snapshotted.)
        let tol = 4.0 * self.scale;
        if !self.fav_dragged
            && ((x - self.fav_press.0) as f32).hypot((y - self.fav_press.1) as f32) <= tol
        {
            return;
        }
        self.fav_dragged = true;
        // build-new 114: per-vsync resample while dragging.
        self.ensure_spring_tick();
        let Some((gx, gy)) = self.fav_grab else { return };
        self.settings.favorite_btn_x_ratio =
            ((x as f32 - gx) / self.width.max(1) as f32).clamp(0.0, 1.0);
        self.settings.favorite_btn_y_ratio =
            ((y as f32 - gy) / self.height.max(1) as f32).clamp(0.0, 1.0);
        self.layout.favorite_btn = ui::favorite_btn_rect_ratio(
            self.layout.favorite_btn, self.settings.favorite_btn_x_ratio,
            self.settings.favorite_btn_y_ratio, self.settings.favorite_btn_size,
            self.width as f32, self.height as f32, self.scale);
        // Keep persisted ratios in sync with the clamped rect
        // (+ legacy logical px for log/compat).
        self.settings.favorite_btn_x_ratio =
            self.layout.favorite_btn.x / self.width.max(1) as f32;
        self.settings.favorite_btn_y_ratio =
            self.layout.favorite_btn.y / self.height.max(1) as f32;
        self.settings.favorite_btn_x = self.layout.favorite_btn.x / self.scale;
        self.settings.favorite_btn_y = self.layout.favorite_btn.y / self.scale;
        if let Some(panel) = &self.panel_favorite {
            panel.set_offset(self.layout.favorite_btn.x.round(), self.layout.favorite_btn.y.round());
            panel.set_opacity(1.0);
        }
        // build-new 113: resample at the new spot NOW, not
        // on the next 12 ms tick, or the background lags
        // behind the button while dragging.
        if let (Some(glass), Some(panel)) = (&self.glass, &self.panel_favorite) {
            glass.draw_favorite_button(panel,
                Self::float_presented_rect(self.layout.favorite_btn), &self.snapshot());
        }
        self.commit_dcomp("favorite button drag");
        // build-new 25: glass must resample at the new spot
        // (12 ms throttled; forced while paused).
        self.refresh_backdrop_now();
    }

    fn drag_settings_btn(&mut self, x: i32, y: i32) {
        let tol = 4.0 * self.scale;
        if !self.fav_dragged
            && ((x - self.fav_press.0) as f32).hypot((y - self.fav_press.1) as f32) <= tol
        {
            return;
        }
        self.fav_dragged = true;
        // build-new 114: per-vsync resample while dragging.
        self.ensure_spring_tick();
        let Some((gx, gy)) = self.fav_grab else { return };
        self.settings.settings_btn_x_ratio =
            ((x as f32 - gx) / self.width.max(1) as f32).clamp(0.0, 1.0);
        self.settings.settings_btn_y_ratio =
            ((y as f32 - gy) / self.height.max(1) as f32).clamp(0.0, 1.0);
        self.layout.settings_btn = ui::favorite_btn_rect_ratio(
            self.layout.settings_btn, self.settings.settings_btn_x_ratio,
            self.settings.settings_btn_y_ratio, self.settings.settings_btn_size,
            self.width as f32, self.height as f32, self.scale);
        self.settings.settings_btn_x_ratio =
            self.layout.settings_btn.x / self.width.max(1) as f32;
        self.settings.settings_btn_y_ratio =
            self.layout.settings_btn.y / self.height.max(1) as f32;
        self.settings.settings_btn_x = self.layout.settings_btn.x / self.scale;
        self.settings.settings_btn_y = self.layout.settings_btn.y / self.scale;
        if let Some(panel) = &self.panel_settings_btn {
            panel.set_offset(self.layout.settings_btn.x.round(), self.layout.settings_btn.y.round());
            panel.set_opacity(1.0);
        }
        // build-new 113: resample at the new spot NOW (see
        // drag_favorite_btn).
        if let (Some(glass), Some(panel)) = (&self.glass, &self.panel_settings_btn) {
            glass.draw_settings_button(panel,
                Self::float_presented_rect(self.layout.settings_btn), &self.snapshot());
        }
        self.commit_dcomp("settings button drag");
        // build-new 25: glass must resample at the new spot
        // (12 ms throttled; forced while paused).
        self.refresh_backdrop_now();
    }

    fn drag_volume(&mut self, x: f32) {
        let c = ui::control_layout(self.layout.control_bar, self.scale);
        let track = ui::Rect::new(
            c.volume.x + 30.0 * self.scale, c.volume.y,
            c.volume.w - 34.0 * self.scale, c.volume.h);
        let frac = ui::track_fraction(track, x);
        self.settings.muted = false;
        self.set_property_flag("mute", false);
        self.set_volume(frac * 130.0);
        self.redraw_control();
    }

    fn on_mouse_move(&mut self, x: i32, y: i32, left_down: bool) {
        self.last_mouse = (x, y);
        // build-new 50/56: if the left button was up at this
        // message's time but a drag/press is still armed, its
        // button-up was swallowed — end the drag instead of
        // sticking the gear. Message wparam state, not async:
        // queued moves must not be killed by a later release.
        if (self.drag_mode != DragMode::None
            || self.pressed_hit != Hit::None
            || self.slider_drag.is_some()
            || matches!(self.press, Some(p) if p.button == Button::Left))
            && !left_down
        {
            // build-new 59: button-up was swallowed at the final
            // width: settle, do not revert like a true cancel.
            if self.drag_mode == DragMode::SidebarResize {
                self.sidebar_drag_settle();
            }
            self.cancel_pointer_drag("mouse move left button up", CaptureOwner::Main);
        }
        // Magnifier follows before every early return below
        // (autohide-away / autoscroll), throttled inside.
        if self.magnifier_enabled && self.popup_open().is_none() {
            self.sync_magnifier(false);
        }
        // Modal popup: hover is the popup's. No UI wake, no
        // control highlight, no drag of any kind. Cursor
        // stays visible over the popup (build-new 22).
        if self.popup_open().is_some() {
            self.restore_cursor();
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
            return;
        }
        if let Some(auto) = &mut self.autoscroll {
            auto.cur_y = y as f32;
            self.restore_cursor();
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_CURSOR_HIDE); }
            // build-new 116: autoscroll is sidebar operation;
            // eye mode keeps the suite exactly as it was.
            if !self.settings.control_autohide {
                self.show_ui();
            }
            return;
        }
        if self.settings.control_autohide {
            // build-new 22 position mode: movement always
            // shows the cursor; sidebar/window-button edge
            // logic runs first (independent surfaces), then
            // the suite follows pointer position alone —
            // bottom wakes, leaving every keep surface hides
            // immediately, sidebar does not keep it up.
            self.restore_cursor();
            if self.drag_mode == DragMode::None && self.press.is_none() {
                self.update_sidebar_edge(x, y);
                self.update_window_edge(x, y);
                self.update_float_edge(x, y);
                self.update_eye_suite(x, y);
            } else if matches!(self.drag_mode,
                DragMode::FavoriteBtn | DragMode::SettingsBtn) {
                // Dragging a floating button must not wake the
                // suite; it stays revealed under the pointer.
            } else if !(self.settings.control_autohide
                && (Self::is_sidebar_hit(self.pressed_hit)
                    || matches!(self.drag_mode,
                        DragMode::SidebarResize | DragMode::SidebarScroll))) {
                // Drag/press in progress: never yank the suite
                // mid-interaction (existing guard behaviour).
                // build-new 116: a sidebar press/drag is not a
                // suite interaction and must not wake it either.
                self.show_ui();
            }
            self.arm_cursor_hide_timer(x, y);
            if !self.ui_visible {
                // Suite hidden: only sidebar / window buttons
                // own hover here; plain video needs no hover
                // work, but WM_MOUSELEAVE must stay armed so
                // leaving the window retracts them.
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                let in_sidebar = self.sidebar_revealed
                    && self.layout.sidebar.contains(x as f32, y as f32);
                let in_window = self.window_revealed
                    && self.layout.window_bar.contains(x as f32, y as f32);
                let in_float = (self.favorite_revealed
                        && self.layout.favorite_btn.contains(x as f32, y as f32))
                    || (self.settings_btn_revealed
                        && self.layout.settings_btn.contains(x as f32, y as f32));
                if !in_sidebar && !in_window && !in_float {
                    return;
                }
            }
        } else {
            self.show_ui();
        }
        // Arm WM_MOUSELEAVE (re-armed every move) so leaving
        // the window retracts the sidebar instead of leaving
        // it revealed with the pointer gone.
        unsafe {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
        }
        self.update_sidebar_edge(x, y);
        self.update_window_edge(x, y);
        self.update_float_edge(x, y);
        // Left-drag moves the window only when the press started
        // in the top 20% band (and never in fullscreen), once
        // past the click tolerance; the click never fires.
        // Below the band dragging does nothing at all.
        if let Some(press) = self.press {
            let tol = (gesture::MOVE_TOLERANCE_PX as f32 * self.scale).round() as i32;
            if press.button == Button::Left
                && press.drag_window
                && ((x - press.x).abs() > tol || (y - press.y).abs() > tol)
            {
                self.start_window_drag(x, y);
                return;
            }
        }
        match self.drag_mode {
            DragMode::Progress => { self.drag_progress(x as f32); return; }
            DragMode::Volume => { self.drag_volume(x as f32); return; }
            DragMode::SidebarResize => {
                // build-new 61: record latest width only; the
                // DwmFlush tick renders once per frame with
                // the newest width (frame coalescing). First
                // move renders immediately so the merged panel
                // replaces the trio without a frame of lag.
                let w = ui::sidebar_width_from_drag(self.width as f32, x as f32, self.scale);
                if self.sidebar_drag_base.is_some()
                    && self.sidebar_tick.is_none()
                {
                    self.settings.sidebar_width_px = w;
                    self.sidebar_drag_preview();
                    self.ensure_sidebar_tick();
                } else {
                    self.sidebar_drag_pending = Some(w);
                }
                return;
            }
            DragMode::SidebarScroll => { self.drag_sidebar_scroll(y as f32); return; }
            DragMode::FavoriteBtn => { self.drag_favorite_btn(x, y); return; }
            DragMode::SettingsBtn => { self.drag_settings_btn(x, y); return; }
            DragMode::None => {}
        }
        // Resize/scroll cursors over the sidebar edge + scrollbar.
        // build-new 57: never resurrect a hidden cursor (magnifier /
        // auto-hide) on mouse move.
        unsafe {
            if self.cursor_hidden {
                SetCursor(None);
            } else {
                let hit = self.hit_test(x as f32, y as f32);
                let cursor = match hit {
                    Hit::SidebarResize => IDC_SIZEWE,
                    Hit::SidebarScrollbar => IDC_SIZENS,
                    _ => IDC_ARROW,
                };
                if let Ok(c) = LoadCursorW(None, cursor) {
                    SetCursor(Some(c));
                }
            }
        }
        let hit = self.hit_test(x as f32, y as f32);
        if hit != self.hover {
            let from = if hit == self.prev_hover { self.fading_level() } else { 0.0 };
            self.prev_level = self.hover_level();
            self.prev_hover = self.hover;
            self.hover_from = from;
            self.hover = hit;
            self.hover_since = Instant::now();
            unsafe { SetTimer(Some(self.hwnd), TIMER_HOVER, 16, None); }
            self.redraw_ui();
        }
    }

    /// build-new 90: wheel retargets the float-button zoom.
    /// Stepless: delta may be fractional (precision wheels),
    /// target scales by 1.1 per notch exactly as before, but
    /// nothing relayouts or writes disk per notch any more.
    fn retarget_float_zoom(&mut self, which: usize, delta: i32) {
        if delta == 0 { return; }
        if matches!(&self.float_zoom, Some(z) if z.which != which) {
            self.stop_float_zoom();
        }
        let notches = delta as f32 / 120.0;
        let now = Instant::now();
        match &mut self.float_zoom {
            Some(z) => {
                z.target = (z.target * crate::tuning::get().anim_float_zoom_step.powf(notches)).clamp(28.0, 120.0);
                z.last_wheel = now;
            }
            None => {
                let rect = if which == 0 {
                    self.layout.favorite_btn
                } else {
                    self.layout.settings_btn
                };
                let cur = if which == 0 {
                    self.settings.favorite_btn_size
                } else {
                    self.settings.settings_btn_size
                };
                self.float_zoom = Some(FloatZoom {
                    which,
                    target: (cur * crate::tuning::get().anim_float_zoom_step.powf(notches)).clamp(28.0, 120.0),
                    center: (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
                    last_wheel: now,
                    last_tick: now,
                });
            }
        }
        self.ensure_spring_tick();
    }

    /// build-new 90: apply a float-button size at the pinned
    /// centre: layout + ratios + panel offset, panel chain
    /// preallocated to the 120 max so the zoom does ZERO
    /// ResizeBuffers; only that button redraws, glass shader
    /// recomputed at the true size every tick (native, not a
    /// stretched picture).
    fn apply_float_size(&mut self, which: usize, size: f32, center: (f32, f32)) {
        let edge = size * self.scale;
        let x_ratio = ((center.0 - edge / 2.0) / self.width.max(1) as f32).clamp(0.0, 1.0);
        let y_ratio = ((center.1 - edge / 2.0) / self.height.max(1) as f32).clamp(0.0, 1.0);
        let alloc = 120.0 * self.scale;
        if which == 0 {
            self.settings.favorite_btn_size = size;
            self.settings.favorite_btn_x_ratio = x_ratio;
            self.settings.favorite_btn_y_ratio = y_ratio;
            self.settings.favorite_btn_x = (center.0 - edge / 2.0) / self.scale;
            self.settings.favorite_btn_y = (center.1 - edge / 2.0) / self.scale;
            self.layout.favorite_btn = ui::favorite_btn_rect_ratio(
                self.layout.favorite_btn, x_ratio, y_ratio, size,
                self.width as f32, self.height as f32, self.scale);
            if let Some(panel) = &mut self.panel_favorite {
                let _ = panel.resize_prealloc(self.layout.favorite_btn, alloc, alloc);
                panel.set_offset(self.layout.favorite_btn.x.round(),
                                 self.layout.favorite_btn.y.round());
            }
        } else {
            self.settings.settings_btn_size = size;
            self.settings.settings_btn_x_ratio = x_ratio;
            self.settings.settings_btn_y_ratio = y_ratio;
            self.settings.settings_btn_x = (center.0 - edge / 2.0) / self.scale;
            self.settings.settings_btn_y = (center.1 - edge / 2.0) / self.scale;
            self.layout.settings_btn = ui::favorite_btn_rect_ratio(
                self.layout.settings_btn, x_ratio, y_ratio, size,
                self.width as f32, self.height as f32, self.scale);
            if let Some(panel) = &mut self.panel_settings_btn {
                let _ = panel.resize_prealloc(self.layout.settings_btn, alloc, alloc);
                panel.set_offset(self.layout.settings_btn.x.round(),
                                 self.layout.settings_btn.y.round());
            }
        }
        if let Some(glass) = &self.glass {
            let snap = self.snapshot();
            if which == 0 {
                if let Some(panel) = &self.panel_favorite {
                    glass.draw_favorite_button(panel, Self::float_presented_rect(self.layout.favorite_btn), &snap);
                }
            } else if let Some(panel) = &self.panel_settings_btn {
                glass.draw_settings_button(panel, Self::float_presented_rect(self.layout.settings_btn), &snap);
            }
        }
        self.commit_dcomp("float zoom");
    }

    /// One DwmFlush frame of the zoom spring (exponential
    /// approach, time-based so 60 Hz and 240 Hz feel alike).
    /// Settles on the target, then saves ONCE after the wheel
    /// has been quiet 250 ms (no per-notch disk writes).
    fn tick_float_zoom(&mut self) {
        let Some(z) = &mut self.float_zoom else { return };
        let now = Instant::now();
        let dt = now.duration_since(z.last_tick).as_secs_f32().clamp(0.001, 0.05);
        z.last_tick = now;
        let (which, target, center) = (z.which, z.target, z.center);
        let cur = if which == 0 {
            self.settings.favorite_btn_size
        } else {
            self.settings.settings_btn_size
        };
        let alpha = 1.0 - (-dt / crate::tuning::get().anim_float_zoom_tau_s).exp();
        let next = cur + (target - cur) * alpha;
        if (target - next).abs() < 0.05 {
            if (target - cur).abs() >= 0.01 {
                self.apply_float_size(which, target, center);
            }
            let quiet = self.float_zoom.as_ref()
                .map(|z| z.last_wheel.elapsed() >= std::time::Duration::from_millis(250))
                .unwrap_or(true);
            if quiet {
                self.float_zoom = None;
                self.save_settings();
                self.log(&format!("float button zoom settled which={which} size={target:.1}"));
            }
        } else {
            self.apply_float_size(which, next, center);
        }
    }

    /// Stop an in-flight zoom at its current size (star
    /// animation starting, press, switching buttons): the
    /// size the animation snapshots is the size that stays.
    fn stop_float_zoom(&mut self) {
        if self.float_zoom.take().is_some() {
            self.save_settings();
        }
    }

    fn on_wheel(&mut self, x: i32, y: i32, delta: i32) {
        // Modal popup: wheel is dead (no volume, no sidebar scroll).
        if self.popup_open().is_some() {
            return;
        }
        // build-new 63: scrolling settles the page slide first.
        if self.sidebar_page_anim.is_some()
            && self.layout.sidebar.contains(x as f32, y as f32) {
            self.stop_sidebar_page_anim(true);
        }
        // build-new 34: eye mode wheel never wakes the suite.
        // Each notch used to show_ui, then the position rule
        // hid it again, so continuous scrolling flickered the
        // whole UI (float dust made it obvious in 31). Volume /
        // sidebar / magnifier / float-resize below still run.
        // Seconds mode keeps wake + timer re-arm.
        if !self.settings.control_autohide {
            self.show_ui();
        }
        // build-new 90: wheel over star/gear = stepless zoom.
        // The wheel only retargets; the spring tick animates
        // the real size (see tick_float_zoom). An in-flight
        // zoom keeps owning the wheel near its centre even
        // if the shrinking button slips out from under the
        // pointer, so the notch never falls through to volume.
        if let Some(z) = &self.float_zoom {
            let r = 70.0 * self.scale;
            if (x as f32 - z.center.0).abs() <= r
                && (y as f32 - z.center.1).abs() <= r {
                let which = z.which;
                self.retarget_float_zoom(which, delta);
                return;
            }
        }
        if self.settings_btn_on_screen()
            && self.layout.settings_btn.contains(x as f32, y as f32) {
            self.retarget_float_zoom(1, delta);
            return;
        }
        if self.current_file.is_some() && self.layout.favorite_btn.contains(x as f32, y as f32) {
            // build-new 90: locked while the star animates.
            if self.favorite_anim.is_none() {
                self.retarget_float_zoom(0, delta);
            }
            return;
        }
        if self.sidebar_revealed && self.layout.sidebar.contains(x as f32, y as f32) {
            let target = self.sidebar_scroll - (delta as f32 / 120.0) * crate::tuning::get().anim_wheel_step_px * self.scale
                * self.settings.wheel_scroll_multiplier as f32;
            self.set_sidebar_scroll(target, true);
        } else if self.magnifier_enabled && delta != 0 {
            // build-new 17: wheel over video resizes the lens
            // steplessly (sidebar wheel above unchanged; volume
            // wheel resumes when the lens is off).
            let notches = delta as f64 / 120.0;
            self.settings.magnifier_size =
                (self.settings.magnifier_size * 1.1f64.powf(notches)).clamp(160.0, 1600.0);
            self.save_settings();
            self.sync_magnifier(true);
        } else if delta != 0 {
            self.adjust_volume((delta as f64 / 120.0) * 5.0);
            self.redraw_control();
        }
    }

    /// Submit the visible sidebar window (+ prefetch margin) to
    /// the thumbnail workers, best first. Only this window is ever
    /// queued: opening a 1164-file folder used to enqueue every
    /// file sequentially, so the first screen waited behind the
    /// whole folder. Scrolling re-ranks/prunes pending work via
    /// `ThumbWorker::prioritize`. Nothing is written to disk.
    /// Recompute variable sidebar row heights from known aspects
    /// (16:9 placeholder otherwise), preserving the first visible
    /// row and its pixel offset so arriving thumbnails above the
    /// viewport never make the list jump under the user.
    fn refresh_sidebar_row_heights(&mut self) {
        let anchor = if self.sidebar_row_heights.len() == self.playlist.len()
            && !self.playlist.is_empty()
        {
            let visible = ui::sidebar_visible_range(
                self.layout.sidebar,
                self.sidebar_scroll,
                &self.sidebar_row_heights,
                self.scale,
            );
            let first = visible.start.min(self.playlist.len() - 1);
            Some((first, self.sidebar_scroll - ui::sidebar_row_top(&self.sidebar_row_heights, first)))
        } else {
            None
        };
        self.sidebar_row_heights = self
            .playlist
            .iter()
            .map(|item| {
                ui::sidebar_row_height(
                    self.layout.sidebar.w,
                    self.settings.thumb_size,
                    self.settings.show_filename,
                    self.settings.show_file_size,
                    self.thumb_aspects.get(&item.path).copied(),
                    self.scale,
                )
            })
            .collect();
        if let Some((first, offset)) = anchor {
            self.sidebar_scroll = ui::sidebar_row_top(&self.sidebar_row_heights, first) + offset;
        }
        self.sidebar_scroll = ui::clamp_scroll(
            self.layout.sidebar,
            self.sidebar_scroll,
            &self.sidebar_row_heights,
            self.scale,
        );
        self.thumb_window_key = None;
    }

    fn thumbs_should_pause(&self) -> bool {
        self.speed > 1.5 || self.seek_preview.is_some() || self.thumb_hold.is_some()
    }

    fn sync_thumb_pause(&self) {
        if let Some(worker) = &self.thumb_worker {
            // build-new 79: during the post-load hold only, the
            // selected row +/-2 may extract (one at a time)
            // before the first frame; speed/seek pauses stay
            // absolute.
            let exempt: Vec<PathBuf> =
                if self.thumb_hold.is_some() && self.speed <= 1.5
                    && self.seek_preview.is_none() {
                    match self.current_index {
                        Some(idx) => (idx.saturating_sub(2)
                            ..=(idx + 2).min(self.playlist.len().saturating_sub(1)))
                            .filter_map(|i| self.playlist.get(i))
                            .map(|item| item.path.clone())
                            .collect(),
                        None => Vec::new(),
                    }
                } else {
                    Vec::new()
                };
            worker.set_exempt(exempt);
            worker.set_paused(self.thumbs_should_pause());
        }
    }

    /// TIMER_UI: end the post-load hold and retry failures.
    fn poll_thumbs(&mut self) {
        let now = Instant::now();
        if self.thumb_hold.is_some_and(|at| now >= at) {
            self.thumb_hold = None;
            self.sync_thumb_pause();
            // build-new 77: deferred thumbnail request lands
            // here (first frame + 400ms), not on click.
            self.thumb_window_key = None;
            self.request_thumbs();
        }
        if self.thumb_retry_at.is_some_and(|at| now >= at) {
            self.thumb_retry_at = None;
            self.thumb_window_key = None;
            self.request_thumbs();
        }
    }

    /// build-new 61: live cap applies immediately if live.
    fn apply_live_rewind(&self) {
        if self.live_mode {
            self.command(&format!(
                "set demuxer-max-back-bytes {}",
                (self.settings.live_rewind_gb * 1_073_741_824.0) as u64));
        }
    }

    fn apply_cache_secs(&self) {
        let secs = self.settings.cache_secs;
        self.command(&format!("set cache-secs {secs:.0}"));
        self.command(&format!("set demuxer-readahead-secs {secs:.0}"));
        self.command(&format!("set demuxer-hysteresis-secs {:.0}", cache_hysteresis(secs)));
    }

    fn request_thumbs(&mut self) {
        // build-new 52: nothing is extracted while the sidebar
        // is off screen (temporary favorites reveal included).
        if self.live_mode || self.playlist.is_empty() || !self.sidebar_revealed {
            return;
        }
        let visible = ui::sidebar_visible_range(
            self.layout.sidebar,
            self.sidebar_scroll,
            &self.sidebar_row_heights,
            self.scale,
        );
        let key = (visible.start, visible.end, self.playlist.len());
        if self.thumb_window_key == Some(key) {
            return;
        }
        self.thumb_window_key = Some(key);
        if self.thumb_worker.is_none() {
            crate::thumb_cache::set_cap_mb(self.settings.thumb_cache_mb);
            let worker = ThumbWorker::start(
                self.paths.libmpv_dll(),
                self.paths.cache.join("thumbs"),
                self.settings.thumb_disk_cache,
                self.hwnd.0 as isize,
                WM_THUMB_READY,
            );
            worker.set_paused(self.thumbs_should_pause());
            worker.set_throttled(self.speed > 1.0 || self.sidebar_scrolling());
            self.thumb_worker = Some(worker);
            // build-new 79: a fresh worker needs the exempt set
            // too, not just the paused flag.
            self.sync_thumb_pause();
        }
        // Visible rows first, then directional prefetch: most of
        // the margin goes the way the user is scrolling (build-
        // new 7; symmetric prefetch wasted half the HDD seeks
        // behind the scroll). While scrolling the margin also
        // shrinks and workers throttle to one.
        let visible_len = visible.end - visible.start;
        let prefetch = if self.sidebar_scrolling() {
            visible_len.clamp(6, 16)
        } else {
            (visible_len * 2).clamp(12, 32)
        };
        let ahead = prefetch * 3 / 4;
        let behind = prefetch - ahead;
        let down = self.sidebar_scroll_dir >= 0.0;
        let mut order: Vec<usize> = visible.clone().collect();
        for d in 1..=ahead {
            let i = if down {
                visible.end + d - 1
            } else if visible.start >= d {
                visible.start - d
            } else { continue };
            if i < self.playlist.len() { order.push(i); }
        }
        for d in 1..=behind {
            let i = if down {
                if visible.start >= d { visible.start - d } else { continue }
            } else {
                visible.end + d - 1
            };
            if i < self.playlist.len() { order.push(i); }
        }
        // build-new 79: when the playing row is in (or next to)
        // the visible window, extract it first and expand
        // outward, instead of top-to-bottom with the selected
        // row stuck mid-queue. Browsing far from the playing
        // row keeps the directional order above.
        if let Some(cur) = self.current_index.filter(|cur| {
            *cur + 2 >= visible.start && *cur <= visible.end + 2
        }) {
            order.sort_by_key(|&i| (i.abs_diff(cur), i < cur));
        }
        if let Some(worker) = &self.thumb_worker {
            worker.set_throttled(self.speed > 1.0 || self.sidebar_scrolling());
        }
        // Failed files retry after 20/40/80/160/300 s even if
        // the list never scrolls; six failures stop.
        let now = Instant::now();
        let mut retry_at: Option<Instant> = None;
        let mut paths: Vec<PathBuf> = Vec::with_capacity(order.len());
        for i in order {
            let path = &self.playlist[i].path;
            if self.thumbs.contains_key(path) {
                continue;
            }
            if let Some((tries, at)) = self.thumb_failed.get(path) {
                if *tries >= 6 {
                    continue;
                }
                let wait = (20u64 << (*tries).saturating_sub(1).min(4)).min(300);
                let due = *at + std::time::Duration::from_secs(wait);
                if now < due {
                    retry_at = Some(retry_at.map_or(due, |r| r.min(due)));
                    continue;
                }
            }
            paths.push(path.clone());
        }
        self.thumb_retry_at = retry_at;
        if let Some(worker) = &self.thumb_worker {
            worker.prioritize(paths);
        }
    }

    fn drain_thumbs(&mut self) {
        let Some(worker) = &self.thumb_worker else { return };
        let results = worker.drain();
        if results.is_empty() {
            return;
        }
        // Visible paths are protected from eviction below.
        let visible = ui::sidebar_visible_range(
            self.layout.sidebar,
            self.sidebar_scroll,
            &self.sidebar_row_heights,
            self.scale,
        );
        let protected: std::collections::HashSet<PathBuf> = visible
            .map(|i| self.playlist[i].path.clone())
            .collect();
        for (path, image) in results {
            match image {
                Some(img) => {
                    self.thumb_failed.remove(&path);
                    if let Some(old) = self.thumbs.remove(&path) {
                        self.thumb_bytes = self.thumb_bytes.saturating_sub(old.bgra.len());
                        self.thumb_order.retain(|p| p != &path);
                    }
                    if img.height > 0 {
                        self.thumb_aspects
                            .insert(path.clone(), img.width as f32 / img.height as f32);
                    }
                    self.thumb_bytes += img.bgra.len();
                    self.thumb_fade.get_mut().insert(path.clone());
                    self.ensure_spring_tick();
                    unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
                    self.thumbs.insert(path.clone(), std::sync::Arc::new(ThumbPixels {
                        width: img.width,
                        height: img.height,
                        bgra: img.bgra,
                    }));
                    self.thumb_order.push_back(path);
                }
                None => {
                    let entry = self.thumb_failed.entry(path).or_insert((0, Instant::now()));
                    *entry = (entry.0.saturating_add(1), Instant::now());
                }
            }
        }
        // Bounded in-memory cache (~160MB of pixels): evict oldest
        // non-visible entries. Evicted thumbnails can be
        // re-extracted when scrolled back into view (worker dedup
        // only covers queued/in-flight/undrained work).
        const THUMB_CACHE_CAP: usize = 160 * 1024 * 1024;
        while self.thumb_bytes > THUMB_CACHE_CAP {
            let Some(pos) = self
                .thumb_order
                .iter()
                .position(|path| !protected.contains(path))
            else {
                break;
            };
            let old = self.thumb_order.remove(pos).unwrap();
            if let Some(px) = self.thumbs.remove(&old) {
                self.thumb_bytes = self.thumb_bytes.saturating_sub(px.bgra.len());
            }
        }
        // Build-new 7 freeze: while scrolling, aspects/pixels
        // are cached above but row heights, content redraw and
        // set_content_offset are deferred to settle. The old
        // path refreshed heights mid-animation and
        // set_content_offset cleared the DComp scroll animation
        // (micro rollback + stutter). Final aspect layout is
        // unchanged, just applied after the scroll stops.
        if self.sidebar_scrolling() {
            self.sidebar_layout_pending = true;
            if self.sidebar_scroll_settle_at.is_none() {
                self.sidebar_scroll_settle_at =
                    Some(Instant::now() + std::time::Duration::from_millis(crate::tuning::get().beh_thumb_settle_ms as u64));
            }
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
            return;
        }
        self.refresh_sidebar_row_heights();
        self.request_thumbs();
        if self.sidebar_scroll_anim.is_none() {
            self.sidebar_scroll_display = self.sidebar_scroll;
        }
        self.redraw_sidebar_content();
        self.set_content_offset();
        self.redraw_sidebar_frame();
    }


    // ---- favorites / autoscroll / EOF -------------------------------

    fn favorites_items(&self) -> Vec<PlaylistItem> {
        let mut cache = self.favorite_meta.borrow_mut();
        let mut items: Vec<PlaylistItem> = self.favorites.list().iter().map(|path| {
            let (size, modified) = *cache.entry(path.clone()).or_insert_with(|| {
                let meta = std::fs::metadata(path).ok();
                (meta.as_ref().map(|m| m.len()).unwrap_or(0), meta.and_then(|m| m.modified().ok()))
            });
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            PlaylistItem {
                name_lower: name.to_lowercase(),
                name,
                size,
                modified,
                path: path.clone(),
                url: None,
            }
        }).collect();
        ui::sort_items(&mut items, self.settings.sidebar_sort);
        items
    }

    fn toggle_favorite_current(&mut self) {
        self.cancel_row_anim();
        if self.live_mode { return; } // channels cannot be favorited
        let Some(file) = self.current_file.clone() else { return };
        // What the star currently shows decides the intent; then
        // re-read so other instances' changes are not overwritten.
        let now = !self.favorites.contains(&file);
        let store = self.paths.favorites_file(&self.settings.favorites_name);
        match std::fs::read_to_string(&store) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                self.log(&format!("favorites unreadable, not saving: {e}"));
                return;
            }
            _ => self.favorites = FavoritesStore::load(&store),
        }
        if now {
            self.favorites.add(&file);
        } else {
            self.favorites.remove(&file);
        }
        if let Err(e) = self.favorites.save(&self.paths.favorites_file(&self.settings.favorites_name)) {
            self.log(&format!("favorites save failed: {e}"));
        }
        self.log(&format!("favorite {} {} count={}", if now { "add" } else { "remove" },
            file.display(), self.favorites.count()));
        self.start_star_anim(now);
        if self.favorites_mode {
            let old = self.current_index.or(self.gap_index);
            self.playlist = self.favorites_items();
            if self.search_open {
                // build-new 96: refresh the backup, keep the filter.
                self.search_backup = Some(self.playlist.clone());
                let q = self.search_text.trim().to_lowercase();
                self.playlist.retain(|i| i.name_lower.contains(&q));
            }
            self.current_index = self.playlist.iter().position(|i| same_path(&i.path, &file));
            self.gap_index = if self.current_index.is_none() { old } else { None };
            self.refresh_sidebar_row_heights();
            self.thumb_window_key = None;
            self.request_thumbs();
        }
        self.redraw_ui();
    }

    /// Control-bar favorites (build-new 15): always pop the
    /// sidebar out showing favorites, like moving to the
    /// right edge. Switch on (blue): normal reveal. Switch
    /// off (grey): one-shot temporary exception - the switch
    /// state does not change, and once it retracts the right
    /// edge does not trigger it again.
    fn open_favorites_sidebar(&mut self) {
        if !self.favorites_mode {
            self.toggle_favorites_mode();
        }
        if !self.settings.sidebar_visible {
            self.sidebar_temp_reveal = true;
        }
        // build-new 116: opening the sidebar never wakes the
        // suite in eye mode (it hid again on the next move).
        if !self.settings.control_autohide {
            self.show_ui();
        }
        self.sidebar_grace_until =
            Some(Instant::now() + std::time::Duration::from_millis(crate::tuning::get().beh_sidebar_grace_ms as u64));
        self.set_sidebar_revealed(true, "favorites");
        self.request_thumbs();
        self.redraw_ui();
    }

    /// build-new 115: data identity of the active page.
    fn sidebar_page_identity_for(&self, favorites: bool) -> String {
        if favorites {
            format!("fav:{}", self.settings.favorites_name)
        } else if self.live_mode {
            format!("live:{}", self.current_file.as_ref()
                .map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
        } else {
            format!("dir:{}", self.current_file.as_ref()
                .and_then(|f| f.parent())
                .map(|d| d.to_string_lossy().into_owned()).unwrap_or_default())
        }
    }

    /// Refresh the active page's list from its data source.
    /// Same identity keeps the scroll anchor (first visible
    /// path + intra-row offset) across row-height changes;
    /// a new identity centres the current file. This is what
    /// lets each page keep its own scroll position.
    fn refresh_active_sidebar_page(&mut self) {
        self.cancel_row_anim();
        let identity = self.sidebar_page_identity_for(self.favorites_mode);
        let same = self.sidebar_page_initialized
            && identity == self.sidebar_page_identity;
        let anchor = if same {
            let display = self.sidebar_display_scroll();
            self.playlist.iter().enumerate().find_map(|(i, item)| {
                let top = ui::sidebar_row_top(&self.sidebar_row_heights, i);
                let h = self.sidebar_row_heights.get(i).copied().unwrap_or(0.0);
                (top + h > display).then(|| (item.path.clone(), display - top))
            })
        } else { None };
        let old_gap = self.gap_index;
        self.playlist = if self.favorites_mode {
            self.favorites_items()
        } else if self.live_mode {
            // Channel list is the page data; never rescan a folder.
            std::mem::take(&mut self.playlist)
        } else if let Some(file) = &self.current_file.clone() {
            self.playlist_for_file(file)
        } else {
            std::mem::take(&mut self.playlist)
        };
        self.current_index = self.current_file.as_ref()
            .and_then(|f| self.playlist.iter().position(|i| same_path(&i.path, f)));
        self.gap_index = if self.current_index.is_some() {
            None
        } else if same {
            old_gap.filter(|i| *i < self.playlist.len())
        } else { None };
        self.refresh_sidebar_row_heights();
        if let Some((path, offset)) = anchor
            .and_then(|(path, offset)| self.playlist.iter()
                .position(|i| same_path(&i.path, &path)).map(|i| (i, offset)))
        {
            self.sidebar_scroll =
                ui::sidebar_row_top(&self.sidebar_row_heights, path) + offset;
        } else if !same {
            self.sidebar_scroll = 0.0;
            if let Some(idx) = self.current_index {
                self.sidebar_scroll = ui::scroll_to_visible(
                    self.layout.sidebar, 0.0, idx,
                    &self.sidebar_row_heights, self.scale);
            }
        }
        self.sidebar_scroll = ui::clamp_scroll(
            self.layout.sidebar, self.sidebar_scroll,
            &self.sidebar_row_heights, self.scale);
        self.sidebar_scroll_anim = None;
        self.sidebar_scroll_display = self.sidebar_scroll;
        self.sidebar_scroll_base = self.sidebar_scroll;
        self.sidebar_page_identity = identity;
        self.sidebar_page_initialized = true;
        self.thumb_window_key = None;
        self.log(&format!("favorites mode={} count={}",
            self.favorites_mode, self.playlist.len()));
    }

    /// build-new 117: redraw BOTH page headers (title, count,
    /// sort) from their own state. The parked page used to
    /// keep a stale header, so it slid in with the old title
    /// (both pages reading the same folder name). Inactive
    /// header is drawn hover-free with its own mode/count.
    fn refresh_sidebar_headers(&mut self) {
        if self.sidebar_merged_shown && !self.sidebar_settling { return; }
        // Parked favorites page tracks selection/star changes
        // made while the folder page was showing.
        if self.inactive_sidebar_state.favorites_mode {
            self.inactive_sidebar_state.playlist = self.favorites_items();
            self.inactive_sidebar_state.current_index = self.current_file.as_ref()
                .and_then(|f| self.inactive_sidebar_state.playlist.iter()
                    .position(|i| same_path(&i.path, f)));
            self.inactive_sidebar_state.identity =
                self.sidebar_page_identity_for(true);
            self.inactive_sidebar_state.initialized = true;
        }
        let Some(glass) = &self.glass else { return };
        if let Some(panel) = &self.panel_sidebar {
            let snap = self.snapshot();
            glass.draw_sidebar(panel, self.layout.sidebar, &snap);
        }
        if let Some(panel) = &self.inactive_sidebar_page.frame {
            let mut snap = self.snapshot();
            snap.favorites_mode = self.inactive_sidebar_state.favorites_mode;
            snap.playlist = &self.inactive_sidebar_state.playlist;
            snap.current_index = self.inactive_sidebar_state.current_index;
            snap.hover = Hit::None;
            snap.pressed = Hit::None;
            snap.prev_hover = Hit::None;
            snap.hover_t = 0.0;
            snap.prev_t = 0.0;
            glass.draw_sidebar(panel, self.layout.sidebar, &snap);
        }
    }

    /// Swap active <-> inactive page, layers and state whole.
    /// The leaving page is first pinned at its presented
    /// scroll so a parked scroll animation cannot jump it on
    /// return. Backdrop/merged/search never swap.
    fn swap_sidebar_pages(&mut self) {
        self.cancel_row_anim();
        if !self.sidebar_page_initialized {
            self.sidebar_page_identity =
                self.sidebar_page_identity_for(self.favorites_mode);
            self.sidebar_page_initialized = true;
        }
        if self.autoscroll.is_some() {
            self.stop_autoscroll();
        }
        let presented = ui::clamp_scroll(
            self.layout.sidebar, self.sidebar_display_scroll(),
            &self.sidebar_row_heights, self.scale);
        self.sidebar_scroll = presented;
        self.sidebar_scroll_display = presented;
        self.sidebar_scroll_anim = None;
        self.set_content_offset();
        let page = &mut self.inactive_sidebar_page;
        std::mem::swap(&mut self.sidebar_page_root, &mut page.root);
        std::mem::swap(&mut self.panel_sidebar, &mut page.frame);
        std::mem::swap(&mut self.panel_sidebar_content, &mut page.content);
        std::mem::swap(&mut self.panel_scroll_knob, &mut page.knob);
        std::mem::swap(&mut self.native.covers, &mut page.covers);
        std::mem::swap(&mut self.native.rows, &mut page.rows);
        std::mem::swap(&mut self.native.rows_busy, &mut page.rows_busy);
        std::mem::swap(&mut self.panel_highlight, &mut page.highlight);
        std::mem::swap(&mut self.highlight_parts, &mut page.highlight_parts);
        std::mem::swap(&mut self.highlight_geom, &mut page.highlight_geom);
        std::mem::swap(&mut self.highlight_style, &mut page.highlight_style);
        std::mem::swap(&mut self.highlight_hold, &mut page.highlight_hold);
        std::mem::swap(&mut self.highlight, &mut page.highlight_move);
        let st = &mut self.inactive_sidebar_state;
        std::mem::swap(&mut self.favorites_mode, &mut st.favorites_mode);
        std::mem::swap(&mut self.live_mode, &mut st.live_mode);
        std::mem::swap(&mut self.playlist, &mut st.playlist);
        std::mem::swap(&mut self.current_index, &mut st.current_index);
        std::mem::swap(&mut self.gap_index, &mut st.gap_index);
        std::mem::swap(&mut self.sidebar_row_heights, &mut st.row_heights);
        std::mem::swap(&mut self.sidebar_scroll, &mut st.scroll);
        std::mem::swap(&mut self.sidebar_scroll_display, &mut st.scroll_display);
        std::mem::swap(&mut self.sidebar_scroll_base, &mut st.scroll_base);
        std::mem::swap(&mut self.sidebar_scroll_anim, &mut st.scroll_anim);
        std::mem::swap(&mut self.sidebar_layout_pending, &mut st.layout_pending);
        std::mem::swap(&mut self.sidebar_scroll_settle_at, &mut st.scroll_settle_at);
        std::mem::swap(&mut self.sidebar_scroll_dir, &mut st.scroll_dir);
        std::mem::swap(&mut self.sidebar_scroll_grab_offset, &mut st.scroll_grab_offset);
        std::mem::swap(&mut self.thumb_window_key, &mut st.thumb_window_key);
        std::mem::swap(&mut self.sidebar_page_identity, &mut st.identity);
        std::mem::swap(&mut self.sidebar_page_initialized, &mut st.initialized);
        // A parked page may hold a stale scroll animation from
        // before it was parked; land it at its target.
        if self.sidebar_scroll_anim.take().is_some() {
            self.sidebar_scroll_display = self.sidebar_scroll;
        }
        self.refresh_active_sidebar_page();
        // Target page fully redrawn BEFORE it becomes visible
        // (slide start / hard cut): no blank or stale frame.
        self.sync_sidebar_scroll(true);
        self.request_thumbs();
    }

    /// Hard switch to the other page (no slide): swap, pin,
    /// redraw. Used off-screen, during drag, and by load paths
    /// that exit favorites/live.
    fn switch_sidebar_page(&mut self, target: bool) {
        if self.favorites_mode == target {
            self.refresh_active_sidebar_page();
            self.sync_sidebar_scroll(true);
            self.request_thumbs();
            self.redraw_ui();
            return;
        }
        self.stop_sidebar_page_anim(false);
        self.swap_sidebar_pages();
        debug_assert_eq!(self.favorites_mode, target);
        self.pin_sidebar_pages();
        self.redraw_ui();
        self.commit_dcomp("sidebar page hard switch");
    }

    /// Logical favorites/folder flip. Same mode refreshes in
    /// place (folder change); the other mode swaps real pages.
    fn apply_favorites_mode(&mut self, target: bool, visual: bool) {
        if target == self.favorites_mode {
            self.refresh_active_sidebar_page();
            if visual {
                self.sync_sidebar_scroll(true);
                self.request_thumbs();
                self.redraw_ui();
            }
        } else {
            self.switch_sidebar_page(target);
        }
    }

    fn set_visual_visible(visual: &IDCompositionVisual, visible: bool) {
        if let Ok(v3) = visual.cast::<IDCompositionVisual3>() {
            unsafe { let _ = v3.SetVisible(visible); }
        }
    }

    /// Physical (folder, favorites) pose for the Saved slide.
    /// build-new 118: endpoint interpolation with Apple
    /// side-by-side; landed when no slide runs.
    fn sidebar_physical_pose(&self) -> crate::morph::SidebarPose {
        let tune = crate::tuning::get();
        match &self.sidebar_page_anim {
            Some(a) => crate::morph::sidebar_pose_interp(
                a.from_pose, a.to_pose, a.motion.progress(),
                a.enter_favorites, tune.page_old_fade, tune.page_new_start),
            None => crate::morph::sidebar_pose_landed(
                self.layout.sidebar.w, tune.page_travel_frac,
                self.favorites_mode),
        }
    }

    /// (active offset, inactive offset, active opacity,
    /// inactive opacity) mapped from the physical pose.
    fn sidebar_page_pose(&self) -> (f32, f32, f32, f32) {
        let [fx, vx, fop, vop] = self.sidebar_physical_pose();
        if self.favorites_mode {
            (vx, fx, vop, fop)
        } else {
            (fx, vx, fop, vop)
        }
    }

    /// Apply the current pose to both real page roots and
    /// resample both scroll knobs at their presented x (the
    /// knob glass must not carry a glued background).
    fn apply_sidebar_page_pose(&self) {
        let (ax, ix, aop, iop) = self.sidebar_page_pose();
        let log = self.paths.logs.join("app.log");
        if let Some(root) = &self.sidebar_page_root {
            glass::set_visual_offset(root, ax, 0.0, &log);
            glass::set_visual_opacity(root, aop);
            Self::set_visual_visible(root, !self.sidebar_merged_shown);
        }
        if let Some(root) = &self.inactive_sidebar_page.root {
            glass::set_visual_offset(root, ix, 0.0, &log);
            glass::set_visual_opacity(root, iop);
            Self::set_visual_visible(root,
                self.sidebar_page_anim.is_some() && !self.sidebar_merged_shown);
        }
        self.redraw_scroll_knob();
        if self.sidebar_page_anim.is_some() {
            self.redraw_inactive_scroll_knob(ix);
        }
    }

    /// Landed pose: active page at rest, inactive hidden.
    /// No layer swap, no redraw of the backdrop: this pin is
    /// the whole settle, which is why it cannot flash.
    fn pin_sidebar_pages(&self) {
        self.apply_sidebar_page_pose();
    }

    fn redraw_inactive_scroll_knob(&self, page_offset_x: f32) {
        if self.sidebar_merged_shown { return; }
        let Some(glass) = &self.glass else { return };
        let st = &self.inactive_sidebar_state;
        let sb = self.layout.sidebar;
        let rect = ui::sidebar_scrollbar(
            ui::Rect::new(0.0, 0.0, sb.w, sb.h), st.scroll_display,
            &st.row_heights, self.scale)
            .map(|(_, thumb, _)| ui::Rect::new(
                thumb.x - 1.0, thumb.y - 1.0,
                (thumb.w + 2.0).round(), (thumb.h + 2.0).round()));
        let mut slot = self.inactive_sidebar_page.knob.borrow_mut();
        let Some(panel) = slot.as_mut() else { return };
        let Some(rect) = rect else {
            panel.set_visible(false);
            return;
        };
        if let Err(e) = panel.resize(rect) {
            self.log(&format!("inactive scroll knob resize failed: {e}"));
        }
        panel.set_offset(rect.x, rect.y);
        panel.set_visible(true);
        let presented = self.sidebar_presented_rect();
        let snap = self.snapshot();
        glass.draw_scroll_knob(panel, ui::Rect::new(
            presented.x + page_offset_x + rect.x,
            presented.y + rect.y, rect.w, rect.h), &snap);
    }

    /// End the slide now by pinning the logical target page.
    /// With `settle`, also refresh knob/search presentation;
    /// without, the caller (relayout/drag/load) repaints.
    fn stop_sidebar_page_anim(&mut self, settle: bool) {
        if let Some(anim) = self.sidebar_page_anim.take() {
            anim.running.store(false, Ordering::Release);
            self.pin_sidebar_pages();
            if settle {
                self.redraw_scroll_knob();
                self.redraw_search_resting();
            }
            self.commit_dcomp("sidebar page settle");
        }
    }

    fn on_sidebar_page_tick(&mut self) {
        let Some(mut anim) = self.sidebar_page_anim.take() else { return };
        anim.pending.store(false, Ordering::Release);
        let now = Instant::now();
        anim.motion.advance(now.duration_since(anim.last).as_secs_f32());
        anim.last = now;
        let done = anim.motion.settled();
        if done {
            anim.motion.finish();
        }
        self.sidebar_page_anim = Some(anim);
        if done {
            self.stop_sidebar_page_anim(true);
        } else {
            // Real layers, compositor-presented; offsets are
            // driven per vsync here (same route as 114's glass
            // slide) so knob glass resamples in the same commit.
            self.apply_sidebar_page_pose();
            self.commit_dcomp("sidebar page frame");
        }
    }

    // ---- build-new 74: sidebar search --------------------

    fn toggle_search(&mut self) {
        if self.search_open { self.close_search(); } else { self.open_search(); }
    }

    fn open_search(&mut self) {
        self.search_open = true;
        self.search_text.clear();
        self.clear_ime_comp();
        if self.search_backup.is_none() {
            self.search_backup = Some(self.playlist.clone());
        }
        self.animate_search(true);
        self.redraw_ui();
        self.update_search_ime();
        self.ime_suppress_comp_window(self.hwnd);
    }

    fn close_search(&mut self) {
        if !self.search_open { return; }
        self.search_open = false;
        self.search_text.clear();
        self.clear_ime_comp();
        if let Some(backup) = self.search_backup.take() {
            self.playlist = backup;
            self.current_index = self.current_file.as_ref()
                .and_then(|f| self.playlist.iter().position(|i| same_path(&i.path, f)));
            self.refresh_sidebar_row_heights();
            self.thumb_window_key = None;
            self.sync_sidebar_scroll(true);
            self.request_thumbs();
        }
        self.animate_search(false);
        self.redraw_ui();
        // build-new 100: retract was suppressed while search
        // was open; re-evaluate from the last known pointer
        // position so the sidebar does not stay stuck out
        // with the pointer already gone. The (-10000)
        // sentinel means WM_MOUSELEAVE fired (pointer may
        // just be over the candidate window): leave the
        // state and let the next real mouse move decide.
        let (mx, my) = self.last_mouse;
        if mx > -1000 && my > -1000 {
            self.update_sidebar_edge(mx, my);
        }
    }

    /// build-new 74: true liquid neck via the settings-menu
    /// morph host (app_morph::start_search_morph). Fallback
    /// (no backdrop yet): resting capsule shows/hides plain.
    fn animate_search(&mut self, opening: bool) {
        if self.start_search_morph(opening) { return; }
        if opening { self.show_search_resting(); }
        else { self.hide_search_resting(); self.commit_dcomp("search off"); }
    }

    /// Position + draw the resting capsule (below header).
    /// Also the morph content capture target: when content
    /// capture is armed, glass_panel skips and only the
    /// icon/text land in the texture.
    pub(super) fn draw_search_resting_capture(&self, rect: ui::Rect) {
        let sb = self.layout.sidebar;
        let local = ui::Rect::new(rect.x - sb.x, rect.y - sb.y, rect.w, rect.h);
        let mut slot = self.panel_search.borrow_mut();
        if let Some(panel) = slot.as_mut() {
            let _ = panel.resize(local);
            panel.set_offset(local.x, local.y);
            if let Some(glass) = &self.glass {
                glass.draw_search_bar(panel, rect, &self.search_text,
                                      &self.ime_comp, self.ime_comp_cursor,
                                      self.scale, self.settings.glass_opacity);
            }
        }
    }

    pub(super) fn show_search_resting(&self) {
        let rect = ui::sidebar_search_bar(self.layout.sidebar, self.scale);
        self.draw_search_resting_capture(rect);
        if let Some(panel) = self.panel_search.borrow().as_ref() {
            panel.set_visible(true);
        }
        self.commit_dcomp("search resting");
        self.update_search_ime();
    }

    /// Backdrop-tick redraw so the capsule glass tracks the
    /// video like menu/control (same glass_panel formula).
    fn redraw_search_resting(&self) {
        if self.search_open
            && !matches!(&self.morph, Some(m) if m.search) {
            let rect = ui::sidebar_search_bar(self.layout.sidebar, self.scale);
            self.draw_search_resting_capture(rect);
        }
    }

    fn search_char(&mut self, ch: char) {
        if !self.search_open { return; }
        match ch {
            '\u{8}' => { self.search_text.pop(); }
            '\u{1b}' => { self.close_search(); return; }
            c if c.is_control() => return,
            c => {
                if self.search_text.chars().count() < 64 {
                    self.search_text.push(c);
                }
            }
        }
        self.apply_search_filter();
        self.update_search_ime();
    }

    fn apply_search_filter(&mut self) {
        let Some(backup) = self.search_backup.clone() else { return };
        let q = self.search_text.trim().to_lowercase();
        self.playlist = if q.is_empty() {
            backup
        } else {
            backup.into_iter()
                .filter(|i| i.name_lower.contains(&q))
                .collect()
        };
        self.gap_index = None;
        self.current_index = self.current_file.as_ref()
            .and_then(|f| self.playlist.iter().position(|i| same_path(&i.path, f)));
        self.sidebar_scroll = 0.0;
        self.refresh_sidebar_row_heights();
        self.thumb_window_key = None;
        self.cancel_row_anim();
        self.sync_sidebar_scroll(true);
        self.request_thumbs();
        self.redraw_search_resting();
        self.redraw_ui();
    }

    fn toggle_favorites_mode(&mut self) {
        self.close_search();
        let to = !self.favorites_mode;
        // Mid-flight reversal: swap pages back, carry the
        // spring (position + velocity) through reverse().
        // Commits defer until the reversed pose is applied,
        // so no intermediate rest frame is ever presented.
        if matches!(&self.sidebar_page_anim, Some(a) if a.to != to) {
            self.sidebar_settling = true;
            self.redraw_active_page_no_hover();
            self.swap_sidebar_pages();
            self.refresh_sidebar_headers();
            if let Some(a) = self.sidebar_page_anim.as_mut() {
                a.to = to;
                a.motion.reverse_sidebar();
                a.last = Instant::now();
            }
            self.sidebar_settling = false;
            self.apply_sidebar_page_pose();
            self.commit_dcomp("sidebar page reverse");
            return;
        }
        if self.sidebar_page_anim.is_some() {
            return;
        }
        // build-new 117: a residual merged flag with no drag
        // in flight used to hard-cut every Saved switch.
        // Clear it and restore the real layers, then slide.
        if self.sidebar_merged_shown && self.sidebar_drag_base.is_none()
            && !self.sidebar_settling {
            self.log("sidebar page: clearing residual merged state");
            if let Some(panel) = &self.panel_sidebar_merged {
                panel.set_visible(false);
                panel.set_offset(0.0, 0.0);
            }
            self.sidebar_merged_shown = false;
            self.set_sidebar_layers_visible(true);
            self.pin_sidebar_pages();
        }
        // Slide whenever the sidebar itself is revealed (the
        // user just clicked Saved on it); control-bar pop-out
        // toggles before reveal and keeps its reveal motion.
        let roots_ok = self.sidebar_page_root.is_some()
            && self.inactive_sidebar_page.root.is_some();
        let can_slide = self.sidebar_revealed
            && self.sidebar_drag_base.is_none()
            && !self.sidebar_merged_shown
            && roots_ok;
        if !can_slide {
            self.log(&format!(
                "sidebar page hard switch: revealed={} drag={} merged={} roots={}",
                self.sidebar_revealed,
                self.sidebar_drag_base.is_some(),
                self.sidebar_merged_shown, roots_ok));
            self.switch_sidebar_page(to);
            return;
        }
        // Leaving page drops hover/press paint; both headers
        // refresh from their own state before the slide.
        // Commits defer across the swap: swap's scroll sync
        // used to commit the target page at rest before the
        // first pose, presenting an instant switch.
        self.sidebar_settling = true;
        self.redraw_active_page_no_hover();
        self.swap_sidebar_pages();
        self.refresh_sidebar_headers();
        debug_assert_eq!(self.favorites_mode, to);
        let tune = crate::tuning::get();
        let (from_pose, to_pose) = crate::morph::sidebar_pose_endpoints(
            self.layout.sidebar.w, tune.page_travel_frac,
            tune.page_new_start, to);
        let anim = SidebarPageAnim {
            to,
            // build-new 121: Saved duration from the F6
            // tuning slider (default 0.45 s, the 120 feel);
            // read fresh here so a drag applies next switch.
            motion: PageMotion::sidebar(to,
                crate::tuning::get().anim_saved_s),
            from_pose,
            to_pose,
            enter_favorites: to,
            last: Instant::now(),
            running: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicBool::new(false)),
        };
        self.sidebar_page_anim = Some(anim);
        self.sidebar_settling = false;
        // First pose (leaving page at rest, target displaced
        // and transparent) in the first commit after swap.
        self.apply_sidebar_page_pose();
        self.commit_dcomp("sidebar page slide");
        let anim = self.sidebar_page_anim.as_ref().unwrap();
        let (running, pending, hwnd) =
            (anim.running.clone(), anim.pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while running.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pending.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_SIDEBAR_PAGE_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
    }

    /// Leaving page without hover/press paint, so the slide
    /// never shows two hover states at once.
    fn redraw_active_page_no_hover(&self) {
        let Some(glass) = &self.glass else { return };
        let mut snap = self.snapshot();
        snap.hover = Hit::None;
        snap.pressed = Hit::None;
        snap.prev_hover = Hit::None;
        snap.hover_t = 0.0;
        snap.prev_t = 0.0;
        if let Some(panel) = &self.panel_sidebar_content {
            glass.draw_sidebar_content(panel, self.layout.sidebar, &snap,
                self.sidebar_scroll_base, sidebar_overscan(self.scale));
        }
        self.place_highlight(None);
        if let Some(panel) = &self.panel_sidebar {
            glass.draw_sidebar(panel, self.layout.sidebar, &snap);
        }
    }

    fn start_autoscroll(&mut self, x: i32, y: i32) {
        self.cancel_row_anim();
        self.autoscroll = Some(Autoscroll {
            anchor_x: x as f32, anchor_y: y as f32,
            cur_y: y as f32, last: Instant::now(),
            vel: 0.0, pos: self.sidebar_display_scroll(),
            last_frame: Instant::now(),
        });
        unsafe {
            SetCapture(self.hwnd);
            SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None);
        }
        if !self.settings.control_autohide {
            self.show_ui();
        }
        self.redraw_sidebar();
    }

    fn stop_autoscroll(&mut self) {
        if let Some(_auto) = self.autoscroll.take() {
            unsafe { let _ = ReleaseCapture(); }
            // Pin at the PRESENTED position (the 32ms-ahead
            // prediction actually on screen), not auto.pos
            // which lags it and caused a backward jump on stop.
            let presented = self.sidebar_display_scroll();
            self.sidebar_scroll = ui::clamp_scroll(
                self.layout.sidebar, presented, &self.sidebar_row_heights, self.scale);
            self.sidebar_scroll_settle_at =
                Some(Instant::now() + std::time::Duration::from_millis(150));
            self.sync_sidebar_scroll(false);
            self.request_thumbs();
            self.redraw_sidebar();
            unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None); }
        }
    }

    /// Autoscroll tick: smooth velocity (inertia) + integrate
    /// position, then hand presentation to a DComp LINEAR
    /// segment aimed slightly ahead; compositor interpolates
    /// at 240Hz between ticks. No D2D redraw while scrolling
    /// except rebase when leaving the overscan buffer and a
    /// throttled scrollbar-frame refresh (build #23 jank:
    /// 16ms steps + full frame redraw every tick).
    fn tick_autoscroll(&mut self) {
        let (target_v, dt) = {
            let Some(auto) = &mut self.autoscroll else { return };
            let now = Instant::now();
            let dt = now.duration_since(auto.last).as_secs_f32().clamp(0.001, 0.1);
            auto.last = now;
            (ui::autoscroll_velocity(auto.cur_y - auto.anchor_y, self.scale), dt)
        };
        let (pos, vel) = {
            let auto = self.autoscroll.as_mut().unwrap();
            auto.vel = ui::autoscroll_smooth_velocity(auto.vel, target_v, dt);
            auto.pos += auto.vel * dt;
            let clamped = ui::clamp_scroll(
                self.layout.sidebar, auto.pos, &self.sidebar_row_heights, self.scale);
            if (clamped - auto.pos).abs() > 0.01 {
                auto.pos = clamped;
                auto.vel = 0.0;
            }
            (auto.pos, auto.vel)
        };
        self.sidebar_scroll = pos;
        if vel.abs() > 1.0 { self.sidebar_scroll_dir = vel.signum(); }
        self.sidebar_scroll_settle_at =
            Some(Instant::now() + std::time::Duration::from_millis(crate::tuning::get().beh_thumb_settle_ms as u64));
        // Rebase only when the presented window leaves overscan.
        let over = sidebar_overscan(self.scale);
        if (pos - self.sidebar_scroll_base).abs() > over - 60.0 * self.scale {
            self.sidebar_scroll_base = pos + vel * 0.25;
            self.redraw_sidebar_content();
        }
        // Linear segment to the predicted position 32ms ahead,
        // retargeted from current presentation: constant-velocity
        // motion on the compositor, no step at tick boundaries.
        let from = self.sidebar_display_scroll();
        let to = ui::clamp_scroll(
            self.layout.sidebar, pos + vel * 0.032, &self.sidebar_row_heights, self.scale);
        if let Some(panel) = &self.panel_sidebar_content {
            glass::animate_linear(&self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                -(over + (from - self.sidebar_scroll_base)),
                -(over + (to - self.sidebar_scroll_base)),
                32, &self.paths.logs.join("app.log"));
        }
        self.animate_scroll_knob(from, to, 32, true);
        self.sidebar_scroll_anim = Some(AnimState {
            started: Instant::now(), from, to, duration_ms: 32, linear: true });
        self.redraw_scroll_knob();
        // Scrollbar thumb refresh throttled to ~10Hz; rows move
        // on the compositor regardless.
        let frame_due = self.autoscroll.as_ref()
            .map(|a| a.last_frame.elapsed().as_millis() >= 100).unwrap_or(false);
        if frame_due {
            if let Some(auto) = &mut self.autoscroll {
                auto.last_frame = Instant::now();
            }
            self.redraw_sidebar_frame();
            self.request_thumbs();
        }
    }

    /// build-new 65: post a spring tick from &self contexts
    /// (snapshot detection); handler starts the DwmFlush thread.
    fn kick_spring_tick(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_SPRING_TICK, WPARAM(0), LPARAM(0));
        }
    }

    fn ensure_spring_tick(&mut self) {
        if self.spring_tick.is_some() { return; }
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (run, pen, hwnd) = (running.clone(), pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while run.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pen.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_SPRING_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                { break; }
            }
        });
        self.spring_tick = Some((running, pending));
    }

    /// Press spring is still moving. A button held longer
    /// than this is at rest and needs no more frames.
    fn press_springing(&self) -> bool {
        self.pressed_hit != Hit::None
            && matches!(self.pressed_at, Some(at) if at.elapsed().as_secs_f32() < 0.6)
    }

    fn spring_anims_active(&self) -> bool {
        self.magnifier_anim.is_some()
            || matches!(self.icon_state.get(), Some((_, at)) if at.elapsed().as_secs_f32() < 0.45)
            || self.press_springing()
            || matches!(self.released_at, Some(at) if at.elapsed().as_secs_f32() < 0.55)
            || self.favorite_anim.is_some()
            || self.float_zoom.is_some()
            || self.hover_glass_animating()
            || self.glass_slide_active()
    }

    /// build-new 114: sidebar slide / control rise / float
    /// drag move glass over the video. Their offsets are
    /// driven HERE, one DwmFlush frame at a time, and the
    /// glass resamples at that same value in the same
    /// commit (morph/page route). 113 let DComp animate the
    /// offset at 240 Hz while the backdrop redraw rode the
    /// 12 ms capture throttle: two rhythms, visible as the
    /// background refreshing in steps behind the panel.
    /// DComp cannot drive a custom shader uniform, so the
    /// UI thread is the single source of truth for both.
    fn glass_slide_active(&self) -> bool {
        self.sidebar_anim.map(|a| a.active()).unwrap_or(false)
            || self.control_anim.map(|a| a.active()).unwrap_or(false)
            || matches!(self.drag_mode,
                DragMode::FavoriteBtn | DragMode::SettingsBtn)
    }

    /// One vsync of the glass slide: set each moving
    /// panel's offset and redraw its glass sampling at
    /// exactly that offset, then one commit. Landing
    /// values equal the layout rects, so settle is a no-op.
    fn tick_glass_slide(&mut self) {
        let mut moved = false;
        if let Some(a) = self.sidebar_anim.filter(|a| a.active()) {
            let x = a.current();
            if !self.sidebar_merged_shown {
                if let Some(root) = &self.sidebar_root {
                    glass::set_visual_offset(root, x, self.layout.sidebar.y,
                        &self.paths.logs.join("app.log"));
                }
                if let (Some(glass), Some(panel)) =
                    (&self.glass, &self.panel_sidebar_backdrop)
                {
                    let mut r = self.layout.sidebar;
                    r.x = x;
                    glass.draw_sidebar_backdrop(panel, r, &self.snapshot());
                }
                // Knob glass resamples at the same presented x.
                self.redraw_scroll_knob();
                if self.sidebar_page_anim.is_some() {
                    let (_, ix, _, _) = self.sidebar_page_pose();
                    self.redraw_inactive_scroll_knob(ix);
                }
                moved = true;
            }
        }
        if let Some(a) = self.control_anim.filter(|a| a.active()) {
            let y = a.current();
            if let Some(panel) = &self.panel_control {
                panel.set_offset(self.layout.control_bar.x, y);
            }
            if let (Some(glass), Some(panel)) =
                (&self.glass, &self.panel_control)
            {
                let mut r = self.layout.control_bar;
                r.y = y;
                glass.draw_control_bar(panel, r, &self.snapshot());
            }
            moved = true;
        }
        if matches!(self.drag_mode,
            DragMode::FavoriteBtn | DragMode::SettingsBtn)
        {
            // Offset already follows the pointer per move;
            // resample here so the glass never lags a move
            // that landed between backdrop captures.
            self.redraw_float_buttons();
            moved = true;
        }
        if moved {
            self.commit_dcomp("glass slide frame");
        }
    }

    /// One compositor frame of the small spring animations.
    /// Redraws ONLY the surfaces each animation lives on:
    /// control bar (icon/press), sidebar content (thumb/sort/
    /// highlight), sidebar frame (header press), magnifier.
    /// 64 redrew the whole UI per 16 ms tick for highlight,
    /// which hitched file switches.
    fn on_spring_tick(&mut self) {
        if let Some((_, pending)) = &self.spring_tick {
            pending.store(false, Ordering::Release);
        }
        self.ensure_spring_tick();
        let mut control = false;
        let mut content = false;
        let mut frame = false;
        if let Some((at, opening, _)) = self.magnifier_anim {
            if at.elapsed().as_secs_f32() >= 0.80 {
                self.magnifier_anim = None;
                if !opening {
                    self.magnifier_enabled = false;
                    self.magnifier_closing = false;
                    if let Some(panel) = &self.panel_magnifier {
                        panel.set_opacity(0.0);
                        panel.set_visible(false);
                    }
                    self.commit_dcomp("magnifier off");
                    self.restore_cursor();
                } else {
                    self.sync_magnifier(true);
                }
            }
        }
        if matches!(self.icon_state.get(), Some((_, at)) if at.elapsed().as_secs_f32() < 0.45) {
            control = true;
        }
        if self.press_springing()
            || matches!(self.released_at, Some(at) if at.elapsed().as_secs_f32() < 0.55)
        {
            control = true;
            frame = true;
        }
        if self.float_zoom.is_some() {
            self.tick_float_zoom();
        }
        if self.favorite_bubble && self.favorite_anim.is_some() && !self.star_anim_done() {
            self.tick_glass_bubble();
        }
        if self.favorite_anim.is_some() && self.star_anim_done() {
            self.finish_star_anim();
            control = true;
        }
        if self.hover_glass_animating() {
            if let Some(a) = self.hover_glass {
                self.redraw_hover_glass(a.kind);
            }
        }
        if self.glass_slide_active() {
            self.tick_glass_slide();
        }
        if control {
            self.redraw_control();
            self.redraw_window_buttons();
        }
        if content { self.redraw_sidebar_content(); }
        if frame { self.redraw_sidebar_frame(); }
        if !self.spring_anims_active() {
            if let Some((running, _)) = self.spring_tick.take() {
                running.store(false, Ordering::Release);
            }
            // Final settle frame so no surface keeps a mid-spring value.
            // build-new 114: pin slide offsets to their landed
            // values and resample there (tick may stop a frame
            // before the curve fully lands).
            let just_landed = [self.sidebar_anim, self.control_anim]
                .iter().flatten().any(|a| {
                    a.started.elapsed().as_millis()
                        < a.duration_ms as u128 + 100
                });
            if just_landed {
                self.apply_panel_offsets();
                if let (Some(glass), Some(panel)) =
                    (&self.glass, &self.panel_sidebar_backdrop)
                {
                    if !self.sidebar_merged_shown {
                        glass.draw_sidebar_backdrop(
                            panel, self.sidebar_presented_rect(),
                            &self.snapshot());
                    }
                }
                self.redraw_float_buttons();
            }
            self.redraw_control();
            self.redraw_window_buttons();
            self.redraw_sidebar_content();
            self.redraw_sidebar_frame();
        }
    }

    /// 16ms tick: autoscroll integration + star transition.
    fn on_anim_timer(&mut self) {
        let mut active = false;
        // build-new 25: float dust handoff on the 16 ms anim
        // timer, not only the 120 ms TIMER_UI watchdog, so
        // the crossfade starts on time.
        if self.float_dust_until.iter().any(|at| at.is_some()) {
            active = true;
            self.finish_float_dust();
        }
        if self.dust_live.is_some() {
            active = true;
            self.tick_dust_live();
        }
        // build-new 49: pop advances on DwmFlush ticks; the
        // 16 ms timer only lands it if ticks stall (occluded).
        if self.float_pop.iter().flatten().any(|p| p.last.elapsed() > std::time::Duration::from_millis(250)) {
            self.tick_float_pop();
        }
        if self.float_pop.iter().any(|p| p.is_some()) {
            active = true;
        }
        if matches!(&self.dust_host, Some((_, until)) if Instant::now() >= *until) {
            self.unmount_dust_host();
        } else if self.dust_host.is_some() {
            active = true;
        }
        // Popup dust handoff on the same 16 ms cadence as
        // the float buttons (build-new 29).
        for kind in [PopupKind::Menu, PopupKind::Settings, PopupKind::Tuning] {
            if matches!(self.popup_anims[kind.index()],
                Some(a) if a.assembling && Instant::now() >= a.deadline())
            {
                self.finish_popup_assemble(kind);
            }
            // build-new 111: normal entrance landing clears
            // the anim and shows hover at the cursor.
            if matches!(self.popup_anims[kind.index()],
                Some(a) if !a.exiting && !a.assembling
                    && Instant::now() >= a.deadline())
            {
                self.popup_anims[kind.index()] = None;
                if self.popup_open() == Some(kind) {
                    self.refresh_hover_glass_at_cursor(kind);
                }
            }
            if matches!(self.popup_anims[kind.index()],
                Some(a) if a.assembling || !a.exiting)
            {
                active = true;
            }
        }
        self.settle_sidebar_layout();
        if self.sidebar_layout_pending { active = true; }
        if self.autoscroll.is_none() {
            if let Some(anim) = self.sidebar_scroll_anim {
            if anim.started.elapsed() >= std::time::Duration::from_millis(anim.duration_ms as u64) {
                self.sidebar_scroll_display = anim.to;
                self.sidebar_scroll_anim = None;
                self.sync_sidebar_scroll(false);
            } else {
                active = true;
                // Knob and rows move on the compositor; only
                // refresh the knob's glass sample.
                self.redraw_scroll_knob();
            }
            }
        }
        if self.autoscroll.is_some() {
            active = true;
            self.tick_autoscroll();
        }
        if let Some(until) = self.toggle_anim_until {
            if Instant::now() >= until {
                self.toggle_anim_until = None;
            } else {
                active = true;
            }
            // Scroll animation owns the rows; the settle
            // redraw shows the landed toggle state.
            if self.settings_open && self.settings_scroll_anim.is_none() {
                self.redraw_settings();
            }
        }
        // Morph occlusion timeout: DwmFlush ticks can stall
        // while covered; never let a morph outlive its spring
        // by seconds with the popup half-open.
        if self.morph_overdue() {
            self.log("morph: overdue (occluded?), hard dismiss");
            self.hard_dismiss_popups("morph overdue");
        }
        // build-new 117: Saved slide watchdog. Keep the
        // timer alive while it runs; if DwmFlush ticks stall
        // (occluded / post failed), drive the same tick from
        // here instead of freezing or landing instantly.
        if matches!(&self.sidebar_page_anim,
            Some(a) if a.last.elapsed() > std::time::Duration::from_millis(120))
        {
            self.on_sidebar_page_tick();
        }
        if self.sidebar_page_anim.is_some() {
            active = true;
        }
        // Page spring occlusion timeout: DwmFlush ticks can
        // stall while covered; land the page instead of
        // freezing mid-slide with redraws suppressed.
        if matches!(&self.page_anim,
            Some(a) if a.last.elapsed() > std::time::Duration::from_millis(2500))
        {
            self.log("page: overdue (occluded?), landing");
            self.stop_page_anim(true);
        } else if self.page_anim.is_some() {
            active = true;
        }
        // build-new 65: spring animations run on the DwmFlush
        // tick; this 16 ms timer is only the occlusion watchdog
        // (same pattern as float pop / page spring).
        if self.spring_anims_active() {
            active = true;
            self.ensure_spring_tick();
        }
        if let Some((at, opening, _)) = self.magnifier_anim {
            if at.elapsed().as_secs_f32() >= 0.80 {
                self.magnifier_anim = None;
                if !opening {
                    self.magnifier_enabled = false;
                    self.magnifier_closing = false;
                    if let Some(panel) = &self.panel_magnifier {
                        panel.set_opacity(0.0);
                        panel.set_visible(false);
                    }
                    self.commit_dcomp("magnifier off");
                    self.restore_cursor();
                } else {
                    self.sync_magnifier(true);
                }
            } else {
                active = true;
            }
        }
        // (thumb/sort/highlight/icon/press/favorite stepped in
        // on_spring_tick; watchdog cleanup there too via
        // spring_anims_active expiry checks.)
        if !active {
            unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_ANIM); }
        }
    }

    /// keep-open=yes pauses on the last frame and never sends
    /// END_FILE/EOF, so sequential advance polls eof-reached
    /// for a false->true edge (reset on load/seek).
    fn check_eof(&mut self) {
        if self.live_mode { return; }
        if self.mpv.is_none() || self.current_file.is_none() {
            return;
        }
        let eof = self.get_property_flag("eof-reached");
        if !eof {
            self.eof_seen = false;
            return;
        }
        if self.eof_seen {
            return;
        }
        self.eof_seen = true;
        if self.settings.playback_mode != PlaybackMode::Sequential {
            return;
        }
        match self.next_sequential() {
            Some(idx) => {
                self.log(&format!("eof advance {:?} -> {idx}", self.current_index));
                self.play_index(idx);
            }
            None => {
                self.log("eof at last item, stop");
                self.set_property_flag("pause", true);
                self.update_title();
                self.redraw_ui();
            }
        }
    }

    /// Remember the normal window rect (build-new 14).
    /// Fullscreen/maximized/minimized never overwrite it.
    fn capture_window_rect(&mut self) {
        if self.fullscreen {
            return;
        }
        unsafe {
            if IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                return;
            }
            let mut rect = RECT::default();
            if GetWindowRect(self.hwnd, &mut rect).is_ok()
                && rect.right - rect.left >= 320
                && rect.bottom - rect.top >= 240 {
                self.settings.window_x = rect.left;
                self.settings.window_y = rect.top;
                self.settings.window_w = rect.right - rect.left;
                self.settings.window_h = rect.bottom - rect.top;
            }
        }
    }

    fn save_settings(&self) {
        let mut base = self.saved_settings.borrow_mut();
        if self.settings.save_merged(&base, &self.paths.settings_file()).is_ok() {
            *base = self.settings.clone();
        }
    }
}

/// Coalescing flags: at high playback speed mpv can signal far
/// more frames than the display shows. Posting one window
/// message per signal flooded the UI queue with stale work
/// (build #10 stutter); now at most one frame/event message is
/// ever queued, and the handler clears the flag before doing
/// the work so a signal arriving mid-render re-queues.
static FRAME_MSG_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static EVENT_MSG_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

unsafe extern "C" fn on_mpv_frame(ctx: *mut c_void) {
    // Called from mpv's thread: only post a message, never touch D3D here.
    if FRAME_MSG_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let hwnd = HWND(ctx as *mut c_void);
    if PostMessageW(Some(hwnd), WM_MPV_FRAME, WPARAM(0), LPARAM(0)).is_err() {
        FRAME_MSG_PENDING.store(false, std::sync::atomic::Ordering::Release);
    }
}

unsafe extern "C" fn on_mpv_event(ctx: *mut c_void) {
    if EVENT_MSG_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let hwnd = HWND(ctx as *mut c_void);
    if PostMessageW(Some(hwnd), WM_MPV_EVENT, WPARAM(0), LPARAM(0)).is_err() {
        EVENT_MSG_PENDING.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn mouse_pos(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xffff) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
    (x, y)
}

/// Resize-frame thickness (physical px) at the window's DPI.
fn frame_thickness(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let dpi = match GetDpiForWindow(hwnd) { 0 => 96, d => d };
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (
            (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + pad).max(1),
            (GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + pad).max(1),
        )
    }
}

/// Borderless client area: the window keeps WS_OVERLAPPEDWINDOW (Aero
/// snap, shadow, Alt-Tab, taskbar all stay native) but the client
/// rect covers the whole window. When maximized the window rect
/// overhangs the monitor by the frame thickness, so inset by that
/// much: client then equals the work area and never covers the
/// taskbar. Stateless (style + DPI only) because WM_NCCALCSIZE
/// arrives during CreateWindow, before GWLP_USERDATA is set.
fn nc_calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if wparam.0 != 0 {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            if style & WS_MAXIMIZE.0 != 0 {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let (fx, fy) = frame_thickness(hwnd);
                params.rgrc[0].left += fx;
                params.rgrc[0].top += fy;
                params.rgrc[0].right -= fx;
                params.rgrc[0].bottom -= fy;
            }
            // Not maximized: leave rgrc[0] (the window rect) as the
            // client rect — no caption, no frame.
        }
    }
    LRESULT(0)
}

/// Resize edges for the borderless window. Fullscreen (WS_POPUP) and
/// maximized windows have no resize border: everything is client.
fn nc_hit_test(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style & WS_POPUP.0 != 0 || style & WS_MAXIMIZE.0 != 0 {
            return LRESULT(HTCLIENT as isize);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return LRESULT(HTCLIENT as isize);
        }
        let x = (lparam.0 & 0xffff) as i16 as i32 - rect.left;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32 - rect.top;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let (fx, fy) = frame_thickness(hwnd);
        let left = x < fx;
        let right = x >= w - fx;
        let top = y < fy;
        let bottom = y >= h - fy;
        let hit = match (top, bottom, left, right) {
            (true, _, true, _) => HTTOPLEFT,
            (true, _, _, true) => HTTOPRIGHT,
            (_, true, true, _) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (_, _, true, _) => HTLEFT,
            (_, _, _, true) => HTRIGHT,
            (true, _, _, _) => HTTOP,
            (_, true, _, _) => HTBOTTOM,
            _ => HTCLIENT,
        };
        LRESULT(hit as isize)
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Frame messages must work before the App pointer exists.
    match msg {
        WM_NCCALCSIZE => return nc_calc_size(hwnd, wparam, lparam),
        WM_NCHITTEST => return nc_hit_test(hwnd, lparam),
        _ => {}
    }
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;
    // Popup modal gate, above every handler: while a popup is
    // open it owns input via SetCapture, so anything reaching
    // the main window is either non-input (paint/timer/frame)
    // or a capture-loss leak. Input leaks dismiss-or-swallow,
    // never act. Context-menu / NC right-button messages are
    // swallowed always so the system menu can never appear.
    if matches!(msg, WM_CONTEXTMENU | WM_NCRBUTTONDOWN | WM_NCRBUTTONUP
        | WM_NCMBUTTONDOWN | WM_NCMBUTTONUP) {
        return LRESULT(0);
    }
    if let Some(kind) = app.popup_open() {
        if kind == app.name_host && app.name_open {
            // IME composition must reach DefWindowProcW or
            // Chinese text can never commit as WM_CHAR.
            if is_ime_message(msg) {
                return app.handle_ime_message(hwnd, msg, wparam, lparam);
            }
            if matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
                && wparam.0 as u16 == VK_PROCESSKEY.0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            match msg {
                WM_CHAR => {
                    let ch = char::from_u32(wparam.0 as u32).unwrap_or('\0');
                    if !app.ime_echo_swallowed(ch) {
                        app.name_char(ch);
                    }
                    return LRESULT(0);
                }
                // Keys act through WM_CHAR (Enter/Esc/Backspace).
                WM_KEYDOWN => return LRESULT(0),
                _ => {}
            }
        }
        if kind == PopupKind::Settings && msg == WM_MOUSEWHEEL && !app.name_open {
            app.settings_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
            return LRESULT(0);
        }
        if kind == PopupKind::Tuning && msg == WM_MOUSEWHEEL {
            app.tuning_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
            return LRESULT(0);
        }
        if kind == PopupKind::Menu && app.menu_page == 1 && msg == WM_MOUSEWHEEL {
            app.menu_fav_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
            return LRESULT(0);
        }
        // Numeric-edit keys that land on the main window
        // (focus did not move to the popup) are forwarded to
        // the edit instead of being swallowed by the gate.
        if kind == PopupKind::Settings && app.settings_edit.is_some() {
            match msg {
                WM_CHAR => {
                    let ch = char::from_u32(wparam.0 as u32).unwrap_or('\0');
                    app.settings_edit_char(ch);
                    return LRESULT(0);
                }
                WM_KEYDOWN if app.settings_edit_key(wparam.0 as u16) => {
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        match msg {
            WM_CLOSE => {
                // build-new 17: close must never be swallowed by
                // the modal gate; dismiss popup, then fall through
                // to DefWindowProc which destroys the window.
                app.close_popup_without_dust(kind);
            }
            WM_PAINT | WM_MPV_FRAME | WM_MPV_EVENT | WM_TIMER
            | WM_SIZE | WM_DPICHANGED | WM_DISPLAYCHANGE
            | WM_THUMB_READY | WM_DESTROY | WM_GETMINMAXINFO
            | app_morph::WM_MORPH_TICK | WM_PAGE_TICK | WM_FLOAT_TICK | WM_SIDEBAR_TICK | WM_SIDEBAR_PAGE_TICK | WM_SPRING_TICK | WM_SETTINGS_SCROLL_TICK => {}
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_NCLBUTTONDOWN
            | WM_NCLBUTTONDBLCLK => {
                // Click outside the popup (capture lost): exit
                // popup only — no pause, no resize, no drag.
                app.swallow_left_up = true;
                app.close_popup(kind);
                return LRESULT(0);
            }
            WM_LBUTTONUP | WM_NCLBUTTONUP => {
                app.swallow_left_up = false;
                return LRESULT(0);
            }
            WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0
                || (wparam.0 as u16 == VK_TAB.0
                    && kind == PopupKind::Stats
                    && (lparam.0 >> 30) & 1 == 0)
                || (wparam.0 as u16 == VK_F6.0
                    && kind == PopupKind::Tuning
                    && (lparam.0 >> 30) & 1 == 0) => {
                app.close_popup(kind);
                return LRESULT(0);
            }
            WM_SYSKEYDOWN if wparam.0 as u16 == VK_S.0 => {
                if (lparam.0 >> 30) & 1 == 0 {
                    app.toggle_amf_hotkey();
                }
                return LRESULT(0);
            }
            WM_KEYUP | WM_SYSKEYUP => {
                // Never swallow key-up: a right-arrow released
                // while a popup owns focus must still end
                // hold-speed (stuck-fast-forward bug).
                app.on_key_up(wparam.0 as u16);
                return LRESULT(0);
            }
            WM_CAPTURECHANGED | WM_KILLFOCUS => {
                // build-new 50: was swallowed bare, leaving
                // drag_mode armed (gear stuck to pointer).
                app.cancel_pointer_drag("popup gate capture/focus lost", CaptureOwner::Main);
                return LRESULT(0);
            }
            WM_DROPFILES => {
                // Ignored while modal, but the handle must be freed.
                DragFinish(HDROP(wparam.0 as *mut c_void));
                return LRESULT(0);
            }
            WM_ACTIVATEAPP if wparam.0 == 0 => {
                // App deactivated (Alt-Tab/taskbar): popup must
                // not linger (was swallowed here, leaving a
                // TOPMOST ghost over other apps + frozen input).
                app.hard_dismiss_popups("popup gate deactivate");
                app.on_focus_lost();
                return LRESULT(0);
            }
            WM_ACTIVATE if (wparam.0 & 0xffff) == WA_INACTIVE as usize => {
                // Activating our own popup (settings edit focus
                // force) deactivates the main window; that is
                // not a dismissal. lparam = window being
                // activated.
                let activating = HWND(lparam.0 as *mut c_void);
                if app.popup_ref(kind).map(|p| p.hwnd) != Some(activating) {
                    app.close_popup_without_dust(kind);
                }
                return LRESULT(0);
            }
            _ => return LRESULT(0),
        }
    }
    match msg {
        WM_DESTROY => {
            app.capture_window_rect();
            app.save_settings();
            drop(Box::from_raw(app_ptr));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == 1 {
                // SIZE_MINIMIZED: no compositor ticks follow.
                app.hard_dismiss_popups("minimized");
                app.on_focus_lost();
            }
            let width = (lparam.0 & 0xffff) as u32;
            let height = ((lparam.0 >> 16) & 0xffff) as u32;
            app.resize(width, height);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xffff) as u32;
            if dpi > 0 {
                app.dpi_scale = (dpi as f32 / 96.0).clamp(0.5, 4.0);
            }
            // Adopt the system-suggested rect (fires WM_SIZE, which
            // relayouts at the new scale), then relayout once more in
            // case the pixel size did not change.
            let rect = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd, None, rect.left, rect.top,
                rect.right - rect.left, rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            app.relayout();
            app.render_frame_forced();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            info.ptMinTrackSize.x = (640.0 * app.scale).round() as i32;
            info.ptMinTrackSize.y = (360.0 * app.scale).round() as i32;
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1), // build-new 82: DComp owns pixels
        WM_PAINT | WM_MPV_FRAME => {
            if msg == WM_MPV_FRAME {
                // Clear before rendering: a frame signalled during
                // the render must queue a fresh message.
                FRAME_MSG_PENDING.store(false, std::sync::atomic::Ordering::Release);
            }
            app.render_frame();
            if msg == WM_PAINT {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        app_morph::WM_MORPH_TICK => {
            app.on_morph_tick();
            LRESULT(0)
        }
        WM_SETTINGS_SCROLL_TICK => {
            app.on_settings_scroll_tick();
            app.on_tuning_scroll_tick();
            LRESULT(0)
        }
        WM_PAGE_TICK => {
            app.on_page_tick();
            LRESULT(0)
        }
        WM_FLOAT_TICK => {
            app.on_float_tick();
            LRESULT(0)
        }
        WM_SIDEBAR_TICK => {
            app.on_sidebar_tick();
            LRESULT(0)
        }
        WM_SIDEBAR_PAGE_TICK => {
            app.on_sidebar_page_tick();
            LRESULT(0)
        }
        WM_SPRING_TICK => {
            app.on_spring_tick();
            LRESULT(0)
        }
        WM_MPV_EVENT => {
            EVENT_MSG_PENDING.store(false, std::sync::atomic::Ordering::Release);
            app.drain_events();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            app.refresh_display_fps();
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            // Dragged to another monitor: its refresh rate may differ.
            app.refresh_display_fps();
            LRESULT(0)
        }
        WM_THUMB_READY => {
            app.drain_thumbs();
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            app.on_focus_lost();
            LRESULT(0)
        }
        WM_ACTIVATEAPP => {
            app.log(&format!("app active={}", wparam.0 != 0));
            if wparam.0 == 0 {
                app.hard_dismiss_popups("activateapp inactive");
                app.on_focus_lost();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            app.on_timer(wparam.0);
            LRESULT(0)
        }
        WM_DROPFILES => {
            // Modal popup: dropping a file does nothing. Still
            // DragFinish via on_drop_files' cleanup path is
            // skipped, so finish the drop here to free it.
            if ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::DropFiles) {
                app.on_drop_files(HDROP(wparam.0 as *mut c_void));
            } else {
                DragFinish(HDROP(wparam.0 as *mut c_void));
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // Pointer gone: clear last_mouse so the hover
            // exemption (build-new 6) cannot keep re-arming
            // the hide timer from a stale panel position.
            app.last_mouse = (-10000, -10000);
            if let Some(panel) = &app.panel_magnifier {
                panel.set_visible(false);
            }
            app.set_sidebar_revealed(false, "mouse leave");
            app.set_window_revealed(false, "mouse leave");
            app.set_float_revealed(0, false);
            app.set_float_revealed(1, false);
            // build-new 22: eye-mode suite is position-driven;
            // pointer gone hides it. Cursor returns for other
            // apps. Eye off keeps seconds behaviour.
            if app.settings.control_autohide {
                app.hide_ui();
                unsafe { let _ = KillTimer(Some(hwnd), TIMER_CURSOR_HIDE); }
                app.restore_cursor();
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // Keep the cursor hidden while the UI is auto-hidden;
            // the next mouse move wakes UI + cursor together.
            if app.cursor_hidden {
                SetCursor(None);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCMOUSEMOVE => {
            // Windowed mode: pointer slammed to the right edge
            // lands in the HTRIGHT resize border, where no
            // WM_MOUSEMOVE arrives (build #26 trigger failure).
            // Convert screen->client and run edge reveal only.
            let mut pt = windows::Win32::Foundation::POINT {
                x: (lparam.0 & 0xffff) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
            };
            if ScreenToClient(hwnd, &mut pt).as_bool() {
                app.last_mouse = (pt.x, pt.y);
                // build-new 22: NC moves are real pointer moves
                // for position mode — bottom border wakes,
                // top/left/right borders outside every keep
                // surface hide, corner apron keeps. Coordinates
                // may be negative or past the client size.
                if app.settings.control_autohide {
                    app.restore_cursor();
                }
                app.update_sidebar_edge(pt.x, pt.y);
                app.update_window_edge(pt.x, pt.y);
                app.update_eye_suite(pt.x, pt.y);
                app.arm_cursor_hide_timer(pt.x, pt.y);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            // Always allowed; on_mouse_move itself restricts
            // itself to menu hover while the menu is open.
            debug_assert!(ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::MouseMove));
            let (x, y) = mouse_pos(lparam);
            app.on_mouse_move(x, y, wparam.0 & 0x0001 != 0);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // build-new 56: a fresh press supersedes any stale
            // swallow flag whose matching up landed outside the
            // main window (it must not eat this click's up).
            app.swallow_left_up = false;
            if app.autoscroll.is_some() {
                app.stop_autoscroll();
                app.swallow_left_up = true;
                return LRESULT(0);
            }
            // The modal exit / item activation path.
            debug_assert!(ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::LeftDown));
            let (x, y) = mouse_pos(lparam);
            app.on_left_down(x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            debug_assert!(ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::LeftUp));
            let (x, y) = mouse_pos(lparam);
            if app.swallow_left_up {
                app.swallow_left_up = false;
            } else if !app.on_ui_button_up(x, y) {
                app.on_button_up(Button::Left, x, y);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // Capture stolen (Alt-Tab, system UI): drop any
            // half-finished press/drag so it cannot swallow the
            // next click. Our own ReleaseCapture also lands here;
            // by then the state is already cleared.
            app.cancel_pointer_drag("capture changed", CaptureOwner::Main);
            if app.autoscroll.is_some() && GetCapture() != hwnd {
                app.autoscroll = None;
                app.redraw_sidebar();
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            if app.autoscroll.is_some() {
                app.stop_autoscroll();
                return LRESULT(0);
            }
            // Modal popup: right button is dead while it is open
            // (no move, no close — only left tap outside / Esc).
            if ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::RightDown) {
                let (x, y) = mouse_pos(lparam);
                app.on_button_down(Button::Right, x, y, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::RightUp) {
                let (x, y) = mouse_pos(lparam);
                app.on_button_up(Button::Right, x, y);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            if ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::MiddleDown) {
                let (x, y) = mouse_pos(lparam);
                if app.autoscroll.is_some() {
                    app.stop_autoscroll();
                } else if app.favorite_on_screen()
                    && app.layout.favorite_btn.contains(x as f32, y as f32) {
                    // Star may sit over the sidebar; pin wins
                    // over autoscroll (build-new 83).
                    app.on_button_down(Button::Middle, x, y, false);
                } else if app.sidebar_on_screen()
                    && app.layout.sidebar.contains(x as f32, y as f32) {
                    app.start_autoscroll(x, y);
                } else {
                    app.on_button_down(Button::Middle, x, y, false);
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::MiddleUp) {
                let (x, y) = mouse_pos(lparam);
                app.on_button_up(Button::Middle, x, y);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if !ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::Wheel) {
                return LRESULT(0);
            }
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
            // Wheel coordinates are screen-space; convert to client.
            let mut pt = windows::Win32::Foundation::POINT {
                x: (lparam.0 & 0xffff) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            app.on_wheel(pt.x, pt.y, delta);
            LRESULT(0)
        }
        WM_SYSKEYDOWN if wparam.0 as u16 == VK_S.0 => {
            if (lparam.0 >> 30) & 1 == 0 {
                app.toggle_amf_hotkey();
            }
            LRESULT(0)
        }
        // No system beep for the Alt+S character.
        WM_SYSCHAR if matches!(wparam.0 as u32, 0x53 | 0x73) => LRESULT(0),
        m if app.search_open && is_ime_message(m) => {
            app.handle_ime_message(hwnd, msg, wparam, lparam)
        }
        WM_CHAR if app.search_open => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !app.ime_echo_swallowed(ch) {
                    app.search_char(ch);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if app.search_open && wparam.0 as u16 == VK_PROCESSKEY.0 => {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            // Ignore key auto-repeat for toggles (space/F/M/O), allow it
            // for seek/volume so holding the key keeps stepping.
            let repeat = (lparam.0 >> 30) & 1 == 1;
            let vk = wparam.0 as u16;
            // Modal popup: only Esc reaches on_key.
            let modal_input = if vk == VK_ESCAPE.0 {
                ui::ModalInput::KeyEscape
            } else {
                ui::ModalInput::KeyOther
            };
            if !ui::menu_modal_allows(app.popup_open().is_some(), modal_input) {
                return LRESULT(0);
            }
            // VK_RIGHT repeat is ignored: hold detection is timer-based.
            let toggle_key = matches!(vk, v if v == VK_SPACE.0 || v == VK_K.0 || v == VK_F.0 || v == VK_F5.0 || v == VK_M.0 || v == VK_O.0 || v == VK_TAB.0 || v == VK_L.0 || v == VK_S.0 || v == VK_F6.0 || v == VK_RIGHT.0 || v == VK_ESCAPE.0);
            if vk == VK_RIGHT.0 && repeat && app.right_key.is_none() {
                // Suspicious: auto-repeat arriving with no hold
                // active (queued repeats after key-up). Filtered
                // below; logged to prove/disprove re-engage.
                app.log("right-arrow repeat keydown with no active hold (filtered)");
            }
            if !(repeat && toggle_key) {
                app.on_key(vk);
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP if app.search_open && wparam.0 as u16 == VK_PROCESSKEY.0 => {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            // Allowed even with a popup open so hold-speed can
            // never stick; on_key_up only restores speed/seeks
            // for a right-arrow press that started before.
            debug_assert!(ui::menu_modal_allows(app.popup_open().is_some(), ui::ModalInput::KeyUp));
            app.on_key_up(wparam.0 as u16);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Window proc shared by the three modal popups (menu /
/// settings / stats), dispatched by HWND. With SetCapture
/// held, EVERY mouse message in the system routes here while
/// a popup is open: inside a control = execute on press
/// (apple-design: respond on pointer-down), on padding =
/// swallow, anywhere else = dismiss only (the matching
/// button-up is swallowed by the main window so it cannot
/// pause/activate underneath). Keyboard focus is on the
/// popup: Esc closes, the popup's own toggle key (S/F5)
/// closes, all other keys die. Capture/focus loss to a
/// third party closes synchronously; our own close clears
/// the logical state first, so stale messages never act.
unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM,
) -> LRESULT {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;
    // Which popup is this, and is it the open one?
    let kind = [PopupKind::Menu, PopupKind::Settings, PopupKind::Stats, PopupKind::Tuning]
        .into_iter()
        .find(|k| app.popup_ref(*k).map(|p| p.hwnd) == Some(hwnd));
    let Some(kind) = kind else {
        return LRESULT(0);
    };
    if app.popup_open() != Some(kind) {
        // Stale message after close: never act on a hidden
        // popup, but capture/focus loss still clears any
        // armed drag (build-new 50 gear-stick fix).
        if matches!(msg, WM_CAPTURECHANGED | WM_KILLFOCUS) {
            app.cancel_pointer_drag("stale popup capture/focus lost", CaptureOwner::Popup(kind));
        }
        return LRESULT(0);
    }
    // Dust assemble in flight: panel invisible, input captured
    // but nothing inside may act. Esc / toggle key / outside
    // click / capture-focus loss still dismiss (clean cancel);
    // everything else is swallowed until the panel lands.
    if app.popup_assembling(kind) {
        let dismiss = match msg {
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                vk == VK_ESCAPE.0
                    || (kind == PopupKind::Settings && vk == VK_S.0)
                    || (kind == PopupKind::Tuning && vk == VK_F6.0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = mouse_pos(lparam);
                let r = app.popup_rect(kind);
                let close = ui::settings_close_rect(ui::Rect::new(0.0, 0.0, r.w, r.h), app.scale);
                !(x >= 0 && y >= 0 && (x as f32) < r.w && (y as f32) < r.h)
                    || (matches!(kind, PopupKind::Settings | PopupKind::Tuning)
                        && close.contains(x as f32, y as f32))
            }
            WM_CAPTURECHANGED | WM_KILLFOCUS | WM_ACTIVATEAPP => true,
            _ => false,
        };
        if !dismiss {
            return LRESULT(0);
        }
    }
    if msg == WM_SYSKEYDOWN && wparam.0 as u16 == VK_S.0 {
        if (lparam.0 >> 30) & 1 == 0 {
            app.toggle_amf_hotkey();
        }
        return LRESULT(0);
    }
    let rect = app.popup_rect(kind);
    let local = ui::Rect::new(0.0, 0.0, rect.w, rect.h);
    if kind == PopupKind::Tuning && msg == WM_MOUSEWHEEL {
        app.tuning_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
        return LRESULT(0);
    }
    if kind == PopupKind::Menu && app.menu_page == 1 && msg == WM_MOUSEWHEEL {
        app.menu_fav_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
        return LRESULT(0);
    }
    if kind == PopupKind::Settings || (kind == PopupKind::Menu && app.name_open) {
        if kind == PopupKind::Settings && msg == WM_MOUSEWHEEL && !app.name_open {
            app.settings_wheel(((wparam.0 >> 16) & 0xffff) as i16 as i32);
            return LRESULT(0);
        }
        // While naming, the input owns keys and clicks.
        if app.name_open {
            if is_ime_message(msg) {
                return app.handle_ime_message(hwnd, msg, wparam, lparam);
            }
            if matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
                && wparam.0 as u16 == VK_PROCESSKEY.0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            match msg {
                WM_CHAR => {
                    let ch = char::from_u32(wparam.0 as u32).unwrap_or('\0');
                    if !app.ime_echo_swallowed(ch) {
                        app.name_char(ch);
                    }
                    return LRESULT(0);
                }
                WM_KEYDOWN | WM_MBUTTONDOWN => return LRESULT(0),
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let (x, y) = mouse_pos(lparam);
                    if local.contains(x as f32, y as f32) {
                        app.swallow_left_up = false;
                        app.name_click(local, x as f32, y as f32);
                        return LRESULT(0);
                    }
                }
                _ => {}
            }
        }
    }
    match msg {
        // Clicking the popup must activate it and take keyboard
        // focus (was swallowed: focus stayed on the main
        // window and its modal gate ate typed digits).
        WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = mouse_pos(lparam);
            // build-new 50: slider drag whose button-up was
            // swallowed ends on the next move.
            // build-new 53: wparam carries the button state at
            // message time; the async state ran ahead of queued
            // moves whenever redraws lagged.
            if app.slider_drag.is_some() && wparam.0 & 0x0001 == 0 {
                app.finish_slider_drag();
                return LRESULT(0);
            }
            if app.tuning_drag.is_some() && wparam.0 & 0x0001 == 0 {
                app.finish_tuning_drag();
                return LRESULT(0);
            }
            if let (PopupKind::Tuning, Some(row)) = (kind, app.tuning_drag) {
                // A real drag is not half of a double-click.
                if let Some((_, _, cx, cy)) = app.tuning_last_click {
                    if (x - cx).abs() > 8 || (y - cy).abs() > 8 {
                        app.tuning_last_click = None;
                    }
                }
                app.set_tuning_slider(row, local, x as f32);
                return LRESULT(0);
            }
            if let (PopupKind::Settings, Some(row)) = (kind, app.slider_drag) {
                // 1:1 slider tracking, instant effect on all glass.
                app.set_slider(row, local, x as f32);
                app.redraw_settings();
                app.redraw_ui();
                return LRESULT(0);
            }
            let hit = match kind {
                PopupKind::Menu if app.menu_page == 1 => {
                    match app.menu_folders_route(local, x as f32, y as f32) {
                        ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                        ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                        _ => Hit::None,
                    }
                }
                PopupKind::Menu => match ui::menu_item_at(local, x as f32, y as f32, app.scale) {
                    Some(i) => Hit::MenuItem(i),
                    None => Hit::None,
                },
                PopupKind::Settings => {
                    match app.settings_route(local, x as f32, y as f32) {
                        ui::ClickRoute::Settings(Some(r)) => Hit::SettingsRow(r),
                        ui::ClickRoute::SettingsClose => Hit::SettingsClose,
                        _ => Hit::None,
                    }
                }
                PopupKind::Stats => Hit::None,
                PopupKind::Tuning => {
                    let close = ui::settings_close_rect(local, app.scale);
                    if close.contains(x as f32, y as f32) {
                        Hit::TuningClose
                    } else {
                        match app.tuning_row_at(local, x as f32, y as f32) {
                            Some(r) => Hit::TuningRow(r),
                            None => Hit::None,
                        }
                    }
                }
            };
            if hit != app.hover {
                app.hover = hit;
                match kind {
                    PopupKind::Menu => {
                        // build-new 108: hover layer only; row
                        // text colours refresh in content.
                        app.set_hover_glass(PopupKind::Menu, match hit {
                            Hit::MenuItem(i) | Hit::SettingsRow(i) => Some(i),
                            _ => None,
                        });
                    }
                    PopupKind::Settings => {
                        app.set_hover_glass(PopupKind::Settings, match hit {
                            Hit::SettingsRow(i) => Some(i),
                            _ => None,
                        });
                        if app.settings_scroll_anim.is_none() {
                            app.redraw_settings_content_only();
                        }
                    }
                    PopupKind::Stats => {}
                    PopupKind::Tuning => {
                        // build-new 109: shared hover-glass layer
                        // like menu/settings; content only
                        // repaints when the reset pill hover
                        // state flips.
                        let prev = app.tuning_hover;
                        app.tuning_hover = match hit {
                            Hit::TuningRow(r) => Some(r),
                            _ => None,
                        };
                        app.set_hover_glass(PopupKind::Tuning, app.tuning_hover);
                        let reset = crate::tuning::PANEL.len();
                        if (prev == Some(reset)) != (app.tuning_hover == Some(reset))
                            && app.tuning_scroll_anim.is_none() {
                            app.redraw_tuning_content_only();
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            app.swallow_left_up = false;
            let (x, y) = mouse_pos(lparam);
            if !local.contains(x as f32, y as f32) {
                // Outside: dismiss only.
                app.swallow_left_up = true;
                match kind {
                    PopupKind::Settings => app.set_settings_open(false, "click outside"),
                    PopupKind::Stats => app.set_stats_open(false, "click outside"),
                    PopupKind::Menu => app.close_menu(),
                    PopupKind::Tuning => app.set_tuning_open(false, "click outside"),
                }
                return LRESULT(0);
            }
            match kind {
                PopupKind::Menu if app.menu_page == 1 => {
                    match app.menu_folders_route(local, x as f32, y as f32) {
                        ui::ClickRoute::SettingsClose => app.close_menu(),
                        ui::ClickRoute::Settings(Some(row)) => {
                            app.log(&format!("menu folders click row={row} via=popup"));
                            app.folders_click(row);
                        }
                        _ => {}
                    }
                }
                PopupKind::Menu => {
                    if let Some(i) = ui::menu_item_at(local, x as f32, y as f32, app.scale) {
                        app.log(&format!("menu click item={i} via=popup"));
                        app.menu_activate(i);
                    }
                    // Padding: swallow, stay open.
                }
                PopupKind::Settings => {
                    if app.settings_edit.is_some() { app.commit_settings_edit(); }
                    match app.settings_route(local, x as f32, y as f32) {
                        ui::ClickRoute::SettingsClose => {
                            app.log("settings click close via=popup");
                            app.set_settings_open(false, "close button");
                        }
                        ui::ClickRoute::Settings(Some(row))
                            if app.settings_page == 1
                                && row == ui::GLASS_ANIM_MODE_ROW => {
                            app.stop_page_anim(true);
                            if let Some(mode) =
                                ui::anim_mode_segment_at(app.settings_view(local), x as f32, y as f32, app.scale)
                            {
                                app.set_popup_anim_mode(mode);
                            }
                        }
                        ui::ClickRoute::Settings(Some(row))
                            if (app.settings_page == 1 && ui::is_enabled_slider_row(row))
                                || (app.settings_page == 2 && ui::is_media_slider_row(row)) => {
                            app.stop_page_anim(true);
                            app.slider_drag = Some(row);
                            app.set_slider(row, local, x as f32);
                            app.redraw_settings();
                            app.redraw_ui();
                        }
                        ui::ClickRoute::Settings(Some(row)) => {
                            // Press-to-activate + immediate redraw:
                            // the new value is visible in place.
                            app.log(&format!(
                                "settings click x={x} y={y} row={row} rect=({:.0},{:.0},{:.0}x{:.0}) scale={:.2}",
                                rect.x, rect.y, rect.w, rect.h, app.scale));
                            app.settings_click(row);
                            app.log(&format!(
                                "settings action row={row} via=popup                                  hold_speed={:.2} seek={:.0}s amf_frc={} sort={}                                  thumb={:?} filename={} size={} mode={}",
                                app.settings.hold_speed,
                                app.settings.click_seek_seconds,
                                app.settings.amf_frc_enabled,
                                ui::sort_label(app.settings.sidebar_sort),
                                app.settings.thumb_size,
                                app.settings.show_filename,
                                app.settings.show_file_size,
                                app.settings.playback_mode.label(),
                            ));
                            app.redraw_settings();
                        }
                        // Header/footer/padding: swallow, stay open.
                        _ => {}
                    }
                }
                PopupKind::Tuning => {
                    let close = ui::settings_close_rect(local, app.scale);
                    if close.contains(x as f32, y as f32) {
                        app.log("tuning click close via=popup");
                        app.set_tuning_open(false, "close button");
                    } else if let Some(row) = app.tuning_row_at(local, x as f32, y as f32) {
                        if row == crate::tuning::PANEL.len() {
                            app.tuning_last_click = None;
                            app.tuning_reset();
                        } else if app.tuning_double_click(row, x, y) {
                            // Second press: reset this one only,
                            // no drag starts, so the value the
                            // first press set is replaced by the
                            // default and persisted once.
                            app.tuning_last_click = None;
                            app.tuning_drag = None;
                            app.tuning_reset_one(row);
                        } else {
                            app.tuning_last_click =
                                Some((row, Instant::now(), x, y));
                            app.tuning_drag = Some(row);
                            app.set_tuning_slider(row, local, x as f32);
                        }
                    }
                    // Header/padding: swallow, stay open.
                }
                // Stats is read-only: inside clicks swallow.
                PopupKind::Stats => {}
            }
            LRESULT(0)
        }

        WM_MBUTTONDOWN if kind == PopupKind::Settings => {
            let (x, y) = mouse_pos(lparam);
            if let ui::ClickRoute::Settings(Some(row)) =
                app.settings_route(local, x as f32, y as f32) {
                app.stop_page_anim(true);
                app.begin_settings_edit(row);
            }
            LRESULT(0)
        }
        WM_CHAR if kind == PopupKind::Settings && app.settings_edit.is_some() => {
            let ch = char::from_u32(wparam.0 as u32).unwrap_or('\0');
            app.settings_edit_char(ch);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            app.finish_slider_drag();
            app.finish_tuning_drag();
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let repeat = (lparam.0 >> 30) & 1 == 1;
            if kind == PopupKind::Settings && app.settings_edit_key(vk) {
                return LRESULT(0);
            }
            if vk == VK_ESCAPE.0 {
                match kind {
                    PopupKind::Settings => app.set_settings_open(false, "esc"),
                    PopupKind::Stats => app.set_stats_open(false, "esc"),
                    PopupKind::Menu if app.menu_page == 1 => {
                        app.goto_menu_page(0, -1.0)
                    }
                    PopupKind::Menu => app.close_menu(),
                    PopupKind::Tuning => app.set_tuning_open(false, "esc"),
                }
            } else if !repeat && kind == PopupKind::Tuning && vk == VK_F6.0 {
                app.set_tuning_open(false, "toggle key");
            } else if !repeat && kind == PopupKind::Settings && vk == VK_S.0 {
                app.set_settings_open(false, "toggle key");
            } else if !repeat && kind == PopupKind::Stats && vk == VK_TAB.0 {
                app.set_stats_open(false, "toggle key");
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            // Focus is on the popup, so key-up lands here:
            // still end hold-speed, never swallow it.
            app.on_key_up(wparam.0 as u16);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // Capture stolen (Alt-Tab/UAC/system UI): close
            // rather than linger non-modal. Our own close path
            // clears the logical state first, so this only
            // fires on external loss.
            if GetCapture() != hwnd {
                app.cancel_pointer_drag("popup capture changed", CaptureOwner::Popup(kind));
                app.close_popup_without_dust(kind);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            app.cancel_pointer_drag("popup kill focus", CaptureOwner::Popup(kind));
            app.close_popup_without_dust(kind);
            LRESULT(0)
        }
        WM_ACTIVATEAPP => {
            if wparam.0 == 0 {
                app.close_popup_without_dust(kind);
            }
            LRESULT(0)
        }
        // Everything else (right/middle/wheel/keys/context
        // menu/NC messages) is dead while a popup is open.
        _ => LRESULT(0),
    }
}

/// Count top-level windows of our class (live instances,
/// including this one). Class name is unique to the app.
fn count_own_windows() -> usize {
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        unsafe {
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut buf);
            if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == "GlassViewPlayerWindow" {
                *(lparam.0 as *mut usize) += 1;
            }
            true.into()
        }
    }
    let mut count = 0usize;
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut count as *mut usize as isize));
    }
    count.max(1)
}

/// Remembered window rect validated against the monitor it
/// intersects (build-new 14): None = use defaults (never
/// saved, or its monitor is gone).
fn restored_window_rect(settings: &Settings) -> Option<(i32, i32, i32, i32)> {
    let rect = RECT {
        left: settings.window_x,
        top: settings.window_y,
        right: settings.window_x + settings.window_w,
        bottom: settings.window_y + settings.window_h,
    };
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let w = info.rcWork;
        ui::clamp_window_rect(
            settings.window_x, settings.window_y,
            settings.window_w, settings.window_h,
            (w.left, w.top, w.right, w.bottom))
    }
}

pub fn run(paths: PortablePaths, settings: Settings, file: Option<PathBuf>) -> i32 {
    unsafe {
        // Per-monitor V2 before any window exists: physical pixels
        // everywhere, WM_DPICHANGED when crossing monitors.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance: HINSTANCE = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return 1,
        };
        let class_name = wide("GlassViewPlayerWindow");
        let title = wide(&format!("GlassView Player [{BUILD_ID}] - 拖入视频开始播放"));
        // App icon embedded by build.rs/winres as resource id 1
        // (assets/app.ico). Class icon drives taskbar/Alt-Tab;
        // missing resource (dev build) falls back to default.
        let app_icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16))
            .unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            hIcon: app_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // build-new 82: black class brush, never white flash
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return 1;
        }
        // Modal popup class shared by menu/settings/stats
        // (own HWNDs, see popup_wnd_proc).
        let menu_class = wide("GlassViewPopup");
        let menu_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: PCWSTR(menu_class.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&menu_wc);
        // Restore last windowed position/size if it still
        // lands on a connected monitor (build-new 14).
        let (win_x, win_y, win_w, win_h) = match restored_window_rect(&settings) {
            Some((x, y, w, h)) => (x, y, w, h),
            None => (
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                (1280.0 * (GetDpiForSystem().max(96) as f32 / 96.0)) as i32,
                (720.0 * (GetDpiForSystem().max(96) as f32 / 96.0)) as i32,
            ),
        };
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            Some(instance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return 1,
        };
        DragAcceptFiles(hwnd, true);
        if !app_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(app_icon.0 as isize)));
            let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(app_icon.0 as isize)));
        }
        // Keep the DWM shadow/rounded corners on the borderless
        // window: extend the frame 1px into the client at the bottom.
        let margins = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let mut app = match App::new(hwnd, paths, settings) {
            Ok(app) => Box::new(app),
            Err(_) => return 1,
        };
        if let Err(err) = app.init_mpv(file) {
            let log = app.paths.logs.join("app.log");
            glass::append_log(&log, &format!("libmpv init failed: {err}"));
            app.set_title(&format!("libmpv 初始化失败：{err}"));
        }
        app.apply_panel_offsets();
        app.redraw_ui();
        app.present_dark_frame(); // build-new 82: no white flash
        app.show_ui(); // visible at startup; starts the auto-hide timer
        let start_fullscreen = app.settings.start_fullscreen;
        let app_ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        if start_fullscreen {
            // Window-fullscreen (QuickView semantics): maximized
            // into the work area, taskbar kept — NOT the true
            // WS_POPUP fullscreen that covers the taskbar. Done
            // via the first ShowWindow below (SW_SHOWMAXIMIZED)
            // so there is no windowed flash, and the normal
            // restore rect stays the initial window rect.
            (*app_ptr).log("startup window-fullscreen maximized (settings)");
        }
        // Force WM_NCCALCSIZE now that the app exists, so the client
        // area is borderless from the first shown frame.
        let _ = SetWindowPos(
            hwnd, None, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        SetTimer(Some(hwnd), TIMER_TITLE, 500, None);
        SetTimer(Some(hwnd), TIMER_UI, 120, None);

        let _ = ShowWindow(hwnd, if start_fullscreen { SW_SHOWMAXIMIZED } else { SW_SHOW });
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        msg.wParam.0 as i32
    }
}

// Keep PWSTR import used on all feature combinations.
#[allow(dead_code)]
fn _pwstr_marker(_: PWSTR) {}

#[cfg(test)]
mod pending_seek_tests {
    use super::pending_seek_settled;

    #[test]
    fn holds_target_while_mpv_still_at_old_position() {
        // 2min -> 4min, mpv not settled yet: keep showing target.
        assert!(!pending_seek_settled(240.0, 120.0, 120.2, true, 0.3));
        assert!(!pending_seek_settled(240.0, 120.0, 120.0, false, 0.05));
    }

    #[test]
    fn releases_when_close_or_keyframe_landed_or_timeout() {
        assert!(pending_seek_settled(240.0, 120.0, 239.5, false, 0.3));
        // Keyframe landing seconds before target, seeking done.
        assert!(pending_seek_settled(240.0, 120.0, 234.0, false, 0.4));
        // Failed seek: timeout frees the bar.
        assert!(pending_seek_settled(240.0, 120.0, 120.0, false, 2.5));
    }
}

#[cfg(test)]
mod live_rewind_tests {
    use super::{clamp_live_target, parse_seekable_ranges};

    #[test]
    fn parses_node_and_json_ranges() {
        assert_eq!(
            parse_seekable_ranges("[{start=100.5, end=400.25}]"),
            Some((100.5, 400.25)));
        assert_eq!(
            parse_seekable_ranges(r#"{"seekable-ranges":[{"start":10,"end":90}]}"#),
            Some((10.0, 90.0)));
        assert_eq!(parse_seekable_ranges("[]"), None);
        // 62: cache-start/cache-end outside seekable-ranges
        // must not widen the window.
        assert_eq!(
            parse_seekable_ranges(
                r#"{"cache-start":0,"cache-end":39040,"seekable-ranges":[{"start":10,"end":90}]}"#),
            Some((10.0, 90.0)));
    }

    #[test]
    fn evicted_target_clamps_to_nearest_retained() {
        assert_eq!(clamp_live_target(50.0, (100.0, 400.0)), 100.5);
        assert_eq!(clamp_live_target(999.0, (100.0, 400.0)), 399.5);
        assert_eq!(clamp_live_target(200.0, (100.0, 400.0)), 200.0);
    }
}
