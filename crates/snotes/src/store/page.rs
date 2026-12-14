//! `page.json`: layout only. Deck pages list rows, free pages list objects.

use super::{non_negative, positive, read_versioned, StoreError, SCHEMA};
use crate::layout::{DeckMode, BELOW_MARGIN};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageFile {
    pub schema: u32,
    /// Display name. Optional: a page without one shows its folder id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(flatten)]
    pub body: PageBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PageBody {
    Deck { deck: DeckRef, rows: Vec<RowSpec> },
    Free { objects: Vec<Object> },
}

/// The imported PDF, stored as `file` next to `page.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeckRef {
    pub file: String,
    /// Checked on open to notice a replaced or damaged PDF.
    pub sha256: String,
    pub pages: u32,
    /// Width the slides are drawn at, in document units. Pages written before
    /// this field existed used 520.
    #[serde(default = "legacy_slide_width")]
    pub slide_width: f64,
    /// Schema 3. Older pages always fit a right margin.
    #[serde(default)]
    pub mode: DeckMode,
}

fn legacy_slide_width() -> f64 {
    520.0
}

/// One row: a slide plus extra writing height. Heights are derived, never stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowSpec {
    /// 1-based slide number in the deck.
    pub slide: u32,
    pub extra_height: f64,
    /// User-reserved part of extra_height, not reclaimed by automatic tidy.
    #[serde(default)]
    pub reserved: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ObjectKind,
    /// Path inside the page folder, e.g. `assets/ab12.png`.
    pub asset: String,
    /// One-based page of a shared imported PDF. Legacy objects default to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<u32>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Image,
    PdfPage,
}

impl PageFile {
    pub fn new_deck(deck: DeckRef) -> Self {
        let reserved = if deck.mode == DeckMode::Below {
            BELOW_MARGIN
        } else {
            0.
        };
        let rows = (1..=deck.pages)
            .map(|slide| RowSpec {
                slide,
                extra_height: reserved,
                reserved,
            })
            .collect();
        Self {
            schema: SCHEMA,
            title: None,
            body: PageBody::Deck { deck, rows },
        }
    }

    pub fn new_free() -> Self {
        Self {
            schema: SCHEMA,
            title: None,
            body: PageBody::Free {
                objects: Vec::new(),
            },
        }
    }

    pub fn with_title(mut self, title: Option<String>) -> Self {
        self.title = title;
        self
    }

    /// Format rules: slides exist and are unique, nothing sits left of x = 0.
    pub fn validate(&self) -> Result<(), StoreError> {
        let bad = |msg: String| Err(StoreError::Invalid(msg));
        match &self.body {
            PageBody::Deck { deck, rows } => {
                if !local_asset(&deck.file) || deck.mode == DeckMode::Canvas {
                    return bad("invalid deck file or mode".into());
                }
                if !(deck.slide_width.is_finite() && (100.0..=4000.0).contains(&deck.slide_width)) {
                    return bad(format!("slide width {} is out of range", deck.slide_width));
                }
                let mut seen = HashSet::new();
                for row in rows {
                    if row.slide == 0 || row.slide > deck.pages {
                        return bad(format!(
                            "row slide {} outside deck of {} pages",
                            row.slide, deck.pages
                        ));
                    }
                    if !seen.insert(row.slide) {
                        return bad(format!("slide {} appears in two rows", row.slide));
                    }
                    if !non_negative(row.reserved) || row.reserved > row.extra_height {
                        return bad(format!("row {} has invalid reserved height", row.slide));
                    }
                    if !non_negative(row.extra_height) {
                        return bad(format!("row {} has negative extra_height", row.slide));
                    }
                }
            }
            PageBody::Free { objects } => {
                let mut seen = HashSet::new();
                for o in objects {
                    if !seen.insert(o.id.as_str()) {
                        return bad(format!("duplicate object id {}", o.id));
                    }
                    if !local_asset(&o.asset)
                        || o.slide == Some(0)
                        || (o.kind == ObjectKind::Image && o.slide.is_some())
                    {
                        return bad(format!("invalid asset or slide for {}", o.id));
                    }
                    if !non_negative(o.x) {
                        return bad(format!("object {} is left of the page edge", o.id));
                    }
                    if !(positive(o.w) && positive(o.h)) {
                        return bad(format!("object {} has no size", o.id));
                    }
                }
            }
        }
        Ok(())
    }
}

fn local_asset(name: &str) -> bool {
    !name.is_empty()
        && Path::new(name)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub(super) fn load(path: &Path) -> Result<PageFile, StoreError> {
    read_versioned(path)
}
