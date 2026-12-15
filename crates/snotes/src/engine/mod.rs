//! Adapter around rnote-engine. Every call into the engine goes through this
//! module, because the upstream API is not stable.

pub mod ink;
pub mod pdf;
pub mod pdf_text;
mod selection;
#[cfg(feature = "gui")]
pub use selection::{SELECTION_FRAME_PAD, STROKE_CONTENT_MIME};

use crate::snap::{SnapDetector, SnapEvent};
use crate::state::{EraserMode, InkSettings, PenPressure, SideButton};
use rnote_compose::builders::{PenPathBuilderType, ShapeBuilderType};
use rnote_compose::penevent::PenEvent;
use rnote_compose::penpath::Element;
use rnote_compose::style::PressureCurve;
use rnote_engine::document::background::PatternStyle;
use rnote_engine::engine::{EngineConfig, EngineConfigShared};
use rnote_engine::engine::{EngineTask, EngineTaskReceiver};
use rnote_engine::pens::pensconfig::brushconfig::BrushStyle;
use rnote_engine::pens::pensconfig::eraserconfig::EraserStyle;
use rnote_engine::pens::pensconfig::selectorconfig::SelectorStyle;
use rnote_engine::pens::pensconfig::toolsconfig::ToolStyle;
use rnote_engine::pens::{PenMode, PenStyle};
use rnote_engine::{Engine, WidgetFlags};
use std::collections::HashSet;
use std::time::Instant;

/// The highlighter is drawn this many times wider than the pen.
const HIGHLIGHTER_WIDTH_FACTOR: f64 = 3.0;
/// The highlighter's alpha, so writing shows through it.
const HIGHLIGHTER_ALPHA: f32 = 0.35;

/// rnote's brush ignores pen-down this far outside the document (`INPUT_OVERSHOOT` upstream).
const BRUSH_INPUT_OVERSHOOT: f64 = 30.0;

/// A stroke may start this far left of the page edge (x = 0) and is held at
/// the edge; further left it is ignored.
const PAGE_EDGE_TOLERANCE: f64 = 8.0;

/// One pen sample in widget coordinates (logical pixels, origin top-left).
#[derive(Debug, Clone, Copy)]
pub struct PenSample {
    pub x: f64,
    pub y: f64,
    /// 0.0..=1.0
    pub pressure: f64,
}

/// Which end of the stylus is touching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenTool {
    Pen,
    Eraser,
    /// The stylus' side button is held: the stroke selects, whatever tool the
    /// toolbar shows.
    Selector,
}

impl PenTool {
    /// The tool for a stroke made with the second button held, as set in the
    /// menu. The eraser end is not changed by the button.
    pub fn with_side_button(self, button: SideButton) -> PenTool {
        match (self, button) {
            (PenTool::Pen, SideButton::Select) => PenTool::Selector,
            (PenTool::Pen, SideButton::Erase) => PenTool::Eraser,
            (tool, _) => tool,
        }
    }
}

/// rnote's pressure curve for a pressure setting.
fn pressure_curve(pressure: PenPressure) -> PressureCurve {
    match pressure {
        PenPressure::Off => PressureCurve::Const,
        PenPressure::Light => PressureCurve::Sqrt,
        PenPressure::Normal => PressureCurve::Linear,
        PenPressure::Firm => PressureCurve::Pow2,
    }
}

/// The tool selected in the toolbar. The stylus eraser end overrides it while touching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Highlighter,
    Eraser,
    Shaper(ShapeKind),
    Lasso,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind {
    Line,
    Rect,
    Ellipse,
    Arrow,
    Axes,
    QuadrantAxes,
    Axes3D,
    Grid,
}

/// Colour with components in 0.0..=1.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl From<Rgba> for rnote_compose::Color {
    fn from(c: Rgba) -> Self {
        rnote_compose::Color::new(
            f64::from(c.0),
            f64::from(c.1),
            f64::from(c.2),
            f64::from(c.3),
        )
    }
}

#[derive(Clone, Copy)]
enum PenEventKind {
    Down,
    Up,
    Proximity,
}

/// What the widget has to do after an engine call.
#[derive(Debug, Clone, Copy, Default)]
pub struct Update {
    pub redraw: bool,
    /// The ink or its layout changed, so the page needs saving.
    pub modified: bool,
}

impl Update {
    pub fn merge(&mut self, other: Update) {
        self.redraw |= other.redraw;
        self.modified |= other.modified;
    }
}

impl From<WidgetFlags> for Update {
    fn from(flags: WidgetFlags) -> Self {
        Self {
            redraw: flags.redraw,
            modified: flags.store_modified,
        }
    }
}

/// Room left of and above the page, in widget pixels, when panned to its edge.
const VIEW_GUTTER: f64 = 10.0;

/// Owns the rnote engine instance behind SnoteS' own interface.
pub struct InkEngine {
    inner: Engine,
    config: EngineConfigShared,
    tool: Tool,
    snap: SnapDetector,
    /// Last colour and width from the toolbar.
    style: Option<(Rgba, f64)>,
    /// The current stroke started where the brush accepts input.
    stroke_in_bounds: bool,
    /// A stroke is currently down.
    stroking: bool,
    contact: Option<Instant>,
    sample_times: Vec<f64>,
    timings: slotmap::SecondaryMap<rnote_engine::store::StrokeKey, Vec<f64>>,
    /// The live stroke has been snapped to a line (the shaper tool is active).
    snapped: bool,
    /// The current stroke is ink (not an eraser stroke).
    stroke_is_ink: bool,
    /// Document position of the latest pen-down sample.
    last_down: Option<(f64, f64)>,
    /// The current stroke began as a selection (the toolbar's lasso or the side button).
    stroke_selecting: bool,
    /// Whether the page holds ink, once asked (see `has_ink`).
    has_ink_cache: std::cell::Cell<Option<bool>>,
    /// Document position where the current stroke began.
    stroke_start: Option<(f64, f64)>,
    /// The tool the current stroke began with. A button released early must
    /// not change what the rest of the stroke does.
    stroke_tool: PenTool,
    /// Where the last finished ink stroke ended, until taken.
    stroke_end: Option<(f64, f64)>,
    /// Curve applied to the pen's pressure as it comes in.
    pressure_curve: PressureCurve,
}

