//! Puts the window together: the navigator beside the page, the header bar
//! above it, the status chip, the zoom pill and the toasts.

use crate::canvas::Canvas;
use crate::library::Library;
use crate::sidebar::Sidebar;
use crate::state::{self, Appearance};
use crate::toolbar::{self, Header};
use adw::prelude::*;
use gtk4::{gio, glib, pango};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Below this window width the pen presets and colour dots fold into one
/// button. The unfolded centre of the header is about 770 px wide and has to
/// fit beside the 250 to 300 px navigator and the undo, redo and menu buttons.
const COMPACT_BELOW: f64 = 1280.0;
/// Below this window width the navigator slides over the page instead of
/// sitting beside it.
const OVERLAY_BELOW: f64 = 860.0;
/// The narrowest and lowest the window can be made.
pub const MIN_SIZE: (i32, i32) = (620, 400);

/// The window's content and the parts other code needs to reach.
pub struct Parts {
    /// Everything inside the window.
    pub content: adw::ToastOverlay,
    pub canvas: Canvas,
    pub sidebar: Sidebar,
    split: adw::OverlaySplitView,
    pub notes: adw::OverlaySplitView,
    header: Rc<Header>,
}

fn scheme(appearance: Appearance) -> adw::ColorScheme {
    match appearance {
        Appearance::System => adw::ColorScheme::Default,
        Appearance::Light => adw::ColorScheme::ForceLight,
        Appearance::Dark => adw::ColorScheme::ForceDark,
    }
}

