//! PDF export of a deck or free page: A4 portrait pages, one scale for the
//! whole document that zooms out as far as the content reaches right (never
//! up), whole rows packed from the top. Slides become images, ink becomes
//! vector paths drawn by rnote's own brush renderer.

use crate::engine::ink::{draw_strokes, InkStroke};
use crate::engine::pdf;
use crate::layout::DeckLayout;
use crate::store::Object;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A4 portrait at 96 dpi, in document units.
pub const PAGE_W: f64 = 794.0;
pub const PAGE_H: f64 = 1123.0;
/// Room kept right of the rightmost content, in document units.
const RIGHT_MARGIN: f64 = 16.0;
/// Points per document unit at scale 1 (96 dpi to 72 dpi).
const UNITS_TO_PT: f64 = 0.75;
/// Slide bitmap resolution, pixels per unit (about 190 dpi).
const SLIDE_PX_PER_UNIT: f64 = 2.0;

/// How a page written on dark paper is exported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paper {
    /// White paper, ink as stored.
    #[default]
    White,
    /// White paper for printing a page written in dark mode: near-white ink
    /// on paper is turned dark (see [`ink_for_print`]).
    WhiteForPrint,
    /// Dark paper, ink as stored: what the screen shows in dark mode.
    Dark,
}

/// The dark paper colour, shared with the canvas.
pub const DARK_PAPER: (f64, f64, f64) = (0.110, 0.106, 0.125);

/// Ink for printing on white paper. Opaque near-white and light grey strokes
/// get their lightness inverted (white becomes black) unless the centre of
/// their bounding box lies inside one of `keep` (x, y, w, h): slides and
/// pasted images, where the writer chose the colour for that background.
/// Coloured and translucent ink is never changed.
pub fn ink_for_print(strokes: &[InkStroke], keep: &[(f64, f64, f64, f64)]) -> Vec<InkStroke> {
    strokes
        .iter()
        .map(|s| {
            let mut s = s.clone();
            let [r, g, b, a] = s.colour;
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let lightness = (max + min) / 2.0;
            let saturation = if (max - min).abs() < f32::EPSILON {
                0.0
            } else {
                (max - min) / (1.0 - (2.0 * lightness - 1.0).abs()).max(f32::EPSILON)
            };
            let pale = a > 0.95 && lightness > 0.6 && (saturation < 0.25 || max - min < 0.1);
            if pale && !over_any(&s, keep) {
                s.colour = [1.0 - r, 1.0 - g, 1.0 - b, a];
            }
            s
        })
        .collect()
}

fn over_any(stroke: &InkStroke, rects: &[(f64, f64, f64, f64)]) -> bool {
    let Some(first) = stroke.points.first() else {
        return false;
    };
    let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
    for p in &stroke.points {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    rects
        .iter()
        .any(|(x, y, w, h)| cx >= *x && cx <= x + w && cy >= *y && cy <= y + h)
}

/// One exported page: the part of the document from `y0` to `y1`, drawn at
/// `scale`. The scale is the same on every page, so `y1 - y0` is at most
/// `PAGE_H / scale`.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    pub y0: f64,
    pub y1: f64,
    pub scale: f64,
}

/// Cut the document into pages. Whole rows share a page; a row taller than a
/// page is cut. Slides count as content when fitting the width.
pub fn plan_pages(layout: &DeckLayout, strokes: &[InkStroke]) -> Vec<Band> {
    let slides: Vec<(f64, f64, f64)> = (0..layout.len())
        .map(|i| {
            let (x, y, w, h) = layout.slide_rect(i);
            (y, y + h, x + w)
        })
        .collect();
    plan_bands(
        layout.total_height(),
        &layout.boundaries(),
        strokes,
        &slides,
    )
}

/// The one scale of a document: 1.0 while everything fits the page width
/// (with a small margin), otherwise just small enough that the rightmost
/// content, ink width included, fits. `boxes` are content as (top, bottom,
/// right edge), such as slides and pasted images.
pub fn document_scale(strokes: &[InkStroke], boxes: &[(f64, f64, f64)]) -> f64 {
    let right = boxes
        .iter()
        .map(|(_, _, right)| *right)
        .fold(rightmost_ink(strokes), f64::max)
        + RIGHT_MARGIN;
    (PAGE_W / right).min(1.0)
}

