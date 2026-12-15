//! The navigator's rows: the notebook switcher's list, section headers, page
//! rows and the "new" rows, with their menus and drag and drop.

use super::{clear, colour_class, dialogs, dot, label, lookup::BATCH, this_year, Action, Sidebar};
use crate::canvas::Reveal;
use crate::library::{short_date, Notebook, PageEntry, PageKind, Section, Snapshot};
use crate::search::ContentHit;
use crate::transcript::BlockKey;
use adw::prelude::*;
use gtk4::{gdk, glib};
use std::path::PathBuf;
use std::rc::Rc;

/// What a row of the list stands for.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum RowKind {
    /// A section header: notebook id and section id.
    Section(String, String),
    Page(PathBuf),
    /// A search hit inside a page.
    Found(PathBuf, crate::canvas::Reveal),
    /// A row that only holds a button.
    Other,
}

/// What a row stands for, as text carried by drag and drop:
/// `nb|<id>`, `sec|<notebook>|<id>` or `pg|<notebook>|<section>|<id>`.
fn drag_id(parts: &[&str]) -> String {
    parts.join("|")
}

/// A flat, left-aligned button for a popover list.
fn item(text: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.set_child(Some(&label(text)));
    button.add_css_class("flat");
    button.add_css_class("menu-item");
    button
}

fn warned(name: &str, damaged: bool) -> String {
    if damaged {
        format!("{name} ⚠")
    } else {
        name.to_string()
    }
}

impl Sidebar {
    // ---- notebook switcher --------------------------------------------------

    pub(super) fn rebuild_switcher(&self, snapshot: &Snapshot) {
        let inner = &self.inner;
        let current = self.current_notebook();
        for c in 0..crate::store::NOTEBOOK_COLOURS {
            inner.switcher_dot.remove_css_class(&colour_class(c));
        }
        match &current {
            Some(nb) => {
                inner.switcher_dot.add_css_class(&colour_class(nb.colour));
                inner.switcher_name.set_text(&warned(&nb.name, nb.damaged));
            }
            None => inner.switcher_name.set_text("No notebook"),
        }
        inner.switcher_dot.set_visible(current.is_some());

        let items = &inner.switcher_items;
        while let Some(child) = items.first_child() {
            items.remove(&child);
        }
        let close = {
            let switcher = inner.switcher.clone();
            move || switcher.popdown()
        };
        for nb in &snapshot.notebooks {
            let face = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            face.append(&dot(Some(nb.colour)));
            let name = label(&warned(&nb.name, nb.damaged));
            name.set_hexpand(true);
            face.append(&name);
            if current.as_ref().is_some_and(|c| c.id == nb.id) {
                face.append(&gtk4::Image::from_icon_name("object-select-symbolic"));
            }
            let button = gtk4::Button::new();
            button.set_child(Some(&face));
            button.add_css_class("flat");
            button.add_css_class("menu-item");
            let (this, id, close) = (self.clone(), nb.id.clone(), close.clone());
            button.connect_clicked(move |_| {
                close();
                this.select_notebook(&id);
            });
            // Notebooks are reordered by dragging one onto another here.
            let id = drag_id(&["nb", &nb.id]);
            self.drag_source(&button, &id);
            self.drop_target(&button, &id);
            items.append(&button);
        }
        if !snapshot.notebooks.is_empty() {
            items.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        }

        let add = |text: &str, action: Action| {
            let button = item(text);
            let close = close.clone();
            button.connect_clicked(move |_| {
                close();
                action();
            });
            items.append(&button);
        };
        let this = self.clone();
        add("New notebook…", Rc::new(move || this.ask_new_notebook()));
        let Some(nb) = current else { return };
        let (this, book) = (self.clone(), nb.clone());
        add(
            "Rename…",
            Rc::new(move || {
                let (this2, path) = (this.clone(), book.path.clone());
                dialogs::ask_name(
                    &this.inner.root,
                    "Rename notebook",
                    &book.name,
                    "Rename",
                    move |name| {
                        let path = path.clone();
                        this2.run(
                            move |lib| lib.rename_notebook(&path, &name),
                            "Could not rename",
                        );
                    },
                );
            }),
        );
        let (this, book) = (self.clone(), nb.clone());
        add(
            "Change colour…",
            Rc::new(move || {
                let (this2, path) = (this.clone(), book.path.clone());
                dialogs::ask_colour(&this.inner.root, &book.name, book.colour, move |colour| {
                    let path = path.clone();
                    this2.run(
                        move |lib| lib.set_notebook_colour(&path, colour),
                        "Could not change the colour",
                    );
                });
            }),
        );
        let (this, path) = (self.clone(), nb.path.clone());
        add("Delete", Rc::new(move || this.delete(&path)));
    }

