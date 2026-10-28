//! The canvas without GTK: strokes go through the engine, the session decides
//! on row growth, the engine shifts the ink, and the page is saved and reopened.

use crate::engine::pdf::test_pdf;
use crate::engine::{InkEngine, PenSample, PenTool, Tool};
use crate::layout::GROWTH_STEP;
use crate::session::Session;
use std::fs;
use std::time::Instant;

struct Page {
    _tmp: tempfile::TempDir,
    session: Session,
    engine: InkEngine,
    active_row: Option<usize>,
}

impl Page {
    fn new(slides: usize) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("lecture.pdf");
        fs::write(&src, test_pdf(&vec![(960, 540); slides])).unwrap();
        let mut session = Session::import(&src, &tmp.path().join("page"), None).unwrap();
        let mut engine = InkEngine::new();
        engine.set_viewport_size(1000.0, 700.0);
        let strokes = session.load_strokes().unwrap();
        engine.import_strokes(&strokes, &session.boundaries());
        engine.reset_view();
        Self {
            _tmp: tmp,
            session,
            engine,
            active_row: None,
        }
    }

    /// Page coordinates to widget coordinates under the current view.
    fn widget(&self, x: f64, y: f64) -> (f64, f64) {
        let (ox, oy, zoom) = self.engine.view();
        (x * zoom - ox, y * zoom - oy)
    }

    /// Draw one stroke between two page points, then do what the canvas does
    /// after a stroke.
    fn draw(&mut self, from: (f64, f64), to: (f64, f64)) {
        let now = Instant::now();
        let at = |page: &Page, f: f64| {
            let (x, y) = page.widget(from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
            PenSample {
                x,
                y,
                pressure: 0.5,
            }
        };
        self.engine.pen_proximity(at(self, 0.0), PenTool::Pen, now);
        for i in 0..=10 {
            let sample = at(self, f64::from(i) / 10.0);
            self.engine.pen_down(sample, PenTool::Pen, now);
        }
        let end = at(self, 1.0);
        self.engine.pen_proximity(end, PenTool::Pen, now);
        self.after_stroke();
    }

    fn after_stroke(&mut self) {
        let Some((_, y)) = self.engine.take_stroke_end() else {
            return;
        };
        let engine = &self.engine;
        let (shifts, row) = self
            .session
            .on_stroke_end(y, self.active_row, || engine.export_strokes().0);
        self.active_row = row;
        for shift in shifts {
            self.engine
                .insert_vertical_space(shift.at, shift.delta, Instant::now());
        }
    }

    /// Same rules as the canvas: an undo takes back the row shifts a stroke
    /// caused together with the stroke.
    fn undo(&mut self) {
        loop {
            self.engine.undo(Instant::now());
            let ys = self.engine.boundary_ys();
            let moved = self.session.follow_boundaries(&ys);
            if !moved || !self.engine.can_undo() {
                break;
            }
        }
        self.active_row = None;
    }

    fn redo(&mut self) {
        self.engine.redo(Instant::now());
        let ys = self.engine.boundary_ys();
        self.session.follow_boundaries(&ys);
        while self.engine.can_redo() {
            self.engine.redo(Instant::now());
            let ys = self.engine.boundary_ys();
            if !self.session.follow_boundaries(&ys) {
                self.engine.undo(Instant::now());
                break;
            }
        }
        self.active_row = None;
    }

    /// The engine's anchors and the session's rows must describe the same layout.
    fn assert_layout_matches_anchors(&self) {
        let expected = self.session.boundaries();
        let anchors = self.engine.boundary_ys();
        assert_eq!(anchors.len(), expected.len());
        for (a, e) in anchors.iter().zip(&expected) {
            assert!(
                (a - e).abs() < 0.01,
                "anchors {anchors:?} vs layout {expected:?}"
            );
        }
    }

    /// Row-sorted first points' y of every stroke, as exported.
    fn stroke_ys(&self) -> Vec<f64> {
        let mut ys: Vec<f64> = self
            .engine
            .export_strokes()
            .0
            .iter()
            .map(|s| s.points[0][1])
            .collect();
        ys.sort_by(f64::total_cmp);
        ys
    }

    fn save(&mut self) {
        let (strokes, _) = self.engine.export_strokes();
        let plan = self.session.plan_save(&strokes);
        plan.run().unwrap();
        self.session.mark_saved(&plan);
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1.5
}

#[test]
fn a_stroke_in_the_band_grows_the_row_and_moves_the_ink_below() {
    let mut page = Page::new(3);
    let (row1_y, row2_y) = (
        page.session.layout.top(1) + 80.0,
        page.session.layout.top(2) + 80.0,
    );
    page.draw((700.0, row1_y), (800.0, row1_y + 10.0));
    page.draw((700.0, row2_y), (800.0, row2_y + 10.0));
    let before = page.stroke_ys();
    assert!(
        near(before[0], row1_y) && near(before[1], row2_y),
        "{before:?}"
    );

    // Ends in row 0's growth band.
    let band_y = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, band_y - 30.0), (800.0, band_y));

    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);
    let after = page.stroke_ys();
    assert_eq!(after.len(), 3);
    assert!(near(after[1], row1_y + GROWTH_STEP), "{after:?}");
    assert!(near(after[2], row2_y + GROWTH_STEP), "{after:?}");
}

