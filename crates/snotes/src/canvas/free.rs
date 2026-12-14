//! Free pages (exercises) on the canvas: pasted images under the ink, a move
//! mode to place them, and export. Deck pages live in the parent module.

use super::{imp, Canvas, PenState};
use crate::engine::ink::InkStroke;
use crate::export::{export_free_pdf, FreeImage, FreeSource};
use crate::free::FreeSession;
use crate::store::{Object, ObjectKind};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, gio, glib, graphene, gsk};
use std::path::PathBuf;
use std::time::Instant;

/// Where a pasted image lands, from the page's left edge.
const PASTE_X: f64 = 24.0;
/// Below the top of the view, so it is on screen when pasted.
const PASTE_Y: f64 = 24.0;

type ExportJob = Box<dyn FnOnce() -> Result<(), String> + Send>;

impl Canvas {
    pub(super) fn open_free(&self, free: FreeSession, strokes: Vec<InkStroke>) {
        let imp = self.imp();
        let update = {
            let mut engine = imp.engine.borrow_mut();
            let mut update = engine.import_strokes(&strokes, &[0.0]);
            update.merge(self.fit_update(&mut engine, super::FIT_FREE_W));
            update
        };
        imp.slides.borrow_mut().clear();
        imp.slide_requested.borrow_mut().clear();
        imp.image_textures.borrow_mut().clear();
        imp.image_requested.borrow_mut().clear();
        imp.generation.set(imp.generation.get() + 1);
        imp.active_row.set(None);
        imp.dirty.set(false);
        imp.drag.borrow_mut().take();
        imp.selected.borrow_mut().take();
        *imp.session.borrow_mut() = None;
        *imp.free.borrow_mut() = Some(free);
        self.apply(update);
        self.status_saved();
        self.queue_draw();
        self.page_opened();
    }

    /// With the Image tool, a click selects the image under the pen and a drag
    /// moves it; with any drawing tool the pen writes as usual.
    pub fn set_move_mode(&self, on: bool) {
        self.imp().move_mode.set(on);
        self.imp().drag.borrow_mut().take();
    }

    /// Called when the canvas wants the toolbar to show the Image tool.
    pub fn set_image_tool_handler(&self, handler: impl Fn(bool) + 'static) {
        *self.imp().image_tool.borrow_mut() = Some(Box::new(handler));
    }

