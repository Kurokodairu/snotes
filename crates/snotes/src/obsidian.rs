//! Export to an Obsidian vault: one note per page at
//! `<vault>/SnoteS/<notebook>/<section>/<page title>.md`.
//!
//! A later export of the same page replaces the note it wrote before, found
//! by the `snotes_path` in its front matter, so renaming a page renames its
//! note instead of adding a second one. A file that SnoteS did not write (or
//! that belongs to another page) is never overwritten: the new note gets a
//! ` (2)` suffix instead.
//!
//! Blocking file I/O and PDF text extraction: the GUI runs it on a worker.

use crate::engine::pdf_text::slide_texts;
use crate::library::{Library, Notebook, PageEntry, Section};
use crate::markdown::{
    build_note, front_matter_value, is_date, safe_name, utc_date, NoteBody, NoteMeta, ID_FIELD,
    KEY_FIELD,
};
use crate::store::{write_bytes_atomic, PageBody, PageDir};
use crate::transcript::parse_transcript;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The folder inside the vault that holds everything SnoteS exports.
pub const VAULT_DIR: &str = "SnoteS";

/// A page and where its note goes.
#[derive(Debug, Clone)]
struct PageInfo {
    dir: PathBuf,
    meta: NoteMeta,
    /// Folder of the note, relative to `<vault>/SnoteS`.
    folder: PathBuf,
    /// The library the page is in, if it is in one.
    root: Option<PathBuf>,
}

/// How a notebook export went.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct NotebookReport {
    pub written: usize,
    /// One line per page that failed: its title and the error.
    pub failed: Vec<String>,
}

/// Export the page in `page_dir`. Returns the note's path.
pub fn export_page(page_dir: &Path, vault: &Path) -> Result<PathBuf, String> {
    check_vault(vault)?;
    let info = locate(page_dir)?;
    let mut index = VaultIndex::build(&vault.join(VAULT_DIR));
    write_note(&info, vault, &mut index)
}

/// Export every page of the notebook in `notebook_dir`, in the sidebar's order.
pub fn export_notebook(notebook_dir: &Path, vault: &Path) -> Result<NotebookReport, String> {
    check_vault(vault)?;
    let notebook_dir = absolute(notebook_dir);
    let (Some(root), Some(id)) = (notebook_dir.parent(), file_name(&notebook_dir)) else {
        return Err(format!("{} is not a notebook", notebook_dir.display()));
    };
    let snapshot = Library::new(root).scan();
    let notebook = snapshot
        .notebooks
        .iter()
        .find(|n| n.id == id)
        .ok_or_else(|| format!("{} is not a notebook", notebook_dir.display()))?;
    let mut index = VaultIndex::build(&vault.join(VAULT_DIR));
    let mut report = NotebookReport::default();
    for section in &notebook.sections {
        for entry in &section.pages {
            let info = library_page(root, notebook, section, entry);
            match write_note(&info, vault, &mut index) {
                Ok(_) => report.written += 1,
                Err(e) => report.failed.push(format!("{}: {e}", entry.title)),
            }
        }
    }
    Ok(report)
}

fn check_vault(vault: &Path) -> Result<(), String> {
    if vault.is_dir() {
        Ok(())
    } else {
        Err(format!(
            "the vault folder {} does not exist",
            vault.display()
        ))
    }
}

fn absolute(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name()?.to_str().map(str::to_string)
}

/// A page found in the library's scan.
fn library_page(
    root: &Path,
    notebook: &Notebook,
    section: &Section,
    entry: &PageEntry,
) -> PageInfo {
    PageInfo {
        dir: entry.path.clone(),
        meta: NoteMeta {
            title: entry.title.clone(),
            notebook: Some(notebook.name.clone()),
            section: Some(section.name.clone()),
            page_id: entry.id.clone(),
            key: format!("{}/{}/{}", notebook.id, section.id, entry.id),
            created: entry.date.clone(),
            updated: last_change(&entry.path),
        },
        folder: Path::new(&safe_name(&notebook.name)).join(safe_name(&section.name)),
        root: Some(root.to_path_buf()),
    }
}

