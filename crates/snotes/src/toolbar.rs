//! Top bars: a title row (sidebar, undo, zoom, File menu) and a tool row
//! (tools, colours, width). Talks to the canvas only; no engine types.

use crate::canvas::Canvas;
use crate::engine::{Rgba, ShapeKind, Tool};
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

const DEFAULT_WIDTH: f64 = 2.0;
const PRESETS: [(&str, Rgba); 5] = [
    ("black", Rgba(0.0, 0.0, 0.0, 1.0)),
    ("blue", Rgba(0.1, 0.3, 0.9, 1.0)),
    ("red", Rgba(0.85, 0.1, 0.1, 1.0)),
    ("green", Rgba(0.1, 0.6, 0.2, 1.0)),
    ("orange", Rgba(0.95, 0.5, 0.05, 1.0)),
];

fn icon_button(icon: &str, tip: &str) -> gtk4::Button {
    let button = gtk4::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tip));
    button
}

fn tool_button(label: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.set_child(Some(&gtk4::Label::new(Some(label))));
    button.add_css_class("tool");
    button
}

pub fn build(canvas: &Canvas, toggle_sidebar: impl Fn() + 'static) -> gtk4::Widget {
    // ---- title row ------------------------------------------------------
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    top.add_css_class("snotes-topbar");

    let sidebar = icon_button("sidebar-show-symbolic", "Show or hide the sidebar (Ctrl+B)");
    sidebar.connect_clicked(move |_| toggle_sidebar());
    top.append(&sidebar);
    top.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let undo = icon_button("edit-undo-symbolic", "Undo (Ctrl+Z)");
    let redo = icon_button("edit-redo-symbolic", "Redo (Ctrl+Y)");
    undo.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.undo()
    ));
    redo.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.redo()
    ));
    top.append(&undo);
    top.append(&redo);
    top.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let fit = icon_button(
        "zoom-fit-best-symbolic",
        "Fit the page to the window width (Ctrl+0)",
    );
    fit.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.fit_view()
    ));
    top.append(&fit);

    let status = gtk4::Label::new(None);
    status.set_hexpand(true);
    status.set_max_width_chars(14);
    status.set_halign(gtk4::Align::End);
    status.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
    status.add_css_class("dim-label");
    canvas.set_status_handler(glib::clone!(
        #[weak]
        status,
        move |message| status.set_text(message)
    ));
    top.append(&status);

    // File menu: the less used actions.
    let file = gtk4::MenuButton::new();
    file.set_icon_name("open-menu-symbolic");
    file.set_tooltip_text(Some("File"));
    file.set_has_frame(false);
    let popover = gtk4::Popover::new();
    let items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    popover.set_child(Some(&items));
    file.set_popover(Some(&popover));
    let entry = |label: &str, action: Box<dyn Fn()>| {
        let item = gtk4::Button::with_label(label);
        item.add_css_class("flat");
        if let Some(l) = item.child().and_downcast::<gtk4::Label>() {
            l.set_xalign(0.0);
        }
        let popover = popover.clone();
        item.connect_clicked(move |_| {
            popover.popdown();
            action();
        });
        items.append(&item);
    };
    entry(
        "Zoom in",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.zoom_step(1.25)
        )),
    );
    entry(
        "Zoom out",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.zoom_step(0.8)
        )),
    );
    entry(
        "Import PDF…",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            #[weak]
            file,
            move || choose(&file, false, canvas.clone())
        )),
    );
    entry(
        "New exercise page",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.new_exercise_page()
        )),
    );
    entry(
        "Paste image",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.paste_image(false)
        )),
    );
    entry(
        "Open page folder…",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            #[weak]
            file,
            move || choose(&file, true, canvas.clone())
        )),
    );
    entry(
        "Export PDF…",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            #[weak]
            file,
            move || choose_export(&file, canvas.clone())
        )),
    );
    top.append(&file);

    // ---- tool row -------------------------------------------------------
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    bar.add_css_class("snotes-tools");

    let colour = Rc::new(Cell::new(PRESETS[0].1));
    let width = Rc::new(Cell::new(DEFAULT_WIDTH));
    let push_style = {
        let (canvas, colour, width) = (canvas.clone(), colour.clone(), width.clone());
        move || canvas.set_pen_style(colour.get(), width.get())
    };
    push_style();

    // Tools: plain buttons, with the chosen one marked by hand. Not toggle
    // buttons: a user's gtk.css often restyles those and we cannot override it.
    type Pick = Box<dyn Fn()>;
    let tools: [(&str, Option<Tool>); 8] = [
        ("Pen", Some(Tool::Pen)),
        ("Marker", Some(Tool::Highlighter)),
        ("Eraser", Some(Tool::Eraser)),
        ("Lasso", Some(Tool::Lasso)),
        ("Line", Some(Tool::Shaper(ShapeKind::Line))),
        ("Rect", Some(Tool::Shaper(ShapeKind::Rect))),
        ("Oval", Some(Tool::Shaper(ShapeKind::Ellipse))),
        // The Image tool: click an image to select it, drag to move it.
        ("Image", None),
    ];
    let buttons: Rc<Vec<gtk4::Button>> =
        Rc::new(tools.iter().map(|(label, _)| tool_button(label)).collect());
    let mut picks: Vec<Pick> = Vec::new();
    for (i, (_, tool)) in tools.iter().enumerate() {
        let (buttons, canvas, tool) = (buttons.clone(), canvas.clone(), *tool);
        picks.push(Box::new(move || {
            for (j, b) in buttons.iter().enumerate() {
                if j == i {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            match tool {
                Some(tool) => canvas.set_tool(tool),
                None => canvas.set_move_mode(true),
            }
        }));
    }
    let picks = Rc::new(picks);
    for (i, button) in buttons.iter().enumerate() {
        let picks = picks.clone();
        button.connect_clicked(move |_| picks[i]());
        bar.append(button);
    }
    buttons[0].add_css_class("active");
    // Pasting an image switches to the Image tool so it can be moved at once.
    let image = tools.len() - 1;
    canvas.set_image_tool_handler({
        let picks = picks.clone();
        move |on| {
            if on {
                picks[image]();
            }
        }
    });

    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    // Colour presets: another radio group of round dots.
    let mut colours: Option<gtk4::ToggleButton> = None;
    for (name, rgba) in PRESETS {
        let button = gtk4::ToggleButton::new();
        button.add_css_class("swatch");
        button.add_css_class(&format!("swatch-{name}"));
        button.set_tooltip_text(Some(name));
        match &colours {
            Some(first) => button.set_group(Some(first)),
            None => {
                button.set_active(true);
                colours = Some(button.clone());
            }
        }
        let (colour, push_style) = (colour.clone(), push_style.clone());
        button.connect_toggled(move |b| {
            if b.is_active() {
                colour.set(rgba);
                push_style();
            }
        });
        bar.append(&button);
    }

    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.5, 20.0, 0.5);
    scale.set_value(DEFAULT_WIDTH);
    scale.set_width_request(90);
    scale.set_valign(gtk4::Align::Center);
    scale.set_margin_start(8);
    scale.set_tooltip_text(Some("Pen width"));
    {
        let (width, push_style) = (width.clone(), push_style.clone());
        scale.connect_value_changed(move |s| {
            width.set(s.value());
            push_style();
        });
    }
    bar.append(&scale);

    // One bar: sidebar toggle, tools and colours, then undo, zoom, status and
    // the File menu. It can be wider than a small window: scroll it sideways
    // instead of letting it force the window wider.
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    row.add_css_class("snotes-tools");
    let take = |from: &gtk4::Box| {
        let mut children = Vec::new();
        let mut next = from.first_child();
        while let Some(child) = next {
            next = child.next_sibling();
            children.push(child);
        }
        for child in &children {
            from.remove(child);
        }
        children
    };
    let top_items = take(&top);
    let (lead, rest) = top_items.split_at(2);
    for w in lead.iter().chain(take(&bar).iter()) {
        row.append(w);
    }
    row.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    for w in rest {
        row.append(w);
    }

    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_child(Some(&row));
    scroller.upcast()
}

