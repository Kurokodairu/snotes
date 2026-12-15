//! Ink in and out of the engine: strokes as plain point lists, so storage
//! never depends on rnote's own stroke types. Goes through engine snapshots,
//! because the store's stroke access is crate-private.

// Not called from the page session yet.
#![allow(dead_code)]

use super::{InkEngine, Rgba, Update};
use nalgebra as na;
use rnote_compose::penpath::Element;
use rnote_compose::shapes::{Line, Shape, Shapeable};
use rnote_compose::style::smooth::SmoothOptions;
use rnote_compose::{Color, PenPath, Style};
use rnote_engine::store::chrono_comp::StrokeLayer;
use rnote_engine::store::StrokeKey;
use rnote_engine::strokes::{BrushStroke, ShapeStroke, Stroke, TextStroke};
use rnote_engine::Drawable;
use serde_json::json;
use slotmap::SecondaryMap;
use std::sync::Arc;

/// Points used to approximate an ellipse outline.
const ELLIPSE_POINTS: usize = 64;

/// Row boundaries are held by invisible one-point strokes this far left of
/// the page. Pen input is clamped at x = 0, so no tool can reach them, but the
/// vertical-space tool and undo/redo move them together with the ink.
pub(super) const ANCHOR_X: f64 = -1000.0;

/// How far the marker moves per change to a free page's images. The vertical
/// tool ignores drags shorter than 10 units, so a step is larger.
pub const MARKER_STEP: f64 = 20.0;

/// An anchor is a short vertical line from its boundary down. It must reach
/// further down than `layout::MAX_STAY_REACH` (so the anchor just below the
/// edge of a growing row always moves) and be shorter than any row (so the
/// anchors above never move).
const ANCHOR_LEN: f64 = 80.0;

pub(super) fn is_anchor(stroke: &Stroke) -> bool {
    matches!(stroke, Stroke::BrushStroke(b) if b.path.start.pos.x <= ANCHOR_X / 2.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InkTool {
    Pen,
    Highlighter,
}

/// One stroke in page coordinates. Points are `[x, y, pressure]`.
#[derive(Debug, Clone, PartialEq)]
pub struct InkStroke {
    pub text: Option<crate::store::TextBox>,
    pub tool: InkTool,
    /// RGBA, 0.0..=1.0.
    pub colour: [f32; 4],
    pub width: f64,
    pub points: Vec<[f64; 3]>,
    /// Milliseconds from contact. Empty for synthetic or legacy strokes.
    pub times: Vec<f64>,
}

pub(super) fn supported(stroke: &Stroke) -> bool {
    match stroke {
        Stroke::TextStroke(t) => {
            !t.text.trim().is_empty() && t.text_style.ranged_text_attributes.is_empty()
        }
        Stroke::BrushStroke(b) => smooth_parts(&b.style).is_some(),
        Stroke::ShapeStroke(s) => {
            smooth_parts(&s.style).is_some_and(|(_, w)| shape_points(&s.shape, w).is_some())
        }
        _ => false,
    }
}

fn smooth_parts(style: &Style) -> Option<([f32; 4], f64)> {
    let Style::Smooth(o) = style else {
        return None;
    };
    let c = o.stroke_color?;
    Some((
        [c.r as f32, c.g as f32, c.b as f32, c.a as f32],
        o.stroke_width,
    ))
}

/// Outline of a shape as points, for the shapes the toolbar can draw.
fn shape_points(shape: &Shape, width: f64) -> Option<Vec<[f64; 3]>> {
    let p = |v: na::Point2<f64>| [v.x, v.y, 0.5];
    match shape {
        Shape::Line(l) => Some(vec![[l.start.x, l.start.y, 0.5], [l.end.x, l.end.y, 0.5]]),
        // One polyline: stem, then both barbs of the head, with the barb
        // geometry rnote uses for the live arrow (length depends on width).
        Shape::Arrow(a) => {
            let v = |v: na::Vector2<f64>| [v.x, v.y, 0.5];
            Some(vec![
                v(a.start),
                v(a.tip),
                v(a.compute_lline(Some(width))),
                v(a.tip),
                v(a.compute_rline(Some(width))),
            ])
        }
        Shape::Rectangle(r) => {
            let h = r.cuboid.half_extents;
            let corner = |sx: f64, sy: f64| p(r.transform.affine * na::point![sx * h.x, sy * h.y]);
            Some(vec![
                corner(-1.0, -1.0),
                corner(1.0, -1.0),
                corner(1.0, 1.0),
                corner(-1.0, 1.0),
                corner(-1.0, -1.0),
            ])
        }
        Shape::Ellipse(e) => Some(
            (0..=ELLIPSE_POINTS)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / ELLIPSE_POINTS as f64;
                    p(e.transform.affine * na::point![e.radii.x * a.cos(), e.radii.y * a.sin()])
                })
                .collect(),
        ),
        _ => None,
    }
}

