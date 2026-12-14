//! Ink selection on the canvas: telling the window where the selection is,
//! and the actions on it (copy, cut, paste, duplicate, recolour, width,
//! delete). The engine does the work (`engine/selection.rs`); this part
//! moves bytes to and from the system clipboard and runs the follow-up a
//! normal stroke gets: rows grow, the page is saved.

use super::{Canvas, PenState};
use crate::engine::{Rgba, Update, STROKE_CONTENT_MIME};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib};

/// The selection's box in widget pixels: x, y, width, height.
pub type Bounds = (f64, f64, f64, f64);
pub type Handler = Box<dyn Fn(Option<Bounds>)>;

/// Bytes read from the clipboard at once.
const READ_CHUNK: usize = 64 * 1024;

impl Canvas {
    pub fn text_box(&self) {
        if !self.has_page() {
            self.status("Open a page before adding text");
            return;
        }
        if self.has_ink_selection() {
            self.with_selection_content(|canvas, bytes| {
                if let Some((content, size)) = crate::engine::InkEngine::selected_text(&bytes) {
                    canvas.text_dialog(Some(bytes), &content, size);
                } else {
                    canvas
                        .status("Select one text box to edit it, or press Escape to add a new one");
                }
            });
        } else {
            self.text_dialog(None, "", 22.);
        }
    }

