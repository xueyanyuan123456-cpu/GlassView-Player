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
            Self::Large => Self::Small,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "小",
            Self::Medium => "中",
            Self::Large => "大",
        }
    }
    /// Logical thumbnail width / sidebar row height per size.
    pub fn thumb_w(self) -> f32 {
        match self {
            Self::Small => 56.0,
            Self::Medium => 80.0,
            Self::Large => 112.0,
        }
    }
    pub fn row_h(self) -> f32 {
        match self {
            Self::Small => 52.0,
            Self::Medium => 66.0,
            Self::Large => 82.0,
        }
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
    /// Playback volume 0..=130 (mpv scale).
    pub volume: f64,
    pub muted: bool,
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
            volume: 100.0,
            muted: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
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

    /// Clamp values coming from disk / UI into sane ranges.
    pub fn sanitized(mut self) -> Self {
        self.hold_speed = self.hold_speed.clamp(0.25, 8.0);
        self.click_seek_seconds = self.click_seek_seconds.clamp(0.5, 120.0);
        self.sidebar_width_px = self.sidebar_width_px.clamp(200, 640);
        self.volume = self.volume.clamp(0.0, 130.0);
        if !matches!(self.amf_frc_profile.as_str(), "auto" | "low" | "high" | "super") {
            self.amf_frc_profile = "auto".to_string();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(s.hold_speed, 8.0);
        assert_eq!(s.click_seek_seconds, 0.5);
        assert_eq!(s.sidebar_width_px, 200);
        assert_eq!(s.volume, 130.0);
        assert_eq!(s.amf_frc_profile, "auto");
    }

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default().sanitized();
        assert_eq!(s.hold_speed, 2.0);
        assert!(!s.amf_frc_enabled);
    }
}
