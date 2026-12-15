//! The navigator: one column with a notebook switcher, a title search, the
//! sections of the current notebook with their pages underneath, and the
//! trash. All library work (see `library.rs`) runs on a worker thread; the
//! lists are rebuilt from a fresh scan afterwards.
//!
//! `rows.rs` builds the list and its menus, `dialogs.rs` the prompts,
//! `trash.rs` the trash view.

mod conflicts;
mod dialogs;
mod lookup;
mod monitor;
mod rows;
mod tabs;
mod trash;

use crate::canvas::Canvas;
use crate::library::{Library, Notebook, Section, Snapshot, TrashItem};
use crate::state::{self, Appearance, UiState};
use adw::prelude::*;
use gtk4::{gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// How long a toast stays, in seconds.
const TOAST_SECS: u32 = 8;

/// A menu entry that does something when chosen.
type Action = Rc<dyn Fn()>;

#[derive(Clone)]
pub struct Sidebar {
    inner: Rc<Inner>,
}

struct Inner {
    lib: Library,
    canvas: Canvas,
    root: adw::ToolbarView,
    toasts: adw::ToastOverlay,
    /// The notebook switcher: its colour dot, name and the list it opens.
    switcher: gtk4::MenuButton,
    switcher_dot: gtk4::Box,
    switcher_name: gtk4::Label,
    switcher_items: gtk4::Box,
    list: gtk4::ListBox,
    /// What each row of `list` stands for, by index.
    rows: RefCell<Vec<rows::RowKind>>,
    search: gtk4::SearchEntry,
    query: RefCell<String>,
    lookup: lookup::Lookup,
    watches: monitor::Watches,
    recent: RefCell<Vec<PathBuf>>,
    tabs: gtk4::Box,
    conflicts: gtk4::MenuButton,
    trash_button: gtk4::ToggleButton,
    trash_list: gtk4::ListBox,
    stack: gtk4::Stack,
    snapshot: RefCell<Arc<Snapshot>>,
    trash: RefCell<Vec<TrashItem>>,
    /// Current notebook and the section new pages go into, as folder ids.
    selected: RefCell<(Option<String>, Option<String>)>,
    open: RefCell<Option<PathBuf>>,
    /// Trash id the newest "Deleted" toast can restore.
    undo_id: RefCell<Option<String>>,
    state: RefCell<UiState>,
    state_path: PathBuf,
    /// A scan is running; another is queued if one more is asked for.
    scanning: Cell<bool>,
    scan_again: Cell<bool>,
}

fn today() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|d| d.format("%Y-%m-%d").ok())
        .map_or_else(|| "0000-00-00".into(), |d| d.to_string())
}

