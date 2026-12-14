//! Selection actions: delete, duplicate, recolour, copy, paste, width.
//!
//! The engine keeps the selected stroke keys private, so anything that needs
//! the selected strokes themselves goes through its clipboard content (the
//! strokes as JSON), and strokes come back in with `import_generated_content`,
//! which also lets the adapter choose each stroke's layer.

use super::ink::is_anchor;
use super::{InkEngine, PenSample, Rgba, Tool, Update};
use rnote_compose::shapes::Shapeable;
use rnote_compose::transform::Transformable;
use rnote_engine::drawable::DrawableOnDoc;
use rnote_engine::engine::{EngineView, StrokeContent};
use rnote_engine::pens::{PenMode, PenStyle};
use rnote_engine::store::chrono_comp::StrokeLayer;
use rnote_engine::strokes::{Content, Stroke};
use std::future::Future;

/// A pasted position is moved this far from the original, in document units.
const PASTE_OFFSET: f64 = 24.0;
/// The selector draws its frame and nodes this many units (before zoom) outside the strokes.
const SELECTOR_MARGIN: f64 = 18.0;
/// A stroke set and the selection agree on their bounds within this many units.
const BOUNDS_TOLERANCE: f64 = 1.0;

/// Mime type of the clipboard content, the same one the Rnote app uses.
pub const STROKE_CONTENT_MIME: &str = StrokeContent::MIME_TYPE;
/// The selection's frame is drawn this many pixels outside the bounds
/// [`InkEngine::selection_bounds_on_screen`] reports (at any zoom).
pub const SELECTION_FRAME_PAD: f64 = SELECTOR_MARGIN;

type Bounds = (f64, f64, f64, f64);

/// The pen style a toolbar tool installs as the engine's base style.
fn base_style(tool: Tool) -> PenStyle {
    match tool {
        Tool::Pen | Tool::Highlighter => PenStyle::Brush,
        Tool::Eraser => PenStyle::Eraser,
        Tool::Shaper(_) => PenStyle::Shaper,
        Tool::Lasso => PenStyle::Selector,
    }
}

/// Strokes of a clipboard content, without anchors. `None` if it is not
/// stroke content or holds no strokes.
fn parse_strokes(bytes: &[u8]) -> Option<Vec<Stroke>> {
    let content: StrokeContent = serde_json::from_slice(bytes).ok()?;
    let strokes: Vec<Stroke> = content
        .strokes
        .iter()
        .map(|s| (**s).clone())
        .filter(|s| !is_anchor(s))
        .collect();
    (!strokes.is_empty() && strokes.iter().all(super::ink::supported)).then_some(strokes)
}

/// Union of the strokes' bounds as (min x, min y, max x, max y).
fn union_bounds(strokes: &[Stroke]) -> Bounds {
    strokes.iter().fold(
        (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ),
        |acc, s| {
            let b = s.bounds();
            (
                acc.0.min(b.mins.x),
                acc.1.min(b.mins.y),
                acc.2.max(b.maxs.x),
                acc.3.max(b.maxs.y),
            )
        },
    )
}

fn stroke_style(stroke: &mut Stroke) -> Option<&mut rnote_compose::Style> {
    match stroke {
        Stroke::BrushStroke(b) => Some(&mut b.style),
        Stroke::ShapeStroke(s) => Some(&mut s.style),
        _ => None,
    }
}

/// The highlighter is the only translucent ink. The engine keeps highlighter
/// strokes in their own layer (drawn below the pen), which the strokes'
/// own data does not say, so it is inferred from the alpha.
fn layer_of(stroke: &Stroke) -> Option<StrokeLayer> {
    let translucent = match stroke {
        Stroke::BrushStroke(b) => b.style.stroke_color(),
        Stroke::ShapeStroke(s) => s.style.stroke_color(),
        _ => None,
    }
    .is_some_and(|c| c.a < 1.0);
    translucent.then_some(StrokeLayer::Highlighter)
}

impl InkEngine {
    /// Insert a plain text stroke. Using the same engine path as a paste
    /// keeps selection, history, row growth and clipboard handling shared.
    pub fn insert_text(
        &mut self,
        content: String,
        at: (f64, f64),
        size: f64,
        colour: Rgba,
    ) -> Update {
        let mut t = rnote_engine::strokes::TextStroke {
            text: content,
            ..Default::default()
        };
        t.text_style.font_family = "sans-serif".into();
        t.text_style.font_size = size;
        t.text_style.color = colour.into();
        t.text_style.set_max_width(Some(360.));
        t.translate(nalgebra::vector![at.0.max(0.), at.1.max(0.)]);
        let flags = self.insert_selected(vec![Stroke::TextStroke(t)]);
        self.finish_action(flags)
    }

    pub fn selected_text(bytes: &[u8]) -> Option<(String, f64)> {
        let strokes = parse_strokes(bytes)?;
        if let [Stroke::TextStroke(t)] = strokes.as_slice() {
            Some((t.text.clone(), t.text_style.font_size))
        } else {
            None
        }
    }

    pub fn edit_text(&mut self, bytes: &[u8], content: &str, size: f64) -> Update {
        if Self::selected_text(bytes).is_none() {
            return Update::default();
        }
        self.replace_selection(bytes, |s| {
            if let Stroke::TextStroke(t) = s {
                t.text = content.into();
                t.text_style.font_size = size;
            }
        })
    }

