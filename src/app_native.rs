//! build-new 69: small animations as compositor layers. Each
//! element is drawn once into its own surface; DirectComposition
//! moves/scales/fades it, the UI thread does nothing per frame.
use super::*;

pub(super) const COVER_LAYERS: usize = 12;
pub(super) const ROW_LAYERS: usize = 32;
// build-new 104: star seconds in tuning.json (key_star_seconds).

#[derive(Default)]
pub(super) struct NativeLayers {
    /// Placeholder covers that fade off newly drawn thumbnails.
    pub covers: std::cell::RefCell<Vec<(Panel, Option<(PathBuf, Instant)>)>>,
    /// One surface per sliding row during a sort change.
    pub rows: std::cell::RefCell<Vec<Panel>>,
    pub rows_busy: std::cell::Cell<bool>,
    /// Favorite transition: yellow star, white star, ring.
    pub star: Vec<Panel>,
}

/// Spring samples (time, value) from `from` to `to`, starting at `delay`.
fn spring_keys(from: f32, to: f32, delay: f32, response: f32, damping: f32, dur: f32) -> Vec<(f32, f32)> {
    const N: usize = 24;
    let mut keys = Vec::with_capacity(N + 2);
    if delay > 0.0 { keys.push((0.0, from)); }
    for i in 0..=N {
        let t = dur * i as f32 / N as f32;
        let e = if i == N { 1.0 } else { crate::morph::spring_progress(t, response, damping) };
        keys.push((delay + t, from + (to - from) * e));
    }
    keys
}

impl App {
    /// Scale a layer about its own centre along `keys`.
    fn scale_layer(&self, panel: &Panel, keys: &[(f32, f32)]) {
        let (cx, cy) = (panel.rect.w / 2.0, panel.rect.h / 2.0);
        if let Err(e) = self.dcomp_device.animate_scale(&panel.visual, cx, cy, keys) {
            self.log(&format!("native scale failed: {e}"));
        }
    }

    fn fade_layer(&self, panel: &Panel, keys: &[(f32, f32)]) {
        if let Err(e) = self.dcomp_device.animate_opacity(&panel.visual, keys) {
            self.log(&format!("native fade failed: {e}"));
            panel.set_opacity(keys.last().map_or(1.0, |k| k.1));
        }
    }

    // ---- favorite star -------------------------------------