    fn text_dialog(&self, selected: Option<Vec<u8>>, original: &str, size: f64) {
        use adw::prelude::*;
        let dialog = adw::AlertDialog::new(
            Some(if selected.is_some() {
                "Edit text box"
            } else {
                "Add text box"
            }),
            None,
        );
        let form = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let text = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(9)
            .bottom_margin(9)
            .left_margin(9)
            .right_margin(9)
            .build();
        text.buffer().set_text(original);
        let scrolled = gtk4::ScrolledWindow::builder()
            .min_content_height(110)
            .min_content_width(270)
            .child(&text)
            .build();
        scrolled.add_css_class("card");
        form.append(&scrolled);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.append(&gtk4::Label::new(Some("Font size")));
        let spin = gtk4::SpinButton::with_range(1., 512., 1.);
        spin.set_value(size);
        row.append(&spin);
        form.append(&row);
        dialog.set_extra_child(Some(&form));
        dialog.set_focus(Some(&text));
        dialog.add_responses(&[
            ("cancel", "Cancel"),
            ("ok", if selected.is_some() { "Save" } else { "Add" }),
        ]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let imp = self.imp();
        let (ox, oy, zoom) = imp.engine.borrow().view();
        let (x, y) = imp.last_pointer.get().unwrap_or((40., 55.));
        let at = ((ox + x) / zoom, (oy + y) / zoom);
        let generation = imp.generation.get();
        let canvas = self.clone();
        dialog.connect_response(Some("ok"), move |_, _| {
            if canvas.imp().generation.get() != generation {
                return;
            }
            let buffer = text.buffer();
            let content = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
            let content = content.trim();
            if content.is_empty() {
                return;
            }
            let size = spin.value();
            let update = if let Some(bytes) = &selected {
                canvas
                    .imp()
                    .engine
                    .borrow_mut()
                    .edit_text(bytes, content, size)
            } else {
                let colour = if canvas.is_dark() {
                    Rgba(1., 1., 1., 1.)
                } else {
                    Rgba(0., 0., 0., 1.)
                };
                canvas
                    .imp()
                    .engine
                    .borrow_mut()
                    .insert_text(content.into(), at, size, colour)
            };
            if update.modified {
                canvas.after_ink_action(update);
            } else {
                canvas.status("The selection changed. Select the box and try again.");
            }
        });
        dialog.present(Some(self));
    }

    /// Called with the selection's box (widget pixels) when it appears,
    /// moves or goes away, and with `None` while the pen is down (the
    /// selection is being dragged or something is being drawn).
    pub fn set_selection_handler(&self, handler: impl Fn(Option<Bounds>) + 'static) {
        *self.imp().selection_handler.borrow_mut() = Some(Box::new(handler));
    }

    /// Tell the handler about the selection, if it changed since the last time.
    pub(super) fn notify_selection(&self) {
        let imp = self.imp();
        let now = if imp.pen_state.get() == PenState::Down {
            None
        } else {
            let Ok(engine) = imp.engine.try_borrow() else {
                return;
            };
            engine
                .has_selection()
                .then(|| engine.selection_bounds_on_screen())
                .flatten()
        };
        if imp.selection_shown.get() == now {
            return;
        }
        imp.selection_shown.set(now);
        if let Some(handler) = imp.selection_handler.borrow().as_ref() {
            handler(now);
        }
    }

    /// Ink is selected.
    pub fn has_ink_selection(&self) -> bool {
        self.imp().engine.borrow().has_selection()
    }

    /// Ink or image: delete what is selected.
    pub fn delete_any_selection(&self) {
        if self.has_ink_selection() {
            self.delete_ink_selection();
        } else {
            self.delete_selected();
        }
    }

    /// Let the ink selection go, leaving the ink as it is.
    pub fn release_ink_selection(&self) {
        let update = self.imp().engine.borrow_mut().release_selection();
        self.apply(update);
    }

    pub fn delete_ink_selection(&self) {
        let update = self.imp().engine.borrow_mut().delete_selection();
        self.apply(update);
    }

    pub fn duplicate_ink_selection(&self) {
        let update = self.imp().engine.borrow_mut().duplicate_selection();
        self.after_ink_action(update);
    }

    /// Put the selection on the system clipboard; `cut` deletes it once the
    /// content has arrived.
    pub fn copy_ink_selection(&self, cut: bool) {
        let content = self.imp().engine.borrow().selection_content();
        let clipboard = self.clipboard();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let Some(bytes) = content.await else { return };
            let provider = gdk::ContentProvider::for_bytes(
                STROKE_CONTENT_MIME,
                &glib::Bytes::from_owned(bytes),
            );
            if clipboard.set_content(Some(&provider)).is_err() {
                return;
            }
            if let Some(obj) = obj.upgrade() {
                if cut {
                    obj.delete_ink_selection();
                    obj.status("Cut. Ctrl+V pastes it");
                } else {
                    obj.status("Copied. Ctrl+V pastes it");
                }
            }
        });
    }

    /// Give the selected ink this colour (translucent highlighter strokes
    /// stay translucent).
    pub fn recolour_ink_selection(&self, colour: Rgba) {
        self.with_selection_content(move |obj, bytes| {
            let update = obj
                .imp()
                .engine
                .borrow_mut()
                .recolour_selection_keeping_highlights(&bytes, colour);
            obj.after_ink_action(update);
        });
    }

    /// Scale the stroke width of the selected ink.
    pub fn scale_ink_selection_width(&self, factor: f64) {
        self.with_selection_content(move |obj, bytes| {
            let update = obj
                .imp()
                .engine
                .borrow_mut()
                .set_selection_width(&bytes, factor);
            obj.after_ink_action(update);
        });
    }

    /// Fetch the selection's content off the main loop, then run `then` with
    /// it. The engine is not borrowed while waiting.
    fn with_selection_content(&self, then: impl FnOnce(&Canvas, Vec<u8>) + 'static) {
        let content = self.imp().engine.borrow().selection_content();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let Some(bytes) = content.await else { return };
            if let Some(obj) = obj.upgrade() {
                then(&obj, bytes);
            }
        });
    }

    /// Paste from the system clipboard: ink if it holds stroke content (also
    /// from the Rnote app), else an image. `at_pointer` puts ink and image
    /// where the pen or cursor was last seen.
    pub fn paste(&self, at_pointer: bool) {
        let clipboard = self.clipboard();
        if !clipboard.formats().contain_mime_type(STROKE_CONTENT_MIME) {
            self.paste_image(at_pointer);
            return;
        }
        let at = at_pointer.then(|| self.imp().last_pointer.get()).flatten();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let result = read_clipboard_bytes(&clipboard).await;
            let Some(obj) = obj.upgrade() else { return };
            match result {
                Ok(bytes) => obj.paste_ink(&bytes, at),
                Err(e) => obj.status(&format!("Could not paste: {e}")),
            }
        });
    }

    /// Put stroke content on the page as the selection.
    pub(super) fn paste_ink(&self, bytes: &[u8], at: Option<(f64, f64)>) {
        let update = self.imp().engine.borrow_mut().paste_content(bytes, at);
        if update.modified {
            self.after_ink_action(update);
        } else {
            self.status("No supported strokes to paste. Use an image for rich content.");
        }
    }

    /// New or changed ink that is not a pen stroke (paste, duplicate, width,
    /// colour): the same follow-up as after a stroke. Rows grow when the ink
    /// reaches a row's growth band, using the bottom of the selection in the
    /// place of the pen's last point; the page is marked for saving by `apply`.
    fn after_ink_action(&self, update: Update) {
        self.apply(update);
        let bottom = {
            let engine = self.imp().engine.borrow();
            let (_, oy, zoom) = engine.view();
            engine
                .selection_bounds_on_screen()
                .map(|(_, y, _, h)| (y + h + oy) / zoom)
        };
        if let Some(y) = bottom {
            self.grow_rows_at(y);
        }
    }
}

