//! The text on each slide of a deck, for search, chat and as context for
//! transcription. Part of the engine adapter: it uses hayro, the PDF library
//! rnote renders with, and nothing else touches hayro's interpreter.
//!
//! hayro calls it experimental: glyphs without a Unicode mapping are skipped,
//! and spaces are guessed from the gaps between glyphs.

use hayro::hayro_interpret::font::Glyph;
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image,
    InterpreterSettings, Paint, PathDrawMode, SoftMask,
};
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::kurbo::{Affine, BezPath, Point, Rect};

/// One glyph as it was placed: its origin in PDF points (y up) and its size.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedGlyph {
    pub x: f64,
    pub y: f64,
    pub size: f64,
    /// How far the pen moves after this glyph, in points.
    pub advance: f64,
    pub text: String,
}

#[derive(Default)]
struct Collector {
    glyphs: Vec<PlacedGlyph>,
}

impl Device<'_> for Collector {
    fn set_soft_mask(&mut self, _: Option<SoftMask<'_>>) {}
    fn set_blend_mode(&mut self, _: BlendMode) {}
    fn draw_path(&mut self, _: &BezPath, _: Affine, _: &Paint<'_>, _: &PathDrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
    fn draw_glyph(
        &mut self,
        glyph: &Glyph<'_>,
        transform: Affine,
        glyph_transform: Affine,
        _: &Paint<'_>,
        _: &GlyphDrawMode,
    ) {
        let Some(unicode) = glyph.as_unicode() else {
            return;
        };
        let text = match unicode {
            BfString::Char(c) => c.to_string(),
            BfString::String(s) => s,
        };
        let full = transform * glyph_transform;
        let origin = full * Point::ORIGIN;
        // hayro draws glyphs in a 1000-unit em square: the transformed
        // height of that square is the font size on the page.
        let up = full * Point::new(0.0, 1000.0);
        let size = ((up.x - origin.x).powi(2) + (up.y - origin.y).powi(2)).sqrt();
        let size = if size.is_finite() && size > 0.0 {
            size
        } else {
            1.0
        };
        let advance = match glyph {
            Glyph::Outline(g) => g.advance_width().map(|w| {
                let end = full * Point::new(f64::from(w), 0.0);
                ((end.x - origin.x).powi(2) + (end.y - origin.y).powi(2)).sqrt()
            }),
            Glyph::Type3(_) => None,
        }
        .filter(|a| a.is_finite() && *a > 0.0)
        .unwrap_or(0.6 * size);
        self.glyphs.push(PlacedGlyph {
            x: origin.x,
            y: origin.y,
            size,
            advance,
            text,
        });
    }
    fn draw_image(&mut self, _: Image<'_, '_>, _: Affine) {}
    fn pop_clip_path(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// The text of every page of `pdf`, one string per page, lines separated by
/// newlines. A page without extractable text gives an empty string.
pub fn slide_texts(pdf: &[u8]) -> Result<Vec<String>, String> {
    let doc = Pdf::new(std::sync::Arc::new(pdf.to_vec()))
        .map_err(|e| format!("not a readable PDF: {e:?}"))?;
    let mut out = Vec::new();
    for page in doc.pages().iter() {
        let mut context = Context::new(
            Affine::IDENTITY,
            Rect::new(0.0, 0.0, 1.0, 1.0),
            doc.xref(),
            InterpreterSettings::default(),
        );
        let mut collector = Collector::default();
        interpret_page(page, &mut context, &mut collector);
        out.push(assemble(collector.glyphs));
    }
    Ok(out)
}

/// Glyphs to lines of text: glyphs whose baselines are within half a font
/// size of each other share a line; lines run top to bottom, glyphs left to
/// right, and a gap after a glyph's advance wider than a fifth of the font
/// size becomes a space.
pub(crate) fn assemble(mut glyphs: Vec<PlacedGlyph>) -> String {
    glyphs.retain(|g| g.x.is_finite() && g.y.is_finite());
    // Top of the page first (PDF y points up).
    glyphs.sort_by(|a, b| b.y.total_cmp(&a.y));
    let mut lines: Vec<Vec<PlacedGlyph>> = Vec::new();
    for glyph in glyphs {
        match lines.last_mut() {
            Some(line) if (line[0].y - glyph.y).abs() <= 0.5 * line[0].size.max(glyph.size) => {
                line.push(glyph)
            }
            _ => lines.push(vec![glyph]),
        }
    }
    let mut text = Vec::new();
    for mut line in lines {
        line.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut s = String::new();
        let mut prev: Option<&PlacedGlyph> = None;
        for g in &line {
            if let Some(p) = prev {
                if g.x - (p.x + p.advance) > 0.2 * p.size.max(g.size) && !s.ends_with(' ') {
                    s.push(' ');
                }
            }
            s.push_str(&g.text);
            prev = Some(g);
        }
        let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            text.push(collapsed);
        }
    }
    text.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(x: f64, y: f64, text: &str) -> PlacedGlyph {
        PlacedGlyph {
            x,
            y,
            size: 10.0,
            advance: 5.0,
            text: text.into(),
        }
    }

    #[test]
    fn glyphs_become_lines_top_to_bottom_with_guessed_spaces() {
        let glyphs = vec![
            g(30.0, 100.0, "i"),
            g(0.0, 100.0, "H"),
            g(5.0, 100.0, "e"),
            g(10.0, 100.0, "j"),
            g(0.0, 200.0, "T"),
            g(5.0, 201.0, "o"),
            g(10.0, 199.0, "p"),
        ];
        assert_eq!(assemble(glyphs), "Top\nHej i");
    }

    #[test]
    fn explicit_spaces_are_not_doubled_and_blank_lines_vanish() {
        let glyphs = vec![
            g(0.0, 100.0, "a"),
            g(5.0, 100.0, " "),
            g(30.0, 100.0, "b"),
            g(0.0, 50.0, " "),
        ];
        assert_eq!(assemble(glyphs), "a b");
    }

    #[test]
    fn an_empty_page_has_no_text() {
        assert_eq!(assemble(Vec::new()), "");
    }

    /// A two-page PDF from cairo with real embedded fonts.
    fn cairo_pdf(pages: &[&[&str]]) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.pdf");
        {
            let surface = cairo::PdfSurface::new(400.0, 300.0, &path).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
            cr.set_font_size(18.0);
            for lines in pages {
                for (i, line) in lines.iter().enumerate() {
                    cr.move_to(20.0, 40.0 + 30.0 * i as f64);
                    cr.show_text(line).unwrap();
                }
                cr.show_page().unwrap();
            }
            surface.finish();
        }
        std::fs::read(&path).unwrap()
    }

    #[test]
    fn reads_the_text_of_each_page_of_a_real_pdf() {
        let pdf = cairo_pdf(&[&["Fasorer og impedans", "Hei verden"], &[], &["Side tre"]]);
        let texts = slide_texts(&pdf).unwrap();
        assert_eq!(texts.len(), 3);
        assert_eq!(texts[0], "Fasorer og impedans\nHei verden");
        assert_eq!(texts[1], "");
        assert_eq!(texts[2], "Side tre");
    }

    #[test]
    fn a_broken_pdf_is_an_error() {
        assert!(slide_texts(b"not a pdf").is_err());
    }
}
