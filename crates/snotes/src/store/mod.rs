//! Plain-file storage: one folder per page, every JSON file versioned.
//! See `docs/superpowers/specs/2026-10-28-page-format-and-rows-design.md`.

// Nothing opens pages yet; the canvas switches over in a later step.
#![allow(dead_code)]

pub mod conflict;
pub(crate) mod fsio;
mod ink;
mod nav;
mod page;

/// Atomic writes for files outside a page (the Obsidian export).
pub use fsio::write_bytes_atomic;
#[allow(unused_imports)]
pub use ink::{InkFile, Stroke, StrokeTool, TextBox};
#[allow(unused_imports)]
pub use nav::{
    clean_name, is_valid_id, ItemKind, LibraryFile, NotebookFile, SectionFile, TrashNote, NAME_MAX,
    NOTEBOOK_COLOURS,
};
#[allow(unused_imports)]
pub use page::{DeckRef, Object, ObjectKind, PageBody, PageFile, RowSpec};

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Current schema of every JSON file. Bump with a migration and a test.
pub const SCHEMA: u32 = 3;

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    Json(serde_json::Error),
    /// The file was written by a newer SnoteS.
    Newer {
        found: u32,
        supported: u32,
    },
    /// The file parses but breaks a format rule.
    Invalid(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Json(e) => write!(f, "invalid json: {e}"),
            Self::Newer { found, supported } => write!(
                f,
                "file has schema {found}, this version of SnoteS supports up to {supported}"
            ),
            Self::Invalid(msg) => write!(f, "invalid page data: {msg}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// A page folder on disk.
#[derive(Debug, Clone)]
pub struct PageDir {
    root: PathBuf,
}

impl PageDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    fn page_json(&self) -> PathBuf {
        self.root.join("page.json")
    }

    /// Ink file of a deck row, keyed by slide number (unique within a deck).
    fn row_ink(&self, slide: u32) -> PathBuf {
        self.root.join("ink").join(format!("row-{slide:04}.json"))
    }

    fn free_ink(&self) -> PathBuf {
        self.root.join("ink").join("free.json")
    }

    /// Write an asset (a pasted image) at `rel`, a path inside the page folder.
    pub fn save_asset(&self, rel: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let rel = Path::new(rel);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(StoreError::Invalid(format!(
                "asset path {} leaves the page folder",
                rel.display()
            )));
        }
        fsio::write_bytes_atomic(&self.root.join(rel), bytes)
    }

    pub fn load_page(&self) -> Result<PageFile, StoreError> {
        let page = page::load(&self.page_json())?;
        page.validate()?;
        Ok(page)
    }

    pub fn save_page(&self, page: &PageFile) -> Result<(), StoreError> {
        page.validate()?;
        fsio::write_json_atomic(&self.page_json(), page)
    }

    /// Ink of one deck row. A row that was never written has no file: empty.
    pub fn load_row_ink(&self, slide: u32) -> Result<InkFile, StoreError> {
        ink::load_or_empty(&self.row_ink(slide))
    }

    pub fn save_row_ink(&self, slide: u32, ink: &InkFile) -> Result<(), StoreError> {
        ink.validate()?;
        fsio::write_json_atomic(&self.row_ink(slide), ink)
    }

    pub fn load_free_ink(&self) -> Result<InkFile, StoreError> {
        ink::load_or_empty(&self.free_ink())
    }

    pub fn save_free_ink(&self, ink: &InkFile) -> Result<(), StoreError> {
        ink.validate()?;
        fsio::write_json_atomic(&self.free_ink(), ink)
    }

    /// `transcript.md`: the derived handwriting transcript of the page.
    pub fn transcript_path(&self) -> PathBuf {
        self.root.join("transcript.md")
    }

    /// The transcript, or `None` if the page has none yet.
    pub fn load_transcript(&self) -> Result<Option<String>, StoreError> {
        match std::fs::read_to_string(self.transcript_path()) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Write the transcript atomically (temp file, fsync, rename). A run
    /// can outlive its page (moved, renamed or sent to the trash meanwhile):
    /// then nothing is written, so the old folder is not brought back.
    pub fn save_transcript(&self, text: &str) -> Result<(), StoreError> {
        if !self.page_json().is_file() {
            return Err(StoreError::Invalid(format!(
                "{} is no longer a page",
                self.root.display()
            )));
        }
        fsio::write_bytes_atomic(&self.transcript_path(), text.as_bytes())
    }
}

/// Finite and not negative. Written as a helper so NaN is rejected on purpose.
fn non_negative(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

/// Read any versioned JSON file (used for files that are not part of a page).
pub fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, StoreError> {
    read_versioned(path)
}

/// Write any JSON file atomically.
pub fn save_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    fsio::write_json_atomic(path, value)
}

/// Read a JSON file, check its schema, migrate it to [`SCHEMA`] and parse it.
fn read_versioned<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, StoreError> {
    let text = std::fs::read_to_string(path)?;
    let mut value: serde_json::Value = serde_json::from_str(&text)?;
    let found = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| StoreError::Invalid("missing or bad \"schema\"".into()))?;
    if found > SCHEMA {
        return Err(StoreError::Newer {
            found,
            supported: SCHEMA,
        });
    }
    migrate(&mut value, found)?;
    Ok(serde_json::from_value(value)?)
}

