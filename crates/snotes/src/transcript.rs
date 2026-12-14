//! Handwriting to text for one page: split the ink into blocks, send only the
//! blocks whose ink changed, write `transcript.md` next to the page.
//!
//! Deck pages get one block per row (a stroke belongs to the row it starts
//! in, as in storage); free pages are split where a horizontal band of at
//! least [`FREE_GAP`] units holds no ink. Each block carries a hash of its
//! strokes, so the next run reuses the text of unchanged blocks. The ink is
//! the source of truth: the transcript is derived and can be thrown away.
//!
//! Everything here is plain data and blocking I/O; the GUI runs it on a
//! worker, the CLI (`snotes transcribe-page`) directly.

mod context;
mod lines;

use crate::engine::ink::{InkStroke, InkTool};
use crate::free::FreeSession;
use crate::session::Session;
use crate::store::{PageBody, PageDir};
use crate::transcribe::{TranscribeError, Transcriber};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Version of the `transcript.md` layout (its first line).
pub const TRANSCRIPT_SCHEMA: u32 = 1;
/// The pen must rest this long after an autosave before a run starts.
pub const IDLE_DELAY: std::time::Duration = std::time::Duration::from_secs(15);
/// Model used when `SNOTES_TRANSCRIBE_MODEL` is not set.
pub const DEFAULT_MODEL: &str = "google/gemini-2.5-flash";
pub const MODEL_VAR: &str = "SNOTES_TRANSCRIBE_MODEL";
/// On a free page, an empty band at least this tall (units) starts a new block.
pub const FREE_GAP: f64 = 80.0;
/// Room kept around the ink in a block's box, in units.
const MARGIN: f64 = 12.0;
/// Rendering resolution for the vision model (about 190 dpi)...
const PX_PER_UNIT: f64 = 2.0;
/// ...unless the longer side of the image would exceed this many pixels.
const MAX_SIDE_PX: f64 = 2048.0;

const HEADER: &str = "<!-- snotes-transcript schema=";
const BLOCK: &str = "<!-- snotes-block ";

/// The model to use: `$SNOTES_TRANSCRIBE_MODEL`, else the selected backend’s default.
pub fn model() -> String {
    std::env::var(MODEL_VAR)
        .ok()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| crate::transcribe::default_model().to_string())
}

/// Which part of the page a block is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BlockKey {
    /// A deck row, by its 1-based slide number.
    Row(u32),
    /// A free-page block, numbered from 1 top to bottom.
    Free(usize),
}

impl BlockKey {
    pub fn heading(self) -> String {
        match self {
            Self::Row(n) => format!("Slide {n}"),
            Self::Free(n) => format!("Block {n}"),
        }
    }
}

/// A rectangle in page units: x, y, width, height.
pub type Rect = (f64, f64, f64, f64);

/// One block of ink to transcribe.
#[derive(Debug, Clone)]
pub struct Block {
    pub key: BlockKey,
    /// Strokes in page coordinates.
    pub strokes: Vec<InkStroke>,
    /// The ink's bounds plus a margin, in page units.
    pub bbox: Rect,
    pub hash: String,
}

impl Block {
    /// `None` if there is no ink.
    fn new(key: BlockKey, strokes: Vec<InkStroke>) -> Option<Self> {
        let bbox = ink_bounds(&strokes)?;
        let bbox = (
            bbox.0 - MARGIN,
            bbox.1 - MARGIN,
            bbox.2 + 2.0 * MARGIN,
            bbox.3 + 2.0 * MARGIN,
        );
        let hash = ink_hash(&strokes);
        Some(Self {
            key,
            strokes,
            bbox,
            hash,
        })
    }
}

/// A block as written in `transcript.md`.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptBlock {
    pub key: BlockKey,
    pub hash: String,
    pub bbox: Rect,
    pub text: String,
}

/// Top, bottom, left, right of a stroke, stroke width included.
fn stroke_extent(s: &InkStroke) -> Option<(f64, f64, f64, f64)> {
    let half = s.width / 2.0;
    let first = s.points.first()?;
    let init = (first[1], first[1], first[0], first[0]);
    let (t, b, l, r) = s.points.iter().fold(init, |(t, b, l, r), p| {
        (t.min(p[1]), b.max(p[1]), l.min(p[0]), r.max(p[0]))
    });
    Some((t - half, b + half, l - half, r + half))
}

