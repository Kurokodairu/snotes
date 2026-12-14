//! The tool icons Adwaita does not ship, drawn as strokes in the widget's
//! text colour so they follow the light and dark scheme. A 20 by 20 grid.

use gtk4::cairo;
use gtk4::prelude::*;
use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Pen,
    Highlighter,
    Eraser,
    Lasso,
    Line,
    Rect,
    Ellipse,
    Arrow,
    Axes,
    QuadrantAxes,
    Axes3D,
    Grid,
    Image,
    Duplicate,
    Thinner,
    Thicker,
}

const GRID: f64 = 20.0;
/// Pixels the icons are drawn at; the 20-unit grid is scaled up to it.
const SIZE: i32 = 22;

/// A widget showing `icon`.
pub fn widget(icon: Icon) -> gtk4::DrawingArea {
    changeable(icon).0
}

/// A widget showing an icon that can be swapped later through the cell
/// (call `queue_draw` after setting it).
pub fn changeable(icon: Icon) -> (gtk4::DrawingArea, Rc<Cell<Icon>>) {
    let which = Rc::new(Cell::new(icon));
    let area = gtk4::DrawingArea::new();
    area.set_content_width(SIZE);
    area.set_content_height(SIZE);
    area.set_halign(gtk4::Align::Center);
    area.set_valign(gtk4::Align::Center);
    area.set_draw_func({
        let which = which.clone();
        move |area, cr, w, h| {
            let c = area.color();
            cr.set_source_rgba(
                f64::from(c.red()),
                f64::from(c.green()),
                f64::from(c.blue()),
                f64::from(c.alpha()),
            );
            let k = f64::from(w.min(h)) / GRID;
            cr.scale(k, k);
            cr.set_line_width(1.5);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            let _ = draw(cr, which.get());
        }
    });
    (area, which)
}

fn poly(cr: &cairo::Context, points: &[(f64, f64)], close: bool) {
    for (i, (x, y)) in points.iter().enumerate() {
        if i == 0 {
            cr.move_to(*x, *y);
        } else {
            cr.line_to(*x, *y);
        }
    }
    if close {
        cr.close_path();
    }
}

fn ellipse(cr: &cairo::Context, cx: f64, cy: f64, rx: f64, ry: f64) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.translate(cx, cy);
    cr.scale(rx, ry);
    cr.new_sub_path();
    cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
    cr.restore()
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// A line from `a` to `b` with an open arrowhead at `b`.
fn arrow(cr: &cairo::Context, a: (f64, f64), b: (f64, f64), head: f64) -> Result<(), cairo::Error> {
    let ang = (b.1 - a.1).atan2(b.0 - a.0);
    poly(cr, &[a, b], false);
    cr.stroke()?;
    let barb = |d: f64| (b.0 - head * (ang + d).cos(), b.1 - head * (ang + d).sin());
    poly(cr, &[barb(0.5), b, barb(-0.5)], false);
    cr.stroke()
}