/// Build the content of the window around the library at `lib`.
pub fn assemble(lib: Library) -> Parts {
    crate::load_style();
    let canvas = Canvas::new();
    canvas.set_focusable(true);
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    let toasts = adw::ToastOverlay::new();
    let root = lib.root().to_path_buf();
    let sidebar = Sidebar::new(lib, &canvas, &toasts);
    toasts.insert_action_group(
        "obsidian",
        Some(&obsidian_actions(root.clone(), &canvas, &sidebar)),
    );

    let style = adw::StyleManager::default();
    style.set_color_scheme(scheme(sidebar.appearance()));
    let theme = |root: &adw::ToastOverlay, dark| {
        if dark {
            root.add_css_class("midnight");
        } else {
            root.remove_css_class("midnight");
        }
    };
    toasts.add_css_class("snotes");
    theme(&toasts, style.is_dark());
    canvas.set_dark(style.is_dark());
    canvas.set_pointer_draw(sidebar.pointer_draw());

    canvas.set_paper_pattern(sidebar.paper_pattern());
    canvas.set_ink_settings(sidebar.ink_settings());
    // Transcription is opt-in; without a key it is told once and stays idle.
    let key_warned = Rc::new(std::cell::Cell::new(false));
    let set_transcribe = Rc::new({
        let sidebar = sidebar.clone();
        let canvas = canvas.clone();
        move |on: bool| {
            canvas.set_transcribe(on);
            if on && !key_warned.get() {
                if let Some(e) = crate::transcribe::configuration_error() {
                    key_warned.set(true);
                    sidebar.toast(&e);
                }
            }
        }
    });
    set_transcribe(sidebar.transcribe());

    let header = Rc::new(toolbar::build(
        &canvas,
        style.is_dark(),
        toolbar::Initial {
            appearance: sidebar.appearance(),
            pointer_draw: sidebar.pointer_draw(),
            pens: toolbar::PenPrefs {
                presets: sidebar.pen_presets(),
                custom: sidebar.custom_colour(),
            },
            paper: sidebar.paper_pattern(),
            ink: sidebar.ink_settings(),
            transcribe: sidebar.transcribe(),
        },
        toolbar::Changes {
            appearance: Rc::new({
                let sidebar = sidebar.clone();
                move |appearance| {
                    sidebar.set_appearance(appearance);
                    adw::StyleManager::default().set_color_scheme(scheme(appearance));
                }
            }),
            pointer_draw: Rc::new({
                let sidebar = sidebar.clone();
                let canvas = canvas.clone();
                move |on| {
                    sidebar.set_pointer_draw(on);
                    canvas.set_pointer_draw(on);
                }
            }),
            pens: Rc::new({
                let sidebar = sidebar.clone();
                move |prefs| sidebar.set_pens(prefs.presets, prefs.custom)
            }),
            paper: Rc::new({
                let sidebar = sidebar.clone();
                let canvas = canvas.clone();
                move |paper| {
                    sidebar.set_paper_pattern(paper);
                    canvas.set_paper_pattern(paper);
                }
            }),
            ink: Rc::new({
                let sidebar = sidebar.clone();
                let canvas = canvas.clone();
                move |ink| {
                    sidebar.set_ink_settings(ink);
                    canvas.set_ink_settings(ink);
                }
            }),
            transcribe: Rc::new({
                let sidebar = sidebar.clone();
                move |on| {
                    sidebar.set_transcribe(on);
                    set_transcribe(on);
                }
            }),
        },
    ));
    style.connect_dark_notify(glib::clone!(
        #[weak]
        canvas,
        #[weak]
        header,
        #[weak]
        toasts,
        move |style| {
            theme(&toasts, style.is_dark());
            canvas.set_dark(style.is_dark());
            header.set_dark(style.is_dark());
        }
    ));

    // Quiet status chip (Saved, Exporting…) over the page's bottom-left corner.
    let status = gtk4::Label::new(None);
    status.add_css_class("snotes-status");
    status.set_halign(gtk4::Align::Start);
    status.set_valign(gtk4::Align::End);
    status.set_ellipsize(pango::EllipsizeMode::Start);
    status.set_max_width_chars(40);
    status.set_can_target(false);
    status.set_visible(false);
    canvas.set_status_handler(glib::clone!(
        #[weak]
        status,
        move |message| {
            status.set_text(message);
            status.set_visible(!message.is_empty());
        }
    ));

    let over = gtk4::Overlay::new();
    over.add_css_class("paper-frame");
    over.set_overflow(gtk4::Overflow::Hidden);
    over.set_child(Some(&canvas));
    over.add_overlay(&status);
    over.add_overlay(&zoom_pill(&canvas));
    over.add_overlay(&crate::selection_bar::build(
        &canvas,
        header.custom_colour.clone(),
    ));

    let content = adw::ToolbarView::new();
    let strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    strip.add_css_class("tab-strip");
    strip.append(&sidebar.tabs());
    let import = gtk4::Button::from_icon_name("document-open-symbolic");
    import.add_css_class("flat");
    import.set_tooltip_text(Some("Import a lecture PDF (Ctrl+O)"));
    import.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |button| toolbar::choose_pdf(button, canvas.clone())
    ));
    let text = gtk4::Button::from_icon_name("insert-text-symbolic");
    text.add_css_class("flat");
    text.set_tooltip_text(Some("Add or edit a text box (T)"));
    text.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.text_box()
    ));
    strip.append(&text);
    strip.append(&import);
    content.add_top_bar(&header.bar);
    content.add_top_bar(&strip);
    let notes = crate::panel::build(&canvas, root, &strip, &over);
    content.set_content(Some(&notes));

    let split = adw::OverlaySplitView::new();
    split.set_sidebar(Some(sidebar.widget()));
    split.set_content(Some(&content));
    split.set_min_sidebar_width(250.0);
    split.set_max_sidebar_width(300.0);
    split.set_show_sidebar(!sidebar.hidden());
    split
        .bind_property("show-sidebar", &header.sidebar_toggle, "active")
        .bidirectional()
        .sync_create()
        .build();
    split.connect_show_sidebar_notify({
        let sidebar = sidebar.clone();
        move |split| {
            // Closing the overlay on a narrow window is not "hide it for good".
            if !split.is_collapsed() {
                sidebar.set_hidden(!split.shows_sidebar());
            }
        }
    });

    toasts.set_child(Some(&split));
    Parts {
        content: toasts,
        canvas,
        sidebar,
        split,
        notes,
        header,
    }
}

