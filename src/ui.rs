//! Pure UI logic: layout, hit testing, folder playlist and sorting.
//!
//! No Win32 types here so everything is unit-testable on any host.
//! Coordinates are client-area pixels (f32), origin top-left.

use crate::settings::{PopupAnimMode, SidebarSort, ThumbSize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, (self.w - dx * 2.0).max(0.0), (self.h - dy * 2.0).max(0.0))
    }
    pub fn expanded(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x - dx, self.y - dy, self.w + dx * 2.0, self.h + dy * 2.0)
    }
}

/// Layout of the floating glass panels for a given client size.
/// All rects are physical pixels; every base constant below is a
/// logical (scale = 1) size multiplied by `scale` in the layout fns.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub control_bar: Rect,
    pub sidebar: Rect,
    pub capsule: Rect,
    pub settings: Rect,
    /// Floating favorite (star) button, top-left under the
    /// capsule (QuickView floating favorite button equivalent).
    pub favorite_btn: Rect,
    /// Floating settings (gear) button (build-new 24), same
    /// drag/wheel model as the favorite star; default spot
    /// under the star, top-left cluster.
    pub settings_btn: Rect,
    /// Window controls (min / max / close), top-right, same height
    /// and top margin as the capsule.
    pub window_bar: Rect,
    /// F5 playback-data overlay, top-left under the capsule.
    /// Click-through: never returned by hit testing.
    pub stats: Rect,
}

// Base sizes at scale 1.0 (modernz: panel_margin 20, panel_radius 34).
pub const CONTROL_BAR_H: f32 = 120.0; // modernz 3-row panel, tightened to plugin proportions
pub const PANEL_MARGIN: f32 = 20.0;
pub const SIDEBAR_TOP: f32 = 76.0; // margin + capsule 40 + 16 gap
pub const SIDEBAR_BOTTOM_GAP: f32 = 148.0; // margin + bar 116 + 12 gap
pub const CAPSULE_H: f32 = 40.0;
pub const WINDOW_BAR_W: f32 = 132.0;
pub const WINDOW_BAR_H: f32 = 40.0;
pub const SETTINGS_W: f32 = 320.0;
pub const SETTINGS_H: f32 = 816.0; // header 48 + 14 rows * 52 + footer 40
pub const PANEL_GAP: f32 = 12.0;

/// Sanitize a DPI scale factor (1.0 = 96 DPI).
pub fn sane_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    }
}

/// Effective UI scale: DPI scale unified with window size so
/// windowed and fullscreen UI occupy the same proportion of
/// the screen (build #24 screenshots: DPI-only scale made the
/// UI relatively huge in a 720p window and small in 1440p
/// fullscreen, and the favorite button drifted). Reference
/// 1080 logical px tall = factor 1; clamped 0.92..=1.18
/// (build #25 floor 0.70 made windowed UI/fonts far too
/// small at 720p; cap trimmed so 1440p fullscreen is not
/// bloated). Width guards narrow-tall windows.
/// Every panel/control uses this one scale, so control bar,
/// sidebar and favorite button always share a size tier.
pub fn ui_scale(dpi_scale: f32, client_w: f32, client_h: f32) -> f32 {
    let dpi = sane_scale(dpi_scale);
    if !(client_w > 0.0 && client_h > 0.0) {
        return dpi;
    }
    let logical_h = client_h / dpi;
    let logical_w = client_w / dpi;
    let factor = (logical_h / 1080.0).min(logical_w / 1600.0).clamp(0.92, 1.18);
    dpi * factor
}

/// `client_w`/`client_h` are physical pixels. `sidebar_width` is the
/// *logical* (unscaled) width from settings; it is scaled here.
pub fn compute_layout(client_w: f32, client_h: f32, sidebar_width: f32, scale: f32) -> Layout {
    let s = sane_scale(scale);
    let margin = PANEL_MARGIN * s;
    let bar_h = CONTROL_BAR_H * s;
    let avail_w = (client_w - margin * 2.0).max(0.0);
    let bar_w = avail_w.clamp((320.0 * s).min(avail_w), 1180.0 * s);
    let control_bar = Rect::new(
        (client_w - bar_w) / 2.0,
        client_h - margin - bar_h,
        bar_w,
        bar_h,
    );
    let sb_w = (sidebar_width * s)
        .clamp((220.0 * s).min(avail_w.max(1.0)), (client_w * 0.6).max(220.0 * s))
        .min(avail_w.max(1.0));
    let sidebar = Rect::new(
        client_w - margin - sb_w,
        SIDEBAR_TOP * s,
        sb_w,
        (client_h - (SIDEBAR_TOP + SIDEBAR_BOTTOM_GAP) * s).max(160.0 * s),
    );
    let window_bar = Rect::new(
        client_w - margin - WINDOW_BAR_W * s,
        margin,
        WINDOW_BAR_W * s,
        WINDOW_BAR_H * s,
    );
    // Capsule shrinks rather than sliding under the window controls.
    let capsule_max_w = (window_bar.x - margin - PANEL_GAP * s).max(0.0);
    let capsule_w = (client_w * 0.42).clamp(220.0 * s, 520.0 * s).min(capsule_max_w);
    let capsule = Rect::new(margin, margin, capsule_w, CAPSULE_H * s);
    // Settings sits above the control bar and entirely left of the
    // sidebar rect, so the two panels never overlap when both are
    // open (compute_layout does not know sidebar visibility, so it
    // always reserves the sidebar's column). On a window too narrow
    // for that, it pins to the left margin and relies on z-order
    // (settings panel is created last / drawn on top).
    let settings_w = (SETTINGS_W * s).min(avail_w.max(1.0));
    // Never taller than the room above the control bar (rows compress).
    let settings_h = (SETTINGS_H * s).min((control_bar.y - PANEL_GAP * s - margin).max(1.0));
    let settings_x = (sidebar.x - PANEL_GAP * s - settings_w).max(margin);
    let settings = Rect::new(
        settings_x,
        (control_bar.y - PANEL_GAP * s - settings_h).max(margin),
        settings_w,
        settings_h,
    );
    // F5 data overlay: top-left, under the capsule, tall enough for
    // ~16 rows but never reaching the control bar.
    let stats_w = (352.0 * s).min(avail_w.max(1.0));
    let stats_top = SIDEBAR_TOP * s;
    let stats_h = (548.0 * s)
        .min((control_bar.y - PANEL_GAP * s - stats_top).max(120.0 * s));
    let stats = Rect::new(margin, stats_top, stats_w, stats_h);
    let favorite_btn = Rect::new(margin, SIDEBAR_TOP * s, 46.0 * s, 46.0 * s);
    let settings_btn = Rect::new(
        margin, (SIDEBAR_TOP + 58.0) * s, 46.0 * s, 46.0 * s);
    Layout { control_bar, sidebar, capsule, settings, favorite_btn, settings_btn, window_bar, stats }
}


/// build-new 38: settings panel anchored beside the gear
/// button in every animation mode. Prefers below the button,
/// flips above near the bottom, shifts sideways when the
/// button sits in a corner; always clamped inside the client
/// and above the control bar top (`limit_y`).
pub fn anchored_settings_rect(btn: Rect, size: (f32, f32), client: (f32, f32), limit_y: f32, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let gap = 10.0 * s;
    let margin = 12.0 * s;
    let (w, h) = (size.0.min((client.0 - margin * 2.0).max(1.0)),
                  size.1.min((limit_y - margin).max(1.0)));
    // Below first, then above, then beside (right, then left).
    let below = btn.y + btn.h + gap;
    let above = btn.y - gap - h;
    let y = if below + h <= limit_y { below }
        else if above >= margin { above }
        else { (limit_y - h).max(margin) };
    let right = btn.x + btn.w + gap;
    let left = btn.x - gap - w;
    // When the panel cannot go below/above cleanly beside the
    // button column, prefer the side with room.
    let x = if below + h <= limit_y || above >= margin {
        btn.x.clamp(margin, (client.0 - margin - w).max(margin))
    } else if right + w <= client.0 - margin {
        right
    } else if left >= margin {
        left
    } else {
        btn.x.clamp(margin, (client.0 - margin - w).max(margin))
    };
    Rect::new(x, y.clamp(margin, (limit_y - h).max(margin)), w, h)
}

/// Sub-rects inside the control bar (absolute client coordinates).
/// Three-row modernz layout: filename row, seek row (time /
/// track / time), button row (volume left, prev/play/next
/// center, speed/list/settings/fullscreen right). Drawing,
/// hit testing and drag geometry all derive from this.
#[derive(Debug, Clone, Copy)]
pub struct ControlLayout {
    pub title: Rect,
    pub time_left: Rect,
    pub time_right: Rect,
    pub play: Rect,
    pub prev: Rect,
    pub next: Rect,
    pub progress: Rect,
    pub volume: Rect,
    /// Favorites star, leftmost of the right cluster
    /// (user-marked spot, build-new 11).
    pub favorites: Rect,
    pub speed: Rect,
    /// Eye toggle for control-bar auto-hide mode, right of
    /// the speed pill (swapped, build-new 11).
    pub auto_hide: Rect,
    pub sidebar_toggle: Rect,
    pub fullscreen: Rect,
}

/// `bar` is physical pixels; inner sizes are base sizes × `scale`.
pub fn control_layout(bar: Rect, scale: f32) -> ControlLayout {
    let s = sane_scale(scale);
    let pad = 26.0 * s;
    let title = Rect::new(bar.x + pad, bar.y + 8.0 * s, (bar.w - pad * 2.0).max(0.0), 28.0 * s);
    let seek_cy = bar.y + 50.0 * s;
    let time_w = 84.0 * s; // 62: fits h:mm:ss without wrapping
    let time_left = Rect::new(bar.x + pad, seek_cy - 14.0 * s, time_w, 28.0 * s);
    let time_right = Rect::new(bar.right() - pad - time_w, seek_cy - 14.0 * s, time_w, 28.0 * s);
    let progress = Rect::new(
        time_left.right() + 10.0 * s,
        seek_cy - 14.0 * s,
        (time_right.x - 10.0 * s - time_left.right() - 10.0 * s).max(0.0),
        28.0 * s,
    );
    // Button row center: play circle (48) gets an 8pt bottom safe
    // margin inside the 120pt bar instead of touching the edge
    // (HIG safe-area/alignment); whole row shares this center line.
    let btn_cy = bar.y + 88.0 * s;
    let btn = |cx: f32, size: f32| Rect::new(cx - size / 2.0, btn_cy - size / 2.0, size, size);
    let cx = bar.x + bar.w / 2.0;
    let play = btn(cx, 48.0 * s);
    let prev = btn(cx - 56.0 * s, 40.0 * s);
    let next = btn(cx + 56.0 * s, 40.0 * s);
    let volume = Rect::new(bar.x + pad, btn_cy - 14.0 * s, 128.0 * s, 28.0 * s);
    let fullscreen = btn(bar.right() - pad - 20.0 * s, 40.0 * s);
    // Gear left the bar in build-new 24 (floating button);
    // the cluster closes up with no gap left behind.
    let sidebar_toggle = btn(fullscreen.x - 24.0 * s, 40.0 * s);
    // Right cluster: favorites pill (star+label, same 76x36
    // capsule as the sidebar entry, build-new 12), speed
    // pill, auto-hide eye, then list/gear/fullscreen.
    // Uniform 8pt gaps, shared center line (HIG alignment/
    // spacing/target size; same style for same action).
    let auto_hide = btn(sidebar_toggle.x - 28.0 * s, 40.0 * s);
    let speed = Rect::new(auto_hide.x - 66.0 * s, btn_cy - 16.0 * s, 58.0 * s, 32.0 * s);
    let favorites = Rect::new(speed.x - 88.0 * s, btn_cy - 18.0 * s, 80.0 * s, 36.0 * s);
    ControlLayout {
        title, time_left, time_right, play, prev, next, progress,
        volume, favorites, speed, auto_hide, sidebar_toggle, fullscreen,
    }
}