/// Ask for a PDF to import (used by the sidebar's New page menu).
pub fn choose_pdf(button: &impl IsA<gtk4::Widget>, canvas: Canvas) {
    choose(button, false, canvas);
}

/// Ask for a PDF to import, or a page folder to open.
fn choose(button: &impl IsA<gtk4::Widget>, open_folder: bool, canvas: Canvas) {
    let dialog = gtk4::FileDialog::new();
    let window = button.root().and_downcast::<gtk4::Window>();
    if open_folder {
        dialog.set_title("Open a page folder");
        dialog.select_folder(
            window.as_ref(),
            gtk4::gio::Cancellable::NONE,
            move |result| {
                if let Some(path) = result.ok().and_then(|f| f.path()) {
                    canvas.open_page(path);
                }
            },
        );
    } else {
        dialog.set_title("Import a lecture PDF");
        let filter = gtk4::FileFilter::new();
        filter.add_mime_type("application/pdf");
        filter.set_name(Some("PDF"));
        let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));
        dialog.open(
            window.as_ref(),
            gtk4::gio::Cancellable::NONE,
            move |result| {
                if let Some(path) = result.ok().and_then(|f| f.path()) {
                    canvas.import_pdf(path);
                }
            },
        );
    }
}

/// Ask where to write the PDF.
fn choose_export(button: &impl IsA<gtk4::Widget>, canvas: Canvas) {
    let dialog = gtk4::FileDialog::new();
    dialog.set_title("Export as PDF");
    if let Some(name) = canvas.export_name() {
        dialog.set_initial_name(Some(&name));
    }
    let window = button.root().and_downcast::<gtk4::Window>();
    dialog.save(
        window.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |result| {
            if let Some(path) = result.ok().and_then(|f| f.path()) {
                canvas.export_pdf(path);
            }
        },
    );
}
