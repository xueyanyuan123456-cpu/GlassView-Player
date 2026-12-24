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

    /// Keep the newest few per-process mpv logs and rotate app.log
    /// past 2 MiB. Best effort: a file in use is simply left alone.
    pub fn prune_logs(&self) {
        const KEEP_MPV_LOGS: usize = 5;
        let app_log = self.logs.join("app.log");
        if std::fs::metadata(&app_log).map(|m| m.len() > 2 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&app_log, self.logs.join("app.log.1"));
        }
        let Ok(entries) = std::fs::read_dir(&self.logs) else { return };
        let mut logs: Vec<_> = entries
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("mpv-") && name.ends_with(".log")
            })
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        logs.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in logs.into_iter().skip(KEEP_MPV_LOGS) {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.config, &self.cache, &self.logs, &self.watch_later] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}
