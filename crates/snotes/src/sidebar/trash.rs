//! The trash view: what was deleted, each with a Restore button.

use super::{clear, label, Sidebar};
use adw::prelude::*;

impl Sidebar {
    pub(super) fn rebuild_trash(&self) {
        let list = &self.inner.trash_list;
        clear(list);
        let items = self.inner.trash.borrow().clone();
        if items.is_empty() {
            let empty = label("Nothing deleted");
            empty.add_css_class("dim-label");
            empty.set_margin_top(12);
            empty.set_margin_start(6);
            list.append(&empty);
        }
        for item in items {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let text = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            text.set_hexpand(true);
            text.set_valign(gtk4::Align::Center);
            text.append(&label(&item.name));
            let kind = match item.kind {
                crate::store::ItemKind::Notebook => "Notebook",
                crate::store::ItemKind::Section => "Section",
                crate::store::ItemKind::Page => "Page",
            };
            // Where it was: the folder ids above it.
            let from = match item.origin.rsplit_once('/') {
                Some((parent, _)) => format!("{kind} · {}", parent.replace('/', " › ")),
                None => kind.to_string(),
            };
            let small = label(&from);
            small.add_css_class("dim-label");
            small.add_css_class("caption");
            text.append(&small);
            row.append(&text);
            let restore = gtk4::Button::with_label("Restore");
            restore.set_valign(gtk4::Align::Center);
            let (this, id) = (self.clone(), item.id.clone());
            restore.connect_clicked(move |_| this.restore(id.clone()));
            row.append(&restore);
            let list_row = gtk4::ListBoxRow::new();
            list_row.set_activatable(false);
            list_row.add_css_class("trash-row");
            list_row.set_child(Some(&row));
            list.append(&list_row);
        }
    }
}
