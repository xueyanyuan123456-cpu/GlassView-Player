//! Portable directory layout.
//!
//! Everything the app generates lives under its own root directory:
//! ```text
//! GlassView-Player.exe
//! libmpv-2.dll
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

    pub fn libmpv_dll(&self) -> PathBuf {
        self.root.join("libmpv-2.dll")
    }

    /// Favorites list: data/favorites.txt, one path per line.
    pub fn favorites_file(&self) -> PathBuf {
        self.root.join("data").join("favorites.txt")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.config, &self.cache, &self.logs, &self.watch_later] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}