/// Glass-opacity slider track inside settings row 11 (panel-local
/// or client, matching `settings`). Draw + drag share geometry.
/// Value 0.05..=0.95 maps linearly along the track.
/// Main-page row that opens the glass sub-page.
pub const GLASS_ENTRY_ROW: usize = 11;
/// Main-page row that opens the subtitle/audio/magnifier page.
pub const MEDIA_ENTRY_ROW: usize = 12;
/// Main-page row that opens the favorites-folder page.
pub const FOLDERS_ENTRY_ROW: usize = 13;
/// Folder page: back, create, then the folders (wheel scrolls).
pub const FOLDERS_BACK_ROW: usize = 0;
pub const FOLDERS_CREATE_ROW: usize = 1;
pub const FOLDERS_FIRST_ROW: usize = 2;
/// Round "+" button on the create row (same as the chevrons).
pub fn folders_create_button(settings: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let row = settings_row_rect(settings, FOLDERS_CREATE_ROW, s);
    let pitch = settings_row_pitch(settings, s);
    let d = (36.0 * s).min((pitch - 6.0 * s).max(22.0 * s));
    Rect::new(settings.right() - 24.0 * s - d, row.y + (row.h - d) / 2.0, d, d)
}
/// Name input capsule, just below the create row.
pub fn folders_name_bar(settings: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let row = settings_row_rect(settings, FOLDERS_FIRST_ROW, s);
    Rect::new(settings.x + 12.0 * s, row.y, (settings.w - 24.0 * s).max(80.0 * s), 54.0 * s)
}

/// Rows of the media sub-page (build-new 16).
pub const MEDIA_BACK_ROW: usize = 0;
pub const MEDIA_SUB_TOGGLE_ROW: usize = 1;
pub const MEDIA_SUB_TRACK_ROW: usize = 2;
pub const MEDIA_AUDIO_TRACK_ROW: usize = 3;
pub const MEDIA_MAG_TOGGLE_ROW: usize = 4;
pub const MEDIA_MAG_SHAPE_ROW: usize = 5;
pub const MEDIA_MAG_SIZE_ROW: usize = 6;
pub const MEDIA_MAG_ZOOM_ROW: usize = 7;
pub const MEDIA_THUMB_CACHE_ROW: usize = 8;
pub const MEDIA_CACHE_SECS_ROW: usize = 9;
pub const MEDIA_THUMB_CAP_ROW: usize = 10;
pub const MEDIA_LIVE_REWIND_ROW: usize = 11;
pub const MEDIA_PAGE_ROWS: usize = 12;
pub fn is_media_slider_row(row: usize) -> bool {
    matches!(row, MEDIA_MAG_SIZE_ROW | MEDIA_MAG_ZOOM_ROW | MEDIA_CACHE_SECS_ROW | MEDIA_THUMB_CAP_ROW | MEDIA_LIVE_REWIND_ROW)
}
/// Effective lens diameter (physical px): slider size scaled,
/// capped at the larger client dimension so a very large lens
/// never allocates a swap chain bigger than the window.
pub fn magnifier_diameter(size_logical: f64, scale: f32, client_w: f32, client_h: f32) -> f32 {
    let want = (size_logical.clamp(160.0, 1600.0) as f32) * sane_scale(scale);
    want.min(client_w.max(client_h).max(120.0)).max(80.0)
}
/// Rows of the glass sub-page.
pub const GLASS_BACK_ROW: usize = 0;
pub const GLASS_SLIDER_ROW: usize = 1;
pub const FROST_SLIDER_ROW: usize = 2;
pub const GLASS_RESET_ROW: usize = 6;
/// build-new 23: popup animation mode segmented row, then one
/// duration slider per mode (Apple slider disabled until 24).
pub const GLASS_ANIM_MODE_ROW: usize = 7;
pub const GLASS_NORMAL_DURATION_ROW: usize = 8;
pub const GLASS_DUST_DURATION_ROW: usize = 9;
pub const GLASS_APPLE_DURATION_ROW: usize = 10;
pub const GLASS_PAGE_ROWS: usize = 11;
pub const REFRACTION_SLIDER_ROW: usize = 3;
pub const DISPERSION_SLIDER_ROW: usize = 4;
pub const RENDER_SCALE_SLIDER_ROW: usize = 5;
pub fn is_slider_row(row: usize) -> bool {
    // Reset (6) and the animation-mode segmented row (7) sit
    // between the glass sliders and the three duration
    // sliders (8..=10); they are not sliders.
    (GLASS_SLIDER_ROW..=RENDER_SCALE_SLIDER_ROW).contains(&row)
        || (GLASS_NORMAL_DURATION_ROW..=GLASS_APPLE_DURATION_ROW).contains(&row)
}

/// Duration slider the user may actually drag in this build:
/// the Apple row is drawn greyed and must not respond
/// (build-new 23; enabled when the morph lands in 24+).
pub fn is_enabled_slider_row(row: usize) -> bool {
    is_slider_row(row)
}

/// Segmented popup-animation mode control (build-new 23):
/// three equal segments on the right of the mode row. Draw
/// and hit testing share this geometry. Segment order is
/// Normal / Dust / Apple; Apple is disabled in 23.
pub fn anim_mode_segment_rect(settings: Rect, seg: usize, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let row = settings_row_rect(settings, GLASS_ANIM_MODE_ROW, s);
    let seg_w = 62.0 * s;
    let total_w = seg_w * 3.0;
    let x = settings.right() - 24.0 * s - total_w + seg.min(2) as f32 * seg_w;
    let h = (32.0 * s).min((row.h - 6.0 * s).max(18.0 * s));
    Rect::new(x, row.y + (row.h - h) / 2.0, seg_w, h)
}

/// Which mode segment a point hits, if any. The disabled
/// Apple segment still reports itself so callers can ignore
/// it explicitly instead of falling through to the row.
pub fn anim_mode_segment_at(settings: Rect, px: f32, py: f32, scale: f32)
    -> Option<PopupAnimMode>
{
    [PopupAnimMode::Normal, PopupAnimMode::Dust, PopupAnimMode::Apple]
        .into_iter()
        .enumerate()
        .find(|(i, _)| anim_mode_segment_rect(settings, *i, scale).contains(px, py))
        .map(|(_, mode)| mode)
}
/// Backdrop texture rows for a render scale (build-new 10):
/// sharp = window height * scale (native at 100%), blurred
/// keeps build-new 9's 270:720 ratio to sharp. Returns
/// (blurred_rows, sharp_rows), each within 2..=src_h.
pub fn backdrop_rows(src_h: u32, render_scale: f64) -> (u32, u32) {
    let scale = if render_scale.is_finite() { render_scale.clamp(0.5, 1.0) } else { 0.5 };
    let sharp = ((src_h as f64 * scale).round() as u32).clamp(2, src_h.max(2));
    let blurred = ((sharp as f64 * 270.0 / 720.0).round() as u32).clamp(2, sharp);
    (blurred, sharp)
}
pub fn glass_slider_track(settings: Rect, scale: f32) -> Rect {
    slider_track(settings, GLASS_SLIDER_ROW, scale)
}
pub fn slider_track(settings: Rect, row: usize, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let row = settings_row_rect(settings, row, s);
    // build-new 40: narrower track further right so the row
    // reads label | value | track with no overlap at the larger
    // 15.5 semibold label size. Draw + drag share this rect.
    Rect::new(settings.right() - 140.0 * s, row.y + row.h / 2.0 - 14.0 * s, 116.0 * s, 28.0 * s)
}
/// Fallback tint alpha from dark-base concentration
/// (0..=0.95, displayed 0..=95%). Build-new 9: 0% is truly
/// zero base (no alpha floor) — pure blurred backdrop;
/// default 38% -> ~0.11 alpha, 95% -> ~0.27.
pub fn glass_tint_alpha(opacity: f64) -> f32 {
    (0.28 * opacity.clamp(0.0, 0.95) as f32).clamp(0.0, 0.65)
}
/// Raw concentration handed to the shader (look.x): the
/// shader derives BOTH the near-black tint mix and the
/// brightness-dimming strength from it, so 0% means zero
/// tint AND zero dimming (build-new 9; before, dimming was
/// unconditional and 0% still looked black-based).
pub fn glass_concentration(opacity: f64) -> f32 {
    opacity.clamp(0.0, 0.95) as f32
}
pub fn glass_opacity_at(settings: Rect, px: f32, scale: f32) -> f64 {
    let track = glass_slider_track(settings, scale);
    track_fraction(track, px) * 0.95
}

/// Seek knob radius by interaction state (glass knob, user
/// build #28): rest < hover < pressed/dragging. Feedback is
/// immediate size (press response), no easing lag on drag.
pub fn seek_knob_radius(scale: f32, hover: bool, active: bool) -> f32 {
    let s = sane_scale(scale);
    if active {
        12.0 * s
    } else if hover {
        10.0 * s
    } else {
        8.0 * s
    }
}

/// The three window-control buttons inside `window_bar`
/// (minimize, maximize/restore, close), left to right.
/// 3×36 + 2×6 gaps + 2×6 padding = 132 logical px wide.
#[derive(Debug, Clone, Copy)]
pub struct WindowLayout {
    pub min: Rect,
    pub max: Rect,
    pub close: Rect,
}

pub fn window_control_layout(bar: Rect, scale: f32) -> WindowLayout {
    let s = sane_scale(scale);
    let d = 36.0 * s;
    let cy = bar.y + bar.h / 2.0;
    let btn = |i: f32| Rect::new(bar.x + (6.0 + i * 42.0) * s, cy - d / 2.0, d, d);
    WindowLayout { min: btn(0.0), max: btn(1.0), close: btn(2.0) }
}

/// Sidebar header buttons (sort, close) in client coordinates,
/// matching where glass.rs draws them.
/// Sidebar header favorites-mode toggle (star), left of the
/// sort button — QuickView's gallery "Favorites" toggle
/// equivalent, in the sidebar header.
pub fn sidebar_favorites_button(sidebar: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    // Wide pill with star + label: a bare 36px star in the
    // header was not discoverable as the favorites entry
    // (build #22: user reported favorites mode missing).
    Rect::new(sidebar.right() - 262.0 * s, sidebar.y + 14.0 * s, 80.0 * s, 36.0 * s)
}

/// Settings row rect (panel-local or client, matching `settings`),
/// shared by drawing and hit testing so they can never disagree.
/// Row pitch is fixed: a short window scrolls instead of
/// squeezing the rows.
pub fn settings_row_pitch(_settings: Rect, scale: f32) -> f32 {
    settings_row_h(scale)
}

pub fn settings_max_scroll(panel_h: f32, rows: usize, scale: f32) -> f32 {
    let s = sane_scale(scale);
    (settings_header_h(s) + rows as f32 * settings_row_h(s) + 40.0 * s - panel_h).max(0.0)
}

/// Panel rect for row geometry (draw and hit test share it).
pub fn settings_scrolled(panel: Rect, scroll: f32) -> Rect {
    Rect::new(panel.x, panel.y - scroll, panel.w, panel.h)
}

/// The band rows are visible in: below the header.
pub fn settings_in_view(panel: Rect, py: f32, scale: f32) -> bool {
    let s = sane_scale(scale);
    py >= panel.y + settings_header_h(s) && py < panel.bottom() - 8.0 * s
}

pub fn settings_row_rect(settings: Rect, row: usize, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let pitch = settings_row_pitch(settings, s);
    Rect::new(
        settings.x + 12.0 * s,
        settings.y + settings_header_h(s) + row as f32 * pitch + 4.0 * s,
        settings.w - 24.0 * s,
        (pitch - 8.0 * s).max(1.0),
    )
}

pub fn settings_row_at(settings: Rect, px: f32, py: f32, scale: f32) -> Option<usize> {
    let pitch = settings_row_pitch(settings, scale);
    // Folder pages can be longer than the main page.
    (0..512).find(|&row| {
        let r = settings_row_rect(settings, row, scale);
        // Hit band is the full row pitch, not just the drawn pill,
        // so gaps between rows still belong to the nearest row.
        py >= r.y - 4.0 * sane_scale(scale)
            && py < r.y - 4.0 * sane_scale(scale) + pitch
            && px >= settings.x && px < settings.right()
    })
}

/// build-new 74: search button between Saved pill and pin.
pub fn sidebar_search_button(sidebar: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    Rect::new(sidebar.right() - 176.0 * s, sidebar.y + 14.0 * s, 36.0 * s, 36.0 * s)
}

/// build-new 74: expanded search capsule BELOW the header
/// (xue's marked position), long ellipse over the list top.
pub fn sidebar_search_bar(sidebar: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    Rect::new(sidebar.x + 12.0 * s,
              sidebar.y + sidebar_header_h(scale) + 6.0 * s,
              (sidebar.w - 24.0 * s).max(80.0 * s), 54.0 * s)
}

pub fn sidebar_pin_button(sidebar: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    Rect::new(sidebar.right() - 134.0 * s, sidebar.y + 14.0 * s, 36.0 * s, 36.0 * s)
}