/// Read the clipboard's stroke content to the end, without blocking.
async fn read_clipboard_bytes(clipboard: &gdk::Clipboard) -> Result<Vec<u8>, glib::Error> {
    let (stream, _) = clipboard
        .read_future(&[STROKE_CONTENT_MIME], glib::Priority::DEFAULT)
        .await?;
    let mut all = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(READ_CHUNK, glib::Priority::DEFAULT)
            .await?;
        if chunk.is_empty() {
            break;
        }
        all.extend_from_slice(&chunk);
    }
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    Ok(all)
}

/// Test helpers: drive the canvas with synthetic pen input, no devices.
#[cfg(test)]
impl Canvas {
    /// Move the pen along `points` (widget pixels) with `tool` and lift it,
    /// the way `handle_event` does for a stylus.
    pub(crate) fn test_drag(&self, tool: crate::engine::PenTool, points: &[(f64, f64)]) {
        use crate::engine::PenSample;
        let sample = |(x, y): (f64, f64)| PenSample {
            x,
            y,
            pressure: 0.5,
        };
        let now = std::time::Instant::now();
        let mut update = Update::default();
        {
            let mut engine = self.imp().engine.borrow_mut();
            update.merge(engine.pen_proximity(sample(points[0]), tool, now));
            for pair in points.windows(2) {
                for i in 0..=10 {
                    let f = f64::from(i) / 10.0;
                    let at = (
                        pair[0].0 + (pair[1].0 - pair[0].0) * f,
                        pair[0].1 + (pair[1].1 - pair[0].1) * f,
                    );
                    update.merge(engine.pen_down(sample(at), tool, now));
                }
            }
            let last = points[points.len() - 1];
            update.merge(engine.pen_proximity(sample(last), tool, now));
        }
        self.apply(update);
        self.after_stroke();
    }

    /// A pen stroke from `a` to `b`.
    pub(crate) fn test_line(&self, a: (f64, f64), b: (f64, f64)) {
        self.test_drag(crate::engine::PenTool::Pen, &[a, b]);
    }

    /// Lasso the box between two corners with the side button's selector.
    pub(crate) fn test_lasso(&self, min: (f64, f64), max: (f64, f64)) {
        self.test_drag(
            crate::engine::PenTool::Selector,
            &[min, (max.0, min.1), max, (min.0, max.1), min],
        );
    }

