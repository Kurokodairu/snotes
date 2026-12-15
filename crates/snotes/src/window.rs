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

/// Below this window width the navigator slides over the page instead of
/// sitting beside it.
const OVERLAY_BELOW: f64 = 860.0;
/// Sidebar width when the user never dragged it, and the range a drag
/// may set (logical pixels).
const SIDEBAR_WIDTH: u32 = 300;
const SIDEBAR_MIN: u32 = 220;
const SIDEBAR_MAX: u32 = 520;
/// The sidebar never takes more than this share of the window, so a narrow
/// window keeps most of its width for the page whatever width was saved.
const SIDEBAR_SHARE: f64 = 0.4;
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
    let tabs = sidebar.tabs();
    tabs.add_css_class("tab-strip");
    header.bar.pack_start(&tabs);
    header
        .bar
        .set_title_widget(Some(&gtk4::Box::new(gtk4::Orientation::Horizontal, 0)));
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
    header.palette.append(&text);
    strip.append(&import);
    content.add_top_bar(&header.bar);
    header.bar.pack_end(&strip);
    let notes = crate::panel::build(&canvas, root, &strip, &over);
    floating_palette(&over, &canvas, &header, &sidebar);
    content.set_content(Some(&notes));

    let split = adw::OverlaySplitView::new();
    // The sidebar with a resize handle on its right edge.
    let side = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    side.append(sidebar.widget());
    sidebar.widget().set_hexpand(true);
    let handle = sidebar_handle(&split, &sidebar);
    side.append(&handle);
    split.set_sidebar(Some(&side));
    split.set_content(Some(&content));
    // Width is min(saved width, share of the window), but not below the
    // minimum; the split view computes it, so window resizes need no code.
    split.set_sidebar_width_unit(adw::LengthUnit::Px);
    split.set_sidebar_width_fraction(SIDEBAR_SHARE);
    split.set_min_sidebar_width(SIDEBAR_MIN as f64);
    set_sidebar_width(&split, sidebar.width().unwrap_or(SIDEBAR_WIDTH));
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

fn set_sidebar_width(split: &adw::OverlaySplitView, width: u32) {
    split.set_max_sidebar_width(width.clamp(SIDEBAR_MIN, SIDEBAR_MAX) as f64);
}

