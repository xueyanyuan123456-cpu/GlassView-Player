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
