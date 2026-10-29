//! The sidebar: notebooks with their sections on the left, the pages of the
//! chosen section beside them, a trash list and an undo toast. All library
//! work (see `library.rs`) runs on a worker thread; the lists are rebuilt from
//! a fresh scan afterwards.

use crate::canvas::Canvas;
use crate::library::{Library, Notebook, PageEntry, PageKind, Section, Snapshot, TrashItem};
use crate::state::{self, UiState};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How long the "Deleted. Undo" message stays.
const TOAST_SECS: u64 = 8;

/// Called with the text a user entered.
type PromptFn = Rc<dyn Fn(String)>;
/// A menu entry that does something when chosen.
type Action = Box<dyn Fn()>;
/// A named destination in the "Move to…" list.
type MoveTarget = (String, Action);

/// What a row stands for, as text carried by drag and drop:
/// `nb|<id>`, `sec|<notebook>|<id>` or `pg|<notebook>|<section>|<id>`.
fn drag_id(parts: &[&str]) -> String {
    parts.join("|")
}

#[derive(Clone)]
pub struct Sidebar {
    inner: Rc<Inner>,
}

struct Inner {
    lib: Library,
    canvas: Canvas,
    root: gtk4::Box,
    nav: gtk4::ListBox,
    pages: gtk4::ListBox,
    search: gtk4::SearchEntry,
    query: RefCell<String>,
    trash_list: gtk4::ListBox,
    stack: gtk4::Stack,
    section_title: gtk4::Label,
    toast: gtk4::Revealer,
    toast_label: gtk4::Label,
    toast_undo: gtk4::Button,
    snapshot: RefCell<Snapshot>,
    trash: RefCell<Vec<TrashItem>>,
    /// Selected notebook and section folder ids.
    selected: RefCell<(Option<String>, Option<String>)>,
    /// Notebooks the user collapsed.
    collapsed: RefCell<HashSet<String>>,
    open: RefCell<Option<PathBuf>>,
    undo_id: RefCell<Option<String>>,
    toast_timer: RefCell<Option<glib::SourceId>>,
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

/// A menu button showing just `text`, without the dropdown arrow GTK adds to
/// buttons that have a text label.
fn menu_button(text: &str) -> gtk4::MenuButton {
    let button = gtk4::MenuButton::new();
    button.set_child(Some(&gtk4::Label::new(Some(text))));
    button.set_always_show_arrow(false);
    button.set_has_frame(false);
    button
}

/// One of eight notebook colours, the same for the same folder id.
fn colour_class(id: &str) -> String {
    let hash = id
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    format!("nb-c{}", hash % 8)
}

fn clear(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

impl Sidebar {
    pub fn new(lib: Library, canvas: &Canvas) -> Self {
        let state_path = state::state_path();
        let state = state::load(&state_path);

        let scrolled = |child: &gtk4::ListBox| {
            let s = gtk4::ScrolledWindow::new();
            s.set_child(Some(child));
            s.set_vexpand(true);
            s.set_hexpand(false);
            s.set_hscrollbar_policy(gtk4::PolicyType::Never);
            s
        };
        let nav = gtk4::ListBox::new();
        nav.set_selection_mode(gtk4::SelectionMode::None);
        let pages = gtk4::ListBox::new();
        pages.set_selection_mode(gtk4::SelectionMode::Single);
        let trash_list = gtk4::ListBox::new();
        trash_list.set_selection_mode(gtk4::SelectionMode::None);

        let stack = gtk4::Stack::new();
        stack.add_named(&scrolled(&nav), Some("nav"));
        stack.add_named(&scrolled(&trash_list), Some("trash"));

        let left = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        left.set_width_request(220);
        left.set_hexpand(false);
        left.append(&stack);

        let section_title = label("");
        section_title.add_css_class("heading");
        section_title.set_margin_start(10);
        section_title.set_margin_top(8);
        section_title.set_margin_bottom(4);
        let middle = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        middle.set_width_request(240);
        middle.set_hexpand(false);
        let search = gtk4::SearchEntry::new();
        search.set_placeholder_text(Some("Search pages"));
        search.set_margin_start(8);
        search.set_margin_end(8);
        search.set_margin_bottom(4);
        middle.append(&section_title);
        middle.append(&search);
        middle.append(&scrolled(&pages));

        let toast_label = label("");
        toast_label.set_hexpand(true);
        let toast_undo = gtk4::Button::with_label("Undo");
        let toast_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        toast_box.add_css_class("toast");
        toast_box.append(&toast_label);
        toast_box.append(&toast_undo);
        let toast = gtk4::Revealer::new();
        toast.set_child(Some(&toast_box));

        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        root.add_css_class("snotes-sidebar");
        root.set_hexpand(false);
        root.append(&left);
        root.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        root.append(&middle);
        root.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

        let inner = Rc::new(Inner {
            lib,
            canvas: canvas.clone(),
            root,
            nav,
            pages,
            search,
            query: RefCell::default(),
            trash_list,
            stack,
            section_title,
            toast,
            toast_label,
            toast_undo,
            snapshot: RefCell::default(),
            trash: RefCell::default(),
            selected: RefCell::new((state.notebook.clone(), state.section.clone())),
            collapsed: RefCell::default(),
            open: RefCell::default(),
            undo_id: RefCell::default(),
            toast_timer: RefCell::default(),
            state: RefCell::new(state),
            state_path,
            scanning: Cell::new(false),
            scan_again: Cell::new(false),
        });
        let sidebar = Self { inner };
        sidebar.build_footers(&left, &middle);
        sidebar
            .inner
            .root
            .set_visible(!sidebar.inner.state.borrow().sidebar_hidden);
        sidebar.connect_canvas(canvas);
        let this = sidebar.clone();
        sidebar.inner.search.connect_search_changed(move |e| {
            *this.inner.query.borrow_mut() = e.text().to_string();
            this.rebuild_pages();
        });
        sidebar
    }

    pub fn widget(&self) -> &gtk4::Widget {
        self.inner.root.upcast_ref()
    }

    /// Where the undo toast is shown: the bottom of the whole window.
    pub fn toast_widget(&self) -> &gtk4::Revealer {
        &self.inner.toast
    }

    pub fn toggle(&self) {
        let hidden = self.inner.root.is_visible();
        self.inner.root.set_visible(!hidden);
        self.inner.state.borrow_mut().sidebar_hidden = hidden;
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
                (lib.scan(), lib.list_trash(), lib.find_conflicts().len())
            })
            .await;
            if let Ok((snapshot, trash, conflicts)) = result {
                *this.inner.snapshot.borrow_mut() = snapshot;
                *this.inner.trash.borrow_mut() = trash;
                this.rebuild();
                if conflicts > 0 {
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

    // ---- wiring -----------------------------------------------------------

    fn connect_canvas(&self, canvas: &Canvas) {
        let this = self.clone();
        canvas.set_page_provider(move |name| this.provide_page_dir(name));
        let this = self.clone();
        canvas.set_page_opened_handler(move |path| this.page_opened(path));
        let this = self.clone();
        self.inner
            .toast_undo
            .connect_clicked(move |_| this.undo_delete());
        let this = self.clone();
        self.inner.pages.connect_row_activated(move |_, row| {
            let index = row.index();
            let page = this.selected_section().and_then(|(_, s)| {
                usize::try_from(index)
                    .ok()
                    .and_then(|i| s.pages.get(i).cloned())
            });
            if let Some(page) = page {
                this.inner.canvas.open_page(page.path);
            }
        });
    }

    /// Footer buttons: new notebook and trash under the notebooks, new page
    /// under the pages.
    fn build_footers(&self, left: &gtk4::Box, middle: &gtk4::Box) {
        let this = self.clone();
        let new_nb = menu_button("+ Notebook");
        new_nb.set_hexpand(true);
        let creator = this.clone();
        new_nb.set_popover(Some(&this.name_popover("New notebook", move |name| {
            creator.run(
                move |lib| lib.create_notebook(&name).map(|_| ()),
                "Could not create the notebook",
            );
        })));

        let trash = gtk4::ToggleButton::with_label("Trash");
        let this = self.clone();
        trash.connect_toggled(move |b| {
            this.inner
                .stack
                .set_visible_child_name(if b.is_active() { "trash" } else { "nav" });
        });
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        footer.set_margin_start(4);
        footer.set_margin_end(4);
        footer.append(&new_nb);
        footer.append(&trash);
        left.append(&footer);

        let new_page = menu_button("+ New page");
        let menu = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let import = gtk4::Button::with_label("Import PDF…");
        let exercise = gtk4::Button::with_label("Blank exercise page");
        menu.append(&import);
        menu.append(&exercise);
        let popover = gtk4::Popover::new();
        popover.set_child(Some(&menu));
        new_page.set_popover(Some(&popover));
        let (canvas, pop) = (self.inner.canvas.clone(), popover.clone());
        import.connect_clicked(move |b| {
            pop.popdown();
            crate::toolbar::choose_pdf(b, canvas.clone());
        });
        let (canvas, pop) = (self.inner.canvas.clone(), popover);
        exercise.connect_clicked(move |_| {
            pop.popdown();
            canvas.new_exercise_page();
        });
        new_page.set_margin_start(4);
        new_page.set_margin_end(4);
        middle.append(&new_page);
    }

    // ---- state ------------------------------------------------------------

    fn save_state(&self) {
        let _ = state::save(&self.inner.state_path, &self.inner.state.borrow());
    }

    fn selected_section(&self) -> Option<(Notebook, Section)> {
        let (nb, sec) = self.inner.selected.borrow().clone();
        let snapshot = self.inner.snapshot.borrow();
        let notebook = snapshot
            .notebooks
            .iter()
            .find(|n| Some(&n.id) == nb.as_ref())?;
        let section = notebook
            .sections
            .iter()
            .find(|s| Some(&s.id) == sec.as_ref())?;
        Some((notebook.clone(), section.clone()))
    }

    fn select(&self, notebook: &str, section: &str) {
        *self.inner.selected.borrow_mut() = (Some(notebook.into()), Some(section.into()));
        {
            let mut state = self.inner.state.borrow_mut();
            state.notebook = Some(notebook.into());
            state.section = Some(section.into());
        }
        self.save_state();
        self.rebuild();
    }

    /// A page was opened (or created): remember it and show its section.
    fn page_opened(&self, path: &Path) {
        *self.inner.open.borrow_mut() = Some(path.to_path_buf());
        self.inner.state.borrow_mut().last_page = Some(path.to_path_buf());
        // …/<notebook>/<section>/<page>
        let section = path
            .parent()
            .and_then(|s| Some((s.parent()?.file_name()?, s.file_name()?)));
        if let Some((nb, sec)) = section {
            *self.inner.selected.borrow_mut() = (
                Some(nb.to_string_lossy().into_owned()),
                Some(sec.to_string_lossy().into_owned()),
            );
            let mut state = self.inner.state.borrow_mut();
            state.notebook = Some(nb.to_string_lossy().into_owned());
            state.section = Some(sec.to_string_lossy().into_owned());
        }
        self.save_state();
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
            let result = gio::spawn_blocking(move || (lib.scan(), lib.list_trash())).await;
            this.inner.scanning.set(false);
            if let Ok((snapshot, trash)) = result {
                *this.inner.snapshot.borrow_mut() = snapshot;
                *this.inner.trash.borrow_mut() = trash;
                this.rebuild();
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
        // A selection that no longer exists falls back to the first section.
        let valid = self.selected_section().is_some();
        if !valid {
            let first = snapshot
                .notebooks
                .iter()
                .find_map(|n| n.sections.first().map(|s| (n.id.clone(), s.id.clone())));
            *self.inner.selected.borrow_mut() = match first {
                Some((n, s)) => (Some(n), Some(s)),
                None => (None, None),
            };
        }
        self.rebuild_nav(&snapshot);
        self.rebuild_pages();
        self.rebuild_trash();
    }

    fn rebuild_nav(&self, snapshot: &Snapshot) {
        let list = &self.inner.nav;
        clear(list);
        let selected = self.inner.selected.borrow().clone();
        for nb in &snapshot.notebooks {
            list.append(&self.notebook_row(nb));
            if self.inner.collapsed.borrow().contains(&nb.id) {
                continue;
            }
            for sec in &nb.sections {
                let row = self.section_row(nb, sec);
                list.append(&row);
                if selected.0.as_deref() == Some(&nb.id) && selected.1.as_deref() == Some(&sec.id) {
                    row.add_css_class("selected-row");
                }
            }
        }
    }

    fn rebuild_pages(&self) {
        let list = &self.inner.pages;
        clear(list);
        let query = self.inner.query.borrow().clone();
        if !query.trim().is_empty() {
            let snapshot = self.inner.snapshot.borrow().clone();
            let hits = snapshot.search(&query);
            self.inner
                .section_title
                .set_text(&format!("{} found", hits.len()));
            let open = self.inner.open.borrow().clone();
            for h in hits {
                let nb = &snapshot.notebooks[h.notebook];
                let sec = &nb.sections[h.section];
                let page = &sec.pages[h.page];
                let row = self.page_row(nb, sec, page);
                list.append(&row);
                if open.as_deref() == Some(page.path.as_path()) {
                    list.select_row(row.downcast_ref::<gtk4::ListBoxRow>());
                }
            }
            return;
        }
        let Some((nb, sec)) = self.selected_section() else {
            self.inner.section_title.set_text("");
            return;
        };
        self.inner
            .section_title
            .set_text(&format!("{} › {}", nb.name, sec.name));
        let open = self.inner.open.borrow().clone();
        for page in &sec.pages {
            let row = self.page_row(&nb, &sec, page);
            list.append(&row);
            if open.as_deref() == Some(page.path.as_path()) {
                list.select_row(row.downcast_ref::<gtk4::ListBoxRow>());
            }
        }
    }

    fn rebuild_trash(&self) {
        let list = &self.inner.trash_list;
        clear(list);
        let items = self.inner.trash.borrow().clone();
        if items.is_empty() {
            list.append(&label("Nothing deleted"));
        }
        for item in items {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            text.set_hexpand(true);
            text.append(&label(&item.name));
            let kind = match item.kind {
                crate::store::ItemKind::Notebook => "notebook",
                crate::store::ItemKind::Section => "section",
                crate::store::ItemKind::Page => "page",
            };
            let from = item.origin.replace('/', " › ");
            let small = label(&format!("{kind} · {from}"));
            small.add_css_class("dim-label");
            small.add_css_class("caption");
            text.append(&small);
            row.append(&text);
            let restore = gtk4::Button::with_label("Restore");
            let (this, id) = (self.clone(), item.id.clone());
            restore.connect_clicked(move |_| {
                let id = id.clone();
                this.run(move |lib| lib.restore(&id).map(|_| ()), "Could not restore");
            });
            row.append(&restore);
            list.append(&row);
        }
    }

    // ---- rows -------------------------------------------------------------

    fn notebook_row(&self, nb: &Notebook) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        row.add_css_class("nav-notebook");
        row.add_css_class(&colour_class(&nb.id));
        let collapsed = self.inner.collapsed.borrow().contains(&nb.id);
        let toggle = gtk4::Button::with_label(if collapsed { "▸" } else { "▾" });
        toggle.add_css_class("flat");
        let (this, id) = (self.clone(), nb.id.clone());
        toggle.connect_clicked(move |_| {
            {
                let mut c = this.inner.collapsed.borrow_mut();
                if !c.remove(&id) {
                    c.insert(id.clone());
                }
            }
            this.rebuild();
        });
        row.append(&toggle);
        let name = label(&format!(
            "{}{}",
            nb.name,
            if nb.damaged { " ⚠" } else { "" }
        ));
        name.add_css_class("title");
        name.set_hexpand(true);
        row.append(&name);

        let path = nb.path.clone();
        let rename: PromptFn = {
            let (this, path) = (self.clone(), path.clone());
            Rc::new(move |name| {
                let path = path.clone();
                this.run(
                    move |lib| lib.rename_notebook(&path, &name),
                    "Could not rename",
                );
            })
        };
        let new_section: PromptFn = {
            let (this, path) = (self.clone(), path.clone());
            Rc::new(move |name| {
                let path = path.clone();
                this.run(
                    move |lib| lib.create_section(&path, &name).map(|_| ()),
                    "Could not create the section",
                );
            })
        };
        let this = self.clone();
        row.append(&self.menu(
            vec![
                ("Rename", nb.name.clone(), rename),
                ("New section", String::new(), new_section),
            ],
            None,
            vec![("Delete", Box::new(move || this.delete(&path)))],
        ));
        let id = drag_id(&["nb", &nb.id]);
        row.append(&self.handle(&id));
        self.drop_target(&row, &id);
        row
    }

    fn section_row(&self, nb: &Notebook, sec: &Section) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        row.add_css_class("nav-section");
        row.add_css_class(&colour_class(&nb.id));
        let button = gtk4::Button::with_label(&format!(
            "{}{}",
            sec.name,
            if sec.damaged { " ⚠" } else { "" }
        ));
        button.add_css_class("flat");
        button.set_hexpand(true);
        if let Some(l) = button.child().and_downcast::<gtk4::Label>() {
            l.set_xalign(0.0);
            l.set_ellipsize(pango::EllipsizeMode::End);
        }
        let (this, n, s) = (self.clone(), nb.id.clone(), sec.id.clone());
        button.connect_clicked(move |_| this.select(&n, &s));
        row.append(&button);

        let path = sec.path.clone();
        let rename: PromptFn = {
            let (this, path) = (self.clone(), path.clone());
            Rc::new(move |name| {
                let path = path.clone();
                this.run(
                    move |lib| lib.rename_section(&path, &name),
                    "Could not rename",
                );
            })
        };
        let this = self.clone();
        row.append(&self.menu(
            vec![("Rename", sec.name.clone(), rename)],
            None,
            vec![("Delete", Box::new(move || this.delete(&path)))],
        ));
        let id = drag_id(&["sec", &nb.id, &sec.id]);
        row.append(&self.handle(&id));
        self.drop_target(&row, &id);
        row
    }

    fn page_row(&self, nb: &Notebook, sec: &Section, page: &PageEntry) -> gtk4::ListBoxRow {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        text.set_hexpand(true);
        text.append(&label(&format!(
            "{}{}",
            page.title,
            if page.damaged { " ⚠" } else { "" }
        )));
        let kind = match page.kind {
            PageKind::Deck => "Lecture",
            PageKind::Free => "Exercise",
            PageKind::Unknown => "Unreadable",
        };
        let small = label(&match &page.date {
            Some(d) => format!("{d} · {kind}"),
            None => kind.to_string(),
        });
        small.add_css_class("dim-label");
        small.add_css_class("caption");
        text.append(&small);
        row.append(&text);

        let path = page.path.clone();
        let rename: PromptFn = {
            let (this, path) = (self.clone(), path.clone());
            Rc::new(move |title| this.rename_page(&path, &title))
        };
        // Every section is a place the page can be moved to.
        let mut targets: Vec<MoveTarget> = Vec::new();
        for book in &self.inner.snapshot.borrow().notebooks {
            for target in &book.sections {
                let (this, page, to) = (self.clone(), path.clone(), target.path.clone());
                targets.push((
                    format!("{} › {}", book.name, target.name),
                    Box::new(move || this.move_page(&page, &to)),
                ));
            }
        }
        let this = self.clone();
        row.append(&self.menu(
            vec![("Rename", page.title.clone(), rename)],
            Some(targets),
            vec![("Delete", Box::new(move || this.delete(&path)))],
        ));
        let id = drag_id(&["pg", &nb.id, &sec.id, &page.id]);
        row.append(&self.handle(&id));
        self.drop_target(&row, &id);
        let list_row = gtk4::ListBoxRow::new();
        list_row.set_child(Some(&row));
        list_row
    }

    // ---- menus and prompts -----------------------------------------------

    /// A popover with an entry: `ok` is called with the trimmed text.
    fn name_popover(&self, title: &str, ok: impl Fn(String) + 'static) -> gtk4::Popover {
        let popover = gtk4::Popover::new();
        let (content, entry) = prompt_content(title, "", Rc::new(ok), &popover);
        popover.set_child(Some(&content));
        popover.connect_show(move |_| {
            entry.grab_focus();
        });
        popover
    }

    /// The ⋯ button of a row. Its popover lists the prompts (each opens a
    /// name field in place), "Move to…" if there are targets (opens a list of
    /// them) and plain actions.
    fn menu(
        &self,
        prompts: Vec<(&str, String, PromptFn)>,
        move_to: Option<Vec<MoveTarget>>,
        actions: Vec<(&str, Action)>,
    ) -> gtk4::MenuButton {
        let button = menu_button("⋯");
        button.add_css_class("row-action");
        let popover = gtk4::Popover::new();
        let items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        popover.set_child(Some(&items));
        button.set_popover(Some(&popover));
        // Closing the popover always returns it to the item list.
        {
            let items = items.clone();
            popover.connect_closed(move |p| p.set_child(Some(&items)));
        }
        for (text, initial, ok) in prompts {
            let item = gtk4::Button::with_label(text);
            let (pop, title) = (popover.clone(), text.to_string());
            item.connect_clicked(move |_| {
                let (content, entry) = prompt_content(&title, &initial, ok.clone(), &pop);
                pop.set_child(Some(&content));
                entry.grab_focus();
            });
            items.append(&item);
        }
        if let Some(targets) = move_to {
            let item = gtk4::Button::with_label("Move to…");
            let pop = popover.clone();
            let targets = Rc::new(targets);
            item.connect_clicked(move |_| {
                let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                for (i, (name, _)) in targets.iter().enumerate() {
                    let target = gtk4::Button::with_label(name);
                    let (pop, targets) = (pop.clone(), targets.clone());
                    target.connect_clicked(move |_| {
                        pop.popdown();
                        (targets[i].1)();
                    });
                    list.append(&target);
                }
                pop.set_child(Some(&list));
            });
            items.append(&item);
        }
        for (text, action) in actions {
            let item = gtk4::Button::with_label(text);
            let pop = popover.clone();
            item.connect_clicked(move |_| {
                pop.popdown();
                action();
            });
            items.append(&item);
        }
        button
    }

    // ---- drag and drop ----------------------------------------------------

    fn handle(&self, id: &str) -> gtk4::Label {
        let handle = gtk4::Label::new(Some("≡"));
        handle.add_css_class("row-action");
        handle.set_margin_start(6);
        handle.set_margin_end(6);
        let source = gtk4::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let id = id.to_string();
        source
            .connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id.to_value())));
        handle.add_controller(source);
        handle
    }

    fn drop_target(&self, row: &gtk4::Box, target_id: &str) {
        let target = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let (this, target_id) = (self.clone(), target_id.to_string());
        target.connect_drop(move |_, value, _, _| match value.get::<String>() {
            Ok(dragged) => this.reorder(&dragged, &target_id),
            Err(_) => false,
        });
        row.add_controller(target);
    }

    /// Move `dragged` to where `target` is, if they are siblings.
    fn reorder(&self, dragged: &str, target: &str) -> bool {
        let d: Vec<&str> = dragged.split('|').collect();
        let t: Vec<&str> = target.split('|').collect();
        let snapshot = self.inner.snapshot.borrow().clone();
        let moved = crate::library::move_id;
        match (d.as_slice(), t.as_slice()) {
            (["nb", from], ["nb", to]) if from != to => {
                let ids = snapshot.notebooks.iter().map(|n| n.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    self.run(
                        move |lib| lib.reorder_notebooks(&order),
                        "Could not reorder",
                    );
                }
                true
            }
            (["sec", nb, from], ["sec", nb2, to]) if nb == nb2 && from != to => {
                let Some(book) = snapshot.notebooks.iter().find(|n| n.id == *nb) else {
                    return false;
                };
                let ids = book.sections.iter().map(|s| s.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    let path = book.path.clone();
                    self.run(
                        move |lib| lib.reorder_sections(&path, &order),
                        "Could not reorder",
                    );
                }
                true
            }
            (["pg", nb, sec, from], ["pg", nb2, sec2, to])
                if nb == nb2 && sec == sec2 && from != to =>
            {
                let Some(section) = snapshot
                    .notebooks
                    .iter()
                    .find(|n| n.id == *nb)
                    .and_then(|n| n.sections.iter().find(|s| s.id == *sec))
                else {
                    return false;
                };
                let ids = section.pages.iter().map(|p| p.id.clone()).collect();
                if let Some(order) = moved(ids, from, to) {
                    let path = section.path.clone();
                    self.run(
                        move |lib| lib.reorder_pages(&path, &order),
                        "Could not reorder",
                    );
                }
                true
            }
            _ => false,
        }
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
            self.inner.canvas.save_blocking();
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
                self.inner.canvas.close_page();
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

    fn undo_delete(&self) {
        let Some(id) = self.inner.undo_id.borrow_mut().take() else {
            return;
        };
        self.inner.toast.set_reveal_child(false);
        self.run(move |lib| lib.restore(&id).map(|_| ()), "Could not restore");
    }

    fn show_toast(&self, text: &str, undo: Option<String>) {
        let inner = &self.inner;
        inner.toast_label.set_text(text);
        inner.toast_undo.set_visible(undo.is_some());
        *inner.undo_id.borrow_mut() = undo;
        inner.toast.set_reveal_child(true);
        if let Some(id) = inner.toast_timer.borrow_mut().take() {
            id.remove();
        }
        let this = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_secs(TOAST_SECS), move || {
            *this.inner.toast_timer.borrow_mut() = None;
            this.inner.toast.set_reveal_child(false);
            this.inner.undo_id.borrow_mut().take();
        });
        *inner.toast_timer.borrow_mut() = Some(id);
    }
}