/// The sidebar's right edge: drag it with mouse, finger or pen to resize,
/// double-click or double-tap to go back to the default width, or focus it
/// and use the arrow keys (Home resets). The chosen width is saved.
fn sidebar_handle(split: &adw::OverlaySplitView, sidebar: &Sidebar) -> gtk4::Widget {
    let handle = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .width_request(16)
        .vexpand(true)
        .focusable(true)
        .can_focus(true)
        .accessible_role(gtk4::AccessibleRole::Separator)
        .tooltip_text("Drag to resize the sidebar")
        .build();
    handle.add_css_class("sidebar-handle");
    let thumb = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    thumb.set_halign(gtk4::Align::Center);
    thumb.set_valign(gtk4::Align::Center);
    thumb.set_vexpand(true);
    thumb.set_can_target(false);
    thumb.add_css_class("sidebar-thumb");
    handle.append(&thumb);
    handle.set_cursor_from_name(Some("col-resize"));
    handle.update_property(&[gtk4::accessible::Property::Label("Resize sidebar")]);

    // The width the split view actually shows: the saved width may be more
    // than a narrow window allows.
    let shown = {
        let split = split.downgrade();
        move || {
            split.upgrade().map_or(SIDEBAR_WIDTH, |split| {
                let room = (split.width() as f64 * SIDEBAR_SHARE) as u32;
                let max = split.max_sidebar_width() as u32;
                max.min(room.max(SIDEBAR_MIN))
            })
        }
    };
    // Largest width a drag may reach in this window.
    let limit = {
        let split = split.downgrade();
        move || {
            split.upgrade().map_or(SIDEBAR_MAX, |split| {
                let room = (split.width() as f64 * SIDEBAR_SHARE) as u32;
                room.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
            })
        }
    };
    let apply = {
        let (split, sidebar) = (split.downgrade(), sidebar.clone());
        move |width: Option<u32>, save: bool| {
            let Some(split) = split.upgrade() else { return };
            set_sidebar_width(&split, width.unwrap_or(SIDEBAR_WIDTH));
            if save {
                sidebar.set_width(width.map(|w| w.clamp(SIDEBAR_MIN, SIDEBAR_MAX)));
            }
        }
    };

    let drag = gtk4::GestureDrag::new();
    drag.set_touch_only(false);
    drag.set_button(0);
    // The handle moves with the pointer, so track surface positions rather
    // than the gesture's widget-relative offset.
    let start = Rc::new(std::cell::Cell::new(None::<(f64, u32)>));
    let moved = Rc::new(std::cell::Cell::new(false));
    drag.connect_drag_begin({
        let (start, shown) = (start.clone(), shown.clone());
        move |gesture, _, _| {
            // Keep the split view's swipe gestures out of it.
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            let x = gesture.current_event().and_then(|e| e.position());
            start.set(x.map(|(x, _)| (x, shown())));
        }
    });
    drag.connect_drag_update({
        let (start, apply, limit) = (start.clone(), apply.clone(), limit.clone());
        let moved = moved.clone();
        move |gesture, _, _| {
            let (Some((x0, w0)), Some((x, _))) = (
                start.get(),
                gesture.current_event().and_then(|e| e.position()),
            ) else {
                return;
            };
            // A tap or the first pixels of a double-tap are not a resize.
            if !moved.get() && (x - x0).abs() < 3.0 {
                return;
            }
            moved.set(true);
            let width = (w0 as f64 + x - x0).round().max(0.0) as u32;
            apply(Some(width.clamp(SIDEBAR_MIN, limit())), false);
        }
    });
    drag.connect_drag_end({
        let (start, apply, split) = (start.clone(), apply.clone(), split.downgrade());
        move |_, _, _| {
            if start.take().is_some() && moved.replace(false) {
                if let Some(split) = split.upgrade() {
                    apply(Some(split.max_sidebar_width() as u32), true);
                }
            }
        }
    });
    handle.add_controller(drag.clone());

    let reset = gtk4::GestureClick::new();
    reset.set_touch_only(false);
    reset.set_button(0);
    reset.connect_pressed({
        let apply = apply.clone();
        move |_, count, _, _| {
            if count == 2 {
                apply(None, true);
            }
        }
    });
    handle.add_controller(reset.clone());
    reset.group_with(&drag);

    let keys = gtk4::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, mods| {
        let step = if mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
            64
        } else {
            16
        };
        let now = shown();
        let width = match key {
            gtk4::gdk::Key::Left | gtk4::gdk::Key::KP_Left => now.saturating_sub(step),
            gtk4::gdk::Key::Right | gtk4::gdk::Key::KP_Right => now + step,
            gtk4::gdk::Key::Home => {
                apply(None, true);
                return glib::Propagation::Stop;
            }
            _ => return glib::Propagation::Proceed,
        };
        apply(Some(width.clamp(SIDEBAR_MIN, limit())), true);
        glib::Propagation::Stop
    });
    handle.add_controller(keys);
    handle.upcast()
}

/// Keep the first slide clear. Wide layouts have room above the notes
/// column. On smaller canvases leave space below the tools for zoom.
fn palette_origin(spare_x: i32, spare_y: i32, saved: Option<(i32, i32)>) -> (i32, i32) {
    let (x, y) = saved.unwrap_or_else(|| {
        if spare_x >= 620 {
            (spare_x - 18, 16)
        } else {
            (spare_x / 2, spare_y - 68)
        }
    });
    (
        x.clamp(4, (spare_x - 4).max(4)),
        y.clamp(4, (spare_y - 4).max(4)),
    )
}