/// Pages for a document `total` high. A page covers `PAGE_H / scale` units of
/// height and ends at a boundary when one fits (so a row is not split),
/// otherwise where the height runs out.
pub fn plan_bands(
    total: f64,
    boundaries: &[f64],
    strokes: &[InkStroke],
    boxes: &[(f64, f64, f64)],
) -> Vec<Band> {
    let scale = document_scale(strokes, boxes);
    let page_units = PAGE_H / scale;
    let mut bands = Vec::new();
    let mut y0 = 0.0;
    while y0 < total - 1e-9 {
        let limit = y0 + page_units;
        let y1 = boundaries
            .iter()
            .copied()
            .filter(|b| *b > y0 + 1e-9 && *b <= limit + 1e-9)
            .fold(None, |best: Option<f64>, b| {
                Some(best.map_or(b, |x| x.max(b)))
            })
            .unwrap_or(limit.min(total));
        bands.push(Band { y0, y1, scale });
        y0 = y1;
    }
    bands
}

/// Right edge of all ink, including stroke width.
fn rightmost_ink(strokes: &[InkStroke]) -> f64 {
    strokes
        .iter()
        .flat_map(|s| s.points.iter().map(move |p| p[0] + s.width / 2.0))
        .fold(0.0, f64::max)
}

/// Write a deck page to a PDF file.
pub fn export_pdf(
    pdf_bytes: &[u8],
    layout: &DeckLayout,
    strokes: &[InkStroke],
    dest: &Path,
    paper: Paper,
) -> Result<(), String> {
    let bands = plan_pages(layout, strokes);
    let pdf = pdf::Deck::parse(std::sync::Arc::new(pdf_bytes.to_vec()))?;
    // Bands run from top to bottom. Only a split slide is needed again.
    let mut previous: Option<(u32, cairo::ImageSurface)> = None;
    let printed;
    let strokes = if paper == Paper::WhiteForPrint {
        let keep: Vec<_> = (0..layout.len()).map(|i| layout.slide_rect(i)).collect();
        printed = ink_for_print(strokes, &keep);
        &printed[..]
    } else {
        strokes
    };
    write_pdf(&bands, strokes, dest, paper, |cr, band| {
        for i in layout.visible(band.y0, band.y1) {
            if layout.bottom(i) <= band.y0 || layout.top(i) >= band.y1 {
                continue;
            }
            let slide = layout.row(i).slide;
            if previous.as_ref().is_none_or(|(n, _)| *n != slide) {
                let bitmap = pdf.render(slide as usize - 1, layout.slide_w(), SLIDE_PX_PER_UNIT)?;
                previous = Some((slide, to_surface(&bitmap)?));
            }
            let image = &previous.as_ref().unwrap().1;
            let (x, y, w, h) = layout.slide_rect(i);
            draw_image(cr, image, (x, y, w, h))?;
        }
        Ok(())
    })
}

/// A movable slide is rendered lazily. A pasted PNG may still be waiting for
/// autosave, or it may already be on disk.
pub enum FreeSource {
    Png(Arc<Vec<u8>>),
    File(PathBuf),
    Pdf(Arc<pdf::Deck>),
}

impl FreeSource {
    fn surface(&self, o: &Object) -> Result<cairo::ImageSurface, String> {
        let png = |bytes: &[u8]| {
            cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(bytes))
                .map_err(|e| format!("cannot read image {}: {e}", o.asset))
        };
        match self {
            Self::Png(bytes) => png(bytes),
            Self::File(path) => {
                png(&std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", o.asset))?)
            }
            Self::Pdf(deck) => to_surface(&deck.render(
                o.slide.unwrap_or(1) as usize - 1,
                o.w,
                SLIDE_PX_PER_UNIT,
            )?),
        }
    }
}

/// An image or PDF object of a free page, ready to export.
pub struct FreeImage {
    pub object: Object,
    pub source: FreeSource,
}

