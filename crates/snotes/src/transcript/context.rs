//! Optional context for a *changed* block. The handwriting is always the
//! first image. A second image is limited to the part of its own slide
//! overlapped by ink. Never render other rows or typed annotations here.

use super::{stroke_extent, Block, BlockKey, Rect, MAX_SIDE_PX, PX_PER_UNIT};
use crate::engine::{pdf, pdf_text};
use crate::session::Session;
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Default)]
pub(super) struct Mode {
    text: bool,
    crop: bool,
}

impl Mode {
    pub(super) fn parse(choice: &str) -> Self {
        let choice = choice.trim().to_ascii_lowercase();
        Self {
            text: matches!(choice.as_str(), "text" | "both"),
            crop: matches!(choice.as_str(), "crop" | "both"),
        }
    }
}

pub(super) struct Slides {
    mode: Mode,
    rects: HashMap<u32, Rect>,
    bytes: Arc<Vec<u8>>,
    renderer: Arc<pdf::Deck>,
    texts: OnceCell<Vec<String>>,
}

impl Slides {
    pub(super) fn prepare(
        mode: Mode,
        session: &Session,
        sha: &str,
        blocks: &mut [Block],
    ) -> Option<Self> {
        if !(mode.text || mode.crop) || blocks.is_empty() {
            return None;
        }
        let layout = &session.layout;
        let slides = Self {
            mode,
            rects: (0..layout.len())
                .map(|i| (layout.row(i).slide, layout.slide_rect(i)))
                .collect(),
            bytes: session.pdf(),
            renderer: session.renderer.clone(),
            texts: OnceCell::new(),
        };
        // The same ink on two different slides can have different meanings.
        // Use slide-local coordinates so growing an earlier row stays free.
        for block in blocks {
            let BlockKey::Row(n) = block.key else {
                continue;
            };
            let Some(rect) = slides.rects.get(&n) else {
                continue;
            };
            let crop = mode.crop && on_slide(&block.strokes, *rect);
            if !mode.text && !crop {
                continue;
            }
            let mut h = Sha256::new();
            h.update(block.hash.as_bytes());
            h.update(sha.as_bytes());
            h.update(n.to_le_bytes());
            h.update([mode.text as u8, crop as u8]);
            if crop {
                for v in [block.bbox.0 - rect.0, block.bbox.1 - rect.1, rect.2, rect.3] {
                    h.update(((v * 1000.).round() as i64).to_le_bytes());
                }
            }
            block.hash = h.finalize()[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
        }
        Some(slides)
    }

    /// Failure to extract context must not discard legible handwriting.
    pub(super) fn for_block(&self, block: &Block) -> (Option<&str>, Option<Vec<u8>>) {
        let BlockKey::Row(n) = block.key else {
            return (None, None);
        };
        let index = n as usize - 1;
        let text = if self.mode.text {
            self.texts
                .get_or_init(|| pdf_text::slide_texts(&self.bytes).unwrap_or_default())
                .get(index)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let crop = self
            .rects
            .get(&n)
            .filter(|rect| self.mode.crop && on_slide(&block.strokes, **rect))
            .and_then(|rect| self.crop(index, *rect, block.bbox).ok());
        (text, crop)
    }

    fn crop(&self, index: usize, rect: Rect, bbox: Rect) -> Result<Vec<u8>, String> {
        let (x, y, w, h) = rect;
        let left = x.max(bbox.0);
        let top = y.max(bbox.1);
        let width = (x + w).min(bbox.0 + bbox.2) - left;
        let height = (y + h).min(bbox.1 + bbox.3) - top;
        if width <= 0. || height <= 0. {
            return Err("no overlap".into());
        }
        let scale = PX_PER_UNIT.min(MAX_SIDE_PX / width.max(height));
        let slide = self.renderer.render(index, w, scale)?;
        let err = |e: cairo::Error| e.to_string();
        let surface = cairo::ImageSurface::create(
            cairo::Format::Rgb24,
            (width * scale).ceil() as i32,
            (height * scale).ceil() as i32,
        )
        .map_err(err)?;
        let cr = cairo::Context::new(&surface).map_err(err)?;
        cr.scale(scale, scale);
        cr.translate(-left, -top);
        crate::export::draw_image(&cr, &crate::export::to_surface(&slide)?, rect)?;
        let mut out = Vec::new();
        surface.write_to_png(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

fn on_slide(strokes: &[super::InkStroke], (x, y, w, h): Rect) -> bool {
    strokes
        .iter()
        .filter_map(stroke_extent)
        .any(|(t, b, l, r)| t < y + h && b > y && l < x + w && r > x)
}