/// Upgrade `value` from schema `from` to [`SCHEMA`], one step at a time. Add
/// one `match` arm and a fixture test per bump.
///
/// 1 to 2: `notebook.json` gained the optional `colour`. No file needs
/// rewriting; only the number changes.
/// 2 to 3: optional plain text boxes, section colours and deck layout.
/// Serde defaults preserve legacy pages without rewriting them.
fn migrate(value: &mut serde_json::Value, from: u32) -> Result<(), StoreError> {
    match from {
        1 | 2 | SCHEMA => {
            value["schema"] = SCHEMA.into();
            Ok(())
        }
        other => Err(StoreError::Invalid(format!("unknown schema {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    const DECK_V1: &str = include_str!("fixtures/page-deck-v1.json");
    const FREE_V1: &str = include_str!("fixtures/page-free-v1.json");
    const INK_V1: &str = include_str!("fixtures/ink-v1.json");

    fn page_dir() -> (tempfile::TempDir, PageDir) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PageDir::new(tmp.path().join("2026-10-12-phasors"));
        (tmp, dir)
    }

    fn write(dir: &PageDir, rel: &str, text: &str) {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn deck(pages: u32) -> PageFile {
        PageFile::new_deck(DeckRef {
            mode: Default::default(),
            file: "slides.pdf".into(),
            sha256: "abc123".into(),
            pages,
            slide_width: 520.0,
        })
    }

    fn stroke(x: f64) -> Stroke {
        Stroke {
            text: None,
            tool: StrokeTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width: 2.0,
            points: vec![[x, 1.0, 0.5, 0.0], [x + 3.0, 2.0, 0.7, 10.0]],
        }
    }

    fn ink(strokes: Vec<Stroke>) -> InkFile {
        InkFile {
            schema: SCHEMA,
            strokes,
        }
    }

    #[test]
    fn a_transcript_is_not_written_into_a_page_that_has_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("moved-away");
        let err = PageDir::new(&gone).save_transcript("text").unwrap_err();
        assert!(matches!(err, StoreError::Invalid(_)));
        assert!(!gone.exists());

        let dir = PageDir::new(tmp.path().join("page"));
        write(&dir, "page.json", DECK_V1);
        dir.save_transcript("text").unwrap();
        assert_eq!(dir.load_transcript().unwrap().as_deref(), Some("text"));
    }

    #[test]
    fn new_deck_has_one_row_per_slide() {
        let PageBody::Deck { rows, .. } = deck(3).body else {
            panic!("not a deck");
        };
        let slides: Vec<u32> = rows.iter().map(|r| r.slide).collect();
        assert_eq!(slides, [1, 2, 3]);
        assert!(rows.iter().all(|r| r.extra_height == 0.0));
    }

    #[test]
    fn deck_page_round_trips() {
        let (_tmp, dir) = page_dir();
        let mut page = deck(3);
        if let PageBody::Deck { rows, .. } = &mut page.body {
            rows[1].extra_height = 300.0;
        }
        dir.save_page(&page).unwrap();
        assert_eq!(dir.load_page().unwrap(), page);
    }

    #[test]
    fn free_page_round_trips() {
        let (_tmp, dir) = page_dir();
        let mut page = PageFile::new_free();
        if let PageBody::Free { objects } = &mut page.body {
            objects.push(Object {
                slide: None,
                id: "o1".into(),
                kind: ObjectKind::Image,
                asset: "assets/ab12.png".into(),
                x: 20.0,
                y: 40.0,
                w: 520.0,
                h: 300.0,
            });
        }
        dir.save_page(&page).unwrap();
        assert_eq!(dir.load_page().unwrap(), page);
    }

    #[test]
    fn schema_1_deck_fixture_loads() {
        let (_tmp, dir) = page_dir();
        write(&dir, "page.json", DECK_V1);
        let page = dir.load_page().unwrap();
        let PageBody::Deck { deck, rows } = page.body else {
            panic!("not a deck");
        };
        assert_eq!((deck.file.as_str(), deck.pages), ("slides.pdf", 3));
        assert_eq!(
            deck.slide_width, 520.0,
            "pages from before the field keep 520"
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].extra_height, 300.0);
        assert_eq!(
            deck.mode,
            crate::layout::DeckMode::Right,
            "pages from before schema 3 keep the right margin"
        );
        assert!(
            rows.iter().all(|r| r.reserved == 0.0),
            "nothing is reserved"
        );
        assert_eq!(page.schema, SCHEMA, "migrated on read");
    }

    #[test]
    fn schema_1_free_fixture_loads() {
        let (_tmp, dir) = page_dir();
        write(&dir, "page.json", FREE_V1);
        let PageBody::Free { objects } = dir.load_page().unwrap().body else {
            panic!("not a free page");
        };
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[1].kind, ObjectKind::PdfPage);
        assert_eq!(objects[0].w, 520.0);
    }

    #[test]
    fn schema_1_ink_fixture_loads() {
        let (_tmp, dir) = page_dir();
        write(&dir, "ink/row-0001.json", INK_V1);
        let ink = dir.load_row_ink(1).unwrap();
        assert_eq!(ink.strokes.len(), 2);
        assert_eq!(ink.strokes[0].points[1], [12.0, 6.5, 0.6, 8.0]);
        assert_eq!(ink.strokes[1].tool, StrokeTool::Highlighter);
    }

    #[test]
    fn ink_round_trips_for_rows_and_free() {
        let (_tmp, dir) = page_dir();
        let file = ink(vec![stroke(5.0), stroke(40.0)]);
        dir.save_row_ink(7, &file).unwrap();
        dir.save_free_ink(&file).unwrap();
        assert_eq!(dir.load_row_ink(7).unwrap(), file);
        assert_eq!(dir.load_free_ink().unwrap(), file);
        assert!(dir.path().join("ink/row-0007.json").exists());
    }

    #[test]
    fn missing_ink_file_is_empty() {
        let (_tmp, dir) = page_dir();
        assert!(dir.load_row_ink(1).unwrap().strokes.is_empty());
        assert!(dir.load_free_ink().unwrap().strokes.is_empty());
    }

    #[test]
    fn newer_schema_is_refused_with_its_version() {
        let (_tmp, dir) = page_dir();
        write(
            &dir,
            "page.json",
            &DECK_V1.replace("\"schema\": 1", "\"schema\": 99"),
        );
        match dir.load_page() {
            Err(StoreError::Newer {
                found: 99,
                supported,
            }) => assert_eq!(supported, SCHEMA),
            other => panic!("expected Newer, got {other:?}"),
        }
    }

    #[test]
    fn a_page_title_is_optional_and_round_trips() {
        let (_tmp, dir) = page_dir();
        write(&dir, "page.json", DECK_V1);
        assert_eq!(dir.load_page().unwrap().title, None, "old pages have none");
        let page = deck(2).with_title(Some("Phasors".into()));
        dir.save_page(&page).unwrap();
        assert_eq!(dir.load_page().unwrap().title.as_deref(), Some("Phasors"));
        // An untitled page writes no "title" key at all.
        dir.save_page(&deck(2)).unwrap();
        let text = fs::read_to_string(dir.path().join("page.json")).unwrap();
        assert!(!text.contains("title"), "{text}");
    }

    #[test]
    fn a_nonsense_slide_width_is_rejected() {
        let (_tmp, dir) = page_dir();
        for width in [0.0, 5.0, -300.0, 100_000.0, f64::NAN] {
            let mut page = deck(2);
            if let PageBody::Deck { deck, .. } = &mut page.body {
                deck.slide_width = width;
            }
            assert!(
                matches!(dir.save_page(&page), Err(StoreError::Invalid(_))),
                "{width}"
            );
        }
    }

    #[test]
    fn the_slide_width_is_saved_and_comes_back() {
        let (_tmp, dir) = page_dir();
        let mut page = deck(2);
        if let PageBody::Deck { deck, .. } = &mut page.body {
            deck.slide_width = 800.0;
        }
        dir.save_page(&page).unwrap();
        assert_eq!(dir.load_page().unwrap(), page);
    }

    #[test]
    fn missing_schema_is_invalid() {
        let (_tmp, dir) = page_dir();
        write(&dir, "page.json", r#"{"kind": "free", "objects": []}"#);
        assert!(matches!(dir.load_page(), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn corrupt_json_is_an_error_not_a_panic() {
        let (_tmp, dir) = page_dir();
        write(&dir, "page.json", "{ not json");
        assert!(matches!(dir.load_page(), Err(StoreError::Json(_))));
    }

    #[test]
    fn deck_rows_must_name_real_unique_slides() {
        let (_tmp, dir) = page_dir();
        let mut page = deck(2);
        if let PageBody::Deck { rows, .. } = &mut page.body {
            rows[1].slide = 5;
        }
        assert!(matches!(dir.save_page(&page), Err(StoreError::Invalid(_))));
        if let PageBody::Deck { rows, .. } = &mut page.body {
            rows[1].slide = 1;
        }
        assert!(matches!(dir.save_page(&page), Err(StoreError::Invalid(_))));
        if let PageBody::Deck { rows, .. } = &mut page.body {
            rows[1].slide = 2;
            rows[1].extra_height = -1.0;
        }
        assert!(matches!(dir.save_page(&page), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn nothing_may_sit_left_of_the_page_edge() {
        let (_tmp, dir) = page_dir();
        let mut page = PageFile::new_free();
        if let PageBody::Free { objects } = &mut page.body {
            objects.push(Object {
                slide: None,
                id: "o1".into(),
                kind: ObjectKind::Image,
                asset: "assets/a.png".into(),
                x: -1.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            });
        }
        assert!(matches!(dir.save_page(&page), Err(StoreError::Invalid(_))));
        assert!(matches!(
            dir.save_free_ink(&ink(vec![stroke(-0.5)])),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn rejected_save_leaves_the_old_file_alone() {
        let (_tmp, dir) = page_dir();
        let good = deck(2);
        dir.save_page(&good).unwrap();
        let mut bad = good.clone();
        if let PageBody::Deck { rows, .. } = &mut bad.body {
            rows[0].slide = 9;
        }
        assert!(dir.save_page(&bad).is_err());
        assert_eq!(dir.load_page().unwrap(), good);
    }

    #[test]
    fn saves_leave_no_temp_files() {
        let (_tmp, dir) = page_dir();
        dir.save_page(&deck(2)).unwrap();
        dir.save_row_ink(1, &ink(vec![stroke(1.0)])).unwrap();
        for sub in [dir.path().to_path_buf(), dir.path().join("ink")] {
            for entry in fs::read_dir(sub).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                assert!(!name.ends_with(".snotes-tmp"), "left over: {name}");
            }
        }
    }

    #[test]
    fn writing_one_row_leaves_other_rows_untouched() {
        let (_tmp, dir) = page_dir();
        dir.save_row_ink(1, &ink(vec![stroke(1.0)])).unwrap();
        dir.save_row_ink(2, &ink(vec![stroke(2.0)])).unwrap();
        let row2 = dir.path().join("ink/row-0002.json");
        let before = fs::metadata(&row2).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(30));

        dir.save_row_ink(1, &ink(vec![stroke(1.0), stroke(9.0)]))
            .unwrap();
        dir.save_page(&deck(2)).unwrap();

        assert_eq!(fs::metadata(&row2).unwrap().modified().unwrap(), before);
        assert_eq!(dir.load_row_ink(2).unwrap().strokes.len(), 1);
    }
}
