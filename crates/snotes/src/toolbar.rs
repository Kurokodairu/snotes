//! Top toolbar: tool buttons, colour presets, width slider, undo/redo.
//! Talks to the canvas only; no engine types.

use crate::canvas::Canvas;
use crate::engine::{Rgba, ShapeKind, Tool};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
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

/// 48 px targets are big enough to hit with a pen in tablet mode.
const CSS: &str = "
.snotes-toolbar button { min-width: 48px; min-height: 48px; }
.swatch-black { color: #000000; } .swatch-blue { color: #1a4de6; }
.swatch-red { color: #d91a1a; } .swatch-green { color: #1a9933; }
.swatch-orange { color: #f28000; }
.swatch { font-size: 28px; }
";

pub fn build(canvas: &Canvas, toggle_sidebar: impl Fn() + 'static) -> gtk4::Widget {
    if let Some(display) = gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    bar.add_css_class("snotes-toolbar");
    bar.set_margin_start(6);
    bar.set_margin_end(6);
    bar.set_margin_top(4);
    bar.set_margin_bottom(4);

    let sidebar = gtk4::Button::with_label("☰");
    sidebar.set_tooltip_text(Some("Show or hide the sidebar (Ctrl+B)"));
    sidebar.connect_clicked(move |_| toggle_sidebar());
    bar.append(&sidebar);
    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    let colour = Rc::new(Cell::new(PRESETS[0].1));
    let width = Rc::new(Cell::new(DEFAULT_WIDTH));
    let push_style = {
        let (canvas, colour, width) = (canvas.clone(), colour.clone(), width.clone());
        move || canvas.set_pen_style(colour.get(), width.get())
    };
    push_style();

    // Tools: one radio group.
    let tools: [(&str, Tool); 7] = [
        ("Pen", Tool::Pen),
        ("Marker", Tool::Highlighter),
        ("Eraser", Tool::Eraser),
        ("Line", Tool::Shaper(ShapeKind::Line)),
        ("Rect", Tool::Shaper(ShapeKind::Rect)),
        ("Oval", Tool::Shaper(ShapeKind::Ellipse)),
        ("Lasso", Tool::Lasso),
    ];
    let mut group: Option<gtk4::ToggleButton> = None;
    for (label, tool) in tools {
        let button = gtk4::ToggleButton::with_label(label);
        match &group {
            Some(first) => button.set_group(Some(first)),
            None => {
                button.set_active(true);
                group = Some(button.clone());
            }
        }
        let canvas = canvas.clone();
        button.connect_toggled(move |b| {
            if b.is_active() {
                canvas.set_tool(tool);
            }
        });
        bar.append(&button);
    }

    // The Image tool: click an image to select it, drag to move it. It is in
    // the same group, so choosing a drawing tool leaves it.
    let image_tool = gtk4::ToggleButton::with_label("Image");
    if let Some(first) = &group {
        image_tool.set_group(Some(first));
    }
    image_tool.connect_toggled(glib::clone!(
        #[weak]
        canvas,
        move |b| {
            if b.is_active() {
                canvas.set_move_mode(true);
            }
        }
    ));
    bar.append(&image_tool);
    // Pasting an image switches to the Image tool so it can be moved at once.
    canvas.set_image_tool_handler(glib::clone!(
        #[weak]
        image_tool,
        move |on| {
            if on {
                image_tool.set_active(true);
            }
        }
    ));

    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    // Colour presets: another radio group.
    let mut colours: Option<gtk4::ToggleButton> = None;
    for (name, rgba) in PRESETS {
        let button = gtk4::ToggleButton::with_label("●");
        button.add_css_class("swatch");
        button.add_css_class(&format!("swatch-{name}"));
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
    scale.set_width_request(160);
    scale.set_valign(gtk4::Align::Center);
    {
        let (width, push_style) = (width.clone(), push_style.clone());
        scale.connect_value_changed(move |s| {
            width.set(s.value());
            push_style();
        });
    }
    bar.append(&scale);

    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    let undo = gtk4::Button::with_label("Undo");
    let redo = gtk4::Button::with_label("Redo");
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
    bar.append(&undo);
    bar.append(&redo);

    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    for (label, tip) in [("−", "Zoom out"), ("+", "Zoom in")] {
        let button = gtk4::Button::with_label(label);
        button.set_tooltip_text(Some(tip));
        let factor = if label == "+" { 1.25 } else { 0.8 };
        button.connect_clicked(glib::clone!(
            #[weak]
            canvas,
            move |_| canvas.zoom_step(factor)
        ));
        bar.append(&button);
    }
    let fit = gtk4::Button::with_label("Fit");
    fit.set_tooltip_text(Some("Fit the page to the window width"));
    fit.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.fit_view()
    ));
    bar.append(&fit);

    bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    let import = gtk4::Button::with_label("Import PDF…");
    import.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |b| choose(b, false, canvas.clone())
    ));
    let open = gtk4::Button::with_label("Open page…");
    open.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |b| choose(b, true, canvas.clone())
    ));
    let export = gtk4::Button::with_label("Export PDF…");
    export.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |b| choose_export(b, canvas.clone())
    ));
    let exercise = gtk4::Button::with_label("New exercise");
    exercise.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.new_exercise_page()
    ));
    let paste = gtk4::Button::with_label("Paste image");
    paste.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.paste_image(false)
    ));
    bar.append(&import);
    bar.append(&exercise);
    bar.append(&paste);
    bar.append(&open);
    bar.append(&export);

    let status = gtk4::Label::new(None);
    status.set_hexpand(true);
    status.set_halign(gtk4::Align::End);
    status.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
    status.add_css_class("dim-label");
    canvas.set_status_handler(glib::clone!(
        #[weak]
        status,
        move |message| status.set_text(message)
    ));
    bar.append(&status);

    // The bar is wider than a small window: scroll it sideways instead of
    // letting it force the window wider.
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_child(Some(&bar));
    scroller.upcast()
}

/// Ask for a PDF to import (used by the sidebar's New page menu).
pub fn choose_pdf(button: &gtk4::Button, canvas: Canvas) {
    choose(button, false, canvas);
}

/// Ask for a PDF to import, or a page folder to open.
fn choose(button: &gtk4::Button, open_folder: bool, canvas: Canvas) {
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
fn choose_export(button: &gtk4::Button, canvas: Canvas) {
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
