//! PDF export of a deck page: A4 landscape pages, whole rows packed from the
//! top, width fitted to the ink so nothing is cut off. Slides become images,
//! ink becomes vector paths drawn by rnote's own brush renderer.

use crate::engine::ink::{draw_strokes, InkStroke};
use crate::engine::pdf;
use crate::layout::DeckLayout;
use crate::store::Object;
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
    plan_bands(layout.total_height(), &layout.boundaries(), strokes, &[])
}

/// Pages for a document `total` high. Pages end at a boundary when one fits
/// (so a row is not split) and otherwise at the page height. `boxes` are
/// further content as (top, bottom, right edge), such as pasted images.
pub fn plan_bands(
    total: f64,
    boundaries: &[f64],
    strokes: &[InkStroke],
    boxes: &[(f64, f64, f64)],
) -> Vec<Band> {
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
        let boxes_right = boxes
            .iter()
            .filter(|(top, bottom, _)| *bottom > y0 && *top < y1)
            .map(|(_, _, right)| *right)
            .fold(0.0, f64::max);
        let right = rightmost_ink(strokes, y0, y1).max(boxes_right).max(PAGE_W);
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

/// Write a deck page to a PDF file.
pub fn export_pdf(
    pdf_bytes: &[u8],
    layout: &DeckLayout,
    strokes: &[InkStroke],
    dest: &Path,
) -> Result<(), String> {
    let bands = plan_pages(layout, strokes);
    let mut slides: HashMap<u32, cairo::ImageSurface> = HashMap::new();
    write_pdf(&bands, strokes, dest, |cr, band| {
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
                        layout.slide_w(),
                        SLIDE_PX_PER_UNIT,
                    )?;
                    e.insert(to_surface(&bitmap)?)
                }
            };
            let (x, y, w, h) = layout.slide_rect(i);
            draw_image(cr, image, (x, y, w, h))?;
        }
        Ok(())
    })
}

/// A pasted image of a free page, ready to export.
pub struct FreeImage {
    pub object: Object,
    pub png: Vec<u8>,
}

/// Write a free page to a PDF file: images, then ink, cut into A4 pages from
/// the top.
pub fn export_free_pdf(
    images: &[FreeImage],
    strokes: &[InkStroke],
    dest: &Path,
) -> Result<(), String> {
    let boxes: Vec<(f64, f64, f64)> = images
        .iter()
        .map(|i| (i.object.y, i.object.y + i.object.h, i.object.x + i.object.w))
        .collect();
    let ink_bottom = strokes
        .iter()
        .flat_map(|s| s.points.iter().map(move |p| p[1] + s.width))
        .fold(0.0, f64::max);
    let total = boxes
        .iter()
        .map(|b| b.1)
        .fold(ink_bottom, f64::max)
        .max(1.0);
    let bands = plan_bands(total, &[], strokes, &boxes);
    let surfaces = images
        .iter()
        .map(|i| {
            cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(&i.png))
                .map_err(|e| format!("cannot read image {}: {e}", i.object.asset))
        })
        .collect::<Result<Vec<_>, String>>()?;
    write_pdf(&bands, strokes, dest, |cr, band| {
        for (image, surface) in images.iter().zip(&surfaces) {
            let o = &image.object;
            if o.y + o.h > band.y0 && o.y < band.y1 {
                draw_image(cr, surface, (o.x, o.y, o.w, o.h))?;
            }
        }
        Ok(())
    })
}

/// Paint `image` into the rectangle (x, y, w, h) of the current user space.
fn draw_image(
    cr: &cairo::Context,
    image: &cairo::ImageSurface,
    (x, y, w, h): (f64, f64, f64, f64),
) -> Result<(), String> {
    let err = |e: cairo::Error| e.to_string();
    cr.save().map_err(err)?;
    cr.translate(x, y);
    cr.scale(w / f64::from(image.width()), h / f64::from(image.height()));
    cr.set_source_surface(image, 0.0, 0.0).map_err(err)?;
    cr.paint().map_err(err)?;
    cr.restore().map_err(err)
}

