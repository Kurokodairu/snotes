//! The library on disk: notebooks, sections and pages as plain folders, with
//! display names and order in small JSON files. No GTK. Folders are never
//! renamed (ids are stable); the folders on disk are the truth for what exists
//! and the lists in the JSON files are only an order.
//! See `docs/superpowers/specs/2026-10-28-navigator-design.md`.

// The sidebar uses this next.
#![allow(dead_code)]

use crate::store::{
    clean_name, is_valid_id, ItemKind, LibraryFile, NotebookFile, PageBody, PageDir, SectionFile,
    TrashNote, NOTEBOOK_COLOURS, SCHEMA,
};
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};

const NOTEBOOK_JSON: &str = "notebook.json";
const SECTION_JSON: &str = "section.json";
const PAGE_JSON: &str = "page.json";
const LIBRARY_JSON: &str = "library.json";
const TRASH_DIR: &str = ".trash";
const STIGNORE: &str = ".stignore";
const STIGNORE_BODY: &str =
    "// written by SnoteS; edit freely, it is never overwritten\n.cache\n*.snotes-tmp\n";
const TRASH_ITEM: &str = "item";
const TRASH_NOTE: &str = "trash.json";
/// Where restored items go when their old place is gone.
const INBOX_ID: &str = "inbox";
const RESTORED_ID: &str = "restored";
/// Longest folder id made from a name.
const SLUG_MAX: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    Deck,
    Free,
    /// `page.json` could not be read.
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageEntry {
    pub id: String,
    pub title: String,
    /// `YYYY-MM-DD` from the folder id, if it starts with one.
    pub date: Option<String>,
    pub kind: PageKind,
    pub path: PathBuf,
    /// A file in this folder could not be read; it is still shown.
    pub damaged: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub colour: u8,
    pub pages: Vec<PageEntry>,
    pub damaged: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notebook {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    /// Index into the notebook palette: the user's choice, else one derived
    /// from the folder id.
    pub colour: u8,
    pub sections: Vec<Section>,
    pub damaged: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub notebooks: Vec<Notebook>,
}

/// A page whose title, section or notebook name matched a search.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub notebook: usize,
    pub section: usize,
    pub page: usize,
}

impl Snapshot {
    /// Pages whose title, section name or notebook name contains every word of
    /// `query`, ignoring case. An empty query matches nothing.
    pub fn search(&self, query: &str) -> Vec<Hit> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (n, nb) in self.notebooks.iter().enumerate() {
            for (s, sec) in nb.sections.iter().enumerate() {
                for (p, page) in sec.pages.iter().enumerate() {
                    let hay = format!("{} {} {}", nb.name, sec.name, page.title).to_lowercase();
                    if words.iter().all(|w| hay.contains(w)) {
                        hits.push(Hit {
                            notebook: n,
                            section: s,
                            page: p,
                        });
                    }
                }
            }
        }
        hits
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrashItem {
    /// Folder name inside `.trash`.
    pub id: String,
    pub name: String,
    pub kind: ItemKind,
    pub origin: String,
    pub deleted_at: u64,
}

#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
}

fn err(e: impl Display) -> String {
    e.to_string()
}

/// Lowercase ASCII folder id from a name: `æøå` become `ae o aa`, other
/// accents are dropped to their letter, everything else becomes `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        match c {
            'æ' => out.push_str("ae"),
            'ø' | 'ö' | 'ó' | 'ò' | 'ô' => out.push('o'),
            'å' | 'ä' | 'á' | 'à' | 'â' => {
                out.push_str(if c == 'å' { "aa" } else { "a" });
            }
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'í' | 'ì' | 'î' | 'ï' => out.push('i'),
            'ú' | 'ù' | 'û' | 'ü' => out.push('u'),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ => {
                if !out.ends_with('-') {
                    out.push('-');
                }
            }
        }
    }
    let trimmed: String = out.trim_matches('-').chars().take(SLUG_MAX).collect();
    let trimmed = trimmed.trim_matches('-');
    if trimmed.is_empty() {
        "untitled".into()
    } else {
        trimmed.into()
    }
}

/// The order after dragging `from` onto `to`: it takes the place of `to`, the
/// ones in between shift by one. `None` if either is not in the list.
pub fn move_id(mut ids: Vec<String>, from: &str, to: &str) -> Option<Vec<String>> {
    let (a, b) = (
        ids.iter().position(|i| i == from)?,
        ids.iter().position(|i| i == to)?,
    );
    let id = ids.remove(a);
    ids.insert(b, id);
    Some(ids)
}

/// `base`, or `base-2`, `base-3`... whichever is free in `parent`.
pub fn unique_id(parent: &Path, base: &str) -> String {
    if !parent.join(base).exists() {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !parent.join(id).exists())
        .expect("an unused number exists")
}

/// Folders in `dir` that are visible (no leading dot), as (id, path), by name.
fn list_dirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(id, _)| !id.starts_with('.'))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The listed ids that exist, in the listed order, then the rest by name.
fn in_order(mut found: Vec<(String, PathBuf)>, order: &[String]) -> Vec<(String, PathBuf)> {
    // Stable sort keeps the original alphabetical order for unlisted ids.
    // Avoid searching and shifting the entire vector for every listed page.
    if !order.is_empty() {
        let mut positions = std::collections::HashMap::with_capacity(order.len());
        for (index, id) in order.iter().enumerate() {
            positions.entry(id).or_insert(index);
        }
        found.sort_by_key(|(id, _)| positions.get(id).copied().unwrap_or(usize::MAX));
    }
    found
}

/// `YYYY-MM-DD` at the start of a page id.
fn date_prefix(id: &str) -> Option<&str> {
    let b = id.as_bytes();
    let shape = b.len() >= 10
        && b[..10].iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
        && (b.len() == 10 || b[10] == b'-');
    shape.then(|| &id[..10])
}

/// `2026-10-14` as "14 Oct", with the year unless it is `this_year`. Anything
/// that is not such a date comes back unchanged.
pub fn short_date(date: &str, this_year: i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = date.splitn(3, '-').map(str::parse::<u32>);
    let (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return date.to_string();
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return date.to_string();
    }
    let name = MONTHS[month as usize - 1];
    if i64::from(year) == i64::from(this_year) {
        format!("{day} {name}")
    } else {
        format!("{day} {name} {year}")
    }
}

/// The folder id of a page without its date, as a stand-in title.
fn title_from_id(id: &str) -> String {
    let rest = date_prefix(id).map_or(id, |d| id[d.len()..].trim_start_matches('-'));
    if rest.is_empty() {
        id.to_string()
    } else {
        rest.to_string()
    }
}

fn capitalise(id: &str) -> String {
    let mut chars = id.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn rename_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::rename(from, to)
        .map_err(|e| format!("cannot move {} to {}: {e}", from.display(), to.display()))
}

impl Library {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn trash_dir(&self) -> PathBuf {
        self.root.join(TRASH_DIR)
    }

    // ---- reading ----------------------------------------------------------

    /// Everything on disk, in display order. Never fails: damaged folders are
    /// returned with `damaged` set, under their folder id.
    pub fn scan(&self) -> Snapshot {
        let order = LibraryFile::load(&self.root.join(LIBRARY_JSON))
            .map(|f| f.notebooks)
            .unwrap_or_default();
        let found: Vec<_> = list_dirs(&self.root)
            .into_iter()
            .filter(|(_, p)| p.join(NOTEBOOK_JSON).is_file())
            .collect();
        Snapshot {
            notebooks: in_order(found, &order)
                .into_iter()
                .map(|(id, path)| scan_notebook(id, path))
                .collect(),
        }
    }