impl InkEngine {
    pub fn new() -> Self {
        let mut inner = Engine::default();
        let mut engine_config = EngineConfig::default();
        // A real lasso, not the default rectangle, for the Lasso tool and the side button.
        engine_config.pens_config.selector_config.style = SelectorStyle::Polygon;
        let config = EngineConfigShared::from(engine_config);
        let _ = inner.install_config(&config, None);
        {
            // The canvas draws the page and its slides itself; the engine only
            // draws ink, on a transparent background.
            let doc = &mut inner.document.config;
            doc.background.color = rnote_compose::Color::TRANSPARENT;
            doc.background.pattern = PatternStyle::None;
            doc.format.show_borders = false;
            doc.format.show_origin_indicator = false;
        }
        Self {
            inner,
            config,
            tool: Tool::Pen,
            snap: SnapDetector::new(),
            style: None,
            stroke_in_bounds: false,
            stroking: false,
            contact: None,
            sample_times: Vec::new(),
            timings: slotmap::SecondaryMap::new(),
            snapped: false,
            stroke_is_ink: false,
            last_down: None,
            stroke_selecting: false,
            has_ink_cache: std::cell::Cell::new(None),
            stroke_start: None,
            stroke_tool: PenTool::Pen,
            stroke_end: None,
            pressure_curve: PressureCurve::Linear,
        }
    }

    /// Pen feel from the menu: pressure curve, smoothing and eraser mode.
    ///
    /// The pressure curve is applied to the pen's pressure on the way in,
    /// with rnote's curve maths, and the brushes keep their linear curve.
    /// Pages store points and pressure only (no curve), so a stroke must look
    /// the same when it is reloaded or exported: setting rnote's per-style
    /// curve would only hold until the page is reopened.
    pub fn set_ink_settings(&mut self, settings: InkSettings) -> Update {
        self.pressure_curve = pressure_curve(settings.pressure);
        let mut config = self.config.write();
        let pens = &mut config.pens_config;
        // Modeled is rnote's default; both builders make straight segments
        // through their points, which is what pages store.
        pens.brush_config.builder_type = if settings.smoothing {
            PenPathBuilderType::Modeled
        } else {
            PenPathBuilderType::Simple
        };
        pens.eraser_config.style = match settings.eraser {
            EraserMode::WholeStrokes => EraserStyle::TrashCollidingStrokes,
            EraserMode::Partial => EraserStyle::SplitCollidingStrokes,
        };
        Update::default()
    }

    #[cfg(test)]
    pub fn tool(&self) -> Tool {
        self.tool
    }

    pub fn set_tool(&mut self, tool: Tool) -> Update {
        self.tool = tool;
        let style = {
            let mut config = self.config.write();
            let pens = &mut config.pens_config;
            match tool {
                Tool::Pen => {
                    pens.brush_config.style = BrushStyle::Solid;
                    PenStyle::Brush
                }
                Tool::Highlighter => {
                    pens.brush_config.style = BrushStyle::Marker;
                    PenStyle::Brush
                }
                Tool::Eraser => PenStyle::Eraser,
                Tool::Shaper(kind) => {
                    pens.shaper_config.builder_type = match kind {
                        ShapeKind::Line => ShapeBuilderType::Line,
                        ShapeKind::Ellipse => ShapeBuilderType::Ellipse,
                        ShapeKind::Arrow => ShapeBuilderType::Arrow,
                        ShapeKind::Axes => ShapeBuilderType::CoordSystem2D,
                        ShapeKind::QuadrantAxes => ShapeBuilderType::QuadrantCoordSystem2D,
                        ShapeKind::Axes3D => ShapeBuilderType::CoordSystem3D,
                        // A grid is dragged out as a box (the live preview is a
                        // rectangle) and turned into lines when the stroke ends.
                        ShapeKind::Rect | ShapeKind::Grid => ShapeBuilderType::Rectangle,
                    };
                    PenStyle::Shaper
                }
                Tool::Lasso => PenStyle::Selector,
            }
        };
        // The engine writes the style into the slot of its current pen mode, which
        // stays Eraser after the eraser end lifts; select the Pen slot first.
        let flags = self.inner.change_pen_mode(PenMode::Pen) | self.inner.change_pen_style(style);
        flags.into()
    }

    /// Stroke colour and width (logical px) for pen, highlighter and shapes.
    pub fn set_pen_style(&mut self, colour: Rgba, width: f64) -> Update {
        self.style = Some((colour, width));
        {
            let mut config = self.config.write();
            let pens = &mut config.pens_config;
            let highlight = Rgba(colour.0, colour.1, colour.2, HIGHLIGHTER_ALPHA);
            let colour = rnote_compose::Color::from(colour);
            pens.brush_config.solid_options.stroke_color = Some(colour);
            pens.brush_config.solid_options.stroke_width = width;
            pens.brush_config.marker_options.stroke_color =
                Some(rnote_compose::Color::from(highlight));
            pens.brush_config.marker_options.stroke_width = width * HIGHLIGHTER_WIDTH_FACTOR;
            pens.shaper_config.smooth_options.stroke_color = Some(colour);
            pens.shaper_config.smooth_options.stroke_width = width;
        }
        self.inner.reinstall_pen_current_style().into()
    }

    /// Move the view so the content follows a drag of (dx, dy) widget pixels.
    pub fn pan_by(&mut self, dx: f64, dy: f64) -> Update {
        let offset = Self::clamp_offset(self.inner.camera.offset() - nalgebra::vector![dx, dy]);
        let flags = self.inner.camera_set_offset_expand(offset)
            | self.inner.update_rendering_current_viewport();
        flags.into()
    }

    /// Scroll so document y `y` sits a little below the top of the view,
    /// keeping the zoom and the sideways position.
    pub fn scroll_to_doc_y(&mut self, y: f64) -> Update {
        let zoom = self.inner.camera.total_zoom();
        let x = self.inner.camera.offset().x;
        let offset = Self::clamp_offset(nalgebra::vector![x, y * zoom - 2.0 * VIEW_GUTTER]);
        let flags = self.inner.camera_set_offset_expand(offset)
            | self.inner.update_rendering_current_viewport();
        flags.into()
    }

    /// The page cannot be panned past its left and top edge.
    fn clamp_offset(offset: nalgebra::Vector2<f64>) -> nalgebra::Vector2<f64> {
        nalgebra::vector![offset.x.max(-VIEW_GUTTER), offset.y.max(-VIEW_GUTTER)]
    }

    /// Changing just the camera zoom leaves old-scale jobs marked busy.
    /// Use the engine's zoom commit to invalidate and reschedule visible ink.
    fn commit_zoom(&mut self, zoom: f64) -> WidgetFlags {
        self.inner.handle_engine_task(EngineTask::Zoom(zoom)).0
    }

