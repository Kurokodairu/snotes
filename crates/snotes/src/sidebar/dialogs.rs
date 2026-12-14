//! The navigator's prompts: a name, a section to move a page to, a notebook
//! colour. Each calls back only when the user confirmed.

use super::{colour_class, label};
use crate::store::NOTEBOOK_COLOURS;
use adw::prelude::*;
use std::path::PathBuf;
use std::rc::Rc;

/// Ask for a name. `done` gets the trimmed text, never empty.
pub(super) fn ask_name(
    parent: &impl IsA<gtk4::Widget>,
    heading: &str,
    initial: &str,
    confirm: &str,
    done: impl Fn(String) + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), None);
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_max_length(crate::store::NAME_MAX as i32);
    entry.set_activates_default(true);
    dialog.set_extra_child(Some(&entry));
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", confirm)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    dialog.set_focus(Some(&entry));
    dialog.connect_response(Some("ok"), move |_, _| {
        let text = entry.text().trim().to_string();
        if !text.is_empty() {
            done(text);
        }
    });
    dialog.present(Some(parent));
}

/// Ask which section a page should move to. `targets` are (label, section
/// folder); `done` gets the chosen folder.
pub(super) fn ask_move(
    parent: &impl IsA<gtk4::Widget>,
    title: &str,
    targets: &[(String, PathBuf)],
    done: impl Fn(PathBuf) + 'static,
) {
    let heading = format!("Move “{title}” to");
    let dialog = adw::AlertDialog::new(Some(&heading), None);
    dialog.add_responses(&[("cancel", "Cancel")]);
    dialog.set_close_response("cancel");
    if targets.is_empty() {
        dialog.set_body("There is no other section yet.");
    } else {
        let list = gtk4::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk4::SelectionMode::None);
        for (name, _) in targets {
            let row = label(name);
            row.set_margin_top(12);
            row.set_margin_bottom(12);
            row.set_margin_start(12);
            row.set_margin_end(12);
            list.append(&row);
        }
        let paths: Vec<PathBuf> = targets.iter().map(|(_, p)| p.clone()).collect();
        let close = dialog.downgrade();
        list.connect_row_activated(move |_, row| {
            if let Some(path) = usize::try_from(row.index()).ok().and_then(|i| paths.get(i)) {
                done(path.clone());
            }
            if let Some(dialog) = close.upgrade() {
                dialog.close();
            }
        });
        let scroll = gtk4::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk4::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(360);
        scroll.set_child(Some(&list));
        dialog.set_extra_child(Some(&scroll));
    }
    dialog.present(Some(parent));
}

/// Ask for a notebook or section colour. `done` gets the palette index, or `None` for
/// the automatic colour.
pub(super) fn ask_colour(
    parent: &impl IsA<gtk4::Widget>,
    item: &str,
    current: u8,
    done: impl Fn(Option<u8>) + 'static,
) {
    let heading = format!("Colour of “{item}”");
    let dialog = adw::AlertDialog::new(Some(&heading), None);
    dialog.add_responses(&[("cancel", "Cancel"), ("auto", "Automatic")]);
    dialog.set_close_response("cancel");
    let done = Rc::new(done);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_halign(gtk4::Align::Center);
    for c in 0..NOTEBOOK_COLOURS {
        let button = gtk4::Button::new();
        button.add_css_class("nb-swatch");
        button.add_css_class(&colour_class(c));
        if c == current {
            button.add_css_class("selected");
        }
        let (done, close) = (done.clone(), dialog.downgrade());
        button.connect_clicked(move |_| {
            done(Some(c));
            if let Some(dialog) = close.upgrade() {
                dialog.close();
            }
        });
        row.append(&button);
    }
    dialog.set_extra_child(Some(&row));
    dialog.connect_response(Some("auto"), move |_, _| done(None));
    dialog.present(Some(parent));
}