#[test]
fn a_stroke_reaching_past_the_row_line_stays_with_its_slide() {
    let mut page = Page::new(3);
    let edge = page.session.layout.bottom(0);
    // Starts in row 0, ends 25 units below the line (a long descender).
    let crossing = (edge - 30.0, edge + 25.0);
    page.draw((700.0, crossing.0), (800.0, crossing.1));
    // Row 1's own ink, just under the line, and further down.
    let row1_y = edge + 45.0;
    page.draw((900.0, row1_y), (1000.0, row1_y + 10.0));
    // Something in row 0's band makes it grow.
    page.draw((600.0, edge - 25.0), (650.0, edge - 15.0));
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);

    let ys = page.stroke_ys();
    assert_eq!(ys.len(), 3);
    assert!(
        near(ys[0], crossing.0),
        "the crossing stroke stayed: {ys:?}"
    );
    assert!(near(ys[1], edge - 25.0), "{ys:?}");
    assert!(
        near(ys[2], row1_y + GROWTH_STEP),
        "row 1 ink moved down: {ys:?}"
    );
    page.assert_layout_matches_anchors();
}

#[test]
fn growth_and_ink_survive_save_and_reopen() {
    let mut page = Page::new(3);
    let row2_y = page.session.layout.top(2) + 80.0;
    page.draw((700.0, row2_y), (800.0, row2_y + 10.0));
    let band_y = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, band_y - 30.0), (800.0, band_y));
    let expected = page.stroke_ys();
    page.save();

    let mut reopened = Session::open(page.session.path()).unwrap();
    assert_eq!(reopened.layout.row(0).extra_height, GROWTH_STEP);
    let mut engine = InkEngine::new();
    engine.set_viewport_size(1000.0, 700.0);
    engine.import_strokes(&reopened.load_strokes().unwrap(), &reopened.boundaries());
    let mut ys: Vec<f64> = engine
        .export_strokes()
        .0
        .iter()
        .map(|s| s.points[0][1])
        .collect();
    ys.sort_by(f64::total_cmp);
    assert_eq!(ys.len(), expected.len());
    for (a, b) in ys.iter().zip(&expected) {
        assert!(near(*a, *b), "{ys:?} vs {expected:?}");
    }
}

#[test]
fn moving_on_to_another_row_gives_back_the_empty_space() {
    let mut page = Page::new(3);
    let y = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, y - 30.0), (800.0, y));
    // The second stroke sits in the step the first one made.
    let y2 = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, y2 - 30.0), (800.0, y2));
    assert_eq!(page.session.layout.row(0).extra_height, 2.0 * GROWTH_STEP);

    // Erase it along its own path.
    page.engine.set_tool(Tool::Eraser);
    page.draw((700.0, y2 - 30.0), (800.0, y2));
    page.engine.set_tool(Tool::Pen);
    assert_eq!(
        page.engine.export_strokes().0.len(),
        1,
        "one stroke is left"
    );

    // Writing in row 1 leaves row 0, whose second step is now empty.
    let row1_y = page.session.layout.top(1) + 80.0;
    page.draw((700.0, row1_y), (800.0, row1_y + 10.0));
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);
    // The row-1 stroke followed the collapse upwards.
    let ys = page.stroke_ys();
    let row1_now = page.session.layout.top(1) + 80.0;
    assert!(
        ys.iter().any(|y| near(*y, row1_now)),
        "{ys:?} vs {row1_now}"
    );
    page.assert_layout_matches_anchors();
}

