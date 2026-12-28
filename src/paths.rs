//! Portable directory layout.
//!
//! Everything the app generates lives under its own root directory:
//! ```text
//! GlassView-Player.exe
//! dll/            all 115 DLLs (libmpv-2.dll + dependencies)
//! data/
//!   config/   settings.json, mpv.conf, input.conf
//!   cache/    thumbnails, shader cache
//!   logs/     app log, mpv log
//!   watch-later/
//! ```
//! Nothing is written to the registry, %APPDATA%, or anywhere on C:
//! outside the app folder.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct PortablePaths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub watch_later: PathBuf,
}

impl PortablePaths {
    /// Resolve from the executable location (never from CWD, so shortcuts
    /// and file associations still land in the app folder).
    pub fn from_exe() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let root = exe
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Self::from_root(root))
    }

    pub fn from_root(root: PathBuf) -> Self {
        let data = root.join("data");
        Self {
            config: data.join("config"),
            cache: data.join("cache"),
            logs: data.join("logs"),
            watch_later: data.join("watch-later"),
            root,
        }
    }

    /// Folder holding all 115 DLLs (build-new 47 layout).
    pub fn dll_dir(&self) -> PathBuf {
        self.root.join("dll")
    }

    /// Prefer `dll/libmpv-2.dll` (build-new 47: all 115 DLLs in
    /// dll/); fall back to the old root layout so existing
    /// installs keep working untouched.
    pub fn libmpv_dll(&self) -> PathBuf {
        let in_dll = self.dll_dir().join("libmpv-2.dll");
        if in_dll.is_file() {
            in_dll
        } else {
            self.root.join("libmpv-2.dll")
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// One favorites folder: data/<name>.txt, one path per line.
    /// An unsafe name (hand-edited settings) falls back.
    pub fn favorites_file(&self, name: &str) -> PathBuf {
        let name = if crate::favorites::usable_folder_stem(name) {
            name
        } else {
            crate::favorites::DEFAULT_FOLDER
        };
        self.data_dir().join(format!("{name}.txt"))
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    /// Total log budget 1 MiB (build-new 12): delete oldest
    /// log files first until the logs folder fits. A lone
    /// oversized file is truncated to its newest half.
    /// Best effort: a file in use is simply left alone.
    pub fn prune_logs(&self) {
        const CAP: u64 = 1024 * 1024;
        let Ok(entries) = std::fs::read_dir(&self.logs) else { return };
        let mut logs: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                let md = e.metadata().ok()?;
                if !md.is_file() { return None; }
                Some((md.modified().ok()?, md.len(), e.path()))
            })
            .collect();
        logs.sort_by(|a, b| a.0.cmp(&b.0)); // oldest first
        let mut total: u64 = logs.iter().map(|l| l.1).sum();
        // Oldest first, always keep the newest file.
        for (_, len, path) in logs.iter().take(logs.len().saturating_sub(1)) {
            if total <= CAP { break; }
            if std::fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
        if total > CAP {
            if let Some((_, _, path)) = logs.last() {
                if let Ok(bytes) = std::fs::read(path) {
                    let keep = &bytes[bytes.len() / 2..];
                    let start = keep.iter().position(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
                    let _ = std::fs::write(path, &keep[start..]);
                }
            }
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.config, &self.cache, &self.logs, &self.watch_later] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libmpv_dll_prefers_dll_dir_falls_back_to_root() {
        let dir = std::env::temp_dir().join(format!(
            "glassview-paths-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = PortablePaths::from_root(dir.clone());
        // Old layout: no dll/ copy -> root path.
        assert_eq!(paths.libmpv_dll(), dir.join("libmpv-2.dll"));
        // build-new 47 layout: dll/ copy wins.
        std::fs::create_dir_all(paths.dll_dir()).unwrap();
        std::fs::write(paths.dll_dir().join("libmpv-2.dll"), b"x").unwrap();
        assert_eq!(
            paths.libmpv_dll(),
            dir.join("dll").join("libmpv-2.dll")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
