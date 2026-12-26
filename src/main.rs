#![cfg_attr(windows, windows_subsystem = "windows")]

mod favorites;
mod gesture;
mod ui;
mod morph;
mod motion;
mod mpv_ffi;
mod paths;
mod settings;

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod dust;
#[cfg(windows)]
mod glass;
#[cfg(windows)]
mod glass_shader;
mod thumbs;

use paths::PortablePaths;
use settings::Settings;
use std::path::PathBuf;

fn main() {
    let paths = PortablePaths::from_exe().expect("resolve executable path");
    let _ = paths.ensure_dirs();
    paths.prune_logs();
    let settings = Settings::load(&paths.settings_file()).sanitized();
    let file: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from)
        // A bare file name has an empty parent: the sidebar stayed empty.
        .map(|p| std::path::absolute(&p).unwrap_or(p));

    #[cfg(windows)]
    {
        std::process::exit(app::run(paths, settings, file));
    }
    #[cfg(not(windows))]
    {
        let _ = (paths, settings, file);
        eprintln!("GlassView Player is a Windows application.");
    }
}
