//! Spike: fake elastic rows (placeholder slide + writing margin) to feel out
//! the growth step. Throwaway; the real row model comes with the page format.

/// Width of the page the rows span, in document units.
pub const PAGE_W: f64 = 1123.0;
pub const SLIDE_W: f64 = 520.0;
pub const SLIDE_H: f64 = 293.0;
pub const SLIDE_X: f64 = 20.0;
const ROW_PAD: f64 = 20.0;
/// Height of the growth band at the bottom of a row.
pub const BAND_H: f64 = 50.0;

/// How much a row grows when a stroke ends in its growth band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GrowthStep {
    Off,
    Fixed(f64),
    SlideFraction(f64),
}

impl GrowthStep {
    pub fn px(self) -> f64 {
        match self {
            Self::Off => 0.0,
            Self::Fixed(px) => px,
            Self::SlideFraction(f) => SLIDE_H * f,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Off => "off".into(),
            Self::Fixed(px) => format!("fixed {px:.0}"),
            Self::SlideFraction(f) => format!("{:.0}% of slide ({:.0})", f * 100.0, self.px()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rows {
    heights: Vec<f64>,
}

impl Default for GrowthStep {
    fn default() -> Self {
        Self::Fixed(150.0)
    }
}

impl Default for Rows {
    fn default() -> Self {
        Self::new(4)
    }
}

impl Rows {
    pub fn new(count: usize) -> Self {
        Self {
            heights: vec![SLIDE_H + ROW_PAD; count],
        }
    }

    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn top(&self, i: usize) -> f64 {
        self.heights[..i].iter().sum()
    }

    pub fn bottom(&self, i: usize) -> f64 {
        self.top(i) + self.heights[i]
    }

    /// The row whose growth band contains document y, if any.
    pub fn band_at(&self, y: f64) -> Option<usize> {
        (0..self.len()).find(|&i| y >= self.bottom(i) - BAND_H && y < self.bottom(i))
    }

    pub fn grow(&mut self, i: usize, delta: f64) {
        self.heights[i] += delta;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_stack_and_grow() {
        let mut r = Rows::new(3);
        let h = r.bottom(0);
        assert_eq!(r.top(1), h);
        r.grow(0, 100.0);
        assert_eq!(r.top(1), h + 100.0);
        assert_eq!(r.bottom(2), 3.0 * h + 100.0);
    }

    #[test]
    fn band_is_the_bottom_strip_of_one_row() {
        let r = Rows::new(2);
        let b = r.bottom(0);
        assert_eq!(r.band_at(b - 1.0), Some(0));
        assert_eq!(r.band_at(b - BAND_H - 1.0), None);
        assert_eq!(r.band_at(b + 1.0), None); // top of row 1
        assert_eq!(r.band_at(r.bottom(1) - 1.0), Some(1));
    }

    #[test]
    fn step_sizes() {
        assert_eq!(GrowthStep::Off.px(), 0.0);
        assert_eq!(GrowthStep::Fixed(150.0).px(), 150.0);
        assert_eq!(GrowthStep::SlideFraction(0.5).px(), SLIDE_H * 0.5);
    }
}
