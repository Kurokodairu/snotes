//! An open free page (exercises): pasted images placed anywhere, ink in page
//! coordinates, nothing left of x = 0. No GTK; the canvas feeds it strokes and
//! runs the save plans on a worker.

use crate::engine::ink::{InkStroke, InkTool, MARKER_STEP};
use crate::engine::pdf::Deck;
use crate::layout::{DEFAULT_SLIDE_W, ROW_PAD, SLIDE_X};
use crate::store::{
    InkFile, Object, ObjectKind, PageBody, PageDir, PageFile, Stroke, StrokeTool, SCHEMA,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Pasted images are scaled down to at most this width (like a slide).
const MAX_IMAGE_W: f64 = DEFAULT_SLIDE_W;

pub struct FreeSession {
    dir: PageDir,
    /// Kept so every save writes the page's title back.
    title: Option<String>,
    objects: Vec<Object>,
    /// Parsed once per PDF, shared by all of its movable slides.
    pdfs: HashMap<String, Arc<Deck>>,
    saved_objects: Vec<Object>,
    saved_ink: Option<Arc<InkFile>>,
    /// Asset files not on disk yet: path inside the page folder, bytes.
    pending_assets: Vec<(String, Arc<Vec<u8>>)>,
    next_id: u32,
    /// Every version of the image list, by number. The engine's marker anchor
    /// sits at `number * MARKER_STEP`, so its undo and redo say which one is
    /// current (see `follow_marker`).
    versions: HashMap<u32, Vec<Object>>,
    version: u32,
}

/// Everything a save has to write, detached so it can run on a worker.
#[derive(Debug, Clone)]
pub struct FreeSavePlan {
    dir: PageDir,
    assets: Vec<(String, Arc<Vec<u8>>)>,
    page: Option<PageFile>,
    ink: Option<InkFile>,
    previous: Option<Arc<InkFile>>,
    previous_objects: Vec<Object>,
}

impl FreeSavePlan {
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty() && self.page.is_none() && self.ink.is_none()
    }

    /// Assets first, then ink, `page.json` last: a crash in between leaves a
    /// page that still opens.
    pub fn run(&self) -> Result<(), String> {
        if !self.dir.path().join("page.json").is_file() {
            return Err("Page was moved or deleted".into());
        }
        for (rel, bytes) in &self.assets {
            self.dir.save_asset(rel, bytes).map_err(|e| e.to_string())?;
        }
        if let Some(ink) = &self.ink {
            self.dir
                .checked_ink(None, self.previous.as_deref(), ink)
                .map_err(|e| e.to_string())?;
        }
        if let Some(page) = &self.page {
            self.dir
                .checked_page(
                    &PageBody::Free {
                        objects: self.previous_objects.clone(),
                    },
                    page,
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl FreeSession {
    /// Create an empty free page in `page_dir`, with `title` as its name.
    pub fn create(page_dir: &Path, title: Option<String>) -> Result<Self, String> {
        std::fs::create_dir_all(page_dir).map_err(|e| e.to_string())?;
        PageDir::new(page_dir)
            .save_page(&PageFile::new_free().with_title(title))
            .map_err(|e| e.to_string())?;
        Self::open(page_dir)
    }

    pub fn open(page_dir: &Path) -> Result<Self, String> {
        let dir = PageDir::new(page_dir);
        let page = dir.load_page().map_err(|e| e.to_string())?;
        let PageBody::Free { objects } = page.body else {
            return Err("this is not a free page".into());
        };
        let mut pdfs = HashMap::new();
        for object in &objects {
            if object.kind == ObjectKind::PdfPage && !pdfs.contains_key(&object.asset) {
                let bytes = std::fs::read(page_dir.join(&object.asset))
                    .map_err(|e| format!("cannot read {}: {e}", object.asset))?;
                pdfs.insert(
                    object.asset.clone(),
                    Arc::new(Deck::parse(Arc::new(bytes))?),
                );
            }
        }
        Ok(Self::from_objects(dir, page.title, objects, pdfs))
    }

    /// Movable PDF pages share one asset. Rendering is deferred until a slide
    /// enters the viewport or an export reaches it.
    pub fn import_pdf(
        pdf_path: &Path,
        page_dir: &Path,
        title: Option<String>,
    ) -> Result<Self, String> {
        let bytes = Arc::new(std::fs::read(pdf_path).map_err(|e| format!("cannot read PDF: {e}"))?);
        let deck = Arc::new(Deck::parse(bytes.clone())?);
        let asset = format!("assets/{}.pdf", sha256_hex(&bytes));
        let mut objects = Vec::new();
        let mut y = ROW_PAD;
        for (i, aspect) in deck.aspects().into_iter().enumerate() {
            if !aspect.is_finite() || aspect <= 0. {
                return Err(format!("invalid size for slide {}", i + 1));
            }
            let n = u32::try_from(i + 1).map_err(|_| "too many slides")?;
            let h = DEFAULT_SLIDE_W / aspect;
            objects.push(Object {
                id: format!("o{n}"),
                kind: ObjectKind::PdfPage,
                asset: asset.clone(),
                slide: Some(n),
                x: SLIDE_X,
                y,
                w: DEFAULT_SLIDE_W,
                h,
            });
            y += h + ROW_PAD;
        }
        let dir = PageDir::new(page_dir);
        let page = PageFile {
            schema: SCHEMA,
            title,
            body: PageBody::Free { objects },
        };
        page.validate().map_err(|e| e.to_string())?;
        if page_dir.join("page.json").exists() {
            return Err("That page already exists".into());
        }
        dir.save_asset(&asset, &bytes).map_err(|e| e.to_string())?;
        dir.save_page(&page).map_err(|e| e.to_string())?;
        let PageBody::Free { objects } = page.body else {
            unreachable!()
        };
        Ok(Self::from_objects(
            dir,
            page.title,
            objects,
            HashMap::from([(asset, deck)]),
        ))
    }

    fn from_objects(
        dir: PageDir,
        title: Option<String>,
        objects: Vec<Object>,
        pdfs: HashMap<String, Arc<Deck>>,
    ) -> Self {
        let next_id = objects
            .iter()
            .filter_map(|o| o.id.strip_prefix('o')?.parse::<u32>().ok())
            .max()
            .map_or(1, |n| n + 1);
        Self {
            dir,
            title,
            pdfs,
            saved_objects: objects.clone(),
            versions: HashMap::from([(0, objects.clone())]),
            version: 0,
            objects,
            saved_ink: None,
            pending_assets: Vec::new(),
            next_id,
        }
    }

    pub fn pdf_for(&self, object: &Object) -> Option<Arc<Deck>> {
        self.pdfs.get(&object.asset).cloned()
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The page was renamed on disk; later saves must keep the new title.
    // Called from the sidebar once it exists.
    #[allow(dead_code)]
    pub fn set_title(&mut self, title: Option<String>) {
        self.title = title;
    }

    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    /// Where an object's image lives, or its bytes if it is not saved yet.
    pub fn asset_path(&self, object: &Object) -> PathBuf {
        self.dir.path().join(&object.asset)
    }

    pub fn pending_asset(&self, object: &Object) -> Option<Arc<Vec<u8>>> {
        self.pending_assets
            .iter()
            .find(|(rel, _)| *rel == object.asset)
            .map(|(_, bytes)| Arc::clone(bytes))
    }

    pub fn load_strokes(&mut self) -> Result<Vec<InkStroke>, String> {
        let file = self.dir.load_free_ink().map_err(|e| e.to_string())?;
        let strokes = file.strokes.iter().map(from_store).collect();
        self.saved_ink = Some(Arc::new(file));
        Ok(strokes)
    }

    /// Place a PNG of `px_w` x `px_h` pixels with its top-left at (x, y),
    /// scaled down to at most a slide's width. The same image pasted twice is
    /// stored once. Returns the new object's id.
    pub fn add_image(
        &mut self,
        png: &[u8],
        px_w: u32,
        px_h: u32,
        x: f64,
        y: f64,
    ) -> Result<String, String> {
        if px_w == 0 || px_h == 0 {
            return Err("the image has no size".into());
        }
        let w = f64::from(px_w).min(MAX_IMAGE_W);
        let h = w * f64::from(px_h) / f64::from(px_w);
        let asset = format!("assets/{}.png", &sha256_hex(png)[..16]);
        let on_disk = self.dir.path().join(&asset).exists();
        let known = self.pending_assets.iter().any(|(rel, _)| *rel == asset)
            || self.objects.iter().any(|o| o.asset == asset);
        if !on_disk && !known {
            self.pending_assets
                .push((asset.clone(), Arc::new(png.to_vec())));
        }
        let id = format!("o{}", self.next_id);
        self.next_id += 1;
        self.objects.push(Object {
            id: id.clone(),
            kind: ObjectKind::Image,
            slide: None,
            asset,
            x: x.max(0.0),
            y: y.max(0.0),
            w,
            h,
        });
        Ok(id)
    }

    /// The topmost object under page point (x, y).
    pub fn object_at(&self, x: f64, y: f64) -> Option<&Object> {
        self.objects
            .iter()
            .rev()
            .find(|o| x >= o.x && x <= o.x + o.w && y >= o.y && y <= o.y + o.h)
    }

    /// Move an object; it cannot cross the left edge.
    pub fn move_object(&mut self, id: &str, dx: f64, dy: f64) {
        if let Some(o) = self.objects.iter_mut().find(|o| o.id == id) {
            o.x = (o.x + dx).max(0.0);
            o.y = (o.y + dy).max(0.0);
        }
    }

    /// Take an object off the page.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.objects.len();
        self.objects.retain(|o| o.id != id);
        self.objects.len() != before
    }

    /// Call after a change to the images (paste, move, delete) that should be
    /// one undo step; the caller then advances the engine's marker.
    pub fn commit(&mut self) {
        self.version += 1;
        self.versions.insert(self.version, self.objects.clone());
    }

    /// After an engine undo or redo: take the images of the version the marker
    /// (at page y `marker_y`) points to. Returns whether they changed.
    pub fn follow_marker(&mut self, marker_y: f64) -> bool {
        let number = (marker_y / MARKER_STEP).round().max(0.0) as u32;
        if number == self.version {
            return false;
        }
        let Some(objects) = self.versions.get(&number) else {
            return false;
        };
        self.objects = objects.clone();
        self.version = number;
        true
    }

    /// Bring an object to the top of the draw order.
    pub fn raise(&mut self, id: &str) {
        if let Some(i) = self.objects.iter().position(|o| o.id == id) {
            let o = self.objects.remove(i);
            self.objects.push(o);
        }
    }

    pub fn plan_save(&self, strokes: &[InkStroke]) -> FreeSavePlan {
        let file = InkFile {
            schema: SCHEMA,
            strokes: strokes.iter().map(to_store).collect(),
        };
        let unchanged = match &self.saved_ink {
            Some(saved) => **saved == file,
            None => file.strokes.is_empty(),
        };
        let page = (self.objects != self.saved_objects).then(|| PageFile {
            schema: SCHEMA,
            title: self.title.clone(),
            body: PageBody::Free {
                objects: self.objects.clone(),
            },
        });
        FreeSavePlan {
            dir: self.dir.clone(),
            assets: self.pending_assets.clone(),
            page,
            previous: self.saved_ink.clone(),
            previous_objects: if self.objects != self.saved_objects {
                self.saved_objects.clone()
            } else {
                Vec::new()
            },
            ink: (!unchanged).then_some(file),
        }
    }

    /// Record that `plan` reached the disk.
    pub fn mark_saved(&mut self, plan: &FreeSavePlan) {
        self.pending_assets
            .retain(|(rel, _)| !plan.assets.iter().any(|(done, _)| done == rel));
        if let Some(PageFile {
            body: PageBody::Free { objects },
            ..
        }) = &plan.page
        {
            self.saved_objects = objects.clone();
        }
        if let Some(ink) = &plan.ink {
            self.saved_ink = Some(Arc::new(ink.clone()));
        }
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn to_store(s: &InkStroke) -> Stroke {
    Stroke {
        text: s.text.clone(),
        tool: match s.tool {
            InkTool::Pen => StrokeTool::Pen,
            InkTool::Highlighter => StrokeTool::Highlighter,
        },
        colour: s.colour,
        width: round3(s.width),
        points: s
            .points
            .iter()
            .enumerate()
            .map(|(i, p)| {
                [
                    round3(p[0]),
                    round3(p[1]),
                    round3(p[2]),
                    s.times.get(i).copied().unwrap_or(0.),
                ]
            })
            .collect(),
    }
}

fn from_store(s: &Stroke) -> InkStroke {
    InkStroke {
        text: s.text.clone(),
        times: if s.points.iter().any(|p| p[3] != 0.) {
            s.points.iter().map(|p| p[3]).collect()
        } else {
            Vec::new()
        },
        tool: match s.tool {
            StrokeTool::Pen => InkTool::Pen,
            StrokeTool::Highlighter => InkTool::Highlighter,
        },
        colour: s.colour,
        width: s.width,
        points: s.points.iter().map(|p| [p[0], p[1], p[2]]).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PNG: &[u8] = b"\x89PNG fake image one";
    const PNG2: &[u8] = b"\x89PNG fake image two";

    fn page() -> (tempfile::TempDir, FreeSession) {
        let tmp = tempfile::tempdir().unwrap();
        let session = FreeSession::create(&tmp.path().join("exercise-1"), None).unwrap();
        (tmp, session)
    }

    fn save(s: &mut FreeSession, strokes: &[InkStroke]) -> FreeSavePlan {
        let plan = s.plan_save(strokes);
        plan.run().unwrap();
        s.mark_saved(&plan);
        plan
    }

    #[test]
    fn point_time_survives_a_free_page_save() {
        let (_tmp, mut session) = page();
        let mut s = stroke(4., 20.);
        s.times = (0..s.points.len()).map(|i| i as f64 * 12.).collect();
        save(&mut session, std::slice::from_ref(&s));
        assert_eq!(session.load_strokes().unwrap()[0].times, s.times);
    }

    fn stroke(x: f64, y: f64) -> InkStroke {
        InkStroke {
            text: None,
            times: Vec::new(),
            tool: InkTool::Pen,
            colour: [0.0, 0.0, 0.0, 1.0],
            width: 2.0,
            points: vec![[x, y, 0.5], [x + 10.0, y + 4.0, 0.7]],
        }
    }

    #[test]
    fn the_title_survives_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("ex");
        let mut s = FreeSession::create(&dir, Some("Exercise 3".into())).unwrap();
        s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        save(&mut s, &[]);
        let title = PageDir::new(&dir).load_page().unwrap().title;
        assert_eq!(title.as_deref(), Some("Exercise 3"));
    }

    #[test]
    fn a_new_free_page_is_empty_and_reopens() {
        let (tmp, session) = page();
        assert!(session.objects().is_empty());
        assert!(FreeSession::open(&tmp.path().join("exercise-1")).is_ok());
    }

    #[test]
    fn a_deck_page_is_not_a_free_page() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("p");
        let page = PageFile::new_deck(crate::store::DeckRef {
            mode: Default::default(),
            file: "slides.pdf".into(),
            sha256: "x".into(),
            pages: 1,
            slide_width: 520.0,
        });
        PageDir::new(&dir).save_page(&page).unwrap();
        assert!(FreeSession::open(&dir).is_err());
    }

    #[test]
    fn pasted_image_is_scaled_to_slide_width_keeping_its_aspect() {
        let (_tmp, mut s) = page();
        s.add_image(PNG, 1040, 520, 30.0, 40.0).unwrap();
        let o = &s.objects()[0];
        assert_eq!((o.x, o.y), (30.0, 40.0));
        assert_eq!(o.w, DEFAULT_SLIDE_W);
        assert_eq!(o.h, DEFAULT_SLIDE_W / 2.0);
        // A small image keeps its size.
        s.add_image(PNG2, 200, 100, 0.0, 0.0).unwrap();
        assert_eq!((s.objects()[1].w, s.objects()[1].h), (200.0, 100.0));
    }

    #[test]
    fn images_cannot_be_placed_or_moved_left_of_the_edge() {
        let (_tmp, mut s) = page();
        let id = s.add_image(PNG, 300, 200, -50.0, 10.0).unwrap();
        assert_eq!(s.objects()[0].x, 0.0);
        s.move_object(&id, 80.0, 5.0);
        s.move_object(&id, -500.0, 0.0);
        assert_eq!((s.objects()[0].x, s.objects()[0].y), (0.0, 15.0));
    }

    #[test]
    fn ids_are_unique_and_continue_after_reopen() {
        let (tmp, mut s) = page();
        let a = s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        let b = s.add_image(PNG2, 100, 100, 0.0, 0.0).unwrap();
        assert_ne!(a, b);
        save(&mut s, &[]);
        let mut again = FreeSession::open(&tmp.path().join("exercise-1")).unwrap();
        let c = again.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        assert!(c != a && c != b);
    }

    #[test]
    fn save_writes_assets_ink_and_layout_and_reopen_restores_them() {
        let (tmp, mut s) = page();
        s.add_image(PNG, 300, 200, 20.0, 40.0).unwrap();
        let plan = save(&mut s, &[stroke(600.0, 100.0)]);
        assert!(!plan.is_empty());

        let dir = tmp.path().join("exercise-1");
        let asset = s.asset_path(&s.objects()[0]);
        assert_eq!(fs::read(&asset).unwrap(), PNG);
        assert!(asset.starts_with(dir.join("assets")));

        let mut again = FreeSession::open(&dir).unwrap();
        assert_eq!(again.objects(), s.objects());
        let strokes = again.load_strokes().unwrap();
        assert_eq!(strokes, vec![stroke(600.0, 100.0)]);
    }

    #[test]
    fn the_same_image_pasted_twice_is_stored_once() {
        let (tmp, mut s) = page();
        s.add_image(PNG, 300, 200, 0.0, 0.0).unwrap();
        s.add_image(PNG, 300, 200, 50.0, 300.0).unwrap();
        save(&mut s, &[]);
        let files = fs::read_dir(tmp.path().join("exercise-1/assets"))
            .unwrap()
            .count();
        assert_eq!(files, 1);
        assert_eq!(s.objects().len(), 2);
        assert_eq!(s.objects()[0].asset, s.objects()[1].asset);
        // And again after a save: still no second copy.
        s.add_image(PNG, 300, 200, 90.0, 600.0).unwrap();
        assert!(s.plan_save(&[]).assets.is_empty());
    }

    #[test]
    fn saving_twice_without_changes_writes_nothing() {
        let (_tmp, mut s) = page();
        s.add_image(PNG, 300, 200, 0.0, 0.0).unwrap();
        save(&mut s, &[stroke(10.0, 10.0)]);
        assert!(s.plan_save(&[stroke(10.0, 10.0)]).is_empty());
    }

    #[test]
    fn moving_an_image_rewrites_page_json_only() {
        let (_tmp, mut s) = page();
        let id = s.add_image(PNG, 300, 200, 0.0, 0.0).unwrap();
        save(&mut s, &[stroke(10.0, 10.0)]);
        s.move_object(&id, 40.0, 60.0);
        let plan = s.plan_save(&[stroke(10.0, 10.0)]);
        assert!(plan.page.is_some());
        assert!(plan.ink.is_none() && plan.assets.is_empty());
    }

    #[test]
    fn the_topmost_image_wins_a_click_and_raise_reorders() {
        let (_tmp, mut s) = page();
        let below = s.add_image(PNG, 200, 200, 0.0, 0.0).unwrap();
        let above = s.add_image(PNG2, 200, 200, 100.0, 100.0).unwrap();
        assert_eq!(s.object_at(150.0, 150.0).unwrap().id, above);
        assert_eq!(s.object_at(50.0, 50.0).unwrap().id, below);
        assert!(s.object_at(500.0, 500.0).is_none());
        s.raise(&below);
        assert_eq!(s.object_at(150.0, 150.0).unwrap().id, below);
    }

    #[test]
    fn follow_marker_restores_the_image_list_of_that_version() {
        let (_tmp, mut s) = page();
        let a = s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        s.commit(); // version 1: one image
        s.move_object(&a, 50.0, 60.0);
        s.commit(); // version 2: moved
        s.add_image(PNG2, 100, 100, 300.0, 0.0).unwrap();
        s.commit(); // version 3: two images
        assert_eq!(s.objects().len(), 2);

        assert!(s.follow_marker(2.0 * MARKER_STEP));
        assert_eq!(s.objects().len(), 1);
        assert_eq!((s.objects()[0].x, s.objects()[0].y), (50.0, 60.0));
        assert!(s.follow_marker(MARKER_STEP));
        assert_eq!((s.objects()[0].x, s.objects()[0].y), (0.0, 0.0));
        assert!(s.follow_marker(0.0));
        assert!(s.objects().is_empty());
        assert!(!s.follow_marker(0.0), "already there");
        assert!(s.follow_marker(3.0 * MARKER_STEP), "redo all the way");
        assert_eq!(s.objects().len(), 2);
    }

    #[test]
    fn follow_marker_ignores_a_position_it_does_not_know() {
        let (_tmp, mut s) = page();
        s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        s.commit();
        assert!(!s.follow_marker(9.0 * MARKER_STEP));
        assert_eq!(s.objects().len(), 1);
    }

    #[test]
    fn a_new_change_after_an_undo_replaces_the_abandoned_future() {
        let (_tmp, mut s) = page();
        s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        s.commit(); // 1
        s.add_image(PNG2, 100, 100, 0.0, 0.0).unwrap();
        s.commit(); // 2
        s.follow_marker(MARKER_STEP); // undo to 1
        let id = s.objects()[0].id.clone();
        s.move_object(&id, 5.0, 5.0);
        s.commit(); // the engine marker goes 1 -> 2 again
        s.follow_marker(0.0);
        assert!(s.follow_marker(2.0 * MARKER_STEP));
        assert_eq!(s.objects().len(), 1, "the abandoned second image is gone");
        assert_eq!(s.objects()[0].x, 5.0);
    }

    #[test]
    fn deleting_an_image_removes_it_and_undo_brings_it_back() {
        let (_tmp, mut s) = page();
        let id = s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        s.commit();
        assert!(s.remove(&id));
        assert!(!s.remove(&id), "already gone");
        s.commit();
        assert!(s.objects().is_empty());
        s.follow_marker(MARKER_STEP);
        assert_eq!(s.objects().len(), 1);
    }

    #[test]
    fn an_unsaved_image_is_available_from_memory() {
        let (_tmp, mut s) = page();
        s.add_image(PNG, 100, 100, 0.0, 0.0).unwrap();
        let o = s.objects()[0].clone();
        assert_eq!(s.pending_asset(&o).unwrap().as_slice(), PNG);
        save(&mut s, &[]);
        assert!(s.pending_asset(&o).is_none());
    }

    #[test]
    fn an_asset_path_cannot_escape_the_page_folder() {
        let (_tmp, s) = page();
        assert!(s.dir.save_asset("../evil.png", b"x").is_err());
        assert!(s.dir.save_asset("/tmp/evil.png", b"x").is_err());
    }
}
