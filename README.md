# GlassView-Player

**English** · [简体中文](README.zh-CN.md)

A portable Windows video player with a liquid-glass interface: a Rust shell around a patched libmpv 0.42.0, with DirectComposition native animations designed for high-refresh displays (240 Hz friendly).

Current release: **build-new 46** (speed-rework branch).

## Download

- Latest portable package: [build-new 46 release](https://github.com/xueyanyuan123456-cpu/GlassView-Player/releases/tag/build-new-46)
- Direct download: [GlassView-Player-build-new-46-portable.zip](https://github.com/xueyanyuan123456-cpu/GlassView-Player/releases/download/build-new-46/GlassView-Player-build-new-46-portable.zip)

Unzip anywhere and run `GlassView-Player.exe`. The package contains the executable, 115 DLLs (including the patched `libmpv-2.dll`), and an empty `data/` folder — 117 items in total. Keep the DLLs next to the executable.

The program is unsigned, so Windows SmartScreen or your browser may warn about it. Only run it if you downloaded it from this repository.

To upgrade, close the player and overwrite the executable (or unzip the new package over the old folder). Keep your `data/` folder: settings, favorites, and playback positions live there.

## Features

- **Liquid-glass UI** — dark translucent glass with real backdrop sampling, blur, edge refraction, chromatic dispersion, and rim light. Tint concentration, frost, refraction, dispersion, and render scale (50%–100%) are adjustable live under Settings → Glass Appearance; 0% tint is fully clear.
- **Smooth speed ramp** — the patched libmpv (segmented clock timing + `audio-buffer=0.03`) lets you hold → to ramp playback speed up smoothly (up to 3x) and release to glide back, with no frame jumps.
- **Three popup animation modes** — Normal (rise/fade), Dust (particle dissolve/assemble), and Apple (liquid-glass morph with a spring, interruptible). Settings pages slide between levels on the same Apple spring.
- **Glass controls throughout** — seek knob, toggle switches, and sliders are rendered by the same glass shader as the panels, so they refract the video behind them.
- **Sidebar playlist** — every video in the current folder, in-memory thumbnails at native aspect ratio (nothing written to disk), sorting, drag-to-resize, favorites, edge hover to open, middle-click auto-scroll.
- **Floating star & gear** — independently draggable, scroll to resize, positions remembered; they pop in at twice the Apple animation speed.
- **Subtitles & audio tracks** — toggle subtitles, cycle subtitle tracks (embedded plus same-name external files auto-loaded) and audio tracks from Settings.
- **Glass magnifier** — middle-click the video to toggle; round or square lens, size 160–1600 (scroll to resize), zoom 1.5x–4.0x, with the same refraction style as the UI.
- **AMD frame interpolation** — optional `amf_frc` toggle in the menu/settings (off by default; may stutter on some videos).
- **Fully portable** — configuration, favorites, logs (capped at 1 MB), and resume positions all live in `data/` next to the executable. Nothing is written to the registry or the C: drive; thumbnails and folder scans are memory-only.
- **More** — sequential / single-video loop playback, window position and size memory, volume up to 130, F5 stats overlay, middle-click numeric input in Settings, 20 supported video extensions including `.m4s`.

## Controls

- Drag a file in, or Ctrl+O to open · Left-click / Space: play-pause · Double-click / F: fullscreen · Right-click: menu · Esc: close popup / exit fullscreen
- ← / →: short press to seek (step adjustable), hold → for speed ramp, release to return
- Middle-click video: magnifier on/off (scroll resizes the lens; with the magnifier off, scroll adjusts volume) · Middle-click sidebar: auto-scroll
- Tab / L: sidebar · S: settings · M: mute · Ctrl+D: favorite current video · F5: stats overlay
- Drag the window by the top 20% of the interface

## About the core

- libmpv is pinned at 0.42.0 and does not auto-update. This branch ships a self-built patched `libmpv-2.dll` (see `mpv-patches/0001-speed-rework.patch`); its dependency DLLs are distributed alongside it.
- Glass design is inspired by modern_glass_zh (ModernGlass / ModernZ approach, LGPL-2.1); shaders are rewritten in HLSL with attribution retained.

---

Built by **xue** with **Muse** · build-new 46