/// Bounds of all ink as (x, y, w, h), or `None` without points.
fn ink_bounds(strokes: &[InkStroke]) -> Option<Rect> {
    let (t, b, l, r) = strokes
        .iter()
        .filter_map(stroke_extent)
        .reduce(|a, e| (a.0.min(e.0), a.1.max(e.1), a.2.min(e.2), a.3.max(e.3)))?;
    Some((l, t, r - l, b - t))
}

/// A content hash of the ink's shape. It ignores where the block sits (so a
/// row moved down by the row above growing keeps its hash), the stroke
/// order and the colour, none of which change the text. Coordinates are
/// rounded to the files' three decimals.
pub fn ink_hash(strokes: &[InkStroke]) -> String {
    let Some((x0, y0, _, _)) = ink_bounds(strokes) else {
        return String::new();
    };
    let q = |v: f64| (v * 1000.0).round() as i64;
    let mut each: Vec<[u8; 32]> = strokes
        .iter()
        .map(|s| {
            let mut h = Sha256::new();
            h.update([u8::from(s.tool == InkTool::Highlighter)]);
            h.update(q(s.width).to_le_bytes());
            for p in &s.points {
                h.update(q(p[0] - x0).to_le_bytes());
                h.update(q(p[1] - y0).to_le_bytes());
            }
            h.finalize().into()
        })
        .collect();
    each.sort_unstable();
    let mut all = Sha256::new();
    for e in &each {
        all.update(e);
    }
    all.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Deck blocks: one per row with ink. `rows` pairs each row's slide number
/// with its strokes in page coordinates, top to bottom.
pub fn deck_blocks(rows: Vec<(u32, Vec<InkStroke>)>) -> Vec<Block> {
    rows.into_iter()
        .filter_map(|(slide, mut strokes)| {
            strokes.retain(|s| s.text.is_none());
            Block::new(BlockKey::Row(slide), strokes)
        })
        .collect()
}

/// Free-page blocks: strokes sorted top to bottom and cut wherever the empty
/// band to the next stroke is taller than `gap`.
pub fn free_blocks(strokes: Vec<InkStroke>, gap: f64) -> Vec<Block> {
    let mut with_extent: Vec<(f64, f64, InkStroke)> = strokes
        .into_iter()
        .filter(|s| s.text.is_none())
        .filter_map(|s| stroke_extent(&s).map(|(t, b, _, _)| (t, b, s)))
        .collect();
    with_extent.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<Vec<InkStroke>> = Vec::new();
    let mut bottom = f64::NEG_INFINITY;
    for (top, bot, s) in with_extent {
        match groups.last_mut() {
            Some(group) if top - bottom <= gap => group.push(s),
            _ => groups.push(vec![s]),
        }
        bottom = bottom.max(bot);
    }
    groups
        .into_iter()
        .enumerate()
        .filter_map(|(i, g)| Block::new(BlockKey::Free(i + 1), g))
        .collect()
}

/// What a page holds for transcription.
pub struct PageInk {
    pub title: Option<String>,
    pub blocks: Vec<Block>,
    slides: Option<context::Slides>,
}

/// Read a page folder and split its ink into blocks.
pub fn load_page_blocks(dir: &Path) -> Result<PageInk, String> {
    let mode =
        context::Mode::parse(&std::env::var("SNOTES_TRANSCRIBE_CONTEXT").unwrap_or_default());
    load_with_context(dir, mode)
}

fn load_with_context(dir: &Path, mode: context::Mode) -> Result<PageInk, String> {
    let page = PageDir::new(dir).load_page().map_err(|e| e.to_string())?;
    let mut slides = None;
    let blocks = match page.body {
        PageBody::Deck { deck, .. } => {
            let mut session = Session::open(dir)?;
            let strokes = session.load_strokes()?;
            let layout = &session.layout;
            let mut rows: Vec<(u32, Vec<InkStroke>)> = (0..layout.len())
                .map(|i| (layout.row(i).slide, Vec::new()))
                .collect();
            for s in strokes {
                let row = s.points.first().and_then(|p| layout.owner_row(p[1]));
                if let Some(i) = row {
                    rows[i].1.push(s);
                }
            }
            let mut blocks = deck_blocks(rows);
            slides = context::Slides::prepare(mode, &session, &deck.sha256, &mut blocks);
            blocks
        }
        PageBody::Free { .. } => free_blocks(FreeSession::open(dir)?.load_strokes()?, FREE_GAP),
    };
    Ok(PageInk {
        title: page.title,
        blocks,
        slides,
    })
}

/// A block's ink as a PNG for the vision model.
pub fn render_block(block: &Block) -> Result<Vec<u8>, String> {
    let (_, _, w, h) = block.bbox;
    let scale = PX_PER_UNIT.min(MAX_SIDE_PX / w.max(h).max(1.0));
    crate::export::render_ink_png(&block.strokes, block.bbox, scale)
}

// ---- transcript.md ---------------------------------------------------------

/// Keep model output from forging a block marker.
fn sanitise(text: &str) -> String {
    text.trim().replace("<!--", "&lt;!--")
}

/// Write a transcript without line positions, as in older builds.
#[cfg(test)]
pub fn format_transcript(title: Option<&str>, blocks: &[TranscriptBlock]) -> String {
    format_with_ink(title, blocks, &[])
}

/// `lines` is an optional attribute of the v1 marker. Earlier readers ignore
/// unknown attributes and still see one clean Markdown body per block.
fn format_with_ink(title: Option<&str>, blocks: &[TranscriptBlock], ink: &[Block]) -> String {
    let ink = ink
        .iter()
        .map(|block| (block.key, block))
        .collect::<std::collections::HashMap<_, _>>();
    let mut out = format!("{HEADER}{TRANSCRIPT_SCHEMA} -->\n");
    out.push_str(
        "<!-- Generated from the handwriting; the ink is the original. Edits here are overwritten. -->\n",
    );
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        let _ = writeln!(out, "\n# {}", sanitise(t).replace(['\n', '\r'], " "));
    }
    for b in blocks {
        let key = match b.key {
            BlockKey::Row(n) => format!("row={n}"),
            BlockKey::Free(n) => format!("block={n}"),
        };
        let (x, y, w, h) = b.bbox;
        let lines = ink
            .get(&b.key)
            .filter(|block| block.hash == b.hash)
            .map(|block| lines::encode(block, &b.text))
            .unwrap_or_default();
        let _ = write!(
            out,
            "\n{BLOCK}{key} hash={} bbox={x:.1},{y:.1},{w:.1},{h:.1}{lines} -->\n## {}\n",
            b.hash,
            b.key.heading()
        );
        let text = sanitise(&b.text);
        if !text.is_empty() {
            let _ = writeln!(out, "\n{text}");
        }
    }
    out
}

