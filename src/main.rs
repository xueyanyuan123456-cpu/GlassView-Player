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

/// build-new 47 layout: exe in the root, all 115 DLLs in dll/
/// (libmpv-2.dll + its dependencies, placed by hand). Register
/// dll/ as a DLL search directory before libmpv is loaded so
/// its dependencies resolve from there. The default dirs keep
/// the old root layout working as a fallback. All paths are
/// relative to the exe; nothing is written outside the folder.
#[cfg(windows)]
fn add_portable_dll_dirs(paths: &PortablePaths) {
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::{
        AddDllDirectory, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_USER_DIRS,
    };
    unsafe {
        let _ = SetDefaultDllDirectories(
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_USER_DIRS,
        );
        let vs = paths.rife_dir().join("vapoursynth");
        for dir in [paths.dll_dir(), vs.clone(), vs.join("vapoursynth64").join("plugins")] {
            if !dir.is_dir() {
                continue;
            }
            let wide: Vec<u16> = dir
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let _ = AddDllDirectory(PCWSTR(wide.as_ptr()));
        }
    }
    // mpv snapshots the environment on first use, so set these before
    // libmpv loads. Nothing is written outside the program folder.
    let vs = paths.rife_dir().join("vapoursynth");
    if vs.is_dir() {
        std::env::set_var("VSSCRIPT_PATH", vs.join("VSScript.dll"));
        std::env::set_var("PYTHONDONTWRITEBYTECODE", "1");
    }
}

fn main() {
    let paths = PortablePaths::from_exe().expect("resolve executable path");
    #[cfg(windows)]
    add_portable_dll_dirs(&paths);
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