/// Write a free page to a PDF file: images, then ink, cut into A4 portrait
/// pages from the top.
pub fn export_free_pdf(
    images: &[FreeImage],
    strokes: &[InkStroke],
    dest: &Path,
    paper: Paper,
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
    // Keep just the objects that span the next page break.
    let mut carry = std::collections::HashMap::new();
    let printed;
    let strokes = if paper == Paper::WhiteForPrint {
        let keep: Vec<_> = images
            .iter()
            .map(|i| (i.object.x, i.object.y, i.object.w, i.object.h))
            .collect();
        printed = ink_for_print(strokes, &keep);
        &printed[..]
    } else {
        strokes
    };
    write_pdf(&bands, strokes, dest, paper, |cr, band| {
        for (index, image) in images.iter().enumerate() {
            let o = &image.object;
            if o.y + o.h > band.y0 && o.y < band.y1 {
                let surface = match carry.remove(&index) {
                    Some(surface) => surface,
                    None => image.source.surface(o)?,
                };
                draw_image(cr, &surface, (o.x, o.y, o.w, o.h))?;
                if o.y + o.h > band.y1 {
                    carry.insert(index, surface);
                }
            }
        }
        Ok(())
    })
}

/// Render `strokes` alone (no slides, no images) on white paper as a PNG of
/// the page rectangle `(x, y, w, h)`, at `px_per_unit` pixels per document
/// unit. Near-white ink is darkened as for printing, so ink written on dark
/// paper stays readable. Runs on any thread: plain stroke data in, bytes out.
pub fn render_ink_png(
    strokes: &[InkStroke],
    (x, y, w, h): (f64, f64, f64, f64),
    px_per_unit: f64,
) -> Result<Vec<u8>, String> {
    let err = |e: cairo::Error| e.to_string();
    let px = |v: f64| ((v * px_per_unit).ceil() as i32).max(1);
    let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, px(w), px(h)).map_err(err)?;
    {
        let cr = cairo::Context::new(&surface).map_err(err)?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().map_err(err)?;
        cr.scale(px_per_unit, px_per_unit);
        cr.translate(-x, -y);
        draw_strokes(&cr, &ink_for_print(strokes, &[]))?;
    }
    surface.flush();
    let mut out = Vec::new();
    surface
        .write_to_png(&mut out)
        .map_err(|e| format!("cannot encode PNG: {e}"))?;
    Ok(out)
}