    pub fn reset_view(&mut self) -> Update {
        self.fit_width(1., 1.)
    }

    pub fn fit_width(&mut self, content_w: f64, viewport_w: f64) -> Update {
        let zoom = Self::fit_zoom(content_w, viewport_w);
        let mut flags = self
            .inner
            .camera_set_offset_expand(nalgebra::vector![-VIEW_GUTTER, -VIEW_GUTTER]);
        flags |= self.commit_zoom(zoom);
        flags.into()
    }

    fn fit_zoom(content_w: f64, viewport_w: f64) -> f64 {
        if viewport_w > 1. {
            viewport_w / content_w
        } else {
            1.
        }
    }

    /// Zoom by `factor` about the widget point (cx, cy), which stays fixed.
    pub fn zoom_by(&mut self, factor: f64, cx: f64, cy: f64) -> Update {
        let camera = &self.inner.camera;
        let focus = nalgebra::vector![cx, cy];
        let doc_point = (camera.offset() + focus) / camera.total_zoom();
        // Reuse the current textures during a pinch. Rnote sends a Zoom
        // task at rest, when it can regenerate them once at the final scale.
        let mut flags = self.inner.zoom_w_timeout(camera.total_zoom() * factor);
        let zoom = self.inner.camera.total_zoom();
        flags |= self
            .inner
            .camera_set_offset_expand(Self::clamp_offset(doc_point * zoom - focus));
        flags |= self.inner.update_rendering_current_viewport();
        flags.into()
    }

    /// Document position where the last ink stroke ended, once.
    pub fn take_stroke_end(&mut self) -> Option<(f64, f64)> {
        self.stroke_end.take()
    }

    /// View as (offset x, offset y, zoom): widget = document * zoom - offset.
    pub fn view(&self) -> (f64, f64, f64) {
        let offset = self.inner.camera.offset();
        (offset.x, offset.y, self.inner.camera.total_zoom())
    }

    /// Insert `delta` of blank space at document y: everything at or below it
    /// moves down. Drives rnote's vertical-space tool with synthetic events,
    /// because the store's translate calls are crate-private.
    pub fn insert_vertical_space(&mut self, y: f64, delta: f64, now: Instant) -> Update {
        self.vertical_tool(0.0, y, delta, false, now)
    }

    /// Free pages: advance the marker anchor by one step, which gives the
    /// engine a history entry that carries the page's list of images. Only
    /// strokes in the anchors' column (left of the page) are moved.
    pub fn bump_marker(&mut self, now: Instant) -> Update {
        let Some(y) = self.boundary_ys().first().copied() else {
            return Update::default();
        };
        self.vertical_tool(ink::ANCHOR_X, y - 0.25, ink::MARKER_STEP, true, now)
    }

    /// Run the vertical-space tool: press at (x, y), drag down by `delta`,
    /// release. `column_only` limits it to the page-wide column containing x.
    fn vertical_tool(
        &mut self,
        x: f64,
        y: f64,
        delta: f64,
        column_only: bool,
        now: Instant,
    ) -> Update {
        {
            let mut config = self.config.write();
            config.snap_positions = false;
            let tool = &mut config.pens_config.tools_config;
            tool.style = ToolStyle::VerticalSpace;
            tool.verticalspace_tool_config
                .limit_movement_horizontal_borders = false;
            tool.verticalspace_tool_config
                .limit_movement_vertical_borders = column_only;
        }
        // The tool scrolls the view towards the pointer; the view must stay put.
        let view = self.inner.camera.offset();
        let mut flags = self.inner.change_pen_mode(PenMode::Pen);
        flags |= self.inner.change_pen_style(PenStyle::Tools);
        let at = |y: f64| Element::new(nalgebra::vector![x, y], 0.5);
        let down = |element| PenEvent::Down {
            element,
            modifier_keys: HashSet::new(),
        };
        for event in [
            down(at(y)),
            down(at(y + delta)),
            PenEvent::Up {
                element: at(y + delta),
                modifier_keys: HashSet::new(),
            },
        ] {
            flags |= self
                .inner
                .handle_pen_event(event, Some(PenMode::Pen), now)
                .1;
        }
        flags |= self.inner.camera_set_offset_expand(view);
        flags |= self.inner.update_rendering_current_viewport();
        let mut update: Update = flags.into();
        update.merge(self.set_tool(self.tool));
        update
    }

    pub fn can_undo(&self) -> bool {
        self.inner.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.inner.can_redo()
    }

    pub fn undo(&mut self, now: Instant) -> Update {
        self.has_ink_cache.set(None);
        let mut update: Update = self.inner.undo(now).into();
        update.merge(self.sync_selection_mode());
        update
    }

    pub fn redo(&mut self, now: Instant) -> Update {
        self.has_ink_cache.set(None);
        let mut update: Update = self.inner.redo(now).into();
        update.merge(self.sync_selection_mode());
        update
    }

    /// Number of undo steps available. Stands in for a stroke count in tests,
    /// because the engine's store keys are not public.
    #[cfg(test)]
    pub fn undo_depth(&mut self) -> usize {
        let now = Instant::now();
        let mut n = 0;
        while self.inner.can_undo() {
            let _ = self.inner.undo(now);
            n += 1;
        }
        for _ in 0..n {
            let _ = self.inner.redo(now);
        }
        n
    }

    /// Current document size in engine units, as (width, height).
    #[cfg_attr(feature = "gui", allow(dead_code))]
    pub fn document_size(&self) -> (f64, f64) {
        (self.inner.document.width, self.inner.document.height)
    }
}

impl InkEngine {
    /// Take the receiver for background tasks (stroke rendering, autosave...).
    /// Feed each task to [`InkEngine::handle_task`]. Returns `None` after the first call.
    pub fn take_task_receiver(&mut self) -> Option<EngineTaskReceiver> {
        self.inner.take_engine_tasks_rx()
    }

    /// Handle a background task. Returns the redraw request and whether the
    /// task loop should stop.
    pub fn handle_task(&mut self, task: EngineTask) -> (Update, bool) {
        use rnote_engine::camera::Camera;
        use rnote_engine::strokes::content::GeneratedContentImages;
        let moved = match &task {
            // A delayed pinch commit must not override a newer fit or page.
            EngineTask::Zoom(zoom) => {
                let target = zoom.clamp(Camera::ZOOM_MIN, Camera::ZOOM_MAX);
                if (target - self.inner.camera.total_zoom()).abs() > 1e-8 {
                    return (Update::default(), false);
                }
                false
            }
            EngineTask::UpdateStrokeWithImages {
                images: GeneratedContentImages::Partial { viewport, .. },
                ..
            } => {
                let now = self.inner.camera.viewport();
                viewport.mins.x > now.mins.x
                    || viewport.mins.y > now.mins.y
                    || viewport.maxs.x < now.maxs.x
                    || viewport.maxs.y < now.maxs.y
            }
            _ => false,
        };
        let (mut flags, quit) = self.inner.handle_engine_task(task);
        // A pan while this stroke was busy skipped its new viewport. Now
        // that its partial texture is installed the store can request the rest.
        if moved {
            flags |= self.inner.update_content_rendering_current_viewport();
        }
        (flags.into(), quit)
    }