/// Where a page folder sits: in a library (named notebook and section), or
/// anywhere else (then its note goes straight into `<vault>/SnoteS`).
fn locate(page_dir: &Path) -> Result<PageInfo, String> {
    let dir = absolute(page_dir);
    let page = PageDir::new(&dir).load_page().map_err(|e| e.to_string())?;
    let id = file_name(&dir).ok_or_else(|| format!("{} has no usable name", dir.display()))?;
    let section_dir = dir.parent();
    let notebook_dir = section_dir.and_then(Path::parent);
    if let (Some(s), Some(n), Some(root)) = (
        section_dir,
        notebook_dir,
        notebook_dir.and_then(Path::parent),
    ) {
        if s.join("section.json").is_file() && n.join("notebook.json").is_file() {
            let (nid, sid) = (file_name(n), file_name(s));
            let snapshot = Library::new(root).scan();
            let found = snapshot
                .notebooks
                .iter()
                .filter(|nb| Some(&nb.id) == nid.as_ref())
                .flat_map(|nb| nb.sections.iter().map(move |sec| (nb, sec)))
                .filter(|(_, sec)| Some(&sec.id) == sid.as_ref())
                .find_map(|(nb, sec)| {
                    let entry = sec.pages.iter().find(|p| p.id == id)?;
                    Some(library_page(root, nb, sec, entry))
                });
            if let Some(info) = found {
                return Ok(info);
            }
        }
    }
    let created = id.get(..10).filter(|d| is_date(d)).map(str::to_string);
    Ok(PageInfo {
        meta: NoteMeta {
            title: page
                .title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| id.clone()),
            notebook: None,
            section: None,
            page_id: id,
            key: dir.to_string_lossy().into_owned(),
            created,
            updated: last_change(&dir),
        },
        folder: PathBuf::new(),
        root: None,
        dir,
    })
}

/// The day the page's layout, ink or transcript last changed.
fn last_change(dir: &Path) -> Option<String> {
    let mut files = vec![dir.join("page.json"), dir.join("transcript.md")];
    if let Ok(ink) = fs::read_dir(dir.join("ink")) {
        files.extend(ink.flatten().map(|e| e.path()));
    }
    files
        .iter()
        .filter_map(|f| fs::metadata(f).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
        .map(utc_date)
}

/// The note's Markdown for the page as it is on disk.
fn note_text(info: &PageInfo) -> Result<String, String> {
    let store = PageDir::new(&info.dir);
    let page = store.load_page().map_err(|e| e.to_string())?;
    let boxes = crate::typed::read(&info.dir, &page.body);
    let body = match page.body {
        PageBody::Deck { deck, rows } => {
            // Without readable slide text the note still has the transcript.
            let texts = fs::read(info.dir.join(&deck.file))
                .ok()
                .and_then(|pdf| slide_texts(&pdf).ok())
                .unwrap_or_default();
            NoteBody::Deck(
                rows.iter()
                    .map(|r| {
                        let text = texts.get(r.slide as usize - 1).cloned();
                        (r.slide, text.unwrap_or_default())
                    })
                    .collect(),
            )
        }
        PageBody::Free { .. } => NoteBody::Free,
    };
    let transcript = match store.load_transcript().map_err(|e| e.to_string())? {
        Some(text) => match parse_transcript(&text) {
            Ok(blocks) => Some(blocks),
            Err(e) if e.contains("supports up to") => return Err(e),
            // A damaged transcript is regenerated later; export without it.
            Err(_) => None,
        },
        None => None,
    };
    let mut note = build_note(&info.meta, &body, transcript.as_deref());
    if !boxes.is_empty() {
        note.push_str("\n## Typed notes\n");
        let mut last = None;
        for t in boxes {
            if t.slide != last {
                if let Some(n) = t.slide {
                    note.push_str(&format!("\n### Slide {n}\n"));
                }
                last = t.slide;
            }
            note.push('\n');
            note.push_str(&t.content);
            note.push('\n');
        }
    }
    Ok(note)
}

/// A note SnoteS wrote, found in the vault.
#[derive(Debug, Clone)]
struct Found {
    path: PathBuf,
    key: String,
    id: Option<String>,
}

/// The notes under `<vault>/SnoteS`, read once per export.
struct VaultIndex {
    base: PathBuf,
    notes: Vec<Found>,
}

impl VaultIndex {
    fn build(base: &Path) -> Self {
        let mut notes = Vec::new();
        let mut todo = vec![base.to_path_buf()];
        while let Some(dir) = todo.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    todo.push(path);
                } else if kind.is_file() && path.extension().is_some_and(|e| e == "md") {
                    if let Some(found) = read_found(&path) {
                        notes.push(found);
                    }
                }
            }
        }
        notes.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            base: base.to_path_buf(),
            notes,
        }
    }

    /// The note this page got last time: the one with its key (preferring
    /// one in `folder`), else the note of a page with the same folder name
    /// that is no longer where its key says (the page was moved).
    fn earlier(&self, info: &PageInfo) -> Option<PathBuf> {
        let folder = self.base.join(&info.folder);
        let same: Vec<&Found> = self
            .notes
            .iter()
            .filter(|f| f.key == info.meta.key)
            .collect();
        if let Some(f) = same
            .iter()
            .find(|f| f.path.parent() == Some(folder.as_path()))
            .or_else(|| same.first())
        {
            return Some(f.path.clone());
        }
        let moved: Vec<&Found> = self
            .notes
            .iter()
            .filter(|f| f.id.as_deref() == Some(info.meta.page_id.as_str()))
            .filter(|f| {
                let old = Path::new(&f.key);
                let old = if old.is_absolute() {
                    old.to_path_buf()
                } else if let Some(root) = &info.root {
                    root.join(old)
                } else {
                    return false;
                };
                !old.join("page.json").is_file()
            })
            .collect();
        match moved[..] {
            [only] => Some(only.path.clone()),
            _ => None,
        }
    }

    fn forget(&mut self, path: &Path) {
        self.notes.retain(|f| f.path != path);
    }

    fn record(&mut self, path: &Path, meta: &NoteMeta) {
        self.forget(path);
        self.notes.push(Found {
            path: path.to_path_buf(),
            key: meta.key.clone(),
            id: Some(meta.page_id.clone()),
        });
    }
}