    /// Deleted items, newest first.
    pub fn list_trash(&self) -> Vec<TrashItem> {
        let Ok(entries) = fs::read_dir(self.trash_dir()) else {
            return Vec::new();
        };
        let mut items: Vec<TrashItem> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let id = e.file_name().to_str()?.to_string();
                let note = TrashNote::load(&e.path().join(TRASH_NOTE)).ok()?;
                Some(TrashItem {
                    id,
                    name: note.name,
                    kind: note.kind,
                    origin: note.origin,
                    deleted_at: note.deleted_at,
                })
            })
            .collect();
        items.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then(a.id.cmp(&b.id)));
        items
    }

    // ---- Syncthing ---------------------------------------------------------

    /// Keep derived and half-written files out of sync: `.cache` can be
    /// rebuilt and `*.snotes-tmp` are mid-save. An existing `.stignore` is
    /// left alone. Returns whether the file was written.
    pub fn ensure_stignore(&self) -> Result<bool, String> {
        let path = self.root.join(STIGNORE);
        if path.exists() {
            return Ok(false);
        }
        fs::create_dir_all(&self.root).map_err(err)?;
        fs::write(&path, STIGNORE_BODY).map_err(err)?;
        Ok(true)
    }

    /// The same walk that finds Syncthing conflicts also visits the folders
    /// that need monitoring. Include empty folders in case their metadata
    /// arrives separately. Generated caches and symbolic links are skipped.
    pub fn sync_paths(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        fn walk(dir: &Path, conflicts: &mut Vec<PathBuf>, dirs: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            dirs.push(dir.to_owned());
            for entry in entries.filter_map(Result::ok) {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if kind.is_dir() {
                    if name == TRASH_DIR {
                        dirs.push(entry.path());
                    } else if !name.starts_with('.') {
                        walk(&entry.path(), conflicts, dirs);
                    }
                } else if kind.is_file() && name.contains(".sync-conflict-") {
                    conflicts.push(entry.path());
                }
            }
        }
        let (mut conflicts, mut dirs) = (Vec::new(), Vec::new());
        walk(&self.root, &mut conflicts, &mut dirs);
        conflicts.sort();
        (conflicts, dirs)
    }

    pub fn find_conflicts(&self) -> Vec<PathBuf> {
        self.sync_paths().0
    }

    // ---- adopting existing folders ---------------------------------------

    /// Give folders made before the navigator existed their `notebook.json`
    /// and `section.json`. Only folders that hold pages are adopted, and
    /// nothing is moved. Returns how many files were written.
    pub fn ensure_metadata(&self) -> Result<usize, String> {
        let mut written = 0;
        for (nb_id, nb) in list_dirs(&self.root) {
            let sections: Vec<(String, PathBuf)> = list_dirs(&nb)
                .into_iter()
                .filter(|(_, s)| {
                    list_dirs(s)
                        .iter()
                        .any(|(_, p)| p.join(PAGE_JSON).is_file())
                })
                .collect();
            if sections.is_empty() {
                continue;
            }
            for (id, path) in &sections {
                if !path.join(SECTION_JSON).is_file() {
                    SectionFile::new(&capitalise(id))
                        .and_then(|f| f.save(&path.join(SECTION_JSON)))
                        .map_err(err)?;
                    written += 1;
                }
            }
            if !nb.join(NOTEBOOK_JSON).is_file() {
                let mut file = NotebookFile::new(&capitalise(&nb_id)).map_err(err)?;
                file.sections = sections.iter().map(|(id, _)| id.clone()).collect();
                file.save(&nb.join(NOTEBOOK_JSON)).map_err(err)?;
                written += 1;
            }
        }
        Ok(written)
    }

    // ---- creating ---------------------------------------------------------

    /// A new notebook with an empty "General" section. Returns its folder.
    pub fn create_notebook(&self, name: &str) -> Result<PathBuf, String> {
        let name = clean_name(name).map_err(err)?;
        fs::create_dir_all(&self.root).map_err(err)?;
        let id = unique_id(&self.root, &slug(&name));
        let path = self.root.join(&id);
        fs::create_dir(&path).map_err(err)?;
        NotebookFile::new(&name)
            .and_then(|f| f.save(&path.join(NOTEBOOK_JSON)))
            .map_err(err)?;
        self.create_section(&path, "General")?;
        // New notebooks go last in the user's order.
        let mut order = self
            .scan()
            .notebooks
            .into_iter()
            .map(|n| n.id)
            .collect::<Vec<_>>();
        order.retain(|n| *n != id);
        order.push(id);
        self.reorder_notebooks(&order)?;
        Ok(path)
    }

    /// A new empty section in `notebook`. Returns its folder.
    pub fn create_section(&self, notebook: &Path, name: &str) -> Result<PathBuf, String> {
        self.check_notebook(notebook)?;
        let name = clean_name(name).map_err(err)?;
        let id = unique_id(notebook, &slug(&name));
        let path = notebook.join(&id);
        fs::create_dir(&path).map_err(err)?;
        SectionFile::new(&name)
            .and_then(|f| f.save(&path.join(SECTION_JSON)))
            .map_err(err)?;
        // New sections go last in the user's order.
        let mut order: Vec<String> = scan_notebook(file_name(notebook)?, notebook.to_path_buf())
            .sections
            .into_iter()
            .map(|s| s.id)
            .collect();
        order.retain(|s| *s != id);
        order.push(id);
        self.reorder_sections(notebook, &order)?;
        Ok(path)
    }

    /// The folder a new page should be created in (nothing is written): the
    /// id is `<today>-<slug of name>`, made unique within the section.
    pub fn new_page_dir(&self, section: &Path, name: &str, today: &str) -> Result<PathBuf, String> {
        self.check_section(section)?;
        let base = format!("{today}-{}", slug(name));
        Ok(section.join(unique_id(section, &base)))
    }

    // ---- renaming ---------------------------------------------------------

    pub fn rename_notebook(&self, notebook: &Path, name: &str) -> Result<(), String> {
        self.check_notebook(notebook)?;
        let path = notebook.join(NOTEBOOK_JSON);
        let mut file = NotebookFile::load(&path).map_err(err)?;
        file.name = clean_name(name).map_err(err)?;
        file.save(&path).map_err(err)
    }

    /// Choose a notebook's colour (an index into the palette), or `None` to
    /// go back to the automatic one.
    pub fn set_notebook_colour(&self, notebook: &Path, colour: Option<u8>) -> Result<(), String> {
        self.check_notebook(notebook)?;
        if colour.is_some_and(|c| c >= NOTEBOOK_COLOURS) {
            return Err(format!("there is no colour {}", colour.unwrap_or(0)));
        }
        let path = notebook.join(NOTEBOOK_JSON);
        let mut file = NotebookFile::load(&path).map_err(err)?;
        file.colour = colour;
        file.save(&path).map_err(err)
    }

    pub fn set_section_colour(&self, section: &Path, colour: Option<u8>) -> Result<(), String> {
        self.check_section(section)?;
        if let Some(c) = colour.filter(|&c| c >= NOTEBOOK_COLOURS) {
            return Err(format!("there is no colour {c}"));
        }
        let path = section.join(SECTION_JSON);
        let mut file = SectionFile::load(&path).map_err(err)?;
        file.colour = colour;
        file.save(&path).map_err(err)
    }

    pub fn rename_section(&self, section: &Path, name: &str) -> Result<(), String> {
        self.check_section(section)?;
        let path = section.join(SECTION_JSON);
        let mut file = SectionFile::load(&path).map_err(err)?;
        file.name = clean_name(name).map_err(err)?;
        file.save(&path).map_err(err)
    }

    /// Set a page's title. Only `page.json` changes, never the folder name.
    pub fn rename_page(&self, page: &Path, title: &str) -> Result<(), String> {
        self.check_page(page)?;
        let dir = PageDir::new(page);
        let mut file = dir.load_page().map_err(err)?;
        file.title = Some(clean_name(title).map_err(err)?);
        dir.save_page(&file).map_err(err)
    }

    // ---- moving -----------------------------------------------------------

    /// Move a page folder into another section. One atomic rename inside the
    /// library. Returns the page's new folder.
    pub fn move_page(&self, page: &Path, to_section: &Path) -> Result<PathBuf, String> {
        self.check_page(page)?;
        self.check_section(to_section)?;
        let id = file_name(page)?;
        let from_section = page.parent().ok_or("the page has no section")?;
        if from_section == to_section {
            return Ok(page.to_path_buf());
        }
        let new_id = unique_id(to_section, &id);
        let target = to_section.join(&new_id);
        rename_dir(page, &target)?;
        remove_from_list(&from_section.join(SECTION_JSON), &id);
        Ok(target)
    }

    // ---- deleting ---------------------------------------------------------

    /// Move a notebook, section or page into `.trash` with a note of where it
    /// was. Nothing is erased. `now` is seconds since the Unix epoch.
    pub fn delete(&self, path: &Path, now: u64) -> Result<TrashItem, String> {
        let (kind, name) = self.describe(path)?;
        let id = file_name(path)?;
        let origin = path
            .strip_prefix(&self.root)
            .map_err(|_| "that folder is not in the library")?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let trash_id = unique_id(&self.trash_dir(), &format!("{now}-{id}"));
        let slot = self.trash_dir().join(&trash_id);
        fs::create_dir_all(&slot).map_err(err)?;
        let note = TrashNote {
            schema: SCHEMA,
            name: name.clone(),
            kind,
            origin: origin.clone(),
            deleted_at: now,
        };
        note.save(&slot.join(TRASH_NOTE)).map_err(err)?;
        if let Err(e) = rename_dir(path, &slot.join(TRASH_ITEM)) {
            let _ = fs::remove_dir_all(&slot);
            return Err(e);
        }
        if let Some(parent) = path.parent() {
            match kind {
                ItemKind::Page => remove_from_list(&parent.join(SECTION_JSON), &id),
                ItemKind::Section => remove_from_list(&parent.join(NOTEBOOK_JSON), &id),
                ItemKind::Notebook => {}
            }
        }
        Ok(TrashItem {
            id: trash_id,
            name,
            kind,
            origin,
            deleted_at: now,
        })
    }

    /// Put a deleted item back where it was, or into the Inbox if that place
    /// is gone. Returns the restored folder.
    pub fn restore(&self, trash_id: &str) -> Result<PathBuf, String> {
        if !is_valid_id(trash_id) {
            return Err("not a trash entry".into());
        }
        let slot = self.trash_dir().join(trash_id);
        let note = TrashNote::load(&slot.join(TRASH_NOTE)).map_err(err)?;
        let item = slot.join(TRASH_ITEM);
        if !item.is_dir() {
            return Err("the deleted folder is missing from the trash".into());
        }
        let origin = self.root.join(note.origin.split('/').collect::<PathBuf>());
        let id = note.origin.rsplit('/').next().unwrap_or("restored");
        let home = origin
            .parent()
            .filter(|parent| match note.kind {
                ItemKind::Page => parent.join(SECTION_JSON).is_file(),
                ItemKind::Section => parent.join(NOTEBOOK_JSON).is_file(),
                ItemKind::Notebook => *parent == self.root,
            })
            .map(Path::to_path_buf);
        let parent = match home {
            Some(p) => p,
            None => self.inbox_for(note.kind)?,
        };
        fs::create_dir_all(&parent).map_err(err)?;
        let target = parent.join(unique_id(&parent, id));
        rename_dir(&item, &target)?;
        let _ = fs::remove_dir_all(&slot);
        Ok(target)
    }

    /// Where an item whose place is gone is restored to.
    fn inbox_for(&self, kind: ItemKind) -> Result<PathBuf, String> {
        if kind == ItemKind::Notebook {
            return Ok(self.root.clone());
        }
        let inbox = self.root.join(INBOX_ID);
        if !inbox.join(NOTEBOOK_JSON).is_file() {
            fs::create_dir_all(&inbox).map_err(err)?;
            NotebookFile::new("Inbox")
                .and_then(|f| f.save(&inbox.join(NOTEBOOK_JSON)))
                .map_err(err)?;
        }
        if kind == ItemKind::Section {
            return Ok(inbox);
        }
        let restored = inbox.join(RESTORED_ID);
        if !restored.join(SECTION_JSON).is_file() {
            fs::create_dir_all(&restored).map_err(err)?;
            SectionFile::new("Restored")
                .and_then(|f| f.save(&restored.join(SECTION_JSON)))
                .map_err(err)?;
        }
        Ok(restored)
    }

    // ---- reordering -------------------------------------------------------

    pub fn reorder_notebooks(&self, ids: &[String]) -> Result<(), String> {
        let existing = self.existing_ids(&self.root, NOTEBOOK_JSON, ids);
        LibraryFile {
            schema: SCHEMA,
            notebooks: existing,
        }
        .save(&self.root.join(LIBRARY_JSON))
        .map_err(err)
    }

    pub fn reorder_sections(&self, notebook: &Path, ids: &[String]) -> Result<(), String> {
        self.check_notebook(notebook)?;
        let path = notebook.join(NOTEBOOK_JSON);
        let mut file = NotebookFile::load(&path).map_err(err)?;
        file.sections = self.existing_ids(notebook, SECTION_JSON, ids);
        file.save(&path).map_err(err)
    }

    pub fn reorder_pages(&self, section: &Path, ids: &[String]) -> Result<(), String> {
        self.check_section(section)?;
        let path = section.join(SECTION_JSON);
        let mut file = SectionFile::load(&path).map_err(err)?;
        file.pages = self.existing_ids(section, PAGE_JSON, ids);
        file.save(&path).map_err(err)
    }

    /// The valid ids from `ids` that are folders in `dir` holding `marker`.
    fn existing_ids(&self, dir: &Path, marker: &str, ids: &[String]) -> Vec<String> {
        let mut seen = Vec::new();
        for id in ids {
            if is_valid_id(id) && dir.join(id).join(marker).is_file() && !seen.contains(id) {
                seen.push(id.clone());
            }
        }
        seen
    }

    // ---- checks -----------------------------------------------------------

    /// `path` is a folder directly or deeply inside the library, never the
    /// library itself or the trash.
    fn inside(&self, path: &Path) -> Result<(), String> {
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| format!("{} is not in the library", path.display()))?;
        let mut parts = rel.components();
        match parts.next() {
            None => Err("that is the library itself".into()),
            Some(first) if first.as_os_str() == TRASH_DIR => Err("that is in the trash".into()),
            Some(_) => {
                if rel
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    Err("path leaves the library".into())
                } else {
                    Ok(())
                }
            }
        }
    }

    fn check_notebook(&self, path: &Path) -> Result<(), String> {
        self.inside(path)?;
        if path.join(NOTEBOOK_JSON).is_file() {
            Ok(())
        } else {
            Err(format!("{} is not a notebook", path.display()))
        }
    }

    fn check_section(&self, path: &Path) -> Result<(), String> {
        self.inside(path)?;
        if path.join(SECTION_JSON).is_file() {
            Ok(())
        } else {
            Err(format!("{} is not a section", path.display()))
        }
    }

    fn check_page(&self, path: &Path) -> Result<(), String> {
        self.inside(path)?;
        if path.join(PAGE_JSON).is_file() {
            Ok(())
        } else {
            Err(format!("{} is not a page", path.display()))
        }
    }

    /// What kind of item a folder is, and its display name.
    fn describe(&self, path: &Path) -> Result<(ItemKind, String), String> {
        self.inside(path)?;
        let id = file_name(path)?;
        if path.join(NOTEBOOK_JSON).is_file() {
            let name = NotebookFile::load(&path.join(NOTEBOOK_JSON)).map_or(id, |f| f.name);
            Ok((ItemKind::Notebook, name))
        } else if path.join(SECTION_JSON).is_file() {
            let name = SectionFile::load(&path.join(SECTION_JSON)).map_or(id, |f| f.name);
            Ok((ItemKind::Section, name))
        } else if path.join(PAGE_JSON).is_file() {
            let name = PageDir::new(path)
                .load_page()
                .ok()
                .and_then(|p| p.title)
                .unwrap_or_else(|| title_from_id(&id));
            Ok((ItemKind::Page, name))
        } else {
            Err(format!(
                "{} is not a notebook, section or page",
                path.display()
            ))
        }
    }
}

