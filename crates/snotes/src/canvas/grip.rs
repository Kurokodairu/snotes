//! Manual row resizing on deck pages: a grip on each row's bottom edge. Pen, finger
//! or mouse press on it, drag, and let go; rows below shift once, as one
//! undo step, through the same vertical-space path as automatic growth.

use super::{imp, Canvas, PaperLook, PenState};
use crate::session::lowest_ink_in_row;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, graphene, gsk};
use std::time::Instant;

/// The grip as drawn, in widget pixels.
const GRIP_W: f64 = 46.0;
const GRIP_H: f64 = 6.0;
/// How far from the grip's centre a press still catches it, in pixels.
const HIT_X: f64 = 30.0;
const HIT_Y: f64 = 14.0;

/// A grip being dragged.
#[derive(Debug, Clone, Copy)]
pub(super) struct RowDrag {
    row: usize,
    /// Widget y where the press started.
    start_y: f64,
    /// Lowest ink of the row relative to its top, taken once at the press.
    lowest: Option<f64>,
    /// Page units, already limited the way the release will limit it.
    delta: f64,
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> graphene::Rect {
    graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
}

fn pill(snapshot: &gtk4::Snapshot, cx: f64, cy: f64, colour: &gdk::RGBA) {
    let r = rect(cx - GRIP_W / 2.0, cy - GRIP_H / 2.0, GRIP_W, GRIP_H);
    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(r, (GRIP_H / 2.0) as f32));
    snapshot.append_color(colour, &r);
    snapshot.pop();
}

impl imp::Canvas {
    /// Grips of the rows in view, drawn over the page in widget pixels.
    pub(super) fn draw_grips(&self, snapshot: &gtk4::Snapshot, look: &PaperLook, h: f64) {
        let session = self.session.borrow();
        let Some(session) = session.as_ref().filter(|s| s.rows_resizable()) else {
            return;
        };
        let (ox, oy, zoom) = self.engine.borrow().view();
        let layout = &session.layout;
        let cx = session.grip_x() * zoom - ox;
        for i in layout.visible(oy / zoom, (oy + h) / zoom) {
            pill(snapshot, cx, layout.bottom(i) * zoom - oy, &look.edge);
        }
    }

    /// While dragging: a line where the row's bottom will be, and the grip on it.
    pub(super) fn draw_row_drag(&self, snapshot: &gtk4::Snapshot, w: f64) {
        let Some(drag) = self.row_drag.get() else {
            return;
        };
        let session = self.session.borrow();
        let Some(session) = session.as_ref() else {
            return;
        };
        let (ox, oy, zoom) = self.engine.borrow().view();
        let y = (session.layout.bottom(drag.row) + drag.delta) * zoom - oy;
        let accent = gdk::RGBA::new(0.21, 0.52, 0.89, 0.9);
        snapshot.append_color(&accent, &rect(-ox, y - 1.0, w + ox, 2.0));
        pill(snapshot, session.grip_x() * zoom - ox, y, &accent);
    }

    /// The row whose grip is under widget point (x, y).
    fn grip_at(&self, x: f64, y: f64, hit_y: f64) -> Option<usize> {
        let session = self.session.borrow();
        let session = session.as_ref().filter(|s| s.rows_resizable())?;
        let (ox, oy, zoom) = self.engine.borrow().view();
        if (x - (session.grip_x() * zoom - ox)).abs() > HIT_X {
            return None;
        }
        let h = f64::from(self.obj().height());
        let layout = &session.layout;
        layout
            .visible(oy / zoom, (oy + h) / zoom)
            .find(|&i| (y - (layout.bottom(i) * zoom - oy)).abs() <= hit_y)
    }

    // With touch drawing on, pointer events already drive the grip.
    // In navigation mode use the one-finger gesture instead.
    pub(super) fn begin_touch_grip(&self, x: f64, y: f64) {
        if self.pointer_draw.get()
            || self.row_drag.get().is_some()
            || self.pen_state.get() == PenState::Down
        {
            return;
        }
        if self.start_grip(x, y, 22.) {
            self.touch_grip.set(true);
        }
    }

    pub(super) fn end_touch_grip(&self, delta: Option<f64>) {
        if !self.touch_grip.replace(false) {
            return;
        }
        if let (Some(dy), Some(drag)) = (delta, self.row_drag.get()) {
            self.row_drag_event(PenState::Down, PenState::Up, 0., drag.start_y + dy);
        } else {
            self.row_drag.set(None);
            self.obj().queue_draw();
        }
    }

    /// Feed one pointer event to the grips. Returns whether it was theirs:
    /// a press on a grip, or anything while one is held.
    pub(super) fn row_drag_event(&self, was: PenState, state: PenState, x: f64, y: f64) -> bool {
        if let Some(mut drag) = self.row_drag.get() {
            let zoom = self.engine.borrow().view().2;
            let raw = (y - drag.start_y) / zoom;
            if let Some(session) = self.session.borrow().as_ref() {
                drag.delta = session.layout.drag_delta(drag.row, raw, drag.lowest);
            }
            if state == PenState::Down {
                self.row_drag.set(Some(drag));
                self.obj().queue_draw();
            } else {
                self.row_drag.set(None);
                self.obj().resize_row(drag.row, raw);
            }
            return true;
        }
        if state != PenState::Down || was == PenState::Down {
            return false;
        }
        self.start_grip(x, y, HIT_Y)
    }

