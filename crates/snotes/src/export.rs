//! PDF export of a deck page: A4 landscape pages, whole rows packed from the
//! top, width fitted to the ink so nothing is cut off. Slides become images,
//! ink becomes vector paths drawn by rnote's own brush renderer.

use crate::engine::ink::{draw_strokes, InkStroke};
use crate::engine::pdf;
use crate::layout::{DeckLayout, SLIDE_W};
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;

/// A4 landscape at 96 dpi, in document units.
pub const PAGE_W: f64 = 1123.0;
pub const PAGE_H: f64 = 794.0;
/// Points per document unit at scale 1 (96 dpi to 72 dpi).
const UNITS_TO_PT: f64 = 0.75;
/// Slide bitmap resolution, pixels per unit (about 190 dpi).
const SLIDE_PX_PER_UNIT: f64 = 2.0;

/// One exported page: the part of the document from `y0` to `y1`, drawn at
/// `scale` (1.0 unless ink reaches past the page width).
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    pub y0: f64,
    pub y1: f64,
    pub scale: f64,
}

/// Cut the document into pages. Whole rows share a page; a row taller than a
/// page is cut. Each page scales down just enough to fit its widest ink.
pub fn plan_pages(layout: &DeckLayout, strokes: &[InkStroke]) -> Vec<Band> {
    let boundaries = layout.boundaries();
    let total = layout.total_height();
    let mut bands = Vec::new();
    let mut y0 = 0.0;
    while y0 < total - 1e-9 {
        let limit = y0 + PAGE_H;
        let y1 = boundaries
            .iter()
            .copied()
            .filter(|b| *b > y0 + 1e-9 && *b <= limit + 1e-9)
            .fold(None, |best: Option<f64>, b| {
                Some(best.map_or(b, |x| x.max(b)))
            })
            .unwrap_or(limit.min(total));
        let right = rightmost_ink(strokes, y0, y1).max(PAGE_W);
        bands.push(Band {
            y0,
            y1,
            scale: PAGE_W / right,
        });
        y0 = y1;
    }
    bands
}

/// Right edge of the ink that falls in the band, including stroke width.
fn rightmost_ink(strokes: &[InkStroke], y0: f64, y1: f64) -> f64 {
    strokes
        .iter()
        .flat_map(|s| {
            s.points
                .iter()
                .filter(move |p| p[1] >= y0 - s.width && p[1] <= y1 + s.width)
                .map(move |p| p[0] + s.width / 2.0)
        })
        .fold(0.0, f64::max)
}

/// Write the page to a PDF file.
pub fn export_pdf(
    pdf_bytes: &[u8],
    layout: &DeckLayout,
    strokes: &[InkStroke],
    dest: &Path,
) -> Result<(), String> {
    let err = |e: cairo::Error| e.to_string();
    let bands = plan_pages(layout, strokes);
    let surface =
        cairo::PdfSurface::new(PAGE_W * UNITS_TO_PT, PAGE_H * UNITS_TO_PT, dest).map_err(err)?;
    let cr = cairo::Context::new(&surface).map_err(err)?;
    let mut slides: HashMap<u32, cairo::ImageSurface> = HashMap::new();

    for band in &bands {
        cr.save().map_err(err)?;
        let k = UNITS_TO_PT * band.scale;
        cr.scale(k, k);
        cr.translate(0.0, -band.y0);
        cr.rectangle(0.0, band.y0, PAGE_W / band.scale, band.y1 - band.y0);
        cr.clip();

        for i in 0..layout.len() {
            if layout.bottom(i) <= band.y0 || layout.top(i) >= band.y1 {
                continue;
            }
            let slide = layout.row(i).slide;
            let image = match slides.entry(slide) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    let bitmap = pdf::render_slide(
                        pdf_bytes,
                        slide as usize - 1,
                        SLIDE_W,
                        SLIDE_PX_PER_UNIT,
                    )?;
                    e.insert(to_surface(&bitmap)?)
                }
            };
            let (x, y, w, h) = layout.slide_rect(i);
            cr.save().map_err(err)?;
            cr.translate(x, y);
            cr.scale(w / f64::from(image.width()), h / f64::from(image.height()));
            cr.set_source_surface(image, 0.0, 0.0).map_err(err)?;
            cr.paint().map_err(err)?;
            cr.restore().map_err(err)?;
        }

        let in_band: Vec<InkStroke> = strokes
            .iter()
            .filter(|s| {
                let (lo, hi) = s.points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                    (lo.min(p[1]), hi.max(p[1]))
                });
                hi + s.width >= band.y0 && lo - s.width <= band.y1
            })
            .cloned()
            .collect();
        draw_strokes(&cr, &in_band)?;
        cr.restore().map_err(err)?;
        cr.show_page().map_err(err)?;
    }
    surface.finish();
    surface.status().map_err(err)
}