/// A single slide and only its own margin ink for an explicit question.
/// Scale the complete row to fit the model's input budget.
pub fn row_png(
    session: &crate::session::Session,
    slide: u32,
    strokes: &[InkStroke],
) -> Result<Vec<u8>, String> {
    let layout = &session.layout;
    let i = (0..layout.len())
        .find(|&i| layout.row(i).slide == slide)
        .ok_or("Slide is no longer on this page")?;
    let rect = layout.slide_rect(i);
    let top = layout.top(i);
    let width = (rect.0 + rect.2).max(rightmost_ink(strokes)) + 16.;
    let bottom = strokes
        .iter()
        .flat_map(|s| s.points.iter().map(|p| p[1] + 16.))
        .fold(layout.bottom(i), f64::max);
    let height = bottom - top;
    let scale = (2048. / width.max(height)).min(2.);
    let slide = session.renderer.render(slide as usize - 1, rect.2, scale)?;
    let surface = cairo::ImageSurface::create(
        cairo::Format::Rgb24,
        (width * scale).ceil() as i32,
        (height * scale).ceil() as i32,
    )
    .map_err(|e| e.to_string())?;
    let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
    cr.set_source_rgb(1., 1., 1.);
    cr.paint().map_err(|e| e.to_string())?;
    cr.scale(scale, scale);
    cr.translate(0., -top);
    draw_image(&cr, &to_surface(&slide)?, rect)?;
    draw_strokes(&cr, &ink_for_print(strokes, &[rect]))?;
    let mut out = Vec::new();
    surface.write_to_png(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Paint `image` into the rectangle (x, y, w, h) of the current user space.
pub(crate) fn draw_image(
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

/// One A4 portrait PDF page per band. `background` draws what lies under the
/// ink (slides or images) in document units, already clipped to the band.
fn write_pdf(
    bands: &[Band],
    strokes: &[InkStroke],
    dest: &Path,
    paper: Paper,
    mut background: impl FnMut(&cairo::Context, &Band) -> Result<(), String>,
) -> Result<(), String> {
    let err = |e: cairo::Error| e.to_string();
    let surface =
        cairo::PdfSurface::new(PAGE_W * UNITS_TO_PT, PAGE_H * UNITS_TO_PT, dest).map_err(err)?;
    let cr = cairo::Context::new(&surface).map_err(err)?;
    for band in bands {
        if paper == Paper::Dark {
            let (r, g, b) = DARK_PAPER;
            cr.set_source_rgb(r, g, b);
            cr.paint().map_err(err)?;
        }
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
pub(crate) fn to_surface(bitmap: &pdf::SlideBitmap) -> Result<cairo::ImageSurface, String> {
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
        layout_w(extra, 520.0)
    }

    fn layout_w(extra: &[f64], slide_w: f64) -> DeckLayout {
        let rows: Vec<RowSpec> = extra
            .iter()
            .enumerate()
            .map(|(i, e)| RowSpec {
                reserved: 0.,
                slide: i as u32 + 1,
                extra_height: *e,
            })
            .collect();
        DeckLayout::new(&rows, &vec![16.0 / 9.0; extra.len()], slide_w).unwrap()
    }

    fn line(from: (f64, f64), to: (f64, f64), width: f64) -> InkStroke {
        InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width,
            points: vec![[from.0, from.1, 0.5], [to.0, to.1, 0.5]],
        }
    }

    fn coloured(colour: [f32; 4], at: (f64, f64)) -> InkStroke {
        InkStroke {
            colour,
            ..line(at, (at.0 + 20.0, at.1 + 10.0), 2.0)
        }
    }

    #[test]
    fn printing_turns_white_ink_on_paper_black_and_leaves_the_rest() {
        let slide = (0.0, 0.0, 500.0, 300.0);
        let white = [1.0, 1.0, 1.0, 1.0];
        let blue = [0.1, 0.3, 0.9, 1.0];
        let marker = [1.0, 0.95, 0.2, 0.4];
        let pale_marker = [1.0, 1.0, 1.0, 0.4];
        let strokes = [
            coloured(white, (600.0, 50.0)),
            coloured(white, (100.0, 50.0)),
            coloured(blue, (600.0, 80.0)),
            coloured(marker, (600.0, 110.0)),
            coloured(pale_marker, (600.0, 140.0)),
            coloured([0.0, 0.0, 0.0, 1.0], (600.0, 170.0)),
            coloured([0.8, 0.8, 0.8, 1.0], (600.0, 200.0)),
        ];
        let out = ink_for_print(&strokes, &[slide]);
        assert_eq!(out[0].colour, [0.0, 0.0, 0.0, 1.0], "white on paper");
        assert_eq!(out[1].colour, white, "white over the slide stays");
        assert_eq!(out[2].colour, blue);
        assert_eq!(out[3].colour, marker);
        assert_eq!(out[4].colour, pale_marker, "translucent ink is left alone");
        assert_eq!(out[5].colour, [0.0, 0.0, 0.0, 1.0], "black stays black");
        assert!(out[6].colour[0] < 0.25, "light grey becomes dark grey");
        assert_eq!(out[0].points, strokes[0].points);
    }

    #[test]
    fn all_three_papers_write_a_pdf() {
        let tmp = tempfile::tempdir().unwrap();
        let deck = test_pdf(&[(960, 540), (960, 540)]);
        let l = layout(&[0.0, 0.0]);
        let strokes = [coloured([1.0, 1.0, 1.0, 1.0], (600.0, 50.0))];
        let mut sizes = Vec::new();
        for (name, paper) in [
            ("w.pdf", Paper::White),
            ("p.pdf", Paper::WhiteForPrint),
            ("d.pdf", Paper::Dark),
        ] {
            let dest = tmp.path().join(name);
            export_pdf(&deck, &l, &strokes, &dest, paper).unwrap();
            sizes.push(std::fs::metadata(&dest).unwrap().len());
        }
        assert!(sizes.iter().all(|s| *s > 500));
        assert!(sizes[2] > sizes[0], "the dark paper is painted in");
    }

    #[test]
    fn whole_rows_share_a_page() {
        // Four rows of about 292 units: three fit the 1123 of a portrait page.
        let l = layout(&[0.0, 0.0, 0.0, 0.0]);
        let bands = plan_pages(&l, &[]);
        assert_eq!(bands.len(), 2, "three rows fit a page, the fourth goes on");
        assert_eq!((bands[0].y0, bands[0].y1), (0.0, l.bottom(2)));
        assert_eq!((bands[1].y0, bands[1].y1), (l.bottom(2), l.total_height()));
        assert!(bands.iter().all(|b| b.scale == 1.0));
    }

    #[test]
    fn a_row_taller_than_a_page_is_cut() {
        let l = layout(&[2500.0, 0.0]);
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
    fn wide_ink_zooms_the_whole_document_out() {
        let l = layout(&[0.0, 0.0, 0.0, 0.0]);
        // The stroke is on the first row only; every page gets its scale.
        let far = line((1500.0, 100.0), (2000.0, 100.0), 4.0);
        let bands = plan_pages(&l, &[far]);
        let want = PAGE_W / (2002.0 + RIGHT_MARGIN);
        assert!(
            bands.iter().all(|b| (b.scale - want).abs() < 1e-9),
            "{bands:?}"
        );
    }

    #[test]
    fn zooming_out_makes_a_page_cover_more_of_the_document() {
        let l = layout(&[0.0, 0.0, 0.0, 0.0]);
        assert_eq!(plan_pages(&l, &[]).len(), 2);
        // At scale 0.5 a page covers 2246 units: the deck fits on one.
        let far = line((100.0, 100.0), (1572.0, 100.0), 0.0);
        let bands = plan_pages(&l, &[far]);
        assert!((bands[0].scale - 0.5).abs() < 0.01, "{bands:?}");
        assert_eq!(bands.len(), 1);
        assert_eq!(bands[0].y1, l.total_height());
        assert!(bands[0].y1 - bands[0].y0 <= PAGE_H / bands[0].scale + 1e-9);
    }

    #[test]
    fn ink_inside_the_page_width_changes_nothing() {
        let l = layout(&[0.0]);
        let near = line((500.0, 100.0), (770.0, 100.0), 4.0);
        assert_eq!(plan_pages(&l, &[near])[0].scale, 1.0);
    }

    #[test]
    fn nothing_is_ever_scaled_up() {
        let l = layout(&[0.0]);
        let tiny = line((10.0, 10.0), (20.0, 10.0), 1.0);
        assert_eq!(plan_pages(&l, &[tiny])[0].scale, 1.0);
        assert_eq!(plan_pages(&l, &[])[0].scale, 1.0);
    }

    #[test]
    fn slides_alone_are_fitted_to_the_paper() {
        // 800-unit slides, their left offset and the margin are wider than 794.
        let l = layout_w(&[0.0, 0.0], 800.0);
        let bands = plan_pages(&l, &[]);
        let (x, _, w, _) = l.slide_rect(0);
        let want = PAGE_W / (x + w + RIGHT_MARGIN);
        assert!(
            bands.iter().all(|b| (b.scale - want).abs() < 1e-9),
            "{bands:?}"
        );
        // Older, narrower slides are left at full size.
        assert_eq!(plan_pages(&layout(&[0.0]), &[])[0].scale, 1.0);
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
        export_pdf(&deck, &l, strokes, &dest, Paper::White).unwrap();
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
                slide: None,
                id: "o1".into(),
                kind: crate::store::ObjectKind::Image,
                asset: "assets/a.png".into(),
                x,
                y,
                w,
                h,
            },
            source: FreeSource::Png(Arc::new(red_png(w as i32, h as i32))),
        }
    }

    fn export_free(images: &[FreeImage], strokes: &[InkStroke]) -> (tempfile::TempDir, Vec<u8>) {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("free.pdf");
        export_free_pdf(images, strokes, &dest, Paper::White).unwrap();
        let bytes = std::fs::read(dest).unwrap();
        (tmp, bytes)
    }

    #[test]
    fn a_free_page_exports_its_images_and_ink() {
        let ink = line((400.0, 100.0), (600.0, 100.0), 8.0);
        let (_tmp, bytes) = export_free(&[free_image(20.0, 40.0, 200.0, 100.0)], &[ink]);
        let at = render(&bytes, 0);
        assert_eq!(at(0.75 * 120.0, 0.75 * 90.0), [255, 0, 0], "image");
        assert_eq!(at(0.75 * 300.0, 0.75 * 90.0), [255, 255, 255], "blank");
        let dark = at(0.75 * 500.0, 0.75 * 100.0);
        assert!(dark.iter().all(|c| *c < 80), "ink: {dark:?}");
    }

    #[test]
    fn a_page_with_axes_exports() {
        use crate::engine::{InkEngine, PenSample, PenTool, ShapeKind, Tool};
        let mut e = InkEngine::new();
        e.set_viewport_size(800.0, 600.0);
        e.set_tool(Tool::Shaper(ShapeKind::Axes));
        let t = std::time::Instant::now();
        let at = |f: f64| PenSample {
            x: 300.0 + 200.0 * f,
            y: 300.0 + 120.0 * f,
            pressure: 0.5,
        };
        e.pen_proximity(at(0.0), PenTool::Pen, t);
        for i in 0..=10 {
            e.pen_down(at(f64::from(i) / 10.0), PenTool::Pen, t);
        }
        e.pen_proximity(at(1.0), PenTool::Pen, t);
        let (strokes, skipped) = e.export_strokes();
        assert_eq!((strokes.len(), skipped), (4, 0));
        let (_tmp, bytes) = export_free(&[], &strokes);
        assert!(!pdf::page_aspects(&bytes).unwrap().is_empty());
    }

    #[test]
    fn a_free_page_is_cut_into_a4_portrait_pages_from_the_top() {
        let image = free_image(20.0, 1500.0, 200.0, 100.0);
        let (_tmp, bytes) = export_free(&[image], &[]);
        let pages = pdf::page_aspects(&bytes).unwrap().len();
        assert_eq!(pages, 2, "content reaches y = 1600");
        // The image sits on the second page, 1500 - 1123 units from its top.
        let second = render(&bytes, 1);
        let y = (1550.0 - PAGE_H) * 0.75;
        assert_eq!(second(0.75 * 120.0, y), [255, 0, 0]);
    }

    #[test]
    fn a_free_page_scales_for_a_wide_image() {
        let image = free_image(1400.0, 100.0, 600.0, 100.0);
        let (_tmp, bytes) = export_free(&[image], &[]);
        let at = render(&bytes, 0);
        let k = 0.75 * (PAGE_W / (2000.0 + RIGHT_MARGIN));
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
        image.source = FreeSource::Png(Arc::new(b"not a png".to_vec()));
        let tmp = tempfile::tempdir().unwrap();
        assert!(export_free_pdf(&[image], &[], &tmp.path().join("x.pdf"), Paper::White).is_err());
    }

    #[test]
    fn ink_renders_to_a_png_of_the_rectangle_with_white_ink_darkened() {
        let mut white = line((20.0, 20.0), (80.0, 20.0), 6.0);
        white.colour = [1.0, 1.0, 1.0, 1.0];
        let png = render_ink_png(&[white], (10.0, 10.0, 100.0, 20.0), 2.0).unwrap();
        let img = cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(&png)).unwrap();
        assert_eq!((img.width(), img.height()), (200, 40));
        let stride = img.stride() as usize;
        let data = img.take_data().unwrap();
        let px = |x: usize, y: usize| {
            u32::from_ne_bytes(
                data[y * stride + x * 4..y * stride + x * 4 + 4]
                    .try_into()
                    .unwrap(),
            ) & 0xff_ffff
        };
        assert!(px(100, 20) < 0x50_5050, "ink is dark: {:x}", px(100, 20));
        assert_eq!(px(190, 35), 0xff_ffff, "paper is white");
    }

    #[test]
    fn exported_file_has_one_a4_portrait_page_per_band() {
        let (_tmp, bytes, l) = export(&[], 5);
        let aspects = pdf::page_aspects(&bytes).unwrap();
        assert_eq!(aspects.len(), plan_pages(&l, &[]).len());
        assert_eq!(aspects.len(), 2);
        // Width over height of A4 portrait, on every page.
        assert!(
            aspects.iter().all(|a| (a - 595.0 / 842.0).abs() < 0.01),
            "{aspects:?}"
        );
    }

    #[test]
    fn slides_and_ink_appear_where_they_are_on_the_page() {
        let ink = line((600.0, 100.0), (700.0, 100.0), 8.0);
        let (_tmp, bytes, _) = export(&[ink], 1);
        let at = render(&bytes, 0);
        // Slide 1's left half is red (page unit 150,100 -> 112,75 pt).
        assert_eq!(at(112.0, 75.0), [255, 0, 0], "slide image");
        // Right of the stroke is white, and the stroke is dark.
        assert_eq!(at(0.75 * 750.0, 75.0), [255, 255, 255], "blank margin");
        let dark = at(0.75 * 650.0, 75.0);
        assert!(dark.iter().all(|c| *c < 80), "ink: {dark:?}");
    }

    #[test]
    fn wide_ink_is_scaled_into_the_page_not_cut() {
        let ink = line((1500.0, 100.0), (2000.0, 100.0), 8.0);
        let (_tmp, bytes, _) = export(&[ink], 1);
        let at = render(&bytes, 0);
        let k = 0.75 * (PAGE_W / (2004.0 + RIGHT_MARGIN));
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
