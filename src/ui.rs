//! Pure UI logic: layout, hit testing, folder playlist and sorting.
//!
//! No Win32 types here so everything is unit-testable on any host.
//! Coordinates are client-area pixels (f32), origin top-left.

use crate::settings::SidebarSort;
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
}

/// Layout of the floating glass panels for a given client size.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub control_bar: Rect,
    pub sidebar: Rect,
    pub capsule: Rect,
    pub settings: Rect,
}

pub const CONTROL_BAR_H: f32 = 64.0;
pub const PANEL_MARGIN: f32 = 18.0;
pub const SIDEBAR_TOP: f32 = 76.0;
pub const SIDEBAR_BOTTOM_GAP: f32 = 96.0;
pub const CAPSULE_H: f32 = 40.0;
pub const SETTINGS_W: f32 = 320.0;
pub const SETTINGS_H: f32 = 300.0;

pub fn compute_layout(client_w: f32, client_h: f32, sidebar_width: f32) -> Layout {
    let bar_w = (client_w - PANEL_MARGIN * 2.0).clamp(320.0, 1180.0);
    let control_bar = Rect::new(
        (client_w - bar_w) / 2.0,
        client_h - PANEL_MARGIN - CONTROL_BAR_H,
        bar_w,
        CONTROL_BAR_H,
    );
    let sb_w = sidebar_width.clamp(220.0, (client_w * 0.6).max(220.0));
    let sidebar = Rect::new(
        client_w - PANEL_MARGIN - sb_w,
        SIDEBAR_TOP,
        sb_w,
        (client_h - SIDEBAR_TOP - SIDEBAR_BOTTOM_GAP).max(160.0),
    );
    let capsule = Rect::new(PANEL_MARGIN, PANEL_MARGIN, (client_w * 0.42).clamp(220.0, 520.0), CAPSULE_H);
    let settings = Rect::new(
        (client_w - SETTINGS_W - PANEL_MARGIN).max(PANEL_MARGIN),
        (client_h - SETTINGS_H - PANEL_MARGIN - CONTROL_BAR_H - 12.0).max(PANEL_MARGIN),
        SETTINGS_W.min(client_w - PANEL_MARGIN * 2.0),
        SETTINGS_H,
    );
    Layout { control_bar, sidebar, capsule, settings }
}

/// Sub-rects inside the control bar (absolute client coordinates).
#[derive(Debug, Clone, Copy)]
pub struct ControlLayout {
    pub play: Rect,
    pub prev: Rect,
    pub next: Rect,
    pub progress: Rect,
    pub volume: Rect,
    pub speed: Rect,
    pub sidebar_toggle: Rect,
    pub settings_btn: Rect,
    pub fullscreen: Rect,
}

pub fn control_layout(bar: Rect) -> ControlLayout {
    let cy = bar.y + bar.h / 2.0;
    let btn = |x: f32, size: f32| Rect::new(x, cy - size / 2.0, size, size);
    let play = btn(bar.x + 14.0, 44.0);
    let prev = btn(play.right() + 4.0, 36.0);
    let next = btn(prev.right() + 2.0, 36.0);
    // Right cluster, laid out from the right edge.
    let fullscreen = btn(bar.right() - 14.0 - 36.0, 36.0);
    let settings_btn = btn(fullscreen.x - 40.0, 36.0);
    let sidebar_toggle = btn(settings_btn.x - 40.0, 36.0);
    let speed = Rect::new(sidebar_toggle.x - 58.0, cy - 16.0, 52.0, 32.0);
    let volume = Rect::new(speed.x - 104.0, cy - 14.0, 96.0, 28.0);
    // Time labels sit between next and progress; reserve 118px.
    let progress = Rect::new(
        next.right() + 118.0,
        cy - 14.0,
        (volume.x - 12.0 - (next.right() + 118.0)).max(60.0),
        28.0,
    );
    ControlLayout { play, prev, next, progress, volume, speed, sidebar_toggle, settings_btn, fullscreen }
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
    SidebarToggle,
    SettingsButton,
    Fullscreen,
    SidebarItem(usize),
    SidebarSort,
    SidebarClose,
    SettingsRow(usize),
    Panel, // inside a glass panel but not on a control: swallow the click
}

pub const SIDEBAR_HEADER_H: f32 = 64.0;
pub const SIDEBAR_ITEM_H: f32 = 62.0;
pub const SETTINGS_HEADER_H: f32 = 48.0;
pub const SETTINGS_ROW_H: f32 = 52.0;
pub const SETTINGS_ROWS: usize = 4; // hold speed, click seek, amf_frc, sort

