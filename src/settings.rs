//! User settings, stored as JSON in `data/config/settings.json`.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarSort {
    NameAsc,
    NameDesc,
    ModifiedAsc,
    ModifiedDesc,
    SizeAsc,
    SizeDesc,
    NaturalAsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThumbSize {
    Small,
    Medium,
    Large,
    ExtraLarge,
    Huge,
}

/// What happens when the current video ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackMode {
    /// Play the folder list in sidebar order; stop after the last.
    Sequential,
    /// Loop the current video forever.
    LoopOne,
}

impl Default for PlaybackMode {
    fn default() -> Self {
        Self::Sequential
    }
}

impl PlaybackMode {
    pub fn toggled(self) -> Self {
        match self {
            Self::Sequential => Self::LoopOne,
            Self::LoopOne => Self::Sequential,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Sequential => "顺序播放",
            Self::LoopOne => "单视频循环",
        }
    }
}

/// Popup (menu/settings) open/close animation family
/// (build-new 23). Apple is the liquid-glass morph with a
/// neck, reserved for build-new 24+ via a temporary overlay;
/// until then it is greyed out in settings and `effective`
/// falls back to Normal so a hand-edited config cannot break.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PopupAnimMode {
    Normal,
    Dust,
    Apple,
}

impl Default for PopupAnimMode {
    fn default() -> Self {
        Self::Normal
    }
}

impl PopupAnimMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "普通动画",
            Self::Dust => "消散动画",
            Self::Apple => "Apple动画",
        }
    }
    /// Mode actually played in this build.
    pub fn effective(self) -> Self {
        self
    }
}

impl Default for ThumbSize {
    fn default() -> Self {
        Self::Medium
    }
}

impl ThumbSize {
    pub fn next(self) -> Self {
        match self {
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large => Self::ExtraLarge,
            Self::ExtraLarge => Self::Huge,
            Self::Huge => Self::Small,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "小",
            Self::Medium => "中",
            Self::Large => "大",
            Self::ExtraLarge => "特大",
            Self::Huge => "超大",
        }
    }
    /// Logical thumbnail width (side-by-side sizes) per size.
    /// Stacked sizes span the row width instead; see `stacked`.
    pub fn thumb_w(self) -> f32 {
        match self {
            Self::Small => 56.0,
            Self::Medium => 80.0,
            Self::Large => 124.0,
            Self::ExtraLarge | Self::Huge => 0.0,
        }
    }
    /// Extra-large sizes put the thumbnail full-width on top with
    /// the text lines below, so the image can actually get big
    /// without squeezing the filename into a sliver.
    pub fn stacked(self) -> bool {
        matches!(self, Self::ExtraLarge | Self::Huge)
    }
}

