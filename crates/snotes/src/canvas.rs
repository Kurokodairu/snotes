//! GTK widget that hosts the ink engine: forwards pen input in, draws the
//! engine out. Deck and free pages share one engine and a serial save queue.

use crate::engine::{InkEngine, PenSample, PenTool, Rgba, Tool, Update};
use crate::free::{FreeSavePlan, FreeSession};
use crate::layout::DeckMode;
use crate::session::{SavePlan, Session};
use crate::state::{InkSettings, PaperPattern};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, gio, glib, graphene, gsk, Native};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod free;
mod grip;
#[cfg(test)]
mod regression;
mod selection;
mod slides;
mod transcription;

type StatusHandler = Box<dyn Fn(&str)>;
type ToolHandler = Box<dyn Fn(bool)>;
type PageProvider = Box<dyn Fn(&str) -> Result<PathBuf, String>>;
type OpenedHandler = Box<dyn Fn(&Path)>;

/// A page that has been loaded, whichever kind it is.
/// A place on a page to show after opening it (a search hit).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reveal {
    /// The row of this 1-based slide, with the handwriting box if known.
    Slide(u32, Option<(f64, f64, f64, f64)>),
    /// A box of handwriting, in page units.
    Ink((f64, f64, f64, f64)),
}

/// How long a revealed search hit stays highlighted.
const FOUND_FOR: std::time::Duration = std::time::Duration::from_millis(2500);

enum Opened {
    Deck(Session),
    Free(FreeSession),
}

/// What a save has to write, for either kind of page.
type SaveReceiver = std::sync::mpsc::Receiver<Result<Plan, String>>;

enum Plan {
    Deck(SavePlan),
    Free(FreeSavePlan),
}

impl Plan {
    fn is_empty(&self) -> bool {
        match self {
            Self::Deck(p) => p.is_empty(),
            Self::Free(p) => p.is_empty(),
        }
    }

    fn run(&self) -> Result<(), String> {
        match self {
            Self::Deck(p) => p.run(),
            Self::Free(p) => p.run(),
        }
    }
}

/// Colours of everything under the ink, for white or dark paper.
pub(crate) struct PaperLook {
    pub surround: gdk::RGBA,
    pub paper: gdk::RGBA,
    pub hint: gdk::RGBA,
    /// Outline of slides and images.
    pub edge: gdk::RGBA,
    /// The line under each row.
    pub line: gdk::RGBA,
    /// A slide that is still being rendered.
    pub placeholder: gdk::RGBA,
    /// The lines of squared paper.
    pub squares: gdk::RGBA,
}

impl PaperLook {
    pub fn new(dark: bool) -> Self {
        if dark {
            let (r, g, b) = crate::export::DARK_PAPER;
            Self {
                surround: gdk::RGBA::new(0.0, 0.0, 0.0, 1.0),
                paper: gdk::RGBA::new(r as f32, g as f32, b as f32, 1.0),
                hint: gdk::RGBA::new(0.62, 0.62, 0.62, 1.0),
                edge: gdk::RGBA::new(1.0, 1.0, 1.0, 0.16),
                line: gdk::RGBA::new(1.0, 1.0, 1.0, 0.10),
                placeholder: gdk::RGBA::new(0.20, 0.20, 0.22, 1.0),
                squares: gdk::RGBA::new(1.0, 1.0, 1.0, 0.065),
            }
        } else {
            Self {
                surround: gdk::RGBA::new(0.925, 0.925, 0.935, 1.0),
                paper: gdk::RGBA::WHITE,
                hint: gdk::RGBA::new(0.4, 0.4, 0.45, 1.0),
                edge: gdk::RGBA::new(0.0, 0.0, 0.0, 0.14),
                line: gdk::RGBA::new(0.0, 0.0, 0.0, 0.08),
                placeholder: gdk::RGBA::new(0.95, 0.95, 0.97, 1.0),
                squares: gdk::RGBA::new(0.40, 0.52, 0.78, 0.22),
            }
        }
    }
}

/// Side of a square of the squared paper, in document units (the grid
/// shape's cell size).
const SQUARE: f64 = 25.0;
/// Squares smaller than this many screen pixels are thinned out.
const SQUARE_MIN_PX: f64 = 6.0;

/// Document units that span the window when a free page is fitted.
const FIT_FREE_W: f64 = 1000.0;

