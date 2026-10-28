//! An open deck page: its folder, PDF, row layout, and the mapping between the
//! engine's page-coordinate ink and the per-row ink files. No GTK, no engine
//! state: the canvas feeds it strokes and runs the save plans on a worker.

// Wired into the canvas in the next step.
#![allow(dead_code)]

use crate::engine::ink::{InkStroke, InkTool};
use crate::engine::pdf;
use crate::layout::DeckLayout;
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
    pub layout: DeckLayout,
    deck: DeckRef,
    /// What is on disk, to write only what changed.
    saved_rows: Vec<RowSpec>,
    saved_ink: HashMap<u32, InkFile>,
}

/// Everything a save has to write, detached from the session so it can run
/// on a worker thread.
#[derive(Debug, Clone)]
pub struct SavePlan {
    dir: PageDir,
    page: Option<PageFile>,
    ink: Vec<(u32, InkFile)>,
}

impl SavePlan {
    pub fn is_empty(&self) -> bool {
        self.page.is_none() && self.ink.is_empty()
    }

    /// Ink files first, `page.json` last, so a crash in between leaves a page
    /// that still opens.
    pub fn run(&self) -> Result<(), String> {
        for (slide, ink) in &self.ink {
            self.dir
                .save_row_ink(*slide, ink)
                .map_err(|e| e.to_string())?;
        }
        if let Some(page) = &self.page {
            self.dir.save_page(page).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl Session {
    /// Create a deck page in `page_dir` from the PDF at `pdf_path`.
    pub fn import(pdf_path: &Path, page_dir: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(pdf_path).map_err(|e| format!("cannot read PDF: {e}"))?;
        let aspects = pdf::page_aspects(&bytes)?;
        std::fs::create_dir_all(page_dir).map_err(|e| e.to_string())?;
        std::fs::write(page_dir.join(PDF_FILE), &bytes).map_err(|e| e.to_string())?;
        let page = PageFile::new_deck(DeckRef {
            file: PDF_FILE.into(),
            sha256: sha256_hex(&bytes),
            pages: u32::try_from(aspects.len()).map_err(|_| "too many pages")?,
        });
        let dir = PageDir::new(page_dir);
        dir.save_page(&page).map_err(|e| e.to_string())?;
        Self::open(page_dir)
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
        let aspects = pdf::page_aspects(&bytes)?;
        let layout = DeckLayout::new(&rows, &aspects)?;
        Ok(Self {
            dir,
            pdf: Arc::new(bytes),
            layout,
            deck,
            saved_rows: rows,
            saved_ink: HashMap::new(),
        })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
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
            self.saved_ink.insert(slide, file);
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
                Some(saved) => *saved == file,
                None => file.strokes.is_empty(),
            };
            if !unchanged {
                ink.push((slide, file));
            }
        }
        let rows = self.layout.to_specs();
        let page = (rows != self.saved_rows).then(|| PageFile {
            schema: SCHEMA,
            body: PageBody::Deck {
                deck: self.deck.clone(),
                rows,
            },
        });
        SavePlan {
            dir: self.dir.clone(),
            page,
            ink,
        }
    }

    /// Record that `plan` reached the disk.
    pub fn mark_saved(&mut self, plan: &SavePlan) {
        for (slide, file) in &plan.ink {
            self.saved_ink.insert(*slide, file.clone());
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

fn to_store(s: &InkStroke, top: f64) -> Stroke {
    Stroke {
        tool: match s.tool {
            InkTool::Pen => StrokeTool::Pen,
            InkTool::Highlighter => StrokeTool::Highlighter,
        },
        colour: s.colour,
        width: s.width,
        // rnote's elements carry no timestamps yet, so `t` is 0 for now.
        points: s
            .points
            .iter()
            .map(|p| [p[0], p[1] - top, p[2], 0.0])
            .collect(),
    }
}

fn from_store(s: &Stroke, top: f64) -> InkStroke {
    InkStroke {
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
        let session = Session::import(&src, &tmp.path().join("page")).unwrap();
        (tmp, session)
    }

    fn stroke_at(x: f64, y: f64) -> InkStroke {
        InkStroke {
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
    fn importing_something_that_is_not_a_pdf_fails_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.pdf");
        fs::write(&src, "hello").unwrap();
        assert!(Session::import(&src, &tmp.path().join("page")).is_err());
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
