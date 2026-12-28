//! Multiple favorites folders: settings sub-page 3 and the
//! new-folder name input (the search capsule's liquid morph,
//! hosted on the settings popup).
use super::*;
use crate::favorites::{list_folders, resolve_folder, valid_folder_name, FavoritesStore};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::Win32::Graphics::Dwm::DwmFlush;

impl App {
    pub(super) fn open_folders_page(&mut self) {
        self.fav_folders = list_folders(&self.paths.data_dir());
        // The selected file may have been removed outside.
        if !self.fav_folders.is_empty() {
            let name = resolve_folder(&self.fav_folders, &self.settings.favorites_name);
            self.select_folder(name);
        }
        self.settings_scroll[3] = 0.0;
        self.name_error = "";
        self.goto_settings_page(3, 1.0);
    }

    pub(super) fn folders_click(&mut self, row: usize) {
        // build-new 107: same page hosted in the menu; back and
        // select slide back to the menu items, create opens
        // the name capsule on the menu popup.
        if self.menu_rect.is_some() && self.menu_page == 1 {
            if row == ui::FOLDERS_BACK_ROW {
                self.name_error = "";
                self.goto_menu_page(0, -1.0);
                return;
            }
            self.stop_page_anim(true);
            if row == ui::FOLDERS_CREATE_ROW {
                self.open_name_input(PopupKind::Menu);
                return;
            }
            self.name_error = "";
            let index = row - ui::FOLDERS_FIRST_ROW;
            if let Some(name) = self.fav_folders.get(index).cloned() {
                self.select_folder(name);
            }
            self.goto_menu_page(0, -1.0);
            return;
        }
        if row == ui::FOLDERS_BACK_ROW {
            self.name_error = "";
            self.goto_settings_page(0, -1.0);
            return;
        }
        self.stop_page_anim(true);
        if row == ui::FOLDERS_CREATE_ROW {
            self.open_name_input(PopupKind::Settings);
            return;
        }
        self.name_error = "";
        let index = row - ui::FOLDERS_FIRST_ROW;
        if let Some(name) = self.fav_folders.get(index).cloned() {
            self.select_folder(name);
        }
        self.redraw_settings();
    }

    pub(super) fn redraw_name_host(&self) {
        match self.name_host {
            PopupKind::Menu => self.redraw_menu(),
            _ => self.redraw_settings(),
        }
    }

    /// Scrolled view rect of the folders page in its host.
    pub(super) fn folders_view(&self, panel: ui::Rect) -> ui::Rect {
        match self.name_host {
            PopupKind::Menu => ui::settings_scrolled(panel, self.menu_fav_scroll),
            _ => self.settings_view(panel),
        }
    }

    /// Route for the menu-hosted folders page (same geometry
    /// as settings, menu scroll).
    pub(super) fn menu_folders_route(&self, panel: ui::Rect, x: f32, y: f32) -> ui::ClickRoute {
        if ui::settings_close_rect(panel, self.scale).contains(x, y) {
            return ui::ClickRoute::SettingsClose;
        }
        let view = ui::settings_scrolled(panel, self.menu_fav_scroll);
        let row = ui::settings_in_view(panel, y, self.scale)
            .then(|| ui::settings_row_at(view, x, y, self.scale))
            .flatten()
            .filter(|r| *r < ui::FOLDERS_FIRST_ROW + self.fav_folders.len());
        ui::ClickRoute::Settings(row)
    }

    pub(super) fn menu_fav_wheel(&mut self, delta: i32) {
        if self.page_anim.is_some() || self.name_open {
            return;
        }
        let step = (delta as f32 / 120.0)
            * crate::tuning::get().anim_wheel_step_px * self.scale
            * self.settings.wheel_scroll_multiplier as f32;
        let target = (self.menu_fav_scroll - step)
            .clamp(0.0, self.menu_fav_max_scroll());
        if (target - self.menu_fav_scroll).abs() > 0.01 {
            self.menu_fav_scroll = target;
            self.hover = Hit::None;
            self.set_hover_glass(PopupKind::Menu, None);
            self.redraw_menu();
        }
    }