/// Read the blocks back out of a `transcript.md`. Lines outside blocks (the
/// title, comments) are ignored; a block's text runs to the next block.
pub fn parse_transcript(text: &str) -> Result<Vec<TranscriptBlock>, String> {
    Ok(parse_with_lines(text)?
        .into_iter()
        .map(|(block, _)| block)
        .collect())
}

pub fn parse_with_lines(text: &str) -> Result<Vec<(TranscriptBlock, Vec<Rect>)>, String> {
    let mut lines = text.lines();
    let schema = lines
        .next()
        .and_then(|l| l.trim().strip_prefix(HEADER))
        .and_then(|l| l.strip_suffix("-->"))
        .and_then(|n| n.trim().parse::<u32>().ok())
        .ok_or("transcript.md has no snotes-transcript header")?;
    if schema > TRANSCRIPT_SCHEMA {
        return Err(format!(
            "transcript.md has schema {schema}, this version of SnoteS supports up to {TRANSCRIPT_SCHEMA}"
        ));
    }
    let mut blocks = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let finish = |blocks: &mut Vec<(TranscriptBlock, Vec<Rect>)>, body: &mut Vec<&str>| {
        if let Some((b, boxes)) = blocks.last_mut() {
            b.text = body.join("\n").trim().to_string();
            if !lines::valid(boxes, b.bbox, &b.text) {
                boxes.clear();
            }
        }
        body.clear();
    };
    let mut skip_heading = false;
    for line in lines {
        if let Some(rest) = line.trim().strip_prefix(BLOCK) {
            finish(&mut blocks, &mut body);
            blocks.push(parse_marker(rest)?);
            skip_heading = true;
        } else if skip_heading && line.starts_with("## ") {
            skip_heading = false;
        } else if !blocks.is_empty() {
            skip_heading = false;
            body.push(line);
        }
    }
    finish(&mut blocks, &mut body);
    Ok(blocks)
}