    /// Something is selected.
    pub fn has_selection(&self) -> bool {
        !self.inner.nothing_selected()
    }

    /// The selection's bounds in document units, when the selector pen owns
    /// the selection (so its frame is drawn and can be grabbed).
    fn selection_bounds_doc(&self) -> Option<Bounds> {
        if self.inner.nothing_selected() || !self.selecting() {
            return None;
        }
        let config = self.config.read();
        let view = EngineView {
            tasks_tx: self.inner.engine_tasks_tx(),
            config: &config,
            document: &self.inner.document,
            store: &self.inner.store,
            camera: &self.inner.camera,
            #[cfg(feature = "gui")]
            audioplayer: &None,
            animation: &self.inner.animation,
        };
        let b = self.inner.penholder.bounds_on_doc(&view)?;
        // The engine reports the frame including its resize nodes.
        let margin = SELECTOR_MARGIN / self.inner.camera.total_zoom();
        Some((
            b.mins.x + margin,
            b.mins.y + margin,
            b.maxs.x - margin,
            b.maxs.y - margin,
        ))
    }

    /// The selection's box in widget pixels as (x, y, width, height), for
    /// placing a bar next to it. `None` when nothing is selected, or while the
    /// selector is not the active pen (no frame is drawn then).
    pub fn selection_bounds_on_screen(&self) -> Option<(f64, f64, f64, f64)> {
        let (x0, y0, x1, y1) = self.selection_bounds_doc()?;
        let to_widget = self.inner.camera.transform();
        let a = to_widget * nalgebra::point![x0, y0];
        let b = to_widget * nalgebra::point![x1, y1];
        Some((
            a.x.min(b.x),
            a.y.min(b.y),
            (b.x - a.x).abs(),
            (b.y - a.y).abs(),
        ))
    }

    /// Keep the pen consistent with the selection when the toolbar's tool is
    /// not the lasso: a selection needs the selector pen (the side button's
    /// override), and an empty selection must not leave the override behind,
    /// or the next stroke would select instead of draw. Undo and redo can
    /// bring either state back, because the history holds no selection.
    pub(super) fn sync_selection_mode(&mut self) -> Update {
        if self.stroking || self.tool == Tool::Lasso {
            return Update::default();
        }
        let has = !self.inner.nothing_selected();
        let selecting = self.selecting();
        if has && !selecting {
            let mut state = self.inner.penholder.pen_mode_state();
            state.set_style_override(Some(PenStyle::Selector));
            self.inner.penholder.set_pen_mode_state(state);
            self.inner.reinstall_pen_current_style().into()
        } else if !has && selecting {
            self.inner.change_pen_style_override(None).into()
        } else {
            Update::default()
        }
    }

    /// An action changed the page: invalidate caches, report it, fix the pen.
    fn finish_action(&mut self, flags: rnote_engine::WidgetFlags) -> Update {
        self.has_ink_cache.set(None);
        let mut update: Update = flags.into();
        update.merge(self.sync_selection_mode());
        update.merge(self.inner.update_rendering_current_viewport().into());
        update.redraw = true;
        update.modified = true;
        update
    }

    /// Delete the selection. The pen goes back to the toolbar's tool.
    pub fn delete_selection(&mut self) -> Update {
        if !self.has_selection() {
            return Update::default();
        }
        let flags = self.inner.trash_selection();
        self.finish_action(flags)
    }

    /// Let the selection go without changing it. The pen goes back to the
    /// toolbar's tool.
    pub fn release_selection(&mut self) -> Update {
        if !self.has_selection() {
            return Update::default();
        }
        // The engine's deselect makes the selector its base pen style; the
        // toolbar's tool is written back, as after a paste.
        let mut flags = self.inner.change_pen_mode(PenMode::Pen);
        flags |= self.inner.deselect_all_strokes();
        let mut state = self.inner.penholder.pen_mode_state();
        {
            let mut config = self.config.write();
            state.set_style(&mut config.pens_config, base_style(self.tool));
        }
        state.set_style_override(None);
        self.inner.penholder.set_pen_mode_state(state);
        flags |= self.inner.reinstall_pen_current_style();
        let mut update: Update = flags.into();
        update.merge(self.inner.update_rendering_current_viewport().into());
        update.redraw = true;
        update
    }

    /// Duplicate the selection, a little down and right. The copies are the
    /// selection afterwards. (The engine puts copies of highlighter strokes
    /// in the pen's layer; they stay translucent.)
    pub fn duplicate_selection(&mut self) -> Update {
        if !self.has_selection() {
            return Update::default();
        }
        let flags = self.inner.duplicate_selection();
        self.finish_action(flags)
    }

    /// Give the selected strokes this stroke colour, alpha included, so a
    /// highlighter set to an opaque colour stops being translucent. See
    /// [`InkEngine::recolour_selection_keeping_highlights`].
    #[allow(dead_code)] // the canvas uses the highlight-keeping variant below
    pub fn recolour_selection(&mut self, colour: Rgba) -> Update {
        if !self.has_selection() {
            return Update::default();
        }
        let flags = self.inner.change_selection_stroke_colors(colour.into());
        self.finish_action(flags)
    }