    /// Activate the engine and fit it to a widget of the given size.
    pub fn set_viewport_size(&mut self, width: f64, height: f64) -> Update {
        let flags = self.inner.set_active(true)
            | self.inner.camera_set_size(nalgebra::vector![width, height])
            | self.inner.update_rendering_current_viewport();
        flags.into()
    }

    pub fn set_scale_factor(&mut self, scale_factor: f64) -> Update {
        if self.inner.camera.scale_factor() == scale_factor {
            return Update::default();
        }
        self.inner.set_scale_factor(scale_factor).into()
    }

    /// Widget coordinates to document coordinates, unclamped.
    fn to_doc_raw(&self, sample: PenSample) -> nalgebra::Vector2<f64> {
        let doc = self.inner.camera.transform().inverse() * nalgebra::point![sample.x, sample.y];
        doc.coords
    }

    /// Widget coordinates to document coordinates. A stroke that drifts left
    /// of the page edge (x = 0) is held at the edge.
    fn to_doc(&self, sample: PenSample) -> Element {
        let doc = self.to_doc_raw(sample);
        Element::new(nalgebra::vector![doc.x.max(0.0), doc.y], sample.pressure)
    }

    /// The stylus pressure after the menu's pressure curve. Only real pen
    /// pressure goes through it: mouse and finger strokes keep their fixed
    /// pressure, so the setting never changes their width.
    pub fn pen_pressure(&self, raw: f64) -> f64 {
        self.pressure_curve.apply(1.0, raw.clamp(0.0, 1.0))
    }

    pub fn pen_down(&mut self, sample: PenSample, tool: PenTool, now: Instant) -> Update {
        let mut update = Update::default();
        if !self.stroking {
            self.stroking = true;
            self.contact = Some(now);
            self.sample_times.clear();
            self.stroke_tool = tool;
            self.snap.reset();
            self.stroke_in_bounds = self.brush_accepts(sample);
            if self.stroke_in_bounds && tool == PenTool::Selector && self.tool != Tool::Lasso {
                // The engine drops the override itself when the selector lets go.
                update.merge(
                    self.inner
                        .change_pen_style_override(Some(PenStyle::Selector))
                        .into(),
                );
            }
            self.stroke_selecting = self.stroke_in_bounds && self.selecting();
            self.stroke_is_ink =
                tool == PenTool::Pen && self.tool != Tool::Eraser && !self.selecting();
            self.stroke_start = {
                let p = self.to_doc(sample).pos;
                Some((p.x, p.y))
            };
        }
        let tool = self.stroke_tool;
        let snappable = tool == PenTool::Pen
            && matches!(self.tool, Tool::Pen | Tool::Highlighter)
            && !self.selecting();
        self.last_down = {
            let p = self.to_doc(sample).pos;
            Some((p.x, p.y))
        };
        if !self.stroke_in_bounds || self.selection_let_go() {
            // Started outside the page: nothing is drawn, nothing snaps.
            return update;
        }
        if snappable {
            let elapsed = now
                .saturating_duration_since(self.contact.unwrap_or(now))
                .as_millis() as f64;
            self.sample_times
                .push(elapsed.max(self.sample_times.last().copied().unwrap_or(0.)));
        }
        update.merge(self.send(PenEventKind::Down, sample, tool, now));
        if snappable && !self.snapped {
            if let SnapEvent::Snapped { start } = self.snap.push(sample, now) {
                update.merge(self.begin_snapped_line(start, sample, tool, now));
            }
        }
        update
    }

    pub fn pen_up(&mut self, sample: PenSample, tool: PenTool, now: Instant) -> Update {
        let tool = if self.stroking {
            self.stroke_tool
        } else {
            tool
        };
        let update = if self.stroking && (!self.stroke_in_bounds || self.selection_let_go()) {
            Update::default()
        } else {
            self.send(PenEventKind::Up, sample, tool, now)
        };
        self.end_stroke(update)
    }

    pub fn pen_proximity(&mut self, sample: PenSample, tool: PenTool, now: Instant) -> Update {
        let tool = if self.stroking {
            self.stroke_tool
        } else {
            tool
        };
        // The canvas reports a lifted stylus as proximity, never as pen-up, so
        // the stroke (snapped or not) has to be committed here.
        let kind = if self.stroking {
            PenEventKind::Up
        } else {
            PenEventKind::Proximity
        };
        let update = if self.stroking && (!self.stroke_in_bounds || self.selection_let_go()) {
            Update::default()
        } else {
            self.send(kind, sample, tool, now)
        };
        self.end_stroke(update)
    }

    /// Whether the brush starts a stroke at this point (the document, loosened
    /// by the brush's input overshoot). A snap needs a live brush stroke to cancel.
    fn brush_accepts(&self, sample: PenSample) -> bool {
        let p = self.to_doc_raw(sample);
        let doc = &self.inner.document;
        p.x >= (doc.x - BRUSH_INPUT_OVERSHOOT).max(-PAGE_EDGE_TOLERANCE)
            && p.x <= doc.x + doc.width + BRUSH_INPUT_OVERSHOOT
            && p.y >= doc.y - BRUSH_INPUT_OVERSHOOT
            && p.y <= doc.y + doc.height + BRUSH_INPUT_OVERSHOOT
    }

    /// A selection (the toolbar's lasso, or the side button's) owns the pen:
    /// strokes select or move the selection instead of drawing.
    fn selecting(&self) -> bool {
        self.inner.current_pen_style_w_override() == PenStyle::Selector
    }

    /// A touch outside the selection ended it mid-stroke; the rest of that
    /// stroke must not turn into ink.
    fn selection_let_go(&self) -> bool {
        self.stroke_selecting && !self.selecting()
    }

