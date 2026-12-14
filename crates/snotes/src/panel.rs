//! Transcript preview stays local. Only an explicit submit can start a request.
use crate::canvas::{Canvas, Reveal};
use crate::chat;
use crate::transcript::BlockKey;
use adw::prelude::*;
use gtk4::{gio, glib, Orientation};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

fn label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label.set_width_chars(1);
    label.set_hexpand(true);
    label
}

pub fn build(
    canvas: &Canvas,
    root: PathBuf,
    strip: &gtk4::Box,
    paper: &gtk4::Overlay,
) -> adw::OverlaySplitView {
    let split = adw::OverlaySplitView::new();
    split.set_sidebar_position(gtk4::PackType::End);
    split.set_content(Some(paper));
    split.set_min_sidebar_width(294.);
    split.set_max_sidebar_width(390.);
    split.set_sidebar_width_fraction(0.34);
    split.set_enable_show_gesture(false);
    split.set_show_sidebar(false);
    let toggle = gtk4::ToggleButton::with_label("Ask notes");
    toggle.add_css_class("flat");
    toggle.set_tooltip_text(Some("Transcript and chat (Ctrl+J)"));
    split
        .bind_property("show-sidebar", &toggle, "active")
        .sync_create()
        .bidirectional()
        .build();
    strip.append(&toggle);

    let panel = gtk4::Box::new(Orientation::Vertical, 10);
    panel.add_css_class("notes-panel");
    split.set_sidebar(Some(&panel));
    let heading = gtk4::Box::new(Orientation::Horizontal, 6);
    let place = label("Transcript");
    place.add_css_class("heading");
    let close = gtk4::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("flat");
    close.set_tooltip_text(Some("Close notes panel"));
    close.connect_clicked(glib::clone!(
        #[weak]
        split,
        move |_| split.set_show_sidebar(false)
    ));
    heading.append(&place);
    heading.append(&close);
    panel.append(&heading);
    let preview = label("Open a page to see its transcript.");
    let transcript = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(128)
        .child(&preview)
        .build();
    panel.append(&transcript);
    let conversation = gtk4::Box::new(Orientation::Vertical, 10);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&conversation)
        .build();
    let history = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    let tools = gtk4::Box::new(Orientation::Horizontal, 6);
    let slide = gtk4::CheckButton::with_label("This slide only");
    slide.set_hexpand(true);
    let clear = gtk4::Button::with_label("Clear");
    clear.add_css_class("flat");
    clear.set_tooltip_text(Some("Forget this conversation"));
    clear.connect_clicked(glib::clone!(
        #[weak]
        conversation,
        #[strong]
        history,
        move |_| {
            history.borrow_mut().clear();
            while let Some(child) = conversation.first_child() {
                conversation.remove(&child);
            }
        }
    ));
    tools.append(&slide);
    tools.append(&clear);
    panel.append(&gtk4::Separator::new(Orientation::Horizontal));
    panel.append(&tools);
    panel.append(&scroll);
    let notice=label("OpenRouter receives your question, recent chat and matching excerpts. “This slide” includes the slide image and ink.");
    notice.add_css_class("caption");
    notice.add_css_class("dim-label");
    panel.append(&notice);
    let input = gtk4::Box::new(Orientation::Horizontal, 5);
    let entry = gtk4::Entry::builder()
        .placeholder_text("Ask your notes…")
        .hexpand(true)
        .max_length(2000)
        .build();
    let send = gtk4::Button::from_icon_name("go-up-symbolic");
    send.set_tooltip_text(Some("Send to OpenRouter"));
    send.add_css_class("suggested-action");
    input.append(&entry);
    input.append(&send);
    panel.append(&input);
    entry.connect_activate(glib::clone!(
        #[weak]
        send,
        move |_| send.emit_clicked()
    ));

    let busy = Rc::new(Cell::new(false));
    let last = Rc::new(RefCell::new(None));
    // Poll only the viewport while visible. Debounce changes and discard stale
    // results, including those that arrive after closing the panel.
    glib::timeout_add_local(
        Duration::from_millis(350),
        glib::clone!(
            #[weak]
            split,
            #[weak]
            canvas,
            #[weak]
            preview,
            #[weak]
            place,
            #[weak]
            slide,
            #[strong]
            root,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if !split.shows_sidebar() {
                    last.borrow_mut().take();
                    return glib::ControlFlow::Continue;
                }
                let location = canvas.location();
                let deck = location.as_ref().is_some_and(|l| l.slide.is_some());
                slide.set_sensitive(deck);
                if !deck {
                    slide.set_active(false);
                }
                let Some(loc) = location else {
                    last.borrow_mut().take();
                    place.set_text("Transcript");
                    preview.set_text("Open a page to see its transcript.");
                    return glib::ControlFlow::Continue;
                };
                let id = (loc.clone(), canvas.transcript_revision());
                if !busy.get() && last.borrow().as_ref() != Some(&id) {
                    *last.borrow_mut() = Some(id);
                    busy.set(true);
                    place.set_text("Transcript");
                    preview.set_text("Reading…");
                    let (root, busy, preview, place, canvas) = (
                        root.clone(),
                        busy.clone(),
                        preview.clone(),
                        place.clone(),
                        canvas.clone(),
                    );
                    let target = loc.clone();
                    glib::spawn_future_local(async move {
                        let result =
                            gio::spawn_blocking(move || chat::current(&root, &target)).await;
                        busy.set(false);
                        if canvas.location().as_ref() != Some(&loc) {
                            return;
                        }
                        match result {
                            Ok(Ok(row)) => {
                                place.set_text(&format!("{} · Transcript", row.key.heading()));
                                preview.set_text(if row.notes.is_empty() {
                                    if row.slide.is_empty() {
                                        "No transcript yet."
                                    } else {
                                        place.set_text(&format!(
                                            "{} · Slide text",
                                            row.key.heading()
                                        ));
                                        &row.slide
                                    }
                                } else {
                                    &row.notes
                                });
                            }
                            Ok(Err(e)) => preview.set_text(&e),
                            Err(_) => preview.set_text("Could not read this page."),
                        }
                    });
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    send.connect_clicked(glib::clone!(
        #[weak]
        split,
        #[weak]
        canvas,
        move |send| {
            if !send.is_sensitive() {
                return;
            }
            let question = entry.text().trim().to_string();
            if question.is_empty() {
                return;
            }
            if !crate::transcribe::key_is_set() {
                notice.set_text(
                    "Set OPENROUTER_API_KEY and restart SnoteS to ask questions. Nothing was sent.",
                );
                return;
            }
            let location = if slide.is_active() {
                let Some(loc) = canvas.location().filter(|l| l.slide.is_some()) else {
                    notice.set_text("Open a lecture first.");
                    return;
                };
                if !canvas.save_blocking() {
                    return;
                }
                Some(loc)
            } else {
                None
            };
            let previous = history.borrow().clone();
            let (root, history, send, entry, clear, conversation, scroll, slide) = (
                root.clone(),
                history.clone(),
                send.clone(),
                entry.clone(),
                clear.clone(),
                conversation.clone(),
                scroll.clone(),
                slide.clone(),
            );
            let prompt = label(&question);
            prompt.add_css_class("user-message");
            conversation.append(&prompt);
            let response = label("Looking through your notes…");
            conversation.append(&response);
            entry.set_text("");
            send.set_sensitive(false);
            clear.set_sensitive(false);
            let q = question.clone();
            let slide_only = location.is_some();
            glib::spawn_future_local(async move {
                let answer = gio::spawn_blocking(move || {
                    chat::ask(
                        &root,
                        &q,
                        location,
                        if slide_only { &[] } else { &previous },
                    )
                })
                .await;
                send.set_sensitive(true);
                clear.set_sensitive(true);
                match answer {
                    Ok(Ok(answer)) => {
                        response.set_text(&answer.text);
                        if !slide_only {
                            let mut turns = history.borrow_mut();
                            turns.push((question, answer.text));
                            if turns.len() > 3 {
                                turns.remove(0);
                            }
                        }
                        for (i, row) in answer.sources.into_iter().enumerate() {
                            let name = format!("[{}] {} · {}", i + 1, row.title, row.key.heading());
                            let button = gtk4::Button::new();
                            button.set_child(Some(&label(&name)));
                            if let Some(text) = button.child().and_downcast::<gtk4::Label>() {
                                text.set_selectable(false);
                            }
                            button.add_css_class("citation");
                            let target = match (row.key, row.bbox) {
                                (BlockKey::Row(n), bbox) => Reveal::Slide(n, bbox),
                                (BlockKey::Free(_), Some(b)) => Reveal::Ink(b),
                                _ => continue,
                            };
                            button.connect_clicked(glib::clone!(
                                #[weak]
                                canvas,
                                #[weak]
                                split,
                                move |_| {
                                    canvas.open_page_at(row.path.clone(), target);
                                    if split.is_collapsed() {
                                        split.set_show_sidebar(false);
                                    }
                                }
                            ));
                            conversation.append(&button);
                        }
                    }
                    error => {
                        response.set_text(&match error {
                            Ok(Err(e)) => e,
                            _ => "Could not finish the question.".into(),
                        });
                        if entry.text().is_empty() {
                            entry.set_text(&question);
                        }
                    }
                }
                let _ = slide;
                let adjustment = scroll.vadjustment();
                glib::idle_add_local_once(move || adjustment.set_value(adjustment.upper()));
            });
        }
    ));
    split
}
