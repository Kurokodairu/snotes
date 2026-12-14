//! Never merge automatically. An ink union can bring intentionally erased
//! strokes back, so explain that before the user chooses a pair.
use super::Sidebar;
use crate::store::conflict;
use adw::prelude::*;
use gtk4::{gio, glib};
use std::path::PathBuf;

impl Sidebar {
    pub(super) fn show_conflicts(&self, files: Vec<PathBuf>) {
        let button = &self.inner.conflicts;
        button.set_visible(!files.is_empty());
        button.set_label(&format!("Conflicts ({})", files.len()));
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let scroll = gtk4::ScrolledWindow::builder()
            .child(&list)
            .width_request(260)
            .propagate_natural_height(true)
            .max_content_height(360)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        let pop = gtk4::Popover::new();
        pop.set_child(Some(&scroll));
        for file in files {
            let label = file
                .strip_prefix(self.inner.lib.root())
                .unwrap_or(&file)
                .display()
                .to_string();
            let row = gtk4::Button::new();
            let name = gtk4::Label::new(Some(&label));
            name.set_wrap(true);
            name.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            name.set_xalign(0.);
            row.set_child(Some(&name));
            row.add_css_class("flat");
            let this = self.clone();
            row.connect_clicked(glib::clone!(
                #[weak]
                pop,
                move |_| {
                    pop.popdown();
                    this.review_conflict(file.clone(), &label);
                }
            ));
            list.append(&row);
        }
        button.set_popover(Some(&pop));
    }

    fn review_conflict(&self, file: PathBuf, label: &str) {
        let target = conflict::target(&file);
        let detail = if target.is_some() {
            "Combine both versions, keeping the current title and the larger slide margins. This may bring back deleted content. Both originals will be backed up under .resolved in the page folder."
        } else {
            "This file needs manual review. Both versions are still on disk."
        };
        let dialog = adw::AlertDialog::new(
            Some("Review sync conflict"),
            Some(&format!("{label}\n\n{detail}")),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("folder", "Show folder")]);
        dialog.set_close_response("cancel");
        if target.is_some() {
            dialog.add_response("merge", "Merge");
        }
        let this = self.clone();
        dialog.connect_response(None, move |_, choice| {
            if choice == "folder" {
                if let Some(dir) = file.parent() {
                    let launcher = gtk4::FileLauncher::new(Some(&gio::File::for_path(dir)));
                    launcher.launch(gtk4::Window::NONE, gio::Cancellable::NONE, |_| {});
                }
                return;
            }
            if choice != "merge" {
                return;
            }
            let Some((page, _)) = target.clone() else {
                return;
            };
            let canvas = &this.inner.canvas;
            let reopen = canvas.page_path().as_ref() == Some(&page);
            if reopen && !canvas.close_page() {
                return;
            }
            let (file, this) = (file.clone(), this.clone());
            this.inner.toasts.set_sensitive(false);
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || conflict::merge(&file)).await;
                this.inner.toasts.set_sensitive(true);
                match result {
                    Ok(Ok(())) => {
                        this.toast("Merged. Both originals are in the page’s .resolved folder.")
                    }
                    Ok(Err(e)) => this.toast(&format!("Cannot merge: {e}")),
                    Err(_) => this.toast("Merge interrupted. Check the page folder."),
                }
                if reopen {
                    this.inner.canvas.open_page(page);
                }
                this.refresh();
            });
        });
        dialog.present(Some(&self.inner.root));
    }
}
