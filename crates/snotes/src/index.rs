//! Derived, local FTS5 index. Only changed page metadata and transcripts need
//! parsing. A library move or a missing cache costs a rebuild, never data.
use crate::library::Snapshot;
use crate::search::{self, PageText, SlideCache, Source};
use crate::transcript::{BlockKey, Rect};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub path: PathBuf,
    pub title: String,
    pub place: String,
    pub key: BlockKey,
    pub bbox: Option<Rect>,
    pub slide: String,
    pub notes: String,
}

pub fn passages(page: &PageText, place: &str) -> Vec<Passage> {
    let mut rows = Vec::<Passage>::new();
    let mut positions = std::collections::HashMap::new();
    for entry in &page.entries {
        let i = *positions.entry(entry.key).or_insert_with(|| {
            rows.push(Passage {
                path: page.page.clone(),
                title: page.title.clone(),
                place: place.into(),
                key: entry.key,
                bbox: None,
                slide: String::new(),
                notes: String::new(),
            });
            rows.len() - 1
        });
        let row = &mut rows[i];
        match entry.source {
            Source::Slide => row.slide.clone_from(&entry.text),
            Source::Handwriting => {
                if !row.notes.is_empty() {
                    row.notes.push('\n');
                }
                row.notes.push_str(&entry.text);
                if row.bbox.is_none() {
                    row.bbox = entry.bbox;
                }
            }
        }
    }
    rows
}

