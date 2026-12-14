//! Navigator files: `notebook.json`, `section.json`, `library.json` and the
//! trash note. The lists in them are only an order; the folders on disk are the
//! truth for what exists.

use super::{fsio, read_versioned, StoreError, SCHEMA};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Longest display name.
pub const NAME_MAX: usize = 100;

/// Size of the fixed notebook colour palette.
pub const NOTEBOOK_COLOURS: u8 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotebookFile {
    pub schema: u32,
    pub name: String,
    /// Index into the notebook palette the user chose; absent means automatic.
    /// (Since schema 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<u8>,
    /// Section folder ids in the user's order (advisory).
    #[serde(default)]
    pub sections: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionFile {
    pub schema: u32,
    pub name: String,
    /// Optional index in the notebook palette. Missing on schema 1 and 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<u8>,
    /// Page folder ids in the user's order (advisory).
    #[serde(default)]
    pub pages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryFile {
    pub schema: u32,
    /// Notebook folder ids in the user's order (advisory).
    #[serde(default)]
    pub notebooks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Notebook,
    Section,
    Page,
}

/// `trash.json` next to a deleted folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashNote {
    pub schema: u32,
    pub name: String,
    pub kind: ItemKind,
    /// Where the folder was, relative to the library root, `/`-separated.
    pub origin: String,
    /// Seconds since the Unix epoch.
    pub deleted_at: u64,
}

/// A folder id as stored in lists and used in paths: one plain path component.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.starts_with('.')
        && !id.contains(['/', '\\', '\0'])
}

/// A display name: trimmed, not empty, not longer than [`NAME_MAX`].
pub fn clean_name(name: &str) -> Result<String, StoreError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(StoreError::Invalid("the name is empty".into()));
    }
    if name.chars().count() > NAME_MAX {
        return Err(StoreError::Invalid(format!(
            "the name is longer than {NAME_MAX} characters"
        )));
    }
    Ok(name.to_string())
}

fn check_ids(ids: &[String], what: &str) -> Result<(), StoreError> {
    match ids.iter().find(|id| !is_valid_id(id)) {
        Some(bad) => Err(StoreError::Invalid(format!(
            "{what} id {bad:?} is not a folder name"
        ))),
        None => Ok(()),
    }
}

impl NotebookFile {
    pub fn new(name: &str) -> Result<Self, StoreError> {
        Ok(Self {
            schema: SCHEMA,
            name: clean_name(name)?,
            colour: None,
            sections: Vec::new(),
        })
    }

    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let file: Self = read_versioned(path)?;
        file.validate()?;
        Ok(file)
    }

    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        self.validate()?;
        fsio::write_json_atomic(path, self)
    }

    fn validate(&self) -> Result<(), StoreError> {
        clean_name(&self.name)?;
        check_ids(&self.sections, "section")
    }
}

impl SectionFile {
    pub fn new(name: &str) -> Result<Self, StoreError> {
        Ok(Self {
            schema: SCHEMA,
            name: clean_name(name)?,
            colour: None,
            pages: Vec::new(),
        })
    }

    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let file: Self = read_versioned(path)?;
        file.validate()?;
        Ok(file)
    }

    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        self.validate()?;
        fsio::write_json_atomic(path, self)
    }

    fn validate(&self) -> Result<(), StoreError> {
        clean_name(&self.name)?;
        check_ids(&self.pages, "page")
    }
}

impl LibraryFile {
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let file: Self = read_versioned(path)?;
        check_ids(&file.notebooks, "notebook")?;
        Ok(file)
    }

    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        check_ids(&self.notebooks, "notebook")?;
        fsio::write_json_atomic(path, self)
    }
}