impl Parts {
    /// The header's shapes button.
    #[cfg(test)]
    pub fn shapes_button(&self) -> gtk4::MenuButton {
        self.header.shapes.clone()
    }

    /// What changes on narrow windows; add these to the window.
    pub fn breakpoints(&self) -> Vec<adw::Breakpoint> {
        let narrower = |width: f64| {
            adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                adw::LengthUnit::Sp,
            ))
        };
        let fold = |bp: &adw::Breakpoint| {
            let header = self.header.clone();
            bp.connect_apply(move |_| header.set_compact(true));
            let header = self.header.clone();
            bp.connect_unapply(move |_| header.set_compact(false));
        };
        let compact = narrower(COMPACT_BELOW);
        fold(&compact);
        // The last breakpoint that matches wins, so this one repeats the fold.
        let overlay = narrower(OVERLAY_BELOW);
        fold(&overlay);
        overlay.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        let narrow_notes = narrower(1100.);
        fold(&narrow_notes);
        for bp in [&narrow_notes, &overlay] {
            bp.add_setter(&self.notes, "collapsed", Some(&true.to_value()));
        }
        vec![compact, narrow_notes, overlay]
    }

    pub fn toggle_sidebar(&self) {
        self.split.set_show_sidebar(!self.split.shows_sidebar());
    }
}

/// What an Obsidian menu entry exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObsidianScope {
    /// The open page.
    Page,
    /// Every page of the notebook picked in the sidebar.
    Notebook,
}

/// The main menu's Obsidian entries: `obsidian.page`, `obsidian.notebook`
/// and `obsidian.choose`. Without a vault folder (or when it is gone) the
/// export first asks for one and remembers it for this machine.
fn obsidian_actions(root: PathBuf, canvas: &Canvas, sidebar: &Sidebar) -> gio::SimpleActionGroup {
    let settings_path = state::export_settings_path();
    let vault = Rc::new(RefCell::new(
        state::load_export_settings(&settings_path).obsidian_vault,
    ));
    let group = gio::SimpleActionGroup::new();
    let entries = [
        ("page", Some(ObsidianScope::Page)),
        ("notebook", Some(ObsidianScope::Notebook)),
        ("choose", None),
    ];
    for (name, scope) in entries {
        let action = gio::SimpleAction::new(name, None);
        let (root, vault, sidebar) = (root.clone(), vault.clone(), sidebar.clone());
        let settings_path = settings_path.clone();
        action.connect_activate(glib::clone!(
            #[weak]
            canvas,
            move |_, _| {
                if scope.is_some() && !canvas.save_blocking() {
                    return;
                }
                let page = canvas.page_path();
                if scope == Some(ObsidianScope::Page) && page.is_none() {
                    sidebar.toast("Nothing to export: open a page first");
                    return;
                }
                let export = {
                    let (root, sidebar) = (root.clone(), sidebar.clone());
                    move |vault: PathBuf| {
                        if let Some(scope) = scope {
                            export_to_obsidian(
                                scope,
                                vault,
                                root.clone(),
                                page.clone(),
                                sidebar.clone(),
                            );
                        }
                    }
                };
                let known = vault.borrow().clone().filter(|v| v.is_dir());
                match known {
                    Some(v) if scope.is_some() => export(v),
                    _ => {
                        let (vault, sidebar, settings_path) =
                            (vault.clone(), sidebar.clone(), settings_path.clone());
                        choose_vault(&canvas, known, move |chosen| {
                            *vault.borrow_mut() = Some(chosen.clone());
                            let settings = state::ExportSettings {
                                obsidian_vault: Some(chosen.clone()),
                                ..state::ExportSettings::default()
                            };
                            if let Err(e) = state::save_export_settings(&settings_path, &settings) {
                                sidebar.toast(&format!("Cannot remember the vault folder: {e}"));
                            }
                            if scope.is_none() {
                                sidebar.toast(&format!(
                                    "Notes will be exported to {}",
                                    chosen.join(crate::obsidian::VAULT_DIR).display()
                                ));
                            }
                            export(chosen);
                        });
                    }
                }
            }
        ));
        group.add_action(&action);
    }
    group
}