fn stamp(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    let mut files = vec![path.join("page.json"), path.join("transcript.md")];
    if let Ok(ink) = std::fs::read_dir(path.join("ink")) {
        files.extend(
            ink.flatten()
                .map(|file| file.path())
                .filter(|f| f.extension().is_some_and(|e| e == "json")),
        );
        files.sort();
    }
    files
        .iter()
        .map(|file| {
            std::fs::metadata(file)
                .map(|m| format!("{}:{}:{}:{};", m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
                .unwrap_or_default()
        })
        .collect()
}

fn update(snapshot: &Snapshot, root: &Path, db: &mut Connection) -> rusqlite::Result<()> {
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS pages(path TEXT PRIMARY KEY,stamp TEXT NOT NULL,entries TEXT NOT NULL);
        CREATE VIRTUAL TABLE IF NOT EXISTS chunks USING fts5(path UNINDEXED, title, place, kind UNINDEXED, number UNINDEXED, bbox UNINDEXED, slide, notes, tokenize='unicode61 remove_diacritics 0');
        CREATE TEMP TABLE live(path TEXT PRIMARY KEY);")?;
    let cache = SlideCache::new(root);
    for book in &snapshot.notebooks {
        for section in &book.sections {
            for page in &section.pages {
                let Some(path) = page.path.to_str() else {
                    continue;
                };
                tx.execute("INSERT OR IGNORE INTO live VALUES(?)", [path])?;
                let place = format!(
                    "{} · {} · {}",
                    book.name,
                    section.name,
                    page.date.as_deref().unwrap_or("")
                )
                .trim_end_matches([' ', '·'])
                .to_string();
                let version = format!("v3:{:?}", (stamp(&page.path), &page.title, &place));
                if tx
                    .query_row(
                        "SELECT 1 FROM pages WHERE path=? AND stamp=?",
                        params![path, version],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some()
                {
                    continue;
                }
                let text = search::page_text(&page.path, &page.title, &cache);
                let data = serde_json::to_string(&text.entries)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                tx.execute(
                    "INSERT OR REPLACE INTO pages VALUES(?,?,?)",
                    params![path, version, data],
                )?;
                tx.execute("DELETE FROM chunks WHERE path=?", [path])?;
                for row in passages(&text, &place) {
                    let (kind, n) = match row.key {
                        BlockKey::Free(n) => (0, n),
                        BlockKey::Row(n) => (1, n as usize),
                    };
                    let bbox = serde_json::to_string(&row.bbox).unwrap_or_default();
                    tx.execute(
                        "INSERT INTO chunks VALUES(?,?,?,?,?,?,?,?)",
                        params![
                            path, page.title, place, kind, n as i64, bbox, row.slide, row.notes
                        ],
                    )?;
                }
            }
        }
    }
    tx.execute_batch(
        "DELETE FROM chunks WHERE path NOT IN (SELECT path FROM live);
        DELETE FROM pages WHERE path NOT IN (SELECT path FROM live);
        DROP TABLE live;",
    )?;
    tx.commit()
}

fn open(snapshot: &Snapshot, root: &Path) -> rusqlite::Result<Connection> {
    let cache = root.join(".cache");
    let mut db = if std::fs::create_dir_all(&cache).is_ok() {
        Connection::open(cache.join("search.sqlite"))?
    } else {
        Connection::open_in_memory()?
    };
    update(snapshot, root, &mut db)?;
    Ok(db)
}

pub fn pages(snapshot: &Snapshot, root: &Path) -> rusqlite::Result<Vec<PageText>> {
    let db = open(snapshot, root)?;
    let mut query = db.prepare("SELECT entries FROM pages WHERE path=?")?;
    let mut pages = Vec::new();
    for page in snapshot
        .notebooks
        .iter()
        .flat_map(|n| &n.sections)
        .flat_map(|s| &s.pages)
    {
        let data: String = query.query_row([page.path.to_string_lossy().as_ref()], |r| r.get(0))?;
        let entries = serde_json::from_str(&data).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        pages.push(PageText {
            page: page.path.clone(),
            title: page.title.clone(),
            entries,
        });
    }
    Ok(pages)
}

fn terms(question: &str) -> String {
    question
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            !s.is_empty()
                && !matches!(
                    *s,
                    "what"
                        | "is"
                        | "the"
                        | "a"
                        | "in"
                        | "of"
                        | "to"
                        | "i"
                        | "are"
                        | "explain"
                        | "and"
                        | "does"
                        | "how"
                        | "why"
                        | "my"
                        | "notes"
                        | "hva"
                        | "er"
                        | "og"
                        | "en"
                        | "et"
                        | "forklar"
                        | "det"
                )
        })
        .take(24)
        .map(|s| format!("\"{s}\"*"))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn retrieve(snapshot: &Snapshot, root: &Path, question: &str) -> Result<Vec<Passage>, String> {
    let terms = terms(question);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let run = || -> rusqlite::Result<Vec<Passage>> {
        let db = open(snapshot, root).or_else(|_| {
            let mut db = Connection::open_in_memory()?;
            update(snapshot, root, &mut db)?;
            Ok::<_, rusqlite::Error>(db)
        })?;
        let mut query=db.prepare("SELECT * FROM chunks WHERE chunks MATCH ? ORDER BY bm25(chunks,0,1,0.5,0,0,0,1,2),rowid LIMIT 6")?;
        let rows = query.query_map([terms], |r| {
            let number = r.get::<_, u32>(4)? as usize;
            let key = if r.get::<_, i32>(3)? == 1 {
                BlockKey::Row(number as u32)
            } else {
                BlockKey::Free(number)
            };
            let bbox = serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(None);
            Ok(Passage {
                path: PathBuf::from(r.get::<_, String>(0)?),
                title: r.get(1)?,
                place: r.get(2)?,
                key,
                bbox,
                slide: r.get(6)?,
                notes: r.get(7)?,
            })
        })?;
        rows.collect()
    };
    run().map_err(|e| format!("Cannot search notes: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{free::FreeSession, library::Library, store::PageDir, transcript::*};

    #[test]
    fn fts_refreshes_updates_renames_deletes_and_rebuilds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let lib = Library::new(root);
        let page = lib
            .create_notebook("FYS230")
            .unwrap()
            .join("general/2026-11-05-ac");
        FreeSession::create(&page, Some("Circuit".into())).unwrap();
        let write = |word: &str| {
            PageDir::new(&page)
                .save_transcript(&format_transcript(
                    None,
                    &[TranscriptBlock {
                        key: BlockKey::Free(3),
                        hash: "ab".into(),
                        bbox: (1., 2., 3., 4.),
                        text: word.into(),
                    }],
                ))
                .unwrap()
        };
        write("Strøm gjennom spolen");
        let ask = |q: &str| retrieve(&lib.scan(), root, q).unwrap();
        let first = ask("Hva er strøm?");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].bbox, Some((1., 2., 3., 4.)));
        assert_eq!(first[0].key, BlockKey::Free(3));
        assert!(first[0].place.contains("FYS230"));
        assert!(ask("strøm \" * : (").len() == 1);
        assert!(ask("?!").is_empty());
        write("Kirchhoff");
        assert!(ask("strøm").is_empty());
        assert_eq!(ask("Kirch").len(), 1);
        lib.rename_page(&page, "New").unwrap();
        assert_eq!(ask("Kirch")[0].title, "New");
        std::fs::remove_file(root.join(".cache/search.sqlite")).unwrap();
        assert_eq!(ask("Kirch").len(), 1);
        lib.delete(&page, 100).unwrap();
        assert!(ask("Kirch").is_empty());
    }
}