/// The content of a name prompt: a title, an entry and an OK button.
fn prompt_content(
    title: &str,
    initial: &str,
    ok: PromptFn,
    popover: &gtk4::Popover,
) -> (gtk4::Box, gtk4::Entry) {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    content.append(&label(title));
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_max_length(100);
    content.append(&entry);
    let button = gtk4::Button::with_label("OK");
    content.append(&button);
    let submit = {
        let (entry, popover) = (entry.clone(), popover.clone());
        move || {
            let text = entry.text().trim().to_string();
            if !text.is_empty() {
                popover.popdown();
                ok(text);
            }
        }
    };
    let again = submit.clone();
    button.connect_clicked(move |_| again());
    entry.connect_activate(move |_| submit());
    (content, entry)
}

/// Renders the whole window offscreen to a PNG, with sample content:
/// `SNOTES_SHOT_OUT=out.png SNOTES_NON_UNIQUE=1 GDK_BACKEND=broadway \
///  BROADWAY_DISPLAY=:7 cargo test --features gui window_screenshot -- --ignored`
#[cfg(test)]
mod screenshot {
    use super::*;
    use crate::free::FreeSession;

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
        gtk4::init().unwrap();
        let root = std::env::temp_dir().join(format!("snotes-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let lib = Library::new(&root);
        let fys = lib.create_notebook("FYS230").unwrap();
        let lectures = lib.create_section(&fys, "Lectures").unwrap();
        let exercises = lib.create_section(&fys, "Exercises").unwrap();
        lib.create_notebook("INF230 Datahåndtering").unwrap();
        for (dir, title) in [
            (lectures.join("2026-10-12-phasors"), "Phasors"),
            (lectures.join("2026-10-14-waves"), "Waves and interference"),
            (exercises.join("2026-10-15-set-1"), "Exercise set 1"),
        ] {
            FreeSession::create(&dir, Some(title.into())).unwrap();
        }
        let deleted = lectures.join("2026-10-01-old");
        FreeSession::create(&deleted, Some("Old lecture".into())).unwrap();
        lib.delete(&deleted, 1_793_000_000).unwrap();

        let canvas = Canvas::new();
        crate::load_style();
        let sidebar = Sidebar::new(lib, &canvas);
        let bar = crate::toolbar::build(&canvas, || {});
        let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        body.append(sidebar.widget());
        body.append(&canvas);
        let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        layout.append(&bar);
        layout.append(&body);
        layout.append(sidebar.toast_widget());
        let window = gtk4::Window::builder()
            .default_width(1200)
            .default_height(750)
            .child(&layout)
            .build();
        window.present();
        sidebar.start(Some(lectures.join("2026-10-14-waves")));
        spin(3000);
        if std::env::var_os("SNOTES_SHOT_TRASH").is_some() {
            sidebar.inner.stack.set_visible_child_name("trash");
            sidebar.show_toast("Deleted “Old lecture”", Some("x".into()));
            spin(500);
        }
        let (w, h) = (layout.width() as f32, layout.height() as f32);
        let paintable = gtk4::WidgetPaintable::new(Some(&layout));
        let snapshot = gtk4::Snapshot::new();
        paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
        let node = snapshot.to_node().expect("something was drawn");
        let renderer = window.native().unwrap().renderer().unwrap();
        renderer
            .render_texture(&node, None)
            .save_to_png(std::env::var("SNOTES_SHOT_OUT").unwrap())
            .unwrap();
        let _ = std::fs::remove_dir_all(root);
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
    fn sidebar_operations_keep_the_open_page_and_the_library_in_step() {
        gtk4::init().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        let root = tmp.path().join("lib");
        let lib = Library::new(&root);
        let nb = lib.create_notebook("FYS230").unwrap();
        let lectures = lib.create_section(&nb, "Lectures").unwrap();
        let exercises = lib.create_section(&nb, "Exercises").unwrap();
        let page = lectures.join("2026-10-12-phasors");
        FreeSession::create(&page, Some("Phasors".into())).unwrap();

        let canvas = Canvas::new();
        crate::load_style();
        let sidebar = Sidebar::new(lib, &canvas);
        let window = gtk4::Window::builder()
            .default_width(1000)
            .default_height(700)
            .child(&canvas)
            .build();
        window.present();
        sidebar.start(Some(page.clone()));
        spin(1500);
        assert_eq!(canvas.page_path(), Some(page.clone()), "the page opened");
        let selected = sidebar.inner.selected.borrow().clone();
        assert_eq!(selected, (Some("fys230".into()), Some("lectures".into())));

        // Rename while open: the title changes on disk and a later save keeps it.
        sidebar.rename_page(&page, "Fasorer");
        spin(800);
        assert_eq!(title(&page).as_deref(), Some("Fasorer"));
        canvas.save_blocking();
        assert_eq!(title(&page).as_deref(), Some("Fasorer"));

        // Move while open: the folder moves and the page is reopened there.
        sidebar.move_page(&page, &exercises);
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
            sidebar.inner.toast.reveals_child(),
            "the undo toast is shown"
        );

        // Undo brings it back where it was.
        sidebar.undo_delete();
        spin(1000);
        assert!(moved.is_dir(), "restored");
        assert!(sidebar.inner.trash.borrow().is_empty());
        assert_eq!(title(&moved).as_deref(), Some("Fasorer"));

        // New pages go into the selected section, titled and dated.
        sidebar.select("fys230", "lectures");
        let dir = sidebar.provide_page_dir("Waves").unwrap();
        assert_eq!(dir.parent(), Some(lectures.as_path()));
        assert!(dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("-waves"));
    }
}