pub fn sidebar_header_buttons(sidebar: Rect, scale: f32) -> (Rect, Rect) {
    let s = sane_scale(scale);
    let sort = Rect::new(sidebar.right() - 92.0 * s, sidebar.y + 14.0 * s, 36.0 * s, 36.0 * s);
    let close = Rect::new(sidebar.right() - 50.0 * s, sidebar.y + 14.0 * s, 36.0 * s, 36.0 * s);
    (sort, close)
}

/// Fraction 0..=1 of a point along a horizontal track rect.
pub fn track_fraction(track: Rect, px: f32) -> f64 {
    if track.w <= 0.0 {
        return 0.0;
    }
    ((px - track.x) / track.w).clamp(0.0, 1.0) as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    None,
    Video,
    Play,
    Prev,
    Next,
    Progress,
    Volume,
    Speed,
    AutoHideToggle,
    ControlFavorites,
    SidebarToggle,
    SidebarPin,
    SidebarSearch,
    SettingsButton,
    Fullscreen,
    SidebarItem(usize),
    SidebarSort,
    SidebarClose,
    SidebarFavorites,
    FavoriteButton,
    SidebarScrollbar,
    SettingsRow(usize),
    SettingsClose,
    TuningRow(usize),
    TuningClose,
    MenuItem(usize),
    SidebarResize,
    WinMin,
    WinMax,
    WinClose,
    Panel, // inside a glass panel but not on a control: swallow the click
}

// Base (scale = 1) row metrics; multiply by scale at use sites,
// or use the *_px helpers. `scroll_px` values are physical pixels.
pub const SIDEBAR_HEADER_H: f32 = 64.0;
#[allow(dead_code)] // medium-row reference height, used by tests
pub const SIDEBAR_ITEM_H: f32 = 62.0;
pub const SETTINGS_HEADER_H: f32 = 48.0;
pub const SETTINGS_ROW_H: f32 = 52.0;
pub const SETTINGS_ROWS: usize = 14; // hold speed, seek, amf_frc, sort, thumb size, filename, file size, playback mode, wheel distance, start fullscreen, ui hide seconds, glass entry, media entry, favorites folders

pub fn sidebar_header_h(scale: f32) -> f32 {
    SIDEBAR_HEADER_H * sane_scale(scale)
}
pub fn settings_header_h(scale: f32) -> f32 {
    SETTINGS_HEADER_H * sane_scale(scale)
}
pub fn settings_row_h(scale: f32) -> f32 {
    SETTINGS_ROW_H * sane_scale(scale)
}

/// Settings header close (x) button rect, in the same coordinate
/// space as `settings` (client coords in app, panel-local in
/// glass when passed a local rect). Shared so drawing and hit
/// testing can never disagree.
pub fn settings_close_rect(settings: Rect, scale: f32) -> Rect {
    let s = sane_scale(scale);
    Rect::new(settings.right() - 50.0 * s, settings.y + 6.0 * s, 36.0 * s, 36.0 * s)
}

/// Playback speed cap (user decision: 4x dropped, max 3x).
pub const MAX_SPEED: f64 = 3.0;

pub fn clamp_speed(speed: f64) -> f64 {
    if speed.is_finite() {
        speed.clamp(0.25, MAX_SPEED)
    } else {
        1.0
    }
}

/// F5 overlay row height: 23 logical px when they fit, otherwise
/// shrunk so EVERY row fits the panel. The old fixed height
/// silently truncated the bottom rows (speed/avsync/cache) on
/// short windows or scale > 1.
pub fn stats_row_h(panel_h: f32, rows: usize, scale: f32) -> f32 {
    let s = sane_scale(scale);
    if rows == 0 {
        return 23.0 * s;
    }
    let avail = (panel_h - 58.0 * s).max(rows as f32);
    (23.0 * s).min(avail / rows as f32)
}

/// Placeholder aspect (w/h) before a thumbnail is decoded. Most
/// files are 16:9, so the row barely moves when the real frame
/// (and its true aspect) arrives.
pub const SIDEBAR_PLACEHOLDER_ASPECT: f32 = 16.0 / 9.0;

fn sane_aspect(aspect: Option<f32>) -> f32 {
    match aspect {
        Some(a) if a.is_finite() && a > 0.0 => a.clamp(0.1, 10.0),
        _ => SIDEBAR_PLACEHOLDER_ASPECT,
    }
}

/// Thumbnail slot width (physical px): stacked sizes span the
/// sidebar content width; side-by-side sizes use their fixed
/// logical width. Row rect is sidebar.w-28s, thumb inset 8s.
pub fn sidebar_thumb_slot_w(sidebar_w: f32, thumb_size: ThumbSize, scale: f32) -> f32 {
    let s = sane_scale(scale);
    let content_w = (sidebar_w - 44.0 * s).max(0.0);
    match thumb_size {
        // Stacked tiers must differ by WIDTH, not only by the
        // height cap: at content width both, 16:9 rows were
        // identical (build #21 report). ExtraLarge is 72% of
        // content width, Huge the full width — visibly apart
        // at any sidebar width, aspect still exact.
        ThumbSize::ExtraLarge => content_w * 0.72,
        ThumbSize::Huge => content_w,
        _ => (thumb_size.thumb_w() * s).min(content_w),
    }
}

/// Display size of a thumbnail at the video's OWN aspect ratio:
/// width is the slot width, height = width / aspect. The whole
/// frame is shown — never cropped, never stretched, no bars.
/// Only a height cap (portrait/extreme ratios) shrinks BOTH axes
/// together, so the aspect is still exact and the row cannot
/// grow without bound.
pub fn sidebar_thumb_size(
    sidebar_w: f32,
    thumb_size: ThumbSize,
    aspect: Option<f32>,
    scale: f32,
) -> (f32, f32) {
    let s = sane_scale(scale);
    let aspect = sane_aspect(aspect);
    let slot_w = sidebar_thumb_slot_w(sidebar_w, thumb_size, s);
    let max_h = match thumb_size {
        ThumbSize::Small => 72.0,
        ThumbSize::Medium => 96.0,
        ThumbSize::Large => 150.0,
        ThumbSize::ExtraLarge => 260.0,
        ThumbSize::Huge => 420.0,
    } * s;
    let h = slot_w / aspect;
    if h > max_h {
        (max_h * aspect, max_h)
    } else {
        (slot_w, h)
    }
}

/// Thumbnail rect inside `row` (row is the inset row rect used by
/// glass.rs). Centered in its slot when the height cap shrank it.
pub fn sidebar_thumb_rect(
    row: Rect,
    thumb_size: ThumbSize,
    aspect: Option<f32>,
    scale: f32,
) -> Rect {
    let s = sane_scale(scale);
    let sidebar_w = row.w + 28.0 * s;
    let slot_w = sidebar_thumb_slot_w(sidebar_w, thumb_size, s);
    let (w, h) = sidebar_thumb_size(sidebar_w, thumb_size, aspect, s);
    Rect::new(
        row.x + 8.0 * s + ((slot_w - w) / 2.0).max(0.0),
        row.y + 6.0 * s,
        w,
        h,
    )
}

/// Variable row height (physical px, incl. the 6px inter-row gap)
/// for one playlist item: thumbnail at native aspect + text lines.
pub fn sidebar_row_height(
    sidebar_w: f32,
    thumb_size: ThumbSize,
    show_filename: bool,
    show_file_size: bool,
    aspect: Option<f32>,
    scale: f32,
) -> f32 {
    let s = sane_scale(scale);
    let (_, thumb_h) = sidebar_thumb_size(sidebar_w, thumb_size, aspect, s);
    let text_h = (if show_filename { 25.0 } else { 0.0 }
        + if show_file_size { 20.0 } else { 0.0 })
        * s;
    if thumb_size.stacked() {
        // gap3 + pad6 + thumb + (4 + text) + pad6 + gap3
        thumb_h + text_h + if text_h > 0.0 { 22.0 * s } else { 18.0 * s }
    } else {
        (thumb_h + 18.0 * s)
            .max(text_h + 16.0 * s)
            .max(44.0 * s)
    }
}

/// Middle-click autoscroll velocity (physical px/sec) for a
/// pointer `dy` physical px from the anchor. Dead zone around
/// the anchor, then distance-proportional with a quadratic
/// term so far offsets fly through a 1000+ item folder, capped
/// so it stays controllable. Sign follows dy (down = scroll
/// down). Pure for tests.
pub fn autoscroll_velocity(dy: f32, scale: f32) -> f32 {
    let s = sane_scale(scale);
    let logical = dy / s;
    let excess = (logical.abs() - crate::tuning::get().beh_autoscroll_dead_px).max(0.0);
    if excess == 0.0 {
        return 0.0;
    }
    let t = crate::tuning::get();
    let speed = (excess * t.beh_autoscroll_lin + excess * excess * t.beh_autoscroll_quad).min(t.beh_autoscroll_max);
    speed * s * logical.signum()
}

/// Smooth autoscroll velocity toward the distance-mapped target:
/// exponential approach (tau ~90ms) so speed ramps up/down with
/// inertia instead of stepping when the pointer crosses distance
/// bands (build #23: middle-click scroll felt stepped/janky).
pub fn autoscroll_smooth_velocity(current: f32, target: f32, dt_s: f32) -> f32 {
    if !current.is_finite() {
        return target;
    }
    let dt = dt_s.clamp(0.0, 0.1);
    let k = 1.0 - (-dt / crate::tuning::get().beh_autoscroll_tau_s).exp();
    let v = current + (target - current) * k;
    if target == 0.0 && v.abs() < 4.0 {
        0.0
    } else {
        v
    }
}

/// Floating favorite button rect from persisted logical
/// position/size (QuickView drag/wheel-resize), clamped fully
/// inside the client area. x/y < 0 keeps the default rect's
/// origin. Pure geometry, unit-tested.
#[allow(dead_code)] // legacy absolute geometry, kept for migration tests
pub fn favorite_btn_rect(
    default: Rect, x: f32, y: f32, size: f32, client_w: f32, client_h: f32, scale: f32,
) -> Rect {
    let s = sane_scale(scale);
    let edge = (size.clamp(28.0, 120.0) * s).min(client_w.max(1.0)).min(client_h.max(1.0));
    let px = if x >= 0.0 { x * s } else { default.x };
    let py = if y >= 0.0 { y * s } else { default.y };
    Rect::new(
        px.clamp(0.0, (client_w - edge).max(0.0)),
        py.clamp(0.0, (client_h - edge).max(0.0)),
        edge,
        edge,
    )
}

/// Favorite button rect from persisted client-size RATIOS:
/// same relative spot at any window size / fullscreen / DPI.
/// Ratio < 0 keeps the default rect origin. Size is logical
/// px at the unified UI scale, like every other control.
pub fn favorite_btn_rect_ratio(
    default: Rect, x_ratio: f32, y_ratio: f32, size: f32,
    client_w: f32, client_h: f32, scale: f32,
) -> Rect {
    let s = sane_scale(scale);
    let edge = (size.clamp(28.0, 120.0) * s).min(client_w.max(1.0)).min(client_h.max(1.0));
    let px = if x_ratio >= 0.0 { x_ratio.clamp(0.0, 1.0) * client_w } else { default.x };
    let py = if y_ratio >= 0.0 { y_ratio.clamp(0.0, 1.0) * client_h } else { default.y };
    Rect::new(
        px.clamp(0.0, (client_w - edge).max(0.0)),
        py.clamp(0.0, (client_h - edge).max(0.0)),
        edge,
        edge,
    )
}

/// Sidebar edge-reveal decision (pure): enabled sidebar pops
/// out only when the pointer touches the right edge strip
/// (within the sidebar's vertical band, so reaching for the
/// window buttons / control bar never triggers it), stays
/// while the pointer is inside the sidebar (plus a small
/// hysteresis apron so grazing the left edge does not flap),
/// retracts otherwise. Disabled sidebar never reveals.
pub fn sidebar_edge_reveal(
    enabled: bool, revealed: bool, px: f32, py: f32,
    client_w: f32, sidebar: Rect, scale: f32,
) -> bool {
    if !enabled {
        return false;
    }
    let s = sane_scale(scale);
    let in_band = py >= sidebar.y && py < sidebar.bottom();
    if revealed {
        // Hysteresis: apron left of the sidebar + full height
        // of the panel; leaving it retracts.
        px >= sidebar.x - crate::tuning::get().beh_sidebar_apron_px * s && in_band
    } else {
        // 16 logical px: wider than the windowed resize border
        // (~8-10px HTRIGHT zone where WM_MOUSEMOVE never arrives;
        // build #26 windowed edge reveal could not trigger at 6px).
        in_band && px >= client_w - crate::tuning::get().beh_edge_wake_px * s
    }
}