    fn start_grip(&self, x: f64, y: f64, hit_y: f64) -> bool {
        let Some(row) = self.grip_at(x, y, hit_y) else {
            return false;
        };
        let lowest = {
            let ink = self.engine.borrow().export_strokes().0;
            let session = self.session.borrow();
            session
                .as_ref()
                .and_then(|s| lowest_ink_in_row(&s.layout, row, &ink))
        };
        self.row_drag.set(Some(RowDrag {
            row,
            start_y: y,
            lowest,
            delta: 0.0,
        }));
        self.obj().queue_draw();
        true
    }
}

impl Canvas {
    /// Apply a finished grip drag of `delta` page units to row `row`.
    fn resize_row(&self, row: usize, delta: f64) {
        let imp = self.imp();
        let shift = {
            let mut guard = imp.session.borrow_mut();
            let Some(session) = guard.as_mut() else {
                return;
            };
            session.resize_row(row, delta, || imp.engine.borrow().export_strokes().0)
        };
        if let Some(shift) = shift {
            let update = imp.engine.borrow_mut().insert_vertical_space(
                shift.at,
                shift.delta,
                Instant::now(),
            );
            self.apply(update);
            self.mark_dirty();
        }
        imp.invalidate_backdrop();
        self.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pdf::test_pdf;
    use crate::session::Session;
    use gtk4::glib;
    use std::time::Duration;

    fn wait_for(ready: impl Fn() -> bool) {
        let ctx = glib::MainContext::default();
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn dragging_a_grip_resizes_the_row_in_one_undo_step() {
        gtk4::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("lecture.pdf");
        std::fs::write(&src, test_pdf(&[(960, 540); 3])).unwrap();
        let page = tmp.path().join("page");
        Session::import(&src, &page, None).unwrap();

        let canvas = Canvas::new();
        let window = gtk4::Window::builder()
            .default_width(900)
            .default_height(700)
            .child(&canvas)
            .build();
        window.present();
        wait_for(|| canvas.width() > 600);
        canvas.open_page(page.clone());
        wait_for(|| canvas.page_path().as_ref() == Some(&page));
        let imp = canvas.imp();
        let geometry = || {
            let session = imp.session.borrow();
            let s = session.as_ref().unwrap();
            let (ox, oy, zoom) = imp.engine.borrow().view();
            (
                s.grip_x() * zoom - ox,
                s.layout.bottom(0) * zoom - oy,
                zoom,
                s.layout.row(0).extra_height,
            )
        };
        let (gx, gy, zoom, extra) = geometry();
        assert_eq!(extra, 0.0);

        // Away from the grip, a press is not the grip's.
        assert!(!imp.row_drag_event(PenState::Up, PenState::Down, gx - 200.0, gy));
        assert!(imp.row_drag.get().is_none());

        let (up, down) = (PenState::Up, PenState::Down);
        assert!(imp.row_drag_event(up, down, gx + 5.0, gy + 3.0));
        assert!(imp.row_drag_event(down, down, gx, gy + 100.0));
        assert!(imp.row_drag.get().is_some(), "still held");
        assert!(imp.row_drag_event(down, up, gx, gy + 200.0 * zoom + 3.0));
        assert!(imp.row_drag.get().is_none());
        let (_, gy2, _, extra) = geometry();
        assert_eq!(extra, 200.0);
        assert!((gy2 - (gy + 200.0 * zoom)).abs() < 0.01);
        {
            let session = imp.session.borrow();
            let s = session.as_ref().unwrap();
            assert_eq!(s.layout.row(0).reserved, 200.0);
            // The engine's anchors moved with the row.
            assert_eq!(imp.engine.borrow().boundary_ys(), s.boundaries());
        }

        canvas.undo();
        let (_, _, _, extra) = geometry();
        assert_eq!(extra, 0.0, "one undo restores the row");

        // Touch navigation can resize without enabling touch drawing.
        imp.begin_touch_grip(gx - 200., gy);
        assert!(!imp.touch_grip.get());
        imp.begin_touch_grip(gx, gy);
        assert!(imp.touch_grip.get());
        imp.end_touch_grip(None);
        assert!(imp.row_drag.get().is_none());
        assert_eq!(geometry().3, 0.);
        imp.begin_touch_grip(gx, gy);
        imp.end_touch_grip(Some(100. * zoom));
        assert!((geometry().3 - 100.).abs() < 0.01);
        canvas.undo();
        assert_eq!(geometry().3, 0.);

        // A short drag, or one dragged back, changes nothing.
        assert!(imp.row_drag_event(up, down, gx, gy));
        assert!(imp.row_drag_event(down, up, gx, gy + 2.0));
        assert_eq!(geometry().3, 0.0);
        assert!(canvas.close_page());
        window.close();
    }
}