    pub(super) fn menu_fav_max_scroll(&self) -> f32 {
        let h = self.popup_rect(PopupKind::Menu).h;
        ui::settings_max_scroll(
            h, ui::FOLDERS_FIRST_ROW + self.fav_folders.len(), self.scale)
    }

    pub(super) fn settings_rows(&self) -> usize {
        match self.settings_page {
            1 => ui::GLASS_PAGE_ROWS,
            2 => ui::MEDIA_PAGE_ROWS,
            3 => ui::FOLDERS_FIRST_ROW + self.fav_folders.len(),
            _ => ui::SETTINGS_ROWS,
        }
    }

    pub(super) fn settings_max_scroll(&self) -> f32 {
        let h = self.popup_rect(PopupKind::Settings).h;
        ui::settings_max_scroll(h, self.settings_rows(), self.scale)
    }

    /// Presented offset of the current page.
    pub(super) fn settings_scroll_now(&self) -> f32 {
        let y = self.settings_scroll_anim
            .map(|a| a.current())
            .unwrap_or(self.settings_scroll[self.settings_page.min(3) as usize]);
        y.clamp(0.0, self.settings_max_scroll())
    }

    pub(super) fn settings_view(&self, panel: ui::Rect) -> ui::Rect {
        ui::settings_scrolled(panel, self.settings_scroll_now())
    }

    /// Scrollbar thumb (top, height) in panel-local coords
    /// for a presented scroll value; None when the page fits.
    /// Same geometry the old single-panel draw used.
    pub(super) fn settings_thumb_geom(&self, scroll: f32) -> Option<(f32, f32)> {
        let rect = self.popup_rect(PopupKind::Settings);
        let s = ui::sane_scale(self.scale);
        let clip = settings_content_rect(
            ui::Rect::new(0.0, 0.0, rect.w, rect.h), self.scale);
        let max = self.settings_max_scroll();
        if max <= 0.5 {
            return None;
        }
        let thumb = (clip.h * clip.h / (clip.h + max))
            .max(24.0 * s).min(clip.h);
        let ty = clip.y + (clip.h - thumb) * (scroll / max).clamp(0.0, 1.0);
        Some((ty, thumb))
    }

    /// route_click for the settings panel, scroll applied.
    pub(super) fn settings_route(&self, panel: ui::Rect, x: f32, y: f32) -> ui::ClickRoute {
        if ui::settings_close_rect(panel, self.scale).contains(x, y) {
            return ui::ClickRoute::SettingsClose;
        }
        let row = ui::settings_in_view(panel, y, self.scale)
            .then(|| ui::settings_row_at(self.settings_view(panel), x, y, self.scale))
            .flatten()
            .filter(|r| *r < self.settings_rows());
        ui::ClickRoute::Settings(row)
    }