/// One A4 landscape PDF page per band. `background` draws what lies under the
/// ink (slides or images) in document units, already clipped to the band.
fn write_pdf(
    bands: &[Band],
    strokes: &[InkStroke],
    dest: &Path,
    mut background: impl FnMut(&cairo::Context, &Band) -> Result<(), String>,
) -> Result<(), String> {
    let err = |e: cairo::Error| e.to_string();
    let surface =
        cairo::PdfSurface::new(PAGE_W * UNITS_TO_PT, PAGE_H * UNITS_TO_PT, dest).map_err(err)?;
    let cr = cairo::Context::new(&surface).map_err(err)?;
    for band in bands {
        cr.save().map_err(err)?;
        let k = UNITS_TO_PT * band.scale;
        cr.scale(k, k);
        cr.translate(0.0, -band.y0);
        cr.rectangle(0.0, band.y0, PAGE_W / band.scale, band.y1 - band.y0);
        cr.clip();
        background(&cr, band)?;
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
        DeckLayout::new(&rows, &vec![16.0 / 9.0; extra.len()], 520.0).unwrap()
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

    fn red_png(w: i32, h: i32) -> Vec<u8> {
        let img = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
        let cr = cairo::Context::new(&img).unwrap();
        cr.set_source_rgb(1.0, 0.0, 0.0);
        cr.paint().unwrap();
        let mut out = Vec::new();
        img.write_to_png(&mut out).unwrap();
        out
    }

    fn free_image(x: f64, y: f64, w: f64, h: f64) -> FreeImage {
        FreeImage {
            object: Object {
                id: "o1".into(),
                kind: crate::store::ObjectKind::Image,
                asset: "assets/a.png".into(),
                x,
                y,
                w,
                h,
            },
            png: red_png(w as i32, h as i32),
        }
    }

    fn export_free(images: &[FreeImage], strokes: &[InkStroke]) -> (tempfile::TempDir, Vec<u8>) {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("free.pdf");
        export_free_pdf(images, strokes, &dest).unwrap();
        let bytes = std::fs::read(dest).unwrap();
        (tmp, bytes)
    }

    #[test]
    fn a_free_page_exports_its_images_and_ink() {
        let ink = line((700.0, 100.0), (900.0, 100.0), 8.0);
        let (_tmp, bytes) = export_free(&[free_image(20.0, 40.0, 200.0, 100.0)], &[ink]);
        let at = render(&bytes, 0);
        assert_eq!(at(0.75 * 120.0, 0.75 * 90.0), [255, 0, 0], "image");
        assert_eq!(at(0.75 * 400.0, 0.75 * 90.0), [255, 255, 255], "blank");
        let dark = at(0.75 * 800.0, 0.75 * 100.0);
        assert!(dark.iter().all(|c| *c < 80), "ink: {dark:?}");
    }

    #[test]
    fn a_free_page_is_cut_into_a4_pages_from_the_top() {
        let image = free_image(20.0, 1500.0, 200.0, 100.0);
        let (_tmp, bytes) = export_free(&[image], &[]);
        let pages = pdf::page_aspects(&bytes).unwrap().len();
        assert_eq!(pages, 3, "content reaches y = 1600");
        // The image sits on the third page, 1500 - 2 * 794 units from its top.
        let third = render(&bytes, 2);
        let y = (1550.0 - 2.0 * PAGE_H) * 0.75;
        assert_eq!(third(0.75 * 120.0, y), [255, 0, 0]);
    }

    #[test]
    fn a_free_page_scales_for_a_wide_image() {
        let image = free_image(1400.0, 100.0, 600.0, 100.0);
        let (_tmp, bytes) = export_free(&[image], &[]);
        let at = render(&bytes, 0);
        let k = 0.75 * (PAGE_W / 2000.0);
        assert_eq!(at(1700.0 * k, 150.0 * k), [255, 0, 0], "image kept, scaled");
    }

    #[test]
    fn an_empty_free_page_still_exports_a_blank_page() {
        let (_tmp, bytes) = export_free(&[], &[]);
        assert_eq!(pdf::page_aspects(&bytes).unwrap().len(), 1);
    }

    #[test]
    fn a_broken_image_is_an_error_not_a_blank_export() {
        let mut image = free_image(0.0, 0.0, 10.0, 10.0);
        image.png = b"not a png".to_vec();
        let tmp = tempfile::tempdir().unwrap();
        assert!(export_free_pdf(&[image], &[], &tmp.path().join("x.pdf")).is_err());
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