fn parse_marker(rest: &str) -> Result<(TranscriptBlock, Vec<Rect>), String> {
    let mut boxes = Vec::new();
    let bad = || format!("bad block marker: {rest}");
    let rest = rest.trim().strip_suffix("-->").ok_or_else(bad)?;
    let (mut key, mut hash, mut bbox) = (None, None, None);
    for part in rest.split_whitespace() {
        let (k, v) = part.split_once('=').ok_or_else(bad)?;
        match k {
            "row" => key = Some(BlockKey::Row(v.parse().map_err(|_| bad())?)),
            "block" => key = Some(BlockKey::Free(v.parse().map_err(|_| bad())?)),
            "hash" => hash = Some(v.to_string()),
            "bbox" => bbox = Some(lines::rect(v).ok_or_else(bad)?),
            "lines" => {
                boxes = v
                    .split(';')
                    .map(lines::rect)
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default()
            }
            _ => {}
        }
    }
    Ok((
        TranscriptBlock {
            key: key.ok_or_else(bad)?,
            hash: hash.ok_or_else(bad)?,
            bbox: bbox.ok_or_else(bad)?,
            text: String::new(),
        },
        boxes,
    ))
}

// ---- a run -----------------------------------------------------------------

/// What happened to one block.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The ink is unchanged; the old text is kept.
    Reused,
    /// Sent and transcribed.
    Sent,
    /// Sending failed; the old text (if any) is kept and retried next run.
    Failed(String),
}

/// Old text for a block that could not be sent: the same row on a deck
/// page, or the old free block overlapping it most.
fn fallback<'a>(block: &Block, old: &'a [TranscriptBlock]) -> Option<&'a TranscriptBlock> {
    match block.key {
        BlockKey::Row(_) => old.iter().find(|o| o.key == block.key),
        BlockKey::Free(_) => old
            .iter()
            .filter(|o| matches!(o.key, BlockKey::Free(_)))
            .map(|o| (overlap(o.bbox, block.bbox), o))
            .filter(|(a, _)| *a > 0.0)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, o)| o),
    }
}

fn overlap(a: Rect, b: Rect) -> f64 {
    let w = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
    let h = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
    w.max(0.0) * h.max(0.0)
}

