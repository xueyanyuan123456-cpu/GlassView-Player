//! Apple popup mode: the stand-in layer. A visual in the main
//! DComp tree (under the popup HWNDs) draws the liquid shape on
//! every compositor frame and hands over to the real popup.
use super::*;
use crate::glass_shader::{MorphParams, SharedTexture};
use crate::morph::{Geometry, Motion};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::Win32::Graphics::Dwm::DwmFlush;

pub(super) const WM_MORPH_TICK: u32 = WM_APP + 4;
/// Frames both layers stay up around a handoff. The glass is
/// opaque, so the overlap is invisible and no frame is empty.
const OVERLAP_FRAMES: u8 = 2;

pub(super) struct MorphRun {
    pub kind: PopupKind,
    /// build-new 74: non-modal sidebar search morph (kind is
    /// a dummy then; handoff shows/hides the resting search
    /// capsule instead of a popup HWND).
    pub search: bool,
    /// Folder name input inside the settings popup: the
    /// overlay lives on the popup's visual tree.
    pub naming: bool,
    /// Popup rect in client pixels.
    rect: ui::Rect,
    overlay: ui::Rect,
    geometry: Geometry,
    motion: Motion,
    visual: IDCompositionVisual,
    swap_chain: IDXGISwapChain1,
    content: SharedTexture,
    /// Knob circles in content px (build-new 44).
    knobs: Vec<[f32; 4]>,
    icon: SharedTexture,
    icon_size: (f32, f32),
    last: Instant,
    /// build-new 112: in-shader hover row, refreshed per tick
    /// from the physical cursor (opening morphs only).
    hover_box: [f32; 4],
    hover_look: [f32; 4],
    /// Close: ticks left before the real popup is hidden.
    hide_popup: Option<u8>,
    /// Open: ticks left before the overlay is removed.
    retire: Option<u8>,
    running: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
}

fn whole(r: ui::Rect) -> ui::Rect {
    ui::Rect::new(r.x.round(), r.y.round(), r.w.round(), r.h.round())
}

impl App {
    /// Start (or turn around) an opening morph. The caller then
    /// shows the popup transparent. False = use another path.
    pub(super) fn try_morph_open(&mut self, kind: PopupKind, rect: ui::Rect) -> bool {
        if self.popup_anim_mode() != PopupAnimMode::Apple {
            return false;
        }
        let same = matches!(&self.morph, Some(m)
            if m.kind == kind && whole(m.rect) == whole(rect));
        if same {
            // build-new 43: the reused run's content texture is
            // whatever page/state it was captured with (e.g.
            // settings sub-page from last time); retargeting
            // alone flashed that stale page on reopen. Redraw
            // the content layer from the CURRENT snapshot
            // (page 0 on open) before turning around.
            if !self.refresh_morph_content(kind, rect) {
                return self.start_morph(kind, rect, true);
            }
            if let Some(m) = self.morph.as_mut() {
                m.motion.retarget(true);
                m.hide_popup = None;
                m.retire = None;
                m.last = Instant::now();
            }
            self.draw_morph_real(kind, rect);
            return true;
        }
        self.start_morph(kind, rect, true)
    }

