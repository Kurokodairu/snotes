//! Same Hayro renderer as Rnote, with one parsed PDF per open deck.
//! Feed its premultiplied pixels directly to GTK instead of encoding a PNG
//! only to decode it again for every slide and zoom level.
use hayro::hayro_syntax::Pdf;
use std::sync::Arc;

/// One rendered slide: RGBA with premultiplied alpha, drawn `width` x `height`
/// document units large.
#[derive(Debug, Clone)]
pub struct SlideBitmap {
    #[cfg(test)]
    pub width: f64,
    #[cfg(test)]
    pub height: f64,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub rgba_premultiplied: Vec<u8>,
}

pub struct Deck(Pdf);

impl Deck {
    pub fn parse(bytes: Arc<Vec<u8>>) -> Result<Self, String> {
        let pdf = Pdf::new(bytes).map_err(|e| format!("not a readable PDF: {e:?}"))?;
        if pdf.pages().is_empty() {
            return Err("no pages in this PDF".into());
        }
        Ok(Self(pdf))
    }

    pub fn aspects(&self) -> Vec<f64> {
        self.0
            .pages()
            .iter()
            .map(|p| {
                let (w, h) = p.render_dimensions();
                f64::from(w) / f64::from(h)
            })
            .collect()
    }

    pub fn render(&self, index: usize, width: f64, scale: f64) -> Result<SlideBitmap, String> {
        let page = self
            .0
            .pages()
            .get(index)
            .ok_or_else(|| format!("no page at index {index}"))?;
        let (w, h) = page.render_dimensions();
        let height = width * f64::from(h) / f64::from(w);
        if ![width, height, scale]
            .iter()
            .all(|v| v.is_finite() && *v > 0.)
        {
            return Err("invalid slide dimensions".into());
        }
        // Limit a single retained texture to roughly 24 MiB, even for
        // portrait decks on a high-DPI screen at maximum zoom.
        let scale = scale
            .min((6_000_000. / (width * height)).sqrt())
            .min(8192. / width.max(height));
        let pixel_width = (width * scale).ceil() as u16;
        let pixel_height = (height * scale).ceil() as u16;
        let zoom = (width * scale / f64::from(w)) as f32;
        let settings = hayro::RenderSettings {
            x_scale: zoom,
            y_scale: zoom,
            width: Some(pixel_width),
            height: Some(pixel_height),
            bg_color: hayro::vello_cpu::color::AlphaColor::WHITE,
        };
        let pixels = hayro::render(page, &Default::default(), &settings);
        Ok(SlideBitmap {
            #[cfg(test)]
            width,
            #[cfg(test)]
            height,
            pixel_width: pixel_width.into(),
            pixel_height: pixel_height.into(),
            rgba_premultiplied: pixels.data_as_u8_slice().to_vec(),
        })
    }
}

#[cfg(test)]
pub fn page_aspects(pdf: &[u8]) -> Result<Vec<f64>, String> {
    Ok(Deck::parse(Arc::new(pdf.to_vec()))?.aspects())
}

#[cfg(test)]
pub fn render_slide(
    pdf: &[u8],
    index: usize,
    width: f64,
    scale: f64,
) -> Result<SlideBitmap, String> {
    Deck::parse(Arc::new(pdf.to_vec()))?.render(index, width, scale)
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