    /// Recolour the selected strokes (`bytes` from [`InkEngine::selection_content`]),
    /// keeping the alpha of translucent strokes (highlighters) and giving
    /// the others the colour's alpha. Replaces the strokes, so it is two undo
    /// steps (see [`InkEngine::set_selection_width`]).
    pub fn recolour_selection_keeping_highlights(&mut self, bytes: &[u8], colour: Rgba) -> Update {
        self.replace_selection(bytes, |stroke| {
            if let Stroke::TextStroke(t) = stroke {
                t.text_style.color = colour.into();
            }
            let translucent = layer_of(stroke).is_some();
            if let Some(style) = stroke_style(stroke) {
                let alpha = if translucent {
                    style.stroke_color().map_or(colour.3, |c| c.a as f32)
                } else {
                    colour.3
                };
                style.set_stroke_color(Rgba(colour.0, colour.1, colour.2, alpha).into());
            }
        })
    }

    /// The selection as the engine's stroke content (JSON), for an in-app
    /// clipboard. Resolves to `None` when nothing is selected. The work runs
    /// on a background thread; await the result and keep the bytes.
    pub fn selection_content(&self) -> impl Future<Output = Option<Vec<u8>>> {
        let receiver = self
            .has_selection()
            .then(|| self.inner.fetch_clipboard_content());
        async move {
            let (items, _flags) = receiver?.await.ok()?.ok()?;
            items
                .into_iter()
                .find(|(_, mime)| mime == StrokeContent::MIME_TYPE)
                .map(|(bytes, _)| bytes)
        }
    }

    /// Put strokes on the page as the selection, and keep the toolbar's tool.
    /// The engine's import switches its base pen style to the selector (so
    /// the strokes can be dragged right away); the base style is written back
    /// and the selector stays only as the temporary override that the engine
    /// drops when the selection is let go, as after a side-button selection.
    fn insert_selected(&mut self, strokes: Vec<Stroke>) -> rnote_engine::WidgetFlags {
        let items = strokes
            .into_iter()
            .map(|s| {
                let layer = layer_of(&s);
                (s, layer)
            })
            .collect();
        // The base style is written into the slot of the current pen mode,
        // which stays Eraser after the eraser end lifts.
        let mut flags = self.inner.change_pen_mode(PenMode::Pen);
        flags |= self.inner.import_generated_content(items, false);
        let mut state = self.inner.penholder.pen_mode_state();
        {
            let mut config = self.config.write();
            state.set_style(&mut config.pens_config, base_style(self.tool));
        }
        if self.tool != Tool::Lasso {
            state.set_style_override(Some(PenStyle::Selector));
        }
        self.inner.penholder.set_pen_mode_state(state);
        flags
    }

    /// Paste stroke content (from [`InkEngine::selection_content`], possibly
    /// of another page). The strokes land with their top-left at the widget
    /// position `at`, or without one shifted by a few units from where they
    /// were copied, brought into view if that is off screen. Never left of or
    /// above the page. They are the selection afterwards.
    pub fn paste_content(&mut self, bytes: &[u8], at: Option<(f64, f64)>) -> Update {
        let Some(mut strokes) = parse_strokes(bytes) else {
            return Update::default();
        };
        let (min_x, min_y, _, _) = union_bounds(&strokes);
        let (mut x, mut y) = match at {
            Some((wx, wy)) => {
                let p = self.to_doc_raw(PenSample {
                    x: wx,
                    y: wy,
                    pressure: 0.5,
                });
                (p.x, p.y)
            }
            None => {
                let (x, y) = (min_x + PASTE_OFFSET, min_y + PASTE_OFFSET);
                let view = self.inner.camera.viewport();
                if view.mins.x <= x && x <= view.maxs.x && view.mins.y <= y && y <= view.maxs.y {
                    (x, y)
                } else {
                    (view.mins.x + PASTE_OFFSET, view.mins.y + PASTE_OFFSET)
                }
            }
        };
        x = x.max(0.0);
        y = y.max(0.0);
        let offset = nalgebra::vector![x - min_x, y - min_y];
        for s in &mut strokes {
            s.translate(offset);
            s.update_geometry();
        }
        let flags = self.insert_selected(strokes);
        self.finish_action(flags)
    }