    fn end_stroke(&mut self, mut update: Update) -> Update {
        self.has_ink_cache.set(None);
        if self.stroking && self.tool == Tool::Shaper(ShapeKind::Grid) && update.modified {
            if let (Some(a), Some(b)) = (self.stroke_start, self.last_down) {
                update.merge(self.replace_rectangle_by_grid(a, b));
            }
        }
        if self.stroking && self.stroke_is_ink && self.stroke_in_bounds {
            self.stroke_end = self.last_down;
            self.finish_timing();
        }
        self.stroking = false;
        self.snap.reset();
        if self.snapped {
            self.snapped = false;
            update.merge(self.set_tool(self.tool));
            // The snap borrowed the shaper's width and colour.
            if let Some((colour, width)) = self.style {
                update.merge(self.set_pen_style(colour, width));
            }
        }
        update
    }

    /// Replace the live brush stroke by a shaper line from `start` to `end`.
    fn begin_snapped_line(
        &mut self,
        start: PenSample,
        end: PenSample,
        tool: PenTool,
        now: Instant,
    ) -> Update {
        let mut update: Update = self
            .inner
            .handle_pen_event(PenEvent::Cancel, None, now)
            .1
            .into();
        {
            let mut config = self.config.write();
            let pens = &mut config.pens_config;
            let (colour, width) = match self.tool {
                Tool::Highlighter => (
                    pens.brush_config.marker_options.stroke_color,
                    pens.brush_config.marker_options.stroke_width,
                ),
                _ => (
                    pens.brush_config.solid_options.stroke_color,
                    pens.brush_config.solid_options.stroke_width,
                ),
            };
            pens.shaper_config.builder_type = ShapeBuilderType::Line;
            pens.shaper_config.smooth_options.stroke_color = colour;
            pens.shaper_config.smooth_options.stroke_width = width;
        }
        // Cancel still commits the partial brush stroke; take it back out.
        update.merge(self.inner.undo(now).into());
        update.merge(self.inner.change_pen_style(PenStyle::Shaper).into());
        self.snapped = true;
        update.merge(self.send(PenEventKind::Down, start, tool, now));
        update.merge(self.send(PenEventKind::Down, end, tool, now));
        update
    }

    #[cfg(test)]
    fn is_snapped(&self) -> bool {
        self.snapped
    }

    fn send(
        &mut self,
        kind: PenEventKind,
        sample: PenSample,
        tool: PenTool,
        now: Instant,
    ) -> Update {
        let element = self.to_doc(sample);
        let modifier_keys = HashSet::new();
        let event = match kind {
            PenEventKind::Down => PenEvent::Down {
                element,
                modifier_keys,
            },
            PenEventKind::Up => PenEvent::Up {
                element,
                modifier_keys,
            },
            PenEventKind::Proximity => PenEvent::Proximity {
                element,
                modifier_keys,
            },
        };
        self.pen_event(event, tool, now)
    }

    fn pen_event(&mut self, event: PenEvent, tool: PenTool, now: Instant) -> Update {
        let mode = match tool {
            PenTool::Pen => PenMode::Pen,
            PenTool::Eraser => PenMode::Eraser,
            PenTool::Selector => PenMode::Pen,
        };
        let (_propagation, flags) = self.inner.handle_pen_event(event, Some(mode), now);
        flags.into()
    }

    /// Draw the whole engine (background, strokes, live stroke) into a GTK snapshot.
    #[cfg(feature = "gui")]
    pub fn draw(&self, snapshot: &gtk4::Snapshot, width: f64, height: f64) -> Result<(), String> {
        use rnote_compose::ext::AabbExt;

        let bounds =
            AabbExt::new_positive(nalgebra::point![0.0, 0.0], nalgebra::point![width, height]);
        self.inner
            .draw_to_gtk_snapshot(snapshot, bounds)
            .map_err(|e| e.to_string())
    }
}