/// The rnote stroke for a plain point list: a brush stroke in the smooth style.
fn to_rnote(s: &InkStroke) -> Option<Stroke> {
    if let Some(text) = &s.text {
        let p = s.points.first()?;
        let mut t = TextStroke::default();
        t.text.clone_from(&text.content);
        t.text_style.font_family = "sans-serif".into();
        t.text_style.font_size = text.size;
        t.text_style.color = Rgba(s.colour[0], s.colour[1], s.colour[2], s.colour[3]).into();
        t.text_style.set_max_width(text.wrap);
        let [a, b, c, d] = text.transform;
        t.transform.affine = na::Affine2::from_matrix_unchecked(na::Matrix3::new(
            a, b, p[0], c, d, p[1], 0., 0., 1.,
        ));
        return Some(Stroke::TextStroke(t));
    }
    let elements = s
        .points
        .iter()
        .map(|p| Element::new(na::vector![p[0], p[1]], p[2]));
    let path = PenPath::try_from_elements(elements)?;
    let options = SmoothOptions {
        stroke_width: s.width,
        stroke_color: Some(Color::new(
            f64::from(s.colour[0]),
            f64::from(s.colour[1]),
            f64::from(s.colour[2]),
            f64::from(s.colour[3]),
        )),
        ..SmoothOptions::default()
    };
    Some(Stroke::BrushStroke(BrushStroke::from_penpath(
        path,
        Style::Smooth(options),
    )))
}

