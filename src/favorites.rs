//! Favorites store, mirroring QuickView's FavoritesStore
//! semantics: an ordered, deduplicated path list; toggle
//! returns the new state; lookups are case-insensitive on
//! Windows. Persistence differs per user spec: a plain text
//! file `data/favorites.txt`, one absolute path per line,
//! inside the app folder (portable, no registry/AppData).

use std::path::{Path, PathBuf};

/// Windows paths are case-insensitive.
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || normalize(a) == normalize(b)
}

#[derive(Debug, Default)]
pub struct FavoritesStore {
    /// Insertion order, as written to disk.
    paths: Vec<PathBuf>,
}

fn normalize(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

impl FavoritesStore {
    pub fn load(file: &Path) -> Self {
        let mut store = Self::default();
        if let Ok(text) = std::fs::read_to_string(file) {
            for line in text.lines() {
                // Notepad may prepend a UTF-8 BOM.
                let line = line.trim_start_matches('\u{feff}').trim();
                if !line.is_empty() {
                    store.add(Path::new(line));
                }
            }
        }
        store
    }

    /// Atomic-ish save: per-process temp file in the same
    /// folder, then rename over favorites.txt (multi-instance
    /// safe like settings.json; last writer wins).
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = String::new();
        for p in &self.paths {
            text.push_str(&p.to_string_lossy());
            text.push('\n');
        }
        let tmp = file.with_extension(format!("txt.tmp{}", std::process::id()));
        std::fs::write(&tmp, text)?;
        match std::fs::rename(&tmp, file) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        let norm = normalize(path);
        self.paths.iter().any(|p| normalize(p) == norm)
    }

    /// Returns true if the path is favorited after the call
    /// (QuickView Toggle semantics).
    #[cfg(test)]
    pub fn toggle(&mut self, path: &Path) -> bool {
        if self.contains(path) {
            self.remove(path);
            false
        } else {
            self.add(path);
            true
        }
    }

    pub fn add(&mut self, path: &Path) {
        if !path.as_os_str().is_empty() && !self.contains(path) {
            self.paths.push(path.to_path_buf());
        }
    }

    pub fn remove(&mut self, path: &Path) {
        let norm = normalize(path);
        self.paths.retain(|p| normalize(p) != norm);
    }

    pub fn list(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn count(&self) -> usize {
        self.paths.len()
    }
}

/// Multiple favorites folders: each one is `data/<name>.txt`.
pub const DEFAULT_FOLDER: &str = "favorites";
pub const FOLDER_NAME_MAX: usize = 24;

/// A name that is safe as a Windows file stem.
pub fn valid_folder_name(name: &str) -> bool {
    if name.is_empty()
        || name.chars().count() > FOLDER_NAME_MAX
        || name != name.trim()
        || name.ends_with('.')
        || name.starts_with('.')
        || name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    !device
}

/// A stem that stays inside data/ (files made by hand may
/// break the stricter rules used when creating).
pub fn usable_folder_stem(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// Exactly the `*.txt` files present, nothing invented.
pub fn list_folders(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let p = e.path();
            if !p.extension()?.eq_ignore_ascii_case("txt") {
                return None;
            }
            Some(p.file_stem()?.to_str()?.to_string()).filter(|n| usable_folder_stem(n))
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// Keep the selected name even when its file is missing:
/// build-new 117 must never silently re-select another
/// favorites folder (that also renamed the sidebar title).
/// An existing file only normalises case; a missing but
/// usable name stays selected and loads as an empty list.
/// Only an empty/illegal stored name falls back to default.
pub fn resolve_folder(list: &[String], current: &str) -> String {
    if !usable_folder_stem(current) {
        return DEFAULT_FOLDER.to_string();
    }
    let lower = current.to_lowercase();
    list.iter()
        .find(|n| n.to_lowercase() == lower)
        .cloned()
        .unwrap_or_else(|| current.to_string())
}

/// Sidebar folder title source (build-new 117): the current
/// file's real parent folder, never the playlist's first
/// item (sorting/search/page swaps can make that another
/// folder). Empty means the caller shows the placeholder.
pub fn folder_title_for_file(file: Option<&Path>) -> String {
    file.and_then(|f| f.parent())
        .map(|dir| dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_add_remove_case_insensitive() {
        let mut s = FavoritesStore::default();
        assert!(s.toggle(Path::new(r"D:\Videos\A.mp4")));
        assert!(s.contains(Path::new(r"d:\videos\a.mp4")));
        assert_eq!(s.count(), 1);
        // Duplicate add is a no-op (dedup).
        s.add(Path::new(r"D:\VIDEOS\a.MP4"));
        assert_eq!(s.count(), 1);
        assert!(!s.toggle(Path::new(r"D:\Videos\A.mp4")));
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn folder_names_and_listing() {
        for bad in ["", " a", "a.", ".a", "a/b", "a:b", "CON", "com1.x"] {
            assert!(!valid_folder_name(bad), "{bad}");
        }
        assert!(valid_folder_name("动画 合集"));
        let dir = std::env::temp_dir().join(format!("gv-folders-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("b.txt"), "").unwrap();
        std::fs::write(dir.join("A.txt"), "").unwrap();
        std::fs::write(dir.join("x.txt.tmp1"), "").unwrap();
        let list = list_folders(&dir);
        assert_eq!(list, ["A", "b"]);
        assert_eq!(resolve_folder(&list, "B"), "b");
        // Missing selection is retained, never auto-reselected.
        assert_eq!(resolve_folder(&list, "favorites"), "favorites");
        assert_eq!(resolve_folder(&[], "gone"), "gone");
        assert_eq!(resolve_folder(&list, ""), "favorites");
        assert_eq!(resolve_folder(&list, "a/b"), "favorites");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_round_trip_one_path_per_line() {
        let dir = std::env::temp_dir().join(format!("gv-fav-test-{}", std::process::id()));
        let file = dir.join("favorites.txt");
        let mut s = FavoritesStore::default();
        s.add(Path::new(r"D:\a\1.mp4"));
        s.add(Path::new(r"E:\b\2.mkv"));
        s.save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, "D:\\a\\1.mp4\nE:\\b\\2.mkv\n");
        let loaded = FavoritesStore::load(&file);
        assert_eq!(loaded.count(), 2);
        assert!(loaded.contains(Path::new(r"e:\B\2.mkv")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn folder_title_comes_from_current_file() {
        assert_eq!(
            folder_title_for_file(Some(Path::new(r"D:\Media\Real Folder\clip.mp4"))),
            "Real Folder");
        assert_eq!(folder_title_for_file(None), "");
    }
}