/// The key and page id of a note SnoteS wrote; `None` for other files.
fn read_found(path: &Path) -> Option<Found> {
    let text = fs::read_to_string(path).ok()?;
    Some(Found {
        key: front_matter_value(&text, KEY_FIELD)?,
        id: front_matter_value(&text, ID_FIELD),
        path: path.to_path_buf(),
    })
}

/// Write one page's note and remove the one it replaces. Returns its path.
fn write_note(info: &PageInfo, vault: &Path, index: &mut VaultIndex) -> Result<PathBuf, String> {
    let text = note_text(info)?;
    let base = vault.join(VAULT_DIR);
    let dir = base.join(&info.folder);
    let stem = safe_name(&info.meta.title);
    let earlier = index.earlier(info);
    let target = (1..)
        .map(|n| match n {
            1 => dir.join(format!("{stem}.md")),
            n => dir.join(format!("{stem} ({n}).md")),
        })
        .find(|p| {
            !p.exists()
                || earlier.as_deref() == Some(p.as_path())
                || read_found(p).is_some_and(|f| f.key == info.meta.key)
        })
        .expect("an unused name exists");
    let same = fs::read_to_string(&target).is_ok_and(|old| old == text);
    if !same {
        write_bytes_atomic(&target, text.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    }
    if let Some(old) = earlier.filter(|old| *old != target) {
        fs::remove_file(&old).map_err(|e| format!("cannot remove {}: {e}", old.display()))?;
        index.forget(&old);
        prune_empty(&old, &base);
    }
    index.record(&target, &info.meta);
    Ok(target)
}

/// Remove the folders that held `file` while they are empty, up to `base`.
fn prune_empty(file: &Path, base: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| d.starts_with(base) && *d != base) {
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::free::FreeSession;
    use crate::markdown::NO_TRANSCRIPT;
    use crate::session::Session;
    use crate::transcript::{format_transcript, BlockKey, TranscriptBlock};

    struct Lib {
        _tmp: tempfile::TempDir,
        lib: Library,
        vault: PathBuf,
        notebook: PathBuf,
        section: PathBuf,
    }

    fn library() -> Lib {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let notebook = lib.create_notebook("FYS230: Elektronikk").unwrap();
        let section = lib.create_section(&notebook, "Lectures").unwrap();
        let vault = tmp.path().join("vault");
        fs::create_dir(&vault).unwrap();
        Lib {
            _tmp: tmp,
            lib,
            vault,
            notebook,
            section,
        }
    }

    fn block(key: BlockKey, text: &str) -> TranscriptBlock {
        TranscriptBlock {
            key,
            hash: "ab".into(),
            bbox: (0.0, 0.0, 10.0, 10.0),
            text: text.into(),
        }
    }

    /// A PDF with real text: one page per entry.
    fn text_pdf(dir: &Path, pages: &[&str]) -> PathBuf {
        let path = dir.join("deck.pdf");
        let surface = cairo::PdfSurface::new(400.0, 300.0, &path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(18.0);
        for text in pages {
            cr.move_to(20.0, 40.0);
            cr.show_text(text).unwrap();
            cr.show_page().unwrap();
        }
        surface.finish();
        path
    }

    fn deck_page(l: &Lib, id: &str, title: &str, slides: &[&str]) -> PathBuf {
        let dir = l.section.join(id);
        let pdf = text_pdf(l.lib.root(), slides);
        Session::import(&pdf, &dir, Some(title.into())).unwrap();
        dir
    }

    fn free_page(l: &Lib, id: &str, title: &str) -> PathBuf {
        let dir = l.section.join(id);
        FreeSession::create(&dir, Some(title.into())).unwrap();
        dir
    }

    fn transcribe(dir: &Path, blocks: &[TranscriptBlock]) {
        PageDir::new(dir)
            .save_transcript(&format_transcript(None, blocks))
            .unwrap();
    }

    fn notes(vault: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = VaultIndex::build(&vault.join(VAULT_DIR))
            .notes
            .into_iter()
            .map(|f| f.path)
            .collect();
        found.sort();
        found
    }

    fn rename(dir: &Path, title: &str) {
        let store = PageDir::new(dir);
        let page = store.load_page().unwrap().with_title(Some(title.into()));
        store.save_page(&page).unwrap();
    }

    #[test]
    fn a_deck_page_becomes_a_note_with_slide_text_and_transcript() {
        let l = library();
        let dir = deck_page(
            &l,
            "2026-10-12-lecture-3",
            "Lecture 3: AC",
            &["Fasorer", "Tom"],
        );
        transcribe(&dir, &[block(BlockKey::Row(1), "Impedans $Z = R + jX$")]);
        let path = export_page(&dir, &l.vault).unwrap();
        assert_eq!(
            path,
            l.vault
                .join("SnoteS/FYS230- Elektronikk/Lectures/Lecture 3- AC.md")
        );
        let note = fs::read_to_string(&path).unwrap();
        assert!(note.starts_with("---\ntitle: \"Lecture 3: AC\"\nnotebook: \"FYS230: Elektronikk\"\nsection: \"Lectures\"\nsource: \"snotes\"\nsnotes_page: \"2026-10-12-lecture-3\"\n"));
        assert!(note.contains("created: 2026-10-12\n"));
        assert!(note.contains("updated: "));
        assert!(note.contains(&format!(
            "snotes_path: \"{}/lectures/2026-10-12-lecture-3\"",
            file_name(&l.notebook).unwrap()
        )));
        assert!(note
            .contains("## Slide 1\n\n> [!note]- Slide text\n> Fasorer\n\nImpedans $Z = R + jX$\n"));
        assert!(note.contains("## Slide 2\n\n> [!note]- Slide text\n> Tom\n"));
        assert!(!note.contains(NO_TRANSCRIPT));
    }

    #[test]
    fn a_free_page_without_transcript_is_exported_with_a_note_saying_so() {
        let l = library();
        let dir = free_page(&l, "2026-11-02-exercise", "Øving 4");
        let path = export_page(&dir, &l.vault).unwrap();
        let note = fs::read_to_string(path).unwrap();
        assert!(note.ends_with(&format!("{NO_TRANSCRIPT}\n")));
        transcribe(
            &dir,
            &[
                block(BlockKey::Free(1), "a) $x^2$"),
                block(BlockKey::Free(2), "b) 4"),
            ],
        );
        let note = fs::read_to_string(export_page(&dir, &l.vault).unwrap()).unwrap();
        assert!(note.ends_with("%%\n\na) $x^2$\n\nb) 4\n"));
        assert_eq!(notes(&l.vault).len(), 1);
    }

    #[test]
    fn exporting_again_after_a_rename_replaces_the_note() {
        let l = library();
        let dir = free_page(&l, "2026-11-02-exercise", "Exercise");
        let first = export_page(&dir, &l.vault).unwrap();
        assert_eq!(export_page(&dir, &l.vault).unwrap(), first, "stable");
        rename(&dir, "Øving 4 (vektorer)");
        let second = export_page(&dir, &l.vault).unwrap();
        assert_ne!(second, first);
        assert!(!first.exists());
        assert!(second.ends_with("Øving 4 (vektorer).md"));
        assert_eq!(notes(&l.vault), vec![second.clone()]);
        // Renaming the notebook moves the note and drops the empty folders.
        l.lib.rename_notebook(&l.notebook, "Fysikk").unwrap();
        let third = export_page(&dir, &l.vault).unwrap();
        assert!(third.starts_with(l.vault.join("SnoteS/Fysikk/Lectures")));
        assert_eq!(notes(&l.vault), vec![third]);
        assert!(!l.vault.join("SnoteS/FYS230- Elektronikk").exists());
    }

    #[test]
    fn other_files_and_pages_with_the_same_title_are_not_overwritten() {
        let l = library();
        let folder = l.vault.join("SnoteS/FYS230- Elektronikk/Lectures");
        fs::create_dir_all(&folder).unwrap();
        let mine = folder.join("Exercise.md");
        fs::write(&mine, "my own note\n").unwrap();
        let a = free_page(&l, "2026-11-02-a", "Exercise");
        let b = free_page(&l, "2026-11-03-b", "Exercise");
        let pa = export_page(&a, &l.vault).unwrap();
        let pb = export_page(&b, &l.vault).unwrap();
        assert_eq!(fs::read_to_string(&mine).unwrap(), "my own note\n");
        assert_eq!(pa, folder.join("Exercise (2).md"));
        assert_eq!(pb, folder.join("Exercise (3).md"));
        // Each page keeps its own file on the next export.
        assert_eq!(export_page(&b, &l.vault).unwrap(), pb);
        assert_eq!(export_page(&a, &l.vault).unwrap(), pa);
    }

    #[test]
    fn a_moved_page_takes_its_note_along() {
        let l = library();
        let dir = free_page(&l, "2026-11-02-exercise", "Exercise");
        let old = export_page(&dir, &l.vault).unwrap();
        let other = l.lib.create_section(&l.notebook, "Exercises").unwrap();
        let moved = l.lib.move_page(&dir, &other).unwrap();
        let new = export_page(&moved, &l.vault).unwrap();
        assert!(!old.exists());
        assert!(new.ends_with("Exercises/Exercise.md"));
        assert_eq!(notes(&l.vault), vec![new]);
    }

    #[test]
    fn a_notebook_exports_every_page() {
        let l = library();
        deck_page(&l, "2026-10-12-lecture", "Lecture", &["Intro"]);
        free_page(&l, "2026-10-13-exercise", "Exercise");
        let general = l.notebook.join("general");
        FreeSession::create(&general.join("2026-10-14-notes"), Some("Notes".into())).unwrap();
        let report = export_notebook(&l.notebook, &l.vault).unwrap();
        assert_eq!(report.written, 3);
        assert!(report.failed.is_empty());
        let base = l.vault.join("SnoteS/FYS230- Elektronikk");
        assert_eq!(
            notes(&l.vault),
            vec![
                base.join("General/Notes.md"),
                base.join("Lectures/Exercise.md"),
                base.join("Lectures/Lecture.md"),
            ]
        );
        // Again: nothing new.
        assert_eq!(export_notebook(&l.notebook, &l.vault).unwrap().written, 3);
        assert_eq!(notes(&l.vault).len(), 3);
    }

    #[test]
    fn a_page_outside_a_library_goes_into_the_snotes_folder() {
        let l = library();
        let dir = l.lib.root().parent().unwrap().join("loose/2026-09-01-x");
        FreeSession::create(&dir, None).unwrap();
        let path = export_page(&dir, &l.vault).unwrap();
        assert_eq!(path, l.vault.join("SnoteS/2026-09-01-x.md"));
        let note = fs::read_to_string(path).unwrap();
        assert!(!note.contains("notebook:"));
        assert!(note.contains("created: 2026-09-01\n"));
    }

    #[test]
    fn a_missing_vault_or_page_is_an_error() {
        let l = library();
        let dir = free_page(&l, "2026-11-02-exercise", "Exercise");
        assert!(export_page(&dir, &l.vault.join("nope")).is_err());
        assert!(export_page(&l.section.join("nope"), &l.vault).is_err());
        assert!(export_notebook(&l.section, &l.vault).is_err());
    }
}