fn draw(cr: &cairo::Context, icon: Icon) -> Result<(), cairo::Error> {
    match icon {
        Icon::Pen => {
            // A pencil pointing down-left.
            poly(
                cr,
                &[
                    (3.5, 16.5),
                    (4.6, 12.4),
                    (13.2, 3.8),
                    (16.2, 6.8),
                    (7.6, 15.4),
                ],
                true,
            );
            cr.stroke()?;
            poly(cr, &[(11.3, 5.7), (14.3, 8.7)], false);
            cr.stroke()?;
        }
        Icon::Highlighter => {
            // A chisel-tip marker over the line it leaves.
            poly(
                cr,
                &[(8.0, 13.6), (6.0, 11.6), (12.6, 3.4), (16.4, 7.2)],
                true,
            );
            cr.stroke()?;
            poly(cr, &[(6.0, 11.6), (4.6, 15.0), (8.0, 13.6)], false);
            cr.stroke()?;
            cr.set_line_width(2.6);
            poly(cr, &[(3.5, 17.4), (16.5, 17.4)], false);
            cr.stroke_with_alpha_half()?;
        }
        Icon::Eraser => {
            poly(
                cr,
                &[
                    (11.6, 3.6),
                    (16.6, 8.6),
                    (9.4, 15.8),
                    (6.0, 15.8),
                    (3.6, 13.4),
                    (3.6, 11.6),
                ],
                true,
            );
            cr.stroke()?;
            poly(cr, &[(7.4, 7.8), (12.4, 12.8)], false);
            cr.stroke()?;
            poly(cr, &[(9.4, 15.8), (16.6, 15.8)], false);
            cr.stroke()?;
        }
        Icon::Lasso => {
            cr.set_dash(&[2.4, 2.2], 0.0);
            ellipse(cr, 10.0, 8.6, 6.6, 4.8)?;
            cr.stroke()?;
            cr.set_dash(&[], 0.0);
            cr.move_to(6.2, 12.6);
            cr.curve_to(4.6, 13.6, 4.4, 15.6, 6.4, 17.0);
            cr.stroke()?;
        }
        Icon::Line => {
            poly(cr, &[(5.0, 15.0), (15.0, 5.0)], false);
            cr.stroke()?;
            for (x, y) in [(4.6, 15.4), (15.4, 4.6)] {
                cr.arc(x, y, 1.5, 0.0, 2.0 * PI);
                cr.fill()?;
            }
        }
        Icon::Rect => {
            rounded(cr, 3.5, 5.0, 13.0, 10.0, 1.6);
            cr.stroke()?;
        }
        Icon::Ellipse => {
            ellipse(cr, 10.0, 10.0, 6.6, 5.0)?;
            cr.stroke()?;
        }
        Icon::Arrow => arrow(cr, (4.5, 15.5), (15.5, 4.5), 4.6)?,
        Icon::Axes => {
            // Heads on the positive ends only, so it does not read as "move".
            arrow(cr, (10.0, 17.0), (10.0, 3.0), 3.6)?;
            arrow(cr, (3.0, 10.0), (17.0, 10.0), 3.6)?;
        }
        Icon::QuadrantAxes => {
            arrow(cr, (4.5, 15.5), (4.5, 3.5), 3.8)?;
            arrow(cr, (4.5, 15.5), (16.5, 15.5), 3.8)?;
        }
        Icon::Axes3D => {
            arrow(cr, (9.0, 11.0), (9.0, 3.0), 3.4)?;
            arrow(cr, (9.0, 11.0), (17.0, 11.0), 3.4)?;
            arrow(cr, (9.0, 11.0), (3.0, 17.0), 3.4)?;
        }
        Icon::Grid => {
            rounded(cr, 3.5, 3.5, 13.0, 13.0, 1.0);
            cr.stroke()?;
            for t in [7.8, 12.2] {
                poly(cr, &[(t, 3.5), (t, 16.5)], false);
                poly(cr, &[(3.5, t), (16.5, t)], false);
            }
            cr.stroke()?;
        }
        Icon::Image => {
            rounded(cr, 3.5, 4.5, 13.0, 11.0, 2.0);
            cr.stroke()?;
            cr.arc(7.6, 8.4, 1.2, 0.0, 2.0 * PI);
            cr.fill()?;
            poly(
                cr,
                &[
                    (4.0, 14.0),
                    (8.2, 10.6),
                    (10.8, 12.8),
                    (13.2, 10.4),
                    (16.0, 13.0),
                ],
                false,
            );
            cr.stroke()?;
        }
        Icon::Duplicate => {
            // Two offset squares; the back one is only drawn where it shows.
            poly(
                cr,
                &[
                    (7.0, 7.0),
                    (7.0, 3.5),
                    (16.5, 3.5),
                    (16.5, 13.0),
                    (13.0, 13.0),
                ],
                false,
            );
            cr.stroke()?;
            rounded(cr, 3.5, 7.0, 9.5, 9.5, 1.8);
            cr.stroke()?;
        }
        Icon::Thinner => {
            cr.set_line_width(1.0);
            poly(cr, &[(3.0, 6.5), (17.0, 6.5)], false);
            cr.stroke()?;
            cr.set_line_width(1.5);
            poly(cr, &[(7.5, 14.5), (12.5, 14.5)], false);
            cr.stroke()?;
        }
        Icon::Thicker => {
            cr.set_line_width(3.6);
            poly(cr, &[(3.5, 6.0), (16.5, 6.0)], false);
            cr.stroke()?;
            cr.set_line_width(1.5);
            poly(cr, &[(7.5, 15.0), (12.5, 15.0)], false);
            poly(cr, &[(10.0, 12.5), (10.0, 17.5)], false);
            cr.stroke()?;
        }
    }
    Ok(())
}

trait StrokeAlpha {
    fn stroke_with_alpha_half(&self) -> Result<(), cairo::Error>;
}

impl StrokeAlpha for cairo::Context {
    /// Stroke the path at half the strength of the current colour.
    fn stroke_with_alpha_half(&self) -> Result<(), cairo::Error> {
        self.push_group();
        self.stroke()?;
        self.pop_group_to_source()?;
        self.paint_with_alpha(0.45)
    }
}
