//! Read typed boxes directly. They don't need, or opt into, handwriting OCR.
use crate::store::{PageBody, PageDir, Stroke};
use crate::transcript::Rect;
use std::path::Path;

pub struct BoxText {
    pub slide: Option<u32>,
    pub bbox: Rect,
    pub content: String,
}

fn collect(strokes: Vec<Stroke>, slide: Option<u32>, top: f64, boxes: &mut Vec<BoxText>) {
    for stroke in strokes {
        let Some(text) = stroke.text else {
            continue;
        };
        let Some(first) = stroke.points.first() else {
            continue;
        };
        let (mut x, mut y, mut right, mut bottom) = (first[0], first[1], first[0], first[1]);
        for p in &stroke.points {
            x = x.min(p[0]);
            y = y.min(p[1]);
            right = right.max(p[0]);
            bottom = bottom.max(p[1]);
        }
        boxes.push(BoxText {
            slide,
            bbox: (x, top + y, (right - x).max(1.), (bottom - y).max(1.)),
            content: text.content,
        });
    }
}

/// Parse only ink files containing text, and only load PDF geometry if we
/// actually need to convert a row's coordinates to a page highlight.
pub fn read(path: &Path, body: &PageBody) -> Vec<BoxText> {
    let dir = PageDir::new(path);
    let mut boxes = Vec::new();
    let files: Vec<_> = std::fs::read_dir(path.join("ink"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|f| {
            let name = f.file_name();
            let name = name.to_string_lossy();
            (name.starts_with("row-") || name == "free.json")
                && name.ends_with(".json")
                && !name.contains(".sync-conflict-")
        })
        .filter_map(|f| {
            let data = std::fs::read_to_string(f.path()).ok()?;
            data.contains("\"text\"").then(|| f.file_name())
        })
        .collect();
    if files.is_empty() {
        return boxes;
    }
    match body {
        PageBody::Free { .. } => {
            if let Ok(ink) = dir.load_free_ink() {
                collect(ink.strokes, None, 0., &mut boxes);
            }
        }
        PageBody::Deck { rows, .. } => {
            let session = crate::session::Session::open(path).ok();
            for (i, row) in rows.iter().enumerate() {
                let name = format!("row-{:04}.json", row.slide);
                if !files.iter().any(|f| f == name.as_str()) {
                    continue;
                }
                if let Ok(ink) = dir.load_row_ink(row.slide) {
                    let top = session
                        .as_ref()
                        .filter(|s| i < s.layout.len())
                        .map_or(0., |s| s.layout.top(i));
                    collect(ink.strokes, Some(row.slide), top, &mut boxes);
                }
            }
        }
    }
    boxes.sort_by(|a, b| a.bbox.1.total_cmp(&b.bbox.1));
    boxes
}