#[test]
fn undo_takes_back_a_stroke_together_with_the_growth_it_caused() {
    let mut page = Page::new(3);
    let row2_y = page.session.layout.top(2) + 80.0;
    page.draw((700.0, row2_y), (800.0, row2_y + 10.0));
    let band_y = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, band_y - 30.0), (800.0, band_y));
    page.assert_layout_matches_anchors();
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);

    page.undo();
    assert_eq!(page.session.layout.row(0).extra_height, 0.0);
    let ys = page.stroke_ys();
    assert_eq!(ys.len(), 1, "the band stroke is gone");
    assert!(
        near(ys[0], row2_y),
        "row 2's ink is back where it was: {ys:?}"
    );
    page.assert_layout_matches_anchors();

    page.redo();
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);
    let ys = page.stroke_ys();
    assert_eq!(ys.len(), 2);
    assert!(near(ys[1], row2_y + GROWTH_STEP), "{ys:?}");
    page.assert_layout_matches_anchors();
}

#[test]
fn undoing_a_tidy_puts_the_space_back() {
    let mut page = Page::new(3);
    let y = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, y - 30.0), (800.0, y));
    let y2 = page.session.layout.bottom(0) - 20.0;
    page.draw((700.0, y2 - 30.0), (800.0, y2));
    page.engine.set_tool(Tool::Eraser);
    page.draw((700.0, y2 - 30.0), (800.0, y2));
    page.engine.set_tool(Tool::Pen);
    let row1_y = page.session.layout.top(1) + 80.0;
    page.draw((700.0, row1_y), (800.0, row1_y + 10.0));
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);

    page.undo();
    assert_eq!(page.session.layout.row(0).extra_height, 2.0 * GROWTH_STEP);
    page.assert_layout_matches_anchors();
    page.redo();
    assert_eq!(page.session.layout.row(0).extra_height, GROWTH_STEP);
    page.assert_layout_matches_anchors();
}

#[test]
fn a_new_stroke_after_undo_drops_the_redo_history() {
    let mut page = Page::new(2);
    let y = page.session.layout.top(1) + 80.0;
    page.draw((700.0, y), (800.0, y + 10.0));
    page.undo();
    page.draw((700.0, y), (800.0, y + 10.0));
    page.redo();
    assert_eq!(page.engine.export_strokes().0.len(), 1);
    page.assert_layout_matches_anchors();
}

#[test]
fn history_stays_in_step_over_many_edits() {
    let mut page = Page::new(3);
    for i in 0..12_u32 {
        let y = page.session.layout.top((i % 3) as usize) + 60.0 + f64::from(i) * 4.0;
        page.draw((700.0, y), (800.0, y + 8.0));
        page.assert_layout_matches_anchors();
    }
    for _ in 0..5 {
        page.undo();
        page.assert_layout_matches_anchors();
    }
    for _ in 0..3 {
        page.redo();
        page.assert_layout_matches_anchors();
    }
}

#[test]
fn nothing_can_be_written_left_of_the_page() {
    let mut page = Page::new(2);
    let y = page.session.layout.top(0) + 80.0;
    page.draw((-60.0, y), (300.0, y));
    assert!(page.engine.export_strokes().0.is_empty());
}

/// A free page without GTK: what the canvas does for paste, move, delete,
/// writing and undo.
mod free_page {
    use super::*;
    use crate::free::FreeSession;

    struct Free {
        _tmp: tempfile::TempDir,
        session: FreeSession,
        engine: InkEngine,
    }

    impl Free {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let mut session = FreeSession::create(&tmp.path().join("exercise"), None).unwrap();
            let mut engine = InkEngine::new();
            engine.set_viewport_size(1000.0, 700.0);
            engine.import_strokes(&session.load_strokes().unwrap(), &[0.0]);
            engine.reset_view();
            Self {
                _tmp: tmp,
                session,
                engine,
            }
        }

        fn paste(&mut self, png: &[u8], x: f64, y: f64) -> String {
            let id = self.session.add_image(png, 300, 200, x, y).unwrap();
            self.session.commit();
            self.engine.bump_marker(Instant::now());
            id
        }