fn file_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .ok_or_else(|| format!("{} has no usable name", path.display()))
}

/// Best effort: drop `id` from the order list of a notebook or section file.
fn remove_from_list(file: &Path, id: &str) {
    if file.file_name().is_some_and(|n| n == SECTION_JSON) {
        if let Ok(mut f) = SectionFile::load(file) {
            if f.pages.iter().any(|p| p == id) {
                f.pages.retain(|p| p != id);
                let _ = f.save(file);
            }
        }
    } else if let Ok(mut f) = NotebookFile::load(file) {
        if f.sections.iter().any(|s| s == id) {
            f.sections.retain(|s| s != id);
            let _ = f.save(file);
        }
    }
}

/// The palette colour a notebook gets when the user has not chosen one: the
/// same for the same folder id.
pub fn auto_colour(id: &str) -> u8 {
    let hash = id
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    (hash % u32::from(NOTEBOOK_COLOURS)) as u8
}

fn scan_notebook(id: String, path: PathBuf) -> Notebook {
    let (name, order, chosen, damaged) = match NotebookFile::load(&path.join(NOTEBOOK_JSON)) {
        Ok(f) => (f.name, f.sections, f.colour, false),
        Err(_) => (id.clone(), Vec::new(), None, true),
    };
    let colour = chosen
        .filter(|c| *c < NOTEBOOK_COLOURS)
        .unwrap_or_else(|| auto_colour(&id));
    let found: Vec<_> = list_dirs(&path)
        .into_iter()
        .filter(|(_, p)| p.join(SECTION_JSON).is_file())
        .collect();
    Notebook {
        sections: in_order(found, &order)
            .into_iter()
            .map(|(id, path)| scan_section(id, path))
            .collect(),
        id,
        name,
        path,
        colour,
        damaged,
    }
}