/// Autosave this long after the last change.
const SAVE_DELAY: Duration = Duration::from_millis(1500);
/// Slide bitmaps are rendered at one of these pixels-per-unit scales.
const SLIDE_SCALES: [f64; 6] = [1.0, 1.5, 2.0, 3.0, 4.0, 6.0];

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
        self.imp().move_mode.set(false);
        let update = self.imp().engine.borrow_mut().set_tool(tool);
        self.apply(update);
    }

    /// Whether the mouse and one finger draw (else they move the page).
    pub fn set_pointer_draw(&self, on: bool) {
        self.imp().pointer_draw.set(on);
    }

    /// Plain or squared paper for all pages. A view setting only: nothing is
    /// stored in the page and the PDF export is unchanged.
    pub fn set_paper_pattern(&self, pattern: PaperPattern) {
        self.imp().paper_pattern.set(pattern);
        self.queue_draw();
    }

    /// Pen feel from the menu: pressure, smoothing, eraser mode and what the
    /// pen's second button does.
    pub fn set_ink_settings(&self, settings: InkSettings) {
        self.imp().side_button_action.set(settings.side_button);
        let update = self.imp().engine.borrow_mut().set_ink_settings(settings);
        self.apply(update);
    }

    pub fn set_pen_style(&self, colour: Rgba, width: f64) {
        let update = self.imp().engine.borrow_mut().set_pen_style(colour, width);
        self.apply(update);
    }

    /// Fit `content` document units to the window width (or show the page at
    /// zoom 1 before the window has a size).
    fn fit_update(&self, engine: &mut InkEngine, content: f64) -> Update {
        let width = f64::from(self.width());
        if width > 1.0 {
            engine.fit_width(content, width)
        } else {
            engine.reset_view()
        }
    }

    /// Fit the page to the window width.
    pub fn fit_view(&self) {
        let imp = self.imp();
        let content = imp
            .session
            .borrow()
            .as_ref()
            .map_or(FIT_FREE_W, Session::fit_width);
        let update = self.fit_update(&mut imp.engine.borrow_mut(), content);
        self.apply(update);
    }

    /// Zoom about the middle of the window (toolbar buttons and keys).
    pub fn zoom_step(&self, factor: f64) {
        self.zoom_by(
            factor,
            f64::from(self.width()) / 2.0,
            f64::from(self.height()) / 2.0,
        );
    }

    /// Dark or white paper. A view setting only: nothing is stored.
    pub fn set_dark(&self, dark: bool) {
        self.imp().dark.set(dark);
        self.queue_draw();
    }

    pub fn is_dark(&self) -> bool {
        self.imp().dark.get()
    }

    /// Called with a short message about what is happening to the page.
    pub fn set_status_handler(&self, handler: impl Fn(&str) + 'static) {
        *self.imp().status.borrow_mut() = Some(Box::new(handler));
    }

    pub fn set_resize_handler(&self, handler: impl Fn() + 'static) {
        *self.imp().resized.borrow_mut() = Some(std::rc::Rc::new(handler));
    }

    fn status(&self, message: &str) {
        if let Some(handler) = self.imp().status.borrow().as_ref() {
            handler(message);
        }
    }

    /// Decides where a new page goes: given a name, the folder to create it
    /// in (inside the selected section), or why that is not possible.
    pub fn set_page_provider(&self, provider: impl Fn(&str) -> Result<PathBuf, String> + 'static) {
        *self.imp().page_provider.borrow_mut() = Some(Box::new(provider));
    }

    /// Called with the folder of every page that has been opened.
    pub fn set_page_opened_handler(&self, handler: impl Fn(&Path) + 'static) {
        *self.imp().page_opened.borrow_mut() = Some(Box::new(handler));
    }

    fn new_page_dir(&self, name: &str) -> Option<PathBuf> {
        let dir = match self.imp().page_provider.borrow().as_ref() {
            Some(provider) => provider(name),
            None => Err("no library to put the page in".to_string()),
        };
        dir.map_err(|e| self.status(&format!("Cannot create a page: {e}")))
            .ok()
    }

    /// Import a lecture PDF as a new deck page in the selected section and
    /// open it. The page is titled after the file.
    pub fn import_pdf(&self, pdf_path: PathBuf) {
        self.import_as(pdf_path, DeckMode::Right)
    }

    pub fn import_as(&self, pdf_path: PathBuf, mode: DeckMode) {
        let title = pdf_path
            .file_stem()
            .map_or_else(|| "Lecture".into(), |s| s.to_string_lossy().into_owned());
        let Some(dir) = self.new_page_dir(&title) else {
            return;
        };
        self.status("Importing…");
        self.start_session(move || match mode {
            DeckMode::Canvas => {
                FreeSession::import_pdf(&pdf_path, &dir, Some(title)).map(Opened::Free)
            }
            _ => Session::import_as(&pdf_path, &dir, Some(title), mode).map(Opened::Deck),
        });
    }

    /// Open a page folder (unless it is open already) and scroll to
    /// `reveal`, highlighting the handwriting there for a moment.
    pub fn open_page_at(&self, dir: PathBuf, reveal: Reveal) {
        if self.page_path().as_deref() == Some(dir.as_path()) {
            self.cancel_open();
            self.reveal(reveal);
            return;
        }
        self.open_page(dir);
        *self.imp().pending_reveal.borrow_mut() = Some(reveal);
    }

    /// The search hit's box that is highlighted now, if any.
    #[cfg(test)]
    pub fn found_box(&self) -> Option<(f64, f64, f64, f64)> {
        *self.imp().found.borrow()
    }

    fn reveal(&self, reveal: Reveal) {
        let imp = self.imp();
        let (y, found) = match reveal {
            Reveal::Ink(b) => (Some(b.1), Some(b)),
            Reveal::Slide(n, b) => {
                let top = imp.session.borrow().as_ref().and_then(|s| {
                    (0..s.layout.len())
                        .find(|&i| s.layout.row(i).slide == n)
                        .map(|i| s.layout.top(i))
                });
                (b.map(|b| b.1).or(top), b)
            }
        };
        let Some(y) = y else { return };
        let found = found.filter(|b| b.2 > 0.0 && b.3 > 0.0);
        let update = imp.engine.borrow_mut().scroll_to_doc_y(y);
        self.apply(update);
        *imp.found.borrow_mut() = found;
        if found.is_some() {
            let obj = self.downgrade();
            glib::timeout_add_local_once(FOUND_FOR, move || {
                if let Some(obj) = obj.upgrade() {
                    obj.imp().found.borrow_mut().take();
                    obj.queue_draw();
                }
            });
        }
        self.queue_draw();
    }

    /// Open an existing page folder.
    pub fn open_page(&self, dir: PathBuf) {
        self.imp().pending_reveal.borrow_mut().take();
        if self.page_path().as_ref() == Some(&dir) {
            self.cancel_open();
            if !self.imp().dirty.get() {
                self.status_saved();
            }
            return;
        }
        self.status("Opening…");
        self.start_session(move || open_any(&dir));
    }

    /// Create an empty free page (for exercises) in the selected section and
    /// open it.
    pub fn new_exercise_page(&self) {
        let Some(dir) = self.new_page_dir("Exercise") else {
            return;
        };
        self.status("Creating page…");
        self.start_session(move || {
            FreeSession::create(&dir, Some("Exercise".into())).map(Opened::Free)
        });
    }

    pub fn location(&self) -> Option<crate::chat::Location> {
        let path = self.page_path()?;
        let imp = self.imp();
        let (_, oy, zoom) = imp.engine.borrow().view();
        let y = (oy + f64::from(self.height()) / 2.) / zoom;
        let slide = imp
            .session
            .borrow()
            .as_ref()
            .and_then(|s| s.layout.owner_row(y).map(|i| s.layout.row(i).slide));
        Some(crate::chat::Location {
            path,
            slide,
            y: if slide.is_none() {
                (y / 64.).round() as i64 * 64
            } else {
                0
            },
        })
    }

    pub fn transcript_revision(&self) -> u64 {
        self.imp().transcript_revision.get()
    }

    /// Folder of the open page.
    pub fn page_path(&self) -> Option<PathBuf> {
        let imp = self.imp();
        if let Some(s) = imp.session.borrow().as_ref() {
            return Some(s.path().to_path_buf());
        }
        imp.free.borrow().as_ref().map(|f| f.path().to_path_buf())
    }

    /// The open page was renamed on disk: later saves must keep its title.
    pub fn page_renamed(&self, page: &Path, title: &str) {
        let imp = self.imp();
        if let Some(s) = imp
            .session
            .borrow_mut()
            .as_mut()
            .filter(|s| s.path() == page)
        {
            s.set_title(Some(title.to_string()));
        }
        if let Some(f) = imp.free.borrow_mut().as_mut().filter(|f| f.path() == page) {
            f.set_title(Some(title.to_string()));
        }
    }

    /// Close the open page (after it was deleted): flush it, then show the
    /// empty canvas.
    pub fn close_page(&self) -> bool {
        // Closing a tab must leave the current page intact on failure.
        if !self.leave_page() {
            return false;
        }
        self.cancel_open();
        let imp = self.imp();
        *imp.session.borrow_mut() = None;
        *imp.free.borrow_mut() = None;
        imp.slides.borrow_mut().clear();
        imp.slide_requested.borrow_mut().clear();
        imp.image_textures.borrow_mut().clear();
        imp.image_requested.borrow_mut().clear();
        imp.selected.borrow_mut().take();
        imp.drag.borrow_mut().take();
        imp.generation.set(imp.generation.get() + 1);
        imp.dirty.set(false);
        let update = {
            let mut engine = imp.engine.borrow_mut();
            let mut update = engine.import_strokes(&[], &[]);
            update.merge(engine.reset_view());
            update
        };
        self.apply(update);
        self.status("");
        self.queue_draw();
        true
    }

    fn page_opened(&self) {
        let pending = self.imp().pending_reveal.borrow_mut().take();
        if let Some(reveal) = pending {
            self.reveal(reveal);
        }
        if let (Some(path), Some(handler)) =
            (self.page_path(), self.imp().page_opened.borrow().as_ref())
        {
            handler(&path);
        }
    }

    fn cancel_open(&self) {
        let imp = self.imp();
        imp.open_id.set(imp.open_id.get().wrapping_add(1));
        imp.pending_reveal.borrow_mut().take();
    }

    /// Run the slow part (reading and parsing the PDF) off the main thread.
    fn start_session(&self, load: impl FnOnce() -> Result<Opened, String> + Send + 'static) {
        self.cancel_open();
        let request = self.imp().open_id.get();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let mut page = load()?;
                let strokes = match &mut page {
                    Opened::Deck(s) => s.load_strokes()?,
                    Opened::Free(s) => s.load_strokes()?,
                };
                Ok::<_, String>((page, strokes))
            })
            .await;
            let Some(obj) = obj.upgrade() else { return };
            if obj.imp().open_id.get() != request {
                return;
            }
            match result {
                Ok(Ok((page, strokes))) => {
                    // Keep the old page editable while its final write is running.
                    // If more ink arrived, flush that too before swapping engines.
                    while obj.imp().saving.get() || obj.imp().dirty.get() {
                        if !obj.imp().saving.get() {
                            obj.save_in_background();
                        }
                        while obj.imp().saving.get() {
                            glib::timeout_future(Duration::from_millis(10)).await;
                            if obj.imp().open_id.get() != request {
                                return;
                            }
                        }
                        if obj.imp().save_failed.get() {
                            return;
                        }
                    }
                    if !obj.leave_page() {
                        return;
                    }
                    obj.imp().found.borrow_mut().take();
                    match page {
                        Opened::Deck(session) => obj.open_session(session, strokes),
                        Opened::Free(session) => obj.open_free(session, strokes),
                    }
                }
                Ok(Err(e)) => {
                    obj.imp().pending_reveal.borrow_mut().take();
                    obj.status(&format!("Could not open page: {e}"))
                }
                Err(_) => {
                    obj.imp().pending_reveal.borrow_mut().take();
                    obj.status("Could not open page: internal error")
                }
            }
        });
    }

    fn open_session(&self, session: Session, strokes: Vec<crate::engine::ink::InkStroke>) {
        let imp = self.imp();
        let update = {
            let mut engine = imp.engine.borrow_mut();
            engine.import_fitted(
                &strokes,
                &session.boundaries(),
                session.fit_width(),
                f64::from(self.width()),
            )
        };
        imp.slides.borrow_mut().clear();
        imp.slide_requested.borrow_mut().clear();
        imp.generation.set(imp.generation.get() + 1);
        imp.active_row.set(None);
        imp.dirty.set(false);
        *imp.free.borrow_mut() = None;
        imp.image_textures.borrow_mut().clear();
        imp.image_requested.borrow_mut().clear();
        *imp.session.borrow_mut() = Some(session);
        self.apply(update);
        self.status("Saved");
        self.queue_draw();
        self.page_opened();
    }

    /// A stroke ended in a row's growth band: grow it by one step.
    /// Leaving a row tidies the extra space it left empty.
    fn after_stroke(&self) {
        let Some((_, y)) = self.imp().engine.borrow_mut().take_stroke_end() else {
            return;
        };
        self.grow_rows_at(y);
    }

    /// Ink ended at page height `y` (a stroke's last point, or the bottom of
    /// pasted ink): tidy the row the pen left and grow the row `y` is in.
    fn grow_rows_at(&self, y: f64) {
        let imp = self.imp();
        let mut guard = imp.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        let (shifts, row) = session.on_stroke_end(y, imp.active_row.get(), || {
            imp.engine.borrow().export_strokes().0
        });
        imp.active_row.set(row);
        // `apply` looks at the session again, so release it first.
        drop(guard);

        for shift in &shifts {
            let update = imp.engine.borrow_mut().insert_vertical_space(
                shift.at,
                shift.delta,
                Instant::now(),
            );
            self.apply(update);
        }
        if !shifts.is_empty() {
            imp.invalidate_backdrop();
            self.mark_dirty();
        }
    }

    fn mark_dirty(&self) {
        let imp = self.imp();
        // The pen is busy: transcription waits until it rests again.
        self.cancel_transcription_timer();
        imp.dirty.set(true);
        if !imp.save_failed.get() && imp.save_timer.borrow().is_none() {
            self.status("Unsaved changes…");
        }
        if imp.save_timer.borrow().is_some() {
            return;
        }
        let obj = self.downgrade();
        let id = glib::timeout_add_local_once(SAVE_DELAY, move || {
            if let Some(obj) = obj.upgrade() {
                *obj.imp().save_timer.borrow_mut() = None;
                obj.save_in_background();
            }
        });
        *imp.save_timer.borrow_mut() = Some(id);
    }

    /// Plan on the main thread (cheap), write on a worker.
    fn save_in_background(&self) {
        let imp = self.imp();
        if imp.saving.get() || !imp.dirty.get() {
            // Rescheduled when the running save finishes.
            return;
        }
        imp.save_failed.set(false);
        let Some(plan) = self.plan_save() else { return };
        imp.dirty.set(false);
        if plan.is_empty() {
            self.status_saved();
            return;
        }
        imp.saving.set(true);
        self.status("Saving…");
        let (tx, rx) = std::sync::mpsc::channel();
        *imp.writer.borrow_mut() = Some(rx);
        let id = imp.write_id.get().wrapping_add(1);
        imp.write_id.set(id);
        // Start synchronously so a close request can wait without pumping GTK.
        let task = gio::spawn_blocking(move || {
            let _ = tx.send(plan.run().map(|()| plan));
        });
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let _ = task.await;
            let Some(obj) = obj.upgrade() else { return };
            let imp = obj.imp();
            if imp.write_id.get() != id || !imp.saving.get() {
                return;
            }
            if !obj.finish_write() {
                return;
            }
            if imp.dirty.get() {
                obj.mark_dirty();
            } else {
                obj.status_saved();
                obj.schedule_transcription();
            }
        });
    }

    fn save_error(&self, e: &str) -> bool {
        self.imp().save_failed.set(true);
        self.mark_dirty();
        self.status(&format!("Save failed: {e}"));
        false
    }

    fn finish_write(&self) -> bool {
        let imp = self.imp();
        let Some(rx) = imp.writer.borrow_mut().take() else {
            return true;
        };
        imp.saving.set(false);
        match rx.recv() {
            Ok(Ok(plan)) => {
                self.mark_saved(&plan);
                true
            }
            Ok(Err(e)) => self.save_error(&e),
            Err(_) => self.save_error("worker stopped"),
        }
    }

    fn page_name(&self) -> Option<String> {
        let imp = self.imp();
        let path = if let Some(s) = imp.session.borrow().as_ref() {
            s.path().to_path_buf()
        } else {
            imp.free.borrow().as_ref()?.path().to_path_buf()
        };
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    fn status_saved(&self) {
        self.status("Saved");
    }

    fn has_page(&self) -> bool {
        let imp = self.imp();
        imp.session.borrow().is_some() || imp.free.borrow().is_some()
    }

    fn plan_save(&self) -> Option<Plan> {
        let imp = self.imp();
        let (strokes, skipped) = imp.engine.borrow().export_strokes();
        if skipped > 0 {
            self.save_error(&format!(
                "{skipped} unsupported strokes. Undo the paste and retry."
            ));
            return None;
        }
        if let Some(session) = imp.session.borrow().as_ref() {
            return Some(Plan::Deck(session.plan_save(&strokes)));
        }
        let free = imp.free.borrow();
        Some(Plan::Free(free.as_ref()?.plan_save(&strokes)))
    }

    /// Record that `plan` reached the disk.
    fn mark_saved(&self, plan: &Plan) {
        let imp = self.imp();
        match plan {
            Plan::Deck(p) => {
                if let Some(s) = imp.session.borrow_mut().as_mut() {
                    s.mark_saved(p);
                }
            }
            Plan::Free(p) => {
                if let Some(s) = imp.free.borrow_mut().as_mut() {
                    s.mark_saved(p);
                }
            }
        }
    }

    /// Name to offer when exporting the open page.
    pub fn export_name(&self) -> Option<String> {
        Some(format!("{}.pdf", self.page_name()?))
    }

    /// Export the open page to a PDF file, off the main thread.
    pub fn export_pdf(&self, dest: PathBuf, paper: crate::export::Paper) {
        let imp = self.imp();
        let (strokes, _) = imp.engine.borrow().export_strokes();
        let job: Box<dyn FnOnce() -> Result<(), String> + Send> =
            if let Some(session) = imp.session.borrow().as_ref() {
                let (pdf_bytes, layout) = (session.pdf(), session.layout.clone());
                let target = dest.clone();
                Box::new(move || {
                    crate::export::export_pdf(&pdf_bytes, &layout, &strokes, &target, paper)
                })
            } else if let Some(job) = self.free_export_job(strokes, dest.clone(), paper) {
                job
            } else {
                self.status("Nothing to export: open a page first");
                return;
            };
        self.status("Exporting…");
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(job).await;
            let Some(obj) = obj.upgrade() else { return };
            match result {
                Ok(Ok(())) => obj.status(&format!("Exported {}", dest.display())),
                Ok(Err(e)) => obj.status(&format!("Export failed: {e}")),
                Err(_) => obj.status("Export failed: internal error"),
            }
        });
    }

    /// Write everything now, for closing the window or switching pages.
    pub fn save_blocking(&self) -> bool {
        let imp = self.imp();
        if let Some(id) = imp.save_timer.borrow_mut().take() {
            id.remove();
        }
        if !self.finish_write() {
            return false;
        }
        if !imp.dirty.get() {
            return true;
        }
        imp.save_failed.set(false);
        let Some(plan) = self.plan_save() else {
            return !imp.save_failed.get();
        };
        if !plan.is_empty() {
            if let Err(e) = plan.run() {
                return self.save_error(&e);
            }
            self.mark_saved(&plan);
        }
        imp.dirty.set(false);
        self.status_saved();
        true
    }

    fn pan_by(&self, dx: f64, dy: f64) {
        let update = self.imp().engine.borrow_mut().pan_by(dx, dy);
        self.apply(update);
    }

    fn zoom_by(&self, factor: f64, cx: f64, cy: f64) {
        let update = self.imp().engine.borrow_mut().zoom_by(factor, cx, cy);
        self.apply(update);
    }

    /// Undo one user action. A stroke that made a row grow (or tidy another
    /// row) is one action: steps that only moved the rows go back with it.
    pub fn undo(&self) {
        let imp = self.imp();
        loop {
            let before = imp.engine.borrow().boundary_ys();
            let update = imp.engine.borrow_mut().undo(Instant::now());
            self.apply(update);
            self.follow_marker();
            let rows_moved = self.follow_anchors();
            let more = imp.engine.borrow().can_undo();
            if !rows_moved || !more {
                break;
            }
            // Guard against a step that moved the rows without changing them.
            if imp.engine.borrow().boundary_ys() == before {
                break;
            }
        }
        imp.active_row.set(None);
    }

    /// Redo one user action, with the row shifts that came after it.
    pub fn redo(&self) {
        let imp = self.imp();
        let update = imp.engine.borrow_mut().redo(Instant::now());
        self.apply(update);
        self.follow_marker();
        self.follow_anchors();
        // Only a deck page has row shifts to redo along with an edit.
        while imp.session.borrow().is_some() && imp.engine.borrow().can_redo() {
            let update = imp.engine.borrow_mut().redo(Instant::now());
            self.apply(update);
            if !self.follow_anchors() {
                // That was the next user action, not a row shift: put it back.
                let update = imp.engine.borrow_mut().undo(Instant::now());
                self.apply(update);
                break;
            }
        }
        imp.active_row.set(None);
    }

    /// Re-read the row heights from the engine's anchors. True if they changed.
    fn follow_anchors(&self) -> bool {
        let imp = self.imp();
        let ys = imp.engine.borrow().boundary_ys();
        let changed = imp
            .session
            .borrow_mut()
            .as_mut()
            .is_some_and(|s| s.follow_boundaries(&ys));
        if changed {
            imp.invalidate_backdrop();
            self.queue_draw();
        }
        changed
    }

    fn apply(&self, update: Update) {
        if update.redraw {
            self.queue_draw();
        }
        if update.modified && self.has_page() {
            self.mark_dirty();
        }
        self.notify_selection();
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
    use std::collections::HashMap;

    #[derive(PartialEq)]
    struct Backdrop {
        view: (f64, f64, f64),
        size: (f64, f64),
        scale: i32,
        generation: u32,
        dark: bool,
        paper: PaperPattern,
    }

    #[derive(Default)]
    pub struct Canvas {
        // Rnote already caches finished strokes. Keep the paper, grid, PDF
        // textures and separators in one immutable GSK node during pen input.
        backdrop: RefCell<Option<(Backdrop, gsk::RenderNode)>>,
        pub(super) engine: RefCell<InkEngine>,
        pub(super) pen_state: Cell<PenState>,
        /// A stylus side button (button 2 or 3) is held. It turns the stroke
        /// into a selection, like OneNote's second pen button.
        pub(super) side_button: Cell<bool>,
        /// What a stroke with the side button held does.
        pub(super) side_button_action: Cell<crate::state::SideButton>,
        /// Print every raw pen event to stderr (set `SNOTES_LOG_PEN=1`).
        pub(super) log_pen: Cell<bool>,
        /// Samples of the pen stroke being drawn, for the log's per-stroke line.
        pub(super) stroke_stats: RefCell<crate::pen_stats::StrokeStats>,
        /// Last cumulative drag offset / pinch scale, to turn them into deltas.
        pub(super) touch_grip: Cell<bool>,
        pub(super) drag_last: Cell<(f64, f64)>,
        pub(super) zoom_last: Cell<f64>,
        pub(super) session: RefCell<Option<Session>>,
        /// The open page when it is a free page (at most one of the two is set).
        pub(super) free: RefCell<Option<FreeSession>>,
        /// Decoded images and movable PDF slides, by object id.
        pub(super) image_textures: RefCell<HashMap<String, gdk::Texture>>,
        pub(super) image_requested: RefCell<HashMap<String, f64>>,
        /// Dragging moves pasted images instead of drawing.
        pub(super) move_mode: Cell<bool>,
        /// Mouse and touch draw like the pen (default: they pan).
        pub(super) pointer_draw: Cell<bool>,
        /// Last widget position of a mouse drag that moves the page.
        pub(super) pan_last: Cell<Option<(f64, f64)>>,
        /// The image being dragged: its id, the last pointer position (page
        /// units) and whether it has moved.
        pub(super) drag: RefCell<Option<(String, f64, f64, bool)>>,
        /// The selected image of a free page.
        pub(super) selected: RefCell<Option<String>>,
        /// Last pen or cursor position over the canvas, in widget pixels.
        pub(super) last_pointer: Cell<Option<(f64, f64)>>,
        pub(super) image_tool: RefCell<Option<ToolHandler>>,
        /// Rendered slides by slide number, with the scale they were rendered at.
        pub(super) slides: RefCell<HashMap<u32, (gdk::Texture, f64)>>,
        /// Highest scale requested per slide, so each is rendered once.
        pub(super) renders: Cell<u8>,
        pub(super) slide_requested: RefCell<HashMap<u32, f64>>,
        /// Bumped when a page opens, so late results for the old page are dropped.
        pub(super) generation: Cell<u32>,
        /// Row of the last stroke, to tidy it up when the pen moves on.
        pub(super) active_row: Cell<Option<usize>>,
        pub(super) dirty: Cell<bool>,
        pub(super) saving: Cell<bool>,
        pub(super) save_failed: Cell<bool>,
        pub(super) writer: RefCell<Option<super::SaveReceiver>>,
        pub(super) write_id: Cell<u64>,
        pub(super) open_id: Cell<u64>,
        pub(super) save_timer: RefCell<Option<glib::SourceId>>,
        /// Transcribe handwriting in the background (the menu switch).
        pub(super) transcript_revision: Cell<u64>,
        pub(super) transcribe_on: Cell<bool>,
        /// The idle timer of the page waiting to be transcribed.
        pub(super) transcribe_timer: RefCell<Option<(glib::SourceId, PathBuf)>>,
        pub(super) transcribe_queue: RefCell<crate::transcript::RunQueue>,
        pub(super) resized: RefCell<Option<std::rc::Rc<dyn Fn()>>>,
        pub(super) status: RefCell<Option<StatusHandler>>,
        /// Dark paper (the dark colour scheme). Ink is drawn as stored.
        pub(super) dark: Cell<bool>,
        pub(super) paper_pattern: Cell<PaperPattern>,
        pub(super) page_provider: RefCell<Option<PageProvider>>,
        pub(super) page_opened: RefCell<Option<OpenedHandler>>,
        /// Where to scroll once the page being opened is shown.
        pub(super) pending_reveal: RefCell<Option<super::Reveal>>,
        /// A search hit's handwriting box, highlighted for a moment.
        pub(super) found: RefCell<Option<(f64, f64, f64, f64)>>,
        /// A row's resize grip being dragged.
        pub(super) row_drag: Cell<Option<super::grip::RowDrag>>,
        pub(super) selection_handler: RefCell<Option<super::selection::Handler>>,
        /// What the selection handler was last told.
        pub(super) selection_shown: Cell<Option<super::selection::Bounds>>,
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
            // Both are touch-only, so the pen never triggers them. With
            // "draw with touch" one finger draws, so it must not pan.
            let drag = gtk4::GestureDrag::new();
            drag.set_touch_only(true);
            drag.connect_drag_update(glib::clone!(
                #[weak]
                obj,
                move |drag, x, y| {
                    let imp = obj.imp();
                    let (lx, ly) = imp.drag_last.replace((x, y));
                    if imp.touch_grip.get() {
                        if let Some((sx, sy)) = drag.start_point() {
                            imp.row_drag_event(PenState::Down, PenState::Down, sx + x, sy + y);
                        }
                    } else if !imp.pointer_draw.get() {
                        obj.pan_by(x - lx, y - ly);
                    }
                }
            ));
            drag.connect_drag_begin(glib::clone!(
                #[weak]
                obj,
                move |_, x, y| {
                    let imp = obj.imp();
                    imp.drag_last.set((0.0, 0.0));
                    imp.begin_touch_grip(x, y);
                }
            ));
            drag.connect_drag_end(glib::clone!(
                #[weak]
                obj,
                move |drag, _, dy| {
                    let released = drag
                        .current_event()
                        .is_some_and(|e| e.event_type() == gdk::EventType::TouchEnd);
                    obj.imp().end_touch_grip(released.then_some(dy));
                }
            ));
            drag.connect_cancel(glib::clone!(
                #[weak]
                obj,
                move |_, _| obj.imp().end_touch_grip(None)
            ));
            obj.add_controller(drag);

            // Mouse wheel: pans; with Ctrl it zooms about the pointer.
            let wheel =
                gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
            wheel.connect_scroll(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |controller, dx, dy| {
                    // Surface deltas already measure logical pixels. Only a
                    // discrete wheel notch needs conversion to pixels.
                    let pixels = match controller.unit() {
                        gdk::ScrollUnit::Surface => 1.0,
                        _ => 40.0,
                    };
                    let (dx, dy) = (dx * pixels, dy * pixels);
                    let ctrl = controller
                        .current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK);
                    if ctrl {
                        let (px, py) = obj.imp().last_pointer.get().unwrap_or((
                            f64::from(obj.width()) / 2.0,
                            f64::from(obj.height()) / 2.0,
                        ));
                        obj.zoom_by((-dy / 400.0).exp(), px, py);
                    } else {
                        obj.pan_by(-dx, -dy);
                    }
                    glib::Propagation::Stop
                }
            ));
            obj.add_controller(wheel);

            let zoom = gtk4::GestureZoom::new();
            zoom.connect_begin(glib::clone!(
                #[weak]
                obj,
                move |_, _| {
                    obj.imp().end_touch_grip(None);
                    obj.imp().zoom_last.set(1.0);
                }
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
            if let Some(place) = self.resized.borrow().clone() {
                glib::idle_add_local_once(move || place());
            }
            // The selection's bar is placed against the canvas's edges: have
            // it placed again, once this allocation is over.
            if self.selection_shown.get().is_some() {
                let obj = obj.clone();
                glib::idle_add_local_once(move || {
                    obj.imp().selection_shown.set(None);
                    obj.notify_selection();
                });
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (f64::from(obj.width()), f64::from(obj.height()));
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
            self.draw_backdrop(snapshot, w, h);
            if let Err(e) = self.engine.borrow().draw(snapshot, w, h) {
                eprintln!("snapshot failed: {e}");
            }
            self.draw_row_drag(snapshot, w);
            if let Some((x, y, bw, bh)) = *self.found.borrow() {
                let (ox, oy, zoom) = self.engine.borrow().view();
                let area = graphene::Rect::new(
                    (x * zoom - ox) as f32,
                    (y * zoom - oy) as f32,
                    (bw * zoom) as f32,
                    (bh * zoom) as f32,
                );
                let accent = gdk::RGBA::new(1.0, 0.8, 0.0, 0.25);
                snapshot.append_color(&accent, &area);
                snapshot.append_border(
                    &gsk::RoundedRect::from_rect(area, 4.0),
                    &[2.0; 4],
                    &[gdk::RGBA::new(1.0, 0.65, 0.0, 0.9); 4],
                );
            }
            snapshot.pop();
        }
    }

    impl Canvas {
        pub(super) fn invalidate_backdrop(&self) {
            self.backdrop.borrow_mut().take();
        }

        fn draw_backdrop(&self, snapshot: &gtk4::Snapshot, w: f64, h: f64) {
            if self.session.borrow().is_none() {
                self.invalidate_backdrop();
                self.draw_page(snapshot, w, h);
                return;
            }
            let key = Backdrop {
                view: self.engine.borrow().view(),
                size: (w, h),
                scale: self.obj().scale_factor(),
                generation: self.generation.get(),
                dark: self.dark.get(),
                paper: self.paper_pattern.get(),
            };
            if let Some((previous, node)) = self.backdrop.borrow().as_ref() {
                if *previous == key {
                    snapshot.append_node(node);
                    return;
                }
            }
            let layer = gtk4::Snapshot::new();
            self.draw_page(&layer, w, h);
            if let Some(node) = layer.to_node() {
                snapshot.append_node(&node);
                *self.backdrop.borrow_mut() = Some((key, node));
            }
        }

        /// The page: white sheet, slides, then (drawn by the caller) ink on top.
        fn draw_page(&self, snapshot: &gtk4::Snapshot, w: f64, h: f64) {
            let (ox, oy, zoom) = self.engine.borrow().view();
            let rect = |x: f64, y: f64, w: f64, h: f64| {
                graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
            };
            let look = PaperLook::new(self.dark.get());
            snapshot.append_color(&look.surround, &rect(0.0, 0.0, w, h));

            if self.free.borrow().is_some() {
                self.draw_free(snapshot, w, h);
                return;
            }
            let session = self.session.borrow();
            let Some(session) = session.as_ref() else {
                let sheet = rect(-ox, -oy, w + ox, h + oy);
                snapshot.append_color(&look.paper, &sheet);
                self.draw_squares(snapshot, &look, (w, h), (ox, oy, zoom), h + oy);
                let hint = self
                    .obj()
                    .create_pango_layout(Some("Import a PDF or open a page to start."));
                snapshot.save();
                snapshot.translate(&graphene::Point::new(40.0, 40.0));
                snapshot.append_layout(&hint, &look.hint);
                snapshot.restore();
                return;
            };
            let layout = &session.layout;
            let page_h = layout.total_height() * zoom;
            snapshot.append_color(&look.paper, &rect(-ox, -oy, w + ox, page_h));
            self.draw_squares(snapshot, &look, (w, h), (ox, oy, zoom), page_h);

            let visible = layout.visible(oy / zoom, (oy + h) / zoom);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(-ox as f32, -oy as f32));
            snapshot.scale(zoom as f32, zoom as f32);
            let (edge, line) = (look.edge, look.line);
            for i in visible {
                let slide = layout.row(i).slide;
                let (x, y, sw, sh) = layout.slide_rect(i);
                let slide_rect = rect(x, y, sw, sh);
                match self.slides.borrow().get(&slide) {
                    Some((texture, _)) => snapshot.append_texture(texture, &slide_rect),
                    None => snapshot.append_color(&look.placeholder, &slide_rect),
                }
                snapshot.append_border(
                    &gsk::RoundedRect::from_rect(slide_rect, 0.0),
                    &[1.0; 4],
                    &[edge; 4],
                );
                snapshot.append_color(&line, &rect(0.0, layout.bottom(i) - 1.0, 4000.0, 1.0));
            }
            snapshot.restore();
            // Visible slides first, then the rest of the deck in the background.
            self.plan_slides();
            self.draw_grips(snapshot, &look, h);
        }

        /// Squared paper over the sheet, in widget pixels. `view` is the
        /// engine's (x offset, y offset, zoom); `sheet_bottom` is the paper's
        /// bottom edge in the same pixels as the offsets. Lines are anchored to
        /// the document origin, stay on the paper (right of x = 0, below
        /// y = 0, above the sheet's end) and only the ones in view are drawn.
        /// Painted before slides and images, which cover them.
        pub(super) fn draw_squares(
            &self,
            snapshot: &gtk4::Snapshot,
            look: &PaperLook,
            size: (f64, f64),
            view: (f64, f64, f64),
            sheet_bottom: f64,
        ) {
            if self.paper_pattern.get() != PaperPattern::Squared {
                return;
            }
            let (w, h) = size;
            let (ox, oy, zoom) = view;
            let mut step = SQUARE * zoom;
            while step < SQUARE_MIN_PX {
                step *= 2.0;
            }
            // Paper in widget pixels.
            let (left, top) = ((-ox).max(0.0), (-oy).max(0.0));
            let bottom = (sheet_bottom - oy).min(h);
            if bottom <= top || w <= left {
                return;
            }
            let rect = |x: f64, y: f64, w: f64, h: f64| {
                graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
            };
            // Whole pixels so the lines stay crisp.
            let mut i = (ox / step).ceil().max(0.0);
            while i * step - ox < w {
                let x = (i * step - ox).round();
                snapshot.append_color(&look.squares, &rect(x, top, 1.0, bottom - top));
                i += 1.0;
            }
            let mut j = (oy / step).ceil().max(0.0);
            while j * step - oy < bottom {
                let y = (j * step - oy).round();
                snapshot.append_color(&look.squares, &rect(left, y, w - left, 1.0));
                j += 1.0;
            }
        }

        /// Render a slide in the background; the texture appears when ready.
        pub(super) fn request_slide(&self, slide: u32, scale: f64) {
            {
                let mut requested = self.slide_requested.borrow_mut();
                if requested.get(&slide).is_some_and(|s| *s >= scale) {
                    return;
                }
                // No unbounded backlog while flicking through a lecture.
                if self.renders.get() >= slides::MAX_RENDERS {
                    return;
                }
                requested.insert(slide, scale);
            }
            let (renderer, slide_w) = match self.session.borrow().as_ref() {
                Some(s) => (s.renderer.clone(), s.layout.slide_w()),
                None => return,
            };
            self.renders.set(self.renders.get() + 1);
            let generation = self.generation.get();
            let obj = self.obj().downgrade();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || {
                    renderer.render(slide as usize - 1, slide_w, scale)
                })
                .await;
                let Some(obj) = obj.upgrade() else { return };
                let imp = obj.imp();
                imp.renders.set(imp.renders.get() - 1);
                imp.invalidate_backdrop();
                obj.queue_draw();
                if imp.generation.get() != generation {
                    return;
                }
                match result {
                    Ok(Ok(bitmap)) => {
                        let bytes = glib::Bytes::from_owned(bitmap.rgba_premultiplied);
                        let texture = gdk::MemoryTexture::new(
                            bitmap.pixel_width as i32,
                            bitmap.pixel_height as i32,
                            gdk::MemoryFormat::R8g8b8a8Premultiplied,
                            &bytes,
                            bitmap.pixel_width as usize * 4,
                        );
                        // Dropped again if the slide scrolled out of the keep range.
                        if imp.slide_requested.borrow().get(&slide) == Some(&scale) {
                            imp.slides
                                .borrow_mut()
                                .insert(slide, (texture.upcast(), scale));
                            obj.queue_draw();
                        }
                        imp.plan_slides();
                    }
                    Ok(Err(e)) => eprintln!("slide {slide} failed to render: {e}"),
                    Err(_) => eprintln!("slide {slide} failed to render: internal error"),
                }
            });
        }

        fn handle_event(&self, event: &gdk::Event) -> glib::Propagation {
            let now = Instant::now();
            let was = self.pen_state.get();
            let stylus = event.device_tool().is_some();
            let mut tool = match event.device_tool().map(|t| t.tool_type()) {
                Some(gdk::DeviceToolType::Eraser) => PenTool::Eraser,
                _ => PenTool::Pen,
            };
            let side_mask = gdk::ModifierType::BUTTON2_MASK | gdk::ModifierType::BUTTON3_MASK;
            let button = event.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button());
            let is_side =
                |b: Option<u32>| matches!(b, Some(gdk::BUTTON_MIDDLE | gdk::BUTTON_SECONDARY));
            let mut state = self.pen_state.get();
            let kind = event.event_type();
            let touch = matches!(
                kind,
                gdk::EventType::TouchBegin
                    | gdk::EventType::TouchUpdate
                    | gdk::EventType::TouchEnd
                    | gdk::EventType::TouchCancel
            );
            let mouse = !stylus && !touch;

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
                    if stylus && is_side(button) {
                        // The barrel button only changes what the next touch does.
                        self.side_button.set(true);
                        self.log_button(event, button);
                        return glib::Propagation::Stop;
                    }
                    if button != Some(gdk::BUTTON_PRIMARY) {
                        return glib::Propagation::Proceed;
                    }
                    state = PenState::Down;
                    self.obj().grab_focus();
                }
                E::ButtonRelease => {
                    if stylus && is_side(button) {
                        // Releasing it must not end a stroke the tip is still drawing.
                        self.side_button.set(false);
                        self.log_button(event, button);
                        return glib::Propagation::Stop;
                    }
                    state = if stylus {
                        PenState::Proximity
                    } else {
                        PenState::Up
                    };
                }
                E::ProximityIn => state = PenState::Proximity,
                E::ProximityOut => {
                    self.side_button.set(false);
                    state = PenState::Up;
                }
                // One finger draws only when asked to; otherwise the touch
                // gestures pan and zoom. Later fingers never draw.
                E::TouchBegin | E::TouchUpdate | E::TouchEnd | E::TouchCancel => {
                    let primary = event
                        .downcast_ref::<gdk::TouchEvent>()
                        .is_some_and(|t| t.is_emulating_pointer());
                    if !self.pointer_draw.get() || !primary {
                        return glib::Propagation::Proceed;
                    }
                    state = match kind {
                        E::TouchEnd | E::TouchCancel => PenState::Up,
                        _ => PenState::Down,
                    };
                    if kind == E::TouchBegin {
                        self.obj().grab_focus();
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            if mouse && event.is_pointer_emulated() {
                return glib::Propagation::Proceed;
            }
            if stylus
                && tool == PenTool::Pen
                && (self.side_button.get() || event.modifier_state().intersects(side_mask))
            {
                tool = tool.with_side_button(self.side_button_action.get());
            }

            let Some(samples) = self.samples(event, now, stylus) else {
                return glib::Propagation::Proceed;
            };

            if let Some((sample, _)) = samples.last() {
                self.last_pointer.set(Some((sample.x, sample.y)));
            }
            // A press on a row's grip resizes the row instead of drawing.
            if !self.move_mode.get() && !self.touch_grip.get() {
                if let Some((sample, _)) = samples.last() {
                    if self.row_drag_event(was, state, sample.x, sample.y) {
                        self.pen_state.set(state);
                        return glib::Propagation::Stop;
                    }
                }
            }
            // The Image tool never draws: it moves images, or pans.
            if self.move_mode.get() {
                if let Some((sample, _)) = samples.last() {
                    let panning = mouse && self.pan_last.get().is_some();
                    if !panning && self.free.borrow().is_some() {
                        self.obj().drag_image(state, sample.x, sample.y);
                    }
                    if mouse && self.drag.borrow().is_none() {
                        self.mouse_pan(state, sample.x, sample.y);
                    }
                }
                self.pen_state.set(state);
                return glib::Propagation::Stop;
            }
            if mouse && !self.pointer_draw.get() {
                if let Some((sample, _)) = samples.last() {
                    self.mouse_pan(state, sample.x, sample.y);
                }
                self.pen_state.set(state);
                return glib::Propagation::Stop;
            }

            if self.log_pen.get() && stylus {
                self.log_stroke(was, state, &samples);
            }
            let mut update = Update::default();
            {
                let mut engine = self.engine.borrow_mut();
                for (sample, at) in samples {
                    let u = match state {
                        PenState::Down => engine.pen_down(sample, tool, at),
                        PenState::Proximity => engine.pen_proximity(sample, tool, at),
                        PenState::Up => engine.pen_up(sample, tool, at),
                    };
                    update.merge(u);
                }
            }
            self.pen_state.set(state);
            self.obj().apply(update);
            self.obj().after_stroke();
            glib::Propagation::Stop
        }

        /// A mouse drag moves the page: pan by the distance since the last event.
        fn mouse_pan(&self, state: PenState, x: f64, y: f64) {
            if state == PenState::Down {
                if let Some((lx, ly)) = self.pan_last.get() {
                    self.obj().pan_by(x - lx, y - ly);
                }
                self.pan_last.set(Some((x, y)));
            } else {
                self.pan_last.set(None);
            }
        }

        /// Fast-stroke check (`SNOTES_LOG_PEN=1`): collect the samples of a
        /// pen stroke and print one line about them when the tip lifts.
        fn log_stroke(&self, was: PenState, state: PenState, samples: &[(PenSample, Instant)]) {
            let mut stats = self.stroke_stats.borrow_mut();
            if state == PenState::Down && was != PenState::Down && !stats.is_empty() {
                // The last lift never reached the canvas: report that stroke now.
                eprintln!("{}", stats.finish());
            }
            if state == PenState::Down {
                for (sample, at) in samples {
                    stats.push(sample.x, sample.y, *at);
                }
            } else if was == PenState::Down && !stats.is_empty() {
                eprintln!("{}", stats.finish());
            }
        }

        /// Log a stylus button event (`SNOTES_LOG_PEN=1`).
        fn log_button(&self, event: &gdk::Event, button: Option<u32>) {
            if self.log_pen.get() {
                eprintln!(
                    "pen type={:?} button={:?} modifiers={:?}",
                    event.event_type(),
                    button,
                    event.modifier_state(),
                );
            }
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
                        self.engine
                            .borrow()
                            .pen_pressure(axes[axis_idx(gdk::AxisUse::Pressure)])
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
                self.engine
                    .borrow()
                    .pen_pressure(event.axis(gdk::AxisUse::Pressure).unwrap_or(0.0))
            } else {
                0.5
            };
            out.push((PenSample { x, y, pressure }, now));

            if self.log_pen.get() {
                eprintln!(
                    "pen type={:?} gdk_time_ms={} x={:.1} y={:.1} pressure={:.3} stylus={} tool={:?} button={:?} modifiers={:?} history={}",
                    event.event_type(),
                    event_time,
                    x,
                    y,
                    pressure,
                    stylus,
                    event.device_tool().map(|t| t.tool_type()),
                    event
                        .downcast_ref::<gdk::ButtonEvent>()
                        .map(|b| b.button()),
                    event.modifier_state(),
                    history_len,
                );
            }
            Some(out)
        }
    }
}

