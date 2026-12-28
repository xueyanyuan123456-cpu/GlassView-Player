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
        if row == ui::FOLDERS_BACK_ROW {
            self.name_error = "";
            self.goto_settings_page(0, -1.0);
            return;
        }
        self.stop_page_anim(true);
        if row == ui::FOLDERS_CREATE_ROW {
            self.open_name_input();
            return;
        }
        self.name_error = "";
        let index = row - ui::FOLDERS_FIRST_ROW;
        if let Some(name) = self.fav_folders.get(index).cloned() {
            self.select_folder(name);
        }
        self.redraw_settings();
    }

    fn settings_rows(&self) -> usize {
        match self.settings_page {
            1 => ui::GLASS_PAGE_ROWS,
            2 => ui::MEDIA_PAGE_ROWS,
            3 => ui::FOLDERS_FIRST_ROW + self.fav_folders.len(),
            _ => ui::SETTINGS_ROWS,
        }
    }

    fn settings_max_scroll(&self) -> f32 {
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
    /// sidebar list.
    pub(super) fn settings_wheel(&mut self, delta: i32) {
        if self.slider_drag.is_some() || self.page_anim.is_some() {
            return;
        }
        let page = self.settings_page.min(3) as usize;
        let max = self.settings_max_scroll();
        let step = (delta as f32 / 120.0) * 72.0 * self.scale
            * self.settings.wheel_scroll_multiplier as f32;
        let target = (self.settings_scroll[page].min(max) - step).clamp(0.0, max);
        let from = self.settings_scroll_now();
        if (target - from).abs() < 0.01 {
            return;
        }
        if self.settings_edit.is_some() {
            self.commit_settings_edit();
        }
        self.hover = Hit::None;
        self.settings_scroll[page] = target;
        self.settings_scroll_anim = Some(AnimState {
            started: Instant::now(),
            from,
            to: target,
            duration_ms: (150.0 + (target - from).abs() * 0.12).min(300.0) as u32,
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
        let done = self.settings_scroll_anim
            .map(|a| a.started.elapsed().as_millis() >= a.duration_ms as u128)
            .unwrap_or(true);
        if done || !self.settings_open {
            self.stop_settings_scroll();
        }
        if self.settings_open {
            self.redraw_settings();
        }
    }

    /// Land at the target and end the tick thread.
    pub(super) fn stop_settings_scroll(&mut self) {
        self.settings_scroll_anim = None;
        if let Some((running, _)) = self.settings_scroll_tick.take() {
            running.store(false, Ordering::Release);
        }
    }

    fn select_folder(&mut self, name: String) {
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

    fn open_name_input(&mut self) {
        self.name_open = true;
        self.name_text.clear();
        self.name_error = "";
        self.hover = Hit::None;
        self.stop_settings_scroll();
        self.focus_settings_popup();
        if !self.start_name_morph(true) {
            self.show_name_resting();
        }
        // The "+" leaves the panel as the capsule grows.
        self.redraw_settings();
    }

    /// Animated close. The morph captures the capsule first.
    fn close_name_input(&mut self) {
        if !self.name_open {
            return;
        }
        let morphing = self.start_name_morph(false);
        self.name_open = false;
        self.name_text.clear();
        if !morphing {
            self.hide_name_resting();
        }
        self.redraw_settings();
    }

    /// Immediate teardown (popup closing).
    pub(super) fn end_name_input(&mut self) {
        self.name_open = false;
        self.name_text.clear();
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
        self.redraw_settings();
    }

    /// Click while naming: inside the capsule keeps typing
    /// (its x closes); anywhere else in the panel cancels.
    pub(super) fn name_click(&mut self, panel: ui::Rect, x: f32, y: f32) {
        let bar = ui::folders_name_bar(self.settings_view(panel), self.scale);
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
            self.redraw_settings();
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
            - self.popup_rect(PopupKind::Settings).h;
        self.settings_scroll[3] = below.clamp(0.0, self.settings_max_scroll());
        self.close_name_input();
    }

    /// Capsule in client coordinates.
    pub(super) fn name_bar_client(&self) -> ui::Rect {
        let pop = self.popup_rect(PopupKind::Settings);
        let r = ui::folders_name_bar(self.settings_view(pop), self.scale);
        ui::Rect::new(r.x.round(), r.y.round(), r.w.round(), r.h.round())
    }

    pub(super) fn draw_name_capsule(&self, rect: ui::Rect) {
        let pop = self.popup_rect(PopupKind::Settings);
        let local = ui::Rect::new(rect.x - pop.x, rect.y - pop.y, rect.w, rect.h);
        let mut slot = self.name_panel.borrow_mut();
        if slot.is_none() {
            let Some(popup) = self.popup_ref(PopupKind::Settings) else { return };
            *slot = glass::create_panel(
                &self.dcomp_device, &self.factory, &self.device, &popup._root, local,
                "folder-name", self.paths.logs.join("app.log"),
            ).map_err(|e| self.log(&format!("name panel failed: {e}"))).ok();
        }
        if let (Some(panel), Some(glass)) = (slot.as_mut(), &self.glass) {
            let _ = panel.resize(local);
            panel.set_offset(local.x, local.y);
            glass.draw_input_bar(panel, rect, &self.name_text, self.scale,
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