pub fn sidebar_item_at(sidebar: Rect, scroll_px: f32, px: f32, py: f32, count: usize) -> Option<usize> {
    if !sidebar.contains(px, py) || py < sidebar.y + SIDEBAR_HEADER_H {
        return None;
    }
    let rel = py - (sidebar.y + SIDEBAR_HEADER_H) + scroll_px;
    if rel < 0.0 {
        return None;
    }
    let idx = (rel / SIDEBAR_ITEM_H) as usize;
    if idx < count {
        Some(idx)
    } else {
        None
    }
}

/// Scroll offset that keeps `index` visible inside the sidebar list area.
pub fn scroll_to_visible(sidebar: Rect, scroll_px: f32, index: usize, count: usize) -> f32 {
    let view_h = (sidebar.h - SIDEBAR_HEADER_H).max(0.0);
    let max_scroll = ((count as f32 * SIDEBAR_ITEM_H) - view_h).max(0.0);
    let top = index as f32 * SIDEBAR_ITEM_H;
    let bottom = top + SIDEBAR_ITEM_H;
    let mut s = scroll_px;
    if top < s {
        s = top;
    } else if bottom > s + view_h {
        s = bottom - view_h;
    }
    s.clamp(0.0, max_scroll)
}

pub fn clamp_scroll(sidebar: Rect, scroll_px: f32, count: usize) -> f32 {
    let view_h = (sidebar.h - SIDEBAR_HEADER_H).max(0.0);
    let max_scroll = ((count as f32 * SIDEBAR_ITEM_H) - view_h).max(0.0);
    scroll_px.clamp(0.0, max_scroll)
}

// ---- folder playlist ---------------------------------------------------

#[derive(Debug, Clone)]
pub struct PlaylistItem {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "ts", "m2ts", "mts",
    "vob", "ogv", "3gp", "rmvb", "asf", "f4v",
];

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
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
            if !path.is_file() || !is_video_file(&path) {
                return None;
            }
            let meta = entry.metadata().ok();
            Some(PlaylistItem {
                name: entry.file_name().to_string_lossy().into_owned(),
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                modified: meta.and_then(|m| m.modified().ok()),
                path,
            })
        })
        .collect();
    sort_items(&mut items, sort);
    items
}

pub fn sort_items(items: &mut [PlaylistItem], sort: SidebarSort) {
    match sort {
        SidebarSort::NaturalAsc => items.sort_by(|a, b| natural_cmp(&a.name, &b.name)),
        SidebarSort::NameAsc => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        SidebarSort::NameDesc => items.sort_by(|a, b| b.name.to_lowercase().cmp(&a.name.to_lowercase())),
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
        PlaylistItem { path: PathBuf::from(name), name: name.to_string(), size, modified: None }
    }

    #[test]
    fn layout_panels_inside_client() {
        let l = compute_layout(1600.0, 900.0, 340.0);
        assert!(l.control_bar.right() <= 1600.0 && l.control_bar.bottom() <= 900.0);
        assert!(l.sidebar.right() <= 1600.0);
        assert!(l.capsule.x >= 0.0 && l.settings.bottom() <= 900.0);
        let c = control_layout(l.control_bar);
        assert!(c.progress.w > 100.0);
        assert!(c.play.x < c.progress.x && c.progress.right() <= c.volume.x);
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
        assert_eq!(sidebar_item_at(sb, 0.0, 1100.0, 76.0 + SIDEBAR_HEADER_H + 5.0, 20), Some(0));
        assert_eq!(sidebar_item_at(sb, 0.0, 1100.0, 80.0, 20), None); // header
        assert_eq!(sidebar_item_at(sb, 0.0, 100.0, 300.0, 20), None); // outside
        let s = scroll_to_visible(sb, 0.0, 19, 20);
        assert!(s > 0.0);
        assert_eq!(sidebar_item_at(sb, s, 1100.0, sb.bottom() - 5.0, 20), Some(19));
    }

    #[test]
    fn video_extension_filter() {
        assert!(is_video_file(Path::new("a.MKV")));
        assert!(is_video_file(Path::new("a.mp4")));
        assert!(!is_video_file(Path::new("a.txt")));
        assert!(!is_video_file(Path::new("noext")));
    }

    #[test]
    fn size_formatting() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }
}