fn this_year() -> i32 {
    glib::DateTime::now_local().map_or(0, |d| d.year())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn label(text: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_ellipsize(pango::EllipsizeMode::End);
    l
}

/// The CSS class of a notebook's palette colour.
fn colour_class(colour: u8) -> String {
    format!("nb-c{colour}")
}

/// A round dot in a notebook colour.
fn dot(colour: Option<u8>) -> gtk4::Box {
    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("nb-dot");
    if let Some(c) = colour {
        dot.add_css_class(&colour_class(c));
    }
    dot.set_valign(gtk4::Align::Center);
    dot
}

fn clear(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

impl Sidebar {
    pub fn new(lib: Library, canvas: &Canvas, toasts: &adw::ToastOverlay) -> Self {
        let state_path = state::state_path();
        let mut state = state::load(&state_path);
        if !state_path.exists() {
            state.appearance = Appearance::Dark;
        }

        let scrolled = |child: &gtk4::ListBox| {
            let s = gtk4::ScrolledWindow::new();
            s.set_child(Some(child));
            s.set_vexpand(true);
            s.set_hscrollbar_policy(gtk4::PolicyType::Never);
            s
        };
        let list = gtk4::ListBox::new();
        list.set_selection_mode(gtk4::SelectionMode::Single);
        list.add_css_class("snotes-nav");
        let trash_list = gtk4::ListBox::new();
        trash_list.set_selection_mode(gtk4::SelectionMode::None);
        trash_list.add_css_class("snotes-nav");

        let stack = gtk4::Stack::new();
        stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        stack.add_named(&scrolled(&list), Some("nav"));
        stack.add_named(&scrolled(&trash_list), Some("trash"));

        // The notebook switcher sits where a title would be.
        let switcher_dot = dot(None);
        let switcher_name = label("");
        switcher_name.add_css_class("heading");
        switcher_name.set_hexpand(true);
        let face = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        face.append(&switcher_dot);
        face.append(&switcher_name);
        face.append(&gtk4::Image::from_icon_name("pan-down-symbolic"));
        let switcher = gtk4::MenuButton::new();
        switcher.set_child(Some(&face));
        switcher.add_css_class("flat");
        switcher.add_css_class("nb-switcher");
        switcher.set_hexpand(true);
        switcher.set_tooltip_text(Some("Notebooks"));
        let switcher_items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        switcher_items.set_width_request(230);
        let popover = gtk4::Popover::new();
        popover.add_css_class("menu");
        popover.set_child(Some(&switcher_items));
        popover.set_has_arrow(false);
        popover.set_halign(gtk4::Align::Start);
        switcher.set_popover(Some(&popover));

        let top = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        top.add_css_class("snotes-sidebar-top");

        let search = gtk4::SearchEntry::new();
        search.set_placeholder_text(Some("Search notes   Ctrl K"));
        top.append(&switcher);
        top.append(&search);

        let trash_button = gtk4::ToggleButton::new();
        trash_button.set_child(Some(
            &adw::ButtonContent::builder()
                .icon_name("user-trash-symbolic")
                .label("Trash")
                .build(),
        ));
        trash_button.add_css_class("flat");
        trash_button.set_halign(gtk4::Align::Start);
        let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        foot.add_css_class("snotes-sidebar-foot");
        foot.append(&trash_button);
        let conflicts = gtk4::MenuButton::new();
        conflicts.add_css_class("flat");
        conflicts.set_visible(false);
        foot.append(&conflicts);

        let root = adw::ToolbarView::new();
        root.add_css_class("snotes-sidebar");
        root.add_top_bar(&top);
        root.set_content(Some(&stack));
        root.add_bottom_bar(&foot);

        let inner = Rc::new(Inner {
            lib,
            canvas: canvas.clone(),
            root,
            toasts: toasts.clone(),
            switcher,
            switcher_dot,
            switcher_name,
            switcher_items,
            list,
            rows: RefCell::default(),
            search,
            query: RefCell::default(),
            lookup: lookup::Lookup::default(),
            watches: monitor::Watches::default(),
            recent: RefCell::default(),
            tabs: gtk4::Box::new(gtk4::Orientation::Horizontal, 3),
            conflicts,
            trash_button: trash_button.clone(),
            trash_list,
            stack,
            snapshot: RefCell::default(),
            trash: RefCell::default(),
            selected: RefCell::new((state.notebook.clone(), state.section.clone())),
            open: RefCell::default(),
            undo_id: RefCell::default(),
            state: RefCell::new(state),
            state_path,
            scanning: Cell::new(false),
            scan_again: Cell::new(false),
        });
        let sidebar = Self { inner };
        sidebar.connect_canvas(canvas);
        sidebar.watch_lifetime();
        let this = sidebar.clone();
        trash_button.connect_toggled(move |b| {
            this.inner
                .stack
                .set_visible_child_name(if b.is_active() { "trash" } else { "nav" });
        });
        sidebar.connect_search();
        let this = sidebar.clone();
        sidebar
            .inner
            .list
            .connect_row_activated(move |_, row| this.row_activated(row));
        sidebar
    }

    pub fn widget(&self) -> &gtk4::Widget {
        self.inner.root.upcast_ref()
    }

    /// Whether the sidebar was hidden when the app last ran here.
    pub fn palette_position(&self) -> Option<(i32, i32)> {
        self.inner.state.borrow().palette_position
    }

    pub fn save_palette_position(&self) -> impl Fn(Option<(i32, i32)>) + use<> {
        let inner = Rc::downgrade(&self.inner);
        move |position| {
            if let Some(inner) = inner.upgrade() {
                inner.state.borrow_mut().palette_position = position;
                Sidebar { inner }.save_state();
            }
        }
    }

    /// The sidebar width the user chose by dragging, if any.
    pub fn width(&self) -> Option<u32> {
        self.inner.state.borrow().sidebar_width
    }

    pub fn set_width(&self, width: Option<u32>) {
        if self.inner.state.borrow().sidebar_width != width {
            self.inner.state.borrow_mut().sidebar_width = width;
            self.save_state();
        }
    }

    pub fn hidden(&self) -> bool {
        self.inner.state.borrow().sidebar_hidden
    }

    pub fn set_hidden(&self, hidden: bool) {
        if self.inner.state.borrow().sidebar_hidden != hidden {
            self.inner.state.borrow_mut().sidebar_hidden = hidden;
            self.save_state();
        }
    }

    pub fn appearance(&self) -> Appearance {
        self.inner.state.borrow().appearance
    }

    pub fn set_appearance(&self, appearance: Appearance) {
        self.inner.state.borrow_mut().appearance = appearance;
        self.save_state();
    }

    pub fn pointer_draw(&self) -> bool {
        self.inner.state.borrow().pointer_draw
    }

    pub fn set_pointer_draw(&self, on: bool) {
        self.inner.state.borrow_mut().pointer_draw = on;
        self.save_state();
    }

    /// Whether handwriting is transcribed in the background.
    pub fn transcribe(&self) -> bool {
        self.inner.state.borrow().transcribe
    }

    pub fn set_transcribe(&self, on: bool) {
        self.inner.state.borrow_mut().transcribe = on;
        self.save_state();
    }

    /// Tell the user something in a toast (no Undo button).
    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        toast.set_timeout(TOAST_SECS);
        self.inner.toasts.add_toast(toast);
    }

    pub fn pen_presets(&self) -> [state::PenPreset; state::PRESET_SLOTS] {
        state::fixed_presets(&self.inner.state.borrow().pen_presets)
    }

    pub fn custom_colour(&self) -> Option<[f32; 3]> {
        self.inner.state.borrow().custom_colour
    }

    pub fn set_pens(
        &self,
        presets: [state::PenPreset; state::PRESET_SLOTS],
        custom: Option<[f32; 3]>,
    ) {
        {
            let mut state = self.inner.state.borrow_mut();
            state.pen_presets = presets.to_vec();
            state.custom_colour = custom;
        }
        self.save_state();
    }

    pub fn ink_settings(&self) -> state::InkSettings {
        self.inner.state.borrow().ink
    }

    pub fn set_ink_settings(&self, ink: state::InkSettings) {
        self.inner.state.borrow_mut().ink = ink;
        self.save_state();
    }

    pub fn paper_pattern(&self) -> state::PaperPattern {
        self.inner.state.borrow().paper
    }

    pub fn set_paper_pattern(&self, paper: state::PaperPattern) {
        self.inner.state.borrow_mut().paper = paper;
        self.save_state();
    }

    /// Adopt old folders, load the library and open `first` (or the page that
    /// was open last time).
    pub fn start(&self, first: Option<PathBuf>) {
        let this = self.clone();
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            // The first scan is awaited, so an import asked for on the command
            // line sees the real library and not an empty one.
            let result = gio::spawn_blocking(move || {
                let _ = lib.ensure_metadata();
                let _ = lib.ensure_stignore();
                (lib.scan(), lib.list_trash(), lib.sync_paths())
            })
            .await;
            if let Ok((snapshot, trash, (conflicts, dirs))) = result {
                this.watch_folders(dirs);
                *this.inner.snapshot.borrow_mut() = Arc::new(snapshot);
                *this.inner.trash.borrow_mut() = trash;
                this.invalidate_search();
                this.rebuild();
                if !conflicts.is_empty() {
                    let conflicts = {
                        let count = conflicts.len();
                        this.show_conflicts(conflicts);
                        count
                    };
                    this.show_toast(
                        &format!("{conflicts} Syncthing conflict file(s) in the library"),
                        None,
                    );
                }
            }
            let target = first.or_else(|| this.inner.state.borrow().last_page.clone());
            if let Some(path) = target.filter(|p| p.exists()) {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                {
                    this.inner.canvas.import_pdf(path);
                } else {
                    this.inner.canvas.open_page(path);
                }
            }
        });
    }

    /// Refresh when the window becomes active again, to pick up what Syncthing
    /// delivered in the background.
    pub fn watch_window(&self, window: &gtk4::Window) {
        let this = self.clone();
        window.connect_is_active_notify(move |w| {
            if w.is_active() {
                this.refresh();
            }
        });
    }

    fn connect_canvas(&self, canvas: &Canvas) {
        let this = self.clone();
        canvas.set_page_provider(move |name| this.provide_page_dir(name));
        let this = self.clone();
        canvas.set_page_opened_handler(move |path| this.page_opened(path));
    }

    // ---- state ------------------------------------------------------------

    fn save_state(&self) {
        let _ = state::save(&self.inner.state_path, &self.inner.state.borrow());
    }

    fn current_notebook(&self) -> Option<Notebook> {
        let id = self.inner.selected.borrow().0.clone()?;
        let snapshot = self.inner.snapshot.borrow();
        snapshot.notebooks.iter().find(|n| n.id == id).cloned()
    }

    fn selected_section(&self) -> Option<(Notebook, Section)> {
        let sec = self.inner.selected.borrow().1.clone()?;
        let notebook = self.current_notebook()?;
        let section = notebook.sections.iter().find(|s| s.id == sec)?.clone();
        Some((notebook, section))
    }

    /// Remember the notebook and section without redrawing.
    fn remember(&self, notebook: &str, section: Option<&str>) {
        *self.inner.selected.borrow_mut() = (Some(notebook.into()), section.map(Into::into));
        {
            let mut state = self.inner.state.borrow_mut();
            state.notebook = Some(notebook.into());
            state.section = section.map(Into::into);
        }
        self.save_state();
    }

    /// Switch to another notebook; new pages go to its first section.
    fn select_notebook(&self, notebook: &str) {
        let first = self
            .inner
            .snapshot
            .borrow()
            .notebooks
            .iter()
            .find(|n| n.id == notebook)
            .and_then(|n| n.sections.first().map(|s| s.id.clone()));
        self.remember(notebook, first.as_deref());
        self.rebuild();
    }

    fn section_closed(&self, notebook: &str, section: &str) -> bool {
        let key = format!("{notebook}/{section}");
        self.inner.state.borrow().closed_sections.contains(&key)
    }

    fn toggle_section(&self, notebook: &str, section: &str) {
        let key = format!("{notebook}/{section}");
        {
            let mut state = self.inner.state.borrow_mut();
            match state.closed_sections.iter().position(|k| *k == key) {
                Some(i) => {
                    state.closed_sections.remove(i);
                }
                None => state.closed_sections.push(key),
            }
        }
        self.save_state();
        self.rebuild_list();
    }

    /// A page was opened (or created): remember it and show its notebook.
    fn page_opened(&self, path: &Path) {
        *self.inner.open.borrow_mut() = Some(path.to_path_buf());
        {
            let mut recent = self.inner.recent.borrow_mut();
            recent.retain(|p| p != path);
            recent.insert(0, path.to_owned());
            recent.truncate(6);
        }
        if let Some(scroll) = self
            .inner
            .tabs
            .ancestor(gtk4::ScrolledWindow::static_type())
            .and_downcast::<gtk4::ScrolledWindow>()
        {
            scroll.hadjustment().set_value(0.);
        }
        self.inner.state.borrow_mut().last_page = Some(path.to_path_buf());
        // …/<notebook>/<section>/<page>
        let place = path
            .parent()
            .and_then(|s| Some((s.parent()?.file_name()?, s.file_name()?)));
        match place {
            Some((nb, sec)) => {
                let (nb, sec) = (nb.to_string_lossy(), sec.to_string_lossy());
                // Its section is unfolded so the page can be seen in the list.
                let key = format!("{nb}/{sec}");
                self.inner
                    .state
                    .borrow_mut()
                    .closed_sections
                    .retain(|k| *k != key);
                self.remember(&nb, Some(&sec));
            }
            None => self.save_state(),
        }
        // The library did not change, so refresh() alone would not redraw.
        self.rebuild();
        self.refresh();
    }

    /// Where a new page goes: the selected section, else the first one; if
    /// there is no notebook at all one is created.
    fn provide_page_dir(&self, name: &str) -> Result<PathBuf, String> {
        let section = match self.selected_section() {
            Some((_, s)) => s.path,
            None => {
                let first = self
                    .inner
                    .snapshot
                    .borrow()
                    .notebooks
                    .iter()
                    .flat_map(|n| n.sections.iter())
                    .map(|s| s.path.clone())
                    .next();
                match first {
                    Some(path) => path,
                    None => self.inner.lib.create_notebook("My notes")?.join("general"),
                }
            }
        };
        self.inner.lib.new_page_dir(&section, name, &today())
    }

    // ---- scanning and drawing --------------------------------------------

    pub fn refresh(&self) {
        if self.inner.scanning.replace(true) {
            self.inner.scan_again.set(true);
            return;
        }
        let this = self.clone();
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || (lib.scan(), lib.list_trash(), lib.sync_paths())).await;
            this.inner.scanning.set(false);
            if let Ok((snapshot, trash, (conflicts, dirs))) = result {
                this.watch_folders(dirs);
                this.show_conflicts(conflicts);
                // Rebuilding destroys open row menus (the window regaining
                // focus rescans), so only do it when something changed.
                let same = **this.inner.snapshot.borrow() == snapshot
                    && *this.inner.trash.borrow() == trash;
                if !same {
                    *this.inner.snapshot.borrow_mut() = Arc::new(snapshot);
                    *this.inner.trash.borrow_mut() = trash;
                    this.invalidate_search();
                    this.rebuild();
                }
            }
            if this.inner.scan_again.replace(false) {
                this.refresh();
            }
        });
    }

    /// Run a library operation on a worker, then rescan. Errors become a toast.
    fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Library) -> Result<T, String> + Send + 'static,
        failed: &'static str,
    ) {
        let this = self.clone();
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || op(&lib)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => this.show_toast(&format!("{failed}: {e}"), None),
                Err(_) => this.show_toast(failed, None),
            }
            this.refresh();
        });
    }

    fn rebuild(&self) {
        let snapshot = self.inner.snapshot.borrow().clone();
        // A notebook that no longer exists falls back to the first one, and a
        // section that no longer exists to the notebook's first.
        let (nb, sec) = self.inner.selected.borrow().clone();
        let notebook = snapshot
            .notebooks
            .iter()
            .find(|n| Some(&n.id) == nb.as_ref())
            .or(snapshot.notebooks.first());
        let section = notebook.and_then(|n| {
            n.sections
                .iter()
                .find(|s| Some(&s.id) == sec.as_ref())
                .or(n.sections.first())
        });
        *self.inner.selected.borrow_mut() = (
            notebook.map(|n| n.id.clone()),
            section.map(|s| s.id.clone()),
        );
        self.refresh_tabs();
        self.rebuild_switcher(&snapshot);
        self.rebuild_list();
        self.rebuild_trash();
    }

    // ---- operations that touch the open page ------------------------------

    fn rename_page(&self, path: &Path, title: &str) {
        let (this, path, title) = (self.clone(), path.to_path_buf(), title.to_string());
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            let (p, t) = (path.clone(), title.clone());
            match gio::spawn_blocking(move || lib.rename_page(&p, &t)).await {
                Ok(Ok(())) => this.inner.canvas.page_renamed(&path, &title),
                Ok(Err(e)) => this.show_toast(&format!("Could not rename: {e}"), None),
                Err(_) => this.show_toast("Could not rename", None),
            }
            this.refresh();
        });
    }

    fn move_page(&self, page: &Path, to_section: &Path) {
        let was_open = self.inner.canvas.page_path().as_deref() == Some(page);
        if was_open {
            // Saved first, then reopened at its new place.
            if !self.inner.canvas.save_blocking() {
                return;
            }
        }
        let (this, page, to) = (self.clone(), page.to_path_buf(), to_section.to_path_buf());
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || lib.move_page(&page, &to)).await;
            match result {
                Ok(Ok(new_path)) => {
                    if was_open {
                        this.inner.canvas.open_page(new_path);
                    }
                }
                Ok(Err(e)) => this.show_toast(&format!("Could not move: {e}"), None),
                Err(_) => this.show_toast("Could not move", None),
            }
            this.refresh();
        });
    }

    /// Delete to the trash. If the open page is inside, it is closed first.
    fn delete(&self, path: &Path) {
        if let Some(open) = self.inner.canvas.page_path() {
            if open.starts_with(path) {
                if !self.inner.canvas.close_page() {
                    return;
                }
                *self.inner.open.borrow_mut() = None;
            }
        }
        let (this, path) = (self.clone(), path.to_path_buf());
        let lib = self.inner.lib.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || lib.delete(&path, now_secs())).await {
                Ok(Ok(item)) => this.show_toast(&format!("Deleted “{}”", item.name), Some(item.id)),
                Ok(Err(e)) => this.show_toast(&format!("Could not delete: {e}"), None),
                Err(_) => this.show_toast("Could not delete", None),
            }
            this.refresh();
        });
    }

    fn restore(&self, id: String) {
        self.inner.undo_id.borrow_mut().take_if(|u| *u == id);
        self.run(move |lib| lib.restore(&id).map(|_| ()), "Could not restore");
    }

    /// A toast at the bottom of the window; with `undo` (a trash id) it
    /// carries an Undo button.
    fn show_toast(&self, text: &str, undo: Option<String>) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        toast.set_timeout(TOAST_SECS);
        if let Some(id) = undo.clone() {
            toast.set_button_label(Some("Undo"));
            let this = self.clone();
            toast.connect_button_clicked(move |_| this.restore(id.clone()));
        }
        *self.inner.undo_id.borrow_mut() = undo;
        self.inner.toasts.add_toast(toast);
    }
}