/// Quantised render scale (pixels per unit) for a given on-screen scale.
fn slide_scale(wanted: f64) -> f64 {
    SLIDE_SCALES
        .into_iter()
        .find(|s| *s >= wanted)
        .unwrap_or(SLIDE_SCALES[SLIDE_SCALES.len() - 1])
}

/// Open a page folder, whichever kind it holds.
fn open_any(dir: &std::path::Path) -> Result<Opened, String> {
    let page = crate::store::PageDir::new(dir)
        .load_page()
        .map_err(|e| e.to_string())?;
    match page.body {
        crate::store::PageBody::Deck { .. } => Session::open(dir).map(Opened::Deck),
        crate::store::PageBody::Free { .. } => FreeSession::open(dir).map(Opened::Free),
    }
}

/// Renders the real canvas widget offscreen to a PNG, to look at what the
/// window shows. Needs a display (for example broadway):
/// `SNOTES_SHOT_PDF=lecture.pdf SNOTES_SHOT_OUT=out.png SNOTES_NON_UNIQUE=1 \
///  GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 \
///  cargo test --features gui screenshot -- --ignored --nocapture`
#[cfg(test)]
mod screenshot {
    use super::*;

    fn spin(ms: u64) {
        let ctx = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            while ctx.pending() {
                ctx.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore]
    fn screenshot_of_the_canvas() {
        gtk4::init().unwrap();
        let root = std::env::temp_dir().join(format!("snotes-shot-{}", std::process::id()));
        let canvas = Canvas::new();
        let section = root.join("nb/sec");
        std::fs::create_dir_all(&section).unwrap();
        canvas.set_page_provider(move |name| Ok(section.join(name)));
        let window = gtk4::Window::builder()
            .default_width(1440)
            .default_height(900)
            .child(&canvas)
            .build();
        window.present();
        spin(300);
        canvas.import_pdf(std::env::var("SNOTES_SHOT_PDF").unwrap().into());
        spin(4000);
        let (w, h) = (canvas.width() as f32, canvas.height() as f32);
        let paintable = gtk4::WidgetPaintable::new(Some(&canvas));
        let snapshot = gtk4::Snapshot::new();
        paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
        let node = snapshot.to_node().expect("something was drawn");
        let renderer = window.native().unwrap().renderer().unwrap();
        let texture = renderer.render_texture(&node, None);
        texture
            .save_to_png(std::env::var("SNOTES_SHOT_OUT").unwrap())
            .unwrap();
        eprintln!("canvas {w}x{h} scale factor {}", canvas.scale_factor());
        let _ = std::fs::remove_dir_all(root);
    }
}
