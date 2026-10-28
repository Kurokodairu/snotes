//! Free pages (exercises) on the canvas: pasted images under the ink, a move
//! mode to place them, and export. Deck pages live in the parent module.

use super::{imp, Canvas, PenState};
use crate::engine::ink::InkStroke;
use crate::export::{export_free_pdf, FreeImage};
use crate::free::FreeSession;
use crate::store::Object;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, gsk};
use std::path::PathBuf;
use std::sync::Arc;

/// Where a pasted image lands, from the page's left edge.
const PASTE_X: f64 = 24.0;
/// Below the top of the view, so it is on screen when pasted.
const PASTE_Y: f64 = 24.0;

type ExportJob = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// An image to export: its object, its bytes if not saved yet, its file.
type ImageSource = (Object, Option<Arc<Vec<u8>>>, PathBuf);

impl Canvas {
    pub(super) fn open_free(&self, mut free: FreeSession) {
        // Flush the page that is being left.
        self.save_blocking();
        let strokes = match free.load_strokes() {
            Ok(s) => s,
            Err(e) => {
                self.status(&format!("Could not read ink: {e}"));
                return;
            }
        };
        let imp = self.imp();
        let update = {
            let mut engine = imp.engine.borrow_mut();
            let mut update = engine.import_strokes(&strokes, &[]);
            update.merge(engine.reset_view());
            update
        };
        imp.slides.borrow_mut().clear();
        imp.slide_requested.borrow_mut().clear();
        imp.image_textures.borrow_mut().clear();
        imp.generation.set(imp.generation.get() + 1);
        imp.active_row.set(None);
        imp.dirty.set(false);
        imp.drag.borrow_mut().take();
        *imp.session.borrow_mut() = None;
        *imp.free.borrow_mut() = Some(free);
        self.apply(update);
        self.status_saved();
        self.queue_draw();
    }

    /// Dragging moves pasted images instead of drawing.
    pub fn set_move_mode(&self, on: bool) {
        self.imp().move_mode.set(on);
        self.imp().drag.borrow_mut().take();
    }