impl Default for SidebarSort {
    fn default() -> Self {
        Self::NaturalAsc
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Speed applied while the right mouse button is held down.
    pub hold_speed: f64,
    /// Seconds skipped by a single left/right click (seek back / forward).
    pub click_seek_seconds: f64,
    /// AMD Frame Rate Conversion filter (`amf_frc`). Default off.
    pub amf_frc_enabled: bool,
    /// amf_frc quality profile: auto | low | high | super.
    pub amf_frc_profile: String,
    /// Right sidebar (folder playlist) visibility and ordering.
    pub sidebar_visible: bool,
    pub sidebar_sort: SidebarSort,
    pub sidebar_width_px: u32,
    /// Sidebar thumbnail size and which text lines rows show.
    pub thumb_size: ThumbSize,
    pub show_filename: bool,
    pub show_file_size: bool,
    /// Sequential (folder order) vs single-video loop.
    pub playback_mode: PlaybackMode,
    /// Sidebar mouse-wheel scroll distance multiplier (1 = base
    /// 72 logical px per notch). Settings cycles 1/1.5/2/3/5.
    pub wheel_scroll_multiplier: f64,
    /// Playback volume 0..=130 (mpv scale).
    pub volume: f64,
    pub muted: bool,
    /// Floating favorite button position/size, LOGICAL px
    /// (QuickView drag-to-move + wheel-to-resize). x/y < 0 =
    /// default top-left spot; size is the square edge.
    pub favorite_btn_x: f32,
    pub favorite_btn_y: f32,
    pub favorite_btn_size: f32,
    /// Favorite button top-left as a FRACTION of the client
    /// size (0..=1). Windowed/fullscreen/DPI changes keep the
    /// button at the same relative spot instead of the same
    /// absolute logical px (which drifted onto the control
    /// bar in fullscreen). < 0 = unset (migrate from x/y or
    /// use the default spot).
    pub favorite_btn_x_ratio: f32,
    pub favorite_btn_y_ratio: f32,
    /// Floating settings (gear) button, same model as the
    /// favorite star (build-new 24): drag to move, wheel to
    /// resize, ratio position, < 0 = default spot under star.
    pub settings_btn_x: f32,
    pub settings_btn_y: f32,
    pub settings_btn_size: f32,
    pub settings_btn_x_ratio: f32,
    pub settings_btn_y_ratio: f32,
    /// Start window-fullscreen (maximized into the work area,
    /// taskbar kept; QuickView option). Not true fullscreen.
    pub start_fullscreen: bool,
    /// Seconds of pointer inactivity before the UI (and the
    /// cursor) auto-hide. Settings cycles fixed steps.
    pub ui_hide_seconds: f64,
    /// Dark-base concentration 0..=2 (displayed 0..=200%,
    /// default 38%). Build-new 7: rendering maps this to a
    /// very low actual tint so glass stays transparent; the
    /// shader brightness dimming keeps white text readable.
    pub glass_opacity: f64,
    /// Rim lens strength 0..=2 (1 = ModernGlass-like).
    pub glass_refraction: f64,
    /// Rim colour fringing 0..=1.
    pub glass_dispersion: f64,
    /// 0 = clear glass, 0.6 = blurred, 1 = heavily frosted.
    pub glass_frost: f64,
    /// Backdrop render scale 0.5..=1.0 of window height
    /// (build-new 10): sharp texture rows = window_h * scale,
    /// blurred rows keep the 270:720 ratio. 50% on a 1440p
    /// window reproduces build-new 9's 270/720 rows exactly;
    /// 100% samples sharp at native window height.
    pub glass_render_scale: f64,
    /// Sidebar stays on screen regardless of auto-hide.
    pub sidebar_pinned: bool,
    /// Favorite star stays on screen regardless of UI hide
    /// (build-new 83, middle-click the star to toggle).
    pub favorite_pinned: bool,
    /// Popup animation family (build-new 23): normal slide/fade,
    /// dust assemble/dissolve, or Apple morph (reserved).
    /// No migration from the old menu_dust toggle (user
    /// regenerates config); unknown old fields are ignored.
    pub popup_anim_mode: PopupAnimMode,
    /// Normal animation duration in seconds, 0.10..=0.60.
    pub normal_anim_duration: f64,
    /// Dust assemble/dissolve duration in seconds, 0.3..=2.0
    /// (0.55 reproduces build-new 20/21 close exactly).
    pub dust_duration: f64,
    /// Apple morph duration in seconds (reserved, build-new 24+).
    pub apple_anim_duration: f64,
    /// Control-bar auto-hide mode (build-new 5): UI hides and
    /// only reappears while the pointer is at the bottom of
    /// the client area. Toggled by the eye button left of the
    /// speed pill; persisted across restarts.
    pub control_autohide: bool,
    /// Last windowed position/size (build-new 14), physical px.
    /// w/h <= 0 = never saved. Fullscreen/maximized/minimized
    /// closes never overwrite it, so it always holds a normal
    /// window rect. Stored in data/config/settings.json.
    pub window_x: i32,
    pub window_y: i32,
    pub window_w: i32,
    pub window_h: i32,
    /// Subtitles shown (build-new 16). Track choice itself is
    /// per-file in mpv; external subs auto-load (sub-auto=fuzzy).
    pub subtitle_enabled: bool,
    /// Magnifier (build-new 16): shape/size/zoom persist; the
    /// on/off state is session-only so it never covers the
    /// video unexpectedly at startup.
    pub magnifier_square: bool,
    /// Lens diameter, logical px (slider up to very large).
    pub magnifier_size: f64,
    pub magnifier_zoom: f64,
    /// Keep sidebar thumbnails on disk (data/cache/thumbs).
    pub thumb_disk_cache: bool,
    /// Selected favorites folder (data/<name>.txt).
    pub favorites_name: String,
    /// Seconds of video the player may buffer ahead in RAM.
    pub cache_secs: f64,
    /// Thumbnail disk cache budget in MB (100-500).
    pub thumb_cache_mb: f64,
    /// Letterbox/pillarbox fill colour as hex "#RRGGBB"
    /// (build-new 55). Hand-edited in settings.json only;
    /// invalid values fall back to black. Restart to apply.
    pub letterbox_color: String,
    /// Live rewind memory cap in GB (2-20, build-new 61).
    pub live_rewind_gb: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hold_speed: 2.0,
            click_seek_seconds: 5.0,
            amf_frc_enabled: false,
            amf_frc_profile: "auto".to_string(),
            sidebar_visible: true,
            sidebar_sort: SidebarSort::default(),
            sidebar_width_px: 320,
            thumb_size: ThumbSize::default(),
            show_filename: true,
            show_file_size: true,
            playback_mode: PlaybackMode::default(),
            wheel_scroll_multiplier: 1.0,
            volume: 100.0,
            muted: false,
            favorite_btn_x: -1.0,
            favorite_btn_y: -1.0,
            favorite_btn_size: 46.0,
            favorite_btn_x_ratio: -1.0,
            favorite_btn_y_ratio: -1.0,
            settings_btn_x: -1.0,
            settings_btn_y: -1.0,
            settings_btn_size: 46.0,
            settings_btn_x_ratio: -1.0,
            settings_btn_y_ratio: -1.0,
            start_fullscreen: false,
            ui_hide_seconds: 2.6,
            glass_opacity: 0.38,
            glass_refraction: 1.0,
            glass_dispersion: 0.2,
            glass_frost: 0.6,
            glass_render_scale: 0.5,
            sidebar_pinned: false,
            favorite_pinned: false,
            popup_anim_mode: PopupAnimMode::Normal,
            normal_anim_duration: 0.28,
            dust_duration: 0.55,
            apple_anim_duration: 0.35,
            control_autohide: false,
            window_x: 0,
            window_y: 0,
            window_w: 0,
            window_h: 0,
            subtitle_enabled: true,
            magnifier_square: false,
            magnifier_size: 360.0,
            magnifier_zoom: 2.0,
            thumb_disk_cache: true,
            favorites_name: crate::favorites::DEFAULT_FOLDER.to_string(),
            cache_secs: 60.0,
            thumb_cache_mb: 500.0,
            letterbox_color: "#000000".to_string(),
            live_rewind_gb: 10.0,
        }
    }
}