    /// Favorite: the yellow star pops with a ring burst.
    /// Unfavorite (build-new 86): bubble pop. The yellow
    /// star wobbles inside a growing bubble inside the
    /// (unmoving) button frame; the bubble bursts, the
    /// yellow star vanishes and the white star springs in.
    pub(super) fn start_star_anim(&mut self, favorited: bool) {
        // build-new 90: zoom settles first; the animation
        // snapshots this exact size. Wheel zoom stays
        // locked for its duration (build-new 92: dragging
        // is allowed, layers follow the parent visual).
        self.stop_float_zoom();
        // One dust host only: a re-click supersedes particles
        // still flying from the previous toggle.
        if let Some(dust) = &self.dust { dust.cancel(); }
        self.unmount_dust_host();
        let rect = self.layout.favorite_btn;
        let side = (rect.w * 2.0).round().max(2.0);
        let (ox, oy) = (((rect.w - side) / 2.0).round(), ((rect.h - side) / 2.0).round());
        let radius = rect.w * (11.5 / 46.0);
        let Some(glass) = &self.glass else { return };
        if self.native.star.len() < 3 { return; }
        for (i, panel) in self.native.star.iter_mut().enumerate() {
            if let Err(e) = panel.resize(ui::Rect::new(0.0, 0.0, side, side)) {
                glass::append_log(&self.paths.logs.join("app.log"),
                    &format!("star layer resize failed: {e}"));
                return;
            }
            glass.draw_star_layer(panel, side, radius, i);
        }
        let [on, off, ring] = [&self.native.star[0], &self.native.star[1], &self.native.star[2]];
        for panel in [on, off, ring] {
            panel.set_offset(ox, oy);
            panel.set_visible(true);
        }
        if favorited {
            self.scale_layer(on, &spring_keys(0.2, 1.0, crate::tuning::get().anim_star_delay_s, crate::tuning::get().anim_star_response, crate::tuning::get().anim_star_damping, crate::tuning::get().anim_star_s));
            self.fade_layer(on, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_fav_on_fade, 1.0));
            self.scale_layer(off, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_fav_off_scale, 1.0));
            self.fade_layer(off, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_fav_off_fade, 1.0));
            self.scale_layer(ring, &spring_keys(0.3, 1.0, 0.08, 0.34, 1.0, 0.42));
            self.fade_layer(ring, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_ring_fade, 1.0));
        } else {
            // build-new 88: glass bubble replaces the outer
            // ring (snapshot flag hides the button circle).
            // Same UI liquid-glass material, redrawn live on
            // the DwmFlush tick: ease-out growth (fast first,
            // slowing) past the ring size, then spring shrink back to
            // exactly the ring, where finish hands the
            // circle back to the button surface.
            self.favorite_bubble = true;
            let center = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            glass.draw_glass_bubble(ring, side, center, radius * crate::tuning::get().anim_bubble_start,
                                    self.scale, self.settings.glass_opacity,
                                    self.hover == Hit::FavoriteButton
                                        || self.pressed_hit == Hit::FavoriteButton);
            ring.set_visible(true);
            // build-new 103: bubble key times scale with the
            // tuned total duration (factor 1 at the default).
            let bf = crate::tuning::get().anim_bubble_s / 1.15;
            self.scale_layer(ring, &[(0.0, 1.0), (1.0, 1.0)]);
            // Mostly solid like the ring it replaces. The
            // stars sit ABOVE this layer (build-new 89), so
            // their brightness is unaffected.
            // build-new 92: opacity rises 0.80 -> 1.0 over
            // the last 0.2s so the handoff to the 100%
            // button ring has no brightness step (the 20%
            // video bleed used to vanish in one frame).
            self.fade_layer(ring, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_bubble_opacity, bf));
            // Yellow star: wobble with the bubble, then
            // shrink and fade away gently.
            self.scale_layer(on, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_wobble_scale, bf));
            self.fade_layer(on, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_yellow_fade, bf));
            if let Err(e) = self.dcomp_device.animate_offset_x(
                &on.visual, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_wobble_x, bf)
                    .iter().map(|&(t, v)| (t, ox + v)).collect::<Vec<_>>()) {
                self.log(&format!("bubble wobble failed: {e}"));
            }
            // White star springs in as the bubble dissolves.
            off.set_visible(true);
            self.scale_layer(off, &spring_keys(0.35, 1.0, 0.70 * bf, 0.38, 0.52, 0.42 * bf));
            self.fade_layer(off, &crate::tuning::key_pairs(&crate::tuning::get().arrays.key_white_fade, bf));
        }
        self.favorite_anim = Some(Instant::now());
        if favorited { self.favorite_bubble = false; }
        self.favorite_anim_dur = if favorited { crate::tuning::get().key_star_seconds } else { crate::tuning::get().anim_bubble_s };
        self.redraw_float_buttons();
        self.redraw_control();
        self.commit_dcomp("star anim");
        self.ensure_spring_tick();
    }

    /// build-new 88/89: one DwmFlush frame of the glass bubble.
    /// Ease-out growth past the outer ring, then a
    /// spring shrink back to ring size; the glass shader
    /// recomputes refraction at the new size over the
    /// current backdrop every frame -- real-time UI glass,
    /// not a scaled picture.
    pub(super) fn tick_glass_bubble(&mut self) {
        let Some(at) = self.favorite_anim else { return };
        let Some(glass) = &self.glass else { return };
        if self.native.star.len() < 3 { return; }
        let rect = self.layout.favorite_btn;
        let side = (rect.w * 2.0).round().max(2.0);
        let radius = rect.w * (11.5 / 46.0);
        // Outer ring radius (button glass circle).
        let ring_r = ((rect.w - 2.0) / 2.0).max(1.0);
        let elapsed = at.elapsed().as_secs_f32();
        // Phase 1 (0..0.55s): ease-out growth (fast first,
        // slowing down) from inside the star to past the ring
        // size -- build-new 89 replaced the constant-speed
        // linear growth, which looked stiff. Velocity eases
        // to ~0 at the peak, handing off smoothly to phase 2.
        // Phase 2: spring shrink back to exactly ring_r,
        // overshooting slightly under before settling --
        // synced with the star wobble keys above.
        let phase = crate::tuning::get().key_bubble_phase_s * crate::tuning::get().anim_bubble_s / 1.15;
        let r = if elapsed < phase {
            let t = (elapsed / phase).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            radius * crate::tuning::get().anim_bubble_start + (ring_r * crate::tuning::get().anim_bubble_grow - radius * crate::tuning::get().anim_bubble_start) * ease
        } else {
            let e = crate::morph::spring_progress(
                elapsed - phase, crate::tuning::get().anim_bubble_response, crate::tuning::get().anim_bubble_damping);
            ring_r * crate::tuning::get().anim_bubble_grow + (ring_r - ring_r * crate::tuning::get().anim_bubble_grow) * e
        };
        let center = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        let ring = &self.native.star[2];
        glass.draw_glass_bubble(ring, side, center, r,
                                self.scale, self.settings.glass_opacity,
                                self.hover == Hit::FavoriteButton
                                    || self.pressed_hit == Hit::FavoriteButton);
    }

    pub(super) fn star_anim_done(&self) -> bool {
        self.favorite_anim.map_or(true,
            |at| at.elapsed().as_secs_f32() >= self.favorite_anim_dur)
    }

    /// build-new 83: pin / unpin the star. Same star layer as
    /// favorite (yellow or white, whichever is current), no
    /// extra UI, ends exactly at rest. Pin: squash down,
    /// stretch up, slam back with spring settle (locked).
    /// Unpin: loose side-to-side wiggle, small lift, settle.
    pub(super) fn start_pin_anim(&mut self, pinned: bool, favorited: bool) {
        self.stop_float_zoom();
        self.favorite_bubble = false;
        if let Some(dust) = &self.dust { dust.cancel(); }
        self.unmount_dust_host();
        let rect = self.layout.favorite_btn;
        let side = (rect.w * 2.0).round().max(2.0);
        let (ox, oy) = (((rect.w - side) / 2.0).round(), ((rect.h - side) / 2.0).round());
        let radius = rect.w * (11.5 / 46.0);
        let Some(glass) = &self.glass else { return };
        if self.native.star.len() < 3 { return; }
        for (i, panel) in self.native.star.iter_mut().enumerate() {
            if panel.resize(ui::Rect::new(0.0, 0.0, side, side)).is_err() { return; }
            glass.draw_star_layer(panel, side, radius, i);
            panel.set_offset(ox, oy);
            panel.set_opacity(1.0);
            panel.set_visible(i == if favorited { 0 } else { 1 });
        }
        let star = &self.native.star[if favorited { 0 } else { 1 }];
        let (cx, cy) = (side / 2.0, side / 2.0);
        // build-new 104: pin keyframe tables in tuning.json
        // (offset channels store deltas from the resting offset).
        let tuning = crate::tuning::get();
        let a = &tuning.arrays;
        let (kx, ky, dx, dy): (Vec<(f32, f32)>, Vec<(f32, f32)>,
                               Vec<(f32, f32)>, Vec<(f32, f32)>) =
            if pinned {
                (crate::tuning::key_pairs(&a.key_pin_on_kx, 1.0),
                 crate::tuning::key_pairs(&a.key_pin_on_ky, 1.0),
                 vec![(0.0, ox), (0.58, ox)],
                 crate::tuning::key_pairs(&a.key_pin_on_dy, 1.0)
                     .iter().map(|&(t, v)| (t, oy + v)).collect())
            } else {
                (crate::tuning::key_pairs(&a.key_pin_off_kx, 1.0),
                 crate::tuning::key_pairs(&a.key_pin_off_ky, 1.0),
                 crate::tuning::key_pairs(&a.key_pin_off_dx, 1.0)
                     .iter().map(|&(t, v)| (t, ox + v)).collect(),
                 crate::tuning::key_pairs(&a.key_pin_off_dy, 1.0)
                     .iter().map(|&(t, v)| (t, oy + v)).collect())
            };
        // build-new 103: pin strength/time from tuning.json
        // (both 1.0 at default = the keyframes above verbatim).
        let (pin_k, pin_t) = (crate::tuning::get().anim_pin_strength,
                              crate::tuning::get().anim_pin_time_scale);
        let scale_keys = |keys: &[(f32, f32)]| -> Vec<(f32, f32)> {
            keys.iter().map(|&(t, v)| (t * pin_t, 1.0 + (v - 1.0) * pin_k)).collect()
        };
        let offset_keys = |keys: &[(f32, f32)], base: f32| -> Vec<(f32, f32)> {
            keys.iter().map(|&(t, v)| (t * pin_t, base + (v - base) * pin_k)).collect()
        };
        let (kx, ky) = (scale_keys(&kx), scale_keys(&ky));
        let (dx, dy) = (offset_keys(&dx, ox), offset_keys(&dy, oy));
        if let Err(e) = self.dcomp_device.animate_scale_xy(&star.visual, cx, cy, &kx, &ky) {
            self.log(&format!("pin scale failed: {e}"));
        }
        if let Err(e) = self.dcomp_device.animate_offset_x(&star.visual, &dx) {
            self.log(&format!("pin offset x failed: {e}"));
        }
        if let Err(e) = self.dcomp_device.animate_offset_y(&star.visual, &dy) {
            self.log(&format!("pin offset y failed: {e}"));
        }
        self.favorite_anim = Some(Instant::now());
        self.favorite_anim_dur = crate::tuning::get().key_pin_dur_s * crate::tuning::get().anim_pin_time_scale;
        self.redraw_float_buttons();
        self.commit_dcomp("pin anim");
        self.ensure_spring_tick();
    }

    /// Hand the glyph back to the button surface.
    pub(super) fn finish_star_anim(&mut self) {
        self.favorite_anim = None;
        self.favorite_bubble = false;
        // Unpin while UI hidden: button leaves with the glyph.
        if !self.favorite_on_screen() {
            if let Some(panel) = &self.panel_favorite {
                panel.set_opacity(0.0);
            }
        }
        // build-new 92: hide the layers BEFORE presenting
        // the button surface, then commit in the same tick,
        // so no frame shows bubble + ring double-stacked.
        for panel in &self.native.star {
            panel.set_visible(false);
        }
        self.redraw_float_buttons();
        self.commit_dcomp("star anim end");
    }

    // ---- thumbnail fade-in ---------------------------------

    /// Placeholder rect of row `i` in content-surface pixels.
    fn thumb_slot(&self, i: usize) -> Option<ui::Rect> {
        let item = self.playlist.get(i)?;
        if item.url.is_some() { return None; }
        let s = ui::sane_scale(self.scale);
        let h = *self.sidebar_row_heights.get(i)?;
        let y = sidebar_overscan(self.scale) + ui::sidebar_row_top(&self.sidebar_row_heights, i)
            - self.sidebar_scroll_base;
        let row = ui::Rect::new(10.0 * s, y + 3.0 * s, self.layout.sidebar.w - 28.0 * s, h - 6.0 * s);
        let aspect = self.thumbs.get(&item.path)
            .map(|px| px.width as f32 / px.height.max(1) as f32)
            .or_else(|| self.thumb_aspects.get(&item.path).copied());
        Some(ui::sidebar_thumb_rect(row, self.settings.thumb_size, aspect, s))
    }

    /// Call right BEFORE the content surface is redrawn: the
    /// cover is committed first so the thumbnail never flashes.
    pub(super) fn place_thumb_covers(&self) {
        let Some(glass) = &self.glass else { return };
        let mut pending = self.thumb_fade.borrow_mut();
        let mut covers = self.native.covers.borrow_mut();
        let mut touched = false;
        for (panel, owner) in covers.iter_mut() {
            let Some((path, at)) = owner else { continue };
            let slot = self.playlist.iter().position(|i| i.path == *path)
                .and_then(|i| self.thumb_slot(i));
            match slot {
                Some(r) if at.elapsed().as_secs_f32() < 0.40 => panel.set_offset(r.x, r.y),
                _ => { panel.set_visible(false); *owner = None; }
            }
            touched = true;
        }
        if !pending.is_empty() {
            let range = ui::sidebar_visible_range(
                self.layout.sidebar, self.sidebar_display_scroll(),
                &self.sidebar_row_heights, self.scale);
            for i in range {
                let Some(path) = self.playlist.get(i).map(|p| p.path.clone()) else { continue };
                if !pending.remove(&path) { continue; }
                let Some(r) = self.thumb_slot(i) else { continue };
                let Some((panel, owner)) = covers.iter_mut()
                    .find(|(_, o)| o.as_ref().map_or(true, |(_, at)| at.elapsed().as_secs_f32() >= 0.40))
                else { break };
                if panel.resize(ui::Rect::new(0.0, 0.0, r.w.round(), r.h.round())).is_err() { continue; }
                glass.draw_cover(panel, r.w.round(), r.h.round(), self.scale);
                panel.set_offset(r.x, r.y);
                panel.set_visible(true);
                self.fade_layer(panel, &spring_keys(1.0, 0.0, 0.02, 0.30, 1.0, crate::tuning::get().anim_thumb_fade_s));
                *owner = Some((path, Instant::now()));
                touched = true;
            }
            // Off-screen arrivals need no animation.
            pending.clear();
        }
        if touched { self.commit_dcomp("thumb covers"); }
    }

    // ---- sort slide ----------------------------------------

    pub(super) fn cancel_row_anim(&self) {
        if !self.native.rows_busy.replace(false) { return; }
        for panel in self.native.rows.borrow().iter() {
            panel.set_visible(false);
        }
        if let Some(content) = &self.panel_sidebar_content {
            content.set_opacity(1.0);
        }
        self.commit_dcomp("row anim cancel");
    }

    /// Slide every row that is visible before or after the sort
    /// from its old place to its new one. The real list is
    /// hidden by a compositor step until the slide lands.
    pub(super) fn animate_sort(&self, old_tops: &std::collections::HashMap<PathBuf, f32>) {
        let dur = crate::tuning::get().anim_sort_s;
        if !self.sidebar_on_screen() { return; }
        let (Some(glass), Some(content)) = (&self.glass, &self.panel_sidebar_content) else { return };
        let view = sidebar_content_rect(self.layout.sidebar, self.scale).h;
        let scroll = self.sidebar_scroll;
        let snap = self.snapshot();
        let mut rows = self.native.rows.borrow_mut();
        let mut used = 0;
        for (i, item) in self.playlist.iter().enumerate() {
            let Some(&h) = self.sidebar_row_heights.get(i) else { break };
            let new = ui::sidebar_row_top(&self.sidebar_row_heights, i) - scroll;
            let Some(old) = old_tops.get(&item.path).map(|t| t - scroll) else { continue };
            let seen = |y: f32| y + h > 0.0 && y < view;
            if !seen(old) && !seen(new) { continue; }
            let Some(panel) = rows.get_mut(used) else { break };
            if panel.resize(ui::Rect::new(0.0, 0.0, self.layout.sidebar.w, h)).is_err() { continue; }
            glass.draw_row(panel, self.layout.sidebar, &snap, i);
            let (from, to) = (old.clamp(-h, view), new.clamp(-h, view));
            panel.set_offset(0.0, from);
            panel.set_visible(true);
            if let Err(e) = self.dcomp_device.animate_offset_y(
                &panel.visual, &spring_keys(from, to, 0.0, crate::tuning::get().anim_sort_response, crate::tuning::get().anim_sort_damping, dur)) {
                self.log(&format!("native sort failed: {e}"));
                panel.set_offset(0.0, to);
            }
            self.fade_layer(panel, &[(0.0, 1.0), (dur, 1.0), (dur + 0.001, 0.0)]);
            used += 1;
        }
        if used == 0 { return; }
        for panel in rows.iter().skip(used) {
            panel.set_visible(false);
        }
        self.fade_layer(content, &[(0.0, 0.0), (dur, 0.0), (dur + 0.001, 1.0)]);
        self.native.rows_busy.set(true);
        self.commit_dcomp("sort slide");
    }

    // ---- magnifier -----------------------------------------

    /// Open/close as a compositor scale + fade; the lens content
    /// keeps refreshing on the normal backdrop path.
    pub(super) fn animate_magnifier(&self, opening: bool, from_t: f32) {
        let Some(panel) = &self.panel_magnifier else { return };
        let to_t = if opening { 1.0 } else { 0.0 };
        let (response, damping) = if opening { (crate::tuning::get().anim_magnifier_open_response, crate::tuning::get().anim_magnifier_open_damping) } else { (crate::tuning::get().anim_magnifier_close_response, crate::tuning::get().anim_magnifier_close_damping) };
        let scale = |t: f32| 0.55 + 0.45 * t;
        self.scale_layer(panel, &spring_keys(scale(from_t), scale(to_t), 0.0, response, damping, 0.60));
        self.fade_layer(panel, &spring_keys(from_t, to_t, 0.0, 0.24, 1.0, 0.36));
        self.commit_dcomp("magnifier anim");
    }
}
