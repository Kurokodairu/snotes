//! Derive line positions from the actual pen geometry. A diagram, interleaving
//! ascenders or a wrapped formula can make the mapping ambiguous. Only store
//! one-to-one matches with nonempty transcript lines, otherwise keep the
//! whole-block highlight. No extra model calls are needed.

use super::{stroke_extent, Block, Rect};
use std::fmt::Write;

pub(super) fn encode(block: &Block, text: &str) -> String {
    let count = text.lines().filter(|line| !line.trim().is_empty()).count();
    if count == 0 {
        return String::new();
    }
    let mut extents: Vec<_> = block.strokes.iter().filter_map(stroke_extent).collect();
    extents.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut bands: Vec<(f64, f64, f64, f64)> = Vec::new();
    for (t, b, l, r) in extents {
        match bands.last_mut() {
            Some(prev) if t <= prev.1 + 2. => {
                prev.1 = prev.1.max(b);
                prev.2 = prev.2.min(l);
                prev.3 = prev.3.max(r);
            }
            _ => bands.push((t, b, l, r)),
        }
        if bands.len() > count {
            return String::new();
        }
    }
    if bands.len() != count {
        return String::new();
    }
    let mut out = " lines=".to_string();
    for (i, (t, b, l, r)) in bands.into_iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        // A small halo around the ink keeps thin marks visible.
        let _ = write!(
            out,
            "{:.1},{:.1},{:.1},{:.1}",
            l - 2.,
            t - 2.,
            r - l + 4.,
            b - t + 4.
        );
    }
    out
}

pub(super) fn rect(raw: &str) -> Option<Rect> {
    let mut values = raw.split(',');
    let mut next = || values.next()?.parse::<f64>().ok().filter(|n| n.is_finite());
    let (x, y, w, h) = (next()?, next()?, next()?, next()?);
    (values.next().is_none() && w >= 0. && h >= 0. && (x + w).is_finite() && (y + h).is_finite())
        .then_some((x, y, w, h))
}

pub(super) fn valid(boxes: &[Rect], (x, y, w, h): Rect, text: &str) -> bool {
    !boxes.is_empty()
        && boxes.len() == text.lines().filter(|line| !line.trim().is_empty()).count()
        && boxes.iter().all(|&(l, t, width, height)| {
            width > 0.
                && height > 0.
                && l >= x
                && t >= y
                && l + width <= x + w
                && t + height <= y + h
        })
        && boxes.windows(2).all(|pair| pair[0].1 < pair[1].1)
}