    pub(super) fn ask_new_notebook(&self) {
        let this = self.clone();
        dialogs::ask_name(
            &self.inner.root,
            "New notebook",
            "",
            "Create",
            move |name| {
                let this2 = this.clone();
                let lib = this.inner.lib.clone();
                // The new notebook becomes the current one.
                glib::spawn_future_local(async move {
                    match gtk4::gio::spawn_blocking(move || lib.create_notebook(&name)).await {
                        Ok(Ok(path)) => {
                            if let Some(id) = path.file_name() {
                                this2.remember(&id.to_string_lossy(), None);
                            }
                        }
                        Ok(Err(e)) => {
                            this2.show_toast(&format!("Could not create the notebook: {e}"), None);
                        }
                        Err(_) => this2.show_toast("Could not create the notebook", None),
                    }
                    this2.refresh();
                });
            },
        );
    }

    // ---- the list -----------------------------------------------------------

    pub(super) fn rebuild_list(&self) {
        let list = &self.inner.list;
        clear(list);
        let mut kinds = Vec::new();
        let snapshot = self.inner.snapshot.borrow().clone();
        let open = self.inner.open.borrow().clone();
        let mut push = |row: gtk4::ListBoxRow, kind: RowKind| {
            if let RowKind::Page(path) = &kind {
                list.append(&row);
                if open.as_deref() == Some(path.as_path()) {
                    list.select_row(Some(&row));
                }
            } else {
                row.set_selectable(false);
                row.set_activatable(matches!(kind, RowKind::Section(..) | RowKind::Found(..)));
                list.append(&row);
            }
            kinds.push(kind);
        };

        let query = self.inner.query.borrow().clone();
        if !query.trim().is_empty() {
            let hits = snapshot.search(&query);
            let found = label(&match hits.len() {
                0 => "No pages found".to_string(),
                1 => "1 page".to_string(),
                n => format!("{n} pages"),
            });
            found.add_css_class("dim-label");
            found.add_css_class("caption");
            push(plain_row(&found, "note-row"), RowKind::Other);
            let lookup = &self.inner.lookup;
            let more_titles = hits.len() > lookup.titles.get();
            for h in hits.into_iter().take(lookup.titles.get()) {
                let nb = &snapshot.notebooks[h.notebook];
                let sec = &nb.sections[h.section];
                let page = &sec.pages[h.page];
                let place = format!("{} › {}", nb.name, sec.name);
                push(
                    self.page_row(nb, sec, page, Some(&place)),
                    RowKind::Page(page.path.clone()),
                );
            }
            if more_titles {
                let next = quiet_button("list-add-symbolic", "More pages");
                let this = self.clone();
                next.connect_clicked(move |_| {
                    let count = &this.inner.lookup.titles;
                    count.set(count.get() + BATCH);
                    this.rebuild_list();
                });
                push(plain_row(&next, "note-row"), RowKind::Other);
            }
            let hits = lookup.hits.borrow();
            let limit = lookup.results.get();
            let heading = label(&match hits.as_ref().map(Vec::len) {
                None => "Searching inside pages…".to_string(),
                Some(0) => "No matches inside pages".to_string(),
                Some(1) => "1 match inside pages".to_string(),
                Some(n) if n > limit => format!("First {limit} matches inside pages"),
                Some(n) => format!("{n} matches inside pages"),
            });
            heading.add_css_class("dim-label");
            heading.add_css_class("caption");
            push(plain_row(&heading, "note-row"), RowKind::Other);
            for hit in hits.iter().flatten().take(limit) {
                let reveal = match (hit.key, hit.bbox) {
                    (BlockKey::Row(n), bbox) => Reveal::Slide(n, bbox),
                    (BlockKey::Free(_), Some(bbox)) => Reveal::Ink(bbox),
                    (BlockKey::Free(_), None) => Reveal::Ink((0.0, 0.0, 0.0, 0.0)),
                };
                push(found_row(hit), RowKind::Found(hit.page.clone(), reveal));
            }
            if hits.as_ref().is_some_and(|h| h.len() > limit) {
                let next = quiet_button("list-add-symbolic", "More matches");
                let this = self.clone();
                next.connect_clicked(move |button| {
                    button.set_sensitive(false);
                    let count = &this.inner.lookup.results;
                    count.set(count.get() + BATCH);
                    this.search_content();
                });
                push(plain_row(&next, "note-row"), RowKind::Other);
            }
            *self.inner.rows.borrow_mut() = kinds;
            return;
        }

        let Some(nb) = self.current_notebook() else {
            let button = gtk4::Button::with_label("New notebook…");
            button.add_css_class("pill");
            button.set_halign(gtk4::Align::Center);
            button.set_margin_top(24);
            let this = self.clone();
            button.connect_clicked(move |_| this.ask_new_notebook());
            push(plain_row(&button, "note-row"), RowKind::Other);
            *self.inner.rows.borrow_mut() = kinds;
            return;
        };
        for sec in &nb.sections {
            let closed = self.section_closed(&nb.id, &sec.id);
            push(
                self.section_row(&nb, sec, closed),
                RowKind::Section(nb.id.clone(), sec.id.clone()),
            );
            if closed {
                continue;
            }
            for page in &sec.pages {
                push(
                    self.page_row(&nb, sec, page, None),
                    RowKind::Page(page.path.clone()),
                );
            }
        }
        let new_section = quiet_button("list-add-symbolic", "New section");
        let (this, path) = (self.clone(), nb.path.clone());
        new_section.connect_clicked(move |_| {
            let (this2, path) = (this.clone(), path.clone());
            dialogs::ask_name(&this.inner.root, "New section", "", "Create", move |name| {
                let path = path.clone();
                this2.run(
                    move |lib| lib.create_section(&path, &name).map(|_| ()),
                    "Could not create the section",
                );
            });
        });
        push(plain_row(&new_section, "new-section-row"), RowKind::Other);
        *self.inner.rows.borrow_mut() = kinds;
    }