    /// Paste the clipboard's image onto the open free page: at the pen or
    /// cursor if `at_pointer` and it was seen on the page, else at the top of
    /// the view.
    pub fn paste_image(&self, at_pointer: bool) {
        if self.imp().free.borrow().is_none() {
            self.status("Pasting images works on exercise pages (New exercise)");
            return;
        }
        let at = at_pointer
            .then(|| self.imp().last_pointer.get())
            .flatten()
            .map(|(wx, wy)| self.to_page(wx, wy));
        let generation = self.imp().generation.get();
        let clipboard = self.clipboard();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let result = clipboard.read_texture_future().await;
            let Some(obj) = obj.upgrade() else { return };
            if obj.imp().generation.get() != generation {
                return;
            }
            match result {
                Ok(Some(texture)) => obj.place_texture(&texture, at),
                Ok(None) => obj.status("There is no image on the clipboard"),
                Err(e) => obj.status(&format!("Could not paste: {e}")),
            }
        });
    }

    /// Widget position to page position under the current view.
    fn to_page(&self, wx: f64, wy: f64) -> (f64, f64) {
        let (ox, oy, zoom) = self.imp().engine.borrow().view();
        ((wx + ox) / zoom, (wy + oy) / zoom)
    }

    fn place_texture(&self, texture: &gdk::Texture, at: Option<(f64, f64)>) {
        let imp = self.imp();
        let png = texture.save_to_png_bytes();
        let (_, oy, zoom) = imp.engine.borrow().view();
        let (x, y) = at.unwrap_or((PASTE_X, oy / zoom + PASTE_Y));
        let (w, h) = (texture.width(), texture.height());
        let placed = {
            let mut free = imp.free.borrow_mut();
            let Some(free) = free.as_mut() else { return };
            free.add_image(&png, w.unsigned_abs(), h.unsigned_abs(), x, y)
        };
        match placed {
            Ok(id) => {
                imp.image_textures
                    .borrow_mut()
                    .insert(id.clone(), texture.clone());
                imp.image_requested.borrow_mut().insert(id.clone(), 1.);
                *imp.selected.borrow_mut() = Some(id);
                self.commit_images();
                // Show the Image tool, so the next drag moves what was pasted.
                if let Some(handler) = imp.image_tool.borrow().as_ref() {
                    handler(true);
                }
                self.status("Pasted. Drag to move it, Delete removes it");
            }
            Err(e) => self.status(&format!("Could not paste: {e}")),
        }
    }

    /// The images changed (paste, move, delete): make it one undo step.
    fn commit_images(&self) {
        let imp = self.imp();
        if let Some(free) = imp.free.borrow_mut().as_mut() {
            free.commit();
        }
        let update = imp.engine.borrow_mut().bump_marker(Instant::now());
        self.apply(update);
        self.queue_draw();
    }

    /// Remove the selected image (Delete key).
    pub fn delete_selected(&self) {
        let imp = self.imp();
        let Some(id) = imp.selected.borrow_mut().take() else {
            return;
        };
        let removed = imp
            .free
            .borrow_mut()
            .as_mut()
            .is_some_and(|free| free.remove(&id));
        if removed {
            self.commit_images();
            self.status("Image removed. Undo brings it back");
        }
    }

    /// After an engine undo or redo on a free page: show the images of the
    /// version the marker points to.
    pub(super) fn follow_marker(&self) {
        let imp = self.imp();
        let Some(y) = imp.engine.borrow().boundary_ys().first().copied() else {
            return;
        };
        let mut free = imp.free.borrow_mut();
        let Some(free) = free.as_mut() else { return };
        if free.follow_marker(y) {
            let mut selected = imp.selected.borrow_mut();
            if selected
                .as_ref()
                .is_some_and(|id| !free.objects().iter().any(|o| o.id == *id))
            {
                *selected = None;
            }
            self.queue_draw();
        }
    }

    /// One step of a pen or mouse press in Image mode at widget (wx, wy): a
    /// press selects the image under it (or clears the selection) and
    /// dragging moves the selected image.
    pub(super) fn drag_image(&self, state: PenState, wx: f64, wy: f64) {
        let imp = self.imp();
        let (px, py) = self.to_page(wx, wy);
        if state != PenState::Down {
            let finished = imp.drag.borrow_mut().take();
            if let Some((_, _, _, true)) = finished {
                self.commit_images();
            }
            return;
        }
        let mut drag = imp.drag.borrow_mut();
        let mut free = imp.free.borrow_mut();
        let Some(free) = free.as_mut() else { return };
        match drag.as_mut() {
            None => {
                let hit = free.object_at(px, py).map(|o| o.id.clone());
                *imp.selected.borrow_mut() = hit.clone();
                if let Some(id) = hit {
                    free.raise(&id);
                    *drag = Some((id, px, py, false));
                }
                self.queue_draw();
            }
            Some((id, last_x, last_y, moved)) => {
                let (dx, dy) = (px - *last_x, py - *last_y);
                if dx != 0.0 || dy != 0.0 {
                    free.move_object(id, dx, dy);
                    *moved = true;
                    (*last_x, *last_y) = (px, py);
                    self.queue_draw();
                }
            }
        }
    }

    /// The export of the open free page, packaged for a worker thread.
    pub(super) fn free_export_job(
        &self,
        strokes: Vec<InkStroke>,
        dest: PathBuf,
        paper: crate::export::Paper,
    ) -> Option<ExportJob> {
        let free = self.imp().free.borrow();
        let free = free.as_ref()?;
        let images: Vec<FreeImage> = free
            .objects()
            .iter()
            .map(|o| {
                let source = if let Some(deck) = free.pdf_for(o) {
                    FreeSource::Pdf(deck)
                } else if let Some(png) = free.pending_asset(o) {
                    FreeSource::Png(png)
                } else {
                    FreeSource::File(free.asset_path(o))
                };
                FreeImage {
                    object: o.clone(),
                    source,
                }
            })
            .collect();
        Some(Box::new(move || {
            export_free_pdf(&images, &strokes, &dest, paper)
        }))
    }
}

