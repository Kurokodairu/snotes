//! Fast-stroke check: per-stroke numbers that show dropped pen samples
//! (`SNOTES_LOG_PEN=1` prints one line after each pen stroke). Pure logic,
//! no GTK types.

use std::time::{Duration, Instant};

/// Samples of one pen stroke, as they reached the canvas.
#[derive(Debug, Default)]
pub struct StrokeStats {
    points: usize,
    first: Option<Instant>,
    last: Option<(f64, f64, Instant)>,
    max_gap: Duration,
    max_dist: f64,
}

impl StrokeStats {
    /// Add the next sample (widget pixels, with its time).
    pub fn push(&mut self, x: f64, y: f64, at: Instant) {
        if let Some((lx, ly, lt)) = self.last {
            self.max_gap = self.max_gap.max(at.saturating_duration_since(lt));
            self.max_dist = self.max_dist.max((x - lx).hypot(y - ly));
        }
        self.first.get_or_insert(at);
        self.last = Some((x, y, at));
        self.points += 1;
    }

    pub fn is_empty(&self) -> bool {
        self.points == 0
    }

    /// One line for the log, then start over for the next stroke.
    pub fn finish(&mut self) -> String {
        let duration = match (self.first, self.last) {
            (Some(first), Some((_, _, last))) => last.saturating_duration_since(first),
            _ => Duration::ZERO,
        };
        let line = format!(
            "stroke points={} duration_ms={:.1} max_gap_ms={:.1} max_step_px={:.1}",
            self.points,
            duration.as_secs_f64() * 1000.0,
            self.max_gap.as_secs_f64() * 1000.0,
            self.max_dist,
        );
        *self = Self::default();
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_reports_count_duration_and_the_largest_gaps() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut s = StrokeStats::default();
        assert!(s.is_empty());
        s.push(0.0, 0.0, t);
        s.push(3.0, 4.0, t + ms(4));
        s.push(3.0, 4.0, t + ms(30)); // a dropped stretch: 26 ms, no movement
        s.push(15.0, 9.0, t + ms(34)); // a long jump: 13 px
        assert!(!s.is_empty());
        assert_eq!(
            s.finish(),
            "stroke points=4 duration_ms=34.0 max_gap_ms=26.0 max_step_px=13.0"
        );
        assert!(s.is_empty(), "finish starts over");
    }

    #[test]
    fn a_single_sample_has_no_gaps() {
        let mut s = StrokeStats::default();
        s.push(5.0, 5.0, Instant::now());
        assert_eq!(
            s.finish(),
            "stroke points=1 duration_ms=0.0 max_gap_ms=0.0 max_step_px=0.0"
        );
    }

    #[test]
    fn samples_out_of_order_do_not_panic() {
        let t = Instant::now() + Duration::from_millis(50);
        let mut s = StrokeStats::default();
        s.push(0.0, 0.0, t);
        s.push(1.0, 0.0, t - Duration::from_millis(10));
        assert!(s.finish().starts_with("stroke points=2 duration_ms=0.0"));
    }
}
