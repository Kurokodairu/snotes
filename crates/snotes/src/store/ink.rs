//! Ink files: strokes as points of x, y, pressure and time.

use super::{non_negative, read_versioned, StoreError, SCHEMA};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InkFile {
    pub schema: u32,
    pub strokes: Vec<Stroke>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeTool {
    Pen,
    Highlighter,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBox {
    pub content: String,
    pub size: f64,
    pub wrap: Option<f64>,
    /// Linear transform, in row order. The first point holds the origin.
    pub transform: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextBox>,
    pub tool: StrokeTool,
    /// RGBA, 0.0..=1.0.
    pub colour: [f32; 4],
    pub width: f64,
    /// `[x, y, pressure, t]`; `t` is ms since the stroke's first point.
    /// Deck rows store y relative to the row top.
    pub points: Vec<[f64; 4]>,
}

impl InkFile {
    pub fn empty() -> Self {
        Self {
            schema: SCHEMA,
            strokes: Vec::new(),
        }
    }

    /// Nothing sits left of x = 0, and points have at least a position.
    pub fn validate(&self) -> Result<(), StoreError> {
        for (i, stroke) in self.strokes.iter().enumerate() {
            if let Some(t) = &stroke.text {
                if t.content.trim().is_empty()
                    || !(1.0..=512.0).contains(&t.size)
                    || t.wrap.is_some_and(|w| !(1.0..=100_000.0).contains(&w))
                    || t.transform.iter().any(|x| !x.is_finite())
                {
                    return Err(StoreError::Invalid(format!(
                        "invalid text box in stroke {i}"
                    )));
                }
            }
            if stroke.points.is_empty() {
                return Err(StoreError::Invalid(format!("stroke {i} has no points")));
            }
            if stroke.points.iter().any(|p| !non_negative(p[0])) {
                return Err(StoreError::Invalid(format!(
                    "stroke {i} goes left of the page edge"
                )));
            }
        }
        Ok(())
    }
}

pub(super) fn load_or_empty(path: &Path) -> Result<InkFile, StoreError> {
    if !path.exists() {
        return Ok(InkFile::empty());
    }
    let ink: InkFile = read_versioned(path)?;
    ink.validate()?;
    Ok(ink)
}
