//! GTK widget that hosts the ink engine: forwards pen input in, draws the
//! engine out. Phase 0 spike, no page/row model yet.

use crate::engine::{PenSample, PenTool, Rgba, Tool, Update};
use crate::rows::{self, GrowthStep, Rows};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, gsk, Native};
use std::time::{Duration, Instant};

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Canvas {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_tool(&self, tool: Tool) {
        let update = self.imp().engine.borrow_mut().set_tool(tool);
        self.apply(update);
    }

    pub fn set_pen_style(&self, colour: Rgba, width: f64) {
        let update = self.imp().engine.borrow_mut().set_pen_style(colour, width);
        self.apply(update);
    }

    /// Spike: choose how much a row grows when a stroke ends in its band.
    pub fn set_growth(&self, step: GrowthStep) {
        self.imp().step.set(step);
        self.queue_draw();
    }

    /// Spike: grow the row whose band the last ink stroke ended in.
    fn grow_after_stroke(&self) {
        let imp = self.imp();
        let Some((_, y)) = imp.engine.borrow_mut().take_stroke_end() else {
            return;
        };
        let delta = imp.step.get().px();
        let mut rows = imp.rows.borrow_mut();
        let Some(i) = rows.band_at(y).filter(|_| delta > 0.0) else {
            return;
        };
        let boundary = rows.bottom(i);
        rows.grow(i, delta);
        imp.grown.set(imp.grown.get() + 1);
        drop(rows);
        let update = imp
            .engine
            .borrow_mut()
            .insert_vertical_space(boundary, delta, Instant::now());
        self.apply(update);
    }

    fn pan_by(&self, dx: f64, dy: f64) {
        let update = self.imp().engine.borrow_mut().pan_by(dx, dy);
        self.apply(update);
    }

    fn zoom_by(&self, factor: f64, cx: f64, cy: f64) {
        let update = self.imp().engine.borrow_mut().zoom_by(factor, cx, cy);
        self.apply(update);
    }

    pub fn undo(&self) {
        let update = self.imp().engine.borrow_mut().undo(Instant::now());
        self.apply(update);
    }

    pub fn redo(&self) {
        let update = self.imp().engine.borrow_mut().redo(Instant::now());
        self.apply(update);
    }

    fn apply(&self, update: Update) {
        if update.redraw {
            self.queue_draw();
        }
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}

/// Index of an axis inside `gdk::TimeCoord::axes()` (gtk-rs has no helper).
fn axis_idx(axis: gdk::AxisUse) -> usize {
    match axis {
        gdk::AxisUse::X => 1,
        gdk::AxisUse::Y => 2,
        gdk::AxisUse::Pressure => 5,
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PenState {
    #[default]
    Up,
    Proximity,
    Down,
}

mod imp {
    use super::*;
    use crate::engine::InkEngine;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct Canvas {
        pub(super) engine: RefCell<InkEngine>,
        pub(super) pen_state: Cell<PenState>,
        /// Print every raw pen event to stderr (set `SNOTES_LOG_PEN=1`).
        pub(super) log_pen: Cell<bool>,
        /// Last cumulative drag offset / pinch scale, to turn them into deltas.
        pub(super) drag_last: Cell<(f64, f64)>,
        pub(super) zoom_last: Cell<f64>,
        pub(super) rows: RefCell<Rows>,
        pub(super) step: Cell<GrowthStep>,
        pub(super) grown: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "SnotesCanvas";
        type Type = super::Canvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for Canvas {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            self.log_pen
                .set(std::env::var_os("SNOTES_LOG_PEN").is_some());

            // Background tasks from the engine (stroke rendering etc.).
            if let Some(mut rx) = self.engine.borrow_mut().take_task_receiver() {
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    obj,
                    async move {
                        while let Some(task) = rx.recv().await {
                            let (update, quit) = obj.imp().engine.borrow_mut().handle_task(task);
                            obj.apply(update);
                            if quit {
                                break;
                            }
                        }
                    }
                ));
            }

            let controller = gtk4::EventControllerLegacy::new();
            controller.connect_event(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, event| obj.imp().handle_event(event)
            ));
            obj.add_controller(controller);

            // Touch navigation: one finger pans, two fingers pinch-zoom.
            // Both are touch-only, so the pen never triggers them.
            let drag = gtk4::GestureDrag::new();
            drag.set_touch_only(true);
            drag.connect_drag_update(glib::clone!(
                #[weak]
                obj,
                move |_, x, y| {
                    let (lx, ly) = obj.imp().drag_last.replace((x, y));
                    obj.pan_by(x - lx, y - ly);
                }
            ));
            drag.connect_drag_begin(glib::clone!(
                #[weak]
                obj,
                move |_, _, _| obj.imp().drag_last.set((0.0, 0.0))
            ));
            obj.add_controller(drag);

            let zoom = gtk4::GestureZoom::new();
            zoom.connect_begin(glib::clone!(
                #[weak]
                obj,
                move |_, _| obj.imp().zoom_last.set(1.0)
            ));
            zoom.connect_scale_changed(glib::clone!(
                #[weak]
                obj,
                move |g, scale| {
                    let last = obj.imp().zoom_last.replace(scale);
                    if let Some((cx, cy)) = g.bounding_box_center() {
                        obj.zoom_by(scale / last, cx, cy);
                    }
                }
            ));
            obj.add_controller(zoom);
        }
    }

    impl WidgetImpl for Canvas {
        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let obj = self.obj();
            let mut engine = self.engine.borrow_mut();
            let update = engine.set_scale_factor(f64::from(obj.scale_factor()));
            let update2 = engine.set_viewport_size(f64::from(width), f64::from(height));
            drop(engine);
            obj.apply(update);
            obj.apply(update2);
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (f64::from(obj.width()), f64::from(obj.height()));
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
            if let Err(e) = self.engine.borrow().draw(snapshot, w, h) {
                eprintln!("snapshot failed: {e}");
            }
            self.draw_rows(snapshot);
            snapshot.pop();
        }
    }

    impl Canvas {
        /// Spike overlay: placeholder slides, growth bands and a status line.
        fn draw_rows(&self, snapshot: &gtk4::Snapshot) {
            let (ox, oy, zoom) = self.engine.borrow().view();
            let rows = self.rows.borrow();
            let rect = |x: f64, y: f64, w: f64, h: f64| {
                graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
            };
            let slide = gdk::RGBA::new(0.45, 0.45, 0.55, 0.14);
            let edge = gdk::RGBA::new(0.45, 0.45, 0.55, 0.7);
            let band = gdk::RGBA::new(0.2, 0.65, 0.35, 0.10);
            let line = gdk::RGBA::new(0.2, 0.4, 0.8, 0.6);

            snapshot.save();
            snapshot.translate(&graphene::Point::new(-ox as f32, -oy as f32));
            snapshot.scale(zoom as f32, zoom as f32);
            for i in 0..rows.len() {
                let top = rows.top(i);
                let bottom = rows.bottom(i);
                let slide_rect = rect(rows::SLIDE_X, top + 10.0, rows::SLIDE_W, rows::SLIDE_H);
                snapshot.append_color(&slide, &slide_rect);
                snapshot.append_border(
                    &gsk::RoundedRect::from_rect(slide_rect, 0.0),
                    &[1.5; 4],
                    &[edge; 4],
                );
                snapshot.append_color(
                    &band,
                    &rect(0.0, bottom - rows::BAND_H, rows::PAGE_W, rows::BAND_H),
                );
                snapshot.append_color(&line, &rect(0.0, bottom - 1.0, rows::PAGE_W, 1.5));
            }
            snapshot.restore();

            let text = format!(
                "growth: {}   grown {}x   keys: 0 off, 1 fixed 150, 2 fixed 300, 3 25% slide, 4 50% slide",
                self.step.get().label(),
                self.grown.get()
            );
            let layout = self.obj().create_pango_layout(Some(&text));
            snapshot.save();
            snapshot.translate(&graphene::Point::new(12.0, 8.0));
            snapshot.append_layout(&layout, &gdk::RGBA::new(0.1, 0.3, 0.7, 1.0));
            snapshot.restore();
        }

        fn handle_event(&self, event: &gdk::Event) -> glib::Propagation {
            let now = Instant::now();
            let stylus = event.device_tool().is_some();
            let tool = match event.device_tool().map(|t| t.tool_type()) {
                Some(gdk::DeviceToolType::Eraser) => PenTool::Eraser,
                _ => PenTool::Pen,
            };
            let mut state = self.pen_state.get();

            use gdk::EventType as E;
            match event.event_type() {
                E::MotionNotify => {
                    if stylus {
                        // Same trick as gtkgesturestylus: no reliable tip events.
                        state = if event
                            .modifier_state()
                            .contains(gdk::ModifierType::BUTTON1_MASK)
                        {
                            PenState::Down
                        } else {
                            PenState::Proximity
                        };
                    }
                }
                E::ButtonPress => {
                    if event.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button())
                        != Some(gdk::BUTTON_PRIMARY)
                    {
                        return glib::Propagation::Proceed;
                    }
                    state = PenState::Down;
                    self.obj().grab_focus();
                }
                E::ButtonRelease => {
                    state = if stylus {
                        PenState::Proximity
                    } else {
                        PenState::Up
                    };
                }
                E::ProximityIn => state = PenState::Proximity,
                E::ProximityOut => state = PenState::Up,
                // Touch is for panning and zooming later, never ink.
                _ => return glib::Propagation::Proceed,
            }
            if !stylus && event.is_pointer_emulated() {
                return glib::Propagation::Proceed;
            }

            let Some(samples) = self.samples(event, now, stylus) else {
                return glib::Propagation::Proceed;
            };

            let mut update = Update::default();
            {
                let mut engine = self.engine.borrow_mut();
                for (sample, at) in samples {
                    let u = match state {
                        PenState::Down => engine.pen_down(sample, tool, at),
                        PenState::Proximity => engine.pen_proximity(sample, tool, at),
                        PenState::Up => engine.pen_up(sample, tool, at),
                    };
                    update.redraw |= u.redraw;
                }
            }
            self.pen_state.set(state);
            self.obj().apply(update);
            self.obj().grow_after_stroke();
            glib::Propagation::Stop
        }

        /// Samples for one gdk event: the coalesced history first, then the
        /// event itself, each with its timestamp.
        fn samples(
            &self,
            event: &gdk::Event,
            now: Instant,
            stylus: bool,
        ) -> Option<Vec<(PenSample, Instant)>> {
            let obj = self.obj();
            let native = Native::for_surface(&event.surface()?)?;
            let (tx, ty) = native.surface_transform();
            let to_widget = |x: f64, y: f64| -> Option<(f64, f64)> {
                let p = native.compute_point(
                    &*obj,
                    &graphene::Point::new((x - tx) as f32, (y - ty) as f32),
                )?;
                Some((f64::from(p.x()), f64::from(p.y())))
            };

            let event_time = event.time();
            let mut out = Vec::new();
            let mut history_len = 0;

            if event.event_type() == gdk::EventType::MotionNotify {
                for entry in event.history() {
                    let axes = entry.axes();
                    let delta =
                        Duration::from_millis(u64::from(event_time.saturating_sub(entry.time())));
                    let Some(at) = now.checked_sub(delta) else {
                        continue;
                    };
                    let Some((x, y)) = to_widget(
                        axes[axis_idx(gdk::AxisUse::X)],
                        axes[axis_idx(gdk::AxisUse::Y)],
                    ) else {
                        continue;
                    };
                    let pressure = if stylus {
                        axes[axis_idx(gdk::AxisUse::Pressure)]
                    } else {
                        0.5
                    };
                    out.push((PenSample { x, y, pressure }, at));
                    history_len += 1;
                }
            }

            let (ex, ey) = event.position()?;
            let (x, y) = to_widget(ex, ey)?;
            let pressure = if stylus {
                event.axis(gdk::AxisUse::Pressure).unwrap_or(0.0)
            } else {
                0.5
            };
            out.push((PenSample { x, y, pressure }, now));

            if self.log_pen.get() {
                eprintln!(
                    "pen type={:?} gdk_time_ms={} x={:.1} y={:.1} pressure={:.3} stylus={} tool={:?} history={}",
                    event.event_type(),
                    event_time,
                    x,
                    y,
                    pressure,
                    stylus,
                    event.device_tool().map(|t| t.tool_type()),
                    history_len,
                );
            }
            Some(out)
        }
    }
}