/// Draw strokes into a cairo context in page units, with rnote's own brush
/// renderer so exported ink matches the canvas. Highlighters go first, below
/// the pen, as on the canvas.
pub fn draw_strokes(cr: &cairo::Context, strokes: &[InkStroke]) -> Result<(), String> {
    let mut cx = piet_cairo::CairoRenderContext::new(cr);
    for tool in [InkTool::Highlighter, InkTool::Pen] {
        for s in strokes.iter().filter(|s| s.tool == tool) {
            if let Some(stroke) = to_rnote(s) {
                stroke.draw(&mut cx, 1.0).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Width of one grid cell, in document units.
const GRID_CELL: f64 = 25.0;

// Rnote can add or remove points during smoothing. Preserve exact sample
// times on unmodified paths, interpolating only when the point counts differ.
fn sample_times(raw: &[f64], count: usize) -> Vec<f64> {
    if raw.is_empty() || count < 2 || raw.last() == Some(&0.) {
        return Vec::new();
    }
    if raw.len() == count {
        return raw.to_vec();
    }
    (0..count)
        .map(|i| {
            let pos = (i * (raw.len() - 1)) as f64 / (count - 1) as f64;
            let lo = pos.floor() as usize;
            raw[lo] + (raw[pos.ceil() as usize] - raw[lo]) * pos.fract()
        })
        .collect()
}

impl InkEngine {
    /// Attach timing to Rnote's stable stroke key, so moves, row shifts
    /// and undo/redo keep timing without maintaining another history.
    pub(super) fn finish_timing(&mut self) {
        if self.sample_times.len() < 2 || self.sample_times.last() == Some(&0.) {
            return;
        }
        let snap = self.inner.take_snapshot();
        let newest = snap
            .stroke_components
            .keys()
            .filter(|&k| !is_anchor(&snap.stroke_components[k]))
            .max_by_key(|&k| snap.chrono_components.get(k).map(|v| **v));
        if let Some(key) = newest {
            self.timings
                .insert(key, std::mem::take(&mut self.sample_times));
        }
    }

    /// A grid drag just ended: swap the rectangle the shaper committed for the
    /// grid's lines, as one history step. The rectangle's step is undone first,
    /// so recording the lines drops it from the redo list and nothing of it is
    /// left behind. The engine inserts the lines selected and switches to its
    /// selector, so the toolbar's tool is restored afterwards (which also
    /// deselects them, see below).
    pub(super) fn replace_rectangle_by_grid(&mut self, a: (f64, f64), b: (f64, f64)) -> Update {
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        let cells = |len: f64| ((len / GRID_CELL).round() as usize).max(1);
        let (cols, rows) = (cells(x1 - x0), cells(y1 - y0));
        let style = Style::Smooth(
            self.config
                .read()
                .pens_config
                .shaper_config
                .smooth_options
                .clone(),
        );
        let line = |from: [f64; 2], to: [f64; 2]| {
            (
                Stroke::ShapeStroke(ShapeStroke::new(
                    Shape::Line(Line {
                        start: na::vector![from[0], from[1]],
                        end: na::vector![to[0], to[1]],
                    }),
                    style.clone(),
                )),
                None,
            )
        };
        let mut lines = Vec::with_capacity(cols + rows + 2);
        for i in 0..=cols {
            let x = x0 + (x1 - x0) * i as f64 / cols as f64;
            lines.push(line([x, y0], [x, y1]));
        }
        for j in 0..=rows {
            let y = y0 + (y1 - y0) * j as f64 / rows as f64;
            lines.push(line([x0, y], [x1, y]));
        }
        let now = std::time::Instant::now();
        let mut update: Update = self.inner.undo(now).into();
        update.merge(self.inner.import_generated_content(lines, false).into());
        update.merge(self.set_tool(self.tool));
        // Leaving the selector cancels its selection, and that records a
        // second step with the same lines. Fold it into the first: step back,
        // then let the latest entry take the current state, which drops the
        // duplicate from the redo list.
        update.merge(self.inner.undo(now).into());
        update.merge(self.inner.update_latest_history_entry(now).into());
        update.modified = true;
        update
    }

    /// All strokes in drawing order, plus how many could not be converted
    /// (embedded images and unsupported shapes).
    pub fn export_strokes(&self) -> (Vec<InkStroke>, usize) {
        let snap = self.inner.take_snapshot();
        let mut keys: Vec<StrokeKey> = snap.stroke_components.keys().collect();
        keys.sort_by_key(|k| snap.chrono_components.get(*k).map(|c| **c));
        let mut out = Vec::new();
        let mut skipped = 0;
        for key in keys {
            if is_anchor(&snap.stroke_components[key]) {
                continue;
            }
            let highlighter = snap
                .chrono_components
                .get(key)
                .is_some_and(|c| c.layer == StrokeLayer::Highlighter);
            let converted = match &*snap.stroke_components[key] {
                Stroke::TextStroke(t) => {
                    let m = t.transform.affine.matrix();
                    let bounds = t.bounds();
                    let color = t.text_style.color;
                    out.push(InkStroke {
                        text: Some(crate::store::TextBox {
                            content: t.text.clone(),
                            size: t.text_style.font_size,
                            wrap: t.text_style.max_width(),
                            transform: [m[(0, 0)], m[(0, 1)], m[(1, 0)], m[(1, 1)]],
                        }),
                        times: Vec::new(),
                        tool: InkTool::Pen,
                        colour: [
                            color.r as f32,
                            color.g as f32,
                            color.b as f32,
                            color.a as f32,
                        ],
                        width: 1.,
                        points: vec![
                            [m[(0, 2)].max(0.), m[(1, 2)], 1.],
                            [bounds.maxs.x.max(0.), bounds.maxs.y, 1.],
                            [bounds.mins.x.max(0.), bounds.mins.y, 1.],
                        ],
                    });
                    continue;
                }
                Stroke::BrushStroke(b) => smooth_parts(&b.style).map(|(colour, width)| {
                    let points = b
                        .path
                        .clone()
                        .into_elements()
                        .into_iter()
                        .map(|e| [e.pos.x, e.pos.y, e.pressure])
                        .collect();
                    (colour, width, points)
                }),
                Stroke::ShapeStroke(s) => smooth_parts(&s.style).and_then(|(colour, width)| {
                    Some((colour, width, shape_points(&s.shape, width)?))
                }),
                _ => None,
            };
            match converted {
                Some((colour, width, points)) => out.push(InkStroke {
                    text: None,
                    times: self
                        .timings
                        .get(key)
                        .map(|t| sample_times(t, points.len()))
                        .unwrap_or_default(),
                    tool: if highlighter {
                        InkTool::Highlighter
                    } else {
                        InkTool::Pen
                    },
                    colour,
                    width,
                    points,
                }),
                None => skipped += 1,
            }
        }
        (out, skipped)
    }

    /// Whether anything but the invisible anchors is on the page, or a stroke
    /// is being drawn. The answer is cached until a stroke ends or the history
    /// moves, so asking on every frame costs nothing.
    pub fn has_ink(&self) -> bool {
        if self.stroking {
            return true;
        }
        if let Some(known) = self.has_ink_cache.get() {
            return known;
        }
        let found = self
            .inner
            .take_snapshot()
            .stroke_components
            .values()
            .any(|s| !is_anchor(s));
        self.has_ink_cache.set(Some(found));
        found
    }

    /// Page y of every row boundary, read from the anchors, top to bottom.
    pub fn boundary_ys(&self) -> Vec<f64> {
        let snap = self.inner.take_snapshot();
        let mut ys: Vec<f64> = snap
            .stroke_components
            .values()
            .filter(|s| is_anchor(s))
            .filter_map(|s| match &**s {
                Stroke::BrushStroke(b) => Some(b.path.start.pos.y),
                _ => None,
            })
            .collect();
        ys.sort_by(f64::total_cmp);
        ys
    }

    /// Replace every stroke in the engine by `strokes`, plus an anchor at each
    /// of `boundaries` (undo history resets).
    pub fn import_strokes(&mut self, strokes: &[InkStroke], boundaries: &[f64]) -> Update {
        self.load_ink(strokes, boundaries, None)
    }

    /// Configure the incoming camera before load_snapshot starts any jobs.
    /// Otherwise it starts rendering this page through the previous page's view.
    pub fn import_fitted(
        &mut self,
        strokes: &[InkStroke],
        boundaries: &[f64],
        content: f64,
        width: f64,
    ) -> Update {
        self.load_ink(strokes, boundaries, Some(Self::fit_zoom(content, width)))
    }

    fn load_ink(&mut self, strokes: &[InkStroke], boundaries: &[f64], zoom: Option<f64>) -> Update {
        let scale = self.inner.camera.scale_factor();
        let mut snap = self.inner.take_snapshot();
        if let Some(zoom) = zoom {
            let _ = snap.camera.zoom_to(zoom);
            snap.camera = snap
                .camera
                .with_offset(na::vector![-super::VIEW_GUTTER, -super::VIEW_GUTTER]);
        }
        // Keep slot generations across page switches. Late tasks from the
        // previous page must never find a new stroke with the same key.
        let comps = Arc::make_mut(&mut snap.stroke_components);
        comps.clear();
        let mut chrono = SecondaryMap::new();
        self.timings.clear();
        let anchors = boundaries.iter().map(|y| InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0; 4],
            width: 0.01,
            points: vec![[ANCHOR_X, *y, 0.5], [ANCHOR_X, *y + ANCHOR_LEN, 0.5]],
        });
        for (i, s) in anchors.chain(strokes.iter().cloned()).enumerate() {
            let Some(stroke) = to_rnote(&s) else {
                continue;
            };
            let key = comps.insert(Arc::new(stroke));
            if !s.times.is_empty() {
                self.timings.insert(key, s.times);
            }
            let layer = match s.tool {
                InkTool::Pen => json!({ "user_layer": 0 }),
                InkTool::Highlighter => json!("highlighter"),
            };
            let component = serde_json::from_value(json!({ "t": i + 1, "layer": layer }))
                .expect("chrono component json matches rnote's format");
            chrono.insert(key, Arc::new(component));
        }
        self.has_ink_cache.set(None);
        snap.chrono_counter = u32::try_from(comps.len()).unwrap_or(u32::MAX);
        snap.chrono_components = Arc::new(chrono);
        let mut update: Update = self.inner.load_snapshot(snap).into();
        // Rnote snapshots omit the display scale.
        update.merge(self.set_scale_factor(scale));
        update
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PenSample, PenTool, Rgba, ShapeKind, Tool};
    use super::*;
    use crate::state::{EraserMode, InkSettings};
    use std::time::{Duration, Instant};

    fn active() -> InkEngine {
        let mut e = InkEngine::new();
        e.set_viewport_size(800.0, 600.0);
        e
    }

    fn draw(e: &mut InkEngine, from: (f64, f64), to: (f64, f64)) {
        let t = Instant::now();
        let at = |f: f64| PenSample {
            x: from.0 + (to.0 - from.0) * f,
            y: from.1 + (to.1 - from.1) * f,
            pressure: 0.4 + 0.4 * f,
        };
        e.pen_proximity(at(0.0), PenTool::Pen, t);
        for i in 0..=10 {
            e.pen_down(at(f64::from(i) / 10.0), PenTool::Pen, t);
        }
        e.pen_proximity(at(1.0), PenTool::Pen, t);
    }

    fn page(strokes: &[InkStroke]) -> Vec<InkStroke> {
        let mut e = active();
        e.import_strokes(strokes, &[]);
        e.export_strokes().0
    }

    fn sample_stroke(tool: InkTool) -> InkStroke {
        InkStroke {
            text: None,
            times: Vec::new(),
            tool,
            colour: [0.0, 0.5, 1.0, 1.0],
            width: 3.0,
            points: vec![
                [100.0, 120.0, 0.3],
                [140.0, 130.0, 0.6],
                [180.0, 125.0, 0.9],
            ],
        }
    }

    #[test]
    fn switching_pages_retires_render_keys_and_preserves_display_scale() {
        let mut e = active();
        e.set_scale_factor(2.);
        let ink = [sample_stroke(InkTool::Pen)];
        e.import_fitted(&ink, &[], 1600., 800.);
        let first = e.inner.take_snapshot();
        let old = first.stroke_components.keys().next().unwrap();
        e.import_fitted(&ink, &[], 1000., 800.);
        assert!(!e.inner.take_snapshot().stroke_components.contains_key(old));
        assert_eq!(e.inner.camera.image_scale(), 1.6);
        e.handle_task(super::super::EngineTask::Zoom(0.5));
        assert_eq!(e.view().2, 0.8, "a previous page's delayed zoom is ignored");
    }

    #[cfg(feature = "gui")]
    #[test]
    #[ignore = "requires a GTK display"]
    fn delayed_ink_render_after_fit_and_pan() {
        use gtk4::glib;
        use rnote_engine::engine::EngineTask;
        gtk4::init().unwrap();
        let mut e = active();
        let mut rx = e.take_task_receiver().unwrap();
        let mut next_render = || {
            glib::MainContext::default()
                .block_on(glib::future_with_timeout(Duration::from_secs(5), async {
                    loop {
                        let task = rx.recv().await.unwrap();
                        if matches!(task, EngineTask::UpdateStrokeWithImages { .. }) {
                            break task;
                        }
                    }
                }))
                .expect("visible ink must have a render job")
        };
        let mut stroke = sample_stroke(InkTool::Pen);
        stroke.width = 12.;
        stroke.points = vec![[100., 100., 1.], [100., 3000., 1.]];
        e.import_strokes(&[stroke], &[]);
        let old_scale = next_render();
        e.fit_width(1600., 800.);
        e.handle_task(old_scale);
        let before_pan = next_render();
        assert!(matches!(
            before_pan,
            EngineTask::UpdateStrokeWithImages {
                image_scale: 0.5,
                ..
            }
        ));
        e.pan_by(0., -750.);
        e.handle_task(before_pan);
        e.handle_task(next_render());

        // Read actual pixels. A placeholder has only 13% opacity and a
        // clipped render would leave the lower sample transparent.
        let snapshot = gtk4::Snapshot::new();
        e.draw(&snapshot, 800., 600.).unwrap();
        use gtk4::prelude::SnapshotExt;
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        snapshot
            .to_node()
            .unwrap()
            .draw(&cairo::Context::new(&surface).unwrap());
        let (ox, _, zoom) = e.view();
        let x = (100. * zoom - ox).round() as usize;
        let data = surface.data().unwrap();
        for y in [50, 300, 550] {
            let i = (800 * y + x) * 4;
            let argb = u32::from_ne_bytes(data[i..i + 4].try_into().unwrap());
            assert!(argb >> 24 > 200, "expected solid ink at {x}, {y}: {argb:x}");
        }
    }

    #[test]
    fn captured_times_follow_the_stroke_through_undo_and_reload() {
        let mut e = active();
        let t = Instant::now();
        let point = |i: f64| PenSample {
            x: 130. + i * 5.,
            y: 160.,
            pressure: 0.6,
        };
        e.pen_proximity(point(0.), PenTool::Pen, t);
        for i in 0..=20 {
            e.pen_down(
                point(i as f64),
                PenTool::Pen,
                t + Duration::from_millis(i * 4),
            );
        }
        e.pen_up(point(20.), PenTool::Pen, t + Duration::from_millis(83));
        let strokes = e.export_strokes().0;
        let s = &strokes[0];
        assert_eq!(s.times.len(), s.points.len());
        assert_eq!(s.times.first(), Some(&0.));
        assert_eq!(s.times.last(), Some(&80.));
        assert!(s.times.is_sorted());
        e.undo(t + Duration::from_secs(1));
        e.redo(t + Duration::from_secs(2));
        assert_eq!(e.export_strokes().0[0].times, s.times);
        assert_eq!(page(&strokes)[0].times, s.times);
    }

    #[test]
    fn drawn_stroke_exports_with_colour_width_and_pressure() {
        let mut e = active();
        e.set_pen_style(Rgba(1.0, 0.0, 0.0, 1.0), 4.0);
        draw(&mut e, (100.0, 100.0), (300.0, 160.0));
        let (strokes, skipped) = e.export_strokes();
        assert_eq!(skipped, 0);
        assert_eq!(strokes.len(), 1);
        let s = &strokes[0];
        assert_eq!(s.tool, InkTool::Pen);
        assert_eq!(s.colour, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(s.width, 4.0);
        assert!(s.points.len() >= 2);
        assert!(s.points.iter().all(|p| (0.0..=1.0).contains(&p[2])));
    }

    #[test]
    fn highlighter_strokes_are_translucent_and_stay_so_through_the_store() {
        let mut e = active();
        e.set_pen_style(Rgba(1.0, 0.9, 0.0, 1.0), 4.0);
        e.set_tool(Tool::Highlighter);
        let t = Instant::now();
        let at = |x: f64| PenSample {
            x,
            y: 100.0,
            pressure: 0.5,
        };
        e.pen_proximity(at(100.0), PenTool::Pen, t);
        for i in 0..=10 {
            e.pen_down(at(100.0 + f64::from(i) * 20.0), PenTool::Pen, t);
        }
        e.pen_proximity(at(300.0), PenTool::Pen, t);
        let (strokes, _) = e.export_strokes();
        assert_eq!(strokes.len(), 1);
        assert_eq!(strokes[0].tool, InkTool::Highlighter);
        assert!(strokes[0].colour[3] < 1.0, "alpha {}", strokes[0].colour[3]);
        let back = page(&strokes);
        assert_eq!(back[0].tool, InkTool::Highlighter);
        assert!((back[0].colour[3] - strokes[0].colour[3]).abs() < 1e-3);
    }

    #[test]
    fn imported_strokes_come_back_unchanged() {
        let input = vec![sample_stroke(InkTool::Pen)];
        let back = page(&input);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].tool, InkTool::Pen);
        assert_eq!(back[0].width, 3.0);
        assert_eq!(back[0].points, input[0].points);
        for (a, b) in back[0].colour.iter().zip(input[0].colour) {
            assert!((a - b).abs() < 1e-3);
        }
    }

    #[test]
    fn highlighter_layer_survives_the_round_trip() {
        let back = page(&[
            sample_stroke(InkTool::Pen),
            sample_stroke(InkTool::Highlighter),
        ]);
        let tools: Vec<InkTool> = back.iter().map(|s| s.tool).collect();
        assert_eq!(tools.len(), 2);
        assert!(tools.contains(&InkTool::Pen) && tools.contains(&InkTool::Highlighter));
    }

    #[test]
    fn drawing_order_is_kept() {
        let mut a = sample_stroke(InkTool::Pen);
        a.points[0][0] = 10.0;
        let mut b = sample_stroke(InkTool::Pen);
        b.points[0][0] = 20.0;
        let mut c = sample_stroke(InkTool::Pen);
        c.points[0][0] = 30.0;
        let back = page(&[a, b, c]);
        let xs: Vec<f64> = back.iter().map(|s| s.points[0][0]).collect();
        assert_eq!(xs, [10.0, 20.0, 30.0]);
    }

    #[test]
    fn import_replaces_existing_ink_and_empty_import_clears() {
        let mut e = active();
        draw(&mut e, (100.0, 100.0), (300.0, 160.0));
        e.import_strokes(&[sample_stroke(InkTool::Pen)], &[]);
        assert_eq!(e.export_strokes().0.len(), 1);
        e.import_strokes(&[], &[]);
        assert!(e.export_strokes().0.is_empty());
    }

    #[test]
    fn import_leaves_the_camera_alone() {
        let mut e = active();
        e.pan_by(0.0, -120.0);
        let view = e.view();
        e.import_strokes(&[sample_stroke(InkTool::Pen)], &[]);
        assert_eq!(e.view(), view);
    }

    #[test]
    fn anchors_are_invisible_to_export_and_come_back_in_order() {
        let mut e = active();
        e.import_strokes(&[sample_stroke(InkTool::Pen)], &[0.0, 300.0, 650.0]);
        assert_eq!(e.export_strokes(), (vec![sample_stroke(InkTool::Pen)], 0));
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
    }

    #[test]
    fn vertical_space_moves_anchors_and_undo_puts_them_back() {
        let mut e = active();
        e.import_strokes(&[], &[0.0, 300.0, 650.0]);
        e.insert_vertical_space(300.0, 150.0, Instant::now());
        assert_eq!(e.boundary_ys(), [0.0, 450.0, 800.0]);
        e.undo(Instant::now());
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
        e.redo(Instant::now());
        assert_eq!(e.boundary_ys(), [0.0, 450.0, 800.0]);
    }

    #[test]
    fn the_marker_moves_alone_and_undo_and_redo_carry_it() {
        let mut e = active();
        let ink = sample_stroke(InkTool::Pen);
        e.import_strokes(std::slice::from_ref(&ink), &[0.0]);
        e.bump_marker(Instant::now());
        e.bump_marker(Instant::now());
        assert_eq!(e.boundary_ys(), [2.0 * MARKER_STEP]);
        assert_eq!(
            e.export_strokes().0,
            vec![ink.clone()],
            "page ink did not move"
        );
        e.undo(Instant::now());
        assert_eq!(e.boundary_ys(), [MARKER_STEP]);
        e.undo(Instant::now());
        assert_eq!(e.boundary_ys(), [0.0]);
        e.redo(Instant::now());
        assert_eq!(e.boundary_ys(), [MARKER_STEP]);
        // A new change after an undo starts from where the marker is now.
        e.bump_marker(Instant::now());
        assert_eq!(e.boundary_ys(), [2.0 * MARKER_STEP]);
        assert!(!e.can_redo());
    }

    #[test]
    fn the_marker_shares_history_with_strokes_in_order() {
        let mut e = active();
        e.import_strokes(&[], &[0.0]);
        e.bump_marker(Instant::now()); // paste
        draw(&mut e, (100.0, 100.0), (300.0, 160.0)); // write
        e.bump_marker(Instant::now()); // move
        assert_eq!((e.export_strokes().0.len(), e.boundary_ys()[0]), (1, 40.0));
        e.undo(Instant::now()); // the move
        assert_eq!((e.export_strokes().0.len(), e.boundary_ys()[0]), (1, 20.0));
        e.undo(Instant::now()); // the stroke
        assert_eq!((e.export_strokes().0.len(), e.boundary_ys()[0]), (0, 20.0));
        e.undo(Instant::now()); // the paste
        assert_eq!((e.export_strokes().0.len(), e.boundary_ys()[0]), (0, 0.0));
    }

    #[test]
    fn a_shift_with_no_ink_below_still_moves_the_last_anchor() {
        let mut e = active();
        e.import_strokes(&[], &[0.0, 300.0]);
        e.insert_vertical_space(300.0, 150.0, Instant::now());
        assert_eq!(e.boundary_ys(), [0.0, 450.0]);
    }

    fn with_eraser(mode: EraserMode) -> InkEngine {
        let mut e = active();
        e.set_ink_settings(InkSettings {
            eraser: mode,
            ..InkSettings::default()
        });
        e
    }

    #[test]
    fn neither_eraser_can_reach_the_anchors() {
        for mode in [EraserMode::WholeStrokes, EraserMode::Partial] {
            let mut e = with_eraser(mode);
            e.import_strokes(&[], &[0.0, 300.0]);
            e.set_tool(Tool::Eraser);
            // Sweep the whole left side of the page, starting inside it.
            draw(&mut e, (90.0, 0.0), (90.0, 600.0));
            draw(&mut e, (96.0, 296.0), (-900.0, 296.0));
            // Zoomed far out the anchors are on screen, and still out of reach.
            e.zoom_by(1e-3, 0.0, 0.0);
            draw(&mut e, (5.0, 0.0), (5.0, 600.0));
            draw(&mut e, (6.0, 300.0), (-900.0, 300.0));
            assert_eq!(e.boundary_ys(), [0.0, 300.0], "{mode:?}");
            assert!(!e.has_ink(), "{mode:?}");
        }
    }

    #[test]
    fn the_partial_eraser_splits_ink_and_leaves_the_anchors_whole() {
        let mut e = with_eraser(EraserMode::Partial);
        let line = InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width: 2.0,
            points: (0..=40)
                .map(|i| [10.0 + 10.0 * f64::from(i), 150.0, 0.5])
                .collect(),
        };
        // Rows at 0 and 300 (a deck page), the marker of a free page is the same kind.
        e.import_strokes(std::slice::from_ref(&line), &[0.0, 300.0]);
        e.set_tool(Tool::Eraser);
        let t = Instant::now();
        let at = |y: f64| PenSample {
            x: 300.0,
            y,
            pressure: 0.5,
        };
        // Cross the line once, from above the page edge to below it (page
        // y = widget y - 96), across the anchors' rows.
        let mut update = e.pen_proximity(at(0.0), PenTool::Pen, t);
        for i in 0..=60 {
            update.merge(e.pen_down(at(10.0 * f64::from(i)), PenTool::Pen, t));
        }
        update.merge(e.pen_proximity(at(600.0), PenTool::Pen, t));
        let (strokes, skipped) = e.export_strokes();
        assert_eq!((strokes.len(), skipped), (2, 0), "split in two");
        assert!(strokes.iter().all(|s| s.points.len() < line.points.len()));
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        // Autosave is asked for, as after a whole-stroke erase; no row grows.
        assert!(update.modified);
        assert_eq!(e.take_stroke_end(), None);
        // One undo step brings the whole line back.
        e.undo(Instant::now());
        assert_eq!(e.export_strokes().0, vec![line]);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
    }

    #[test]
    fn rows_still_grow_and_shift_after_a_partial_erase() {
        let mut e = with_eraser(EraserMode::Partial);
        e.import_strokes(&[], &[0.0, 300.0, 650.0]);
        draw(&mut e, (100.0, 200.0), (400.0, 200.0));
        e.set_tool(Tool::Eraser);
        draw(&mut e, (250.0, 150.0), (250.0, 250.0));
        assert_eq!(e.export_strokes().0.len(), 2);
        e.insert_vertical_space(300.0, 150.0, Instant::now());
        assert_eq!(e.boundary_ys(), [0.0, 450.0, 800.0]);
        assert_eq!(e.export_strokes().0.len(), 2, "pieces above stay put");
    }

    #[test]
    fn snapped_line_exports_as_two_points() {
        let mut e = active();
        let t0 = Instant::now();
        let p = |x: f64, y: f64| PenSample {
            x,
            y,
            pressure: 0.6,
        };
        e.pen_proximity(p(100.0, 100.0), PenTool::Pen, t0);
        for i in 0..=20_u32 {
            e.pen_down(
                p(100.0 + 10.0 * f64::from(i), 100.0),
                PenTool::Pen,
                t0 + Duration::from_millis(10 * u64::from(i)),
            );
        }
        e.pen_down(
            p(300.0, 100.0),
            PenTool::Pen,
            t0 + Duration::from_millis(600),
        );
        e.pen_proximity(
            p(300.0, 100.0),
            PenTool::Pen,
            t0 + Duration::from_millis(650),
        );
        let (strokes, skipped) = e.export_strokes();
        assert_eq!((strokes.len(), skipped), (1, 0));
        assert_eq!(strokes[0].points.len(), 2);
    }

    /// Draws every new kind through the engine with one drag. The grid's box
    /// is 120 x 90 units: 5 columns and 4 rows of cells.
    fn draw_kind(kind: ShapeKind) -> InkEngine {
        let mut e = active();
        e.set_tool(Tool::Shaper(kind));
        if kind == ShapeKind::Grid {
            draw(&mut e, (100.0, 100.0), (220.0, 190.0));
        } else {
            draw(&mut e, (100.0, 100.0), (300.0, 220.0));
        }
        e
    }

    #[test]
    fn graph_shapes_export_and_reload() {
        let cases = [
            (ShapeKind::Arrow, 1, 5),
            (ShapeKind::Axes, 4, 2),
            (ShapeKind::QuadrantAxes, 2, 2),
            (ShapeKind::Axes3D, 6, 2),
            (ShapeKind::Grid, 0, 2),
        ];
        for (kind, count, min_points) in cases {
            let e = draw_kind(kind);
            let (strokes, skipped) = e.export_strokes();
            assert_eq!(skipped, 0, "{kind:?}");
            if count > 0 {
                assert_eq!(strokes.len(), count, "{kind:?}");
            } else {
                // 5 columns and 4 rows: 6 vertical and 5 horizontal lines
                assert_eq!(strokes.len(), 5 + 4 + 2, "{kind:?}");
            }
            for s in &strokes {
                assert!(s.points.len() >= min_points, "{kind:?}");
                for p in &s.points {
                    // Axes mirror around the corner, so allow the box again
                    // on each side; arrowheads add at most ~25 units.
                    assert!(
                        p[0] > -300.0 && p[0] < 330.0 && p[1] > -300.0 && p[1] < 260.0,
                        "{kind:?} {p:?}"
                    );
                }
            }
            if kind == ShapeKind::Arrow {
                let a = &strokes[0].points;
                assert_eq!(a[1], a[3]);
                // The engine's page origin sits 96 units up and left of the view.
                assert_eq!((a[0][0], a[0][1]), (4.0, 4.0));
                assert_eq!((a[1][0], a[1][1]), (204.0, 124.0));
            }
            if kind == ShapeKind::Grid {
                for s in &strokes {
                    for p in &s.points {
                        // The engine's page origin sits 96 units up and left of
                        // the view: the dragged box is (4, 4) to (124, 94).
                        let inside =
                            |v: f64, lo: f64, hi: f64| (lo - 1e-6..=hi + 1e-6).contains(&v);
                        assert!(inside(p[0], 4.0, 124.0) && inside(p[1], 4.0, 94.0), "{p:?}");
                    }
                }
            }
            let mut fresh = active();
            fresh.import_strokes(&strokes, &[]);
            assert_eq!(fresh.export_strokes().0.len(), strokes.len(), "{kind:?}");
        }
    }

    #[test]
    fn a_grid_is_one_undo_step_and_leaves_no_rectangle() {
        let mut e = active();
        let size = e.document_size();
        e.set_tool(Tool::Shaper(ShapeKind::Grid));
        draw(&mut e, (100.0, 100.0), (220.0, 190.0));
        assert_eq!(e.undo_depth(), 1);
        assert_eq!(e.tool(), Tool::Shaper(ShapeKind::Grid));
        // Back to the toolbar's tool: the lines are not left selected.
        assert_eq!(
            e.inner.current_pen_style_w_override(),
            rnote_engine::pens::PenStyle::Shaper
        );
        assert_eq!(e.document_size(), size);
        e.undo(Instant::now());
        assert_eq!(e.export_strokes().0.len(), 0);
        e.redo(Instant::now());
        assert_eq!(e.export_strokes().0.len(), 11);
    }

    #[test]
    fn has_ink_ignores_anchors_and_follows_strokes_and_undo() {
        let mut e = active();
        e.import_strokes(&[], &[0.0, 300.0]);
        assert!(!e.has_ink());
        draw(&mut e, (100.0, 100.0), (200.0, 100.0));
        assert!(e.has_ink());
        e.undo(Instant::now());
        assert!(!e.has_ink());
        e.redo(Instant::now());
        assert!(e.has_ink());
    }

    #[test]
    fn a_grid_box_has_at_least_one_cell() {
        let mut e = active();
        e.set_tool(Tool::Shaper(ShapeKind::Grid));
        draw(&mut e, (100.0, 100.0), (110.0, 108.0));
        assert_eq!(e.export_strokes().0.len(), 4);
    }

    #[test]
    fn rectangle_and_ellipse_export_as_outlines() {
        for (kind, min_points) in [(ShapeKind::Rect, 5), (ShapeKind::Ellipse, 30)] {
            let mut e = active();
            e.set_tool(Tool::Shaper(kind));
            draw(&mut e, (100.0, 100.0), (260.0, 200.0));
            let (strokes, skipped) = e.export_strokes();
            assert_eq!((strokes.len(), skipped), (1, 0), "{kind:?}");
            assert!(strokes[0].points.len() >= min_points, "{kind:?}");
        }
    }
}