impl TrashNote {
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let note: Self = read_versioned(path)?;
        note.validate()?;
        Ok(note)
    }

    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        self.validate()?;
        fsio::write_json_atomic(path, self)
    }

    /// The origin is a relative path of plain components: restoring must never
    /// write outside the library.
    fn validate(&self) -> Result<(), StoreError> {
        if self.origin.is_empty() || !self.origin.split('/').all(is_valid_id) {
            return Err(StoreError::Invalid(format!(
                "trash origin {:?} is not a path inside the library",
                self.origin
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NOTEBOOK_V1: &str = include_str!("fixtures/notebook-v1.json");
    const NOTEBOOK_V2: &str = include_str!("fixtures/notebook-v2.json");
    const SECTION_V1: &str = include_str!("fixtures/section-v1.json");
    const LIBRARY_V1: &str = include_str!("fixtures/library-v1.json");
    const TRASH_V1: &str = include_str!("fixtures/trash-v1.json");

    fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.json");
        fs::write(&path, text).unwrap();
        (tmp, path)
    }

    #[test]
    fn schema_1_notebook_fixture_loads() {
        let (_t, p) = file(NOTEBOOK_V1);
        let nb = NotebookFile::load(&p).unwrap();
        assert_eq!(nb.name, "FYS230");
        assert_eq!(nb.sections, ["lectures", "exercises"]);
    }

    #[test]
    fn a_schema_1_notebook_migrates_to_the_current_schema_without_a_colour() {
        let (_t, p) = file(NOTEBOOK_V1);
        let nb = NotebookFile::load(&p).unwrap();
        assert_eq!(nb.schema, SCHEMA);
        assert_eq!(nb.colour, None);
    }

    #[test]
    fn schema_2_notebook_fixture_loads_its_colour() {
        let (_t, p) = file(NOTEBOOK_V2);
        let nb = NotebookFile::load(&p).unwrap();
        assert_eq!(nb.name, "FYS230");
        assert_eq!(nb.colour, Some(3));
        assert_eq!(nb.sections, ["lectures", "exercises"]);
    }

    #[test]
    fn a_notebook_without_a_colour_is_saved_without_the_field() {
        let (_t, p) = file("");
        NotebookFile::new("X").unwrap().save(&p).unwrap();
        assert!(!fs::read_to_string(&p).unwrap().contains("colour"));
    }

    #[test]
    fn schema_1_section_fixture_loads() {
        let (_t, p) = file(SECTION_V1);
        let s = SectionFile::load(&p).unwrap();
        assert_eq!(s.name, "Lectures");
        assert_eq!(s.pages, ["2026-10-12-phasors", "2026-10-14-waves"]);
    }

    #[test]
    fn older_sections_keep_their_order_and_gain_automatic_colour() {
        for version in [1, 2] {
            let (_t, p) = file(&SECTION_V1.replacen(": 1", &format!(": {version}"), 1));
            let mut section = SectionFile::load(&p).unwrap();
            assert_eq!(section.schema, SCHEMA);
            assert_eq!(section.colour, None);
            section.colour = Some(4);
            section.save(&p).unwrap();
            assert_eq!(SectionFile::load(&p).unwrap(), section);
            assert_eq!(section.pages, ["2026-10-12-phasors", "2026-10-14-waves"]);
        }
    }

    #[test]
    fn schema_1_library_fixture_loads() {
        let (_t, p) = file(LIBRARY_V1);
        assert_eq!(
            LibraryFile::load(&p).unwrap().notebooks,
            ["inf230", "fys230"]
        );
    }

    #[test]
    fn schema_1_trash_fixture_loads() {
        let (_t, p) = file(TRASH_V1);
        let note = TrashNote::load(&p).unwrap();
        assert_eq!(note.kind, ItemKind::Page);
        assert_eq!(note.origin, "fys230/lectures/2026-10-12-phasors");
        assert_eq!(note.deleted_at, 1_793_000_000);
    }

    #[test]
    fn the_order_lists_may_be_missing() {
        let (_t, p) = file(r#"{"schema": 1, "name": "X"}"#);
        assert!(NotebookFile::load(&p).unwrap().sections.is_empty());
        let (_t, p) = file(r#"{"schema": 1}"#);
        assert!(LibraryFile::load(&p).unwrap().notebooks.is_empty());
    }

    #[test]
    fn files_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("notebook.json");
        let mut nb = NotebookFile::new("  FYS230 ").unwrap();
        nb.sections = vec!["a".into(), "b".into()];
        nb.save(&p).unwrap();
        assert_eq!(NotebookFile::load(&p).unwrap(), nb);
        assert_eq!(nb.name, "FYS230", "names are trimmed");
    }

    #[test]
    fn names_must_be_sensible() {
        assert!(clean_name("").is_err());
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(101)).is_err());
        assert_eq!(clean_name(&"x".repeat(100)).unwrap().len(), 100);
        assert_eq!(
            clean_name("Fysikk / Bølger: del 1").unwrap(),
            "Fysikk / Bølger: del 1"
        );
    }

    #[test]
    fn ids_in_lists_cannot_be_paths() {
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", ".hidden", "x\0y"] {
            assert!(!is_valid_id(bad), "{bad:?}");
        }
        assert!(is_valid_id("2026-10-12-phasors"));
        let (_t, p) = file(r#"{"schema": 1, "name": "X", "sections": ["../evil"]}"#);
        assert!(matches!(
            NotebookFile::load(&p),
            Err(StoreError::Invalid(_))
        ));
        let (_t, p) = file(r#"{"schema": 1, "name": "X", "pages": ["a/b"]}"#);
        assert!(SectionFile::load(&p).is_err());
        let (_t, p) = file(r#"{"schema": 1, "notebooks": [".."]}"#);
        assert!(LibraryFile::load(&p).is_err());
    }

    #[test]
    fn a_trash_origin_cannot_leave_the_library() {
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a//b", ".trash/x"] {
            let text = TRASH_V1.replace("fys230/lectures/2026-10-12-phasors", bad);
            let (_t, p) = file(&text);
            assert!(TrashNote::load(&p).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn newer_schema_is_refused() {
        let (_t, p) = file(r#"{"schema": 9, "name": "X"}"#);
        assert!(matches!(
            NotebookFile::load(&p),
            Err(StoreError::Newer { found: 9, .. })
        ));
    }

    #[test]
    fn an_empty_name_on_disk_is_an_error() {
        let (_t, p) = file(r#"{"schema": 1, "name": "  "}"#);
        assert!(SectionFile::load(&p).is_err());
    }
}