/// Renders the whole window offscreen to a PNG, with sample content:
/// `SNOTES_SHOT_OUT=out.png SNOTES_NON_UNIQUE=1 GDK_BACKEND=broadway \
///  BROADWAY_DISPLAY=:7 cargo test --features gui window_screenshot -- --ignored`
/// Set `SNOTES_SHOT_DARK=1` for the dark scheme, `SNOTES_SHOT_TRASH=1` for
/// the trash view with a toast, `SNOTES_SHOT_MENU=1` for the open notebook
/// menu, `SNOTES_SHOT_SHAPES=1` for the open shapes popover (use with
/// `SNOTES_SHOT_WIDE=1`), `SNOTES_SHOT_DECK=1` to import a three-slide PDF, `SNOTES_SHOT_WIDE=1`
/// for the unfolded header, `SNOTES_SHOT_SQUARED=1` for squared paper and `SNOTES_SHOT_WIDTH` for another window width.
#[cfg(test)]
mod screenshot {
    use super::*;
    use crate::free::FreeSession;
    use std::time::Duration;

    fn spin(ms: u64) {
        let ctx = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            while ctx.pending() {
                ctx.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore]
    fn window_screenshot() {
        adw::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        let root = tmp.path().join("lib");
        let lib = Library::new(&root);
        let fys = lib.create_notebook("FYS230").unwrap();
        let lectures = lib.create_section(&fys, "Lectures").unwrap();
        let exercises = lib.create_section(&fys, "Exercises").unwrap();
        lib.create_section(&fys, "Exam prep").unwrap();
        lib.create_notebook("INF230 Datahåndtering").unwrap();
        for (dir, title) in [
            (lectures.join("2026-10-05-maxwell"), "Maxwell's equations"),
            (lectures.join("2026-10-07-ac"), "AC circuits"),
            (lectures.join("2026-10-12-phasors"), "Phasors"),
            (lectures.join("2026-10-14-waves"), "Waves and interference"),
            (exercises.join("2026-10-15-set-1"), "Exercise set 1"),
        ] {
            FreeSession::create(&dir, Some(title.into())).unwrap();
        }
        let deleted = lectures.join("2026-10-01-old");
        FreeSession::create(&deleted, Some("Old lecture".into())).unwrap();
        lib.delete(&deleted, 1_793_000_000).unwrap();

        let appearance = if std::env::var_os("SNOTES_SHOT_DARK").is_some() {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        state::save(
            &state::state_path(),
            &UiState {
                appearance,
                paper: if std::env::var_os("SNOTES_SHOT_SQUARED").is_some() {
                    state::PaperPattern::Squared
                } else {
                    state::PaperPattern::Plain
                },
                ..UiState::default()
            },
        )
        .unwrap();
        let width = std::env::var("SNOTES_SHOT_WIDTH")
            .ok()
            .and_then(|w| w.parse().ok())
            .unwrap_or(1200);
        // Nothing drives the frame clock here, so animations would never end.
        gtk4::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let parts = crate::window::assemble(lib);
        let window = adw::Window::builder()
            .default_width(width)
            .default_height(750)
            .content(&parts.content)
            .build();
        // The headless display is 1024 wide: SNOTES_SHOT_WIDE shows the
        // unfolded header by hiding the navigator instead.
        if std::env::var_os("SNOTES_SHOT_WIDE").is_some() {
            parts.toggle_sidebar();
        } else {
            for bp in parts.breakpoints() {
                window.add_breakpoint(bp);
            }
        }
        window.present();
        let first = if std::env::var_os("SNOTES_SHOT_DECK").is_some() {
            let pdf = tmp.path().join("Waves and interference.pdf");
            std::fs::write(&pdf, crate::engine::pdf::test_pdf(&[(960, 540); 3])).unwrap();
            pdf
        } else {
            lectures.join("2026-10-14-waves")
        };
        parts.sidebar.start(Some(first));
        spin(4000);
        if std::env::var_os("SNOTES_SHOT_PANEL").is_some() {
            parts.notes.set_show_sidebar(true);
            spin(850);
        }
        if let Ok(query) = std::env::var("SNOTES_SHOT_QUERY") {
            let block = crate::transcript::TranscriptBlock {
                key: crate::transcript::BlockKey::Free(1),
                hash: "00".into(),
                bbox: (40.0, 60.0, 300.0, 80.0),
                text: "Kirchhoffs spenningslov: summen av spenningene rundt en sløyfe er null"
                    .into(),
            };
            crate::store::PageDir::new(lectures.join("2026-10-07-ac"))
                .save_transcript(&crate::transcript::format_transcript(None, &[block]))
                .unwrap();
            parts.sidebar.inner.search.set_text(&query);
            spin(1500);
        }
        if std::env::var_os("SNOTES_SHOT_TRASH").is_some() {
            parts.sidebar.inner.stack.set_visible_child_name("trash");
            parts
                .sidebar
                .show_toast("Deleted “Old lecture”", Some("x".into()));
            spin(800);
        }
        // Some ink with a lasso around it, so the selection's bar shows.
        if std::env::var_os("SNOTES_SHOT_SELECTION").is_some() {
            use crate::engine::PenTool;
            let canvas = &parts.canvas;
            canvas.set_pen_style(crate::engine::Rgba(0.1, 0.3, 0.9, 1.0), 3.0);
            canvas.test_drag(
                PenTool::Pen,
                &[
                    (260.0, 330.0),
                    (330.0, 270.0),
                    (400.0, 330.0),
                    (470.0, 270.0),
                ],
            );
            canvas.test_line((260.0, 380.0), (480.0, 380.0));
            if std::env::var_os("SNOTES_SHOT_NO_LASSO").is_none() {
                canvas.test_lasso((230.0, 240.0), (510.0, 420.0));
            }
            spin(800);
        }
        // A popover is its own surface, so the open notebook menu is rendered
        // by itself. (Dialogs cannot be rendered here: their opening animation
        // needs a frame clock.)
        let menu = std::env::var_os("SNOTES_SHOT_MENU").is_some();
        if menu {
            parts.sidebar.inner.switcher.popup();
            spin(800);
        }
        let shapes = std::env::var_os("SNOTES_SHOT_SHAPES").is_some();
        if shapes {
            parts.shapes_button().popup();
            spin(800);
        }
        let shown: gtk4::Widget = if menu {
            parts.sidebar.inner.switcher.popover().unwrap().upcast()
        } else if shapes {
            parts.shapes_button().popover().unwrap().upcast()
        } else {
            window.clone().upcast()
        };
        // Background work (slide renders, the panel's slide-in) can leave the
        // window between frames for a moment: try again until it draws.
        let paintable = gtk4::WidgetPaintable::new(Some(&shown));
        let mut node = None;
        for _ in 0..30 {
            let (w, h) = (f64::from(shown.width()), f64::from(shown.height()));
            let snapshot = gtk4::Snapshot::new();
            paintable.snapshot(&snapshot, w, h);
            node = snapshot.to_node();
            if node.is_some() {
                break;
            }
            spin(100);
        }
        let node = node.unwrap_or_else(|| {
            panic!(
                "nothing was drawn ({}x{}, mapped {})",
                shown.width(),
                shown.height(),
                shown.is_mapped()
            )
        });
        let renderer = window.native().unwrap().renderer().unwrap();
        renderer
            .render_texture(&node, None)
            .save_to_png(std::env::var("SNOTES_SHOT_OUT").unwrap())
            .unwrap();
    }
}

/// Drives the sidebar's operations on real widgets and checks what happens to
/// the open page and to the library on disk. Needs a display such as broadway:
/// `SNOTES_NON_UNIQUE=1 GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 \
///  cargo test --features gui sidebar_operations -- --ignored`
#[cfg(test)]
mod operations {
    use super::*;
    use crate::free::FreeSession;
    use crate::store::PageDir;
    use std::time::Duration;

    fn spin(ms: u64) {
        let ctx = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            while ctx.pending() {
                ctx.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn title(page: &Path) -> Option<String> {
        PageDir::new(page).load_page().unwrap().title
    }

    #[test]
    #[ignore]
    fn search_finds_handwriting_and_opens_the_page_there() {
        adw::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        let lib = Library::new(tmp.path().join("lib"));
        let nb = lib.create_notebook("FYS230").unwrap();
        let lectures = lib.create_section(&nb, "Lectures").unwrap();
        let (a, b) = (lectures.join("2026-10-05-a"), lectures.join("2026-10-07-b"));
        FreeSession::create(&a, Some("First".into())).unwrap();
        FreeSession::create(&b, Some("Second".into())).unwrap();
        let bbox = (10.0, 900.0, 200.0, 60.0);
        let block = crate::transcript::TranscriptBlock {
            key: crate::transcript::BlockKey::Free(1),
            hash: "00".into(),
            bbox,
            text: "Kirchhoffs lov".into(),
        };
        crate::store::PageDir::new(&b)
            .save_transcript(&crate::transcript::format_transcript(None, &[block]))
            .unwrap();

        let parts = crate::window::assemble(lib);
        let (canvas, sidebar) = (parts.canvas.clone(), parts.sidebar.clone());
        let window = adw::Window::builder()
            .default_width(1000)
            .default_height(700)
            .content(&parts.content)
            .build();
        window.present();
        sidebar.start(Some(a.clone()));
        spin(1500);
        assert_eq!(canvas.page_path(), Some(a.clone()));

        sidebar.inner.search.set_text("KIRCHHOFF");
        spin(1500);
        let found = rows::RowKind::Found(b.clone(), crate::canvas::Reveal::Ink(bbox));
        let index = sidebar
            .inner
            .rows
            .borrow()
            .iter()
            .position(|k| *k == found)
            .expect("the handwriting hit is listed");
        let row = sidebar.inner.list.row_at_index(index as i32).unwrap();
        assert!(row.is_activatable());
        sidebar.row_activated(&row);
        spin(1500);
        assert_eq!(canvas.page_path(), Some(b.clone()), "the hit's page opened");
        assert_eq!(canvas.found_box(), Some(bbox), "the handwriting is marked");

        sidebar.inner.search.set_text("");
        spin(300);
        assert!(!sidebar
            .inner
            .rows
            .borrow()
            .iter()
            .any(|k| matches!(k, rows::RowKind::Found(..))));
    }

    #[test]
    #[ignore]
    fn sidebar_operations_keep_the_open_page_and_the_library_in_step() {
        adw::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        let root = tmp.path().join("lib");
        let lib = Library::new(&root);
        let nb = lib.create_notebook("FYS230").unwrap();
        let lectures = lib.create_section(&nb, "Lectures").unwrap();
        let exercises = lib.create_section(&nb, "Exercises").unwrap();
        let other = lib.create_notebook("INF230").unwrap();
        let page = lectures.join("2026-10-12-phasors");
        FreeSession::create(&page, Some("Phasors".into())).unwrap();

        let parts = crate::window::assemble(lib);
        let (canvas, sidebar) = (parts.canvas.clone(), parts.sidebar.clone());
        let window = adw::Window::builder()
            .default_width(1000)
            .default_height(700)
            .content(&parts.content)
            .build();
        window.present();
        sidebar.start(Some(page.clone()));
        spin(1500);
        assert_eq!(canvas.page_path(), Some(page.clone()), "the page opened");
        let selected = sidebar.inner.selected.borrow().clone();
        assert_eq!(selected, (Some("fys230".into()), Some("lectures".into())));

        // A rescan that finds nothing new must not rebuild the list: that
        // would destroy open row menus.
        let first_row = sidebar.inner.list.row_at_index(0).unwrap();
        sidebar.refresh();
        spin(600);
        assert_eq!(
            sidebar.inner.list.row_at_index(0).as_ref(),
            Some(&first_row),
            "an unchanged library keeps its row widgets"
        );
        // General (made with the notebook), Lectures and Exercises, then
        // "New section". New page lives on each section header's "+".
        let kinds = sidebar.inner.rows.borrow().clone();
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, rows::RowKind::Other))
                .count(),
            1,
            "no separate New page rows, only New section"
        );
        assert_eq!(
            kinds
                .iter()
                .filter(|k| matches!(k, rows::RowKind::Section(..)))
                .count(),
            3
        );
        assert!(kinds.contains(&rows::RowKind::Page(page.clone())));

        // Folding a section hides its pages and is remembered.
        sidebar.toggle_section("fys230", "lectures");
        assert!(!sidebar
            .inner
            .rows
            .borrow()
            .contains(&rows::RowKind::Page(page.clone())));
        assert!(state::load(&sidebar.inner.state_path)
            .closed_sections
            .contains(&"fys230/lectures".to_string()));
        sidebar.toggle_section("fys230", "lectures");
        assert!(sidebar
            .inner
            .rows
            .borrow()
            .contains(&rows::RowKind::Page(page.clone())));

        // Another notebook shows only its own sections.
        sidebar.select_notebook("inf230");
        assert!(!sidebar
            .inner
            .rows
            .borrow()
            .contains(&rows::RowKind::Page(page.clone())));
        assert_eq!(sidebar.inner.switcher_name.text(), "INF230");
        sidebar.select_notebook("fys230");

        // A chosen colour reaches the switcher's dot.
        let lib = sidebar.inner.lib.clone();
        let before = lib.scan().notebooks[0].colour;
        let wanted = (before + 3) % 8;
        lib.set_notebook_colour(&nb, Some(wanted)).unwrap();
        sidebar.refresh();
        spin(600);
        assert!(sidebar
            .inner
            .switcher_dot
            .has_css_class(&colour_class(wanted)));
        let _ = other;

        // Rename while open: the title changes on disk and a later save keeps it.
        sidebar.rename_page(&page, "Fasorer");
        spin(800);
        assert_eq!(title(&page).as_deref(), Some("Fasorer"));
        canvas.save_blocking();
        assert_eq!(title(&page).as_deref(), Some("Fasorer"));

        // Dropping the page on another section's header moves it there, and
        // the page is reopened at its new place.
        assert!(sidebar.reorder(
            "pg|fys230|lectures|2026-10-12-phasors",
            "sec|fys230|exercises"
        ));
        spin(1500);
        let moved = exercises.join("2026-10-12-phasors");
        assert!(!page.exists() && moved.is_dir());
        assert_eq!(
            canvas.page_path(),
            Some(moved.clone()),
            "reopened at its new place"
        );
        assert_eq!(title(&moved).as_deref(), Some("Fasorer"));

        // Delete while open: the canvas closes, the folder is in the trash.
        sidebar.delete(&moved);
        spin(1000);
        assert_eq!(canvas.page_path(), None, "the open page was closed");
        assert!(!moved.exists());
        let trash = sidebar.inner.trash.borrow().clone();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].name, "Fasorer");
        assert!(
            sidebar.inner.undo_id.borrow().is_some(),
            "the toast offers Undo"
        );

        // Undo brings it back where it was.
        let id = sidebar.inner.undo_id.borrow().clone().unwrap();
        sidebar.restore(id);
        spin(1000);
        assert!(moved.is_dir(), "restored");
        assert!(sidebar.inner.trash.borrow().is_empty());
        assert_eq!(title(&moved).as_deref(), Some("Fasorer"));

        // New pages go into the selected section, titled and dated.
        sidebar.remember("fys230", Some("lectures"));
        let dir = sidebar.provide_page_dir("Waves").unwrap();
        assert_eq!(dir.parent(), Some(lectures.as_path()));
        assert!(dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("-waves"));
    }
}
