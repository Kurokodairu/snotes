//! Keep a handful of recently visited pages one click away. Only the active
//! page owns an engine. Switching tabs follows the ordinary save/open path.
use super::Sidebar;
use crate::library::PageKind;
use adw::prelude::*;
use gtk4::{glib, Align, Orientation};
use std::path::PathBuf;

impl Sidebar {
    pub fn tabs(&self) -> gtk4::ScrolledWindow {
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::External)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .hexpand(true)
            .child(&self.inner.tabs)
            .build();
        scroll.set_propagate_natural_width(true);
        scroll.add_css_class("tabs");
        scroll
    }

    pub fn focus_search(&self) {
        self.inner.trash_button.set_active(false);
        self.inner.search.grab_focus();
        self.inner.search.select_region(0, -1);
    }

    pub(super) fn refresh_tabs(&self) {
        let tabs = &self.inner.tabs;
        while let Some(child) = tabs.first_child() {
            tabs.remove(&child);
        }
        let current = self.inner.open.borrow();
        let snapshot = self.inner.snapshot.borrow();
        let mut recent = self.inner.recent.borrow_mut();
        let find = |path: &PathBuf| {
            snapshot
                .notebooks
                .iter()
                .flat_map(|n| &n.sections)
                .flat_map(|s| &s.pages)
                .find(|p| p.path == *path)
        };
        recent.retain(|p| Some(p) == current.as_ref() || find(p).is_some());
        let place = |path: &PathBuf| {
            snapshot.notebooks.iter().find_map(|n| {
                n.sections.iter().find_map(|s| {
                    s.pages
                        .iter()
                        .any(|p| p.path == *path)
                        .then(|| format!("{} › {}", n.name, s.name))
                })
            })
        };
        for (index, path) in recent.iter().enumerate() {
            let active = Some(path) == current.as_ref();
            // A compact tab: number, kind icon, title, and a close button
            // that only shows on the current or hovered tab (CSS).
            let tab = gtk4::Box::new(Orientation::Horizontal, 0);
            tab.add_css_class("page-tab");
            if active {
                tab.add_css_class("current");
            }
            let entry = find(path);
            let title = entry.map(|p| p.title.clone()).unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            let deck = entry.is_some_and(|p| p.kind == PageKind::Deck);
            let name = super::label(&title);
            name.set_max_width_chars(18);
            name.set_width_chars(3);
            let face = gtk4::Box::new(Orientation::Horizontal, 6);
            if index < 9 {
                let number = gtk4::Label::new(Some(&(index + 1).to_string()));
                number.add_css_class("tab-number");
                number.add_css_class("dim-label");
                number.add_css_class("caption");
                number.add_css_class("numeric");
                face.append(&number);
            }
            let icon = gtk4::Image::from_icon_name(if deck {
                "x-office-presentation-symbolic"
            } else {
                "text-x-generic-symbolic"
            });
            // Not "page-icon": an icon identical to the sidebar row's shares
            // one render node with it, which crashes the broadway test server.
            icon.add_css_class("tab-icon");
            face.append(&icon);
            face.append(&name);
            let tooltip = match place(path) {
                Some(place) => format!("{title}\n{place}"),
                None => title.clone(),
            };
            let open = gtk4::Button::builder()
                .child(&face)
                .tooltip_text(&tooltip)
                .build();
            open.add_css_class("flat");
            open.add_css_class("tab-face");
            let canvas = self.inner.canvas.clone();
            let target = path.clone();
            open.connect_clicked(move |_| canvas.open_page(target.clone()));
            tab.append(&open);

            let close_tab = {
                let this = self.clone();
                let target = path.clone();
                move || {
                    if active && !this.inner.canvas.close_page() {
                        return;
                    }
                    this.inner.recent.borrow_mut().retain(|p| *p != target);
                    if active {
                        this.inner.open.borrow_mut().take();
                        this.inner.state.borrow_mut().last_page = None;
                        this.save_state();
                        this.inner.list.unselect_all();
                        let next = this.inner.recent.borrow().first().cloned();
                        if let Some(next) = next {
                            this.inner.canvas.open_page(next);
                        }
                    }
                    this.refresh_tabs();
                }
            };
            let close = gtk4::Button::from_icon_name("window-close-symbolic");
            close.add_css_class("flat");
            close.add_css_class("circular");
            close.add_css_class("close-tab");
            close.set_tooltip_text(Some("Close tab"));
            close.set_valign(Align::Center);
            let on_close = close_tab.clone();
            close.connect_clicked(move |_| on_close());
            tab.append(&close);
            // Middle click anywhere on the tab closes it, as in browsers.
            let middle = gtk4::GestureClick::new();
            middle.set_button(gtk4::gdk::BUTTON_MIDDLE);
            middle.connect_released(move |gesture, _, _, _| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                close_tab();
            });
            tab.add_controller(middle);
            tabs.append(&tab);
        }
        let new = gtk4::Button::from_icon_name("list-add-symbolic");
        new.add_css_class("flat");
        new.add_css_class("circular");
        new.add_css_class("new-tab");
        new.set_valign(Align::Center);
        new.set_tooltip_text(Some("New exercise (Ctrl+N)"));
        let canvas = &self.inner.canvas;
        new.connect_clicked(glib::clone!(
            #[weak]
            canvas,
            move |_| canvas.new_exercise_page()
        ));
        tabs.append(&new);
    }
}