impl Default for InkEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn new_engine_has_a_document() {
        let (w, h) = InkEngine::new().document_size();
        assert!(w > 0.0 && h > 0.0);
    }

    fn stroke(e: &mut InkEngine, tool: PenTool, from: (f64, f64), to: (f64, f64)) {
        let t = Instant::now();
        let at = |f: f64| PenSample {
            x: from.0 + (to.0 - from.0) * f,
            y: from.1 + (to.1 - from.1) * f,
            pressure: 0.5,
        };
        e.pen_proximity(at(0.0), tool, t);
        e.pen_down(at(0.0), tool, t);
        for i in 1..=10 {
            e.pen_down(at(f64::from(i) / 10.0), tool, t);
        }
        e.pen_up(at(1.0), tool, t);
    }

    fn active() -> InkEngine {
        let mut e = InkEngine::new();
        e.set_viewport_size(800.0, 600.0);
        e
    }

    #[test]
    fn set_tool_changes_current_tool() {
        let mut e = active();
        e.set_tool(Tool::Shaper(ShapeKind::Rect));
        assert_eq!(e.tool(), Tool::Shaper(ShapeKind::Rect));
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Shaper);
    }

    #[test]
    fn pen_stroke_adds_one_stroke() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 120.0));
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn undo_removes_stroke_redo_restores() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 120.0));
        e.undo(Instant::now());
        assert_eq!(e.undo_depth(), 0);
        e.redo(Instant::now());
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn eraser_end_override_restores_selected_tool() {
        let mut e = active();
        e.set_tool(Tool::Shaper(ShapeKind::Rect));
        stroke(&mut e, PenTool::Eraser, (100.0, 100.0), (200.0, 100.0));
        stroke(&mut e, PenTool::Pen, (100.0, 200.0), (200.0, 260.0));
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Shaper);
        assert_eq!(e.tool(), Tool::Shaper(ShapeKind::Rect));
    }

    #[test]
    fn highlighter_uses_marker_style() {
        let mut e = active();
        e.set_tool(Tool::Highlighter);
        assert_eq!(
            e.config.read().pens_config.brush_config.style,
            BrushStyle::Marker
        );
        e.set_tool(Tool::Pen);
        assert_eq!(
            e.config.read().pens_config.brush_config.style,
            BrushStyle::Solid
        );
    }

    /// Draw a straight line, hold still, then move the end and lift.
    fn snap_stroke(e: &mut InkEngine, lift_with_proximity: bool) -> bool {
        snap_stroke_at(e, lift_with_proximity, 0.0)
    }

    /// Returns whether the stroke had snapped after the hold.
    fn snap_stroke_at(e: &mut InkEngine, lift_with_proximity: bool, dx: f64) -> bool {
        let t0 = Instant::now();
        let p = |x: f64, y: f64| PenSample {
            x,
            y,
            pressure: 0.6,
        };
        e.pen_proximity(p(dx + 100.0, 100.0), PenTool::Pen, t0);
        for i in 0..=20 {
            let at = t0 + Duration::from_millis(10 * i);
            e.pen_down(p(dx + 100.0 + 10.0 * i as f64, 100.0), PenTool::Pen, at);
        }
        let held = t0 + Duration::from_millis(200);
        e.pen_down(
            p(dx + 300.0, 100.0),
            PenTool::Pen,
            held + Duration::from_millis(400),
        );
        let snapped = e.is_snapped();
        let end = held + Duration::from_millis(450);
        e.pen_down(p(dx + 300.0, 160.0), PenTool::Pen, end);
        if lift_with_proximity {
            e.pen_proximity(p(dx + 300.0, 160.0), PenTool::Pen, end);
        } else {
            e.pen_up(p(dx + 300.0, 160.0), PenTool::Pen, end);
        }
        snapped
    }

    #[test]
    fn held_straight_stroke_becomes_one_line() {
        let mut e = active();
        assert!(snap_stroke(&mut e, false));
        assert!(!e.is_snapped());
        assert_eq!(e.undo_depth(), 1);
        assert_eq!(e.tool(), Tool::Pen);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Brush);
    }

    #[test]
    fn snapped_line_is_one_undo_step() {
        let mut e = active();
        snap_stroke(&mut e, false);
        e.undo(Instant::now());
        assert_eq!(e.undo_depth(), 0);
    }

    #[test]
    fn release_before_hold_commits_normal_stroke() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 100.0));
        assert!(!e.is_snapped());
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn proximity_loss_while_snapped_resets_state() {
        let mut e = active();
        snap_stroke(&mut e, true);
        assert!(!e.is_snapped());
        assert_eq!(e.undo_depth(), 1);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Brush);
    }

    #[test]
    fn second_stroke_after_snap_starts_fresh() {
        let mut e = active();
        snap_stroke(&mut e, false);
        stroke(&mut e, PenTool::Pen, (100.0, 300.0), (300.0, 340.0));
        assert!(!e.is_snapped());
        assert_eq!(e.undo_depth(), 2);
    }

    #[test]
    fn stroke_end_is_reported_once_for_ink_only() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 160.0));
        let expected = e
            .to_doc(PenSample {
                x: 300.0,
                y: 160.0,
                pressure: 0.5,
            })
            .pos;
        assert_eq!(e.take_stroke_end(), Some((expected.x, expected.y)));
        assert_eq!(e.take_stroke_end(), None);
        stroke(&mut e, PenTool::Eraser, (100.0, 100.0), (200.0, 100.0));
        assert_eq!(e.take_stroke_end(), None);
    }

    #[test]
    fn inserting_space_moves_ink_below_and_restores_tool() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 120.0));
        let before = e.inner.bounds_w_content_extended().unwrap();
        e.insert_vertical_space(0.0, 3000.0, Instant::now());
        let after = e.inner.bounds_w_content_extended().unwrap();
        assert!(after.mins.y >= before.maxs.y, "{before:?} -> {after:?}");
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Brush);
    }

    #[test]
    fn inserting_space_leaves_ink_above_alone() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 120.0));
        let before = e.inner.bounds_w_content_extended().unwrap();
        e.insert_vertical_space(400.0, 1500.0, Instant::now());
        let after = e.inner.bounds_w_content_extended().unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn fit_width_makes_the_content_span_the_viewport() {
        let mut e = active(); // viewport 800 wide
        e.fit_width(1000.0, 800.0);
        let (ox, oy, zoom) = e.view();
        assert!((zoom - 0.8).abs() < 1e-6, "{zoom}");
        assert_eq!((ox, oy), (-VIEW_GUTTER, -VIEW_GUTTER));
        e.fit_width(400.0, 800.0);
        assert!((e.view().2 - 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_vertical_shift_does_not_scroll_the_view() {
        let mut e = active();
        e.reset_view();
        e.pan_by(-300.0, -400.0);
        let view = e.view();
        e.import_strokes(&[], &[0.0, 100.0]);
        e.insert_vertical_space(100.0, 150.0, Instant::now());
        e.bump_marker(Instant::now());
        assert_eq!(e.view(), view);
    }

    #[test]
    fn stroke_drifting_left_of_the_page_edge_is_held_at_it() {
        let mut e = active();
        let t = Instant::now();
        let at = |x: f64| PenSample {
            x,
            y: 300.0,
            pressure: 0.5,
        };
        assert!(e.to_doc(at(400.0)).pos.x > 0.0);
        e.pen_proximity(at(400.0), PenTool::Pen, t);
        for x in [400.0, 300.0, 100.0, -200.0, -900.0] {
            e.pen_down(at(x), PenTool::Pen, t);
        }
        e.pen_proximity(at(-900.0), PenTool::Pen, t);
        assert_eq!(e.to_doc(at(-900.0)).pos.x, 0.0);
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn stroke_starting_left_of_the_page_edge_is_ignored() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (-50.0, 200.0), (300.0, 200.0));
        assert_eq!(e.undo_depth(), 0);
        // Just inside the tolerance still draws.
        stroke(&mut e, PenTool::Pen, (96.0 - 5.0, 200.0), (300.0, 200.0));
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn scroll_to_doc_y_brings_that_y_near_the_top() {
        let mut e = InkEngine::new();
        e.pan_by(-30.0, 0.0);
        let (x, _, zoom) = e.view();
        e.scroll_to_doc_y(500.0);
        let (x2, y2, _) = e.view();
        assert_eq!(x2, x);
        assert!((y2 - (500.0 * zoom - 2.0 * VIEW_GUTTER)).abs() < 1e-6);
        e.scroll_to_doc_y(0.0);
        assert_eq!(e.view().1, -VIEW_GUTTER);
    }

    #[test]
    fn pan_by_moves_camera_offset() {
        // A viewport smaller than the document, so the offset is not clamped to zero.
        let mut e = InkEngine::new();
        e.set_viewport_size(200.0, 100.0);
        e.reset_view();
        let start = e.inner.camera.offset().y;
        e.pan_by(0.0, -80.0);
        assert_eq!(e.inner.camera.offset().y, start + 80.0);
        e.pan_by(0.0, 30.0);
        assert_eq!(e.inner.camera.offset().y, start + 50.0);
    }

    #[test]
    fn the_page_cannot_be_panned_past_its_left_and_top_edge() {
        let mut e = active();
        e.reset_view();
        e.pan_by(500.0, 500.0);
        let (ox, oy, _) = e.view();
        assert_eq!((ox, oy), (-VIEW_GUTTER, -VIEW_GUTTER));
        e.pan_by(-300.0, 0.0);
        e.pan_by(300.0, 0.0);
        assert_eq!(e.view().0, -VIEW_GUTTER);
    }

    #[test]
    fn zoom_by_clamps() {
        let mut e = active();
        e.zoom_by(100.0, 400.0, 300.0);
        assert_eq!(
            e.inner.camera.total_zoom(),
            rnote_engine::camera::Camera::ZOOM_MAX
        );
        e.zoom_by(1e-6, 400.0, 300.0);
        assert_eq!(
            e.inner.camera.total_zoom(),
            rnote_engine::camera::Camera::ZOOM_MIN
        );
    }

    #[test]
    fn zoom_keeps_focus_point_fixed() {
        let mut e = active();
        e.pan_by(0.0, -200.0);
        let focus = nalgebra::point![300.0, 250.0];
        let before = e.inner.camera.transform().inverse() * focus;
        e.zoom_by(2.0, focus.x, focus.y);
        let after = e.inner.camera.transform().inverse() * focus;
        assert!((before - after).norm() < 1e-6, "{before} vs {after}");
    }

    #[test]
    fn tool_chosen_after_eraser_end_applies_to_pen_not_eraser() {
        let mut e = active();
        stroke(&mut e, PenTool::Eraser, (100.0, 100.0), (200.0, 100.0));
        e.set_tool(Tool::Shaper(ShapeKind::Rect));
        let t = Instant::now();
        let at = PenSample {
            x: 50.0,
            y: 50.0,
            pressure: 0.5,
        };
        e.pen_proximity(at, PenTool::Pen, t);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Shaper);
        e.pen_proximity(at, PenTool::Eraser, t);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Eraser);
    }

    #[test]
    fn snap_outside_document_keeps_previous_stroke() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 300.0), (300.0, 340.0));
        assert!(!snap_stroke_at(&mut e, false, -5000.0));
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn highlighter_snap_leaves_shaper_width_alone() {
        let mut e = active();
        e.set_pen_style(Rgba(0.0, 0.0, 1.0, 1.0), 2.0);
        e.set_tool(Tool::Highlighter);
        snap_stroke(&mut e, false);
        let cfg = e.config.read();
        let opts = &cfg.pens_config.shaper_config.smooth_options;
        assert_eq!(opts.stroke_width, 2.0);
    }

    /// Lasso the box from `min` to `max` with `tool` (the selector's style is a
    /// freehand lasso, so the outline is traced), lifted as proximity.
    fn drag_box(e: &mut InkEngine, tool: PenTool, min: (f64, f64), max: (f64, f64)) {
        let t = Instant::now();
        let p = |(x, y): (f64, f64)| PenSample {
            x,
            y,
            pressure: 0.5,
        };
        let corners = [
            min,
            (max.0, min.1),
            max,
            (min.0, max.1),
            min,
            (min.0, min.1 + 1.0),
        ];
        e.pen_proximity(p(min), tool, t);
        for pair in corners.windows(2) {
            for i in 0..=10 {
                let f = f64::from(i) / 10.0;
                let at = (
                    pair[0].0 + (pair[1].0 - pair[0].0) * f,
                    pair[0].1 + (pair[1].1 - pair[0].1) * f,
                );
                e.pen_down(p(at), tool, t);
            }
        }
        e.pen_proximity(p(min), tool, t);
    }

    fn ink_count(e: &InkEngine) -> usize {
        e.export_strokes().0.len()
    }

    #[test]
    fn selector_stroke_selects_without_drawing_then_the_pen_draws_again() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 200.0));
        assert_eq!(ink_count(&e), 1);
        drag_box(&mut e, PenTool::Selector, (90.0, 60.0), (340.0, 260.0));
        assert_eq!(ink_count(&e), 1);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Selector);
        e.take_stroke_end();
        // The toolbar still shows the pen.
        assert_eq!(e.tool(), Tool::Pen);
        // The selection is dragged with the plain pen tip, like the lasso's.
        let y_before = e.export_strokes().0[0].points[0][1];
        stroke(&mut e, PenTool::Pen, (200.0, 150.0), (200.0, 300.0));
        assert_eq!(ink_count(&e), 1);
        let y_after = e.export_strokes().0[0].points[0][1];
        assert!(y_after > y_before + 50.0, "{y_before} -> {y_after}");
        // Moving a selection is not writing: no row grows.
        assert_eq!(e.take_stroke_end(), None);
        // A touch outside the selection lets go of it, then the pen draws.
        stroke(&mut e, PenTool::Pen, (500.0, 400.0), (600.0, 400.0));
        assert_eq!(ink_count(&e), 1);
        stroke(&mut e, PenTool::Pen, (500.0, 450.0), (600.0, 450.0));
        assert_eq!(ink_count(&e), 2);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Brush);
    }

    #[test]
    fn a_selector_stroke_keeps_its_tool_if_the_button_lets_go_early() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 200.0));
        let t = Instant::now();
        let at = |x: f64, y: f64| PenSample {
            x,
            y,
            pressure: 0.5,
        };
        e.pen_proximity(at(90.0, 60.0), PenTool::Selector, t);
        e.pen_down(at(90.0, 60.0), PenTool::Selector, t);
        // The button is released while the tip is still down.
        for (x, y) in [(340.0, 60.0), (340.0, 260.0), (90.0, 260.0), (90.0, 61.0)] {
            e.pen_down(at(x, y), PenTool::Pen, t);
        }
        e.pen_proximity(at(340.0, 260.0), PenTool::Pen, t);
        assert_eq!(ink_count(&e), 1);
        // It was a selection, still held by the selector.
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Selector);
        assert_eq!(e.undo_depth(), 1);
    }

    #[test]
    fn the_lasso_tool_is_not_restarted_by_the_side_button() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 100.0));
        e.set_tool(Tool::Lasso);
        drag_box(&mut e, PenTool::Pen, (90.0, 60.0), (340.0, 140.0));
        // Pressing the side button on an existing selection keeps it.
        let t = Instant::now();
        let at = PenSample {
            x: 200.0,
            y: 100.0,
            pressure: 0.5,
        };
        e.pen_proximity(at, PenTool::Selector, t);
        e.pen_down(at, PenTool::Selector, t);
        e.pen_proximity(at, PenTool::Selector, t);
        assert_eq!(e.inner.current_pen_style_w_override(), PenStyle::Selector);
        assert_eq!(ink_count(&e), 1);
    }

    /// Like `stroke`, but lifts the way the canvas does: as proximity, never pen-up.
    fn stroke_lifted_as_proximity(e: &mut InkEngine, from: (f64, f64), to: (f64, f64)) {
        let t = Instant::now();
        let at = |f: f64| PenSample {
            x: from.0 + (to.0 - from.0) * f,
            y: from.1 + (to.1 - from.1) * f,
            pressure: 0.5,
        };
        e.pen_proximity(at(0.0), PenTool::Pen, t);
        for i in 0..=10 {
            e.pen_down(at(f64::from(i) / 10.0), PenTool::Pen, t);
        }
        e.pen_proximity(at(1.0), PenTool::Pen, t);
    }

    #[test]
    fn lifting_as_proximity_ends_the_stroke() {
        let mut e = active();
        stroke_lifted_as_proximity(&mut e, (100.0, 100.0), (300.0, 100.0));
        stroke_lifted_as_proximity(&mut e, (100.0, 300.0), (300.0, 300.0));
        assert_eq!(e.undo_depth(), 2);
        // Two separate strokes: one undo leaves the first one intact.
        e.undo(Instant::now());
        assert_eq!(e.undo_depth(), 1);
    }

    /// One stroke at a steady `pressure`, returned as its stored pressures.
    fn pressures_with(settings: InkSettings, pressure: f64) -> Vec<f64> {
        let mut e = active();
        e.set_ink_settings(settings);
        let t = Instant::now();
        let pressure = e.pen_pressure(pressure);
        let at = |i: u32| PenSample {
            x: 100.0 + 20.0 * f64::from(i),
            y: 200.0,
            pressure,
        };
        e.pen_proximity(at(0), PenTool::Pen, t);
        for i in 0..=10 {
            e.pen_down(
                at(i),
                PenTool::Pen,
                t + Duration::from_millis(8 * u64::from(i)),
            );
        }
        e.pen_proximity(at(10), PenTool::Pen, t + Duration::from_millis(90));
        let (strokes, _) = e.export_strokes();
        assert_eq!(strokes.len(), 1);
        strokes[0].points.iter().map(|p| p[2]).collect()
    }

    #[test]
    fn default_ink_settings_are_rnotes_defaults() {
        let e = active();
        let defaults = EngineConfig::default().pens_config;
        let mut e2 = active();
        e2.set_ink_settings(InkSettings::default());
        for engine in [&e, &e2] {
            let cfg = engine.config.read();
            assert!(matches!(
                (
                    cfg.pens_config.brush_config.builder_type,
                    defaults.brush_config.builder_type
                ),
                (PenPathBuilderType::Modeled, PenPathBuilderType::Modeled)
            ));
            assert!(matches!(
                cfg.pens_config.eraser_config.style,
                EraserStyle::TrashCollidingStrokes
            ));
        }
        assert!(matches!(e.pressure_curve, PressureCurve::Linear));
        assert!(matches!(e2.pressure_curve, PressureCurve::Const));
    }

    #[test]
    fn pressure_off_stores_full_pressure_whatever_the_pen_does() {
        let settings = InkSettings {
            pressure: PenPressure::Off,
            smoothing: false,
            ..InkSettings::default()
        };
        for raw in [0.05, 0.4, 1.0] {
            for p in pressures_with(settings, raw) {
                assert!((p - 1.0).abs() < 1e-9, "{raw} -> {p}");
            }
        }
    }

    #[test]
    fn normal_pressure_is_stored_as_it_comes_in() {
        let settings = InkSettings {
            pressure: PenPressure::Normal,
            smoothing: false,
            ..InkSettings::default()
        };
        for p in pressures_with(settings, 0.25) {
            assert!((p - 0.25).abs() < 1e-9, "{p}");
        }
    }

    #[test]
    fn light_and_firm_pressure_bend_the_curve() {
        let with = |pressure| {
            pressures_with(
                InkSettings {
                    pressure,
                    smoothing: false,
                    ..InkSettings::default()
                },
                0.25,
            )
        };
        assert!(with(PenPressure::Light)
            .iter()
            .all(|p| (p - 0.5).abs() < 1e-9));
        assert!(with(PenPressure::Firm)
            .iter()
            .all(|p| (p - 0.0625).abs() < 1e-9));
        // Full pressure stays full either way.
        for pressure in [PenPressure::Light, PenPressure::Firm] {
            let full = pressures_with(
                InkSettings {
                    pressure,
                    smoothing: false,
                    ..InkSettings::default()
                },
                1.0,
            );
            assert!(full.iter().all(|p| (p - 1.0).abs() < 1e-9));
        }
    }

    #[test]
    fn smoothing_switches_the_path_builder_and_both_draw() {
        let mut e = active();
        e.set_ink_settings(InkSettings {
            smoothing: false,
            ..InkSettings::default()
        });
        assert!(matches!(
            e.config.read().pens_config.brush_config.builder_type,
            PenPathBuilderType::Simple
        ));
        stroke(&mut e, PenTool::Pen, (100.0, 100.0), (300.0, 120.0));
        e.set_ink_settings(InkSettings::default());
        assert!(matches!(
            e.config.read().pens_config.brush_config.builder_type,
            PenPathBuilderType::Modeled
        ));
        stroke(&mut e, PenTool::Pen, (100.0, 200.0), (300.0, 220.0));
        assert_eq!(ink_count(&e), 2);
    }

    #[test]
    fn the_second_button_does_what_the_menu_says() {
        use SideButton::*;
        assert_eq!(PenTool::Pen.with_side_button(Select), PenTool::Selector);
        assert_eq!(PenTool::Pen.with_side_button(Erase), PenTool::Eraser);
        assert_eq!(PenTool::Pen.with_side_button(Nothing), PenTool::Pen);
        for button in [Select, Erase, Nothing] {
            assert_eq!(PenTool::Eraser.with_side_button(button), PenTool::Eraser);
        }
    }

    #[test]
    fn a_stroke_with_the_button_set_to_erase_erases_and_keeps_the_tool() {
        let mut e = active();
        stroke(&mut e, PenTool::Pen, (100.0, 200.0), (300.0, 200.0));
        e.take_stroke_end();
        let tool = PenTool::Pen.with_side_button(SideButton::Erase);
        stroke(&mut e, tool, (200.0, 150.0), (200.0, 250.0));
        assert_eq!(ink_count(&e), 0);
        assert_eq!(e.take_stroke_end(), None);
        stroke(&mut e, PenTool::Pen, (100.0, 300.0), (300.0, 300.0));
        assert_eq!(ink_count(&e), 1);
        assert_eq!(e.tool(), Tool::Pen);
    }
}
