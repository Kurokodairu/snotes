//! Search inside pages: the text on the slides and the handwriting
//! transcripts. Titles are searched by `library::Snapshot::search`.
//!
//! Everything here is derived. Slide text is cached per deck (by its sha256)
//! under `<library>/.cache/slides/`, which can be deleted at any time.
//! Building the index reads files: callers run it on a worker thread.

use crate::engine::pdf_text;
use crate::library::Snapshot;
use crate::store::PageBody;
use crate::store::PageDir;
use crate::transcript::{self, BlockKey, Rect};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const CACHE_SCHEMA: u32 = 1;
/// Characters of context on each side of a match in a snippet.
const CONTEXT: usize = 40;

/// Where a piece of page text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Slide,
    Handwriting,
}

/// One searchable piece of a page: a slide's text or a transcript block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub key: BlockKey,
    pub source: Source,
    pub text: String,
    /// The ink's box in page units, for handwriting.
    pub bbox: Option<Rect>,
    /// One per nonempty line, or empty if ink and text could not be aligned.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_boxes: Vec<Rect>,
}

/// The searchable text of one page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageText {
    pub page: PathBuf,
    pub title: String,
    pub entries: Vec<Entry>,
}

/// A match inside a page.
#[derive(Debug, Clone, PartialEq)]
pub struct ContentHit {
    pub page: PathBuf,
    pub title: String,
    pub key: BlockKey,
    pub source: Source,
    /// One line of text around the first match.
    pub snippet: String,
    pub bbox: Option<Rect>,
}

impl ContentHit {
    /// "Slide 3 · handwriting" and the like.
    pub fn place(&self) -> String {
        let what = match self.source {
            Source::Slide => "slide text",
            Source::Handwriting => "handwriting",
        };
        format!("{} · {what}", self.key.heading())
    }
}

#[derive(Serialize, Deserialize)]
struct SlideCacheFile {
    schema: u32,
    texts: Vec<String>,
}

/// Slide text per deck, cached on disk by the deck's sha256.
pub struct SlideCache {
    dir: PathBuf,
}

impl SlideCache {
    pub fn new(library_root: &Path) -> Self {
        Self {
            dir: library_root.join(".cache").join("slides"),
        }
    }

    fn path(&self, sha256: &str) -> Option<PathBuf> {
        // The hash comes from page.json: only use it as a file name if it is
        // plain hex.
        (!sha256.is_empty() && sha256.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| self.dir.join(format!("{sha256}.json")))
    }

    /// The text of every slide of the deck `file` in `page_dir`.
    pub fn texts(&self, page_dir: &Path, file: &str, sha256: &str) -> Vec<String> {
        let cached = self.path(sha256);
        if let Some(path) = &cached {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(c) = serde_json::from_str::<SlideCacheFile>(&text) {
                    if c.schema == CACHE_SCHEMA {
                        return c.texts;
                    }
                }
            }
        }
        let Ok(pdf) = std::fs::read(page_dir.join(file)) else {
            return Vec::new();
        };
        let texts = pdf_text::slide_texts(&pdf).unwrap_or_default();
        if let Some(path) = cached {
            // A cache that cannot be written only costs time next search.
            let _ = crate::store::fsio::write_json_atomic(
                &path,
                &SlideCacheFile {
                    schema: CACHE_SCHEMA,
                    texts: texts.clone(),
                },
            );
        }
        texts
    }
}