    /// Paste the clipboard's image onto the open free page.
    pub fn paste_image(&self) {
        if self.imp().free.borrow().is_none() {
            self.status("Pasting images works on exercise pages (New exercise)");
            return;
        }
        let clipboard = self.clipboard();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let result = clipboard.read_texture_future().await;
            let Some(obj) = obj.upgrade() else { return };
            match result {
                Ok(Some(texture)) => obj.place_texture(&texture),
                Ok(None) => obj.status("There is no image on the clipboard"),
                Err(e) => obj.status(&format!("Could not paste: {e}")),
            }
        });
    }

    fn place_texture(&self, texture: &gdk::Texture) {
        let imp = self.imp();
        let png = texture.save_to_png_bytes();
        let (_, oy, zoom) = imp.engine.borrow().view();
        let (w, h) = (texture.width(), texture.height());
        let placed = {
            let mut free = imp.free.borrow_mut();
            let Some(free) = free.as_mut() else { return };
            free.add_image(
                &png,
                w.unsigned_abs(),
                h.unsigned_abs(),
                PASTE_X,
                oy / zoom + PASTE_Y,
            )
            .map(|id| {
                let asset = free
                    .objects()
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| o.asset.clone());
                (id, asset)
            })
        };
        match placed {
            Ok((_, Some(asset))) => {
                imp.image_textures
                    .borrow_mut()
                    .insert(asset, texture.clone());
                self.mark_dirty();
                self.queue_draw();
                self.status("Pasted. Use Move image to place it");
            }
            Ok((_, None)) => {}
            Err(e) => self.status(&format!("Could not paste: {e}")),
        }
    }

    /// One step of a drag in move mode, at widget position (wx, wy).
    pub(super) fn drag_image(&self, state: PenState, wx: f64, wy: f64) {
        let imp = self.imp();
        let (ox, oy, zoom) = imp.engine.borrow().view();
        let (px, py) = ((wx + ox) / zoom, (wy + oy) / zoom);
        if state != PenState::Down {
            if imp.drag.borrow_mut().take().is_some() {
                self.mark_dirty();
            }
            return;
        }
        let mut drag = imp.drag.borrow_mut();
        let mut free = imp.free.borrow_mut();
        let Some(free) = free.as_mut() else { return };
        match drag.as_mut() {
            None => {
                if let Some(id) = free.object_at(px, py).map(|o| o.id.clone()) {
                    free.raise(&id);
                    *drag = Some((id, px, py));
                    self.queue_draw();
                }
            }
            Some((id, last_x, last_y)) => {
                free.move_object(id, px - *last_x, py - *last_y);
                (*last_x, *last_y) = (px, py);
                self.queue_draw();
            }
        }
    }

    /// The export of the open free page, packaged for a worker thread.
    pub(super) fn free_export_job(
        &self,
        strokes: Vec<InkStroke>,
        dest: PathBuf,
    ) -> Option<ExportJob> {
        let free = self.imp().free.borrow();
        let free = free.as_ref()?;
        let sources: Vec<ImageSource> = free
            .objects()
            .iter()
            .map(|o| (o.clone(), free.pending_asset(o), free.asset_path(o)))
            .collect();
        Some(Box::new(move || {
            let images = sources
                .into_iter()
                .map(|(object, pending, path)| {
                    let png = match pending {
                        Some(bytes) => bytes.as_ref().clone(),
                        None => std::fs::read(&path)
                            .map_err(|e| format!("cannot read {}: {e}", path.display()))?,
                    };
                    Ok(FreeImage { object, png })
                })
                .collect::<Result<Vec<_>, String>>()?;
            export_free_pdf(&images, &strokes, &dest)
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
        snapshot.append_color(
            &gdk::RGBA::new(0.90, 0.90, 0.92, 1.0),
            &rect(0.0, 0.0, w, h),
        );
        snapshot.append_color(&gdk::RGBA::WHITE, &rect(-ox, -oy, w + ox, h + oy));

        let free = self.free.borrow();
        let Some(free) = free.as_ref() else { return };
        if free.objects().is_empty() {
            let hint = self
                .obj()
                .create_pango_layout(Some("Paste an image (Ctrl+V), then write next to it."));
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (-ox + 40.0) as f32,
                (-oy + 40.0) as f32,
            ));
            snapshot.append_layout(&hint, &gdk::RGBA::new(0.4, 0.4, 0.45, 1.0));
            snapshot.restore();
        }
        snapshot.save();
        snapshot.translate(&graphene::Point::new(-ox as f32, -oy as f32));
        snapshot.scale(zoom as f32, zoom as f32);
        let edge = gdk::RGBA::new(0.45, 0.45, 0.55, 0.7);
        for o in free.objects() {
            let bounds = rect(o.x, o.y, o.w, o.h);
            snapshot.append_texture(&self.texture_for(free, o), &bounds);
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(bounds, 0.0),
                &[1.0; 4],
                &[edge; 4],
            );
        }
        snapshot.restore();
    }

    /// The decoded image of an object, from memory or from the page folder.
    fn texture_for(&self, free: &FreeSession, object: &Object) -> gdk::Texture {
        if let Some(texture) = self.image_textures.borrow().get(&object.asset) {
            return texture.clone();
        }
        let loaded = match free.pending_asset(object) {
            Some(bytes) => gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice())),
            None => gdk::Texture::from_filename(free.asset_path(object)),
        };
        let texture = loaded.unwrap_or_else(|e| {
            eprintln!("cannot read image {}: {e}", object.asset);
            // A grey stand-in, so a broken file is not retried every frame.
            let grey = glib::Bytes::from_owned(vec![200u8, 200, 205, 255]);
            gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &grey, 4).upcast()
        });
        self.image_textures
            .borrow_mut()
            .insert(object.asset.clone(), texture.clone());
        texture
    }
}
