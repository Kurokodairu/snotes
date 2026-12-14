//! An open deck page: its folder, PDF, row layout, and the mapping between the
//! engine's page-coordinate ink and the per-row ink files. No GTK, no engine
//! state: the canvas feeds it strokes and runs the save plans on a worker.

#![allow(dead_code)]

use crate::engine::ink::{InkStroke, InkTool};
use crate::engine::pdf;
use crate::layout::{DeckLayout, DeckMode, Shift, DEFAULT_SLIDE_W, MAX_STAY_REACH, SLIDE_X};
use crate::store::{
    DeckRef, InkFile, PageBody, PageDir, PageFile, RowSpec, Stroke, StrokeTool, SCHEMA,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const PDF_FILE: &str = "slides.pdf";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct Session {
    dir: PageDir,
    pdf: Arc<Vec<u8>>,
    pub renderer: Arc<pdf::Deck>,
    pub layout: DeckLayout,
    deck: DeckRef,
    /// Kept so every save writes the page's title back.
    title: Option<String>,
    /// What is on disk, to write only what changed.
    saved_rows: Vec<RowSpec>,
    saved_ink: HashMap<u32, Arc<InkFile>>,
}

/// Everything a save has to write, detached from the session so it can run
/// on a worker thread.
#[derive(Debug, Clone)]
pub struct SavePlan {
    dir: PageDir,
    page: Option<PageFile>,
    ink: Vec<(u32, InkFile)>,
    previous: HashMap<u32, Arc<InkFile>>,
    previous_rows: Vec<RowSpec>,
}

impl SavePlan {
    pub fn is_empty(&self) -> bool {
        self.page.is_none() && self.ink.is_empty()
    }

    /// Ink files first, `page.json` last, so a crash in between leaves a page
    /// that still opens.
    pub fn run(&self) -> Result<(), String> {
        if !self.dir.path().join("page.json").is_file() {
            return Err("Page was moved or deleted".into());
        }
        for (slide, ink) in &self.ink {
            self.dir
                .checked_ink(Some(*slide), self.previous.get(slide).map(Arc::as_ref), ink)
                .map_err(|e| e.to_string())?;
        }
        if let Some(page) = &self.page {
            let PageBody::Deck { deck, .. } = &page.body else {
                unreachable!()
            };
            self.dir
                .checked_page(
                    &PageBody::Deck {
                        deck: deck.clone(),
                        rows: self.previous_rows.clone(),
                    },
                    page,
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl Session {
    /// Create a deck page in `page_dir` from the PDF at `pdf_path`, with
    /// `title` as its display name.
    pub fn import(pdf_path: &Path, page_dir: &Path, title: Option<String>) -> Result<Self, String> {
        Self::import_as(pdf_path, page_dir, title, DeckMode::Right)
    }

    pub fn import_as(
        pdf_path: &Path,
        page_dir: &Path,
        title: Option<String>,
        mode: DeckMode,
    ) -> Result<Self, String> {
        if mode == DeckMode::Canvas {
            return Err("Use a free page for movable slides".into());
        }
        let bytes = std::fs::read(pdf_path).map_err(|e| format!("cannot read PDF: {e}"))?;
        let bytes = Arc::new(bytes);
        let renderer = Arc::new(pdf::Deck::parse(bytes.clone())?);
        let aspects = renderer.aspects();
        let page = PageFile::new_deck(DeckRef {
            file: PDF_FILE.into(),
            sha256: sha256_hex(&bytes),
            pages: u32::try_from(aspects.len()).map_err(|_| "too many pages")?,
            slide_width: DEFAULT_SLIDE_W,
            mode,
        })
        .with_title(title);
        let PageBody::Deck { deck, rows } = &page.body else {
            unreachable!()
        };
        let layout = DeckLayout::new(rows, &aspects, deck.slide_width)?;
        let dir = PageDir::new(page_dir);
        std::fs::create_dir_all(page_dir).map_err(|e| e.to_string())?;
        crate::store::fsio::write_bytes_atomic(&page_dir.join(PDF_FILE), &bytes)
            .map_err(|e| e.to_string())?;
        dir.save_page(&page).map_err(|e| e.to_string())?;
        let PageBody::Deck { deck, rows } = page.body else {
            unreachable!()
        };
        Ok(Self {
            dir,
            pdf: bytes,
            renderer,
            layout,
            deck,
            title: page.title,
            saved_rows: rows,
            saved_ink: HashMap::new(),
        })
    }

    pub fn open(page_dir: &Path) -> Result<Self, String> {
        let dir = PageDir::new(page_dir);
        let page = dir.load_page().map_err(|e| e.to_string())?;
        let PageBody::Deck { deck, rows } = page.body else {
            return Err("this is not a deck page".into());
        };
        let bytes = std::fs::read(page_dir.join(&deck.file))
            .map_err(|e| format!("cannot read {}: {e}", deck.file))?;
        if sha256_hex(&bytes) != deck.sha256 {
            return Err(format!(
                "{} does not match page.json (replaced or damaged by a sync?)",
                deck.file
            ));
        }
        let bytes = Arc::new(bytes);
        let renderer = Arc::new(pdf::Deck::parse(bytes.clone())?);
        let aspects = renderer.aspects();
        let layout = DeckLayout::new(&rows, &aspects, deck.slide_width)?;
        Ok(Self {
            dir,
            pdf: bytes,
            renderer,
            layout,
            deck,
            title: page.title,
            saved_rows: rows,
            saved_ink: HashMap::new(),
        })
    }

    /// Both opening and Ctrl+0 use the layout saved with this page.
    pub fn fit_width(&self) -> f64 {
        self.layout.slide_w()
            + if self.deck.mode == DeckMode::Right {
                500.
            } else {
                2. * SLIDE_X
            }
    }

    /// Rows can be resized by hand (not in Annotate, where rows never grow).
    pub fn rows_resizable(&self) -> bool {
        self.deck.mode != DeckMode::Annotate
    }

    /// Page x of the resize grip on each row's bottom edge: the right end of
    /// the writing area, away from where the pen usually writes.
    pub fn grip_x(&self) -> f64 {
        self.fit_width() - 3.0 * SLIDE_X
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The page was renamed on disk; later saves must keep the new title.
    pub fn set_title(&mut self, title: Option<String>) {
        self.title = title;
    }

    pub fn pdf(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.pdf)
    }

    /// All ink of the page in page coordinates, row by row.
    pub fn load_strokes(&mut self) -> Result<Vec<InkStroke>, String> {
        let mut out = Vec::new();
        for i in 0..self.layout.len() {
            let slide = self.layout.row(i).slide;
            let file = self.dir.load_row_ink(slide).map_err(|e| e.to_string())?;
            let top = self.layout.top(i);
            out.extend(file.strokes.iter().map(|s| from_store(s, top)));
            self.saved_ink.insert(slide, Arc::new(file));
        }
        Ok(out)
    }

    /// Work out what differs from disk. A stroke belongs to the row where it
    /// starts and is stored relative to that row's top.
    pub fn plan_save(&self, strokes: &[InkStroke]) -> SavePlan {
        let mut per_row: HashMap<u32, Vec<Stroke>> = HashMap::new();
        for s in strokes {
            let Some(first) = s.points.first() else {
                continue;
            };
            let Some(i) = self.layout.owner_row(first[1]) else {
                continue;
            };
            per_row
                .entry(self.layout.row(i).slide)
                .or_default()
                .push(to_store(s, self.layout.top(i)));
        }
        let mut ink = Vec::new();
        for i in 0..self.layout.len() {
            let slide = self.layout.row(i).slide;
            let file = InkFile {
                schema: SCHEMA,
                strokes: per_row.remove(&slide).unwrap_or_default(),
            };
            let on_disk = self.saved_ink.get(&slide);
            let unchanged = match on_disk {
                Some(saved) => **saved == file,
                None => file.strokes.is_empty(),
            };
            if !unchanged {
                ink.push((slide, file));
            }
        }
        let rows = self.layout.to_specs();
        let page = (rows != self.saved_rows).then(|| PageFile {
            schema: SCHEMA,
            title: self.title.clone(),
            body: PageBody::Deck {
                deck: self.deck.clone(),
                rows,
            },
        });
        SavePlan {
            dir: self.dir.clone(),
            previous: ink
                .iter()
                .filter_map(|(slide, _)| self.saved_ink.get(slide).map(|old| (*slide, old.clone())))
                .collect(),
            previous_rows: if page.is_some() {
                self.saved_rows.clone()
            } else {
                Vec::new()
            },
            page,
            ink,
        }
    }

    /// An ink stroke just ended at page height `y`. Leaving a row tidies the
    /// extra space it left empty; ending in a row's growth band grows that
    /// row. Returns the shifts for the engine to apply, in order, and the row
    /// the pen is now in. `strokes` is only called when a tidy needs the ink.
    pub fn on_stroke_end(
        &mut self,
        y: f64,
        active_row: Option<usize>,
        strokes: impl FnOnce() -> Vec<InkStroke>,
    ) -> (Vec<Shift>, Option<usize>) {
        if self.deck.mode == DeckMode::Annotate {
            return (Vec::new(), self.layout.owner_row(y));
        }
        // The ink is only fetched if a tidy or a growth needs it, and once.
        let provider = std::cell::Cell::new(Some(strokes));
        let ink = std::cell::OnceCell::new();
        let all = || -> &Vec<InkStroke> {
            ink.get_or_init(|| provider.take().map_or_else(Vec::new, |f| f()))
        };

        let mut shifts = Vec::new();
        let row = self.layout.owner_row(y);
        if let (Some(prev), Some(row)) = (active_row, row) {
            if prev != row
                && self.layout.row(prev).extra_height - self.layout.row(prev).reserved
                    >= crate::layout::GROWTH_STEP
            {
                let lowest = lowest_ink_in_row(&self.layout, prev, all());
                shifts.extend(self.layout.tidy(prev, lowest));
            }
        }
        // A tidied row above moves this one up, so look the stroke end up again.
        let y_now = shifted_y(y, &shifts);
        if let Some(i) = self.layout.band_at(y_now) {
            let bottom = self.layout.bottom(i);
            let mut shift = self.layout.grow(i);
            // Ink that reaches below the row's bottom edge but belongs to the
            // row (or one above) must stay with its slide, so rows below are
            // shifted from beneath that ink, not from the edge.
            shift.at = lowest_reach_above(all(), bottom).min(bottom + MAX_STAY_REACH);
            shifts.push(shift);
        }
        (shifts, self.layout.owner_row(y_now))
    }

    /// The row's bottom edge was dragged by `delta` (page units). Returns the
    /// shift for the engine, or `None` if nothing changes. Rows never get
    /// smaller than their ink plus one band; Annotate rows keep their size.
    pub fn resize_row(
        &mut self,
        i: usize,
        delta: f64,
        strokes: impl FnOnce() -> Vec<InkStroke>,
    ) -> Option<Shift> {
        if self.deck.mode == DeckMode::Annotate || i >= self.layout.len() {
            return None;
        }
        let ink = strokes();
        let lowest = lowest_ink_in_row(&self.layout, i, &ink);
        let delta = self.layout.drag_delta(i, delta, lowest);
        if delta == 0.0 {
            return None;
        }
        let bottom = self.layout.bottom(i);
        let mut shift = self.layout.resize(i, delta);
        if delta > 0.0 {
            // As with growth: ink that hangs below the edge stays with its slide.
            shift.at = lowest_reach_above(&ink, bottom).min(bottom + MAX_STAY_REACH);
        }
        Some(shift)
    }

    /// Page y of every row boundary, for the engine's anchors.
    pub fn boundaries(&self) -> Vec<f64> {
        self.layout.boundaries()
    }

    /// After an undo or redo, take the row heights from the engine's anchors.
    /// Returns whether the layout changed.
    pub fn follow_boundaries(&mut self, ys: &[f64]) -> bool {
        self.layout.follow_boundaries(ys)
    }

    /// Record that `plan` reached the disk.
    pub fn mark_saved(&mut self, plan: &SavePlan) {
        for (slide, file) in &plan.ink {
            self.saved_ink.insert(*slide, Arc::new(file.clone()));
        }
        if let Some(PageFile {
            body: PageBody::Deck { rows, .. },
            ..
        }) = &plan.page
        {
            self.saved_rows = rows.clone();
        }
    }
}

/// Where page y lands after row shifts (rows at or below a shift move).
fn shifted_y(y: f64, shifts: &[Shift]) -> f64 {
    shifts
        .iter()
        .fold(y, |y, s| if y >= s.at { y + s.delta } else { y })
}

/// Lowest ink of row `i`, relative to its top, among strokes that start in it.
pub(crate) fn lowest_ink_in_row(
    layout: &DeckLayout,
    i: usize,
    strokes: &[InkStroke],
) -> Option<f64> {
    let top = layout.top(i);
    strokes
        .iter()
        .filter(|s| {
            s.points
                .first()
                .is_some_and(|p| layout.owner_row(p[1]) == Some(i))
        })
        .flat_map(|s| s.points.iter().map(|p| p[1] - top))
        .reduce(f64::max)
}

/// How far down the ink that starts above `edge` reaches, stroke width
/// included (generously: the engine's bounds grow with pressure).
pub(crate) fn lowest_reach_above(strokes: &[InkStroke], edge: f64) -> f64 {
    strokes
        .iter()
        .filter(|s| s.points.first().is_some_and(|p| p[1] < edge))
        .flat_map(|s| s.points.iter().map(move |p| p[1] + 2.0 * s.width + 2.0))
        .fold(edge, f64::max)
}

/// Three decimals, like the files themselves, so a stroke that goes into the
/// engine and comes back compares equal to what is on disk.
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn to_store(s: &InkStroke, top: f64) -> Stroke {
    Stroke {
        text: s.text.clone(),
        tool: match s.tool {
            InkTool::Pen => StrokeTool::Pen,
            InkTool::Highlighter => StrokeTool::Highlighter,
        },
        colour: s.colour,
        width: s.width,
        points: s
            .points
            .iter()
            .enumerate()
            .map(|(i, p)| {
                [
                    p[0],
                    p[1] - top,
                    p[2],
                    s.times.get(i).copied().unwrap_or(0.),
                ]
            })
            .collect(),
    }
}

pub(crate) fn from_store(s: &Stroke, top: f64) -> InkStroke {
    InkStroke {
        text: s.text.clone(),
        times: if s.points.iter().any(|p| p[3] != 0.) {
            s.points.iter().map(|p| p[3]).collect()
        } else {
            Vec::new()
        },
        tool: match s.tool {
            StrokeTool::Pen => InkTool::Pen,
            StrokeTool::Highlighter => InkTool::Highlighter,
        },
        colour: s.colour,
        width: s.width,
        points: s.points.iter().map(|p| [p[0], p[1] + top, p[2]]).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pdf::test_pdf;
    use std::fs;

    fn imported(pages: usize) -> (tempfile::TempDir, Session) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("lecture.pdf");
        fs::write(&src, test_pdf(&vec![(960, 540); pages])).unwrap();
        let session = Session::import(&src, &tmp.path().join("page"), None).unwrap();
        (tmp, session)
    }

    fn stroke_at(x: f64, y: f64) -> InkStroke {
        InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width: 2.0,
            points: vec![[x, y, 0.4], [x + 20.0, y + 5.0, 0.7]],
        }
    }

    fn save(session: &mut Session, strokes: &[InkStroke]) -> SavePlan {
        let plan = session.plan_save(strokes);
        plan.run().unwrap();
        session.mark_saved(&plan);
        plan
    }

    #[test]
    fn import_makes_a_deck_page_with_one_row_per_slide() {
        let (tmp, session) = imported(3);
        assert_eq!(session.layout.len(), 3);
        let page = tmp.path().join("page");
        assert!(page.join("slides.pdf").exists());
        assert!(page.join("page.json").exists());
        let reopened = Session::open(&page).unwrap();
        assert_eq!(reopened.layout, session.layout);
    }

    #[test]
    fn the_title_survives_saves_and_a_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("lecture.pdf");
        fs::write(&src, test_pdf(&[(960, 540), (960, 540)])).unwrap();
        let dir = tmp.path().join("page");
        let mut session = Session::import(&src, &dir, Some("Phasors".into())).unwrap();
        let title = |dir: &Path| PageDir::new(dir).load_page().unwrap().title;
        assert_eq!(title(&dir).as_deref(), Some("Phasors"));

        // A save that rewrites page.json (a row grew) keeps the title.
        session.layout.grow(0);
        save(&mut session, &[]);
        assert_eq!(title(&dir).as_deref(), Some("Phasors"));

        // The page is renamed on disk while open; the next save keeps that.
        let mut page = PageDir::new(&dir).load_page().unwrap();
        page.title = Some("Fasorer".into());
        PageDir::new(&dir).save_page(&page).unwrap();
        session.set_title(Some("Fasorer".into()));
        session.layout.grow(1);
        save(&mut session, &[]);
        assert_eq!(title(&dir).as_deref(), Some("Fasorer"));
    }

    #[test]
    fn a_dragged_row_keeps_its_height_and_shrinks_only_to_its_ink() {
        let (tmp, mut session) = imported(2);
        let bottom = session.layout.bottom(0);

        let shift = session.resize_row(0, 200.0, Vec::new).unwrap();
        assert_eq!((shift.at, shift.delta), (bottom, 200.0));
        assert_eq!(session.layout.bottom(0), bottom + 200.0);
        assert_eq!(session.layout.row(0).reserved, 200.0);

        // Writing in the next row does not tidy the reserved space away.
        let below = session.layout.top(1) + 10.0;
        let (shifts, _) = session.on_stroke_end(below, Some(0), Vec::new);
        assert!(shifts.is_empty(), "{shifts:?}");

        // Ink near the old bottom stops a shrink above it.
        let ink = vec![stroke_at(400.0, bottom + 20.0)];
        let shift = session.resize_row(0, -1000.0, || ink.clone()).unwrap();
        assert!(shift.delta < 0.0);
        let lowest = lowest_ink_in_row(&session.layout, 0, &ink).unwrap();
        assert!(session.layout.row(0).height() >= lowest + crate::layout::BAND_H);
        assert_eq!(
            session.layout.row(0).reserved,
            session.layout.row(0).extra_height
        );

        // Too small a drag does nothing.
        assert!(session.resize_row(0, 3.0, Vec::new).is_none());

        save(&mut session, &ink);
        let reopened = Session::open(&tmp.path().join("page")).unwrap();
        assert_eq!(reopened.layout, session.layout);
    }

    #[test]
    fn annotate_rows_are_not_resized() {
        let (_tmp, mut session) = imported(2);
        session.deck.mode = DeckMode::Annotate;
        assert!(session.resize_row(0, 200.0, Vec::new).is_none());
        assert_eq!(session.layout.row(0).extra_height, 0.0);
    }

    #[test]
    fn new_pages_use_the_default_slide_width() {
        let (_tmp, session) = imported(2);
        assert_eq!(session.layout.slide_w(), DEFAULT_SLIDE_W);
    }

    #[test]
    fn a_page_from_before_slide_width_was_stored_keeps_its_old_size() {
        let (tmp, _) = imported(2);
        let page = tmp.path().join("page");
        // Drop the field, as in a page.json written by an older version.
        let text = fs::read_to_string(page.join("page.json")).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
        json["deck"].as_object_mut().unwrap().remove("slide_width");
        fs::write(page.join("page.json"), json.to_string()).unwrap();

        let old = Session::open(&page).unwrap();
        assert_eq!(old.layout.slide_w(), 520.0);
        let (_, _, w, _) = old.layout.slide_rect(0);
        assert_eq!(w, 520.0);
    }

    #[test]
    fn importing_something_that_is_not_a_pdf_fails_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.pdf");
        fs::write(&src, "hello").unwrap();
        assert!(Session::import(&src, &tmp.path().join("page"), None).is_err());
        assert!(!tmp.path().join("page/page.json").exists());
    }

    #[test]
    fn replaced_pdf_is_noticed_on_open() {
        let (tmp, _) = imported(2);
        let page = tmp.path().join("page");
        fs::write(page.join("slides.pdf"), test_pdf(&[(960, 540)])).unwrap();
        let err = Session::open(&page).err().unwrap();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn missing_pdf_is_an_error() {
        let (tmp, _) = imported(1);
        let page = tmp.path().join("page");
        fs::remove_file(page.join("slides.pdf")).unwrap();
        assert!(Session::open(&page).is_err());
    }

    #[test]
    fn ink_round_trips_through_row_files() {
        let (tmp, mut session) = imported(3);
        let y = |row: usize, dy: f64| session.layout.top(row) + dy;
        let strokes = vec![
            stroke_at(600.0, y(0, 40.0)),
            stroke_at(620.0, y(0, 90.0)),
            stroke_at(600.0, y(2, 30.0)),
        ];
        save(&mut session, &strokes);

        let mut reopened = Session::open(&tmp.path().join("page")).unwrap();
        let back = reopened.load_strokes().unwrap();
        assert_eq!(back.len(), 3);
        for (a, b) in strokes.iter().zip(&back) {
            assert_eq!(a.points, b.points);
        }
        assert!(tmp.path().join("page/ink/row-0001.json").exists());
        assert!(!tmp.path().join("page/ink/row-0002.json").exists());
    }

    #[test]
    fn a_stroke_belongs_to_the_row_where_it_starts() {
        let (_tmp, mut session) = imported(2);
        let boundary = session.layout.bottom(0);
        // Starts in row 0, ends well inside row 1.
        let s = InkStroke {
            points: vec![[600.0, boundary - 10.0, 0.5], [610.0, boundary + 60.0, 0.5]],
            ..stroke_at(0.0, 0.0)
        };
        let plan = save(&mut session, &[s]);
        let slides: Vec<u32> = plan.ink.iter().map(|(slide, _)| *slide).collect();
        assert_eq!(slides, [1]);
    }

    #[test]
    fn saving_twice_without_changes_writes_nothing() {
        let (_tmp, mut session) = imported(2);
        let strokes = vec![stroke_at(600.0, 40.0)];
        assert!(!save(&mut session, &strokes).is_empty());
        assert!(session.plan_save(&strokes).is_empty());
    }

    #[test]
    fn changing_one_row_rewrites_only_that_row() {
        let (_tmp, mut session) = imported(3);
        let (y0, y1) = (40.0, session.layout.top(1) + 40.0);
        save(&mut session, &[stroke_at(600.0, y0), stroke_at(600.0, y1)]);
        let plan = save(
            &mut session,
            &[
                stroke_at(600.0, y0),
                stroke_at(600.0, y1),
                stroke_at(700.0, y1 + 30.0),
            ],
        );
        let slides: Vec<u32> = plan.ink.iter().map(|(slide, _)| *slide).collect();
        assert_eq!(slides, [2]);
        assert!(plan.page.is_none());
    }

    #[test]
    fn growing_a_row_rewrites_only_page_json() {
        let (_tmp, mut session) = imported(3);
        let y2 = session.layout.top(2) + 40.0;
        save(
            &mut session,
            &[stroke_at(600.0, 40.0), stroke_at(600.0, y2)],
        );

        // Row 0 grows; the engine shifts the ink below by the same amount.
        let shift = session.layout.grow(0);
        let shifted = [stroke_at(600.0, 40.0), stroke_at(600.0, y2 + shift.delta)];
        let plan = save(&mut session, &shifted);
        assert!(plan.ink.is_empty(), "row ink is relative to the row top");
        assert!(plan.page.is_some());

        let mut reopened = Session::open(session.path()).unwrap();
        assert_eq!(reopened.layout.row(0).extra_height, shift.delta);
        let back = reopened.load_strokes().unwrap();
        assert_eq!(back[1].points[0][1], y2 + shift.delta);
    }

    #[test]
    fn a_page_that_came_back_from_the_engine_plans_no_ink_writes() {
        let (_tmp, mut session) = imported(2);
        // Offsets that do not survive adding and subtracting the row top.
        let y = session.layout.top(1) + 0.1 + 0.2;
        let strokes = vec![stroke_at(600.3, y), stroke_at(700.1, 0.7)];
        save(&mut session, &strokes);

        let mut reopened = Session::open(session.path()).unwrap();
        let back = reopened.load_strokes().unwrap();
        assert!(reopened.plan_save(&back).is_empty());
    }

    fn ends_at(
        session: &mut Session,
        y: f64,
        active: Option<usize>,
    ) -> (Vec<Shift>, Option<usize>) {
        session.on_stroke_end(y, active, Vec::new)
    }

    #[test]
    fn a_stroke_ending_in_the_band_grows_its_row() {
        let (_tmp, mut session) = imported(3);
        let y = session.layout.bottom(0) - 10.0;
        let old_bottom = session.layout.bottom(0);
        let (shifts, row) = ends_at(&mut session, y, None);
        assert_eq!(
            shifts,
            [Shift {
                at: old_bottom,
                delta: crate::layout::GROWTH_STEP
            }]
        );
        assert_eq!(row, Some(0));
        assert_eq!(
            session.layout.row(0).extra_height,
            crate::layout::GROWTH_STEP
        );
    }

    #[test]
    fn a_stroke_ending_mid_row_changes_nothing() {
        let (_tmp, mut session) = imported(3);
        let y = session.layout.top(1) + 40.0;
        let (shifts, row) = ends_at(&mut session, y, Some(1));
        assert!(shifts.is_empty());
        assert_eq!(row, Some(1));
    }

    #[test]
    fn leaving_a_row_tidies_its_empty_extra_space() {
        let (_tmp, mut session) = imported(3);
        session.layout.grow(0);
        session.layout.grow(0);
        let y = session.layout.top(1) + 40.0;
        let (shifts, row) = ends_at(&mut session, y, Some(0));
        let removed: f64 = shifts.iter().map(|s| s.delta).sum();
        assert_eq!(removed, -2.0 * crate::layout::GROWTH_STEP);
        assert_eq!(session.layout.row(0).extra_height, 0.0);
        assert_eq!(
            row,
            Some(1),
            "the pen is in row 1, which moved up with the space"
        );
    }

    #[test]
    fn tidying_a_row_above_moves_the_band_hit_with_it() {
        let (_tmp, mut session) = imported(3);
        session.layout.grow(0);
        // The stroke ends in row 1's band, measured before row 0 collapses.
        let y = session.layout.bottom(1) - 10.0;
        let (shifts, row) = ends_at(&mut session, y, Some(0));
        assert_eq!(shifts.len(), 2, "tidy row 0, then grow row 1: {shifts:?}");
        assert_eq!(shifts[0].delta, -crate::layout::GROWTH_STEP);
        assert_eq!(shifts[1].delta, crate::layout::GROWTH_STEP);
        assert_eq!(row, Some(1));
        assert_eq!(session.layout.row(0).extra_height, 0.0);
        assert_eq!(
            session.layout.row(1).extra_height,
            crate::layout::GROWTH_STEP
        );
    }

    #[test]
    fn tidy_keeps_space_that_has_ink_in_it() {
        let (_tmp, mut session) = imported(3);
        session.layout.grow(0);
        session.layout.grow(0);
        // Ink 120 above the row's bottom: no whole step can go without
        // cutting into it or its band.
        let ink_y = session.layout.bottom(0) - 120.0;
        let y = session.layout.top(1) + 40.0;
        let (shifts, _) = session.on_stroke_end(y, Some(0), || vec![stroke_at(600.0, ink_y)]);
        assert!(shifts.is_empty(), "{shifts:?}");
        assert_eq!(
            session.layout.row(0).extra_height,
            2.0 * crate::layout::GROWTH_STEP
        );
    }

    #[test]
    fn tool_and_colour_survive() {
        let (tmp, mut session) = imported(1);
        let mut s = stroke_at(600.0, 40.0);
        s.tool = InkTool::Highlighter;
        s.colour = [1.0, 0.9, 0.0, 0.4];
        s.width = 6.0;
        save(&mut session, &[s.clone()]);
        let back = Session::open(&tmp.path().join("page"))
            .unwrap()
            .load_strokes()
            .unwrap();
        assert_eq!(back, vec![s]);
    }
}