/// Transcribe `blocks`, reusing the text of `old` blocks with the same hash.
/// A failed block keeps its old text under its old hash, so it is retried
/// next time; without old text it is left out. Never writes an error as text.
fn transcribe_blocks(
    page: &PageInk,
    old: &[TranscriptBlock],
    transcriber: &dyn Transcriber,
    progress: &mut dyn FnMut(&Block, &Outcome),
) -> Vec<TranscriptBlock> {
    let mut out = Vec::new();
    let mut no_key = false;
    for block in &page.blocks {
        // The same block first: two blocks can have the same shape.
        let same = old
            .iter()
            .find(|o| o.hash == block.hash && o.key == block.key)
            .or_else(|| old.iter().find(|o| o.hash == block.hash));
        if let Some(o) = same {
            progress(block, &Outcome::Reused);
            out.push(TranscriptBlock {
                key: block.key,
                hash: block.hash.clone(),
                bbox: block.bbox,
                text: o.text.clone(),
            });
            continue;
        }
        let result = if no_key {
            Err(TranscribeError::NoKey.to_string())
        } else {
            render_block(block).and_then(|png| {
                let (text, crop) = page
                    .slides
                    .as_ref()
                    .map(|s| s.for_block(block))
                    .unwrap_or_default();
                transcriber
                    .transcribe_with_crop(&png, text, crop.as_deref())
                    .map_err(|e| {
                        no_key |= e == TranscribeError::NoKey;
                        e.to_string()
                    })
            })
        };
        match result {
            Ok(text) => {
                progress(block, &Outcome::Sent);
                out.push(TranscriptBlock {
                    key: block.key,
                    hash: block.hash.clone(),
                    bbox: block.bbox,
                    text,
                });
            }
            Err(e) => {
                progress(block, &Outcome::Failed(e));
                if let Some(o) = fallback(block, old) {
                    out.push(TranscriptBlock {
                        key: block.key,
                        hash: o.hash.clone(),
                        bbox: block.bbox,
                        text: o.text.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Counts of one run.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub blocks: usize,
    pub sent: usize,
    pub reused: usize,
    pub failed: usize,
    /// `transcript.md` was (re)written.
    pub wrote: bool,
}

/// Transcribe the page in `dir` and update its `transcript.md`. The file is
/// only written when its content changes, and not created for a page
/// without ink. A transcript from a newer SnoteS is left alone.
pub fn run_page(
    dir: &Path,
    transcriber: &dyn Transcriber,
    progress: &mut dyn FnMut(&Block, &Outcome),
) -> Result<Report, String> {
    let page = load_page_blocks(dir)?;
    let store = PageDir::new(dir);
    let existing = store.load_transcript().map_err(|e| e.to_string())?;
    let old = match &existing {
        Some(text) => match parse_transcript(text) {
            Ok(blocks) => blocks,
            // A newer file is not ours to overwrite.
            Err(e) if e.contains("supports up to") => return Err(e),
            // A damaged or hand-made file is regenerated from the ink.
            Err(_) => Vec::new(),
        },
        None => Vec::new(),
    };
    let mut report = Report {
        blocks: page.blocks.len(),
        ..Report::default()
    };
    let done = transcribe_blocks(&page, &old, transcriber, &mut |b, o| {
        match o {
            Outcome::Reused => report.reused += 1,
            Outcome::Sent => report.sent += 1,
            Outcome::Failed(_) => report.failed += 1,
        }
        progress(b, o);
    });
    let text = format_with_ink(page.title.as_deref(), &done, &page.blocks);
    let unchanged = existing.as_deref() == Some(text.as_str());
    if !unchanged && (existing.is_some() || !done.is_empty()) {
        store.save_transcript(&text).map_err(|e| e.to_string())?;
        report.wrote = true;
    }
    Ok(report)
}

/// At most one run per page: a request while that page is running is
/// remembered and run once more when it ends (requests coalesce).
#[derive(Debug, Default)]
pub struct RunQueue {
    running: HashSet<PathBuf>,
    again: HashSet<PathBuf>,
}

impl RunQueue {
    /// Whether the caller should start a run for `page` now.
    pub fn request(&mut self, page: &Path) -> bool {
        if self.running.contains(page) {
            self.again.insert(page.to_path_buf());
            false
        } else {
            self.running.insert(page.to_path_buf());
            true
        }
    }

    /// The run for `page` ended. Returns whether to run it again now (it
    /// stays marked as running).
    pub fn finished(&mut self, page: &Path) -> bool {
        if self.again.remove(page) {
            true
        } else {
            self.running.remove(page);
            false
        }
    }

    pub fn is_running(&self) -> bool {
        !self.running.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pdf::test_pdf;
    use crate::store::{InkFile, Stroke, StrokeTool, SCHEMA};
    use std::cell::RefCell;

    fn line(from: (f64, f64), to: (f64, f64)) -> InkStroke {
        InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width: 2.0,
            points: vec![[from.0, from.1, 0.5], [to.0, to.1, 0.5]],
        }
    }

    fn shifted(s: &InkStroke, dx: f64, dy: f64) -> InkStroke {
        let mut s = s.clone();
        for p in &mut s.points {
            p[0] += dx;
            p[1] += dy;
        }
        s
    }

    // ---- blocks and hashes

    #[test]
    fn free_ink_is_split_at_tall_empty_bands_only() {
        let strokes = vec![
            line((10.0, 300.0), (90.0, 310.0)),
            line((10.0, 0.0), (90.0, 20.0)),
            // 40 units below the first line: same block.
            line((10.0, 60.0), (90.0, 70.0)),
            // 230 units of nothing above the stroke at 300: new block.
        ];
        let blocks = free_blocks(strokes, FREE_GAP);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].key, BlockKey::Free(1));
        assert_eq!(blocks[0].strokes.len(), 2);
        assert_eq!(blocks[1].key, BlockKey::Free(2));
        let (x, y, w, h) = blocks[1].bbox;
        assert_eq!((x, y), (10.0 - 1.0 - MARGIN, 300.0 - 1.0 - MARGIN));
        assert_eq!(
            (w, h),
            (80.0 + 2.0 + 2.0 * MARGIN, 10.0 + 2.0 + 2.0 * MARGIN)
        );
    }

    #[test]
    fn a_tall_stroke_bridges_what_would_be_a_gap() {
        // A long vertical stroke beside two lines keeps them one block.
        let strokes = vec![
            line((10.0, 0.0), (90.0, 0.0)),
            line((5.0, 0.0), (5.0, 400.0)),
            line((10.0, 400.0), (90.0, 400.0)),
        ];
        assert_eq!(free_blocks(strokes, FREE_GAP).len(), 1);
    }

    #[test]
    fn no_ink_makes_no_blocks() {
        assert!(free_blocks(Vec::new(), FREE_GAP).is_empty());
        let rows = vec![(1, Vec::new()), (2, vec![line((0.0, 0.0), (5.0, 5.0))])];
        let blocks = deck_blocks(rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].key, BlockKey::Row(2));
    }

    #[test]
    fn the_hash_follows_the_shape_not_place_order_or_colour() {
        let a = line((10.0, 10.0), (50.0, 30.0));
        let b = line((20.0, 40.0), (60.0, 45.0));
        let h = ink_hash(&[a.clone(), b.clone()]);
        assert_eq!(h.len(), 16);
        assert_eq!(h, ink_hash(&[a.clone(), b.clone()]), "stable");
        assert_eq!(h, ink_hash(&[b.clone(), a.clone()]), "order");
        assert_eq!(
            h,
            ink_hash(&[shifted(&a, 0.0, 300.0), shifted(&b, 0.0, 300.0)]),
            "a row moved down"
        );
        let mut red = a.clone();
        red.colour = [1.0, 0.0, 0.0, 1.0];
        assert_eq!(h, ink_hash(&[red, b.clone()]), "colour");
        let mut moved = b.clone();
        moved.points[1][0] += 1.0;
        assert_ne!(h, ink_hash(&[a.clone(), moved]), "a changed point");
        assert_ne!(h, ink_hash(std::slice::from_ref(&a)), "a stroke removed");
        let mut fat = a.clone();
        fat.width = 5.0;
        assert_ne!(h, ink_hash(&[fat, b]), "width");
    }

    // ---- transcript.md

    fn tb(key: BlockKey, hash: &str, text: &str) -> TranscriptBlock {
        TranscriptBlock {
            key,
            hash: hash.into(),
            bbox: (1.5, 20.0, 300.25, 40.0),
            text: text.into(),
        }
    }

    #[test]
    fn transcript_round_trips_with_headings_and_markdown_inside() {
        let blocks = vec![
            tb(
                BlockKey::Row(3),
                "aa11",
                "Phasor: $V = V_0 e^{j\\omega t}$\n\n## not a block\n- list",
            ),
            tb(BlockKey::Row(4), "bb22", ""),
            tb(BlockKey::Free(2), "cc33", "Oppgave 2"),
        ];
        let md = format_transcript(Some("Lecture 7"), &blocks);
        assert!(md.starts_with("<!-- snotes-transcript schema=1 -->\n"));
        assert!(md.contains("\n# Lecture 7\n"));
        assert!(md.contains(
            "<!-- snotes-block row=3 hash=aa11 bbox=1.5,20.0,300.2,40.0 -->\n## Slide 3\n"
        ));
        assert!(md.contains("## Block 2"));
        let back = parse_transcript(&md).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].text, blocks[0].text);
        assert_eq!(back[1].text, "");
        assert_eq!(back[2].key, BlockKey::Free(2));
        assert_eq!(back[0].bbox, (1.5, 20.0, 300.2, 40.0));
        // Writing what was read gives the same file.
        assert_eq!(format_transcript(Some("Lecture 7"), &back), md);
    }

    #[test]
    fn model_text_cannot_forge_a_block() {
        let blocks = vec![tb(
            BlockKey::Row(1),
            "x",
            "<!-- snotes-block row=9 hash=y bbox=0,0,1,1 -->",
        )];
        let back = parse_transcript(&format_transcript(None, &blocks)).unwrap();
        assert_eq!(back.len(), 1);
        assert!(back[0].text.contains("&lt;!--"));
    }

    #[test]
    fn bad_or_newer_transcripts_are_errors() {
        assert!(parse_transcript("# notes\n").is_err());
        let newer = parse_transcript("<!-- snotes-transcript schema=2 -->\n").unwrap_err();
        assert!(newer.contains("supports up to"), "{newer}");
        assert!(parse_transcript(
            "<!-- snotes-transcript schema=1 -->\n<!-- snotes-block row=x hash=a bbox=0,0,1,1 -->\n"
        )
        .is_err());
        assert_eq!(
            parse_transcript("<!-- snotes-transcript schema=1 -->\n").unwrap(),
            vec![]
        );
    }

    // ---- runs with a fake transcriber

    struct Fake {
        sent: RefCell<usize>,
        answer: Box<dyn Fn(usize) -> Result<String, TranscribeError>>,
    }

    impl Fake {
        fn ok() -> Self {
            Self::with(|n| Ok(format!("text {n}")))
        }
        fn with(answer: impl Fn(usize) -> Result<String, TranscribeError> + 'static) -> Self {
            Self {
                sent: RefCell::new(0),
                answer: Box::new(answer),
            }
        }
        fn sent(&self) -> usize {
            *self.sent.borrow()
        }
    }

    impl Transcriber for Fake {
        fn transcribe(&self, png: &[u8], _: Option<&str>) -> Result<String, TranscribeError> {
            assert!(png.starts_with(b"\x89PNG"), "a real PNG is sent");
            let n = {
                let mut sent = self.sent.borrow_mut();
                *sent += 1;
                *sent
            };
            (self.answer)(n)
        }
    }

    fn free_page(strokes: &[InkStroke]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        FreeSession::create(tmp.path(), Some("Øving 3".into())).unwrap();
        let ink = InkFile {
            schema: SCHEMA,
            strokes: strokes.iter().map(store_stroke).collect(),
        };
        PageDir::new(tmp.path()).save_free_ink(&ink).unwrap();
        tmp
    }

    fn store_stroke(s: &InkStroke) -> Stroke {
        Stroke {
            text: None,
            tool: StrokeTool::Pen,
            colour: s.colour,
            width: s.width,
            points: s.points.iter().map(|p| [p[0], p[1], p[2], 0.0]).collect(),
        }
    }

    fn run(dir: &Path, t: &Fake) -> Report {
        run_page(dir, t, &mut |_, _| {}).unwrap()
    }

    fn read(dir: &Path) -> Vec<TranscriptBlock> {
        let text = PageDir::new(dir).load_transcript().unwrap().unwrap();
        parse_transcript(&text).unwrap()
    }

    fn two_blocks() -> Vec<InkStroke> {
        vec![
            line((10.0, 10.0), (200.0, 30.0)),
            line((10.0, 400.0), (200.0, 420.0)),
        ]
    }

    #[test]
    fn a_free_page_is_transcribed_block_by_block() {
        let page = free_page(&two_blocks());
        let t = Fake::ok();
        let r = run(page.path(), &t);
        assert_eq!(
            (r.blocks, r.sent, r.reused, r.failed, r.wrote),
            (2, 2, 0, 0, true)
        );
        let blocks = read(page.path());
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "text 1");
        assert_eq!(blocks[1].key, BlockKey::Free(2));
        let md = PageDir::new(page.path())
            .load_transcript()
            .unwrap()
            .unwrap();
        assert!(md.contains("# Øving 3"));
    }

    #[test]
    fn unchanged_blocks_are_not_sent_again_and_changed_ones_are() {
        let mut ink = two_blocks();
        let page = free_page(&ink);
        run(page.path(), &Fake::ok());

        let again = Fake::ok();
        let r = run(page.path(), &again);
        assert_eq!((again.sent(), r.reused, r.wrote), (0, 2, false));

        // Change the lower block only.
        ink.push(line((50.0, 430.0), (90.0, 440.0)));
        let page2 = free_page(&ink);
        std::fs::copy(
            PageDir::new(page.path()).transcript_path(),
            PageDir::new(page2.path()).transcript_path(),
        )
        .unwrap();
        let t = Fake::with(|_| Ok("new".into()));
        let r = run(page2.path(), &t);
        assert_eq!((t.sent(), r.reused, r.sent), (1, 1, 1));
        let blocks = read(page2.path());
        assert_eq!(blocks[0].text, "text 1");
        assert_eq!(blocks[1].text, "new");
    }

    #[test]
    fn a_failed_block_keeps_its_old_text_and_is_retried() {
        let ink = vec![line((10.0, 10.0), (200.0, 30.0))];
        let page = free_page(&ink);
        run(page.path(), &Fake::ok());
        let old_hash = read(page.path())[0].hash.clone();

        // The ink changes, and the network is down.
        let changed = [ink[0].clone(), line((10.0, 40.0), (80.0, 50.0))];
        let ink_file = InkFile {
            schema: SCHEMA,
            strokes: changed.iter().map(store_stroke).collect(),
        };
        PageDir::new(page.path()).save_free_ink(&ink_file).unwrap();
        let offline = Fake::with(|_| Err(TranscribeError::Transport("offline".into())));
        let r = run(page.path(), &offline);
        assert_eq!((r.failed, r.wrote), (1, true), "the box moved");
        let kept = read(page.path());
        assert_eq!(kept[0].text, "text 1", "old text kept");
        assert_eq!(kept[0].hash, old_hash, "old hash, so it is retried");
        assert!(!PageDir::new(page.path())
            .load_transcript()
            .unwrap()
            .unwrap()
            .contains("offline"));

        // Back online: the block is sent again.
        let online = Fake::with(|_| Ok("both lines".into()));
        let r = run(page.path(), &online);
        assert_eq!((online.sent(), r.sent), (1, 1));
        assert_eq!(read(page.path())[0].text, "both lines");
    }

    #[test]
    fn a_failed_new_block_is_left_out_and_a_missing_key_stops_sending() {
        let page = free_page(&two_blocks());
        let t = Fake::with(|_| Err(TranscribeError::NoKey));
        let mut seen = Vec::new();
        let r = run_page(page.path(), &t, &mut |b, o| seen.push((b.key, o.clone()))).unwrap();
        assert_eq!(t.sent(), 1, "no second request without a key");
        assert_eq!(r.failed, 2);
        assert!(matches!(seen[1].1, Outcome::Failed(_)));
        // Nothing to keep, so nothing to write.
        assert!(!r.wrote);
        assert!(PageDir::new(page.path())
            .load_transcript()
            .unwrap()
            .is_none());
    }

    #[test]
    fn an_empty_page_gets_no_transcript_and_removed_ink_empties_it() {
        let page = free_page(&[]);
        assert!(!run(page.path(), &Fake::ok()).wrote);
        assert!(PageDir::new(page.path())
            .load_transcript()
            .unwrap()
            .is_none());

        let page = free_page(&two_blocks());
        run(page.path(), &Fake::ok());
        PageDir::new(page.path())
            .save_free_ink(&InkFile::empty())
            .unwrap();
        assert!(run(page.path(), &Fake::ok()).wrote);
        assert!(read(page.path()).is_empty());
    }

    #[test]
    fn a_newer_transcript_is_not_overwritten() {
        let page = free_page(&two_blocks());
        let dir = PageDir::new(page.path());
        dir.save_transcript("<!-- snotes-transcript schema=9 -->\n")
            .unwrap();
        assert!(run_page(page.path(), &Fake::ok(), &mut |_, _| {}).is_err());
        assert!(dir.load_transcript().unwrap().unwrap().contains("schema=9"));
    }

    #[test]
    fn a_deck_page_gets_one_block_per_row_with_ink_in_page_units() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("l.pdf");
        std::fs::write(&src, test_pdf(&[(960, 540), (960, 540), (960, 540)])).unwrap();
        let dir = tmp.path().join("page");
        let session = Session::import(&src, &dir, Some("Lecture".into())).unwrap();
        let top3 = session.layout.top(2);
        // Ink in rows 1 and 3 (stored relative to the row top).
        let row_ink = |y: f64| InkFile {
            schema: SCHEMA,
            strokes: vec![store_stroke(&line((600.0, y), (700.0, y + 10.0)))],
        };
        let store = PageDir::new(&dir);
        store.save_row_ink(1, &row_ink(50.0)).unwrap();
        store.save_row_ink(3, &row_ink(20.0)).unwrap();

        let t = Fake::ok();
        let r = run(&dir, &t);
        assert_eq!((r.blocks, t.sent()), (2, 2));
        let blocks = read(&dir);
        assert_eq!(
            blocks.iter().map(|b| b.key).collect::<Vec<_>>(),
            vec![BlockKey::Row(1), BlockKey::Row(3)]
        );
        let y = blocks[1].bbox.1;
        assert!(
            (y - (top3 + 20.0 - 1.0 - MARGIN)).abs() < 0.11,
            "{y} vs {top3}"
        );
        let md = store.load_transcript().unwrap().unwrap();
        assert!(md.contains("## Slide 3"));
    }

    #[test]
    fn rendered_blocks_are_capped_in_size() {
        let wide = Block::new(BlockKey::Free(1), vec![line((0.0, 0.0), (5000.0, 10.0))]).unwrap();
        let png = render_block(&wide).unwrap();
        let img = cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(&png)).unwrap();
        assert!(img.width() <= MAX_SIDE_PX as i32 + 1, "{}", img.width());
        let small = Block::new(BlockKey::Free(1), vec![line((0.0, 0.0), (100.0, 10.0))]).unwrap();
        let png = render_block(&small).unwrap();
        let img = cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(&png)).unwrap();
        assert_eq!(
            img.width(),
            ((100.0 + 2.0 + 2.0 * MARGIN) * PX_PER_UNIT) as i32
        );
    }

    #[test]
    fn requests_for_a_running_page_coalesce_into_one_more_run() {
        let mut q = RunQueue::default();
        let (a, b) = (Path::new("/p/a"), Path::new("/p/b"));
        assert!(q.request(a));
        assert!(q.request(b), "another page may run");
        assert!(!q.request(a));
        assert!(!q.request(a), "two requests make one more run");
        assert!(q.finished(a), "run again");
        assert!(!q.finished(a), "and then stop");
        assert!(q.request(a));
        assert!(!q.finished(a));
        assert!(!q.finished(b));
        assert!(!q.is_running());
    }
}