/// Top-right window-bar reveal (build-new 13): in control
/// auto-hide mode the window buttons pop out on their own
/// when the pointer enters the apron around the bar (14
/// logical px left/below, open to the top/right edges so the
/// NC resize border counts), without waking the control bar.
/// Leaving the apron retracts. Pure logic, unit-tested.
pub fn window_edge_reveal(px: f32, py: f32, window_bar: Rect, scale: f32) -> bool {
    let s = sane_scale(scale);
    px >= window_bar.x - 14.0 * s && py <= window_bar.bottom() + 14.0 * s
}

/// build-new 22: control-suite wake zone in eye (control
/// auto-hide) mode. Only the bottom strip wakes the suite:
/// from just above the control bar through the client bottom
/// and into the NC bottom resize border (py past the client
/// height still counts, so slamming the pointer to the edge
/// works windowed, maximized and fullscreen alike).
pub fn control_suite_wake(px: f32, py: f32, layout: &Layout, scale: f32) -> bool {
    let _ = px;
    let s = sane_scale(scale);
    py >= layout.control_bar.y - 16.0 * s
}

/// build-new 22: while the suite is visible in eye mode, it
/// stays up only while the pointer is in the wake zone or on
/// one of its surfaces (control bar, filename capsule,
/// favorite star, window buttons), each with the same 14
/// logical px hysteresis apron as the sidebar/window edge
/// reveals so grazing an edge does not flap. The capsule and
/// star keep but never wake (wake is bottom-only); the
/// sidebar deliberately does NOT keep the suite up — moving
/// from the bar into the sidebar hides the suite and leaves
/// the sidebar standing on its own logic.
pub fn control_suite_keep(
    px: f32, py: f32, layout: &Layout, scale: f32, has_file: bool,
) -> bool {
    let s = sane_scale(scale);
    let apron = 14.0 * s;
    control_suite_wake(px, py, layout, scale)
        || layout.control_bar.expanded(apron, apron).contains(px, py)
        || layout.capsule.expanded(apron, apron).contains(px, py)
        || (has_file && layout.favorite_btn.expanded(apron, apron).contains(px, py))
        || layout.settings_btn.expanded(apron, apron).contains(px, py)
        || window_edge_reveal(px, py, layout.window_bar, scale)
}

/// Total list content height for variable row heights.
pub fn sidebar_content_h(row_heights: &[f32]) -> f32 {
    row_heights.iter().map(|h| h.max(1.0)).sum()
}

/// Top offset of row `index` within the list content.
pub fn sidebar_row_top(row_heights: &[f32], index: usize) -> f32 {
    row_heights.iter().take(index).map(|h| h.max(1.0)).sum()
}

pub fn sidebar_item_at(
    sidebar: Rect,
    scroll_px: f32,
    px: f32,
    py: f32,
    row_heights: &[f32],
    scale: f32,
) -> Option<usize> {
    let header = sidebar_header_h(scale);
    if !sidebar.contains(px, py) || py < sidebar.y + header {
        return None;
    }
    let rel = py - (sidebar.y + header) + scroll_px;
    if rel < 0.0 {
        return None;
    }
    let mut top = 0.0f32;
    for (i, h) in row_heights.iter().enumerate() {
        let h = h.max(1.0);
        if rel < top + h {
            return Some(i);
        }
        top += h;
    }
    None
}

/// Scroll offset that keeps `index` visible inside the sidebar list area.
pub fn scroll_to_visible(
    sidebar: Rect,
    scroll_px: f32,
    index: usize,
    row_heights: &[f32],
    scale: f32,
) -> f32 {
    if index >= row_heights.len() {
        return clamp_scroll(sidebar, scroll_px, row_heights, scale);
    }
    let view_h = (sidebar.h - sidebar_header_h(scale)).max(0.0);
    let top = sidebar_row_top(row_heights, index);
    let bottom = top + row_heights[index].max(1.0);
    let mut s = scroll_px;
    if top < s {
        s = top;
    } else if bottom > s + view_h {
        // A row taller than the viewport pins its top instead.
        s = if bottom - top > view_h { top } else { bottom - view_h };
    }
    clamp_scroll(sidebar, s, row_heights, scale)
}

pub fn clamp_scroll(sidebar: Rect, scroll_px: f32, row_heights: &[f32], scale: f32) -> f32 {
    let view_h = (sidebar.h - sidebar_header_h(scale)).max(0.0);
    let max_scroll = (sidebar_content_h(row_heights) - view_h).max(0.0);
    if scroll_px.is_finite() {
        scroll_px.clamp(0.0, max_scroll)
    } else {
        0.0
    }
}

/// Inclusive-exclusive sidebar rows intersecting the list viewport.
/// Drawing and thumbnail prioritisation share this range so a
/// 1000+ item folder never walks/queues the whole playlist just to
/// paint or fill the first screen.
pub fn sidebar_visible_range(
    sidebar: Rect,
    scroll_px: f32,
    row_heights: &[f32],
    scale: f32,
) -> std::ops::Range<usize> {
    let count = row_heights.len();
    if count == 0 {
        return 0..0;
    }
    let view_h = (sidebar.h - sidebar_header_h(scale)).max(0.0);
    let scroll = clamp_scroll(sidebar, scroll_px, row_heights, scale);
    let mut top = 0.0f32;
    let mut first = count - 1;
    let mut last = count;
    for (i, h) in row_heights.iter().enumerate() {
        let h = h.max(1.0);
        if top + h > scroll {
            first = i;
            // Continue to find the first row starting past the view.
            let mut t = top;
            last = count;
            for (j, hj) in row_heights.iter().enumerate().skip(i) {
                if t >= scroll + view_h {
                    last = j;
                    break;
                }
                t += hj.max(1.0);
            }
            break;
        }
        top += h;
    }
    first..last.max(first + 1).min(count)
}

/// Right-edge sidebar scrollbar geometry in the same coordinate
/// space as `sidebar`: `(track, thumb, hit_track)`. The visible
/// thumb is a slim glass pill; `hit_track` is wider so it is
/// easy to grab. Returns None when every row already fits.
pub fn sidebar_scrollbar(
    sidebar: Rect,
    scroll_px: f32,
    row_heights: &[f32],
    scale: f32,
) -> Option<(Rect, Rect, Rect)> {
    let s = sane_scale(scale);
    let content_h = sidebar_content_h(row_heights);
    let view_h = (sidebar.h - sidebar_header_h(scale)).max(0.0);
    if row_heights.is_empty() || content_h <= view_h + 0.5 || view_h <= 0.0 {
        return None;
    }
    let track = Rect::new(
        sidebar.right() - 13.0 * s,
        sidebar.y + sidebar_header_h(scale) + 8.0 * s,
        10.0 * s,
        (sidebar.h - sidebar_header_h(scale) - 16.0 * s).max(0.0),
    );
    if track.h <= 0.0 {
        return None;
    }
    let max_scroll = (content_h - view_h).max(0.0);
    let thumb_h = (track.h * (view_h / content_h))
        .clamp((36.0 * s).min(track.h), track.h);
    let travel = (track.h - thumb_h).max(0.0);
    let frac = if max_scroll > 0.0 {
        clamp_scroll(sidebar, scroll_px, row_heights, scale) / max_scroll
    } else {
        0.0
    };
    let thumb = Rect::new(track.x, track.y + travel * frac, track.w, thumb_h);
    let hit_track = Rect::new(
        sidebar.right() - 18.0 * s,
        track.y,
        18.0 * s,
        track.h,
    );
    Some((track, thumb, hit_track))
}

/// Convert a dragged scrollbar thumb top (same coords as sidebar)
/// back to a clamped sidebar scroll offset. Direct 1:1 mapping:
/// no easing/spring while the pointer is down.
pub fn sidebar_scroll_from_thumb_top(
    sidebar: Rect,
    thumb_top: f32,
    row_heights: &[f32],
    scale: f32,
) -> f32 {
    let Some((track, thumb, _)) =
        sidebar_scrollbar(sidebar, 0.0, row_heights, scale)
    else {
        return 0.0;
    };
    let view_h = (sidebar.h - sidebar_header_h(scale)).max(0.0);
    let max_scroll = (sidebar_content_h(row_heights) - view_h).max(0.0);
    let travel = (track.h - thumb.h).max(0.0);
    if travel <= 0.0 || max_scroll <= 0.0 {
        return 0.0;
    }
    let frac = ((thumb_top - track.y) / travel).clamp(0.0, 1.0);
    frac * max_scroll
}

// ---- context menu ------------------------------------------------------

pub const MENU_W: f32 = 248.0;
pub const MENU_ITEM_H: f32 = 40.0;
pub const MENU_PAD: f32 = 8.0;
pub const MENU_ITEMS: usize = 10; // build-new 17: favorites/favorite/magnifier entries removed (functions kept)

pub fn menu_height(scale: f32) -> f32 {
    (MENU_PAD * 2.0 + MENU_ITEM_H * MENU_ITEMS as f32) * sane_scale(scale)
}

/// Menu rect anchored at the click point, clamped inside the client
/// area (flips left/up near the right/bottom edges).
pub fn menu_rect(client_w: f32, client_h: f32, x: f32, y: f32, scale: f32) -> Rect {
    let s = sane_scale(scale);
    let w = MENU_W * s;
    let h = menu_height(s);
    let margin = 8.0 * s;
    let mut mx = x;
    let mut my = y;
    if mx + w > client_w - margin {
        mx = (x - w).max(margin);
    }
    if my + h > client_h - margin {
        my = (client_h - margin - h).max(margin);
    }
    Rect::new(mx.max(margin), my.max(margin), w, h)
}

pub fn menu_item_at(menu: Rect, px: f32, py: f32, scale: f32) -> Option<usize> {
    if !menu.contains(px, py) {
        return None;
    }
    let s = sane_scale(scale);
    let rel = py - menu.y - MENU_PAD * s;
    if rel < 0.0 {
        return None;
    }
    let idx = (rel / (MENU_ITEM_H * s)) as usize;
    if idx < MENU_ITEMS {
        Some(idx)
    } else {
        None
    }
}

/// Who owns a left click, in strict priority order. This is the
/// single routing decision for button-down; `hit_test` (hover) and
/// `on_left_down` (activation) both derive from it so the visual
/// topmost panel and the input owner can never disagree.
///
/// Order: context menu (absolute owner while open — even over the
/// settings panel it overlaps) > settings panel > everything else
/// (sidebar / control bar / window buttons / video, resolved by
/// the caller's normal hit test). Menu and settings are mutually
/// exclusive in the app (opening one closes the other); the
/// priority here is the belt-and-braces guarantee if both are
/// somehow open, which is exactly the build #9 screenshot: menu
/// over settings, clicks must go to the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickRoute {
    /// On a menu item: activate it.
    MenuItem(usize),
    /// On menu padding: swallow, menu stays open.
    MenuPadding,
    /// Menu open, click outside it: close the menu only.
    MenuDismiss,
    /// Settings open and click inside it (row index if on a row).
    Settings(Option<usize>),
    /// Settings open and click on its header x button.
    SettingsClose,
    /// Settings open, click outside it: close settings only,
    /// swallow the click (never pause / activate underneath).
    SettingsDismiss,
    /// No modal panel claims the click.
    Normal,
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn route_click(
    menu: Option<Rect>,
    settings: Option<Rect>,
    px: f32,
    py: f32,
    scale: f32,
) -> ClickRoute {
    if let Some(menu) = menu {
        if menu.contains(px, py) {
            return match menu_item_at(menu, px, py, scale) {
                Some(i) => ClickRoute::MenuItem(i),
                None => ClickRoute::MenuPadding,
            };
        }
        return ClickRoute::MenuDismiss;
    }
    if let Some(settings) = settings {
        if settings_close_rect(settings, scale).contains(px, py) {
            return ClickRoute::SettingsClose;
        }
        if settings.contains(px, py) {
            return ClickRoute::Settings(settings_row_at(settings, px, py, scale));
        }
        return ClickRoute::SettingsDismiss;
    }
    ClickRoute::Normal
}