impl imp::Canvas {
    /// A free page: a white sheet from the left edge, its images under the ink.
    pub(super) fn draw_free(&self, snapshot: &gtk4::Snapshot, w: f64, h: f64) {
        let (ox, oy, zoom) = self.engine.borrow().view();
        let rect = |x: f64, y: f64, w: f64, h: f64| {
            graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
        };
        let look = super::PaperLook::new(self.dark.get());
        snapshot.append_color(&look.surround, &rect(0.0, 0.0, w, h));
        snapshot.append_color(&look.paper, &rect(-ox, -oy, w + ox, h + oy));
        self.draw_squares(snapshot, &look, (w, h), (ox, oy, zoom), h + oy);

        let free = self.free.borrow();
        let Some(free) = free.as_ref() else { return };
        // The hint goes with the first image or the first stroke.
        if free.objects().is_empty() && !self.engine.borrow().has_ink() {
            let hint = self
                .obj()
                .create_pango_layout(Some("Paste an image (Ctrl+V), then write next to it."));
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (-ox + 40.0) as f32,
                (-oy + 40.0) as f32,
            ));
            snapshot.append_layout(&hint, &look.hint);
            snapshot.restore();
        }
        snapshot.save();
        snapshot.translate(&graphene::Point::new(-ox as f32, -oy as f32));
        snapshot.scale(zoom as f32, zoom as f32);
        let edge = look.edge;
        let scale = super::slide_scale(zoom * f64::from(self.obj().scale_factor()));
        let mut nearby = std::collections::HashSet::new();
        for o in free.objects() {
            // Retain a little overscan while scrolling. Only visible objects
            // compete with input and in-progress renders for worker slots.
            let x = o.x * zoom - ox;
            let y = o.y * zoom - oy;
            let right = x + o.w * zoom;
            let bottom = y + o.h * zoom;
            if x > w + 128. || y > h + 128. || right < -128. || bottom < -128. {
                continue;
            }
            nearby.insert(o.id.as_str());
            if x > w || y > h || right < 0. || bottom < 0. {
                continue;
            }
            let bounds = rect(o.x, o.y, o.w, o.h);
            match self.image_textures.borrow().get(&o.id) {
                Some(texture) => snapshot.append_texture(texture, &bounds),
                None => snapshot.append_color(&look.placeholder, &bounds),
            }
            self.request_object(free, o, scale);
            let selected = self.selected.borrow().as_ref() == Some(&o.id);
            let colour = if selected {
                gdk::RGBA::new(0.6, 0.78, 1., 1.)
            } else {
                edge
            };
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(bounds, 0.0),
                &[if selected { 2.5 / zoom as f32 } else { 1. }; 4],
                &[colour; 4],
            );
        }
        self.image_textures
            .borrow_mut()
            .retain(|id, _| nearby.contains(id.as_str()));
        self.image_requested
            .borrow_mut()
            .retain(|id, _| nearby.contains(id.as_str()));
        snapshot.restore();
    }

    /// File reads, PNG decode and PDF rendering all run off the GTK thread.
    fn request_object(&self, free: &FreeSession, object: &Object, scale: f64) {
        let pdf = object.kind == ObjectKind::PdfPage;
        let scale = if pdf { scale } else { 1. };
        if self.renders.get() >= 2
            || self
                .image_requested
                .borrow()
                .get(&object.id)
                .is_some_and(|s| *s >= scale)
        {
            return;
        }
        let id = object.id.clone();
        self.image_requested.borrow_mut().insert(id.clone(), scale);
        self.renders.set(self.renders.get() + 1);
        let generation = self.generation.get();
        let obj = self.obj().downgrade();
        let path = free.asset_path(object);
        let pending = free.pending_asset(object);
        let deck = free.pdf_for(object);
        let slide = object.slide.unwrap_or(1);
        let width = object.w;
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || -> Result<gdk::Texture, String> {
                if let Some(deck) = deck {
                    let bitmap = deck.render(slide as usize - 1, width, scale)?;
                    let bytes = glib::Bytes::from_owned(bitmap.rgba_premultiplied);
                    return Ok(gdk::MemoryTexture::new(
                        bitmap.pixel_width as i32,
                        bitmap.pixel_height as i32,
                        gdk::MemoryFormat::R8g8b8a8Premultiplied,
                        &bytes,
                        bitmap.pixel_width as usize * 4,
                    )
                    .upcast());
                }
                match pending {
                    Some(bytes) => gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice())),
                    None => gdk::Texture::from_filename(path),
                }
                .map_err(|e| e.to_string())
            })
            .await;
            let Some(obj) = obj.upgrade() else {
                return;
            };
            let imp = obj.imp();
            imp.renders.set(imp.renders.get() - 1);
            obj.queue_draw();
            if imp.generation.get() != generation
                || imp.image_requested.borrow().get(&id) != Some(&scale)
            {
                return;
            }
            match result {
                Ok(Ok(texture)) => {
                    imp.image_textures.borrow_mut().insert(id, texture);
                }
                Ok(Err(e)) => obj.status(&format!("Cannot read image: {e}")),
                Err(_) => obj.status("Cannot read image"),
            }
        });
    }
}