        fn move_image(&mut self, id: &str, dx: f64, dy: f64) {
            self.session.move_object(id, dx, dy);
            self.session.commit();
            self.engine.bump_marker(Instant::now());
        }

        fn delete(&mut self, id: &str) {
            self.session.remove(id);
            self.session.commit();
            self.engine.bump_marker(Instant::now());
        }

        fn write(&mut self) {
            let now = Instant::now();
            let at = |f: f64, engine: &InkEngine| {
                let (ox, oy, z) = engine.view();
                PenSample {
                    x: (700.0 + 100.0 * f) * z - ox,
                    y: (100.0 + 10.0 * f) * z - oy,
                    pressure: 0.5,
                }
            };
            self.engine
                .pen_proximity(at(0.0, &self.engine), PenTool::Pen, now);
            for i in 0..=10 {
                let sample = at(f64::from(i) / 10.0, &self.engine);
                self.engine.pen_down(sample, PenTool::Pen, now);
            }
            self.engine
                .pen_proximity(at(1.0, &self.engine), PenTool::Pen, now);
        }

        fn undo(&mut self) {
            self.engine.undo(Instant::now());
            self.sync();
        }

        fn redo(&mut self) {
            self.engine.redo(Instant::now());
            self.sync();
        }

        fn sync(&mut self) {
            let y = self.engine.boundary_ys()[0];
            self.session.follow_marker(y);
        }

        /// (number of images, number of strokes, x of the first image)
        fn state(&self) -> (usize, usize, Option<f64>) {
            (
                self.session.objects().len(),
                self.engine.export_strokes().0.len(),
                self.session.objects().first().map(|o| o.x),
            )
        }
    }

    #[test]
    fn undo_and_redo_walk_through_paste_write_move_and_delete_in_order() {
        let mut p = Free::new();
        let a = p.paste(b"\x89PNG one", 24.0, 40.0); // 1
        p.write(); // 2
        p.move_image(&a, 100.0, 0.0); // 3
        p.delete(&a); // 4
        assert_eq!(p.state(), (0, 1, None));

        p.undo(); // the delete
        assert_eq!(p.state(), (1, 1, Some(124.0)));
        p.undo(); // the move
        assert_eq!(p.state(), (1, 1, Some(24.0)));
        p.undo(); // the stroke
        assert_eq!(p.state(), (1, 0, Some(24.0)));
        p.undo(); // the paste
        assert_eq!(p.state(), (0, 0, None));

        p.redo();
        assert_eq!(p.state(), (1, 0, Some(24.0)));
        p.redo();
        assert_eq!(p.state(), (1, 1, Some(24.0)));
        p.redo();
        assert_eq!(p.state(), (1, 1, Some(124.0)));
        p.redo();
        assert_eq!(p.state(), (0, 1, None));
    }

    #[test]
    fn a_new_edit_after_undo_drops_what_could_have_been_redone() {
        let mut p = Free::new();
        let a = p.paste(b"\x89PNG one", 24.0, 40.0);
        p.move_image(&a, 100.0, 0.0);
        p.undo(); // back before the move
        p.move_image(&a, 0.0, 70.0); // a different move
        assert!(!p.engine.can_redo());
        p.undo();
        assert_eq!(p.session.objects()[0].y, 40.0);
        p.redo();
        assert_eq!(
            (p.session.objects()[0].x, p.session.objects()[0].y),
            (24.0, 110.0)
        );
    }

    #[test]
    fn writing_next_to_an_image_is_not_disturbed_by_image_changes() {
        let mut p = Free::new();
        p.write();
        let before = p.engine.export_strokes().0;
        let a = p.paste(b"\x89PNG one", 24.0, 40.0);
        p.move_image(&a, 10.0, 10.0);
        assert_eq!(p.engine.export_strokes().0, before, "ink did not move");
    }

    #[test]
    fn after_undo_the_saved_page_matches_what_is_shown() {
        let mut p = Free::new();
        let a = p.paste(b"\x89PNG one", 24.0, 40.0);
        p.move_image(&a, 100.0, 0.0);
        p.undo();
        let (strokes, _) = p.engine.export_strokes();
        let plan = p.session.plan_save(&strokes);
        plan.run().unwrap();
        p.session.mark_saved(&plan);
        let again = FreeSession::open(p.session.path()).unwrap();
        assert_eq!(again.objects()[0].x, 24.0);
    }
}