/// Input kinds the context menu's modal ownership decides on.
/// User spec (build #10): while the menu is open, only the menu
/// itself responds; a left tap outside it (on the video) exits
/// the menu and does nothing else. Everything else — other
/// buttons, wheel, keys, file drop — is dead until then. Esc is
/// the one retained keyboard exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalInput {
    LeftDown,
    LeftUp,
    RightDown,
    RightUp,
    MiddleDown,
    MiddleUp,
    Wheel,
    KeyEscape,
    KeyOther,
    /// Key release: still processed so a hold-speed engaged
    /// before the menu opened can never stick on.
    KeyUp,
    /// Pointer move: menu hover only, no control highlight,
    /// no UI wake, no window drag.
    MouseMove,
    DropFiles,
}

/// Whether `input` may be processed. With no menu open
/// everything is allowed; with the menu open only the modal
/// exits/hover above are.
pub fn menu_modal_allows(menu_open: bool, input: ModalInput) -> bool {
    if !menu_open {
        return true;
    }
    matches!(
        input,
        ModalInput::LeftDown
            | ModalInput::LeftUp
            | ModalInput::KeyEscape
            | ModalInput::KeyUp
            | ModalInput::MouseMove
    )
}

/// Window drag by left-dragging the video is allowed only from
/// the top 20% of the client area (user spec, build #10), and
/// never in fullscreen. Presses below that band still click
/// (pause / double-click fullscreen); dragging there does
/// nothing at all.
pub fn drag_window_allowed(press_y: f32, client_h: f32, fullscreen: bool) -> bool {
    !fullscreen && client_h > 0.0 && press_y >= 0.0 && press_y < client_h * 0.2
}

/// mpv framedrop policy by playback speed. Normal speed keeps
/// every decoded frame (`vo`: drop only late frames at output).
/// Above 1.5x the decoder itself is the bottleneck (4x of a
/// 120fps file is 480fps of decode), so also drop at the
/// decoder to keep audio and pacing smooth instead of stalling.
pub fn framedrop_mode(speed: f64) -> &'static str {
    if speed > 1.5 {
        "decoder+vo"
    } else {
        "vo"
    }
}

/// Next index for sequential playback: the following item in
/// sidebar (sorted) order, or None after the last one (playback
/// stops on the last frame, like PotPlayer's sequential mode).
pub fn sequential_next(current: Option<usize>, count: usize) -> Option<usize> {
    let next = current? + 1;
    if next < count {
        Some(next)
    } else {
        None
    }
}

/// Sidebar width from a drag of its left edge: logical px, clamped
/// to the settings range. `edge_x` is the pointer x (physical),
/// `client_w` physical, margin applied on the right.
pub fn sidebar_width_from_drag(client_w: f32, edge_x: f32, scale: f32) -> u32 {
    let s = sane_scale(scale);
    let logical = (client_w - PANEL_MARGIN * s - edge_x) / s;
    logical.round().clamp(220.0, 640.0) as u32
}

// ---- folder playlist ---------------------------------------------------

#[derive(Debug, Clone)]
pub struct PlaylistItem {
    pub path: PathBuf,
    pub name: String,
    /// Precomputed lowercase name (build-new 14): name sorts
    /// compare this instead of allocating two Strings per
    /// comparison on a 1000+ item folder.
    pub name_lower: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// build-new 58: live channel stream URL (m3u); None = local file.
    pub url: Option<String>,
}

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "ts", "m2ts", "mts",
    "vob", "ogv", "3gp", "rmvb", "asf", "f4v", "m4s",
];

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Demuxer cache caps (max_bytes, max_back_bytes) by live
/// instance count (build-new 14). Single instance keeps the
/// verified deep HDD cache untouched; only multi-instance
/// shrinks so N windows do not stack 500 MiB each.
pub fn demuxer_caps(instances: usize) -> (u64, u64) {
    match instances {
        0 | 1 => (419_430_400, 104_857_600), // 400 / 100 MiB
        2 => (134_217_728, 33_554_432),      // 128 / 32 MiB
        _ => (67_108_864, 16_777_216),       // 64 / 16 MiB
    }
}

/// Clamp a remembered window rect into a monitor work area
/// (build-new 14). None when the size is unusable; position
/// is pulled fully inside so a disconnected monitor or a
/// resolution change can never strand the window off-screen.
pub fn clamp_window_rect(
    x: i32, y: i32, w: i32, h: i32,
    work: (i32, i32, i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    if w < 320 || h < 240 {
        return None;
    }
    let (wl, wt, wr, wb) = work;
    let w = w.min((wr - wl).max(320));
    let h = h.min((wb - wt).max(240));
    let x = x.clamp(wl, (wr - w).max(wl));
    let y = y.clamp(wt, (wb - h).max(wt));
    Some((x, y, w, h))
}

/// Scan the folder containing `file` for sibling videos, sorted.
pub fn scan_folder(file: &Path, sort: SidebarSort) -> Vec<PlaylistItem> {
    let Some(dir) = file.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<PlaylistItem> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !is_video_file(&path) {
                return None;
            }
            // The directory listing already carries the type; only
            // links need an extra open.
            let kind = entry.file_type().ok()?;
            if !(kind.is_file() || (kind.is_symlink() && path.is_file())) {
                return None;
            }
            let meta = entry.metadata().ok();
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(PlaylistItem {
                name_lower: name.to_lowercase(),
                name,
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                modified: meta.and_then(|m| m.modified().ok()),
                path,
                url: None,
            })
        })
        .collect();
    sort_items(&mut items, sort);
    items
}

/// build-new 58: parse an m3u channel list (read-only live TV).
/// #EXTINF lines carry the channel name after the last comma;
/// the next non-# line is the stream URL. No logo/group handling.
pub fn parse_m3u(text: &str, source: &Path) -> Vec<PlaylistItem> {
    let mut items = Vec::new();
    let mut name: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() { continue; }
        if let Some(rest) = line.strip_prefix("#EXTINF") {
            name = rest.rsplit(',').next().map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());
            continue;
        }
        if line.starts_with('#') { continue; }
        let url = line.to_string();
        let label = name.take().unwrap_or_else(|| url.clone());
        items.push(PlaylistItem {
            name_lower: label.to_lowercase(),
            name: label,
            size: 0,
            modified: None,
            path: source.to_path_buf(),
            url: Some(url),
        });
    }
    items
}

pub fn sort_items(items: &mut [PlaylistItem], sort: SidebarSort) {
    match sort {
        SidebarSort::NaturalAsc => items.sort_by(|a, b| natural_cmp(&a.name, &b.name)),
        SidebarSort::NameAsc => items.sort_by(|a, b| a.name_lower.cmp(&b.name_lower)),
        SidebarSort::NameDesc => items.sort_by(|a, b| b.name_lower.cmp(&a.name_lower)),
        SidebarSort::ModifiedAsc => items.sort_by_key(|i| i.modified),
        SidebarSort::ModifiedDesc => items.sort_by(|a, b| b.modified.cmp(&a.modified)),
        SidebarSort::SizeAsc => items.sort_by_key(|i| i.size),
        SidebarSort::SizeDesc => items.sort_by(|a, b| b.size.cmp(&a.size)),
    }
}

pub fn next_sort(sort: SidebarSort) -> SidebarSort {
    match sort {
        SidebarSort::NaturalAsc => SidebarSort::NameAsc,
        SidebarSort::NameAsc => SidebarSort::NameDesc,
        SidebarSort::NameDesc => SidebarSort::ModifiedDesc,
        SidebarSort::ModifiedDesc => SidebarSort::ModifiedAsc,
        SidebarSort::ModifiedAsc => SidebarSort::SizeDesc,
        SidebarSort::SizeDesc => SidebarSort::SizeAsc,
        SidebarSort::SizeAsc => SidebarSort::NaturalAsc,
    }
}

pub fn sort_label(sort: SidebarSort) -> &'static str {
    match sort {
        SidebarSort::NaturalAsc => "自然序",
        SidebarSort::NameAsc => "名称 ↑",
        SidebarSort::NameDesc => "名称 ↓",
        SidebarSort::ModifiedAsc => "时间 ↑",
        SidebarSort::ModifiedDesc => "时间 ↓",
        SidebarSort::SizeAsc => "大小 ↑",
        SidebarSort::SizeDesc => "大小 ↓",
    }
}

