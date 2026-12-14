//! Which slides of a deck page stay rendered. The whole deck is rendered in
//! the background once a page opens, nearest to the view first, so scrolling
//! never waits for a slide. A memory budget only matters for very long decks:
//! past it, the slides farthest from the view are dropped.

use super::imp;
use crate::layout::DeckLayout;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::collections::HashSet;

/// Slide renders running at once. Visible slides are always asked for first.
pub(super) const MAX_RENDERS: u8 = 3;
/// Rendered slides kept in memory, in bytes (RGBA textures).
const BUDGET: f64 = 384.0 * 1024.0 * 1024.0;

/// Bytes of one rendered slide at `scale`, with the same cap as the renderer.
fn slide_bytes(w: f64, h: f64, scale: f64) -> f64 {
    let scale = scale.min((6_000_000.0 / (w * h)).sqrt());
    (w * scale).ceil() * (h * scale).ceil() * 4.0
}

/// Slides to keep rendered, nearest to row `center` first, as many as fit
/// in `budget` bytes at `scale`.
pub(super) fn keep_plan(layout: &DeckLayout, center: usize, scale: f64, budget: f64) -> Vec<u32> {
    let n = layout.len();
    let mut order = Vec::with_capacity(n);
    let mut seen = HashSet::new();
    let mut used = 0.0;
    for d in 0..n {
        let candidates = [center.checked_sub(d), (d > 0).then_some(center + d)];
        for i in candidates.into_iter().flatten().filter(|i| *i < n) {
            let (_, _, w, h) = layout.slide_rect(i);
            used += slide_bytes(w, h, scale);
            if used > budget && !order.is_empty() {
                return order;
            }
            let slide = layout.row(i).slide;
            if seen.insert(slide) {
                order.push(slide);
            }
        }
    }
    order
}

impl imp::Canvas {
    /// Drop slides outside the plan and start rendering the next missing one.
    /// Called after every draw and every finished render.
    pub(super) fn plan_slides(&self) {
        let plan = {
            let session = self.session.borrow();
            let Some(session) = session.as_ref() else {
                return;
            };
            let layout = &session.layout;
            let (_, oy, zoom) = self.engine.borrow().view();
            let h = f64::from(self.obj().height());
            let visible = layout.visible(oy / zoom, (oy + h) / zoom);
            let center = (visible.start + visible.end.saturating_sub(1)) / 2;
            let scale = super::slide_scale(zoom * f64::from(self.obj().scale_factor()));
            (keep_plan(layout, center, scale, BUDGET), scale)
        };
        let (keep, scale) = plan;
        let wanted: HashSet<u32> = keep.iter().copied().collect();
        self.slides.borrow_mut().retain(|s, _| wanted.contains(s));
        self.slide_requested
            .borrow_mut()
            .retain(|s, _| wanted.contains(s));

        for slide in keep {
            if self.renders.get() >= MAX_RENDERS {
                return;
            }
            let have = self.slides.borrow().get(&slide).map(|(_, s)| *s);
            let asked = self.slide_requested.borrow().get(&slide).copied();
            if have.is_some_and(|s| s >= scale) || asked.is_some_and(|s| s >= scale) {
                continue;
            }
            self.request_slide(slide, scale);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::RowSpec;

    fn layout(rows: usize) -> DeckLayout {
        let specs: Vec<RowSpec> = (0..rows)
            .map(|i| RowSpec {
                slide: i as u32 + 1,
                extra_height: 0.0,
                reserved: 0.0,
            })
            .collect();
        DeckLayout::new(&specs, &vec![16.0 / 9.0; rows], 800.0).unwrap()
    }

    #[test]
    fn a_lecture_is_kept_whole_nearest_first() {
        let l = layout(60);
        let plan = keep_plan(&l, 10, 1.5, BUDGET);
        assert_eq!(plan.len(), 60, "the whole deck fits");
        assert_eq!(&plan[..5], &[11, 10, 12, 9, 13]);
        let mut sorted = plan.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (1..=60).collect::<Vec<u32>>());
    }

    #[test]
    fn a_long_deck_keeps_what_fits_around_the_view() {
        let l = layout(400);
        let one = slide_bytes(800.0, 450.0, 2.0);
        let plan = keep_plan(&l, 200, 2.0, one * 21.0);
        assert_eq!(plan.len(), 21);
        assert!(plan.iter().all(|s| (191..=211).contains(s)), "{plan:?}");
        // At the start of the deck the window is not centred.
        let plan = keep_plan(&l, 0, 2.0, one * 5.0);
        assert_eq!(plan, [1, 2, 3, 4, 5]);
    }
}

#[cfg(test)]
mod gtk_tests {
    use super::super::Canvas;
    use crate::engine::pdf::test_pdf;
    use crate::session::Session;
    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires a GTK display"]
    fn opening_a_deck_renders_every_slide_without_scrolling() {
        gtk4::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("lecture.pdf");
        std::fs::write(&src, test_pdf(&[(960, 540); 20])).unwrap();
        let page = tmp.path().join("page");
        Session::import(&src, &page, None).unwrap();

        let canvas = Canvas::new();
        let window = gtk4::Window::builder()
            .default_width(900)
            .default_height(700)
            .child(&canvas)
            .build();
        window.present();
        canvas.open_page(page.clone());
        let ctx = glib::MainContext::default();
        let start = Instant::now();
        while canvas.imp().slides.borrow().len() < 20 {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "only {} of 20 slides rendered",
                canvas.imp().slides.borrow().len()
            );
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(canvas.imp().renders.get(), 0, "nothing left running");
        assert!(canvas.close_page());
        window.close();
    }
}