#[test]
fn palette_avoids_the_slide_and_keeps_the_handle_reachable() {
    assert_eq!(palette_origin(740, 900, None), (722, 16));
    assert_eq!(palette_origin(120, 360, None), (60, 292));
    assert_eq!(palette_origin(120, 360, Some((722, 16))), (116, 16));
    assert_eq!(palette_origin(-5, 0, Some((1, 800))), (4, 4));
}

/// Use surface coordinates because the handle itself moves during a drag.
fn floating_palette(over: &gtk4::Overlay, canvas: &Canvas, header: &Rc<Header>, sidebar: &Sidebar) {
    use std::cell::Cell;
    let bar = &header.palette;
    bar.set_halign(gtk4::Align::Start);
    bar.set_valign(gtk4::Align::Start);
    let handle = gtk4::Label::new(Some("⠿"));
    handle.set_can_target(true);
    handle.set_width_request(30);
    handle.set_cursor_from_name(Some("grab"));
    handle.set_tooltip_text(Some("Drag to move tools · Double-click to reset"));
    handle.add_css_class("drag-handle");
    bar.prepend(&handle);
    over.add_overlay(bar);

    let target = Rc::new(Cell::new(sidebar.palette_position()));
    let place = glib::clone!(
        #[weak]
        canvas,
        #[weak]
        header,
        #[strong]
        target,
        move || {
            let bar = &header.palette;
            let w = canvas.width();
            header.set_compact(w < 910);
            let width = bar.measure(gtk4::Orientation::Horizontal, -1).1 - bar.margin_start();
            let height = bar.measure(gtk4::Orientation::Vertical, -1).1 - bar.margin_top();
            let (x, y) = palette_origin(w - width, canvas.height() - height, target.get());
            bar.set_margin_start(x);
            bar.set_margin_top(y);
        }
    );
    canvas.set_resize_handler(place.clone());
    let reset = gtk4::GestureClick::new();
    let save = sidebar.save_palette_position();
    reset.connect_pressed({
        let target = target.clone();
        let place = place.clone();
        move |_, count, _, _| {
            if count == 2 {
                target.set(None);
                place();
                save(None);
            }
        }
    });
    handle.add_controller(reset);
    let drag = gtk4::GestureDrag::new();
    let origin = Rc::new(Cell::new((0., 0.)));
    let moved = Rc::new(Cell::new(false));
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        bar,
        #[strong]
        origin,
        move |gesture, _, _| {
            if let Some((x, y)) = gesture.current_event().and_then(|e| e.position()) {
                origin.set((x - bar.margin_start() as f64, y - bar.margin_top() as f64));
            }
        }
    ));
    let save = sidebar.save_palette_position();
    drag.connect_drag_end(glib::clone!(
        #[weak]
        bar,
        #[strong]
        moved,
        #[strong]
        target,
        move |_, _, _| {
            // The grip moves with the pointer, so the final widget-relative
            // gesture offset may be zero even after a long drag.
            if moved.replace(false) {
                target.set(Some((bar.margin_start(), bar.margin_top())));
                save(target.get());
            }
        }
    ));
    drag.connect_drag_update(move |gesture, dx, dy| {
        if !moved.get() && dx.hypot(dy) < 3.0 {
            return;
        }
        moved.set(true);
        if let Some((x, y)) = gesture.current_event().and_then(|e| e.position()) {
            let (dx, dy) = origin.get();
            target.set(Some(((x - dx).round() as i32, (y - dy).round() as i32)));
            place();
        }
    });
    handle.add_controller(drag);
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
        let overlay = narrower(OVERLAY_BELOW);
        overlay.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        let narrow_notes = narrower(1450.);
        for bp in [&narrow_notes, &overlay] {
            bp.add_setter(&self.notes, "collapsed", Some(&true.to_value()));
        }
        vec![narrow_notes, overlay]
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
