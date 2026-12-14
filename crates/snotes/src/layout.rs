//! Row geometry of a deck page: slide height from the PDF's aspect ratio,
//! growth in fixed steps, tidy-up of empty extra space. Pure, no GTK or engine.
//! Row heights are derived, never stored: only `extra_height` is saved.

#![allow(dead_code)]

use crate::store::RowSpec;

/// The import menu also offers a free page of movable slides. That choice
/// produces ordinary free-page objects and is never stored on a deck.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckMode {
    #[default]
    Right,
    Below,
    Annotate,
    #[serde(skip)]
    Canvas,
}

/// Initial writing space for the below-slide preset. Treated as an explicit
/// reservation, so moving to the next slide does not automatically collapse it.
pub const BELOW_MARGIN: f64 = 2.0 * GROWTH_STEP;

/// Rnote's vertical space tool snaps smaller movements back to the origin.
const MIN_SHIFT: f64 = 10.0;

/// New pages draw slides this wide (document units). Each page stores its own
/// width, so pages made with an older value keep their ink beside the slide.
pub const DEFAULT_SLIDE_W: f64 = 800.0;
/// Gap left of the slide; nothing can be written further left.
pub const SLIDE_X: f64 = 20.0;
/// Space around the slide inside its row (half above, half below).
pub const ROW_PAD: f64 = 20.0;
/// A row grows by this much when a stroke ends in its band (spike result).
pub const GROWTH_STEP: f64 = 150.0;
/// Bottom strip of a row that triggers growth (spike result).
pub const BAND_H: f64 = 50.0;
/// Ink that starts in a row but reaches below its bottom edge stays with its
/// slide when the row grows, up to this far below the edge. The engine's
/// anchors (80 units long) rely on this being shorter than they are.
pub const MAX_STAY_REACH: f64 = 60.0;

#[derive(Debug, Clone, PartialEq)]
pub struct RowGeom {
    /// 1-based slide number in the deck.
    pub slide: u32,
    /// Slide width / height.
    pub aspect: f64,
    pub extra_height: f64,
    pub reserved: f64,
    /// Width the slide is drawn at.
    pub slide_w: f64,
}

impl RowGeom {
    pub fn slide_height(&self) -> f64 {
        self.slide_w / self.aspect
    }