    /// Replace the selected strokes by `change`d copies in the same place,
    /// selected. `bytes` must be the current selection's content: when its
    /// bounds do not match the selection (the selection moved or changed since
    /// the copy was taken), nothing happens. It is two history steps, a delete
    /// and an insert: the engine records after each and offers no way to
    /// merge them that does not depend on its history's internals.
    fn replace_selection(&mut self, bytes: &[u8], change: impl Fn(&mut Stroke)) -> Update {
        let (Some(mut strokes), Some(selected)) =
            (parse_strokes(bytes), self.selection_bounds_doc())
        else {
            return Update::default();
        };
        let (a, b) = (union_bounds(&strokes), selected);
        let same = [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)]
            .iter()
            .all(|(p, q)| (p - q).abs() <= BOUNDS_TOLERANCE);
        if !same {
            return Update::default();
        }
        for s in &mut strokes {
            change(s);
            s.update_geometry();
        }
        let mut flags = self.inner.trash_selection();
        flags |= self.insert_selected(strokes);
        self.finish_action(flags)
    }

    /// Scale the stroke width of the selected strokes by `factor` (`bytes` from
    /// [`InkEngine::selection_content`], taken from the current selection).
    /// Two undo steps: see `replace_selection`.
    pub fn set_selection_width(&mut self, bytes: &[u8], factor: f64) -> Update {
        if !(factor.is_finite() && factor > 0.0) {
            return Update::default();
        }
        self.replace_selection(bytes, |stroke| {
            if let Some(style) = stroke_style(stroke) {
                style.set_stroke_width(style.stroke_width() * factor);
            } else if let Stroke::TextStroke(t) = stroke {
                t.text_style.font_size = (t.text_style.font_size * factor).clamp(1., 512.);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::ink::InkStroke;
    use super::super::{PenTool, ShapeKind};
    use super::*;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake};
    use std::time::{Duration, Instant};

    fn active() -> InkEngine {
        let mut e = InkEngine::new();
        e.set_viewport_size(800.0, 600.0);
        e
    }

    fn sample(x: f64, y: f64) -> PenSample {
        PenSample {
            x,
            y,
            pressure: 0.5,
        }
    }

    /// Move the pen along `points` (widget pixels) and lift it the way the
    /// canvas does, as proximity.
    fn drag_path(e: &mut InkEngine, tool: PenTool, points: &[(f64, f64)]) {
        let t = Instant::now();
        e.pen_proximity(sample(points[0].0, points[0].1), tool, t);
        for pair in points.windows(2) {
            for i in 0..=10 {
                let f = f64::from(i) / 10.0;
                let at = (
                    pair[0].0 + (pair[1].0 - pair[0].0) * f,
                    pair[0].1 + (pair[1].1 - pair[0].1) * f,
                );
                e.pen_down(sample(at.0, at.1), tool, t);
            }
        }
        let last = points[points.len() - 1];
        e.pen_proximity(sample(last.0, last.1), tool, t);
    }

    fn line(e: &mut InkEngine, from: (f64, f64), to: (f64, f64)) {
        drag_path(e, PenTool::Pen, &[from, to]);
    }

    /// A lasso around the corners, closed.
    fn lasso(e: &mut InkEngine, tool: PenTool, corners: &[(f64, f64)]) {
        let mut path = corners.to_vec();
        path.push(corners[0]);
        drag_path(e, tool, &path);
    }

    /// Lasso a generous box with the side button (the toolbar keeps its tool).
    fn select_box(e: &mut InkEngine, min: (f64, f64), max: (f64, f64)) {
        lasso(
            e,
            PenTool::Selector,
            &[min, (max.0, min.1), max, (min.0, max.1)],
        );
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Arc::new(Unpark(std::thread::current())).into();
        let mut cx = Context::from_waker(&waker);
        let mut f = Box::pin(f);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
    }

    fn strokes(e: &InkEngine) -> Vec<InkStroke> {
        e.export_strokes().0
    }

    fn mid(e: &InkEngine) -> (f64, f64) {
        let (x, y, w, h) = e.selection_bounds_on_screen().expect("a selection frame");
        (x + w / 2.0, y + h / 2.0)
    }

    fn selector_is_active(e: &InkEngine) -> bool {
        e.inner.current_pen_style_w_override() == PenStyle::Selector
    }

    /// Everything the pen must do after a selection made with the side
    /// button or by paste: still the toolbar's tool, drag moves the
    /// selection, a stroke outside lets go, the next stroke is ink.
    fn assert_selection_behaves_like_a_side_button_selection(e: &mut InkEngine, tool: Tool) {
        assert!(e.has_selection());
        assert!(selector_is_active(e));
        assert_eq!(e.tool(), tool);
        let count = strokes(e).len();
        let before = strokes(e);
        let (cx, cy) = mid(e);
        drag_path(e, PenTool::Pen, &[(cx, cy), (cx, cy + 100.0)]);
        assert_eq!(strokes(e).len(), count, "dragging in the selection draws");
        assert_ne!(strokes(e), before, "dragging in the selection moves it");
        assert!(e.has_selection());
        assert_eq!(e.tool(), tool);
        // A stroke outside lets go of the selection and draws nothing.
        drag_path(e, PenTool::Pen, &[(700.0, 20.0), (750.0, 20.0)]);
        assert_eq!(strokes(e).len(), count);
        assert!(!e.has_selection());
        assert!(!selector_is_active(e));
        assert_eq!(e.tool(), tool);
        // And the one after that draws ink again.
        drag_path(e, PenTool::Pen, &[(700.0, 60.0), (750.0, 60.0)]);
        assert_eq!(strokes(e).len(), count + 1);
        assert_eq!(e.tool(), tool);
    }

    fn two_strokes_apart() -> InkEngine {
        let mut e = active();
        line(&mut e, (130.0, 130.0), (250.0, 150.0));
        line(&mut e, (400.0, 330.0), (480.0, 380.0));
        e
    }

    #[test]
    fn typed_text_is_selectable_editable_and_survives_storage() {
        let mut e = active();
        let result = e.insert_text("Måling π".into(), (120., 130.), 20., Rgba(0., 0., 0., 1.));
        assert!(result.modified && e.has_selection());
        let bytes = block_on(e.selection_content()).unwrap();
        assert_eq!(
            InkEngine::selected_text(&bytes).unwrap(),
            ("Måling π".into(), 20.)
        );
        assert!(e.edit_text(&bytes, "Måling π = 3.14", 24.).modified);
        let (strokes, skipped) = e.export_strokes();
        assert_eq!(skipped, 0);
        assert_eq!(strokes[0].text.as_ref().unwrap().content, "Måling π = 3.14");
        let tmp = tempfile::tempdir().unwrap();
        let session = crate::free::FreeSession::create(tmp.path(), None).unwrap();
        session.plan_save(&strokes).run().unwrap();
        let boxes = crate::typed::read(
            tmp.path(),
            &crate::store::PageDir::new(tmp.path())
                .load_page()
                .unwrap()
                .body,
        );
        assert_eq!(boxes[0].content, "Måling π = 3.14");
        assert!(boxes[0].bbox.2 > 10.);
        let back = crate::free::FreeSession::open(tmp.path())
            .unwrap()
            .load_strokes()
            .unwrap();
        let mut reload = active();
        reload.import_strokes(&back, &[0.]);
        assert_eq!(reload.export_strokes().0[0].text, strokes[0].text);
        let png = crate::export::render_ink_png(&back, (100., 100., 440., 100.), 1.).unwrap();
        assert!(png.len() > 500);
        e.undo(Instant::now());
        assert!(e.export_strokes().0.is_empty());
    }

    #[test]
    fn a_lasso_selects_what_it_encloses_not_its_bounding_box() {
        // A triangle around the first stroke; the second lies inside its
        // bounding box but outside the triangle.
        let triangle = [(100.0, 100.0), (500.0, 100.0), (100.0, 400.0)];
        let mut e = two_strokes_apart();
        e.set_tool(Tool::Lasso);
        lasso(&mut e, PenTool::Pen, &triangle);
        assert!(e.has_selection());
        e.delete_selection();
        let left = strokes(&e);
        assert_eq!(left.len(), 1);
        assert!(left[0].points[0][0] > 250.0, "the far stroke is left");

        // The side button draws the same lasso.
        let mut e = two_strokes_apart();
        lasso(&mut e, PenTool::Selector, &triangle);
        assert!(e.has_selection());
        e.delete_selection();
        assert_eq!(strokes(&e).len(), 1);
        assert_eq!(e.tool(), Tool::Pen);
    }

    #[test]
    fn actions_with_nothing_selected_do_nothing() {
        let mut e = two_strokes_apart();
        let before = strokes(&e);
        let depth = e.undo_depth();
        let updates = [
            e.delete_selection(),
            e.duplicate_selection(),
            e.recolour_selection(Rgba(1.0, 0.0, 0.0, 1.0)),
            e.set_selection_width(b"{}", 2.0),
            e.recolour_selection_keeping_highlights(b"{}", Rgba(1.0, 0.0, 0.0, 1.0)),
            e.paste_content(b"not json", None),
            e.paste_content(b"{}", Some((300.0, 300.0))),
        ];
        for u in updates {
            assert!(!u.redraw && !u.modified, "{u:?}");
        }
        assert_eq!(strokes(&e), before);
        assert_eq!(e.undo_depth(), depth);
        assert!(!e.has_selection());
        assert_eq!(block_on(e.selection_content()), None);
        assert_eq!(e.selection_bounds_on_screen(), None);
    }

    #[test]
    fn delete_removes_the_selection_and_undo_brings_it_back() {
        let mut e = two_strokes_apart();
        e.import_strokes(&strokes(&e), &[0.0, 300.0]);
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let u = e.delete_selection();
        assert!(u.modified && u.redraw);
        assert_eq!(strokes(&e).len(), 1);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        assert!(e.has_ink());
        // The pen draws again at once.
        assert!(!e.has_selection() && !selector_is_active(&e));
        line(&mut e, (600.0, 100.0), (700.0, 100.0));
        assert_eq!(strokes(&e).len(), 2);
        e.undo(Instant::now());
        e.undo(Instant::now());
        assert_eq!(strokes(&e), before);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        e.redo(Instant::now());
        assert_eq!(strokes(&e).len(), 1);
        assert!(!e.has_selection() && !selector_is_active(&e));
        assert_eq!(e.tool(), Tool::Pen);
    }

    #[test]
    fn release_lets_the_selection_go_and_the_pen_draws_again() {
        let mut e = two_strokes_apart();
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        assert!(e.has_selection());
        let u = e.release_selection();
        assert!(u.redraw);
        assert!(!e.has_selection() && !selector_is_active(&e));
        assert_eq!(e.tool(), Tool::Pen);
        // The same ink; the engine draws what was selected on top.
        let after = strokes(&e);
        assert_eq!(after.len(), before.len());
        assert!(before.iter().all(|s| after.contains(s)));
        line(&mut e, (600.0, 100.0), (700.0, 100.0));
        assert_eq!(strokes(&e).len(), before.len() + 1);
        // With nothing selected it does nothing.
        let u = e.release_selection();
        assert!(!u.redraw && !u.modified);
    }

    #[test]
    fn release_keeps_the_lasso_tool() {
        let mut e = two_strokes_apart();
        e.set_tool(Tool::Lasso);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        e.release_selection();
        assert!(!e.has_selection());
        assert_eq!(e.tool(), Tool::Lasso);
        // The lasso still selects.
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        assert!(e.has_selection());
    }

    #[test]
    fn deleting_everything_clears_has_ink() {
        let mut e = active();
        line(&mut e, (130.0, 130.0), (250.0, 150.0));
        assert!(e.has_ink());
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        e.delete_selection();
        assert!(!e.has_ink());
    }

    #[test]
    fn duplicate_selects_the_copies_which_the_pen_can_drag() {
        let mut e = two_strokes_apart();
        e.import_strokes(&strokes(&e), &[0.0, 300.0]);
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let u = e.duplicate_selection();
        assert!(u.modified && u.redraw);
        assert_eq!(strokes(&e).len(), 3);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        assert_selection_behaves_like_a_side_button_selection(&mut e, Tool::Pen);
        // Undo the ink stroke, the move... down to the duplicate itself.
        while strokes(&e).len() > 3 {
            e.undo(Instant::now());
        }
        e.undo(Instant::now());
        e.undo(Instant::now());
        assert_eq!(strokes(&e), before);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
    }

    #[test]
    fn duplicate_with_the_lasso_tool_keeps_the_lasso() {
        let mut e = two_strokes_apart();
        e.set_tool(Tool::Lasso);
        lasso(
            &mut e,
            PenTool::Pen,
            &[
                (100.0, 100.0),
                (300.0, 100.0),
                (300.0, 200.0),
                (100.0, 200.0),
            ],
        );
        e.duplicate_selection();
        assert_eq!(strokes(&e).len(), 3);
        assert!(e.has_selection());
        assert_eq!(e.tool(), Tool::Lasso);
        assert!(selector_is_active(&e));
    }

    #[test]
    fn recolour_changes_only_the_selection_and_undo_restores() {
        let mut e = two_strokes_apart();
        e.set_pen_style(Rgba(0.0, 0.0, 0.0, 1.0), 3.0);
        e.import_strokes(&strokes(&e), &[0.0]);
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let u = e.recolour_selection(Rgba(1.0, 0.0, 0.0, 1.0));
        assert!(u.modified && u.redraw);
        let after = strokes(&e);
        assert_eq!(after.len(), 2);
        let red = after.iter().filter(|s| s.colour == [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(red.count(), 1);
        assert!(e.has_selection(), "recolouring keeps the selection");
        assert_eq!(e.boundary_ys(), [0.0]);
        e.undo(Instant::now());
        assert_eq!(strokes(&e), before);
    }

    #[test]
    fn recolour_can_keep_a_highlighter_translucent() {
        let mut e = active();
        e.set_pen_style(Rgba(0.0, 0.0, 0.0, 1.0), 3.0);
        line(&mut e, (130.0, 130.0), (250.0, 130.0));
        e.set_tool(Tool::Highlighter);
        line(&mut e, (130.0, 180.0), (250.0, 180.0));
        e.set_tool(Tool::Lasso);
        lasso(
            &mut e,
            PenTool::Pen,
            &[
                (100.0, 100.0),
                (300.0, 100.0),
                (300.0, 250.0),
                (100.0, 250.0),
            ],
        );
        assert_eq!(strokes(&e).len(), 2);
        let bytes = block_on(e.selection_content()).expect("content");
        let u = e.recolour_selection_keeping_highlights(&bytes, Rgba(0.0, 1.0, 0.0, 1.0));
        assert!(u.modified);
        let after = strokes(&e);
        assert_eq!(after.len(), 2);
        for s in &after {
            assert_eq!(&s.colour[..3], &[0.0, 1.0, 0.0]);
            match s.tool {
                super::super::ink::InkTool::Highlighter => {
                    assert!((s.colour[3] - 0.35).abs() < 1e-3, "{}", s.colour[3]);
                }
                super::super::ink::InkTool::Pen => assert_eq!(s.colour[3], 1.0),
            }
        }
        assert!(e.has_selection());
        // The plain recolour makes the highlighter opaque, as asked.
        let u = e.recolour_selection(Rgba(0.0, 0.0, 1.0, 1.0));
        assert!(u.modified);
        assert!(strokes(&e).iter().all(|s| s.colour[3] == 1.0));
    }

    #[test]
    fn copy_on_one_page_and_paste_on_another() {
        let mut src = active();
        line(&mut src, (300.0, 200.0), (400.0, 260.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let (sx, sy, _, _) = src.selection_bounds_on_screen().unwrap();
        let bytes = block_on(src.selection_content()).expect("content");
        // Copying changes nothing on the source.
        assert_eq!(strokes(&src).len(), 1);
        assert!(src.has_selection());

        let mut e = active();
        e.import_strokes(&[], &[0.0, 300.0]);
        let u = e.paste_content(&bytes, Some((500.0, 350.0)));
        assert!(u.modified && u.redraw);
        assert_eq!(strokes(&e).len(), 1);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        // The top-left of what was pasted is where the pointer was.
        let (x, y, _, _) = e.selection_bounds_on_screen().unwrap();
        assert!(
            (x - 500.0).abs() < 0.5 && (y - 350.0).abs() < 0.5,
            "{x} {y}"
        );
        assert_selection_behaves_like_a_side_button_selection(&mut e, Tool::Pen);

        // Without a position: a little down and right of where it was copied.
        let mut e = active();
        e.paste_content(&bytes, None);
        let (x, y, _, _) = e.selection_bounds_on_screen().unwrap();
        let z = e.view().2;
        assert!((x - (sx + 24.0 * z)).abs() < 0.5 && (y - (sy + 24.0 * z)).abs() < 0.5);
    }

    #[test]
    fn paste_keeps_every_toolbar_tool() {
        let mut src = active();
        line(&mut src, (300.0, 200.0), (400.0, 260.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let bytes = block_on(src.selection_content()).expect("content");
        for tool in [
            Tool::Pen,
            Tool::Highlighter,
            Tool::Eraser,
            Tool::Shaper(ShapeKind::Line),
            Tool::Lasso,
        ] {
            let mut e = active();
            e.set_tool(tool);
            e.paste_content(&bytes, Some((300.0, 300.0)));
            assert!(e.has_selection(), "{tool:?}");
            assert_eq!(e.tool(), tool);
            assert_eq!(
                e.inner.current_pen_style_w_override(),
                PenStyle::Selector,
                "{tool:?}"
            );
            // Let go of the selection the way a user does; the tool is back.
            drag_path(&mut e, PenTool::Pen, &[(700.0, 20.0), (750.0, 20.0)]);
            assert!(!e.has_selection(), "{tool:?}");
            if tool == Tool::Lasso {
                assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Selector);
            } else {
                assert_eq!(
                    e.inner.current_pen_style_w_override(),
                    base_style(tool),
                    "{tool:?}"
                );
            }
        }
    }

    #[test]
    fn paste_after_the_eraser_end_goes_to_the_pen_mode() {
        let mut src = active();
        line(&mut src, (300.0, 200.0), (400.0, 260.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let bytes = block_on(src.selection_content()).expect("content");
        let mut e = active();
        drag_path(&mut e, PenTool::Eraser, &[(100.0, 400.0), (200.0, 400.0)]);
        e.paste_content(&bytes, None);
        assert_selection_behaves_like_a_side_button_selection(&mut e, Tool::Pen);
    }

    #[test]
    fn paste_stays_on_the_page_and_in_view() {
        let mut src = active();
        line(&mut src, (300.0, 200.0), (400.0, 260.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let bytes = block_on(src.selection_content()).expect("content");

        // Pointer left of and above the page: held at the corner.
        let mut e = active();
        e.paste_content(&bytes, Some((10.0, 10.0)));
        let (x, y, _, _) = e.selection_bounds_doc().unwrap();
        assert!(x.abs() < 1e-6 && y.abs() < 1e-6, "{x} {y}");
        assert!(strokes(&e)[0]
            .points
            .iter()
            .all(|p| p[0] > 0.0 && p[1] > 0.0));

        // Copied far from where the view is now: brought into view.
        let mut e = active();
        e.pan_by(0.0, -2000.0);
        e.paste_content(&bytes, None);
        let (_, vy, z) = e.view();
        let (_, y, _, _) = e.selection_bounds_doc().unwrap();
        assert!((y - (vy / z + 24.0)).abs() < 1.0, "{y} vs view {}", vy / z);
    }

    #[test]
    fn pasted_highlighters_stay_highlighters() {
        let mut src = active();
        src.set_pen_style(Rgba(1.0, 0.9, 0.0, 1.0), 4.0);
        src.set_tool(Tool::Highlighter);
        line(&mut src, (300.0, 200.0), (400.0, 200.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let bytes = block_on(src.selection_content()).expect("content");
        let mut e = active();
        e.paste_content(&bytes, None);
        let s = strokes(&e);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].tool, super::super::ink::InkTool::Highlighter);
    }

    #[test]
    fn paste_is_one_undo_step() {
        let mut src = active();
        line(&mut src, (300.0, 200.0), (400.0, 260.0));
        select_box(&mut src, (250.0, 150.0), (450.0, 300.0));
        let bytes = block_on(src.selection_content()).expect("content");
        let mut e = active();
        e.paste_content(&bytes, None);
        let pasted = strokes(&e);
        assert_eq!(e.undo_depth(), 1);
        e.undo(Instant::now());
        assert!(strokes(&e).is_empty());
        // The empty selection does not leave the selector holding the pen.
        assert!(!e.has_selection() && !selector_is_active(&e));
        line(&mut e, (500.0, 100.0), (600.0, 100.0));
        assert_eq!(strokes(&e).len(), 1);
        e.undo(Instant::now());
        e.redo(Instant::now());
        e.redo(Instant::now());
        assert_eq!(strokes(&e).len(), 1);
        assert_ne!(strokes(&e), pasted);
    }

    #[test]
    fn width_scales_the_selection_in_place_and_undoes_in_two_steps() {
        let mut e = two_strokes_apart();
        e.set_pen_style(Rgba(0.0, 0.0, 0.0, 1.0), 3.0);
        e.import_strokes(&strokes(&e), &[0.0, 300.0]);
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let bytes = block_on(e.selection_content()).expect("content");
        let u = e.set_selection_width(&bytes, 2.0);
        assert!(u.modified && u.redraw);
        let after = strokes(&e);
        assert_eq!(after.len(), 2);
        assert_eq!(e.boundary_ys(), [0.0, 300.0]);
        let widths = |s: &[InkStroke]| {
            let mut w: Vec<f64> = s.iter().map(|s| s.width).collect();
            w.sort_by(f64::total_cmp);
            w
        };
        let (b, a) = (widths(&before), widths(&after));
        assert_eq!(a[0], b[0]);
        assert!((a[1] - 2.0 * b[1]).abs() < 1e-9, "{b:?} -> {a:?}");
        // Same place: the points did not move.
        let points = |s: &[InkStroke], w: f64| {
            s.iter()
                .find(|s| (s.width - w).abs() < 1e-9)
                .unwrap()
                .points
                .clone()
        };
        // (The content's JSON keeps points to three decimals.)
        let (pa, pb) = (points(&after, a[1]), points(&before, b[1]));
        assert_eq!(pa.len(), pb.len());
        for (p, q) in pa.iter().zip(&pb) {
            assert!((0..3).all(|i| (p[i] - q[i]).abs() < 0.01), "{p:?} {q:?}");
        }
        assert_selection_behaves_like_a_side_button_selection(&mut e, Tool::Pen);
    }

    #[test]
    fn width_undo_and_redo_walk_back_and_forth() {
        let mut e = active();
        e.set_pen_style(Rgba(0.0, 0.0, 0.0, 1.0), 3.0);
        line(&mut e, (130.0, 130.0), (250.0, 150.0));
        e.import_strokes(&strokes(&e), &[0.0]);
        let before = strokes(&e);
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let bytes = block_on(e.selection_content()).expect("content");
        e.set_selection_width(&bytes, 0.5);
        let after = strokes(&e);
        assert_eq!(after[0].width, 1.5);
        e.undo(Instant::now());
        e.undo(Instant::now());
        assert_eq!(strokes(&e), before);
        assert_eq!(e.boundary_ys(), [0.0]);
        e.redo(Instant::now());
        e.redo(Instant::now());
        assert_eq!(strokes(&e), after);
        assert_eq!(e.boundary_ys(), [0.0]);
    }

    #[test]
    fn width_ignores_stale_content() {
        let mut e = two_strokes_apart();
        select_box(&mut e, (100.0, 100.0), (300.0, 200.0));
        let bytes = block_on(e.selection_content()).expect("content");
        // The selection moves after the copy was taken.
        let (cx, cy) = mid(&e);
        drag_path(&mut e, PenTool::Pen, &[(cx, cy), (cx, cy + 100.0)]);
        let before = strokes(&e);
        let u = e.set_selection_width(&bytes, 2.0);
        assert!(!u.modified);
        assert_eq!(strokes(&e), before);
        assert!(!e.set_selection_width(&bytes, f64::NAN).modified);
        assert!(!e.set_selection_width(&bytes, 0.0).modified);
    }

    #[test]
    fn the_corner_node_resizes_a_lasso_selection() {
        let mut e = active();
        line(&mut e, (200.0, 200.0), (300.0, 230.0));
        let span = |e: &InkEngine| {
            let xs: Vec<f64> = strokes(e)[0].points.iter().map(|p| p[0]).collect();
            xs.iter().cloned().fold(f64::MIN, f64::max)
                - xs.iter().cloned().fold(f64::MAX, f64::min)
        };
        let before = span(&e);
        e.set_tool(Tool::Lasso);
        lasso(
            &mut e,
            PenTool::Pen,
            &[
                (150.0, 150.0),
                (400.0, 150.0),
                (400.0, 300.0),
                (150.0, 300.0),
            ],
        );
        assert!(e.has_selection());
        let (x, y, w, h) = e.selection_bounds_on_screen().unwrap();
        // The bottom-right node sits half its size outside the corner.
        let node = (x + w + 9.0, y + h + 9.0);
        drag_path(
            &mut e,
            PenTool::Pen,
            &[node, (node.0 + 100.0, node.1 + 40.0)],
        );
        let after = span(&e);
        assert!(after > before * 1.5, "{before} -> {after}");
        assert_eq!(strokes(&e).len(), 1);
        e.undo(Instant::now());
        assert!((span(&e) - before).abs() < 1e-6);
    }

    #[test]
    fn the_frame_is_where_the_strokes_are() {
        let mut e = active();
        line(&mut e, (200.0, 200.0), (300.0, 230.0));
        assert_eq!(e.selection_bounds_on_screen(), None);
        select_box(&mut e, (150.0, 150.0), (400.0, 300.0));
        let (x, y, w, h) = e.selection_bounds_on_screen().unwrap();
        assert!(
            (x - 200.0).abs() < 6.0 && (y - 200.0).abs() < 6.0,
            "{x} {y}"
        );
        assert!(
            (w - 100.0).abs() < 12.0 && (h - 30.0).abs() < 12.0,
            "{w} {h}"
        );
        // Zooming moves and scales it with the page.
        e.zoom_by(2.0, 0.0, 0.0);
        let (_, _, w2, _) = e.selection_bounds_on_screen().unwrap();
        assert!((w2 - 2.0 * w).abs() < 1.0, "{w} {w2}");
    }

    #[test]
    fn anchors_are_never_selected_or_touched() {
        // Rows with ink between them; the lasso covers the whole page.
        let mut e = two_strokes_apart();
        e.import_strokes(&strokes(&e), &[0.0, 300.0, 650.0]);
        e.set_tool(Tool::Lasso);
        lasso(
            &mut e,
            PenTool::Pen,
            &[(96.0, 96.0), (790.0, 96.0), (790.0, 590.0), (96.0, 590.0)],
        );
        assert!(e.selection_bounds_on_screen().is_some());
        let bytes = block_on(e.selection_content()).expect("content");
        assert!(parse_strokes(&bytes).unwrap().iter().all(|s| !is_anchor(s)));
        e.set_selection_width(&bytes, 2.0);
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
        e.duplicate_selection();
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
        e.recolour_selection(Rgba(1.0, 0.0, 0.0, 1.0));
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
        e.delete_selection();
        assert_eq!(e.boundary_ys(), [0.0, 300.0, 650.0]);
        // The copies went; the replaced originals are left.
        assert_eq!(strokes(&e).len(), 2);
    }
}
