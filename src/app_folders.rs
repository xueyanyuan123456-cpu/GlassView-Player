//! Multiple favorites folders: settings sub-page 3 and the
//! new-folder name input (the search capsule's liquid morph,
//! hosted on the settings popup).
use super::*;
use crate::favorites::{list_folders, valid_folder_name, FavoritesStore};

impl App {
    pub(super) fn open_folders_page(&mut self) {
        self.fav_folders = list_folders(&self.paths.data_dir());
        self.fav_scroll = 0;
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
        let index = self.fav_scroll + row - ui::FOLDERS_FIRST_ROW;
        if let Some(name) = self.fav_folders.get(index).cloned() {
            self.select_folder(name);
        }
        self.redraw_settings();
    }

    pub(super) fn folders_wheel(&mut self, delta: i32) {
        let max = self.fav_folders.len().saturating_sub(ui::FOLDERS_VISIBLE);
        let next = if delta < 0 {
            (self.fav_scroll + 1).min(max)
        } else {
            self.fav_scroll.saturating_sub(1)
        };
        if next != self.fav_scroll {
            self.stop_page_anim(true);
            self.fav_scroll = next;
            self.redraw_settings();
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
        self.redraw_settings_page();
        self.focus_settings_popup();
        if !self.start_name_morph(true) {
            self.show_name_resting();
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

    /// Full settings repaint that leaves the capsule alone.
    fn redraw_settings_page(&mut self) {
        self.hover = Hit::None;
        self.redraw_settings();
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
        let bar = ui::folders_name_bar(panel, self.scale);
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
        let at = self.fav_folders.iter().position(|n| *n == name).unwrap_or(0);
        self.fav_scroll = (at + 1).saturating_sub(ui::FOLDERS_VISIBLE);
        self.close_name_input();
    }

    /// Capsule in client coordinates.
    pub(super) fn name_bar_client(&self) -> ui::Rect {
        let r = ui::folders_name_bar(self.popup_rect(PopupKind::Settings), self.scale);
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