    /// Close by morphing back into the source. Logical state is
    /// already cleared by the caller.
    pub(super) fn try_morph_close(&mut self, kind: PopupKind) -> bool {
        if self.popup_anim_mode() != PopupAnimMode::Apple || kind == PopupKind::Stats {
            return false;
        }
        if self.morph.as_ref().map(|m| m.kind) == Some(kind) {
            // build-new 43: same stale-content trap on close:
            // closing from a settings sub-page must morph the
            // sub-page, not the page captured at open.
            let rect = self.morph.as_ref().map(|m| m.rect);
            if let Some(rect) = rect {
                let _ = self.refresh_morph_content(kind, rect);
            }
        }
        if let Some(m) = self.morph.as_mut().filter(|m| m.kind == kind) {
            m.motion.retarget(false);
            m.retire = None;
            m.last = Instant::now();
            // Still opening: the real panel is transparent, so
            // the popup can leave at once.
            if m.motion.progress() < 0.999 {
                self.hide_morph_popup(kind);
            } else {
                m.hide_popup = Some(OVERLAP_FRAMES);
            }
            return true;
        }
        let Some(hwnd) = self.popup_ref(kind).map(|p| p.hwnd) else { return false };
        let mut r = RECT::default();
        let mut origin = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindowRect(hwnd, &mut r).is_err() {
                return false;
            }
            let _ = ClientToScreen(self.hwnd, &mut origin);
        }
        let rect = ui::Rect::new(
            (r.left - origin.x) as f32, (r.top - origin.y) as f32,
            (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        self.resample_backdrop_if_paused();
        self.start_morph(kind, rect, false)
    }

    /// Redraw the live morph run's content texture from the
    /// current snapshot (build-new 43). False = capture failed,
    /// caller falls back to a fresh start_morph.
    fn refresh_morph_content(&mut self, kind: PopupKind, rect: ui::Rect) -> bool {
        let rect = whole(rect);
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(rect.w as u32, rect.h as u32);
        self.draw_morph_real(kind, rect);
        let knobs = self.glass.as_ref()
            .map(|g| g.take_content_knobs()).unwrap_or_default();
        let Some(content) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        match self.morph.as_mut() {
            Some(m) if m.kind == kind => { m.content = content; m.knobs = knobs; true }
            _ => false,
        }
    }

    fn draw_morph_real(&mut self, kind: PopupKind, rect: ui::Rect) {
        let surface = match kind {
            PopupKind::Menu => DustSurface::Menu,
            PopupKind::Tuning => DustSurface::Tuning,
            _ => DustSurface::Settings,
        };
        self.draw_dust_surface(surface, rect);
    }

    fn start_morph(&mut self, kind: PopupKind, rect: ui::Rect, opening: bool) -> bool {
        // No backdrop captured yet (covered / first frames):
        // clean fallback to normal animation, no half-open
        // state and no repeated first-frame failures.
        if !self.glass.as_ref().map(|g| g.has_backdrop()).unwrap_or(false) {
            self.log("morph: no backdrop yet, normal animation");
            return false;
        }
        self.cancel_dust(); // also retires any previous morph
        if kind == PopupKind::Stats {
            return false;
        }
        let s = self.scale;
        let rect = whole(rect);
        if let Some(popup) = self.popup_slot(kind).as_mut() {
            let _ = popup.panel.resize(ui::Rect::new(0.0, 0.0, rect.w, rect.h));
        } else {
            return false;
        }
        // Glass shape exactly as the resting panel draws it.
        let target = ui::Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0);
        let (pivot, has_source, radius) = match kind {
            PopupKind::Menu => {
                let (x, y) = self.menu_anchor;
                (ui::Rect::new(x - 22.0 * s, y - 22.0 * s, 44.0 * s, 44.0 * s),
                 false, 26.0 * s)
            }
            PopupKind::Tuning => {
                // build-new 105: no source button; the neck
                // grows from a wide pill hugging the top edge
                // (panel top is the window top), so the shape
                // reads as unfolding from the top border.
                let pw = (180.0 * s).min(rect.w);
                (ui::Rect::new(rect.x + (rect.w - pw) / 2.0, rect.y + 1.0,
                               pw, 28.0 * s),
                 false, 28.0 * s)
            }
            _ => {
                let b = whole(self.layout.settings_btn);
                (ui::Rect::new(b.x + 1.0, b.y + 1.0, b.w - 2.0, b.h - 2.0),
                 self.settings_btn_on_screen(), 32.0 * s)
            }
        };

        // Content layers (no glass).
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(rect.w as u32, rect.h as u32);
        self.draw_morph_real(kind, rect);
        let knobs = self.glass.as_ref()
            .map(|g| g.take_content_knobs()).unwrap_or_default();
        let Some(content) = self.glass.as_ref().and_then(|g| g.take_content()) else {
            self.log("morph: content layer failed, normal animation");
            return false;
        };
        let button = whole(self.layout.settings_btn);
        let (icon, icon_size) = if has_source {
            let Some(glass) = &self.glass else { return false };
            glass.begin_content(button.w as u32, button.h as u32);
            self.draw_dust_surface(DustSurface::Float(1), button);
            (self.glass.as_ref().and_then(|g| g.take_content()), (button.w, button.h))
        } else {
            (self.glass.as_ref().and_then(|g| g.blank_content()), (2.0, 2.0))
        };
        let Some(icon) = icon else { return false };
        // Real pixels ready before anything becomes visible.
        self.draw_morph_real(kind, rect);

        let margin = 64.0 * s;
        let x0 = (target.x.min(pivot.x) - margin).floor();
        let y0 = (target.y.min(pivot.y) - margin).floor();
        let x1 = (target.right().max(pivot.right()) + margin).ceil();
        let y1 = (target.bottom().max(pivot.bottom()) + margin).ceil();
        let overlay = ui::Rect::new(x0, y0, x1 - x0, y1 - y0);
        let Some((visual, swap_chain)) = self.mount_morph_overlay(overlay)
        else { return false };
        let run = MorphRun {
            kind,
            search: false,
            naming: false,
            rect,
            overlay,
            geometry: Geometry { target, pivot, has_source, target_radius: radius, scale: s },
            motion: Motion::new(opening, self.settings.apple_anim_duration as f32),
            visual,
            swap_chain,
            content,
            knobs,
            icon,
            icon_size,
            last: Instant::now(),
            hover_box: [0.0; 4],
            hover_look: [0.0; 4],
            hide_popup: if opening { None } else { Some(OVERLAP_FRAMES) },
            retire: None,
            running: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicBool::new(false)),
        };
        let mut run = run;
        self.update_morph_hover(&mut run);
        if let Err(e) = self.render_morph_frame(&run) {
            self.log(&format!("morph: first frame failed ({e}), normal animation"));
            return false;
        }
        if unsafe { self.root_visual.AddVisual(&run.visual, false, None) }.is_err() {
            return false;
        }
        if kind == PopupKind::Settings {
            if let Some(panel) = &self.panel_settings_btn {
                panel.set_visible(false);
            }
        }
        self.commit_dcomp("morph mount");
        self.spawn_morph_tick(&run);
        self.log(&format!("morph: start kind={} opening={opening}", kind.name()));
        self.morph = Some(run);
        true
    }


    /// build-new 74: true liquid neck for search, reusing the
    /// settings-menu morph host (Motion spring + PSMorph SDF
    /// smooth-min field + DwmFlush tick). Pivot = search
    /// button, target = capsule below the header. False =
    /// caller shows/hides the resting capsule directly.
    pub(super) fn start_search_morph(&mut self, opening: bool) -> bool {
        if !self.glass.as_ref().map(|g| g.has_backdrop()).unwrap_or(false) {
            return false;
        }
        let rect = whole(ui::sidebar_search_bar(self.layout.sidebar, self.scale));
        // Turn around a live search morph from current spring.
        if matches!(&self.morph, Some(m) if m.search) {
            let _ = self.refresh_search_content(rect);
            if let Some(m) = self.morph.as_mut() {
                m.motion.retarget(opening);
                m.retire = None;
                m.hide_popup = None;
                m.last = Instant::now();
            }
            self.hide_search_resting();
            return true;
        }
        self.cancel_dust();
        let s = self.scale;
        let btn = whole(ui::sidebar_search_button(self.layout.sidebar, s));
        let target = ui::Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0);
        let pivot = ui::Rect::new(btn.x + 1.0, btn.y + 1.0, btn.w - 2.0, btn.h - 2.0);
        // Content (icon/text only; glass_panel skips in capture).
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(rect.w as u32, rect.h as u32);
        self.draw_search_resting_capture(rect);
        let Some(content) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(btn.w as u32, btn.h as u32);
        if let Some(panel) = self.panel_search.borrow().as_ref() {
            glass.draw_search_icon(panel, btn.w, btn.h, s);
        }
        let Some(icon) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        let margin = 64.0 * s;
        let x0 = (target.x.min(pivot.x) - margin).floor();
        let y0 = (target.y.min(pivot.y) - margin).floor();
        let x1 = (target.right().max(pivot.right()) + margin).ceil();
        let y1 = (target.bottom().max(pivot.bottom()) + margin).ceil();
        let overlay = ui::Rect::new(x0, y0, x1 - x0, y1 - y0);
        let Some((visual, swap_chain)) = self.mount_morph_overlay(overlay)
        else { return false };
        let run = MorphRun {
            kind: PopupKind::Settings,
            search: true,
            naming: false,
            rect,
            overlay,
            geometry: Geometry {
                target, pivot, has_source: true,
                target_radius: target.h / 2.0, scale: s,
            },
            motion: Motion::new(opening, self.settings.apple_anim_duration as f32),
            visual,
            swap_chain,
            content,
            knobs: Vec::new(),
            icon,
            icon_size: (btn.w, btn.h),
            last: Instant::now(),
            hover_box: [0.0; 4],
            hover_look: [0.0; 4],
            hide_popup: None,
            retire: None,
            running: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicBool::new(false)),
        };
        if self.render_morph_frame(&run).is_err() { return false; }
        if unsafe { self.root_visual.AddVisual(&run.visual, false, None) }.is_err() {
            return false;
        }
        // Overlay's first frame is up; resting capsule leaves
        // in the same commit (no empty frame, no double).
        self.hide_search_resting();
        self.commit_dcomp("search morph mount");
        self.spawn_morph_tick(&run);
        self.log(&format!("morph: search opening={opening}"));
        self.morph = Some(run);
        true
    }

    /// Same liquid neck as search, from the "+" button to the
    /// name capsule, mounted on the settings popup.
    pub(super) fn start_name_morph(&mut self, opening: bool) -> bool {
        if !self.glass.as_ref().map(|g| g.has_backdrop()).unwrap_or(false) {
            return false;
        }
        let rect = whole(self.name_bar_client());
        if matches!(&self.morph, Some(m) if m.naming) {
            let Some(glass) = &self.glass else { return false };
            glass.begin_content(rect.w as u32, rect.h as u32);
            self.draw_name_capsule(rect);
            let content = self.glass.as_ref().and_then(|g| g.take_content());
            if let (Some(m), Some(content)) = (self.morph.as_mut(), content) {
                m.content = content;
                m.motion.retarget(opening);
                m.retire = None;
                m.last = Instant::now();
            }
            if let Some(panel) = self.name_panel.borrow().as_ref() {
                panel.set_visible(false);
            }
            return true;
        }
        self.cancel_dust();
        let s = self.scale;
        let pop = self.popup_rect(self.name_host);
        let btn = whole(ui::folders_create_button(self.folders_view(pop), s));
        let target = ui::Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0);
        let pivot = ui::Rect::new(btn.x + 1.0, btn.y + 1.0, btn.w - 2.0, btn.h - 2.0);
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(rect.w as u32, rect.h as u32);
        self.draw_name_capsule(rect);
        let Some(content) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(btn.w as u32, btn.h as u32);
        if let Some(panel) = self.name_panel.borrow().as_ref() {
            glass.draw_plus_icon(panel, btn.w, btn.h, s);
        }
        let Some(icon) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        let margin = 64.0 * s;
        let x0 = (target.x.min(pivot.x) - margin).floor();
        let y0 = (target.y.min(pivot.y) - margin).floor();
        let x1 = (target.right().max(pivot.right()) + margin).ceil();
        let y1 = (target.bottom().max(pivot.bottom()) + margin).ceil();
        let overlay = ui::Rect::new(x0, y0, x1 - x0, y1 - y0);
        let Some((visual, swap_chain)) = self.mount_morph_overlay(overlay)
        else { return false };
        // Popup-tree visual: offsets are popup-local.
        unsafe {
            let _ = visual.SetOffsetX2(overlay.x - pop.x.round());
            let _ = visual.SetOffsetY2(overlay.y - pop.y.round());
        }
        let run = MorphRun {
            kind: self.name_host,
            search: false,
            naming: true,
            rect,
            overlay,
            geometry: Geometry {
                target, pivot, has_source: true,
                target_radius: target.h / 2.0, scale: s,
            },
            motion: Motion::new(opening, self.settings.apple_anim_duration as f32),
            visual,
            swap_chain,
            content,
            knobs: Vec::new(),
            icon,
            icon_size: (btn.w, btn.h),
            last: Instant::now(),
            hover_box: [0.0; 4],
            hover_look: [0.0; 4],
            hide_popup: None,
            retire: None,
            running: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicBool::new(false)),
        };
        if self.render_morph_frame(&run).is_err() { return false; }
        let Some(popup) = self.popup_ref(self.name_host) else { return false };
        if unsafe { popup._root.AddVisual(&run.visual, false, None) }.is_err() {
            return false;
        }
        if let Some(panel) = self.name_panel.borrow().as_ref() {
            panel.set_visible(false);
        }
        self.commit_dcomp("name morph mount");
        self.spawn_morph_tick(&run);
        self.log(&format!("morph: folder name opening={opening}"));
        self.morph = Some(run);
        true
    }

    fn refresh_search_content(&mut self, rect: ui::Rect) -> bool {
        let Some(glass) = &self.glass else { return false };
        glass.begin_content(rect.w as u32, rect.h as u32);
        self.draw_search_resting_capture(rect);
        let Some(content) = self.glass.as_ref().and_then(|g| g.take_content())
        else { return false };
        match self.morph.as_mut() {
            Some(m) if m.search => { m.content = content; true }
            _ => false,
        }
    }

    pub(super) fn hide_search_resting(&self) {
        if let Some(panel) = self.panel_search.borrow().as_ref() {
            panel.set_visible(false);
        }
    }


    fn mount_morph_overlay(&self, overlay: ui::Rect)
        -> Option<(IDCompositionVisual, IDXGISwapChain1)> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: overlay.w as u32,
            Height: overlay.h as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let mounted = (|| -> windows::core::Result<(IDCompositionVisual, IDXGISwapChain1)> {
            unsafe {
                let dxgi: IDXGIDevice = self.device.cast()?;
                let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let chain = factory.CreateSwapChainForComposition(&self.device, &desc, None)?;
                let visual = self.dcomp_device.create_visual()?;
                visual.SetContent(&chain)?;
                visual.SetOffsetX2(overlay.x)?;
                visual.SetOffsetY2(overlay.y)?;
                Ok((visual, chain))
            }
        })();
        match mounted {
            Ok(v) => Some(v),
            Err(e) => { self.log(&format!("morph: overlay failed: {e}")); None }
        }
    }

    fn spawn_morph_tick(&self, run: &MorphRun) {
        // One message per compositor frame (240 Hz here);
        // WM_TIMER tops out near 64 Hz.
        let (running, pending, hwnd) =
            (run.running.clone(), run.pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while running.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pending.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_MORPH_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
    }


    /// build-new 112: hover row during the opening morph.
    /// Cursor (main-window client) is inverse-mapped through
    /// the same uniform scale the shader applies to content,
    /// then routed exactly like mouse-move. Dust never calls
    /// this (no morph run); closing/search/naming stay dark.
    fn update_morph_hover(&mut self, run: &mut MorphRun) {
        if run.search || run.naming || !run.motion.opening() {
            run.hover_look[0] = 0.0;
            return;
        }
        let f = run.motion.frame(&run.geometry);
        let row = self.cursor_client().and_then(|(cx, cy)| {
            let pop_cx = f.popup.x + f.popup.w / 2.0;
            let pop_cy = f.popup.y + f.popup.h / 2.0;
            if cx < f.popup.x || cx > f.popup.right()
                || cy < f.popup.y || cy > f.popup.bottom()
            {
                return None;
            }
            let scale = f.popup_scale.max(0.001);
            let lx = run.rect.w / 2.0 + (cx - pop_cx) / scale;
            let ly = run.rect.h / 2.0 + (cy - pop_cy) / scale;
            self.hover_row_at(run.kind, lx, ly)
        });
        let (b, l) = self.shader_hover_uniform(run.kind, row);
        run.hover_box = b;
        run.hover_look = l;
    }

    fn render_morph_frame(&self, run: &MorphRun) -> Result<(), String> {
        let glass = self.glass.as_ref().ok_or("no glass renderer")?;
        let f = run.motion.frame(&run.geometry);
        let o = run.overlay;
        let local = |r: ui::Rect| [r.x - o.x, r.y - o.y, r.w, r.h];
        // Content textures include the 1px inset around the glass.
        let mut knobs = [[0.0f32; 4]; 12];
        for (dst, src) in knobs.iter_mut().zip(&run.knobs) {
            *dst = *src;
        }
        let params = MorphParams {
            pop_box: local(f.popup),
            src_box: local(f.source),
            radii_field: [f.popup_radius, f.source_radius, f.field, f.lens],
            content_look: [f.opacity, f.content_blur, f.lens_blur, f.popup_scale],
            content_size: [run.rect.w, run.rect.h, run.icon_size.0, run.icon_size.1],
            fade: [f.alpha, run.knobs.len().min(12) as f32, 0.0, 0.0],
            knobs,
            mtune: crate::tuning::get().morph_uniform(),
            hover_box: run.hover_box,
            hover_look: run.hover_look,
        };
        glass.draw_morph(&run.swap_chain, o, &run.content, &run.icon, &params,
                         self.scale, self.settings.glass_opacity)
    }

    fn hide_morph_popup(&mut self, kind: PopupKind) {
        if let Some(popup) = self.popup_ref(kind) {
            popup.panel.set_opacity(0.0);
            unsafe { let _ = ShowWindow(popup.hwnd, SW_HIDE); }
        }
        self.commit_dcomp("morph popup hide");
        if let Some(m) = self.morph.as_mut() {
            m.hide_popup = None;
        }
    }

    pub(super) fn on_morph_tick(&mut self) {
        let Some(mut run) = self.morph.take() else { return };
        run.pending.store(false, Ordering::Release);
        if let Some(left) = run.retire {
            if left > 0 {
                run.retire = Some(left - 1);
                self.morph = Some(run);
            } else {
                self.drop_morph(run);
            }
            return;
        }
        if let Some(left) = run.hide_popup {
            run.last = Instant::now();
            let kind = run.kind;
            run.hide_popup = Some(left.saturating_sub(1));
            self.morph = Some(run);
            if left == 0 {
                self.hide_morph_popup(kind);
            }
            return;
        }
        let now = Instant::now();
        run.motion.advance(now.duration_since(run.last).as_secs_f32());
        run.last = now;
        let done = run.motion.settled();
        if done {
            run.motion.finish();
            // Landing: real hover layer takes over this tick.
            run.hover_look[0] = 0.0;
        } else {
            self.update_morph_hover(&mut run);
        }
        let drawn = self.render_morph_frame(&run);
        let (kind, opening) = (run.kind, run.motion.opening());
        if let Err(e) = &drawn {
            self.log(&format!("morph: frame failed ({e}), ending"));
        }
        let drawn = drawn.is_ok();
        if opening && (done || !drawn) {
            run.retire = Some(OVERLAP_FRAMES);
            let rect = run.rect;
            let search = run.search;
            let naming = run.naming;
            self.morph = Some(run);
            if naming {
                self.show_name_resting();
            } else if search {
                // Resting capsule under the overlay, same frame.
                self.show_search_resting();
            } else {
                // Same video frame on the real panel as on the overlay.
                self.draw_morph_real(kind, rect);
                self.finish_popup_assemble(kind);
            }
        } else if done || !drawn {
            self.drop_morph(run);
        } else {
            self.morph = Some(run);
        }
    }

    /// Remove the overlay and give the gear button back in one
    /// DComp commit.
    fn drop_morph(&mut self, run: MorphRun) {
        run.running.store(false, Ordering::Release);
        if run.naming {
            if let Some(popup) = self.popup_ref(run.kind) {
                unsafe { let _ = popup._root.RemoveVisual(&run.visual); }
            }
        } else {
            unsafe { let _ = self.root_visual.RemoveVisual(&run.visual); }
        }
        // Like iOS, the button stays absorbed while settings is open.
        let absorbed = !run.search && run.kind == PopupKind::Settings && self.settings_open;
        if let Some(panel) = self.panel_settings_btn.as_ref().filter(|_| !absorbed && !run.naming) {
            panel.set_visible(true);
        }
        self.commit_dcomp("morph unmount");
        // Name morph gone: give the "+" button back.
        if run.naming && (self.settings_open || self.menu_rect.is_some()) {
            self.redraw_name_host();
        }
    }

    /// True when a morph has had no tick for far longer than
    /// its spring needs (window covered, DwmFlush stalled).
    pub(super) fn morph_overdue(&self) -> bool {
        matches!(&self.morph, Some(m)
            if m.last.elapsed() > std::time::Duration::from_millis(2500))
    }

    pub(super) fn cancel_morph(&mut self) {
        if let Some(run) = self.morph.take() {
            let closing = !run.motion.opening() && !run.search && !run.naming;
            let naming = run.naming;
            let kind = run.kind;
            if closing {
                self.hide_morph_popup(kind);
            }
            self.drop_morph(run);
            // Interrupted while the input is still wanted.
            if naming && self.name_open {
                self.show_name_resting();
            }
        }
    }
}