/// Ask for the Obsidian vault folder.
fn choose_vault(
    near: &impl IsA<gtk4::Widget>,
    current: Option<PathBuf>,
    then: impl Fn(PathBuf) + 'static,
) {
    let dialog = gtk4::FileDialog::new();
    dialog.set_title("Choose your Obsidian vault folder");
    if let Some(dir) = current {
        dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
    }
    let window = near.root().and_downcast::<gtk4::Window>();
    dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |result| {
        if let Some(path) = result.ok().and_then(|f| f.path()) {
            then(path);
        }
    });
}

/// Write the notes on a worker and say how it went in a toast.
fn export_to_obsidian(
    scope: ObsidianScope,
    vault: PathBuf,
    root: PathBuf,
    page: Option<PathBuf>,
    sidebar: Sidebar,
) {
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || -> Result<String, String> {
            match scope {
                ObsidianScope::Page => {
                    let page = page.ok_or("Nothing to export: open a page first")?;
                    crate::obsidian::export_page(&page, &vault)?;
                    Ok("Exported to Obsidian".to_string())
                }
                ObsidianScope::Notebook => {
                    let notebook = current_notebook(&root, page.as_deref())
                        .ok_or("Pick a notebook in the sidebar first")?;
                    let report = crate::obsidian::export_notebook(&notebook, &vault)?;
                    let pages = match report.written {
                        1 => "1 page".to_string(),
                        n => format!("{n} pages"),
                    };
                    Ok(if report.failed.is_empty() {
                        format!("Exported {pages} to Obsidian")
                    } else {
                        format!(
                            "Exported {pages} to Obsidian; {} failed: {}",
                            report.failed.len(),
                            report.failed.join("; ")
                        )
                    })
                }
            }
        })
        .await;
        sidebar.toast(&match result {
            Ok(Ok(message)) => message,
            Ok(Err(e)) => format!("Obsidian export failed: {e}"),
            Err(_) => "Obsidian export failed: internal error".into(),
        });
    });
}

/// The notebook picked in the sidebar (it keeps that in the UI state), else
/// the open page's notebook. Reads files: call it on a worker.
fn current_notebook(root: &Path, page: Option<&Path>) -> Option<PathBuf> {
    let is_notebook = |p: &Path| p.join("notebook.json").is_file();
    state::load(&state::state_path())
        .notebook
        .filter(|id| crate::store::is_valid_id(id))
        .map(|id| root.join(id))
        .filter(|p| is_notebook(p))
        .or_else(|| {
            page.and_then(Path::parent)
                .and_then(Path::parent)
                .filter(|p| is_notebook(p))
                .map(Path::to_path_buf)
        })
}

/// Zoom out, fit to width and zoom in, floating over the page's corner.
fn zoom_pill(canvas: &Canvas) -> gtk4::Box {
    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    pill.add_css_class("snotes-zoom");
    pill.set_halign(gtk4::Align::End);
    pill.set_valign(gtk4::Align::End);
    type Step = fn(&Canvas);
    let steps: [(&str, &str, Step); 3] = [
        ("zoom-out-symbolic", "Zoom out (Ctrl+−)", |c| {
            c.zoom_step(0.8)
        }),
        (
            "zoom-fit-best-symbolic",
            "Fit the page to the window width (Ctrl+0)",
            Canvas::fit_view,
        ),
        ("zoom-in-symbolic", "Zoom in (Ctrl++)", |c| {
            c.zoom_step(1.25)
        }),
    ];
    for (icon, tip, step) in steps {
        let button = gtk4::Button::from_icon_name(icon);
        button.add_css_class("flat");
        button.add_css_class("circular");
        button.set_tooltip_text(Some(tip));
        button.connect_clicked(glib::clone!(
            #[weak]
            canvas,
            move |_| step(&canvas)
        ));
        pill.append(&button);
    }
    pill
}