/// Wheel-distance steps cycled by the settings row.
pub const WHEEL_SCROLL_STEPS: [f64; 5] = [1.0, 1.5, 2.0, 3.0, 5.0];

/// UI auto-hide steps (seconds) cycled by the settings row.
pub const UI_HIDE_STEPS: [f64; 6] = [1.0, 2.0, 2.6, 4.0, 6.0, 10.0];

pub fn next_ui_hide(current: f64) -> f64 {
    let i = UI_HIDE_STEPS
        .iter()
        .position(|v| (*v - current).abs() < 0.01)
        .unwrap_or(1);
    UI_HIDE_STEPS[(i + 1) % UI_HIDE_STEPS.len()]
}

pub fn next_wheel_scroll(current: f64) -> f64 {
    let i = WHEEL_SCROLL_STEPS
        .iter()
        .position(|v| (*v - current).abs() < 0.01)
        .unwrap_or(0);
    WHEEL_SCROLL_STEPS[(i + 1) % WHEEL_SCROLL_STEPS.len()]
}

/// Parse "#RRGGBB" or "RRGGBB" (build-new 55).
pub fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let hex = text.trim().strip_prefix('#').unwrap_or(text.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            // Notepad may prepend a UTF-8 BOM.
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        // Multi-instance safe: write a per-process temp file in the
        // same folder, then rename over settings.json. Rename is
        // atomic on Windows, so a concurrent instance never reads a
        // half-written file; last writer wins.
        let tmp = path.with_extension(format!("json.tmp{}", std::process::id()));
        std::fs::write(&tmp, text)?;
        match std::fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    /// Write only the fields changed since `base` over what is on
    /// disk, so one instance does not revert another's changes.
    pub fn save_merged(&self, base: &Self, path: &Path) -> std::io::Result<()> {
        let disk = match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                Ok(disk) => disk,
                // Damaged file: keep a copy, then rewrite from memory.
                Err(_) => {
                    std::fs::copy(path, path.with_extension("json.bad"))?;
                    self.clone()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.clone(),
            // Unreadable right now: never overwrite with defaults.
            Err(e) => return Err(e),
        };
        let mut out = serde_json::to_value(&disk)?;
        let mine = serde_json::to_value(self)?;
        let base = serde_json::to_value(base)?;
        if let (Some(out), Some(mine)) = (out.as_object_mut(), mine.as_object()) {
            for (key, value) in mine {
                if base.get(key) != Some(value) {
                    out.insert(key.clone(), value.clone());
                }
            }
        }
        let merged: Self = serde_json::from_value(out)?;
        merged.sanitized().save(path)
    }

    /// Clamp values coming from disk / UI into sane ranges.
    pub fn sanitized(mut self) -> Self {
        self.thumb_cache_mb = if self.thumb_cache_mb.is_finite() { self.thumb_cache_mb.clamp(100.0, 500.0) } else { 500.0 };
        self.cache_secs = if self.cache_secs.is_finite() { self.cache_secs.clamp(10.0, 600.0) } else { 60.0 };
        self.live_rewind_gb = if self.live_rewind_gb.is_finite() { self.live_rewind_gb.clamp(2.0, 20.0) } else { 10.0 };
        // Speed cap is 3x (user decision build #13: 4x could not be
        // made smooth on this hardware); old configs with 4.0
        // migrate down here on load.
        self.hold_speed = if self.hold_speed.is_finite() { self.hold_speed.clamp(0.25, 3.0) } else { 2.0 };
        self.click_seek_seconds = if self.click_seek_seconds.is_finite() { self.click_seek_seconds.clamp(1.0, 120.0) } else { 5.0 };
        self.sidebar_width_px = self.sidebar_width_px.clamp(200, 640);
        self.volume = self.volume.clamp(0.0, 130.0);
        self.wheel_scroll_multiplier = if self.wheel_scroll_multiplier.is_finite() {
            self.wheel_scroll_multiplier.clamp(0.1, 10.0)
        } else {
            1.0
        };
        self.favorite_btn_size = if self.favorite_btn_size.is_finite() {
            self.favorite_btn_size.clamp(28.0, 120.0)
        } else {
            46.0
        };
        for v in [&mut self.favorite_btn_x, &mut self.favorite_btn_y] {
            if !v.is_finite() {
                *v = -1.0;
            }
        }
        self.settings_btn_size = if self.settings_btn_size.is_finite() {
            self.settings_btn_size.clamp(28.0, 120.0)
        } else {
            46.0
        };
        for v in [&mut self.settings_btn_x, &mut self.settings_btn_y] {
            if !v.is_finite() {
                *v = -1.0;
            }
        }
        for v in [&mut self.settings_btn_x_ratio, &mut self.settings_btn_y_ratio] {
            if !v.is_finite() || *v < 0.0 {
                *v = -1.0;
            } else {
                *v = v.clamp(0.0, 1.0);
            }
        }
        for v in [&mut self.favorite_btn_x_ratio, &mut self.favorite_btn_y_ratio] {
            if !v.is_finite() || *v < 0.0 {
                *v = -1.0;
            } else {
                *v = v.clamp(0.0, 1.0);
            }
        }
        self.ui_hide_seconds = if self.ui_hide_seconds.is_finite() {
            self.ui_hide_seconds.clamp(0.5, 30.0)
        } else {
            2.6
        };
        let ranged = |v: f64, max: f64, default: f64| {
            if v.is_finite() { v.clamp(0.0, max) } else { default }
        };
        self.glass_refraction = ranged(self.glass_refraction, 2.0, 1.0);
        self.glass_dispersion = ranged(self.glass_dispersion, 1.0, 0.2);
        self.glass_frost = ranged(self.glass_frost, 1.0, 0.6);
        self.glass_opacity = ranged(self.glass_opacity, 0.95, 0.38);
        self.glass_render_scale = if self.glass_render_scale.is_finite() {
            self.glass_render_scale.clamp(0.5, 1.0)
        } else { 0.5 };
        if self.window_w < 320 || self.window_h < 240 {
            self.window_w = 0;
            self.window_h = 0;
        }
        self.magnifier_size = if self.magnifier_size.is_finite() {
            self.magnifier_size.clamp(160.0, 1600.0)
        } else { 360.0 };
        self.magnifier_zoom = if self.magnifier_zoom.is_finite() {
            self.magnifier_zoom.clamp(1.5, 4.0)
        } else { 2.0 };
        self.normal_anim_duration = if self.normal_anim_duration.is_finite() {
            self.normal_anim_duration.clamp(0.10, 0.60)
        } else { 0.28 };
        self.dust_duration = if self.dust_duration.is_finite() {
            self.dust_duration.clamp(0.3, 2.0)
        } else { 0.55 };
        self.apple_anim_duration = if self.apple_anim_duration.is_finite() {
            self.apple_anim_duration.clamp(0.10, 1.0)
        } else { 0.35 };
        if !matches!(self.amf_frc_profile.as_str(), "auto" | "low" | "high" | "super") {
            self.amf_frc_profile = "auto".to_string();
        }
        self.letterbox_color = match parse_hex_color(&self.letterbox_color) {
            Some((r, g, b)) => format!("#{r:02x}{g:02x}{b:02x}"),
            None => "#000000".to_string(),
        };
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_merged_keeps_other_instance_changes() {
        let dir = std::env::temp_dir().join(format!("gv-merge-{}", std::process::id()));
        let file = dir.join("settings.json");
        let base = Settings::default();
        // Another instance changed the volume after we loaded.
        Settings { volume: 40.0, ..base.clone() }.save(&file).unwrap();
        Settings { hold_speed: 3.0, ..base.clone() }.save_merged(&base, &file).unwrap();
        let got = Settings::load(&file);
        assert_eq!((got.volume, got.hold_speed), (40.0, 3.0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_merged_backs_up_damaged_file() {
        let dir = std::env::temp_dir().join(format!("gv-bad-{}", std::process::id()));
        let file = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, "{broken").unwrap();
        let mine = Settings { volume: 40.0, ..Settings::default() };
        mine.save_merged(&Settings::default(), &file).unwrap();
        assert_eq!(std::fs::read_to_string(file.with_extension("json.bad")).unwrap(), "{broken");
        assert_eq!(Settings::load(&file).volume, 40.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sanitized_clamps_out_of_range() {
        let s = Settings {
            hold_speed: 100.0,
            click_seek_seconds: 0.0,
            sidebar_width_px: 10,
            volume: 999.0,
            amf_frc_profile: "bogus".to_string(),
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(s.hold_speed, 3.0);
        assert_eq!(s.click_seek_seconds, 1.0);
        assert_eq!(s.sidebar_width_px, 200);
        assert_eq!(s.volume, 130.0);
        assert_eq!(s.amf_frc_profile, "auto");
    }

    #[test]
    fn letterbox_color_parse_and_fallback() {
        assert_eq!(parse_hex_color("#1a1a2e"), Some((0x1a, 0x1a, 0x2e)));
        assert_eq!(parse_hex_color("FF8800"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("red"), None);
        let s = Settings { letterbox_color: "#ABCDEF".into(), ..Settings::default() }.sanitized();
        assert_eq!(s.letterbox_color, "#abcdef");
        let s = Settings { letterbox_color: "bogus".into(), ..Settings::default() }.sanitized();
        assert_eq!(s.letterbox_color, "#000000");
        assert_eq!(Settings::default().letterbox_color, "#000000");
    }

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default().sanitized();
        assert_eq!(s.hold_speed, 2.0);
        assert!(!s.amf_frc_enabled);
        assert_eq!(s.playback_mode, PlaybackMode::Sequential);
    }

    #[test]
    fn wheel_scroll_steps_cycle_and_clamp() {
        assert_eq!(next_wheel_scroll(1.0), 1.5);
        assert_eq!(next_wheel_scroll(5.0), 1.0);
        assert_eq!(next_wheel_scroll(99.0), 1.5);
        let s = Settings { wheel_scroll_multiplier: 99.0, ..Settings::default() }.sanitized();
        assert_eq!(s.wheel_scroll_multiplier, 10.0);
        let s = Settings { wheel_scroll_multiplier: f64::NAN, ..Settings::default() }.sanitized();
        assert_eq!(s.wheel_scroll_multiplier, 1.0);
    }

    #[test]
    fn ui_hide_steps_cycle_and_clamp() {
        assert_eq!(next_ui_hide(2.6), 4.0);
        assert_eq!(next_ui_hide(10.0), 1.0);
        assert_eq!(next_ui_hide(99.0), 2.6);
        let s = Settings { ui_hide_seconds: f64::NAN, ..Settings::default() }.sanitized();
        assert_eq!(s.ui_hide_seconds, 2.6);
        let s = Settings {
            favorite_btn_x_ratio: 7.0,
            favorite_btn_y_ratio: f32::NAN,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(s.favorite_btn_x_ratio, 1.0);
        assert_eq!(s.favorite_btn_y_ratio, -1.0);
        assert!(!Settings::default().start_fullscreen);
    }

    #[test]
    fn glass_opacity_default_and_clamp() {
        assert_eq!(Settings::default().glass_opacity, 0.38);
        assert_eq!(Settings { glass_opacity: 9.0, ..Settings::default() }.sanitized().glass_opacity, 0.95);
        assert_eq!(Settings { glass_opacity: f64::NAN, ..Settings::default() }.sanitized().glass_opacity, 0.38);
        assert_eq!(Settings::default().glass_render_scale, 0.5);
        assert_eq!(Settings { glass_render_scale: 9.0, ..Settings::default() }.sanitized().glass_render_scale, 1.0);
        assert_eq!(Settings { glass_render_scale: 0.1, ..Settings::default() }.sanitized().glass_render_scale, 0.5);
        assert_eq!(Settings { glass_render_scale: f64::NAN, ..Settings::default() }.sanitized().glass_render_scale, 0.5);
    }

    #[test]
    fn magnifier_defaults_and_clamp() {
        let d = Settings::default();
        assert!(d.subtitle_enabled && !d.magnifier_square);
        assert_eq!((d.magnifier_size, d.magnifier_zoom), (360.0, 2.0));
        let s = Settings { magnifier_size: 99999.0, magnifier_zoom: f64::NAN, ..d }.sanitized();
        assert_eq!((s.magnifier_size, s.magnifier_zoom), (1600.0, 2.0));
    }

    #[test]
    fn popup_anim_defaults_clamp_and_old_config() {
        let d = Settings::default();
        assert_eq!(d.popup_anim_mode, PopupAnimMode::Normal);
        assert_eq!((d.normal_anim_duration, d.dust_duration, d.apple_anim_duration),
                   (0.28, 0.55, 0.35));
        let s = Settings {
            normal_anim_duration: 9.0,
            dust_duration: 0.1,
            apple_anim_duration: f64::NAN,
            ..Settings::default()
        }.sanitized();
        assert_eq!((s.normal_anim_duration, s.dust_duration, s.apple_anim_duration),
                   (0.60, 0.3, 0.35));
        let s = Settings { normal_anim_duration: 0.0, ..Settings::default() }.sanitized();
        assert_eq!(s.normal_anim_duration, 0.10);
        // Old config (build-new 22): menu_dust is unknown now and
        // ignored, new fields take defaults, loading never fails.
        let old: Settings = serde_json::from_str(r#"{"menu_dust":true}"#).unwrap();
        assert_eq!(old.popup_anim_mode, PopupAnimMode::Normal);
        assert_eq!(old.sanitized().dust_duration, 0.55);
        // Hand-edited Apple mode loads but plays as Normal in 23.
        let apple: Settings =
            serde_json::from_str(r#"{"popup_anim_mode":"apple"}"#).unwrap();
        assert_eq!(apple.popup_anim_mode, PopupAnimMode::Apple);
        assert_eq!(apple.popup_anim_mode.effective(), PopupAnimMode::Apple);
        assert_eq!(PopupAnimMode::Dust.effective(), PopupAnimMode::Dust);
        // Floating gear defaults + clamp (build-new 24).
        assert_eq!((d.settings_btn_size, d.settings_btn_x_ratio), (46.0, -1.0));
        let s = Settings {
            settings_btn_size: 999.0,
            settings_btn_x_ratio: 7.0,
            settings_btn_y_ratio: f32::NAN,
            ..Settings::default()
        }.sanitized();
        assert_eq!((s.settings_btn_size, s.settings_btn_x_ratio, s.settings_btn_y_ratio),
                   (120.0, 1.0, -1.0));
    }

    #[test]
    fn thumb_size_cycle_and_stacked() {
        let mut t = ThumbSize::Small;
        let mut labels = vec![t.label()];
        for _ in 0..4 {
            t = t.next();
            labels.push(t.label());
        }
        assert_eq!(labels, ["小", "中", "大", "特大", "超大"]);
        assert_eq!(t.next(), ThumbSize::Small);
        assert!(ThumbSize::ExtraLarge.stacked() && ThumbSize::Huge.stacked());
        assert!(!ThumbSize::Large.stacked());
        assert_eq!(PlaybackMode::Sequential.toggled(), PlaybackMode::LoopOne);
    }
}