fn scan_section(id: String, path: PathBuf) -> Section {
    let (name, order, chosen, damaged) = match SectionFile::load(&path.join(SECTION_JSON)) {
        Ok(f) => (f.name, f.pages, f.colour, false),
        Err(_) => (id.clone(), Vec::new(), None, true),
    };
    let found: Vec<_> = list_dirs(&path)
        .into_iter()
        .filter(|(_, p)| p.join(PAGE_JSON).is_file())
        .collect();
    Section {
        colour: chosen
            .filter(|c| *c < NOTEBOOK_COLOURS)
            .unwrap_or_else(|| auto_colour(&id)),
        pages: in_order(found, &order)
            .into_iter()
            .map(|(id, path)| scan_page(id, path))
            .collect(),
        id,
        name,
        path,
        damaged,
    }
}

fn scan_page(id: String, path: PathBuf) -> PageEntry {
    let date = date_prefix(&id).map(str::to_string);
    let (title, kind, damaged) = match PageDir::new(&path).load_page() {
        Ok(file) => (
            file.title.unwrap_or_else(|| title_from_id(&id)),
            match file.body {
                PageBody::Deck { .. } => PageKind::Deck,
                PageBody::Free { .. } => PageKind::Free,
            },
            false,
        ),
        Err(_) => (title_from_id(&id), PageKind::Unknown, true),
    };
    PageEntry {
        id,
        title,
        date,
        kind,
        path,
        damaged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::PageFile;

    struct Lib {
        _tmp: tempfile::TempDir,
        lib: Library,
    }

    fn lib() -> Lib {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("SnoteS"));
        fs::create_dir_all(lib.root()).unwrap();
        Lib { _tmp: tmp, lib }
    }

    #[test]
    fn search_matches_all_words_in_any_name_ignoring_case() {
        let l = lib();
        let nb = l.lib.create_notebook("Physics").unwrap();
        let sec = l.lib.create_section(&nb, "Waves").unwrap();
        for (name, date) in [("Standing Waves", "2026-10-29"), ("Optics", "2026-10-30")] {
            let dir = l.lib.new_page_dir(&sec, name, date).unwrap();
            page(&dir, Some(name));
        }
        let snap = l.lib.scan();
        assert!(snap.search("").is_empty());
        assert!(snap.search("   ").is_empty());
        assert_eq!(snap.search("standing").len(), 1);
        assert_eq!(snap.search("PHYSICS waves").len(), 2, "section name counts");
        assert_eq!(snap.search("physics optics").len(), 1);
        assert!(snap.search("chemistry").is_empty());
    }

    #[test]
    fn stignore_is_written_once_and_never_overwritten() {
        let l = lib();
        assert!(l.lib.ensure_stignore().unwrap());
        let path = l.lib.root().join(".stignore");
        assert!(fs::read_to_string(&path).unwrap().contains(".cache"));
        fs::write(&path, "mine\n").unwrap();
        assert!(!l.lib.ensure_stignore().unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine\n");
    }

    #[test]
    fn conflicts_are_found_below_notebooks_but_not_in_trash() {
        let l = lib();
        let root = l.lib.root();
        fs::create_dir_all(root.join("A/S/p1")).unwrap();
        fs::create_dir_all(root.join(".trash/x")).unwrap();
        fs::write(
            root.join("A/S/p1/ink.sync-conflict-20261029-101500-ABC.json"),
            "",
        )
        .unwrap();
        fs::write(root.join("A/S/p1/ink.json"), "").unwrap();
        fs::write(root.join(".trash/x/ink.sync-conflict-1-2-3.json"), "").unwrap();
        let found = l.lib.find_conflicts();
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("A/S/p1/ink.sync-conflict-20261029-101500-ABC.json"));
    }

    /// A free page (the cheapest kind to make) with an optional title.
    fn page(dir: &Path, title: Option<&str>) {
        PageDir::new(dir)
            .save_page(&PageFile::new_free().with_title(title.map(str::to_string)))
            .unwrap();
    }

    fn names(v: &[(String, PathBuf)]) -> Vec<&str> {
        v.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn page_ids(snapshot: &Snapshot, nb: usize, sec: usize) -> Vec<&str> {
        snapshot.notebooks[nb].sections[sec]
            .pages
            .iter()
            .map(|p| p.id.as_str())
            .collect()
    }

    /// One notebook "FYS230" with sections Lectures and Exercises.
    fn sample(l: &Lib) -> (PathBuf, PathBuf, PathBuf) {
        let nb = l.lib.create_notebook("FYS230").unwrap();
        let lectures = l.lib.create_section(&nb, "Lectures").unwrap();
        let exercises = l.lib.create_section(&nb, "Exercises").unwrap();
        (nb, lectures, exercises)
    }

    // ---- names ------------------------------------------------------------

    #[test]
    fn slugs_are_plain_lowercase_ascii() {
        assert_eq!(slug("FYS230"), "fys230");
        assert_eq!(slug("Bølger og Fasorer"), "bolger-og-fasorer");
        assert_eq!(slug("Måling"), "maaling");
        assert_eq!(slug("Æsel"), "aesel");
        assert_eq!(slug("Exercise #3 / part 2"), "exercise-3-part-2");
        assert_eq!(slug("  --  "), "untitled");
        assert_eq!(slug(""), "untitled");
        assert_eq!(slug("日本語"), "untitled");
        assert!(slug(&"a".repeat(200)).len() <= SLUG_MAX);
        assert!(!slug("../../etc").contains('/'));
    }

    #[test]
    fn clashing_ids_get_a_number() {
        let l = lib();
        assert_eq!(unique_id(l.lib.root(), "a"), "a");
        fs::create_dir(l.lib.root().join("a")).unwrap();
        assert_eq!(unique_id(l.lib.root(), "a"), "a-2");
        fs::create_dir(l.lib.root().join("a-2")).unwrap();
        assert_eq!(unique_id(l.lib.root(), "a"), "a-3");
    }

    #[test]
    fn dates_and_stand_in_titles_come_from_the_folder_id() {
        assert_eq!(date_prefix("2026-10-12-phasors"), Some("2026-10-12"));
        assert_eq!(date_prefix("2026-10-12"), Some("2026-10-12"));
        assert_eq!(date_prefix("phasors"), None);
        assert_eq!(date_prefix("2026-1-12-x"), None);
        assert_eq!(date_prefix("2026-10-12x"), None);
        assert_eq!(title_from_id("2026-10-12-phasors"), "phasors");
        assert_eq!(title_from_id("2026-10-12"), "2026-10-12");
        assert_eq!(title_from_id("notes"), "notes");
    }

    // ---- scanning ---------------------------------------------------------

    #[test]
    fn an_empty_library_scans_to_nothing() {
        assert!(lib().lib.scan().notebooks.is_empty());
        assert!(Library::new("/nonexistent/snotes")
            .scan()
            .notebooks
            .is_empty());
    }

    #[test]
    fn listed_folders_come_first_in_the_listed_order_then_the_rest_by_name() {
        let found = |ids: &[&str]| -> Vec<(String, PathBuf)> {
            ids.iter()
                .map(|i| (i.to_string(), PathBuf::from(i)))
                .collect()
        };
        let order = ["c".to_string(), "a".to_string()];
        let out = in_order(found(&["a", "b", "c", "d"]), &order);
        assert_eq!(names(&out), ["c", "a", "b", "d"]);
        // Entries without a folder are ignored; duplicates are not repeated.
        let order = ["gone".to_string(), "b".to_string(), "b".to_string()];
        assert_eq!(names(&in_order(found(&["a", "b"]), &order)), ["b", "a"]);
    }

    #[test]
    fn scan_returns_notebooks_sections_and_pages_in_order() {
        let l = lib();
        let (nb, lectures, exercises) = sample(&l);
        page(&lectures.join("2026-10-14-waves"), Some("Waves"));
        page(&lectures.join("2026-10-12-phasors"), None);
        page(&exercises.join("2026-10-15-set-1"), Some("Set 1"));
        let snap = l.lib.scan();
        assert_eq!(snap.notebooks.len(), 1);
        let n = &snap.notebooks[0];
        assert_eq!((n.id.as_str(), n.name.as_str()), ("fys230", "FYS230"));
        assert_eq!(n.path, nb);
        let ids: Vec<&str> = n.sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["general", "lectures", "exercises"]);
        // Pages not listed anywhere sort by id, which starts with the date.
        let lec = &n.sections[1];
        assert_eq!(
            page_ids(&snap, 0, 1),
            ["2026-10-12-phasors", "2026-10-14-waves"]
        );
        assert_eq!(
            lec.pages[0].title, "phasors",
            "untitled: id without the date"
        );
        assert_eq!(lec.pages[1].title, "Waves");
        assert_eq!(lec.pages[0].date.as_deref(), Some("2026-10-12"));
        assert_eq!(lec.pages[0].kind, PageKind::Free);
        assert!(!lec.pages[0].damaged && !lec.damaged && !n.damaged);
    }

    #[test]
    fn a_saved_order_wins_over_the_default() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        page(&lectures.join("2026-10-13-b"), None);
        page(&lectures.join("2026-10-14-c"), None);
        l.lib
            .reorder_pages(&lectures, &["2026-10-14-c".into(), "2026-10-12-a".into()])
            .unwrap();
        // c, a as saved; b was not listed so it goes last.
        assert_eq!(
            page_ids(&l.lib.scan(), 0, 1),
            ["2026-10-14-c", "2026-10-12-a", "2026-10-13-b"]
        );
    }

    #[test]
    fn pages_that_arrive_after_a_reorder_appear_at_the_end() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        page(&lectures.join("2026-10-13-b"), None);
        l.lib
            .reorder_pages(&lectures, &["2026-10-13-b".into(), "2026-10-12-a".into()])
            .unwrap();
        // Another machine adds a page; the list does not know it.
        page(&lectures.join("2026-10-14-c"), None);
        assert_eq!(
            page_ids(&l.lib.scan(), 0, 1),
            ["2026-10-13-b", "2026-10-12-a", "2026-10-14-c"]
        );
    }

    #[test]
    fn hidden_and_unrelated_folders_are_ignored() {
        let l = lib();
        sample(&l);
        fs::create_dir_all(l.lib.root().join(".cache/x")).unwrap();
        fs::create_dir_all(l.lib.root().join("random-folder/inner")).unwrap();
        fs::write(l.lib.root().join("notes.txt"), "x").unwrap();
        let snap = l.lib.scan();
        assert_eq!(snap.notebooks.len(), 1);
        // A folder without page.json inside a section is not a page.
        let sec = &snap.notebooks[0].path.join("lectures");
        fs::create_dir_all(sec.join("not-a-page")).unwrap();
        assert!(l.lib.scan().notebooks[0].sections[1].pages.is_empty());
    }

    #[test]
    fn damaged_files_still_show_their_folder() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-good"), Some("Good"));
        fs::create_dir_all(lectures.join("2026-10-13-bad")).unwrap();
        fs::write(lectures.join("2026-10-13-bad/page.json"), "{ not json").unwrap();
        fs::write(lectures.join("section.json"), "garbage").unwrap();
        fs::write(nb.join("notebook.json"), "{").unwrap();

        let snap = l.lib.scan();
        let n = &snap.notebooks[0];
        assert!(n.damaged);
        assert_eq!(n.name, "fys230", "falls back to the folder id");
        let lec = n.sections.iter().find(|s| s.id == "lectures").unwrap();
        assert!(lec.damaged);
        assert_eq!(lec.pages.len(), 2, "no lecture is hidden");
        let bad = lec.pages.iter().find(|p| p.id == "2026-10-13-bad").unwrap();
        assert!(bad.damaged);
        assert_eq!((bad.kind, bad.title.as_str()), (PageKind::Unknown, "bad"));
        assert!(
            !lec.pages
                .iter()
                .find(|p| p.id == "2026-10-12-good")
                .unwrap()
                .damaged
        );
    }

    #[test]
    fn a_stale_or_hostile_order_list_is_harmless() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        fs::write(
            nb.join("notebook.json"),
            r#"{"schema":1,"name":"X","sections":["../../evil","gone","lectures"]}"#,
        )
        .unwrap();
        let snap = l.lib.scan();
        assert!(snap.notebooks[0].damaged, "a path in the list is refused");
        // The folders are still all there.
        assert_eq!(snap.notebooks[0].sections.len(), 3);
    }

    // ---- adopting the old layout -------------------------------------------

    #[test]
    fn existing_inbox_folders_are_adopted_without_moving_anything() {
        let l = lib();
        let root = l.lib.root();
        page(&root.join("Inbox/Lectures/2026-10-12-slides"), None);
        page(&root.join("Inbox/Exercises/2026-10-14-exercise"), None);
        fs::create_dir_all(root.join("Inbox/Empty")).unwrap();
        fs::create_dir_all(root.join("Unrelated/stuff")).unwrap();
        assert!(l.lib.scan().notebooks.is_empty());

        assert_eq!(
            l.lib.ensure_metadata().unwrap(),
            3,
            "notebook + two sections"
        );
        let snap = l.lib.scan();
        assert_eq!(snap.notebooks.len(), 1);
        let nb = &snap.notebooks[0];
        assert_eq!(nb.name, "Inbox");
        let sections: Vec<&str> = nb.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(sections, ["Exercises", "Lectures"]);
        assert!(root
            .join("Inbox/Lectures/2026-10-12-slides/page.json")
            .is_file());
        assert!(!root.join("Unrelated/notebook.json").exists());
        assert!(!root.join("Inbox/Empty/section.json").exists());
        // Running it again changes nothing.
        assert_eq!(l.lib.ensure_metadata().unwrap(), 0);
    }

    #[test]
    fn a_section_copied_into_a_notebook_is_adopted_too() {
        let l = lib();
        let (nb, _, _) = sample(&l);
        page(&nb.join("extra/2026-10-12-p"), None);
        assert_eq!(l.lib.ensure_metadata().unwrap(), 1);
        assert!(l.lib.scan().notebooks[0]
            .sections
            .iter()
            .any(|s| s.id == "extra"));
    }

    // ---- creating ---------------------------------------------------------

    #[test]
    fn a_new_notebook_has_a_general_section() {
        let l = lib();
        let nb = l.lib.create_notebook("INF 230: Data").unwrap();
        assert_eq!(nb, l.lib.root().join("inf-230-data"));
        let snap = l.lib.scan();
        assert_eq!(snap.notebooks[0].name, "INF 230: Data");
        assert_eq!(snap.notebooks[0].sections[0].name, "General");
    }

    #[test]
    fn creating_the_same_name_twice_makes_two_notebooks() {
        let l = lib();
        l.lib.create_notebook("FYS230").unwrap();
        let second = l.lib.create_notebook("FYS230").unwrap();
        assert_eq!(second, l.lib.root().join("fys230-2"));
        assert_eq!(l.lib.scan().notebooks.len(), 2);
    }

    #[test]
    fn bad_names_are_refused_and_create_nothing() {
        let l = lib();
        assert!(l.lib.create_notebook("   ").is_err());
        assert!(l.lib.create_notebook(&"x".repeat(101)).is_err());
        assert!(l.lib.scan().notebooks.is_empty());
        let (nb, _, _) = sample(&l);
        assert!(l.lib.create_section(&nb, "").is_err());
        assert!(l
            .lib
            .create_section(&l.lib.root().join("nope"), "A")
            .is_err());
    }

    #[test]
    fn a_new_page_folder_is_dated_unique_and_not_created() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let first = l
            .lib
            .new_page_dir(&lectures, "Kunnskapsgrafar", "2026-10-28")
            .unwrap();
        assert_eq!(first, lectures.join("2026-10-28-kunnskapsgrafar"));
        assert!(!first.exists());
        page(&first, Some("Kunnskapsgrafar"));
        let second = l
            .lib
            .new_page_dir(&lectures, "Kunnskapsgrafar", "2026-10-28")
            .unwrap();
        assert_eq!(second, lectures.join("2026-10-28-kunnskapsgrafar-2"));
        assert!(l
            .lib
            .new_page_dir(&l.lib.root().join("x"), "A", "2026-10-28")
            .is_err());
    }

    // ---- renaming ---------------------------------------------------------

    #[test]
    fn renaming_changes_only_the_display_name_never_the_folder() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-phasors");
        page(&p, None);
        l.lib.rename_notebook(&nb, "Fysikk 230").unwrap();
        l.lib.rename_section(&lectures, "Forelesninger").unwrap();
        l.lib.rename_page(&p, "Fasorer").unwrap();

        let snap = l.lib.scan();
        assert_eq!(snap.notebooks[0].name, "Fysikk 230");
        assert_eq!(snap.notebooks[0].sections[1].name, "Forelesninger");
        assert_eq!(snap.notebooks[0].sections[1].pages[0].title, "Fasorer");
        assert!(
            nb.is_dir() && lectures.is_dir() && p.is_dir(),
            "folders did not move"
        );
    }

    #[test]
    fn a_section_colour_survives_renames_and_keeps_the_page_order() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let auto = auto_colour("lectures");
        let chosen = (auto + 1) % NOTEBOOK_COLOURS;
        for id in ["one", "two"] {
            page(&lectures.join(id), Some(id));
        }
        l.lib
            .reorder_pages(&lectures, &["two".into(), "one".into()])
            .unwrap();
        let colour = || l.lib.scan().notebooks[0].sections[1].colour;
        assert_eq!(colour(), auto);
        l.lib.set_section_colour(&lectures, Some(chosen)).unwrap();
        l.lib.rename_section(&lectures, "Lecture notes").unwrap();
        assert_eq!(colour(), chosen);
        assert!(l
            .lib
            .set_section_colour(&lectures, Some(NOTEBOOK_COLOURS))
            .is_err());
        assert_eq!(colour(), chosen);
        l.lib.set_section_colour(&lectures, None).unwrap();
        assert_eq!(colour(), auto);
        assert_eq!(page_ids(&l.lib.scan(), 0, 1), ["two", "one"]);
    }

    #[test]
    fn a_notebook_colour_is_automatic_until_one_is_chosen() {
        let l = lib();
        let (nb, _, _) = sample(&l);
        let id = l.lib.scan().notebooks[0].id.clone();
        assert_eq!(l.lib.scan().notebooks[0].colour, auto_colour(&id));

        let other = (auto_colour(&id) + 1) % NOTEBOOK_COLOURS;
        l.lib.set_notebook_colour(&nb, Some(other)).unwrap();
        let snap = l.lib.scan();
        assert_eq!(snap.notebooks[0].colour, other);
        assert!(
            !snap.notebooks[0].sections.is_empty(),
            "the order list survives"
        );

        l.lib.set_notebook_colour(&nb, None).unwrap();
        assert_eq!(l.lib.scan().notebooks[0].colour, auto_colour(&id));
        assert!(l
            .lib
            .set_notebook_colour(&nb, Some(NOTEBOOK_COLOURS))
            .is_err());
    }

    #[test]
    fn a_stored_colour_outside_the_palette_counts_as_automatic() {
        let l = lib();
        let (nb, _, _) = sample(&l);
        let file = nb.join(NOTEBOOK_JSON);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replacen('{', "{ \"colour\": 200,", 1)).unwrap();
        let snap = l.lib.scan();
        assert!(!snap.notebooks[0].damaged);
        assert_eq!(snap.notebooks[0].colour, auto_colour(&snap.notebooks[0].id));
    }

    #[test]
    fn short_dates_drop_the_year_when_it_is_this_year() {
        assert_eq!(short_date("2026-10-14", 2026), "14 Oct");
        assert_eq!(short_date("2025-01-03", 2026), "3 Jan 2025");
        assert_eq!(
            short_date("2026-13-40", 2026),
            "2026-13-40",
            "not a date: as is"
        );
        assert_eq!(short_date("soon", 2026), "soon");
    }

    #[test]
    fn renaming_a_page_keeps_everything_else_in_page_json() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-p");
        page(&p, None);
        let before = PageDir::new(&p).load_page().unwrap();
        l.lib.rename_page(&p, "New").unwrap();
        let after = PageDir::new(&p).load_page().unwrap();
        assert_eq!(after.body, before.body);
        assert_eq!(after.title.as_deref(), Some("New"));
    }

    #[test]
    fn renaming_with_a_bad_name_or_a_wrong_target_fails_and_changes_nothing() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        assert!(l.lib.rename_notebook(&nb, " ").is_err());
        assert!(
            l.lib.rename_section(&nb, "x").is_err(),
            "a notebook is not a section"
        );
        assert!(
            l.lib.rename_page(&lectures, "x").is_err(),
            "a section is not a page"
        );
        assert!(
            l.lib.rename_notebook(l.lib.root(), "x").is_err(),
            "not the library itself"
        );
        assert_eq!(l.lib.scan().notebooks[0].name, "FYS230");
    }

    // ---- moving -----------------------------------------------------------

    #[test]
    fn moving_a_page_moves_the_folder_and_leaves_its_files_alone() {
        let l = lib();
        let (_, lectures, exercises) = sample(&l);
        let p = lectures.join("2026-10-12-phasors");
        page(&p, Some("Phasors"));
        fs::write(p.join("extra.bin"), b"keep me").unwrap();
        l.lib
            .reorder_pages(&lectures, &["2026-10-12-phasors".into()])
            .unwrap();

        let moved = l.lib.move_page(&p, &exercises).unwrap();
        assert_eq!(moved, exercises.join("2026-10-12-phasors"));
        assert!(!p.exists());
        assert_eq!(fs::read(moved.join("extra.bin")).unwrap(), b"keep me");
        assert_eq!(
            PageDir::new(&moved).load_page().unwrap().title.as_deref(),
            Some("Phasors")
        );
        let snap = l.lib.scan();
        assert!(snap.notebooks[0].sections[1].pages.is_empty());
        assert_eq!(snap.notebooks[0].sections[2].pages.len(), 1);
        // The old section's list no longer names it.
        let list = SectionFile::load(&lectures.join("section.json"))
            .unwrap()
            .pages;
        assert!(list.is_empty(), "{list:?}");
    }

    #[test]
    fn moving_onto_a_taken_id_gets_a_number() {
        let l = lib();
        let (_, lectures, exercises) = sample(&l);
        page(&lectures.join("2026-10-12-x"), Some("From lectures"));
        page(&exercises.join("2026-10-12-x"), Some("Already here"));
        let moved = l
            .lib
            .move_page(&lectures.join("2026-10-12-x"), &exercises)
            .unwrap();
        assert_eq!(moved, exercises.join("2026-10-12-x-2"));
        let title = |p: &Path| PageDir::new(p).load_page().unwrap().title;
        assert_eq!(
            title(&exercises.join("2026-10-12-x")).as_deref(),
            Some("Already here")
        );
        assert_eq!(title(&moved).as_deref(), Some("From lectures"));
    }

    #[test]
    fn moving_within_the_same_section_does_nothing() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, None);
        assert_eq!(l.lib.move_page(&p, &lectures).unwrap(), p);
        assert!(p.is_dir());
    }

    #[test]
    fn moves_to_nowhere_or_of_non_pages_are_refused() {
        let l = lib();
        let (nb, lectures, exercises) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, None);
        assert!(l.lib.move_page(&p, &l.lib.root().join("nope")).is_err());
        assert!(
            l.lib.move_page(&p, &nb).is_err(),
            "a notebook is not a section"
        );
        assert!(
            l.lib.move_page(&exercises, &lectures).is_err(),
            "a section is not a page"
        );
        assert!(p.is_dir());
    }

    // ---- deleting and restoring -------------------------------------------

    #[test]
    fn deleting_a_page_moves_it_to_the_trash_with_a_note() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-phasors");
        page(&p, Some("Phasors"));
        fs::write(p.join("slides.pdf"), b"pdf").unwrap();

        let item = l.lib.delete(&p, 1_793_000_000).unwrap();
        assert_eq!((item.name.as_str(), item.kind), ("Phasors", ItemKind::Page));
        assert_eq!(item.origin, "fys230/lectures/2026-10-12-phasors");
        assert!(!p.exists());
        assert!(l
            .lib
            .root()
            .join(".trash")
            .join(&item.id)
            .join("item/slides.pdf")
            .is_file());
        assert!(l.lib.scan().notebooks[0].sections[1].pages.is_empty());
        let trash = l.lib.list_trash();
        assert_eq!(trash, vec![item]);
    }

    #[test]
    fn deleting_a_section_or_a_notebook_works_and_names_them() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        let section = l.lib.delete(&lectures, 100).unwrap();
        assert_eq!(
            (section.name.as_str(), section.kind),
            ("Lectures", ItemKind::Section)
        );
        let book = l.lib.delete(&nb, 200).unwrap();
        assert_eq!(
            (book.name.as_str(), book.kind),
            ("FYS230", ItemKind::Notebook)
        );
        assert!(l.lib.scan().notebooks.is_empty());
        // Newest first.
        let trash: Vec<&str> = l
            .lib
            .list_trash()
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
            .iter()
            .map(|_| "")
            .collect();
        assert_eq!(trash.len(), 2);
        assert_eq!(l.lib.list_trash()[0].deleted_at, 200);
    }

    #[test]
    fn the_same_name_deleted_twice_in_a_second_keeps_both() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), Some("One"));
        let first = l.lib.delete(&lectures.join("2026-10-12-a"), 500).unwrap();
        page(&lectures.join("2026-10-12-a"), Some("Two"));
        let second = l.lib.delete(&lectures.join("2026-10-12-a"), 500).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(l.lib.list_trash().len(), 2);
    }

    #[test]
    fn restore_puts_a_page_back_where_it_was() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-phasors");
        page(&p, Some("Phasors"));
        let item = l.lib.delete(&p, 1000).unwrap();
        let back = l.lib.restore(&item.id).unwrap();
        assert_eq!(back, p);
        assert_eq!(
            PageDir::new(&p).load_page().unwrap().title.as_deref(),
            Some("Phasors")
        );
        assert!(l.lib.list_trash().is_empty());
        assert!(!l.lib.root().join(".trash").join(&item.id).exists());
    }

    #[test]
    fn restore_never_overwrites_something_that_took_its_place() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, Some("Old"));
        let item = l.lib.delete(&p, 1000).unwrap();
        page(&p, Some("New one with the same id"));
        let back = l.lib.restore(&item.id).unwrap();
        assert_eq!(back, lectures.join("2026-10-12-a-2"));
        let title = |p: &Path| PageDir::new(p).load_page().unwrap().title;
        assert_eq!(title(&p).as_deref(), Some("New one with the same id"));
        assert_eq!(title(&back).as_deref(), Some("Old"));
    }

    #[test]
    fn a_page_whose_section_is_gone_is_restored_into_the_inbox() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, Some("Lost"));
        let page_item = l.lib.delete(&p, 1000).unwrap();
        l.lib.delete(&lectures, 1001).unwrap(); // the section goes too

        let back = l.lib.restore(&page_item.id).unwrap();
        assert_eq!(back, l.lib.root().join("inbox/restored/2026-10-12-a"));
        let snap = l.lib.scan();
        let inbox = snap.notebooks.iter().find(|n| n.id == "inbox").unwrap();
        assert_eq!(inbox.name, "Inbox");
        assert_eq!(inbox.sections[0].name, "Restored");
        assert_eq!(inbox.sections[0].pages[0].title, "Lost");
    }

    #[test]
    fn a_section_whose_notebook_is_gone_is_restored_into_the_inbox() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        let section = l.lib.delete(&lectures, 1000).unwrap();
        l.lib.delete(&nb, 1001).unwrap();
        let back = l.lib.restore(&section.id).unwrap();
        assert_eq!(back, l.lib.root().join("inbox/lectures"));
        assert_eq!(l.lib.scan().notebooks[0].sections[0].pages.len(), 1);
    }

    #[test]
    fn a_deleted_notebook_comes_back_as_a_notebook() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        let item = l.lib.delete(&nb, 1000).unwrap();
        assert_eq!(l.lib.restore(&item.id).unwrap(), nb);
        assert_eq!(l.lib.scan().notebooks[0].sections[1].pages.len(), 1);
    }

    #[test]
    fn restoring_something_that_is_not_in_the_trash_fails() {
        let l = lib();
        for bad in ["nope", "../x", "", ".", "a/b"] {
            assert!(l.lib.restore(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_trash_the_library_and_outside_folders_cannot_be_deleted() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, None);
        let item = l.lib.delete(&p, 1).unwrap();
        assert!(l.lib.delete(l.lib.root(), 2).is_err());
        assert!(l.lib.delete(&l.lib.root().join(".trash"), 2).is_err());
        assert!(l
            .lib
            .delete(&l.lib.root().join(".trash").join(item.id), 2)
            .is_err());
        let outside = tempfile::tempdir().unwrap();
        page(&outside.path().join("p"), None);
        assert!(l.lib.delete(&outside.path().join("p"), 2).is_err());
        assert!(outside.path().join("p/page.json").is_file());
        assert!(l
            .lib
            .delete(&lectures.join("2026-10-12-nothing"), 2)
            .is_err());
    }

    // ---- reordering -------------------------------------------------------

    #[test]
    fn new_notebooks_and_sections_go_last_in_creation_order() {
        let l = lib();
        let (nb, _, _) = sample(&l);
        l.lib.create_notebook("Algebra").unwrap();
        let snap = l.lib.scan();
        let books: Vec<&str> = snap.notebooks.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(books, ["fys230", "algebra"], "not alphabetical");
        let sections: Vec<&str> = snap.notebooks[0]
            .sections
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(sections, ["general", "lectures", "exercises"]);
        let _ = nb;
    }

    #[test]
    fn reordering_sections_and_notebooks() {
        let l = lib();
        let (nb, _, _) = sample(&l);
        l.lib.create_notebook("Algebra").unwrap();

        l.lib
            .reorder_sections(
                &nb,
                &["exercises".into(), "general".into(), "lectures".into()],
            )
            .unwrap();
        l.lib
            .reorder_notebooks(&["algebra".into(), "fys230".into()])
            .unwrap();

        let snap = l.lib.scan();
        assert_eq!(snap.notebooks[0].id, "algebra");
        assert_eq!(snap.notebooks[1].id, "fys230");
        let sections: Vec<&str> = snap.notebooks[1]
            .sections
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(sections, ["exercises", "general", "lectures"]);
    }

    #[test]
    fn reordering_drops_unknown_duplicate_and_hostile_ids() {
        let l = lib();
        let (_, lectures, _) = sample(&l);
        page(&lectures.join("2026-10-12-a"), None);
        l.lib
            .reorder_pages(
                &lectures,
                &[
                    "../evil".into(),
                    "2026-10-12-a".into(),
                    "2026-10-12-a".into(),
                    "ghost".into(),
                    "".into(),
                ],
            )
            .unwrap();
        let list = SectionFile::load(&lectures.join("section.json"))
            .unwrap()
            .pages;
        assert_eq!(list, ["2026-10-12-a"]);
    }

    // ---- housekeeping -----------------------------------------------------

    #[test]
    fn no_temp_files_are_left_behind() {
        let l = lib();
        let (nb, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, None);
        l.lib.rename_page(&p, "x").unwrap();
        l.lib.rename_section(&lectures, "y").unwrap();
        l.lib.reorder_sections(&nb, &["lectures".into()]).unwrap();
        l.lib.reorder_notebooks(&["fys230".into()]).unwrap();
        l.lib.delete(&p, 1).unwrap();
        fn walk(dir: &Path, bad: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let path = e.path();
                if path.to_string_lossy().ends_with(".snotes-tmp") {
                    bad.push(path.clone());
                }
                if path.is_dir() {
                    walk(&path, bad);
                }
            }
        }
        let mut bad = Vec::new();
        walk(l.lib.root(), &mut bad);
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn a_page_that_is_open_elsewhere_keeps_its_files_when_renamed() {
        // Renaming rewrites page.json only; ink, slides and assets stay.
        let l = lib();
        let (_, lectures, _) = sample(&l);
        let p = lectures.join("2026-10-12-a");
        page(&p, None);
        fs::create_dir_all(p.join("ink")).unwrap();
        fs::write(p.join("ink/row-0001.json"), b"{}").unwrap();
        l.lib.rename_page(&p, "Renamed").unwrap();
        assert_eq!(fs::read(p.join("ink/row-0001.json")).unwrap(), b"{}");
    }

    // ---- dragging in the sidebar ------------------------------------------

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn dragging_down_puts_the_item_after_the_target() {
        assert_eq!(
            move_id(ids(&["a", "b", "c", "d"]), "a", "c"),
            Some(ids(&["b", "c", "a", "d"]))
        );
    }

    #[test]
    fn dragging_up_puts_the_item_before_the_target() {
        assert_eq!(
            move_id(ids(&["a", "b", "c", "d"]), "d", "b"),
            Some(ids(&["a", "d", "b", "c"]))
        );
    }

    #[test]
    fn neighbours_swap_and_unknown_ids_change_nothing() {
        assert_eq!(move_id(ids(&["a", "b"]), "a", "b"), Some(ids(&["b", "a"])));
        assert_eq!(move_id(ids(&["a", "b"]), "a", "zzz"), None);
        assert_eq!(move_id(ids(&["a", "b"]), "zzz", "a"), None);
    }
}