/// A slide bitmap as a cairo image (premultiplied ARGB in native byte order).
fn to_surface(bitmap: &pdf::SlideBitmap) -> Result<cairo::ImageSurface, String> {
    let (w, h) = (bitmap.pixel_width as i32, bitmap.pixel_height as i32);
    let stride = cairo::Format::ARgb32
        .stride_for_width(bitmap.pixel_width)
        .map_err(|e| e.to_string())?;
    let mut data = vec![0u8; stride as usize * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let src = (y * w as usize + x) * 4;
            let px = &bitmap.rgba_premultiplied[src..src + 4];
            let argb = u32::from(px[3]) << 24
                | u32::from(px[0]) << 16
                | u32::from(px[1]) << 8
                | u32::from(px[2]);
            let dst = y * stride as usize + x * 4;
            data[dst..dst + 4].copy_from_slice(&argb.to_ne_bytes());
        }
    }
    cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, w, h, stride)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ink::InkTool;
    use crate::engine::pdf::test_pdf;
    use crate::store::RowSpec;

    fn layout(extra: &[f64]) -> DeckLayout {
        let rows: Vec<RowSpec> = extra
            .iter()
            .enumerate()
            .map(|(i, e)| RowSpec {
                slide: i as u32 + 1,
                extra_height: *e,
            })
            .collect();
        DeckLayout::new(&rows, &vec![16.0 / 9.0; extra.len()]).unwrap()
    }

    fn line(from: (f64, f64), to: (f64, f64), width: f64) -> InkStroke {
        InkStroke {
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width,
            points: vec![[from.0, from.1, 0.5], [to.0, to.1, 0.5]],
        }
    }

    #[test]
    fn whole_rows_share_a_page() {
        let l = layout(&[0.0, 0.0, 0.0]);
        let bands = plan_pages(&l, &[]);
        assert_eq!(bands.len(), 2, "two rows fit a page, the third goes on");
        assert_eq!((bands[0].y0, bands[0].y1), (0.0, l.bottom(1)));
        assert_eq!((bands[1].y0, bands[1].y1), (l.bottom(1), l.total_height()));
        assert!(bands.iter().all(|b| b.scale == 1.0));
    }

    #[test]
    fn a_row_taller_than_a_page_is_cut() {
        let l = layout(&[1500.0, 0.0]);
        let bands = plan_pages(&l, &[]);
        assert!(bands.len() >= 3, "{bands:?}");
        assert_eq!(bands[0].y0, 0.0);
        for pair in bands.windows(2) {
            assert_eq!(pair[0].y1, pair[1].y0, "pages are contiguous");
        }
        assert_eq!(bands.last().unwrap().y1, l.total_height());
        assert!(bands.iter().all(|b| b.y1 - b.y0 <= PAGE_H + 1e-9));
    }

    #[test]
    fn nothing_to_export_makes_no_pages_for_an_empty_deck() {
        assert!(plan_pages(&layout(&[]), &[]).is_empty());
    }

    #[test]
    fn ink_past_the_page_width_scales_only_its_own_page() {
        let l = layout(&[0.0, 0.0, 0.0]);
        let far = line((1500.0, 100.0), (2000.0, 100.0), 4.0);
        let bands = plan_pages(&l, &[far]);
        assert!((bands[0].scale - PAGE_W / 2002.0).abs() < 1e-9, "{bands:?}");
        assert_eq!(bands[1].scale, 1.0, "the other page keeps full size");
    }

    #[test]
    fn ink_inside_the_page_width_changes_nothing() {
        let l = layout(&[0.0]);
        let near = line((700.0, 100.0), (1000.0, 100.0), 4.0);
        assert_eq!(plan_pages(&l, &[near])[0].scale, 1.0);
    }

    /// Render page `n` (0-based) of an exported file at 1 px per point.
    fn render(pdf: &[u8], n: usize) -> impl Fn(f64, f64) -> [u8; 3] {
        let s = pdf::render_slide(pdf, n, PAGE_W * UNITS_TO_PT, 1.0).unwrap();
        move |x_pt: f64, y_pt: f64| {
            let (x, y) = (x_pt as u32, y_pt as u32);
            let i = ((y * s.pixel_width + x) * 4) as usize;
            [
                s.rgba_premultiplied[i],
                s.rgba_premultiplied[i + 1],
                s.rgba_premultiplied[i + 2],
            ]
        }
    }

    fn export(strokes: &[InkStroke], slides: usize) -> (tempfile::TempDir, Vec<u8>, DeckLayout) {
        let tmp = tempfile::tempdir().unwrap();
        let l = layout(&vec![0.0; slides]);
        let deck = test_pdf(&vec![(960, 540); slides]);
        let dest = tmp.path().join("out.pdf");
        export_pdf(&deck, &l, strokes, &dest).unwrap();
        let bytes = std::fs::read(dest).unwrap();
        (tmp, bytes, l)
    }

    #[test]
    fn exported_file_has_one_a4_landscape_page_per_band() {
        let (_tmp, bytes, l) = export(&[], 3);
        let aspects = pdf::page_aspects(&bytes).unwrap();
        assert_eq!(aspects.len(), plan_pages(&l, &[]).len());
        assert!((aspects[0] - 842.0 / 595.0).abs() < 0.01, "{aspects:?}");
    }

    #[test]
    fn slides_and_ink_appear_where_they_are_on_the_page() {
        let ink = line((700.0, 100.0), (900.0, 100.0), 8.0);
        let (_tmp, bytes, _) = export(&[ink], 1);
        let at = render(&bytes, 0);
        // Slide 1's left half is red (page unit 150,100 -> 112,75 pt).
        assert_eq!(at(112.0, 75.0), [255, 0, 0], "slide image");
        // Right of the slide is white, and the stroke is dark.
        assert_eq!(
            at(0.75 * 1000.0, 75.0 + 40.0),
            [255, 255, 255],
            "blank margin"
        );
        let dark = at(0.75 * 800.0, 75.0);
        assert!(dark.iter().all(|c| *c < 80), "ink: {dark:?}");
    }

    #[test]
    fn wide_ink_is_scaled_into_the_page_not_cut() {
        let ink = line((1500.0, 100.0), (2000.0, 100.0), 8.0);
        let (_tmp, bytes, _) = export(&[ink], 1);
        let at = render(&bytes, 0);
        let k = 0.75 * (PAGE_W / 2004.0);
        let dark = at(1800.0 * k, 100.0 * k);
        assert!(
            dark.iter().all(|c| *c < 80),
            "ink survived the scaling: {dark:?}"
        );
        // The end of the stroke sits at the right page edge, inside it.
        let near_end = at(1995.0 * k, 100.0 * k);
        assert!(near_end.iter().all(|c| *c < 120), "{near_end:?}");
    }
}