/// Natural sort: embedded digit runs compare numerically ("ep2" < "ep10").
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (mut na, mut nb) = (0u64, 0u64);
            while i < a.len() && a[i].is_ascii_digit() {
                na = na.saturating_mul(10).saturating_add((a[i] - b'0') as u64);
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                nb = nb.saturating_mul(10).saturating_add((b[j] - b'0') as u64);
                j += 1;
            }
            match na.cmp(&nb) {
                Ordering::Equal => continue,
                other => return other,
            }
        }
        let (ca, cb) = (a[i].to_ascii_lowercase(), b[j].to_ascii_lowercase());
        match ca.cmp(&cb) {
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
            other => return other,
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, size: u64) -> PlaylistItem {
        PlaylistItem { path: PathBuf::from(name), name_lower: name.to_lowercase(), name: name.to_string(), size, modified: None, url: None }
    }

    #[test]
    fn demuxer_caps_single_unchanged_multi_shrinks() {
        assert_eq!(demuxer_caps(1), (419_430_400, 104_857_600));
        assert!(demuxer_caps(2).0 < demuxer_caps(1).0);
        assert!(demuxer_caps(5).0 < demuxer_caps(2).0);
    }

    #[test]
    fn clamp_window_rect_pulls_inside_work_area() {
        let work = (0, 0, 2560, 1400);
        assert_eq!(clamp_window_rect(100, 50, 1280, 720, work), Some((100, 50, 1280, 720)));
        assert_eq!(clamp_window_rect(4000, -500, 1280, 720, work), Some((1280, 0, 1280, 720)));
        assert_eq!(clamp_window_rect(0, 0, 100, 100, work), None);
        // Second monitor to the left (negative coords) stays put.
        assert_eq!(clamp_window_rect(-2000, 100, 1280, 720, (-2560, 0, 0, 1400)),
                   Some((-2000, 100, 1280, 720)));
    }

    #[test]
    fn name_sort_uses_precomputed_lowercase() {
        let mut items = vec![item("B.mp4", 0), item("a.mp4", 0), item("C.mp4", 0)];
        sort_items(&mut items, SidebarSort::NameAsc);
        assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
                   ["a.mp4", "B.mp4", "C.mp4"]);
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    #[test]
    fn layout_panels_inside_client() {
        let l = compute_layout(1600.0, 900.0, 340.0, 1.0);
        assert!(l.control_bar.right() <= 1600.0 && l.control_bar.bottom() <= 900.0);
        assert!(l.sidebar.right() <= 1600.0);
        assert!(l.capsule.x >= 0.0 && l.settings.bottom() <= 900.0);
        // modernz margin 20; window bar top-right, capsule height.
        assert_eq!(l.capsule.x, 20.0);
        assert_eq!(l.window_bar.right(), 1600.0 - 20.0);
        assert_eq!(l.window_bar.y, l.capsule.y);
        assert_eq!(l.window_bar.h, l.capsule.h);
        assert!(!overlaps(l.capsule, l.window_bar));
        // Settings never overlaps the sidebar or the control bar.
        assert!(!overlaps(l.settings, l.sidebar));
        assert!(!overlaps(l.settings, l.control_bar));
        assert!(l.settings.right() <= l.sidebar.x);
        let c = control_layout(l.control_bar, 1.0);
        assert!(c.progress.w > 100.0);
        assert!(c.time_left.right() <= c.progress.x && c.progress.right() <= c.time_right.x);
        assert!(c.title.bottom() <= c.progress.y && c.progress.bottom() <= c.play.y);
        // Right cluster order: favorites, speed, eye, list;
        // 40pt targets, no overlaps, shared row center.
        assert!(c.favorites.right() <= c.speed.x && !overlaps(c.favorites, c.speed));
        assert!(c.speed.right() <= c.auto_hide.x && !overlaps(c.speed, c.auto_hide));
        assert!(c.auto_hide.right() <= c.sidebar_toggle.x);
        assert_eq!((c.favorites.w, c.favorites.h), (80.0, 36.0));
        assert_eq!(c.auto_hide.w, 40.0);
        assert_eq!(c.favorites.y + c.favorites.h / 2.0, c.play.y + c.play.h / 2.0);
        assert_eq!(c.auto_hide.y + c.auto_hide.h / 2.0, c.play.y + c.play.h / 2.0);
        assert!(!overlaps(c.favorites, c.next));
        let w = window_control_layout(l.window_bar, 1.0);
        assert!(w.min.x >= l.window_bar.x && w.close.right() <= l.window_bar.right());
        assert!(!overlaps(w.min, w.max) && !overlaps(w.max, w.close));
    }

    #[test]
    fn layout_scales_with_dpi() {
        let l1 = compute_layout(1600.0, 900.0, 340.0, 1.0);
        let l2 = compute_layout(3200.0, 1800.0, 340.0, 2.0);
        // Same logical window at 200%: every rect doubles.
        for (a, b) in [
            (l1.control_bar, l2.control_bar),
            (l1.sidebar, l2.sidebar),
            (l1.capsule, l2.capsule),
            (l1.settings, l2.settings),
            (l1.window_bar, l2.window_bar),
        ] {
            assert!((b.x - a.x * 2.0).abs() < 0.01, "{a:?} vs {b:?}");
            assert!((b.y - a.y * 2.0).abs() < 0.01, "{a:?} vs {b:?}");
            assert!((b.w - a.w * 2.0).abs() < 0.01, "{a:?} vs {b:?}");
            assert!((b.h - a.h * 2.0).abs() < 0.01, "{a:?} vs {b:?}");
        }
        let c2 = control_layout(l2.control_bar, 2.0);
        assert_eq!(c2.play.w, 96.0);
        assert_eq!(c2.fullscreen.w, 80.0);
        let w2 = window_control_layout(l2.window_bar, 2.0);
        assert_eq!(w2.close.w, 72.0);
        assert!(w2.close.right() <= l2.window_bar.right());
        // 150% on a smaller physical window: still no overlaps.
        let l = compute_layout(1920.0, 1080.0, 340.0, 1.5);
        assert_eq!(l.window_bar.w, 132.0 * 1.5);
        assert!(!overlaps(l.capsule, l.window_bar));
        assert!(!overlaps(l.settings, l.sidebar));
        assert!(l.control_bar.bottom() <= 1080.0);
    }

    #[test]
    fn capsule_shrinks_before_window_bar() {
        // Narrow window: capsule gives up width, never overlaps.
        let l = compute_layout(800.0, 600.0, 340.0, 1.0);
        assert!(!overlaps(l.capsule, l.window_bar));
        assert!(l.capsule.right() < l.window_bar.x);
        let l = compute_layout(800.0, 600.0, 340.0, 2.0);
        assert!(!overlaps(l.capsule, l.window_bar));
    }

    #[test]
    fn track_fraction_clamps() {
        let t = Rect::new(100.0, 0.0, 200.0, 10.0);
        assert_eq!(track_fraction(t, 50.0), 0.0);
        assert_eq!(track_fraction(t, 200.0), 0.5);
        assert_eq!(track_fraction(t, 400.0), 1.0);
    }

    #[test]
    fn natural_sort_orders_numbers() {
        let mut items = vec![item("ep10.mp4", 1), item("ep2.mp4", 1), item("ep1.mp4", 1)];
        sort_items(&mut items, SidebarSort::NaturalAsc);
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["ep1.mp4", "ep2.mp4", "ep10.mp4"]);
    }

    #[test]
    fn size_sort_desc() {
        let mut items = vec![item("a.mp4", 10), item("b.mp4", 99), item("c.mp4", 50)];
        sort_items(&mut items, SidebarSort::SizeDesc);
        assert_eq!(items[0].name, "b.mp4");
        assert_eq!(items[2].name, "a.mp4");
    }

    #[test]
    fn sidebar_hit_and_scroll() {
        let sb = Rect::new(1000.0, 76.0, 340.0, 600.0);
        // Variable heights: alternating short/tall rows.
        let heights: Vec<f32> = (0..20).map(|i| if i % 2 == 0 { 60.0 } else { 180.0 }).collect();
        assert_eq!(sidebar_item_at(sb, 0.0, 1100.0, 76.0 + SIDEBAR_HEADER_H + 5.0, &heights, 1.0), Some(0));
        assert_eq!(sidebar_item_at(sb, 0.0, 1100.0, 76.0 + SIDEBAR_HEADER_H + 65.0, &heights, 1.0), Some(1));
        assert_eq!(sidebar_item_at(sb, 0.0, 1100.0, 80.0, &heights, 1.0), None); // header
        assert_eq!(sidebar_item_at(sb, 0.0, 100.0, 300.0, &heights, 1.0), None); // outside
        let s = scroll_to_visible(sb, 0.0, 19, &heights, 1.0);
        assert!(s > 0.0);
        assert_eq!(sidebar_item_at(sb, s, 1100.0, sb.bottom() - 5.0, &heights, 1.0), Some(19));
        assert_eq!(clamp_scroll(sb, 1e9, &heights, 1.0), s);
        assert_eq!(clamp_scroll(sb, -5.0, &heights, 1.0), 0.0);
        // Visible range follows variable heights.
        let range = sidebar_visible_range(sb, 0.0, &heights, 1.0);
        assert_eq!(range.start, 0);
        assert!(range.end < 20);
    }

    #[test]
    fn sidebar_hit_and_scroll_scaled() {
        // Same logical sidebar at 200%: header/item heights double.
        let sb = Rect::new(2000.0, 152.0, 680.0, 1200.0);
        let header = sidebar_header_h(2.0);
        assert_eq!(header, SIDEBAR_HEADER_H * 2.0);
        let heights = vec![SIDEBAR_ITEM_H * 2.0; 20];
        assert_eq!(sidebar_item_at(sb, 0.0, 2200.0, sb.y + header + 10.0, &heights, 2.0), Some(0));
        assert_eq!(
            sidebar_item_at(sb, 0.0, 2200.0, sb.y + header + SIDEBAR_ITEM_H * 2.0 + 10.0, &heights, 2.0),
            Some(1)
        );
        assert_eq!(sidebar_item_at(sb, 0.0, 2200.0, sb.y + header - 2.0, &heights, 2.0), None);
        let s = scroll_to_visible(sb, 0.0, 19, &heights, 2.0);
        assert_eq!(sidebar_item_at(sb, s, 2200.0, sb.bottom() - 10.0, &heights, 2.0), Some(19));
        assert_eq!(clamp_scroll(sb, 1e9, &heights, 2.0), s);
        // Bad scale values fall back to 1.0.
        assert_eq!(sane_scale(0.0), 1.0);
        assert_eq!(sane_scale(f32::NAN), 1.0);
    }

    #[test]
    fn menu_clamps_inside_client() {
        let m = menu_rect(1600.0, 900.0, 1550.0, 850.0, 1.0);
        assert!(m.right() <= 1600.0 && m.bottom() <= 900.0);
        assert_eq!(menu_item_at(m, m.x + 10.0, m.y + MENU_PAD + 5.0, 1.0), Some(0));
        assert_eq!(menu_item_at(m, m.x + 10.0, m.bottom() - MENU_PAD - 5.0, 1.0), Some(MENU_ITEMS - 1));
        assert_eq!(menu_item_at(m, 0.0, 0.0, 1.0), None);
        let m2 = menu_rect(1600.0, 900.0, 100.0, 100.0, 1.0);
        assert_eq!((m2.x, m2.y), (100.0, 100.0));
    }

    #[test]
    fn menu_hit_geometry_scales() {
        // Same logical click point at 100% / 150% / 200% must land
        // on the same item, and the drawn row centers must hit.
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let m = menu_rect(1920.0 * scale, 1080.0 * scale, 400.0 * scale, 300.0 * scale, scale);
            assert_eq!(m.w, MENU_W * scale);
            assert_eq!(m.h, menu_height(scale));
            for i in 0..MENU_ITEMS {
                let cy = m.y + (MENU_PAD + MENU_ITEM_H * i as f32 + MENU_ITEM_H / 2.0) * scale;
                assert_eq!(menu_item_at(m, m.x + m.w / 2.0, cy, scale), Some(i), "scale {scale} item {i}");
            }
            // Padding above the first item and outside the rect: no item.
            assert_eq!(menu_item_at(m, m.x + m.w / 2.0, m.y + 2.0 * scale, scale), None);
            assert_eq!(menu_item_at(m, m.x - 1.0, m.y + m.h / 2.0, scale), None);
            assert_eq!(menu_item_at(m, m.right() + 1.0, m.y + m.h / 2.0, scale), None);
        }
        // Menu flipped at the bottom-right corner still hits.
        let m = menu_rect(1600.0, 900.0, 1590.0, 890.0, 1.5);
        assert!(m.right() <= 1600.0 && m.bottom() <= 900.0);
        assert_eq!(menu_item_at(m, m.x + 10.0, m.bottom() - MENU_PAD * 1.5 - 5.0, 1.5), Some(MENU_ITEMS - 1));
    }

    #[test]
    fn menu_owns_clicks_over_settings() {
        // Build #9 screenshot geometry: menu overlapping the
        // settings panel. Every point inside the menu must route
        // to the menu, never to the settings rows underneath.
        let settings = Rect::new(700.0, 300.0, SETTINGS_W, SETTINGS_H);
        let menu = menu_rect(1600.0, 900.0, 650.0, 380.0, 1.0);
        for i in 0..MENU_ITEMS {
            let cy = menu.y + MENU_PAD + MENU_ITEM_H * i as f32 + MENU_ITEM_H / 2.0;
            assert_eq!(
                route_click(Some(menu), Some(settings), menu.x + menu.w / 2.0, cy, 1.0),
                ClickRoute::MenuItem(i),
                "item {i} must belong to the menu even over settings"
            );
        }
        // Menu padding swallows; outside the menu dismisses it,
        // even when the outside point is on the settings panel.
        assert_eq!(
            route_click(Some(menu), Some(settings), menu.x + 4.0, menu.y + 4.0, 1.0),
            ClickRoute::MenuPadding
        );
        assert_eq!(
            route_click(Some(menu), Some(settings), settings.x + 200.0, settings.y + 100.0, 1.0),
            ClickRoute::MenuDismiss
        );
        assert_eq!(
            route_click(Some(menu), Some(settings), 100.0, 100.0, 1.0),
            ClickRoute::MenuDismiss
        );
        // No menu: settings rows route to settings; elsewhere normal.
        assert_eq!(
            route_click(None, Some(settings), settings.x + 50.0,
                settings.y + SETTINGS_HEADER_H + SETTINGS_ROW_H * 2.0 + 5.0, 1.0),
            ClickRoute::Settings(Some(2))
        );
        assert_eq!(
            route_click(None, Some(settings), settings.x + 50.0, settings.y + 10.0, 1.0),
            ClickRoute::Settings(None)
        );
        assert_eq!(route_click(None, Some(settings), 10.0, 10.0, 1.0), ClickRoute::SettingsDismiss);
        assert_eq!(route_click(None, None, 10.0, 10.0, 1.0), ClickRoute::Normal);
        // Same overlap at 150% DPI.
        let s = 1.5;
        let settings2 = Rect::new(700.0 * s, 300.0 * s, SETTINGS_W * s, SETTINGS_H * s);
        let menu2 = menu_rect(1600.0 * s, 900.0 * s, 650.0 * s, 380.0 * s, s);
        let cy = menu2.y + (MENU_PAD + MENU_ITEM_H * 8.0 + MENU_ITEM_H / 2.0) * s;
        assert_eq!(
            route_click(Some(menu2), Some(settings2), menu2.x + menu2.w / 2.0, cy, s),
            ClickRoute::MenuItem(8)
        );
    }

    #[test]
    fn settings_row_centers_hit_their_own_row() {
        // Draw/hit share settings_row_rect: every drawn row center
        // must route to its own index at every DPI scale (build
        // #22 log: clicks meant for amf_frc row 2 landed on
        // thumbnail row 4 in the user's report).
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let settings = Rect::new(0.0, 0.0, SETTINGS_W * scale, SETTINGS_H * scale);
            for row in 0..SETTINGS_ROWS {
                let r = settings_row_rect(settings, row, scale);
                assert_eq!(
                    route_click(None, Some(settings), r.x + r.w / 2.0, r.y + r.h / 2.0, scale),
                    ClickRoute::Settings(Some(row)),
                    "scale {scale} row {row}"
                );
            }
        }
    }

    #[test]
    fn thumb_keeps_native_aspect_whole_frame() {
        // Stacked Huge, sidebar 500 wide: content width 456.
        // 16:9 -> height exactly width/aspect, whole frame.
        let (w, h) = sidebar_thumb_size(500.0, ThumbSize::Huge, Some(16.0 / 9.0), 1.0);
        assert!((w - 456.0).abs() < 0.01);
        assert!((h - 456.0 * 9.0 / 16.0).abs() < 0.01);
        assert!((w / h - 16.0 / 9.0).abs() < 0.001);
        // 4:3 and 21:9 likewise exact.
        for aspect in [4.0 / 3.0, 21.0 / 9.0] {
            let (w, h) = sidebar_thumb_size(500.0, ThumbSize::Huge, Some(aspect), 1.0);
            assert!((w / h - aspect).abs() < 0.001, "aspect {aspect}");
            assert!((w - 456.0).abs() < 0.01);
        }
        // Portrait 9:16 hits the height cap: both axes shrink
        // together, aspect still exact, never cropped/stretched.
        let (w, h) = sidebar_thumb_size(500.0, ThumbSize::Huge, Some(9.0 / 16.0), 1.0);
        assert_eq!(h, 420.0);
        assert!((w / h - 9.0 / 16.0).abs() < 0.001);
        assert!(w < 456.0);
        // Unknown aspect: 16:9 placeholder.
        let (w, h) = sidebar_thumb_size(500.0, ThumbSize::Huge, None, 1.0);
        assert!((w / h - 16.0 / 9.0).abs() < 0.001);
        // Row height grows with portrait, shrinks with ultrawide.
        let wide = sidebar_row_height(500.0, ThumbSize::Huge, true, true, Some(21.0 / 9.0), 1.0);
        let std = sidebar_row_height(500.0, ThumbSize::Huge, true, true, Some(16.0 / 9.0), 1.0);
        let tall = sidebar_row_height(500.0, ThumbSize::Huge, true, true, Some(9.0 / 16.0), 1.0);
        assert!(wide < std && std < tall);
        // Side-by-side sizes keep native aspect too.
        let (w, h) = sidebar_thumb_size(500.0, ThumbSize::Medium, Some(4.0 / 3.0), 1.0);
        assert_eq!(w, 80.0);
        assert!((h - 60.0).abs() < 0.01);
    }

    #[test]
    fn sidebar_scrollbar_geometry_and_drag_mapping() {
        let sb = Rect::new(1000.0, 76.0, 340.0, 600.0);
        // Everything fits: no scrollbar.
        assert!(sidebar_scrollbar(sb, 0.0, &[SIDEBAR_ITEM_H; 3], 1.0).is_none());
        let heights = vec![178.0; 1164];
        // 1164 rows: thumb is minimum-size, pinned top at scroll 0
        // and bottom at max scroll; drag mapping round-trips.
        let (track, thumb, hit) =
            sidebar_scrollbar(sb, 0.0, &heights, 1.0).unwrap();
        assert_eq!(thumb.y, track.y);
        assert_eq!(thumb.h, 36.0);
        assert!(hit.w > thumb.w && hit.contains(thumb.x + 1.0, thumb.y + 1.0));
        let max = clamp_scroll(sb, 1e9, &heights, 1.0);
        let (_, thumb_end, _) = sidebar_scrollbar(sb, max, &heights, 1.0).unwrap();
        assert!((thumb_end.bottom() - track.bottom()).abs() < 0.01);
        assert_eq!(sidebar_scroll_from_thumb_top(sb, track.y, &heights, 1.0), 0.0);
        assert!((sidebar_scroll_from_thumb_top(sb, thumb_end.y, &heights, 1.0) - max).abs() < 0.01);
        // Out-of-range drags clamp instead of overscrolling.
        assert_eq!(sidebar_scroll_from_thumb_top(sb, -9999.0, &heights, 1.0), 0.0);
        assert!((sidebar_scroll_from_thumb_top(sb, 99999.0, &heights, 1.0) - max).abs() < 0.01);
        // Visible range is a small window, not the whole folder.
        let range = sidebar_visible_range(sb, 0.0, &heights, 1.0);
        assert_eq!(range.start, 0);
        assert!(range.end - range.start <= 5);
        let range = sidebar_visible_range(sb, max, &heights, 1.0);
        assert_eq!(range.end, 1164);
    }

    #[test]
    fn sequential_next_stops_at_last() {
        assert_eq!(sequential_next(Some(0), 3), Some(1));
        assert_eq!(sequential_next(Some(1), 3), Some(2));
        assert_eq!(sequential_next(Some(2), 3), None);
        assert_eq!(sequential_next(None, 3), None);
        assert_eq!(sequential_next(Some(0), 0), None);
        assert_eq!(sequential_next(Some(0), 1), None);
    }

    #[test]
    fn sidebar_drag_width_clamps() {
        // client 1600, margin 20: edge at 1240 -> width 340 logical.
        assert_eq!(sidebar_width_from_drag(1600.0, 1240.0, 1.0), 340);
        assert_eq!(sidebar_width_from_drag(1600.0, 1590.0, 1.0), 220);
        assert_eq!(sidebar_width_from_drag(1600.0, 0.0, 1.0), 640);
        assert_eq!(sidebar_width_from_drag(3200.0, 2480.0, 2.0), 340);
    }

    #[test]
    fn video_extension_filter() {
        assert!(is_video_file(Path::new("a.MKV")));
        assert!(is_video_file(Path::new("a.mp4")));
        assert!(is_video_file(Path::new("a.m4s")));
        assert!(!is_video_file(Path::new("a.txt")));
        assert!(!is_video_file(Path::new("noext")));
    }

    #[test]
    fn menu_is_fully_modal() {
        use ModalInput::*;
        let all = [
            LeftDown, LeftUp, RightDown, RightUp, MiddleDown, MiddleUp,
            Wheel, KeyEscape, KeyOther, KeyUp, MouseMove, DropFiles,
        ];
        // No menu: everything works.
        for input in all {
            assert!(menu_modal_allows(false, input), "{input:?} without menu");
        }
        // Menu open: only left click (item/dismiss), Esc, key
        // release (hold-speed safety) and hover move survive.
        for input in [LeftDown, LeftUp, KeyEscape, KeyUp, MouseMove] {
            assert!(menu_modal_allows(true, input), "{input:?} with menu");
        }
        for input in [RightDown, RightUp, MiddleDown, MiddleUp, Wheel, KeyOther, DropFiles] {
            assert!(!menu_modal_allows(true, input), "{input:?} must be dead with menu open");
        }
    }

    #[test]
    fn window_drag_only_from_top_fifth() {
        // 1000px tall client: band is y in [0, 200).
        assert!(drag_window_allowed(0.0, 1000.0, false));
        assert!(drag_window_allowed(199.9, 1000.0, false));
        assert!(!drag_window_allowed(200.0, 1000.0, false));
        assert!(!drag_window_allowed(999.0, 1000.0, false));
        assert!(!drag_window_allowed(-1.0, 1000.0, false));
        // Fullscreen never drags, even from the top.
        assert!(!drag_window_allowed(10.0, 1000.0, true));
        // Degenerate height never drags.
        assert!(!drag_window_allowed(0.0, 0.0, false));
    }

    #[test]
    fn settings_close_and_dismiss_routing() {
        let settings = Rect::new(700.0, 300.0, SETTINGS_W, SETTINGS_H);
        let close = settings_close_rect(settings, 1.0);
        assert_eq!(
            route_click(None, Some(settings), close.x + close.w / 2.0, close.y + close.h / 2.0, 1.0),
            ClickRoute::SettingsClose
        );
        // Anywhere outside the open settings panel dismisses it.
        assert_eq!(
            route_click(None, Some(settings), settings.x - 5.0, settings.y + 100.0, 1.0),
            ClickRoute::SettingsDismiss
        );
    }

    #[test]
    fn stacked_thumb_tiers_differ_by_width() {
        // Build #21: ExtraLarge and Huge both spanned content
        // width, so 16:9 rows were identical. Now XL is 72%.
        let xl = sidebar_thumb_slot_w(420.0, ThumbSize::ExtraLarge, 1.0);
        let huge = sidebar_thumb_slot_w(420.0, ThumbSize::Huge, 1.0);
        assert!(huge - xl > 80.0, "xl={xl} huge={huge}");
        let (xl_w, xl_h) = sidebar_thumb_size(420.0, ThumbSize::ExtraLarge, Some(16.0/9.0), 1.0);
        let (huge_w, huge_h) = sidebar_thumb_size(420.0, ThumbSize::Huge, Some(16.0/9.0), 1.0);
        assert!(huge_w > xl_w && huge_h > xl_h);
        assert!((xl_w / xl_h - 16.0 / 9.0).abs() < 0.01);
    }

    #[test]
    fn autoscroll_velocity_deadzone_and_cap() {
        assert_eq!(autoscroll_velocity(0.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(14.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(-14.0, 1.0), 0.0);
        let slow = autoscroll_velocity(40.0, 1.0);
        let fast = autoscroll_velocity(160.0, 1.0);
        assert!(slow > 0.0 && fast > slow * 3.0, "slow={slow} fast={fast}");
        assert_eq!(autoscroll_velocity(-160.0, 1.0), -fast);
        assert!(autoscroll_velocity(5000.0, 1.0) <= 2400.0);
        // DPI: same logical offset, physical velocity scales.
        assert!((autoscroll_velocity(80.0, 2.0) - 2.0 * slow).abs() < 0.01);
    }

    #[test]
    fn autoscroll_velocity_smooths_with_inertia() {
        // Ramps up gradually, decays to exact zero in deadzone.
        let mut v = 0.0;
        for _ in 0..10 {
            v = autoscroll_smooth_velocity(v, 1000.0, 0.016);
        }
        assert!(v > 500.0 && v < 1000.0, "v={v}");
        for _ in 0..60 {
            v = autoscroll_smooth_velocity(v, 0.0, 0.016);
        }
        assert_eq!(v, 0.0);
        assert_eq!(autoscroll_smooth_velocity(f32::NAN, 42.0, 0.016), 42.0);
    }

    #[test]
    fn favorite_btn_rect_persisted_and_clamped() {
        let def = Rect::new(20.0, 76.0, 46.0, 46.0);
        // Default when unset.
        assert_eq!(favorite_btn_rect(def, -1.0, -1.0, 46.0, 1280.0, 720.0, 1.0).x, 20.0);
        // Persisted logical pos/size at 150% DPI.
        let r = favorite_btn_rect(def, 100.0, 50.0, 60.0, 1920.0, 1080.0, 1.5);
        assert_eq!((r.x, r.y, r.w), (150.0, 75.0, 90.0));
        // Clamped inside client; size clamped 28..120.
        let r = favorite_btn_rect(def, 5000.0, -5.0, 999.0, 800.0, 600.0, 1.0);
        assert_eq!((r.x, r.w), (680.0, 120.0));
        assert!(r.bottom() <= 600.0);
    }

    #[test]
    fn ui_scale_unifies_window_and_fullscreen() {
        // 720p window vs 1440p fullscreen at 100% DPI: UI is
        // physically larger in fullscreen, same proportion tier.
        let win = ui_scale(1.0, 1280.0, 720.0);
        let full = ui_scale(1.0, 2560.0, 1440.0);
        // Windowed floor: 720p UI/fonts stay readable (was 0.70).
        assert!((win - 0.92).abs() < 0.01, "win={win}");
        // Fullscreen cap: 1440p not bloated (was 1.33).
        assert!((full - 1.18).abs() < 0.01, "full={full}");
        assert_eq!(ui_scale(1.0, 1920.0, 1080.0), 1.0);
        // DPI still multiplies; degenerate size falls back.
        assert!((ui_scale(1.5, 2880.0, 1620.0) - 1.5).abs() < 0.01);
        assert_eq!(ui_scale(1.5, 0.0, 0.0), 1.5);
        // Narrow-tall window hits the same readable floor.
        assert!((ui_scale(1.0, 700.0, 1400.0) - 0.92).abs() < 0.01);
    }

    #[test]
    fn favorite_btn_ratio_keeps_relative_spot() {
        let def = Rect::new(20.0, 76.0, 46.0, 46.0);
        // Same ratio, windowed vs fullscreen: same fraction.
        let a = favorite_btn_rect_ratio(def, 0.1, 0.8, 46.0, 1280.0, 720.0, 0.7);
        let b = favorite_btn_rect_ratio(def, 0.1, 0.8, 46.0, 2560.0, 1440.0, 1.33);
        assert!((a.x / 1280.0 - 0.1).abs() < 0.001);
        assert!((b.x / 2560.0 - 0.1).abs() < 0.001);
        assert!((a.y / 720.0 - 0.8).abs() < 0.001);
        assert!((b.y / 1440.0 - 0.8).abs() < 0.001);
        // Unset ratio = default; extreme ratio clamps inside.
        assert_eq!(favorite_btn_rect_ratio(def, -1.0, -1.0, 46.0, 1280.0, 720.0, 1.0).x, 20.0);
        let c = favorite_btn_rect_ratio(def, 1.0, 1.0, 46.0, 800.0, 600.0, 1.0);
        assert!(c.right() <= 800.0 && c.bottom() <= 600.0);
    }

    #[test]
    fn sidebar_edge_reveal_logic() {
        let sb = Rect::new(1500.0, 76.0, 340.0, 800.0);
        // Disabled: never.
        assert!(!sidebar_edge_reveal(false, false, 1919.0, 400.0, 1920.0, sb, 1.0));
        // Enabled + edge strip in band: reveal.
        assert!(sidebar_edge_reveal(true, false, 1918.0, 400.0, 1920.0, sb, 1.0));
        // Not at edge / above band (window buttons) / below: no.
        assert!(!sidebar_edge_reveal(true, false, 1800.0, 400.0, 1920.0, sb, 1.0));
        // 16px strip: 1905 triggers, 1903 does not (windowed-safe).
        assert!(sidebar_edge_reveal(true, false, 1905.0, 400.0, 1920.0, sb, 1.0));
        assert!(!sidebar_edge_reveal(true, false, 1903.0, 400.0, 1920.0, sb, 1.0));
        assert!(!sidebar_edge_reveal(true, false, 1919.0, 30.0, 1920.0, sb, 1.0));
        assert!(!sidebar_edge_reveal(true, false, 1919.0, 900.0, 1920.0, sb, 1.0));
        // Revealed: stays inside + hysteresis apron, retracts left/below.
        assert!(sidebar_edge_reveal(true, true, 1600.0, 400.0, 1920.0, sb, 1.0));
        assert!(sidebar_edge_reveal(true, true, 1490.0, 400.0, 1920.0, sb, 1.0));
        assert!(!sidebar_edge_reveal(true, true, 1400.0, 400.0, 1920.0, sb, 1.0));
        assert!(!sidebar_edge_reveal(true, true, 1600.0, 900.0, 1920.0, sb, 1.0));
    }

    #[test]
    fn window_edge_reveal_logic() {
        // Window bar at right margin: x 1748..1880, y 20..60.
        let wb = Rect::new(1748.0, 20.0, 132.0, 40.0);
        // Inside bar / apron left+below / NC border (negative y): reveal.
        assert!(window_edge_reveal(1800.0, 40.0, wb, 1.0));
        assert!(window_edge_reveal(1735.0, 40.0, wb, 1.0));
        assert!(window_edge_reveal(1800.0, 73.0, wb, 1.0));
        assert!(window_edge_reveal(1919.0, -5.0, wb, 1.0));
        // Left of apron / below apron (sidebar band): no.
        assert!(!window_edge_reveal(1733.0, 40.0, wb, 1.0));
        assert!(!window_edge_reveal(1800.0, 75.0, wb, 1.0));
        assert!(!window_edge_reveal(960.0, 40.0, wb, 1.0));
    }

    #[test]
    fn control_suite_position_logic() {
        // 1920x1080-ish layout at scale 1.
        let layout = Layout {
            control_bar: Rect::new(20.0, 940.0, 1880.0, 120.0),
            sidebar: Rect::new(1560.0, 76.0, 340.0, 800.0),
            capsule: Rect::new(20.0, 20.0, 420.0, 40.0),
            settings: Rect::new(20.0, 76.0, 320.0, 764.0),
            favorite_btn: Rect::new(20.0, 76.0, 46.0, 46.0),
            settings_btn: Rect::new(20.0, 134.0, 46.0, 46.0),
            window_bar: Rect::new(1768.0, 20.0, 132.0, 40.0),
            stats: Rect::new(20.0, 140.0, 420.0, 520.0),
        };
        // Wake: bottom strip only, including past the client
        // bottom (NC resize border) at any x.
        assert!(control_suite_wake(960.0, 924.0, &layout, 1.0));
        assert!(control_suite_wake(960.0, 1079.0, &layout, 1.0));
        assert!(control_suite_wake(1919.0, 1088.0, &layout, 1.0));
        assert!(!control_suite_wake(960.0, 923.0, &layout, 1.0));
        // Capsule / star / window buttons never wake.
        assert!(!control_suite_wake(100.0, 40.0, &layout, 1.0));
        assert!(!control_suite_wake(43.0, 99.0, &layout, 1.0));
        assert!(!control_suite_wake(1834.0, 40.0, &layout, 1.0));
        // Keep: every suite surface plus its 14px apron.
        assert!(control_suite_keep(960.0, 1000.0, &layout, 1.0, true));
        assert!(control_suite_keep(100.0, 40.0, &layout, 1.0, true));
        assert!(control_suite_keep(100.0, 73.0, &layout, 1.0, true)); // capsule apron
        assert!(control_suite_keep(43.0, 99.0, &layout, 1.0, true));
        assert!(control_suite_keep(1834.0, 40.0, &layout, 1.0, true));
        assert!(control_suite_keep(1919.0, -5.0, &layout, 1.0, true)); // NC corner
        // Star keeps only when a file is loaded (it is hidden
        // otherwise, so its rect is plain video).
        assert!(!control_suite_keep(43.0, 99.0, &layout, 1.0, false));
        // Gear keeps (never wakes) like the star.
        assert!(control_suite_keep(43.0, 157.0, &layout, 1.0, false));
        assert!(!control_suite_wake(43.0, 157.0, &layout, 1.0));
        // Sidebar does NOT keep the suite up.
        assert!(!control_suite_keep(1700.0, 400.0, &layout, 1.0, true));
        // Plain video keeps nothing.
        assert!(!control_suite_keep(960.0, 540.0, &layout, 1.0, true));
        assert!(!control_suite_keep(100.0, 75.0, &layout, 1.0, true));
        // Scale multiplies zones and aprons.
        assert!(control_suite_wake(960.0, 940.0 - 32.0, &layout, 2.0));
        assert!(!control_suite_wake(960.0, 940.0 - 33.0, &layout, 2.0));
        assert!(control_suite_keep(100.0, 87.0, &layout, 2.0, true));
        assert!(!control_suite_keep(100.0, 89.0, &layout, 2.0, true));
    }

    #[test]
    #[test]
    fn magnifier_diameter_caps_at_window() {
        assert_eq!(magnifier_diameter(360.0, 1.0, 2560.0, 1440.0), 360.0);
        assert_eq!(magnifier_diameter(1600.0, 1.0, 1280.0, 720.0), 1280.0);
        assert_eq!(magnifier_diameter(10.0, 1.0, 2560.0, 1440.0), 160.0);
    }

    #[test]
    fn anim_mode_segments_and_duration_rows() {
        // build-new 23: three segments inside the panel at any
        // scale, centres hit their own mode, Apple reports but
        // its slider is disabled.
        for s in [0.7, 1.0, 1.5, 2.0] {
            let settings = Rect::new(0.0, 0.0, SETTINGS_W * s, SETTINGS_H * s);
            let modes = [PopupAnimMode::Normal, PopupAnimMode::Dust, PopupAnimMode::Apple];
            for (i, mode) in modes.iter().enumerate() {
                let r = anim_mode_segment_rect(settings, i, s);
                assert!(r.x >= 0.0 && r.right() <= settings.w, "s={s} seg={i}");
                assert_eq!(
                    anim_mode_segment_at(settings, r.x + r.w / 2.0, r.y + r.h / 2.0, s),
                    Some(*mode), "s={s} seg={i}");
            }
            assert_eq!(anim_mode_segment_at(settings, 4.0 * s, 4.0 * s, s), None);
        }
        assert!(is_slider_row(GLASS_NORMAL_DURATION_ROW));
        assert!(is_slider_row(GLASS_DUST_DURATION_ROW));
        assert!(is_slider_row(GLASS_APPLE_DURATION_ROW));
        assert!(!is_slider_row(GLASS_ANIM_MODE_ROW));
        assert!(is_enabled_slider_row(GLASS_NORMAL_DURATION_ROW));
        assert!(is_enabled_slider_row(GLASS_DUST_DURATION_ROW));
        assert!(is_enabled_slider_row(GLASS_APPLE_DURATION_ROW));
        assert_eq!(GLASS_PAGE_ROWS, 11);
    }

    #[test]
    fn short_settings_panel_scrolls_without_squeezing() {
        for (h, s) in [(480.0, 1.0), (560.0, 1.5), (400.0, 0.7)] {
            let panel = Rect::new(0.0, 0.0, SETTINGS_W * s, h);
            assert_eq!(settings_row_pitch(panel, s), settings_row_h(s));
            let view = settings_scrolled(panel, settings_max_scroll(h, SETTINGS_ROWS, s));
            let last = settings_row_rect(view, SETTINGS_ROWS - 1, s);
            assert!(settings_in_view(panel, last.y + last.h / 2.0, s), "h={h} s={s}");
            assert_eq!(settings_row_at(view, last.x + 1.0, last.y + 1.0, s), Some(SETTINGS_ROWS - 1));
        }
        assert_eq!(settings_max_scroll(SETTINGS_H, SETTINGS_ROWS, 1.0), 0.0);
    }

    #[test]
    fn stats_rows_never_truncate() {
        // 22 rows in a short panel at 150% DPI: row height shrinks
        // so header + all rows fit inside the panel.
        for (h, rows, s) in [(548.0, 22, 1.0), (400.0, 22, 1.5), (300.0, 22, 2.0)] {
            let row_h = stats_row_h(h, rows, s);
            assert!(50.0 * s + rows as f32 * row_h <= h - 8.0 * s + 0.01,
                "rows must fit: h={h} rows={rows} s={s} row_h={row_h}");
        }
        assert_eq!(stats_row_h(548.0, 10, 1.0), 23.0);
    }

    #[test]
    fn speed_capped_at_3x() {
        assert_eq!(clamp_speed(4.0), 3.0);
        assert_eq!(clamp_speed(3.0), 3.0);
        assert_eq!(clamp_speed(1.0), 1.0);
        assert_eq!(clamp_speed(f64::NAN), 1.0);
    }

    #[test]
    fn framedrop_escalates_at_high_speed() {
        assert_eq!(framedrop_mode(0.5), "vo");
        assert_eq!(framedrop_mode(1.0), "vo");
        assert_eq!(framedrop_mode(1.5), "vo");
        assert_eq!(framedrop_mode(2.0), "decoder+vo");
        assert_eq!(framedrop_mode(4.0), "decoder+vo");
        assert_eq!(framedrop_mode(8.0), "decoder+vo");
    }

    #[test]
    fn size_formatting() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }


    #[test]
    fn seek_knob_radius_states() {
        assert!(seek_knob_radius(1.0, false, false) < seek_knob_radius(1.0, true, false));
        assert!(seek_knob_radius(1.0, true, false) < seek_knob_radius(1.0, true, true));
        assert_eq!(seek_knob_radius(2.0, false, false), 16.0);
    }

    #[test]
    #[test]
    fn backdrop_rows_render_scale() {
        // 50% on 1440p = build-new 9 baseline; 100% sharp native.
        assert_eq!(backdrop_rows(1440, 0.5), (270, 720));
        assert_eq!(backdrop_rows(1440, 1.0), (540, 1440));
        assert_eq!(backdrop_rows(1080, 0.75), (304, 810));
        assert_eq!(backdrop_rows(1440, 0.1), (270, 720));
        assert_eq!(backdrop_rows(1440, f64::NAN), (270, 720));
    }

    fn glass_tint_alpha_default_and_bounds() {
        assert!((glass_tint_alpha(0.38) - 0.106).abs() < 0.01);
        assert_eq!(glass_tint_alpha(0.0), 0.0);
        assert!(glass_tint_alpha(0.95) <= 0.65);
        assert!(glass_tint_alpha(0.0) < glass_tint_alpha(0.95));
        assert_eq!(glass_concentration(0.0), 0.0);
        assert_eq!(glass_concentration(9.0), 0.95);
    }
    #[test]
    fn settings_anchors_beside_gear() {
        let btn = Rect::new(20.0, 130.0, 46.0, 46.0);
        let r = anchored_settings_rect(btn, (320.0, 650.0), (1600.0, 1000.0), 880.0, 1.0);
        assert_eq!((r.x, r.y), (20.0, 186.0));
        // Gear near bottom: flips above.
        let btn = Rect::new(1500.0, 800.0, 46.0, 46.0);
        let r = anchored_settings_rect(btn, (320.0, 700.0), (1600.0, 1000.0), 880.0, 1.0);
        assert!(r.y + r.h <= 880.0 && r.x + r.w <= 1588.0, "{r:?}");
        assert!(r.y < btn.y);
    }

}