/// The application window, with shortcuts and save-on-close.
pub fn build(app: &adw::Application, lib: Library) -> (adw::ApplicationWindow, Rc<Parts>) {
    let parts = Rc::new(assemble(lib));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("SnoteS")
        .default_width(1200)
        .default_height(750)
        .width_request(MIN_SIZE.0)
        .height_request(MIN_SIZE.1)
        .content(&parts.content)
        .build();
    for bp in parts.breakpoints() {
        window.add_breakpoint(bp);
    }
    parts.sidebar.watch_window(window.upcast_ref());

    let keys = gtk4::EventControllerKey::new();
    keys.connect_key_pressed({
        let parts = parts.clone();
        move |keys, key, _, modifiers| {
            use gtk4::gdk::Key;
            let canvas = &parts.canvas;
            let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            // In a text field these keys edit the text.
            let typing = keys
                .widget()
                .and_then(|w| w.downcast::<gtk4::Window>().ok())
                .and_then(|w| gtk4::prelude::GtkWindowExt::focus(&w))
                .is_some_and(|f| f.is::<gtk4::Text>() || f.is::<gtk4::TextView>());
            let ink = canvas.has_ink_selection();
            match key {
                Key::j | Key::J if ctrl => {
                    parts.notes.set_show_sidebar(!parts.notes.shows_sidebar())
                }
                Key::k | Key::K if ctrl => {
                    parts.split.set_show_sidebar(true);
                    parts.sidebar.focus_search();
                }
                Key::n | Key::N if ctrl => canvas.new_exercise_page(),
                Key::o | Key::O if ctrl => toolbar::choose_pdf(canvas, canvas.clone()),
                _ if typing => return glib::Propagation::Proceed,
                Key::t | Key::T if !ctrl => canvas.text_box(),
                Key::_1 | Key::_2 | Key::_3 | Key::_4 if !ctrl => {
                    (parts.header.preset)(key.to_unicode().unwrap() as usize - '1' as usize);
                }
                Key::b | Key::B if ctrl => parts.toggle_sidebar(),
                Key::v | Key::V if ctrl && !typing => canvas.paste(true),
                Key::c | Key::C if ctrl && !typing && ink => canvas.copy_ink_selection(false),
                Key::x | Key::X if ctrl && !typing && ink => canvas.copy_ink_selection(true),
                Key::d | Key::D if ctrl && !typing && ink => canvas.duplicate_ink_selection(),
                Key::z | Key::Z if ctrl && shift => canvas.redo(),
                Key::z | Key::Z if ctrl => canvas.undo(),
                Key::y | Key::Y if ctrl => canvas.redo(),
                Key::plus | Key::equal | Key::KP_Add if ctrl => canvas.zoom_step(1.25),
                Key::minus | Key::KP_Subtract if ctrl => canvas.zoom_step(0.8),
                Key::_0 | Key::KP_0 if ctrl => canvas.fit_view(),
                Key::Delete | Key::BackSpace if !typing => canvas.delete_any_selection(),
                Key::Escape if !typing && ink => canvas.release_ink_selection(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    });
    window.add_controller(keys);
    window.connect_close_request({
        let parts = parts.clone();
        move |_| {
            if parts.canvas.save_blocking() {
                glib::Propagation::Proceed
            } else {
                parts
                    .sidebar
                    .toast("Could not save. Your page is still open. Check the disk and retry.");
                glib::Propagation::Stop
            }
        }
    });
    (window, parts)
}
