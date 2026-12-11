//! The floating bar over a selection of ink: colour, thinner, thicker,
//! duplicate, copy, cut and delete. The canvas reports where the selection is;
//! the bar sits above it (or below, near the top edge of the page).

use crate::canvas::Canvas;
use crate::engine::{Rgba, SELECTION_FRAME_PAD};
use crate::icons::{self, Icon};
use crate::toolbar::{dot, swatch, PRESETS};
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

/// Free space between the selection's frame and the bar.
const GAP: f64 = 12.0;
/// Closest the bar comes to the canvas edge.
const EDGE: f64 = 8.0;
const THINNER: f64 = 0.8;
const THICKER: f64 = 1.25;

/// The bar, positioned by margins: add it to the canvas's overlay.
pub fn build(canvas: &Canvas, custom: Rc<dyn Fn() -> Option<Rgba>>) -> gtk4::Box {
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    bar.add_css_class("snotes-selbar");
    bar.set_halign(gtk4::Align::Start);
    bar.set_valign(gtk4::Align::Start);
    bar.set_visible(false);

    bar.append(&colour_button(canvas, custom));
    bar.append(&action(
        canvas,
        Some(Icon::Thinner),
        None,
        "Thinner strokes",
        |c| c.scale_ink_selection_width(THINNER),
    ));
    bar.append(&action(
        canvas,
        Some(Icon::Thicker),
        None,
        "Thicker strokes",
        |c| c.scale_ink_selection_width(THICKER),
    ));
    bar.append(&action(
        canvas,
        Some(Icon::Duplicate),
        None,
        "Duplicate (Ctrl+D)",
        Canvas::duplicate_ink_selection,
    ));
    bar.append(&action(
        canvas,
        None,
        Some("edit-copy-symbolic"),
        "Copy (Ctrl+C)",
        |c| c.copy_ink_selection(false),
    ));
    bar.append(&action(
        canvas,
        None,
        Some("edit-cut-symbolic"),
        "Cut (Ctrl+X)",
        |c| c.copy_ink_selection(true),
    ));
    bar.append(&action(
        canvas,
        None,
        Some("edit-delete-symbolic"),
        "Delete (Delete)",
        Canvas::delete_ink_selection,
    ));

    canvas.set_selection_handler({
        let bar = bar.clone();
        let canvas = canvas.downgrade();
        move |bounds| {
            if let Some(canvas) = canvas.upgrade() {
                place(&bar, &canvas, bounds);
            }
        }
    });
    bar
}

fn action(
    canvas: &Canvas,
    icon: Option<Icon>,
    name: Option<&str>,
    tip: &str,
    run: impl Fn(&Canvas) + 'static,
) -> gtk4::Button {
    let button = gtk4::Button::new();
    match (icon, name) {
        (Some(icon), _) => button.set_child(Some(&icons::widget(icon))),
        (None, Some(name)) => button.set_icon_name(name),
        (None, None) => {}
    }
    button.add_css_class("flat");
    button.add_css_class("circular");
    button.set_tooltip_text(Some(tip));
    button.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| run(&canvas)
    ));
    button
}

/// A colour dot that opens the preset colours, and the custom one if set.
fn colour_button(canvas: &Canvas, custom: Rc<dyn Fn() -> Option<Rgba>>) -> gtk4::MenuButton {
    let button = gtk4::MenuButton::new();
    button.add_css_class("flat");
    button.add_css_class("circular");
    button.set_tooltip_text(Some("Colour"));
    let wheel = gtk4::DrawingArea::new();
    wheel.set_content_width(24);
    wheel.set_content_height(24);
    wheel.set_halign(gtk4::Align::Center);
    wheel.set_valign(gtk4::Align::Center);
    wheel.set_draw_func(|area, cr, w, h| {
        // Four preset colours as quarters of one dot.
        let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let quarter = std::f64::consts::FRAC_PI_2;
        for (i, (_, c)) in PRESETS[2..].iter().enumerate() {
            let a = quarter * i as f64 - quarter;
            cr.move_to(cx, cy);
            cr.arc(cx, cy, 10.5, a, a + quarter);
            cr.close_path();
            cr.set_source_rgba(
                f64::from(c.0),
                f64::from(c.1),
                f64::from(c.2),
                f64::from(c.3),
            );
            let _ = cr.fill();
        }
        let ink = area.color();
        cr.arc(cx, cy, 10.5, 0.0, 2.0 * std::f64::consts::PI);
        cr.set_source_rgba(
            f64::from(ink.red()),
            f64::from(ink.green()),
            f64::from(ink.blue()),
            0.3,
        );
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    button.set_child(Some(&wheel));

    let popover = gtk4::Popover::new();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    row.add_css_class("snotes-swatches");
    let choose = {
        let canvas = canvas.downgrade();
        let popover = popover.downgrade();
        Rc::new(move |colour: Rgba| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            if let Some(canvas) = canvas.upgrade() {
                canvas.recolour_ink_selection(colour);
            }
        })
    };
    for (name, colour) in PRESETS {
        let swatch = swatch(name);
        let choose = choose.clone();
        swatch.connect_clicked(move |_| choose(colour));
        row.append(&swatch);
    }
    // The custom colour is read each time the popover opens.
    let shown = Rc::new(Cell::new(None::<Rgba>));
    let custom_button = swatch("custom");
    let area = gtk4::DrawingArea::new();
    area.set_content_width(24);
    area.set_content_height(24);
    area.set_draw_func({
        let shown = shown.clone();
        move |area, cr, w, h| {
            if let Some(c) = shown.get() {
                dot(area, cr, w, h, 11.0, c, 1.0);
            }
        }
    });
    custom_button.set_child(Some(&area));
    custom_button.connect_clicked({
        let shown = shown.clone();
        let choose = choose.clone();
        move |_| {
            if let Some(c) = shown.get() {
                choose(c);
            }
        }
    });
    row.append(&custom_button);
    popover.set_child(Some(&row));
    popover.connect_show({
        let custom_button = custom_button.clone();
        move |_| {
            shown.set(custom());
            custom_button.set_visible(shown.get().is_some());
            area.queue_draw();
        }
    });
    custom_button.set_visible(false);
    button.set_popover(Some(&popover));
    button
}

/// Put the bar above the selection, centred on it; below it if there is no
/// room above; hidden when nothing is selected. The frame's resize nodes
/// stick out by [`SELECTION_FRAME_PAD`], so the gap is counted from there.
fn place(bar: &gtk4::Box, canvas: &Canvas, bounds: Option<(f64, f64, f64, f64)>) {
    let Some((x, y, w, h)) = bounds else {
        bar.set_visible(false);
        return;
    };
    // A hidden widget measures as nothing.
    bar.set_visible(true);
    let size = bar.preferred_size().1;
    let (bw, bh) = (f64::from(size.width()), f64::from(size.height()));
    let (cw, ch) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let pad = SELECTION_FRAME_PAD + GAP;
    let above = y - pad - bh;
    let below = y + h + pad;
    let top = if above >= EDGE {
        above
    } else if below + bh <= ch - EDGE {
        below
    } else {
        // The selection fills the view: float over its top edge.
        EDGE
    };
    let left = (x + w / 2.0 - bw / 2.0).clamp(EDGE, (cw - bw - EDGE).max(EDGE));
    bar.set_margin_start(left.round() as i32);
    bar.set_margin_top(top.round() as i32);
}