    pub(super) fn row_activated(&self, row: &gtk4::ListBoxRow) {
        let kind = usize::try_from(row.index())
            .ok()
            .and_then(|i| self.inner.rows.borrow().get(i).cloned());
        match kind {
            Some(RowKind::Section(nb, sec)) => self.toggle_section(&nb, &sec),
            Some(RowKind::Page(path)) => self.inner.canvas.open_page(path),
            Some(RowKind::Found(path, reveal)) => self.inner.canvas.open_page_at(path, reveal),
            Some(RowKind::Other) | None => {}
        }
    }

    fn section_row(&self, nb: &Notebook, sec: &Section, closed: bool) -> gtk4::ListBoxRow {
        // A compact group header: chevron, colour dot, name, page count.
        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let arrow = gtk4::Image::from_icon_name(if closed {
            "pan-end-symbolic"
        } else {
            "pan-down-symbolic"
        });
        arrow.add_css_class("dim-label");
        arrow.add_css_class("section-arrow");
        content.append(&arrow);
        content.append(&dot(Some(sec.colour)));
        let name = label(&warned(&sec.name, sec.damaged));
        name.set_hexpand(true);
        name.add_css_class("section-name");
        name.add_css_class("caption-heading");
        content.append(&name);
        if !sec.pages.is_empty() {
            let count = label(&sec.pages.len().to_string());
            count.add_css_class("dim-label");
            count.add_css_class("caption");
            count.add_css_class("numeric");
            count.add_css_class("row-count");
            content.append(&count);
        }

        let (this, path, name) = (self.clone(), sec.path.clone(), sec.name.clone());
        let rename: Action = Rc::new(move || {
            let (this2, path) = (this.clone(), path.clone());
            dialogs::ask_name(
                &this.inner.root,
                "Rename section",
                &name,
                "Rename",
                move |name| {
                    let path = path.clone();
                    this2.run(
                        move |lib| lib.rename_section(&path, &name),
                        "Could not rename",
                    );
                },
            );
        });
        let (this, path, name, current) =
            (self.clone(), sec.path.clone(), sec.name.clone(), sec.colour);
        let colour: Action = Rc::new(move || {
            let (this2, path) = (this.clone(), path.clone());
            dialogs::ask_colour(&this.inner.root, &name, current, move |colour| {
                let path = path.clone();
                this2.run(
                    move |lib| lib.set_section_colour(&path, colour),
                    "Could not change the colour",
                );
            });
        });
        let (this, path) = (self.clone(), sec.path.clone());
        let delete: Action = Rc::new(move || this.delete(&path));
        let row = gtk4::ListBoxRow::new();
        row.add_css_class("section-row");
        let add = self.new_page_button(nb, sec);
        content.append(&add);
        // "+" (or Insert) on a focused header opens the same menu.
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let plain =
                !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
            if plain
                && matches!(
                    key,
                    gdk::Key::plus | gdk::Key::KP_Add | gdk::Key::Insert | gdk::Key::KP_Insert
                )
            {
                add.popup();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        row.add_controller(keys);
        content.append(&self.row_menu(
            &row,
            vec![
                ("Rename…", rename),
                ("Change colour…", colour),
                ("Delete", delete),
            ],
        ));
        row.set_child(Some(&content));
        let id = drag_id(&["sec", &nb.id, &sec.id]);
        self.drag_source(&row, &id);
        self.drop_target(&row, &id);
        row
    }

    /// A page row. `place` ("Notebook › Section") is shown for search hits.
    fn page_row(
        &self,
        nb: &Notebook,
        sec: &Section,
        page: &PageEntry,
        place: Option<&str>,
    ) -> gtk4::ListBoxRow {
        // One line: kind icon, title, short date on the right. Search hits
        // add a second line with where the page lives.
        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let icon = gtk4::Image::from_icon_name(if page.kind == PageKind::Deck {
            "x-office-presentation-symbolic"
        } else {
            "text-x-generic-symbolic"
        });
        icon.add_css_class("page-icon");
        icon.set_valign(gtk4::Align::Center);
        content.append(&icon);
        let text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        text.set_hexpand(true);
        text.set_valign(gtk4::Align::Center);
        let title = label(&warned(&page.title, page.damaged));
        title.add_css_class("page-title");
        text.append(&title);
        if let Some(place) = place {
            let place = label(place);
            place.add_css_class("dim-label");
            place.add_css_class("caption");
            text.append(&place);
        }
        content.append(&text);
        let meta = if page.kind == PageKind::Unknown {
            let unreadable = label("Unreadable");
            unreadable.add_css_class("warning");
            Some(unreadable)
        } else {
            page.date.as_deref().map(|d| {
                let date = label(&short_date(d, this_year()));
                date.add_css_class("dim-label");
                date
            })
        };
        if let Some(meta) = meta {
            meta.add_css_class("caption");
            meta.add_css_class("numeric");
            meta.add_css_class("row-meta");
            meta.set_valign(gtk4::Align::Center);
            content.append(&meta);
        }

        let (this, entry) = (self.clone(), page.clone());
        let rename: Action = Rc::new(move || {
            let (this2, path) = (this.clone(), entry.path.clone());
            dialogs::ask_name(
                &this.inner.root,
                "Rename page",
                &entry.title,
                "Rename",
                move |title| this2.rename_page(&path, &title),
            );
        });
        // Every other section is a place the page can be moved to.
        let current_section = sec.path.clone();
        let (this, entry) = (self.clone(), page.clone());
        let move_to: Action = Rc::new(move || {
            let targets: Vec<(String, PathBuf)> = this
                .inner
                .snapshot
                .borrow()
                .notebooks
                .iter()
                .flat_map(|book| {
                    book.sections
                        .iter()
                        .filter(|s| s.path != current_section)
                        .map(move |s| (format!("{} › {}", book.name, s.name), s.path.clone()))
                })
                .collect();

            let (this2, path) = (this.clone(), entry.path.clone());
            dialogs::ask_move(&this.inner.root, &entry.title, &targets, move |to| {
                this2.move_page(&path, &to);
            });
        });
        let (this, path) = (self.clone(), page.path.clone());
        let delete: Action = Rc::new(move || this.delete(&path));

        let row = gtk4::ListBoxRow::new();
        row.add_css_class("page-row");
        row.set_tooltip_text(Some(&page.title));
        content.append(&self.row_menu(
            &row,
            vec![
                ("Rename…", rename),
                ("Move to…", move_to),
                ("Delete", delete),
            ],
        ));
        row.set_child(Some(&content));
        let id = drag_id(&["pg", &nb.id, &sec.id, &page.id]);
        self.drag_source(&row, &id);
        self.drop_target(&row, &id);
        row
    }

    /// The "+" on a section header: a menu to import a PDF or start a blank
    /// exercise page in that section. Always shown (pens cannot hover), and
    /// at least as large as the ⋯ button so it stays easy to hit.
    fn new_page_button(&self, nb: &Notebook, sec: &Section) -> gtk4::MenuButton {
        let button = gtk4::MenuButton::new();
        button.set_icon_name("list-add-symbolic");
        button.add_css_class("flat");
        button.add_css_class("section-add");
        button.set_valign(gtk4::Align::Center);
        button.set_size_request(32, 32);
        let tip = format!("New page in {}", sec.name);
        button.set_tooltip_text(Some(&tip));
        button.update_property(&[gtk4::accessible::Property::Label(&tip)]);
        let items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let popover = gtk4::Popover::new();
        popover.add_css_class("menu");
        popover.set_child(Some(&items));
        button.set_popover(Some(&popover));

        let import = item("Import PDF…");
        let exercise = item("Blank exercise page");
        items.append(&import);
        items.append(&exercise);
        // The page is created in this section, whichever was used last.
        let (this, pop) = (self.clone(), popover.clone());
        let (n, s) = (nb.id.clone(), sec.id.clone());
        import.connect_clicked(move |b| {
            pop.popdown();
            this.remember(&n, Some(&s));
            crate::toolbar::choose_pdf(b, this.inner.canvas.clone());
        });
        let (this, pop) = (self.clone(), popover);
        let (n, s) = (nb.id.clone(), sec.id.clone());
        exercise.connect_clicked(move |_| {
            pop.popdown();
            this.remember(&n, Some(&s));
            this.inner.canvas.new_exercise_page();
        });
        button
    }

    // ---- menus ----------------------------------------------------------------

    /// The ⋯ button of a row. It is quiet until the row is hovered or
    /// selected; a right-click or a long press anywhere on the row opens the
    /// same menu, so pen and finger need not hit the button.
    fn row_menu(&self, row: &gtk4::ListBoxRow, entries: Vec<(&str, Action)>) -> gtk4::MenuButton {
        let button = gtk4::MenuButton::new();
        button.set_icon_name("view-more-symbolic");
        button.add_css_class("flat");
        button.add_css_class("row-action");
        button.set_valign(gtk4::Align::Center);
        let popover = gtk4::Popover::new();
        popover.add_css_class("menu");
        let items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        popover.set_child(Some(&items));
        button.set_popover(Some(&popover));
        for (text, action) in entries {
            let entry = item(text);
            let pop = popover.clone();
            entry.connect_clicked(move |_| {
                pop.popdown();
                action();
            });
            items.append(&entry);
        }

        let right = gtk4::GestureClick::new();
        right.set_button(gdk::BUTTON_SECONDARY);
        let menu = button.clone();
        right.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if !menu.popover().is_some_and(|p| p.is_visible()) {
                menu.popup();
            }
        });
        row.add_controller(right);
        let hold = gtk4::GestureLongPress::new();
        hold.set_touch_only(false);
        let menu = button.clone();
        hold.connect_pressed(move |gesture, _, _| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if !menu.popover().is_some_and(|p| p.is_visible()) {
                menu.popup();
            }
        });
        row.add_controller(hold);
        // The context-menu key and Shift+F10 open it from the keyboard.
        let keys = gtk4::EventControllerKey::new();
        let menu = button.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let shift_f10 = key == gdk::Key::F10 && mods.contains(gdk::ModifierType::SHIFT_MASK);
            if key == gdk::Key::Menu || shift_f10 {
                menu.popup();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        row.add_controller(keys);
        button
    }

    // ---- drag and drop ----------------------------------------------------

    fn drag_source(&self, widget: &impl IsA<gtk4::Widget>, id: &str) {
        let source = gtk4::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let id = id.to_string();
        source
            .connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id.to_value())));
        widget.add_controller(source);
    }

    fn drop_target(&self, widget: &impl IsA<gtk4::Widget>, target_id: &str) {
        let target = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let (this, target_id) = (self.clone(), target_id.to_string());
        target.connect_drop(move |_, value, _, _| match value.get::<String>() {
            Ok(dragged) => this.reorder(&dragged, &target_id),
            Err(_) => false,
        });
        widget.add_controller(target);
    }

    /// `dragged` was dropped on `target`: siblings change order, and a page
    /// dropped on another section (its header or one of its pages) moves there.
    pub(super) fn reorder(&self, dragged: &str, target: &str) -> bool {
        let d: Vec<&str> = dragged.split('|').collect();
        let t: Vec<&str> = target.split('|').collect();
        let snapshot = self.inner.snapshot.borrow().clone();
        let moved = crate::library::move_id;
        let section = |nb: &str, sec: &str| {
            snapshot
                .notebooks
                .iter()
                .find(|n| n.id == nb)
                .and_then(|n| n.sections.iter().find(|s| s.id == sec))
                .cloned()
        };
        match (d.as_slice(), t.as_slice()) {
            (["nb", from], ["nb", to]) if from != to => {
                let ids = snapshot.notebooks.iter().map(|n| n.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    self.run(
                        move |lib| lib.reorder_notebooks(&order),
                        "Could not reorder",
                    );
                }
                true
            }
            (["sec", nb, from], ["sec", nb2, to]) if nb == nb2 && from != to => {
                let Some(book) = snapshot.notebooks.iter().find(|n| n.id == *nb) else {
                    return false;
                };
                let ids = book.sections.iter().map(|s| s.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    let path = book.path.clone();
                    self.run(
                        move |lib| lib.reorder_sections(&path, &order),
                        "Could not reorder",
                    );
                }
                true
            }
            (["pg", nb, sec, from], ["pg", nb2, sec2, to])
                if nb == nb2 && sec == sec2 && from != to =>
            {
                let Some(section) = section(nb, sec) else {
                    return false;
                };
                let ids = section.pages.iter().map(|p| p.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    let path = section.path.clone();
                    self.run(
                        move |lib| lib.reorder_pages(&path, &order),
                        "Could not reorder",
                    );
                }
                true
            }
            (["pg", nb, sec, page], ["pg", nb2, sec2, _] | ["sec", nb2, sec2])
                if (nb, sec) != (nb2, sec2) =>
            {
                let (Some(from), Some(to)) = (section(nb, sec), section(nb2, sec2)) else {
                    return false;
                };
                self.move_page(&from.path.join(page), &to.path);
                true
            }
            _ => false,
        }
    }
}

/// A search hit inside a page: its title, where on the page, and a snippet.
fn found_row(hit: &ContentHit) -> gtk4::ListBoxRow {
    let text = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text.append(&label(&hit.title));
    let place = label(&hit.place());
    place.add_css_class("dim-label");
    place.add_css_class("caption");
    text.append(&place);
    let snippet = label(&hit.snippet);
    snippet.add_css_class("caption");
    snippet.set_wrap(true);
    snippet.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    snippet.set_lines(2);
    snippet.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    text.append(&snippet);
    let row = gtk4::ListBoxRow::new();
    row.add_css_class("found-row");
    row.set_child(Some(&text));
    row
}

fn plain_row(child: &impl IsA<gtk4::Widget>, class: &str) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.add_css_class(class);
    row.set_child(Some(child));
    row
}

fn quiet_content(icon: &str, text: &str) -> gtk4::Box {
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    content.append(&gtk4::Image::from_icon_name(icon));
    content.append(&label(text));
    content
}

/// A flat, dim button with an icon and a label, left aligned.
fn quiet_button(icon: &str, text: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.set_child(Some(&quiet_content(icon, text)));
    button.add_css_class("flat");
    button.add_css_class("quiet");
    button.set_halign(gtk4::Align::Start);
    button
}