    /// The ink on the page.
    pub(crate) fn test_ink(&self) -> Vec<crate::engine::ink::InkStroke> {
        self.imp().engine.borrow().export_strokes().0
    }
}

/// Selection actions on real widgets, without input devices. Needs a display
/// such as broadway:
/// `SNOTES_NON_UNIQUE=1 GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 \
///  cargo test --features gui selection_actions -- --ignored`
#[cfg(test)]
mod tests {
    use super::*;
    use crate::free::FreeSession;
    use crate::library::Library;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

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

    fn widest(canvas: &Canvas) -> f64 {
        canvas
            .test_ink()
            .iter()
            .map(|s| s.width)
            .fold(0.0, f64::max)
    }

    #[test]
    #[ignore]
    fn selection_actions_work_on_a_page() {
        adw::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        let lib = Library::new(tmp.path().join("lib"));
        let nb = lib.create_notebook("NB").unwrap();
        let section = lib.create_section(&nb, "Sec").unwrap();
        let page = section.join("2026-11-11-ex");
        FreeSession::create(&page, Some("Ex".into())).unwrap();
        gtk4::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let parts = crate::window::assemble(lib);
        let canvas = parts.canvas.clone();
        let window = adw::Window::builder()
            .default_width(1000)
            .default_height(700)
            .content(&parts.content)
            .build();
        window.present();
        parts.sidebar.start(Some(page));
        spin(1500);

        let seen: Rc<RefCell<Option<Bounds>>> = Rc::new(RefCell::new(None));
        canvas.set_selection_handler({
            let seen = seen.clone();
            move |b| *seen.borrow_mut() = b
        });
        canvas.test_line((300.0, 200.0), (500.0, 200.0));
        canvas.test_line((300.0, 400.0), (500.0, 400.0));
        assert_eq!(canvas.test_ink().len(), 2);
        assert!(!canvas.has_ink_selection());

        canvas.test_lasso((250.0, 150.0), (550.0, 250.0));
        assert!(canvas.has_ink_selection());
        let bounds = seen.borrow().expect("the handler reported the selection");
        assert!(bounds.2 > 150.0 && bounds.1 < 260.0, "{bounds:?}");

        canvas.copy_ink_selection(false);
        spin(600);
        assert!(
            canvas
                .clipboard()
                .formats()
                .contain_mime_type(STROKE_CONTENT_MIME),
            "the clipboard offers {}",
            canvas.clipboard().formats().to_str()
        );

        canvas.paste(false);
        spin(600);
        assert_eq!(canvas.test_ink().len(), 3, "paste adds the strokes");
        assert!(canvas.has_ink_selection(), "pasted ink is selected");

        canvas.duplicate_ink_selection();
        assert_eq!(canvas.test_ink().len(), 4, "duplicate adds the strokes");
        assert!(canvas.has_ink_selection());

        let before = widest(&canvas);
        canvas.scale_ink_selection_width(1.25);
        spin(600);
        assert!(
            widest(&canvas) > before * 1.2,
            "thicker: {before} -> {}",
            widest(&canvas)
        );
        assert_eq!(canvas.test_ink().len(), 4);

        let red = Rgba(0.85, 0.1, 0.1, 1.0);
        canvas.recolour_ink_selection(red);
        spin(600);
        let reds = canvas
            .test_ink()
            .iter()
            .filter(|s| (s.colour[0] - red.0).abs() < 0.01 && (s.colour[1] - red.1).abs() < 0.01)
            .count();
        assert_eq!(reds, 1, "the selected stroke is red");

        canvas.delete_ink_selection();
        assert_eq!(canvas.test_ink().len(), 3, "delete removes the selection");
        assert!(!canvas.has_ink_selection());
        assert!(seen.borrow().is_none(), "the handler was told it is gone");

        canvas.undo();
        assert_eq!(canvas.test_ink().len(), 4, "undo brings it back");
    }
}
