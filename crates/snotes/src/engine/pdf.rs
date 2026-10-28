//! PDF slides through rnote's hayro-based import. Part of the engine adapter:

// Not called from the canvas yet; the page session wires it in next.
#![allow(dead_code)]
//! the only place that calls rnote's PDF code.

use rnote_engine::document::Format;
use rnote_engine::engine::import::PdfImportPrefs;
use rnote_engine::strokes::BitmapImage;

/// One rendered slide: RGBA with premultiplied alpha, drawn `width` x `height`
/// document units large.
#[derive(Debug, Clone)]
pub struct SlideBitmap {
    pub width: f64,
    pub height: f64,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub rgba_premultiplied: Vec<u8>,
}

fn prefs(width: f64, scale: f64) -> (PdfImportPrefs, Format) {
    let format = Format::default();
    let prefs = PdfImportPrefs {
        // rnote sizes pages as a percentage of the format width.
        page_width_perc: width / format.width() * 100.0,
        bitmap_scalefactor: scale,
        adjust_document: false,
        ..PdfImportPrefs::default()
    };
    (prefs, format)
}

fn render(
    pdf: &[u8],
    range: std::ops::Range<usize>,
    width: f64,
    scale: f64,
) -> Result<Vec<BitmapImage>, String> {
    let (prefs, format) = prefs(width, scale);
    BitmapImage::from_pdf_bytes(
        pdf,
        prefs,
        nalgebra::vector![0.0, 0.0],
        Some(range),
        &format,
        None,
    )
    .map_err(|e| e.to_string())
}

fn page_sizes(pdf: &[u8]) -> Result<Vec<(f64, f64)>, String> {
    let doc = hayro::hayro_syntax::Pdf::new(std::sync::Arc::new(pdf.to_vec()))
        .map_err(|e| format!("not a readable PDF: {e:?}"))?;
    let sizes: Vec<(f64, f64)> = doc
        .pages()
        .iter()
        .map(|page| {
            let (w, h) = page.render_dimensions();
            (f64::from(w), f64::from(h))
        })
        .collect();
    if sizes.is_empty() {
        return Err("no pages in this PDF".into());
    }
    Ok(sizes)
}

/// Aspect ratio (width / height) of every page, read from the page
/// dimensions without rendering anything.
pub fn page_aspects(pdf: &[u8]) -> Result<Vec<f64>, String> {
    Ok(page_sizes(pdf)?.into_iter().map(|(w, h)| w / h).collect())
}

/// Render page `index` (0-based) `width` document units wide, with `scale`
/// pixels per unit.
pub fn render_slide(
    pdf: &[u8],
    index: usize,
    width: f64,
    scale: f64,
) -> Result<SlideBitmap, String> {
    // rnote sizes every page relative to the deck's first page, so a page of a
    // different width needs its requested width corrected to land on `width`.
    let sizes = page_sizes(pdf)?;
    let (first_w, _) = sizes[0];
    let (page_w, _) = *sizes
        .get(index)
        .ok_or_else(|| format!("no page {index} in a deck of {}", sizes.len()))?;
    let image = render(pdf, index..index + 1, width * first_w / page_w, scale)?
        .into_iter()
        .next()
        .ok_or("page did not render")?;
    let half = image.rectangle.cuboid.half_extents;
    Ok(SlideBitmap {
        width: half.x * 2.0,
        height: half.y * 2.0,
        pixel_width: image.image.pixel_width,
        pixel_height: image.image.pixel_height,
        rgba_premultiplied: image.image.data.to_vec(),
    })
}

/// A minimal PDF with the given page sizes (points), built for tests; page 1
/// has a red rectangle covering its left half.
#[cfg(test)]
pub fn test_pdf(sizes: &[(u32, u32)]) -> Vec<u8> {
    let mut objects: Vec<String> = vec![String::new(); 2 + sizes.len() * 2];
    let kids: Vec<String> = (0..sizes.len())
        .map(|i| format!("{} 0 R", 3 + i * 2))
        .collect();
    objects[0] = "<< /Type /Catalog /Pages 2 0 R >>".into();
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        sizes.len()
    );
    for (i, (w, h)) in sizes.iter().enumerate() {
        let (page, content) = (3 + i * 2, 4 + i * 2);
        objects[page - 1] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents {content} 0 R >>"
        );
        let stream = if i == 0 {
            format!("1 0 0 rg 0 0 {} {h} re f", w / 2)
        } else {
            String::new()
        };
        objects[content - 1] = format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        );
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for off in offsets {
        out.push_str(&format!("{off:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_page_count_and_aspects_without_rendering() {
        let pdf = test_pdf(&[(960, 540), (720, 540)]);
        let aspects = page_aspects(&pdf).unwrap();
        assert_eq!(aspects.len(), 2);
        assert!((aspects[0] - 16.0 / 9.0).abs() < 1e-3);
        assert!((aspects[1] - 4.0 / 3.0).abs() < 1e-3);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(page_aspects(b"not a pdf").is_err());
    }

    #[test]
    fn slide_renders_at_requested_width_and_keeps_aspect() {
        let pdf = test_pdf(&[(960, 540), (720, 540)]);
        let s = render_slide(&pdf, 0, 520.0, 1.0).unwrap();
        assert!((s.width - 520.0).abs() < 0.5, "{}", s.width);
        assert!((s.height - 292.5).abs() < 0.5, "{}", s.height);
        assert_eq!(
            s.rgba_premultiplied.len(),
            (s.pixel_width * s.pixel_height * 4) as usize
        );
        let s2 = render_slide(&pdf, 1, 520.0, 1.0).unwrap();
        assert!((s2.width - 520.0).abs() < 0.5, "{}", s2.width);
        assert!((s2.height - 390.0).abs() < 0.5, "{}", s2.height);
    }

    #[test]
    fn render_scale_sets_the_pixel_count() {
        let pdf = test_pdf(&[(960, 540)]);
        let one = render_slide(&pdf, 0, 520.0, 1.0).unwrap();
        let two = render_slide(&pdf, 0, 520.0, 2.0).unwrap();
        assert!(two.pixel_width >= one.pixel_width * 2 - 1);
        assert!((two.width - one.width).abs() < 0.5);
    }

    #[test]
    fn slide_pixels_show_the_page_content() {
        let pdf = test_pdf(&[(960, 540)]);
        let s = render_slide(&pdf, 0, 400.0, 1.0).unwrap();
        let px = |x: u32, y: u32| {
            let i = ((y * s.pixel_width + x) * 4) as usize;
            [
                s.rgba_premultiplied[i],
                s.rgba_premultiplied[i + 1],
                s.rgba_premultiplied[i + 2],
            ]
        };
        let (y, w) = (s.pixel_height / 2, s.pixel_width);
        assert_eq!(px(w / 4, y), [255, 0, 0], "left half is red");
        assert_eq!(px(w * 3 / 4, y), [255, 255, 255], "right half is white");
    }

    #[test]
    fn missing_page_is_an_error() {
        let pdf = test_pdf(&[(960, 540)]);
        assert!(render_slide(&pdf, 3, 520.0, 1.0).is_err());
    }
}