    /// Same distance setting, duration and ease-out as the
    /// sidebar list. build-new 99: native compositor scroll
    /// like the sidebar — rows are pre-rendered in an
    /// overscan layer and the wheel only retargets its DComp
    /// OffsetY (plus the thumb's), zero D2D per frame. A
    /// redraw happens only on rebase or hover clear.
    pub(super) fn settings_wheel(&mut self, delta: i32) {
        if self.slider_drag.is_some() || self.page_anim.is_some() {
            return;
        }
        let page = self.settings_page.min(3) as usize;
        let max = self.settings_max_scroll();
        let step = (delta as f32 / 120.0) * crate::tuning::get().anim_wheel_step_px * self.scale
            * self.settings.wheel_scroll_multiplier as f32;
        let target = (self.settings_scroll[page].min(max) - step).clamp(0.0, max);
        let from = self.settings_scroll_now();
        if (target - from).abs() < 0.01 {
            return;
        }
        if self.settings_edit.is_some() {
            self.commit_settings_edit();
        }
        let had_hover = self.hover != Hit::None;
        self.hover = Hit::None;
        let duration_ms =
            (crate::tuning::get().anim_scroll_base_ms + (target - from).abs() * crate::tuning::get().anim_scroll_per_px).min(crate::tuning::get().anim_scroll_max_ms) as u32;
        let over = sidebar_overscan(self.scale);
        let layered = self.settings_popup.as_ref()
            .map(|p| p.content.borrow().is_some()).unwrap_or(false);
        if layered {
            // Rebase first if either end leaves the buffer,
            // keeping the presented position identical across
            // the redraw (sidebar recipe).
            let base = self.settings_scroll_base.get();
            let stale_page = self.settings_scroll_base_page.get() != page as u8;
            if stale_page
                || (target - base).abs() > over - 40.0 * self.scale
                || (from - base).abs() > over - 40.0 * self.scale {
                let new_base = if stale_page {
                    from
                } else {
                    target - (target - from).signum() * over * 0.35
                };
                self.settings_scroll_base.set(new_base);
                self.settings_scroll_base_page.set(page as u8);
                self.redraw_settings_content_only();
            } else if had_hover {
                // Paint the hover highlight out before it rides
                // along with the moving rows.
                self.redraw_settings_content_only();
            }
            let base = self.settings_scroll_base.get();
            // Pin the presented position (clears any running
            // offset animation), then arm the new one from
            // exactly there: interruption never jumps.
            if let Some(popup) = &self.settings_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    panel.set_offset(0.0, -(over + (from - base)));
                }
                if let (Some(panel), Some((ty, _))) = (
                    popup.scroll_thumb.borrow().as_ref(),
                    self.settings_thumb_geom(from),
                ) {
                    let r = self.popup_rect(PopupKind::Settings);
                    panel.set_offset(r.w - 8.0 * self.scale, ty);
                }
            }
            self.commit_dcomp("settings scroll pin");
            let log = self.paths.logs.join("app.log");
            if let Some(popup) = &self.settings_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    glass::animate_deferred(
                        &self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                        -(over + (from - base)),
                        -(over + (target - base)),
                        duration_ms, &log);
                }
                if let (Some(panel), Some((ty_from, _)), Some((ty_to, _))) = (
                    popup.scroll_thumb.borrow().as_ref(),
                    self.settings_thumb_geom(from),
                    self.settings_thumb_geom(target),
                ) {
                    glass::animate_deferred(
                        &self.dcomp_device, &panel.visual, AnimProp::OffsetY,
                        ty_from, ty_to, duration_ms, &log);
                }
            }
            self.commit_dcomp("settings scroll");
        }
        self.settings_scroll[page] = target;
        self.settings_scroll_anim = Some(AnimState {
            started: Instant::now(),
            from,
            to: target,
            duration_ms,
            linear: false,
        });
        self.start_settings_scroll_tick();
    }

    /// One tick per compositor frame, like page and morph.
    fn start_settings_scroll_tick(&mut self) {
        if self.settings_scroll_tick.is_some() {
            return;
        }
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (run, pen, hwnd) = (running.clone(), pending.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            while run.load(Ordering::Acquire) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !pen.swap(true, Ordering::AcqRel)
                    && unsafe {
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_SETTINGS_SCROLL_TICK,
                                     WPARAM(0), LPARAM(0))
                    }.is_err()
                {
                    break;
                }
            }
        });
        self.settings_scroll_tick = Some((running, pending));
    }

    pub(super) fn on_settings_scroll_tick(&mut self) {
        let Some((_, pending)) = &self.settings_scroll_tick else { return };
        pending.store(false, Ordering::Release);
        if !self.settings_open {
            // Closed mid-scroll: stop the tick only; landing
            // would jump the fading panel.
            self.stop_settings_scroll_tick();
            return;
        }
        let done = self.settings_scroll_anim
            .map(|a| a.started.elapsed().as_millis() >= a.duration_ms as u128)
            .unwrap_or(true);
        let layered = self.settings_popup.as_ref()
            .map(|p| p.content.borrow().is_some()).unwrap_or(false);
        if done {
            self.stop_settings_scroll();
            // One settle redraw: fresh glass, hover, knob
            // refraction at the landed position.
            self.redraw_settings();
        } else if !layered {
            // No content layer (creation failed): old path.
            self.redraw_settings();
        } else {
            // build-new 106: rows ride the compositor offset;
            // slider knobs repaint per frame at the presented
            // scroll so their refraction stays live. Same
            // ease formula as the DComp animation, so knob
            // and track stay glued.
            self.redraw_settings_knobs();
            self.follow_hover_glass(PopupKind::Settings);
            self.commit_dcomp("settings knob frame");
        }
    }

    fn stop_settings_scroll_tick(&mut self) {
        self.settings_scroll_anim = None;
        if let Some((running, _)) = self.settings_scroll_tick.take() {
            running.store(false, Ordering::Release);
        }
    }

    /// Land at the target and end the tick thread, pinning
    /// the row layer and thumb at the landed offset.
    pub(super) fn stop_settings_scroll(&mut self) {
        let was_animating = self.settings_scroll_anim.is_some();
        self.stop_settings_scroll_tick();
        if was_animating && self.settings_open {
            let over = sidebar_overscan(self.scale);
            let base = self.settings_scroll_base.get();
            if let Some(popup) = &self.settings_popup {
                if let Some(panel) = popup.content.borrow().as_ref() {
                    panel.set_offset(0.0,
                        -(over + (self.settings_scroll_now() - base)));
                }
            }
            self.sync_settings_scroll_thumb(true);
            self.commit_dcomp("settings scroll land");
        }
    }

    pub(super) fn select_folder(&mut self, name: String) {
        if name == self.settings.favorites_name {
            return;
        }
        let file = self.paths.favorites_file(&name);
        match std::fs::read_to_string(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                self.log(&format!("favorites folder unreadable: {e}"));
                return;
            }
            _ => {}
        }
        // Restore the unfiltered list before swapping stores.
        if self.favorites_mode {
            self.close_search();
            self.stop_sidebar_page_anim(true);
        }
        self.settings.favorites_name = name;
        self.save_settings();
        self.favorites = FavoritesStore::load(&file);
        if self.favorites_mode {
            self.apply_favorites_mode(true, true);
        }
        self.log(&format!("favorites folder selected count={}", self.favorites.count()));
        self.redraw_ui();
    }

    fn open_name_input(&mut self, host: PopupKind) {
        self.name_host = host;
        self.name_open = true;
        self.name_text.clear();
        self.clear_ime_comp();
        self.name_error = "";
        self.hover = Hit::None;
        self.stop_settings_scroll();
        self.focus_popup(host);
        if !self.start_name_morph(true) {
            self.show_name_resting();
        }
        // The "+" leaves the panel as the capsule grows.
        self.redraw_name_host();
        self.update_name_ime();
        if let Some(popup) = self.popup_ref(host) {
            self.ime_suppress_comp_window(popup.hwnd);
        }
    }

    /// Animated close. The morph captures the capsule first.
    fn close_name_input(&mut self) {
        if !self.name_open {
            return;
        }
        let morphing = self.start_name_morph(false);
        self.name_open = false;
        self.name_text.clear();
        self.clear_ime_comp();
        if !morphing {
            self.hide_name_resting();
        }
        self.redraw_name_host();
    }

    /// Immediate teardown (popup closing).
    pub(super) fn end_name_input(&mut self) {
        self.name_open = false;
        self.name_text.clear();
        self.clear_ime_comp();
        self.name_error = "";
        if matches!(&self.morph, Some(m) if m.naming) {
            self.cancel_morph();
        }
        self.hide_name_resting();
    }

    pub(super) fn name_char(&mut self, ch: char) {
        match ch {
            '\r' => {
                self.create_folder();
                return;
            }
            '\u{1b}' => {
                self.close_name_input();
                return;
            }
            '\u{8}' => {
                self.name_text.pop();
            }
            c if c.is_control() || c == '\0' => return,
            c => {
                if self.name_text.chars().count() < crate::favorites::FOLDER_NAME_MAX {
                    self.name_text.push(c);
                }
            }
        }
        self.name_error = "";
        self.redraw_name_host();
        self.update_name_ime();
    }

    /// Click while naming: inside the capsule keeps typing
    /// (its x closes); anywhere else in the panel cancels.
    pub(super) fn name_click(&mut self, panel: ui::Rect, x: f32, y: f32) {
        let bar = ui::folders_name_bar(self.folders_view(panel), self.scale);
        if !bar.contains(x, y) || x >= bar.right() - 44.0 * self.scale {
            self.close_name_input();
        }
    }

    fn create_folder(&mut self) {
        let name = self.name_text.trim().to_string();
        if name.is_empty() {
            return;
        }
        let taken = list_folders(&self.paths.data_dir())
            .iter()
            .any(|n| n.to_lowercase() == name.to_lowercase());
        let error = if !valid_folder_name(&name) {
            "名称含非法字符"
        } else if taken {
            "名称已存在"
        } else {
            let file = self.paths.favorites_file(&name);
            let made = std::fs::create_dir_all(self.paths.data_dir()).and_then(|_| {
                std::fs::OpenOptions::new().write(true).create_new(true).open(file)
            });
            match made {
                Ok(_) => "",
                Err(e) => {
                    self.log(&format!("favorites folder create failed: {e}"));
                    "创建失败"
                }
            }
        };
        if !error.is_empty() {
            self.name_error = error;
            self.redraw_name_host();
            return;
        }
        self.fav_folders = list_folders(&self.paths.data_dir());
        // With no file for the current name, use the new one.
        if !self.paths.favorites_file(&self.settings.favorites_name).is_file() {
            self.select_folder(name.clone());
        }
        // Scroll the new folder into view.
        let at = self.fav_folders.iter().position(|n| *n == name).unwrap_or(0);
        let below = (ui::FOLDERS_FIRST_ROW + at + 1) as f32 * ui::settings_row_h(self.scale)
            + ui::settings_header_h(self.scale) + 8.0 * self.scale
            - self.popup_rect(self.name_host).h;
        match self.name_host {
            PopupKind::Menu => {
                self.menu_fav_scroll = below.clamp(0.0, self.menu_fav_max_scroll());
            }
            _ => {
                self.settings_scroll[3] = below.clamp(0.0, self.settings_max_scroll());
            }
        }
        self.close_name_input();
    }

    /// Capsule in client coordinates.
    pub(super) fn name_bar_client(&self) -> ui::Rect {
        let pop = self.popup_rect(self.name_host);
        let r = ui::folders_name_bar(self.folders_view(pop), self.scale);
        ui::Rect::new(r.x.round(), r.y.round(), r.w.round(), r.h.round())
    }

    pub(super) fn draw_name_capsule(&self, rect: ui::Rect) {
        let pop = self.popup_rect(self.name_host);
        let local = ui::Rect::new(rect.x - pop.x, rect.y - pop.y, rect.w, rect.h);
        let mut slot = self.name_panel.borrow_mut();
        // Capsule panel lives under its host popup's root;
        // switching hosts recreates it there.
        if slot.is_some() && self.name_panel_host.get() != Some(self.name_host) {
            if let (Some(old), Some(panel)) =
                (self.name_panel_host.get(), slot.as_ref())
            {
                if let Some(popup) = self.popup_ref(old) {
                    unsafe { let _ = popup._root.RemoveVisual(&panel.visual); }
                }
            }
            *slot = None;
        }
        if slot.is_none() {
            let Some(popup) = self.popup_ref(self.name_host) else { return };
            self.name_panel_host.set(Some(self.name_host));
            *slot = glass::create_panel(
                &self.dcomp_device, &self.factory, &self.device, &popup._root, local,
                "folder-name", self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("name panel failed: {e}"))).ok();
        }
        if let (Some(panel), Some(glass)) = (slot.as_mut(), &self.glass) {
            let _ = panel.resize(local);
            panel.set_offset(local.x, local.y);
            glass.draw_input_bar(panel, rect, &self.name_text,
                                 &self.ime_comp, self.ime_comp_cursor, self.scale,
                                 self.settings.glass_opacity, "输入名称，回车创建", false);
        }
    }

    pub(super) fn show_name_resting(&self) {
        if !self.name_open {
            return;
        }
        self.draw_name_capsule(self.name_bar_client());
        if let Some(panel) = self.name_panel.borrow().as_ref() {
            panel.set_opacity(1.0);
            panel.set_visible(true);
        }
        self.commit_dcomp("name resting");
        self.update_name_ime();
    }

    pub(super) fn redraw_name_resting(&self) {
        if self.name_open && !matches!(&self.morph, Some(m) if m.naming) {
            self.draw_name_capsule(self.name_bar_client());
        }
    }

    fn hide_name_resting(&self) {
        if let Some(panel) = self.name_panel.borrow().as_ref() {
            panel.set_visible(false);
            self.commit_dcomp("name off");
        }
    }
}