/// Read the searchable text of one page folder. A page that cannot be read
/// has no entries.
pub fn page_text(dir: &Path, title: &str, cache: &SlideCache) -> PageText {
    let mut entries = Vec::new();
    let store = PageDir::new(dir);
    if let Ok(page) = store.load_page() {
        if let PageBody::Deck { deck, rows, .. } = &page.body {
            let texts = cache.texts(dir, &deck.file, &deck.sha256);
            for row in rows {
                let text = texts
                    .get(row.slide.saturating_sub(1) as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                if !text.trim().is_empty() {
                    entries.push(Entry {
                        key: BlockKey::Row(row.slide),
                        source: Source::Slide,
                        line_boxes: Vec::new(),
                        text: text.to_string(),
                        bbox: None,
                    });
                }
            }
        }
    }
    if let Ok(Some(text)) = store.load_transcript() {
        if let Ok(blocks) = transcript::parse_with_lines(&text) {
            for (block, line_boxes) in blocks {
                if !block.text.trim().is_empty() {
                    entries.push(Entry {
                        key: block.key,
                        source: Source::Handwriting,
                        line_boxes,
                        text: block.text,
                        bbox: Some(block.bbox),
                    });
                }
            }
        }
    }
    PageText {
        page: dir.to_path_buf(),
        title: title.to_string(),
        entries,
    }
}

/// The text of every page in the library.
pub fn build_index(snapshot: &Snapshot, library_root: &Path) -> Vec<PageText> {
    if let Ok(pages) = crate::index::pages(snapshot, library_root) {
        return pages;
    }
    let cache = SlideCache::new(library_root);
    snapshot
        .notebooks
        .iter()
        .flat_map(|nb| &nb.sections)
        .flat_map(|sec| &sec.pages)
        .map(|page| page_text(&page.path, &page.title, &cache))
        .collect()
}

/// Lower case, for matching. Lower-casing keeps æ, ø and å distinct.
fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// Entries that contain every word of `query`, ignoring case: handwriting
/// first within a page, pages in index order. An empty query matches nothing.
pub fn search(index: &[PageText], query: &str) -> Vec<ContentHit> {
    let words: Vec<String> = query.split_whitespace().map(fold).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for page in index {
        let mut page_hits = Vec::new();
        for entry in &page.entries {
            let matches = |text: &str| {
                let hay = fold(text);
                words.iter().all(|word| hay.contains(word.as_str()))
            };
            let hit = |text: &str, bbox| ContentHit {
                page: page.page.clone(),
                title: page.title.clone(),
                key: entry.key,
                source: entry.source,
                snippet: snippet(text, &words[0]),
                bbox,
            };
            if !matches(&entry.text) {
                continue;
            }
            let before = page_hits.len();
            if !entry.line_boxes.is_empty() {
                let lines = entry.text.lines().filter(|line| !line.trim().is_empty());
                for (line, bbox) in lines.zip(&entry.line_boxes) {
                    if matches(line) {
                        page_hits.push(hit(line, Some(*bbox)));
                    }
                }
            }
            // Legacy transcripts, uncertain geometry and multi-line queries.
            if page_hits.len() == before {
                page_hits.push(hit(&entry.text, entry.bbox));
            }
        }
        page_hits.sort_by_key(|h| h.source != Source::Handwriting);
        hits.extend(page_hits);
    }
    hits
}

/// One line of `text` around the first place `word` (already folded) occurs.
pub fn snippet(text: &str, word: &str) -> String {
    let flat: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let folded: Vec<char> = flat
        .iter()
        .map(|c| fold(&c.to_string()))
        .collect::<String>()
        .chars()
        .collect();
    // Lower-casing can change the length of a few characters; fall back to
    // the start of the text then.
    let at = if folded.len() == flat.len() {
        let target: Vec<char> = word.chars().collect();
        (0..folded.len())
            .find(|&i| folded[i..].starts_with(&target))
            .unwrap_or(0)
    } else {
        0
    };
    let start = at.saturating_sub(CONTEXT);
    let end = (at + word.chars().count() + CONTEXT).min(flat.len());
    let mut out: String = flat[start..end].iter().collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if end < flat.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, entries: Vec<Entry>) -> PageText {
        PageText {
            page: PathBuf::from(name),
            title: name.to_string(),
            entries,
        }
    }

    fn slide(n: u32, text: &str) -> Entry {
        Entry {
            key: BlockKey::Row(n),
            source: Source::Slide,
            text: text.into(),
            line_boxes: Vec::new(),
            bbox: None,
        }
    }

    fn ink(n: u32, text: &str) -> Entry {
        Entry {
            key: BlockKey::Row(n),
            source: Source::Handwriting,
            text: text.into(),
            line_boxes: Vec::new(),
            bbox: Some((0.0, 10.0, 100.0, 50.0)),
        }
    }

    #[test]
    fn every_word_must_match_ignoring_case() {
        let index = vec![page(
            "a",
            vec![
                slide(1, "Fasorer og impedans"),
                slide(2, "Impedans i serie"),
            ],
        )];
        let hits = search(&index, "IMPEDANS serie");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].key, BlockKey::Row(2));
        assert!(search(&index, "  ").is_empty());
        assert!(search(&index, "kondensator").is_empty());
    }

    #[test]
    fn norwegian_letters_match_their_own_case_only() {
        let index = vec![page("a", vec![ink(1, "Strøm GJENNOM spolen")])];
        assert_eq!(search(&index, "strøm gjennom").len(), 1);
        assert!(search(&index, "strom").is_empty());
    }

    #[test]
    fn handwriting_comes_before_slide_text_within_a_page() {
        let index = vec![
            page("a", vec![slide(1, "ohms lov"), ink(3, "ohms lov igjen")]),
            page("b", vec![slide(2, "Ohms lov")]),
        ];
        let hits = search(&index, "ohms");
        let order: Vec<_> = hits.iter().map(|h| (h.title.as_str(), h.source)).collect();
        assert_eq!(
            order,
            [
                ("a", Source::Handwriting),
                ("a", Source::Slide),
                ("b", Source::Slide)
            ]
        );
        assert_eq!(hits[0].place(), "Slide 3 · handwriting");
        assert_eq!(hits[0].bbox, Some((0.0, 10.0, 100.0, 50.0)));
    }

    #[test]
    fn snippets_are_one_line_around_the_match() {
        let long = format!("{} target\nword {}", "a ".repeat(60), "b ".repeat(60));
        let s = snippet(&long, "target");
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.contains("target word"));
        assert!(!s.contains('\n'));
        assert_eq!(snippet("short text", "text"), "short text");
    }

    #[test]
    fn page_text_reads_slides_and_transcripts_and_caches_slide_text() {
        use crate::store::{DeckRef, PageFile};
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path().join("Physics/General/2026-12-01-lecture");
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = crate::engine::pdf::test_pdf(&[(200, 100), (200, 100)]);
        std::fs::write(dir.join("deck.pdf"), &pdf).unwrap();
        let page = PageFile::new_deck(DeckRef {
            mode: Default::default(),
            file: "deck.pdf".into(),
            sha256: "ab12".into(),
            pages: 2,
            slide_width: 800.0,
        });
        PageDir::new(&dir).save_page(&page).unwrap();
        let block = transcript::TranscriptBlock {
            key: BlockKey::Row(2),
            hash: "00ff".into(),
            bbox: (1.0, 2.0, 3.0, 4.0),
            text: "Kirchhoffs lov".into(),
        };
        PageDir::new(&dir)
            .save_transcript(&transcript::format_transcript(None, &[block]))
            .unwrap();

        let cache = SlideCache::new(lib.path());
        // The test PDF has no text; pretend an earlier run cached some.
        crate::store::fsio::write_json_atomic(
            &lib.path().join(".cache/slides/ab12.json"),
            &SlideCacheFile {
                schema: CACHE_SCHEMA,
                texts: vec!["Spenning".into(), String::new()],
            },
        )
        .unwrap();
        let text = page_text(&dir, "Lecture", &cache);
        assert_eq!(text.entries.len(), 2);
        assert_eq!(
            search(std::slice::from_ref(&text), "spenning")[0].key,
            BlockKey::Row(1)
        );
        let hit = &search(&[text], "kirchhoffs")[0];
        assert_eq!(hit.source, Source::Handwriting);
        assert_eq!(hit.bbox, Some((1.0, 2.0, 3.0, 4.0)));

        // Without a cache the PDF is read, and its (empty) text is cached.
        let fresh = tempfile::tempdir().unwrap();
        let cache = SlideCache::new(fresh.path());
        let text = page_text(&dir, "Lecture", &cache);
        assert_eq!(text.entries.len(), 1);
        assert!(fresh.path().join(".cache/slides/ab12.json").is_file());
    }

    #[test]
    fn a_hash_that_is_not_hex_is_never_a_file_name() {
        let cache = SlideCache::new(Path::new("/lib"));
        assert!(cache.path("../../etc").is_none());
        assert!(cache.path("").is_none());
        assert!(cache.path("00ff").is_some());
    }
}