    pub fn height(&self) -> f64 {
        self.slide_height() + ROW_PAD + self.extra_height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeckLayout {
    rows: Vec<RowGeom>,
    // One more entry than rows. Updated only on a layout change.
    edges: Vec<f64>,
}

/// What a growth or tidy-up changed: shift everything at or below `at` by `delta`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shift {
    pub at: f64,
    pub delta: f64,
}

impl DeckLayout {
    /// `aspects[n - 1]` is the aspect ratio of slide `n`.
    pub fn new(rows: &[RowSpec], aspects: &[f64], slide_w: f64) -> Result<Self, String> {
        let rows = rows
            .iter()
            .map(|r| {
                let aspect = aspects
                    .get(r.slide.checked_sub(1).ok_or("slide numbers start at 1")? as usize)
                    .copied()
                    .filter(|a| a.is_finite() && *a > 0.0)
                    .ok_or_else(|| format!("no usable size for slide {}", r.slide))?;
                Ok(RowGeom {
                    slide: r.slide,
                    aspect,
                    extra_height: r.extra_height,
                    reserved: r.reserved,
                    slide_w,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut layout = Self {
            rows,
            edges: Vec::new(),
        };
        layout.rebuild_edges(0);
        Ok(layout)
    }

    fn rebuild_edges(&mut self, from: usize) {
        self.edges.resize(self.rows.len() + 1, 0.0);
        for i in from..self.len() {
            self.edges[i + 1] = self.edges[i] + self.rows[i].height();
        }
    }

    /// Include both rows when a viewport edge touches their shared boundary.
    pub fn visible(&self, top: f64, bottom: f64) -> std::ops::Range<usize> {
        let first = self.edges[1..].partition_point(|&y| y < top);
        let end = self.edges[..self.len()].partition_point(|&y| y <= bottom);
        first..end.max(first)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Width the slides are drawn at.
    pub fn slide_w(&self) -> f64 {
        self.rows.first().map_or(DEFAULT_SLIDE_W, |r| r.slide_w)
    }

    pub fn row(&self, i: usize) -> &RowGeom {
        &self.rows[i]
    }

    pub fn top(&self, i: usize) -> f64 {
        self.edges[i]
    }

    pub fn bottom(&self, i: usize) -> f64 {
        self.edges[i + 1]
    }

    pub fn total_height(&self) -> f64 {
        self.edges[self.len()]
    }

    /// Slide rectangle as (x, y, w, h) in page coordinates.
    pub fn slide_rect(&self, i: usize) -> (f64, f64, f64, f64) {
        (
            SLIDE_X,
            self.top(i) + ROW_PAD / 2.0,
            self.rows[i].slide_w,
            self.rows[i].slide_height(),
        )
    }

    /// The row containing page y. Above the first row is row 0, below the
    /// last is the last row, so a stroke that strays still has an owner.
    pub fn owner_row(&self, y: f64) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        Some(
            self.edges[1..]
                .partition_point(|&edge| edge <= y)
                .min(self.len() - 1),
        )
    }

    /// The row whose growth band contains page y, if any.
    pub fn band_at(&self, y: f64) -> Option<usize> {
        let i = self.owner_row(y)?;
        let bottom = self.bottom(i);
        (y >= bottom - BAND_H && y < bottom).then_some(i)
    }

    /// Grow row `i` by one step. Rows below move down by `delta`.
    pub fn grow(&mut self, i: usize) -> Shift {
        let at = self.bottom(i);
        self.rows[i].extra_height += GROWTH_STEP;
        self.rebuild_edges(i);
        Shift {
            at,
            delta: GROWTH_STEP,
        }
    }

    /// A manual drag reserves the resulting height, even if still blank.
    /// Keep ink belonging to the row clear of the next slide. The preview
    /// uses the same limits as the release.
    pub fn drag_delta(&self, i: usize, delta: f64, lowest_ink_rel: Option<f64>) -> f64 {
        let row = &self.rows[i];
        let room = row
            .extra_height
            .min(row.height() - lowest_ink_rel.map_or(0., Self::min_height))
            .max(0.);
        let delta = delta.max(-room);
        if !delta.is_finite() || delta.abs() < MIN_SHIFT {
            return 0.;
        }
        (delta * 1000.).ceil() / 1000.
    }

    pub fn reserve(&mut self, i: usize, extra: f64) {
        self.rows[i].reserved = extra.clamp(0., self.rows[i].extra_height);
    }

    /// Change row `i` by `delta` (from [`Self::drag_delta`]) and reserve the
    /// whole extra height that results, so tidy-up leaves it alone.
    pub fn resize(&mut self, i: usize, delta: f64) -> Shift {
        let at = self.bottom(i);
        self.rows[i].extra_height = (self.rows[i].extra_height + delta).max(0.);
        self.rebuild_edges(i);
        self.reserve(i, self.rows[i].extra_height);
        Shift { at, delta }
    }

    /// Row height needed so the lowest ink (relative to the row top) sits
    /// above the growth band.
    fn min_height(lowest_ink_rel: f64) -> f64 {
        lowest_ink_rel + BAND_H
    }

    /// Collapse empty extra space in row `i`, whole steps at a time, never
    /// below the lowest ink plus one band. `None` if nothing collapses.
    pub fn tidy(&mut self, i: usize, lowest_ink_rel: Option<f64>) -> Option<Shift> {
        let need = lowest_ink_rel.map_or(0.0, Self::min_height);
        let before_bottom = self.bottom(i);
        let row = &self.rows[i];
        let room = (row.height() - need)
            .min(row.extra_height - row.reserved)
            .max(0.);
        let removed = (room / GROWTH_STEP).floor() * GROWTH_STEP;
        if removed > 0. {
            self.rows[i].extra_height -= removed;
            self.rebuild_edges(i);
        }
        (removed > 0.0).then_some(Shift {
            at: before_bottom,
            delta: -removed,
        })
    }

    /// Page y of every row boundary: each row's top, then the bottom of the
    /// last row. The engine holds an invisible anchor stroke at each, so its
    /// undo and redo carry the layout along with the ink.
    pub fn boundaries(&self) -> Vec<f64> {
        self.edges.clone()
    }

    /// Take row heights from the anchors' positions after an undo or redo.
    /// Returns whether anything changed. Anchors that do not fit (wrong
    /// count, rows shorter than their slide) are ignored: a damaged anchor
    /// must never break the page.
    pub fn follow_boundaries(&mut self, ys: &[f64]) -> bool {
        if ys.len() != self.rows.len() + 1 {
            return false;
        }
        let extras: Vec<f64> = self
            .rows
            .iter()
            .zip(ys.windows(2))
            .map(|(row, w)| w[1] - w[0] - (row.slide_height() + ROW_PAD))
            .collect();
        if extras.iter().any(|e| !e.is_finite() || *e < -0.5) {
            return false;
        }
        let mut changed = false;
        for (row, extra) in self.rows.iter_mut().zip(extras) {
            let extra = (extra.max(0.0) * 1000.0).round() / 1000.0;
            if (row.extra_height - extra).abs() > 1e-6 {
                row.extra_height = extra;
                row.reserved = row.reserved.min(extra);
                changed = true;
            }
        }
        if changed {
            self.rebuild_edges(0);
        }
        changed
    }

    /// The rows as saved in `page.json`.
    pub fn to_specs(&self) -> Vec<RowSpec> {
        self.rows
            .iter()
            .map(|r| RowSpec {
                slide: r.slide,
                extra_height: r.extra_height,
                reserved: r.reserved,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_tracks_growth_tidy_and_undo() {
        let mut layout = DeckLayout::new(&specs(&[0.; 4]), &[2.; 4], 800.).unwrap();
        let before = layout.boundaries();
        assert_eq!(layout.visible(420., 840.), 0..3);
        assert_eq!(layout.visible(2000., 2400.), 4..4);
        assert_eq!(layout.visible(-100., -5.), 0..0);
        layout.grow(0);
        assert_eq!(layout.visible(500., 550.), 0..1);
        layout.tidy(0, None);
        assert_eq!(layout.visible(500., 550.), 1..2);
        layout.grow(2);
        assert!(layout.follow_boundaries(&before));
        assert_eq!(layout.boundaries(), before);
    }

    #[test]
    #[ignore = "microbenchmark, run with --release --ignored --nocapture"]
    fn benchmark_viewport() {
        use std::hint::black_box;
        let layout = DeckLayout::new(&specs(&[0.; 1000]), &[2.; 1000], 800.).unwrap();
        let start = std::time::Instant::now();
        for n in 0..100 {
            let top = black_box(n as f64 * 4000.);
            let bottom = top + 900.;
            let mut y = 0.;
            let mut expected = Vec::new();
            for (i, row) in layout.rows.iter().enumerate() {
                y += row.height();
                if y >= top && y - row.height() <= bottom {
                    expected.push(i);
                }
            }
            assert_eq!(layout.visible(top, bottom).collect::<Vec<_>>(), expected);
        }
        eprintln!("100 linear passes + validation: {:?}", start.elapsed());
        let start = std::time::Instant::now();
        for n in 0..100_000 {
            let top = black_box((n % 100) as f64 * 4000.);
            black_box(layout.visible(top, top + 900.));
        }
        eprintln!("100000 indexed viewport lookups: {:?}", start.elapsed());
    }

    fn specs(extra: &[f64]) -> Vec<RowSpec> {
        extra
            .iter()
            .enumerate()
            .map(|(i, e)| RowSpec {
                slide: i as u32 + 1,
                extra_height: *e,
                reserved: 0.,
            })
            .collect()
    }

    const WIDE: f64 = 16.0 / 9.0;
    /// The width pages had before it became a per-page setting.
    const SLIDE_W: f64 = 520.0;

    fn layout(extra: &[f64]) -> DeckLayout {
        DeckLayout::new(&specs(extra), &vec![WIDE; extra.len()], SLIDE_W).unwrap()
    }

    #[test]
    fn row_height_comes_from_the_slide_aspect() {
        let l = DeckLayout::new(&specs(&[0.0, 0.0]), &[WIDE, 4.0 / 3.0], SLIDE_W).unwrap();
        assert!((l.row(0).height() - (SLIDE_W * 9.0 / 16.0 + ROW_PAD)).abs() < 1e-9);
        assert!((l.row(1).height() - (SLIDE_W * 3.0 / 4.0 + ROW_PAD)).abs() < 1e-9);
        assert_eq!(l.top(1), l.row(0).height());
    }

    #[test]
    fn slide_width_scales_the_whole_row() {
        let rows = specs(&[0.0, 0.0]);
        let narrow = DeckLayout::new(&rows, &[WIDE; 2], 520.0).unwrap();
        let wide = DeckLayout::new(&rows, &[WIDE; 2], 800.0).unwrap();
        assert_eq!(wide.slide_w(), 800.0);
        assert!((wide.slide_rect(0).3 - 800.0 * 9.0 / 16.0).abs() < 1e-9);
        assert!(wide.row(0).height() > narrow.row(0).height());
        assert_eq!(wide.slide_rect(0).2, 800.0);
    }

    #[test]
    fn missing_or_bad_aspect_is_an_error() {
        assert!(DeckLayout::new(&specs(&[0.0, 0.0]), &[WIDE], SLIDE_W).is_err());
        assert!(DeckLayout::new(&specs(&[0.0]), &[0.0], SLIDE_W).is_err());
        assert!(DeckLayout::new(&specs(&[0.0]), &[f64::NAN], SLIDE_W).is_err());
    }

    #[test]
    fn slide_sits_inside_its_row() {
        let l = layout(&[0.0, 300.0]);
        let (x, y, w, h) = l.slide_rect(1);
        assert_eq!(x, SLIDE_X);
        assert!(y >= l.top(1) && y + h <= l.bottom(1));
        assert_eq!(w, SLIDE_W);
    }

    #[test]
    fn owner_row_clamps_to_the_ends() {
        let l = layout(&[0.0, 0.0, 0.0]);
        assert_eq!(l.owner_row(-50.0), Some(0));
        assert_eq!(l.owner_row(l.top(1) + 1.0), Some(1));
        assert_eq!(l.owner_row(l.total_height() + 500.0), Some(2));
        assert_eq!(layout(&[]).owner_row(10.0), None);
    }

    #[test]
    fn band_is_the_bottom_strip_of_one_row() {
        let l = layout(&[0.0, 0.0]);
        let b = l.bottom(0);
        assert_eq!(l.band_at(b - 1.0), Some(0));
        assert_eq!(l.band_at(b - BAND_H - 1.0), None);
        assert_eq!(l.band_at(b + 1.0), None);
        assert_eq!(l.band_at(l.bottom(1) - 1.0), Some(1));
    }

    #[test]
    fn growing_shifts_rows_below_by_one_step() {
        let mut l = layout(&[0.0, 0.0, 0.0]);
        let (old_bottom, old_top2) = (l.bottom(0), l.top(2));
        let shift = l.grow(0);
        assert_eq!(
            shift,
            Shift {
                at: old_bottom,
                delta: GROWTH_STEP
            }
        );
        assert_eq!(l.top(2), old_top2 + GROWTH_STEP);
        assert_eq!(l.row(0).extra_height, GROWTH_STEP);
    }

    #[test]
    fn grown_row_moves_its_own_band_down() {
        let mut l = layout(&[0.0]);
        let y = l.bottom(0) - 10.0;
        assert_eq!(l.band_at(y), Some(0));
        l.grow(0);
        assert_eq!(l.band_at(y), None, "old band spot is now writing space");
    }

    #[test]
    fn tidy_collapses_empty_space_in_whole_steps() {
        let mut l = layout(&[450.0, 0.0]);
        let shift = l.tidy(0, None).unwrap();
        assert_eq!(shift.delta, -450.0);
        assert_eq!(l.row(0).extra_height, 0.0);
    }

    #[test]
    fn tidy_never_cuts_into_ink_or_its_band() {
        let mut l = layout(&[450.0]);
        let base = l.row(0).slide_height() + ROW_PAD;
        // Ink reaches into the second step: only the third step may go.
        let ink = base + 200.0;
        let shift = l.tidy(0, Some(ink)).unwrap();
        assert_eq!(shift.delta, -150.0);
        assert!(l.row(0).height() >= ink + BAND_H);
    }

    #[test]
    fn tidy_does_nothing_when_ink_fills_the_row() {
        let mut l = layout(&[300.0]);
        let ink = l.row(0).height() - BAND_H;
        assert_eq!(l.tidy(0, Some(ink)), None);
        assert_eq!(l.row(0).extra_height, 300.0);
        assert_eq!(layout(&[0.0]).tidy(0, None), None);
    }

    #[test]
    fn tidy_ignores_partial_steps() {
        let mut l = layout(&[100.0]);
        assert_eq!(l.tidy(0, None), None);
    }

    #[test]
    fn boundaries_are_the_row_tops_and_the_page_bottom() {
        let l = layout(&[0.0, 150.0, 0.0]);
        let ys = l.boundaries();
        assert_eq!(ys.len(), 4);
        assert_eq!(ys[0], 0.0);
        assert_eq!(ys[1], l.top(1));
        assert_eq!(ys[2], l.top(2));
        assert_eq!(ys[3], l.total_height());
    }

    #[test]
    fn rows_follow_moved_boundaries() {
        let mut l = layout(&[0.0, 0.0, 0.0]);
        let mut ys = l.boundaries();
        // Row 0 grew by a step: every boundary below it moved.
        for y in &mut ys[1..] {
            *y += GROWTH_STEP;
        }
        assert!(l.follow_boundaries(&ys));
        assert_eq!(l.row(0).extra_height, GROWTH_STEP);
        assert_eq!(l.row(1).extra_height, 0.0);
        assert!(!l.follow_boundaries(&ys), "nothing changed the second time");
        // And back, as an undo would.
        assert!(l.follow_boundaries(&layout(&[0.0, 0.0, 0.0]).boundaries()));
        assert_eq!(l.row(0).extra_height, 0.0);
    }

    #[test]
    fn damaged_boundaries_are_ignored() {
        let mut l = layout(&[150.0, 0.0]);
        let before = l.clone();
        assert!(!l.follow_boundaries(&[0.0, 100.0]), "wrong count");
        assert!(
            !l.follow_boundaries(&[0.0, 10.0, 500.0]),
            "row shorter than its slide"
        );
        assert!(!l.follow_boundaries(&[0.0, f64::NAN, 500.0]));
        assert_eq!(l, before);
    }

    #[test]
    fn specs_round_trip() {
        let l = layout(&[0.0, 150.0, 300.0]);
        assert_eq!(l.to_specs(), specs(&[0.0, 150.0, 300.0]));
    }
}
