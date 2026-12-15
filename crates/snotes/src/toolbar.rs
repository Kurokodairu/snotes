//! The header bar: sidebar toggle, tools, colours, width, undo and redo, and
//! the main menu. Talks to the canvas only; no engine types beyond the tool
//! names.

use crate::canvas::Canvas;
use crate::engine::{Rgba, ShapeKind, Tool};
use crate::export::Paper;
use crate::icons::{self, Icon};
use crate::layout::DeckMode;
use crate::state::{
    self, Appearance, EraserMode, InkSettings, PaperPattern, PenPreset, PenPressure, SideButton,
};
use adw::prelude::*;
use gtk4::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const WIDTHS: [f64; 4] = [1.5, 3., 5., 10.];

/// Colour presets. White is for dark paper, black for white paper and slides.
pub(crate) const PRESETS: [(&str, Rgba); 6] = [
    ("white", Rgba(1.0, 1.0, 1.0, 1.0)),
    ("black", Rgba(0.0, 0.0, 0.0, 1.0)),
    ("blue", Rgba(0.1, 0.3, 0.9, 1.0)),
    ("red", Rgba(0.85, 0.1, 0.1, 1.0)),
    ("green", Rgba(0.1, 0.6, 0.2, 1.0)),
    ("orange", Rgba(0.95, 0.5, 0.05, 1.0)),
];
const WHITE: usize = 0;
const BLACK: usize = 1;

pub struct Header {
    pub bar: adw::HeaderBar,
    pub palette: gtk4::Box,
    /// Shows and hides the sidebar; the window binds it to the split view.
    pub sidebar_toggle: gtk4::ToggleButton,
    /// The shapes button (reached by the screenshot test).
    #[cfg(test)]
    pub shapes: gtk4::MenuButton,
    /// The pen's custom colour, if one was chosen.
    pub custom_colour: Rc<dyn Fn() -> Option<Rgba>>,
    pub preset: Rc<dyn Fn(usize)>,
    compact: Rc<dyn Fn(bool)>,
    dark: Rc<dyn Fn(bool)>,
}

impl Header {
    /// Fold the presets and colour dots into one button (narrow windows).
    pub fn set_compact(&self, compact: bool) {
        (self.compact)(compact);
    }

    /// The scheme changed: the export entries differ in dark mode.
    pub fn set_dark(&self, dark: bool) {
        (self.dark)(dark);
    }
}

fn icon_button(icon: &str, tip: &str) -> gtk4::Button {
    let button = gtk4::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tip));
    button
}

/// Mark the chosen widget of a group with `class`.
fn mark(group: &[gtk4::Widget], chosen: usize, class: &str) {
    for (i, w) in group.iter().enumerate() {
        if i == chosen {
            w.add_css_class(class);
        } else {
            w.remove_css_class(class);
        }
    }
}

/// The saved pens: four presets and the custom colour (red, green, blue).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenPrefs {
    pub presets: [PenPreset; state::PRESET_SLOTS],
    pub custom: Option<[f32; 3]>,
}

/// What the header shows at start.
pub struct Initial {
    pub appearance: Appearance,
    pub pointer_draw: bool,
    pub pens: PenPrefs,
    pub paper: PaperPattern,
    pub ink: InkSettings,
    pub transcribe: bool,
}

/// Told when the user changes a setting in the header.
pub struct Changes {
    /// Another appearance was picked in the menu.
    pub appearance: Rc<dyn Fn(Appearance)>,
    /// "Draw with mouse and touch" was switched.
    pub pointer_draw: Rc<dyn Fn(bool)>,
    /// A preset was saved or reset, or a custom colour was picked.
    pub pens: Rc<dyn Fn(PenPrefs)>,
    /// Plain or squared paper was picked.
    pub paper: Rc<dyn Fn(PaperPattern)>,
    /// A pen setting (pressure, smoothing, eraser, second button) changed.
    pub ink: Rc<dyn Fn(InkSettings)>,
    /// "Transcribe handwriting" was switched.
    pub transcribe: Rc<dyn Fn(bool)>,
}

/// `dark` is the scheme at start.
pub fn build(canvas: &Canvas, dark: bool, initial: Initial, changes: Changes) -> Header {
    let bar = adw::HeaderBar::new();
    bar.add_css_class("snotes-header");

    let sidebar_toggle = gtk4::ToggleButton::new();
    sidebar_toggle.set_icon_name("sidebar-show-symbolic");
    sidebar_toggle.add_css_class("flat");
    sidebar_toggle.set_tooltip_text(Some("Show or hide the sidebar (Ctrl+B)"));
    bar.pack_start(&sidebar_toggle);

    let centre = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let pens = Pens::new(canvas, dark, initial.pens, changes.pens.clone());
    let (tool_row, _shapes) = tools(canvas, &pens);
    centre.append(&tool_row);
    centre.add_css_class("ink-dock");
    centre.set_halign(gtk4::Align::Center);
    centre.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    centre.append(&pens.inline_presets);
    centre.append(&pens.inline_dots);
    centre.append(&pens.compact);
    centre.append(&pens.width_button);

    let (menu, export_section) = menu(&bar, canvas, &initial, &changes);
    bar.pack_end(&menu);
    let undo = icon_button("edit-undo-symbolic", "Undo (Ctrl+Z)");
    let redo = icon_button("edit-redo-symbolic", "Redo (Ctrl+Y)");
    undo.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.undo()
    ));
    redo.connect_clicked(glib::clone!(
        #[weak]
        canvas,
        move |_| canvas.redo()
    ));
    bar.pack_end(&redo);
    bar.pack_end(&undo);

    let set_dark = move |dark: bool| {
        export_section.remove_all();
        if dark {
            export_section.append(Some("Export PDF (white paper)…"), Some("bar.export::print"));
            export_section.append(Some("Export PDF (as shown)…"), Some("bar.export::dark"));
        } else {
            export_section.append(Some("Export PDF…"), Some("bar.export::white"));
        }
    };
    set_dark(dark);

    pens.compact.set_visible(false);
    Header {
        bar,
        palette: centre,
        sidebar_toggle,
        #[cfg(test)]
        shapes: _shapes,
        custom_colour: Rc::new({
            let pens = pens.clone();
            move || pens.custom.get()
        }),
        preset: Rc::new({
            let pens = pens.clone();
            move |i| pens.apply_preset(i)
        }),
        compact: Rc::new({
            let pens = pens.clone();
            move |compact| {
                pens.inline_presets.set_visible(!compact);
                pens.inline_dots.set_visible(!compact);
                pens.compact.set_visible(compact);
            }
        }),
        dark: Rc::new(move |dark| {
            set_dark(dark);
            pens.set_dark(dark);
        }),
    }
}

// ---- tools ---------------------------------------------------------------

/// The tool group. Plain buttons with the chosen one marked by hand, not
/// toggle buttons: a user's gtk.css often restyles those.
fn tools(canvas: &Canvas, pens: &Rc<Pens>) -> (gtk4::Box, gtk4::MenuButton) {
    let group = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    group.add_css_class("snotes-tools");

    let plain: [(Icon, &str, Option<Tool>); 4] = [
        (Icon::Pen, "Pen", Some(Tool::Pen)),
        (Icon::Highlighter, "Highlighter", Some(Tool::Highlighter)),
        (Icon::Eraser, "Eraser", Some(Tool::Eraser)),
        (Icon::Lasso, "Lasso: select and move ink", Some(Tool::Lasso)),
    ];
    let mut widgets: Vec<gtk4::Widget> = Vec::new();
    let mut buttons = Vec::new();
    for (icon, tip, tool) in plain {
        let button = gtk4::Button::new();
        button.set_child(Some(&icons::widget(icon)));
        button.add_css_class("tool");
        button.set_tooltip_text(Some(tip));
        widgets.push(button.clone().upcast());
        buttons.push((button, tool));
    }

    // Shapes: one button; its popover picks the kind and its icon shows the
    // last one picked.
    let shapes = gtk4::MenuButton::new();
    let (shape_icon, shape_shown) = icons::changeable(Icon::Rect);
    shapes.set_child(Some(&shape_icon));
    shapes.add_css_class("tool");
    shapes.set_tooltip_text(Some("Shapes"));
    let shape_pop = gtk4::Popover::new();
    let shape_box = gtk4::Grid::builder()
        .row_spacing(2)
        .column_spacing(2)
        .build();
    shape_box.add_css_class("snotes-tools");
    shape_pop.set_child(Some(&shape_box));
    shapes.set_popover(Some(&shape_pop));
    widgets.push(shapes.clone().upcast());
    let shapes_index = widgets.len() - 1;

    let image = gtk4::Button::new();
    image.set_child(Some(&icons::widget(Icon::Image)));
    image.add_css_class("tool");
    image.set_tooltip_text(Some("Image: select and move pasted images"));
    widgets.push(image.clone().upcast());
    let image_index = widgets.len() - 1;

    for w in &widgets {
        group.append(w);
    }
    let widgets: Rc<[gtk4::Widget]> = widgets.into();

    for (i, (button, tool)) in buttons.into_iter().enumerate() {
        let (widgets, canvas, pens) = (widgets.clone(), canvas.clone(), Rc::downgrade(pens));
        button.connect_clicked(move |_| {
            mark(&widgets, i, "active");
            if let Some(tool) = tool {
                canvas.set_tool(tool);
                if let Some(pens) = pens.upgrade() {
                    pens.tool_by_hand(Some(tool));
                }
            }
        });
    }
    for (n, (icon, tip, kind)) in [
        (Icon::Line, "Line", ShapeKind::Line),
        (Icon::Arrow, "Arrow", ShapeKind::Arrow),
        (Icon::Rect, "Rectangle", ShapeKind::Rect),
        (Icon::Ellipse, "Ellipse", ShapeKind::Ellipse),
        (Icon::Axes, "Axes", ShapeKind::Axes),
        (
            Icon::QuadrantAxes,
            "Axes (one quadrant)",
            ShapeKind::QuadrantAxes,
        ),
        (Icon::Axes3D, "3D axes", ShapeKind::Axes3D),
        (Icon::Grid, "Grid", ShapeKind::Grid),
    ]
    .into_iter()
    .enumerate()
    {
        let button = gtk4::Button::new();
        button.set_child(Some(&icons::widget(icon)));
        button.add_css_class("tool");
        button.set_tooltip_text(Some(tip));
        let (widgets, canvas, pop) = (widgets.clone(), canvas.clone(), shape_pop.clone());
        let (shape_icon, shape_shown) = (shape_icon.clone(), shape_shown.clone());
        let pens = Rc::downgrade(pens);
        button.connect_clicked(move |_| {
            pop.popdown();
            shape_shown.set(icon);
            shape_icon.queue_draw();
            mark(&widgets, shapes_index, "active");
            canvas.set_tool(Tool::Shaper(kind));
            if let Some(pens) = pens.upgrade() {
                pens.tool_by_hand(Some(Tool::Shaper(kind)));
            }
        });
        shape_box.attach(&button, (n % 4) as i32, (n / 4) as i32, 1, 1);
    }
    let pick_image = {
        let (widgets, canvas, pens) = (widgets.clone(), canvas.clone(), Rc::downgrade(pens));
        move || {
            mark(&widgets, image_index, "active");
            canvas.set_move_mode(true);
            if let Some(pens) = pens.upgrade() {
                pens.tool_by_hand(None);
            }
        }
    };
    image.connect_clicked({
        let pick = pick_image.clone();
        move |_| pick()
    });
    // Pasting an image switches to the Image tool so it can be moved at once.
    canvas.set_image_tool_handler(move |on| {
        if on {
            pick_image();
        }
    });
    mark(&widgets, 0, "active");
    // A preset shows its tool in the pill.
    *pens.show_tool.borrow_mut() = Some(Box::new(move |tool| match tool {
        Tool::Pen => mark(&widgets, 0, "active"),
        Tool::Highlighter => mark(&widgets, 1, "active"),
        _ => {}
    }));
    (group, shapes)
}

// ---- pens: presets, colours and width ----------------------------------------

/// Swatch index of the custom colour (after the six preset dots).
const CUSTOM: usize = PRESETS.len();

fn rgba(c: [f32; 3]) -> Rgba {
    Rgba(c[0], c[1], c[2], 1.0)
}

fn set_source(cr: &gtk4::cairo::Context, c: Rgba, alpha: f32) {
    cr.set_source_rgba(
        f64::from(c.0),
        f64::from(c.1),
        f64::from(c.2),
        f64::from(c.3 * alpha),
    );
}

/// Hue 0..1 at full saturation and value, as a colour.
fn hue(h: f64) -> Rgba {
    let f = |n: f64| {
        let k = (n + h * 6.0) % 6.0;
        (1.0 - k.min(4.0 - k).clamp(0.0, 1.0)) as f32
    };
    Rgba(f(5.0), f(3.0), f(1.0), 1.0)
}

pub(crate) fn swatch(name: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.add_css_class("swatch");
    button.add_css_class(&format!("swatch-{name}"));
    button.set_tooltip_text(Some(name));
    button.set_valign(gtk4::Align::Center);
    button
}

/// Run `secondary` on a long press or a right-click and tell the primary
/// click handler (through the returned flag) to ignore the release that
/// follows a long press.
fn secondary_action(
    button: &gtk4::Button,
    secondary: impl Fn() + Clone + 'static,
) -> Rc<Cell<bool>> {
    let fired = Rc::new(Cell::new(false));
    let press = gtk4::GestureClick::new();
    press.set_propagation_phase(gtk4::PropagationPhase::Capture);
    press.connect_pressed({
        let fired = fired.clone();
        move |_, _, _, _| fired.set(false)
    });
    button.add_controller(press);
    let long = gtk4::GestureLongPress::new();
    long.connect_pressed({
        let (fired, secondary) = (fired.clone(), secondary.clone());
        move |_, _, _| {
            fired.set(true);
            secondary();
        }
    });
    button.add_controller(long);
    let right = gtk4::GestureClick::new();
    right.set_button(gdk::BUTTON_SECONDARY);
    right.connect_pressed(move |_, _, _, _| secondary());
    button.add_controller(right);
    fired
}

type ShowTool = Box<dyn Fn(Tool)>;

/// The current pen (tool, colour, width), the four saved pens, the custom
/// colour, and every widget that shows them. Choosing anything goes through
/// here, so the tool pill, the dots, the preset marks and the width choices
/// cannot disagree. The widgets come in two sets (in the bar, and folded into
/// the compact button's popover).
struct Pens {
    canvas: Canvas,
    tool: Cell<Tool>,
    colour: Cell<Rgba>,
    width: Cell<f64>,
    /// The preset that matches the pen, until tool, colour or width is changed.
    selected: Cell<Option<usize>>,
    slots: RefCell<[PenPreset; state::PRESET_SLOTS]>,
    custom: Cell<Option<Rgba>>,
    dark: Cell<bool>,
    changed: Rc<dyn Fn(PenPrefs)>,
    /// Shows a tool as chosen in the tool pill (set by `tools`).
    show_tool: RefCell<Option<ShowTool>>,

    inline_presets: gtk4::Box,
    inline_dots: gtk4::Box,
    compact: gtk4::MenuButton,
    width_button: gtk4::MenuButton,
    popover: gtk4::Popover,
    /// Swatch buttons of both sets, with their index (`CUSTOM` is last).
    swatches: Vec<(usize, gtk4::Button)>,
    preset_buttons: Vec<(usize, gtk4::Button)>,
    /// Drawn from the state above; redrawn on every change.
    areas: Vec<gtk4::DrawingArea>,
    preset_areas: Vec<(usize, gtk4::DrawingArea)>,
    custom_areas: Vec<gtk4::DrawingArea>,
    current_dot: gtk4::DrawingArea,
    width_label: gtk4::Label,
    sizes: Vec<gtk4::Button>,
}

impl Pens {
    fn new(
        canvas: &Canvas,
        dark: bool,
        prefs: PenPrefs,
        changed: Rc<dyn Fn(PenPrefs)>,
    ) -> Rc<Self> {
        let start = if dark { WHITE } else { BLACK };
        let preset_box = || {
            let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
            b.add_css_class("snotes-presets");
            b
        };
        let dots_box = || {
            let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            b.add_css_class("snotes-swatches");
            b
        };
        let (inline_presets, folded_presets) = (preset_box(), preset_box());
        let (inline_dots, folded_dots) = (dots_box(), dots_box());
        let mut swatches = Vec::new();
        let mut preset_buttons = Vec::new();
        let mut preset_areas = Vec::new();
        let mut custom_areas = Vec::new();
        for (presets, dots) in [
            (&inline_presets, &inline_dots),
            (&folded_presets, &folded_dots),
        ] {
            for i in 0..state::PRESET_SLOTS {
                let button = gtk4::Button::new();
                button.add_css_class("preset");
                let area = gtk4::DrawingArea::new();
                area.set_content_width(30);
                area.set_content_height(28);
                button.set_child(Some(&area));
                presets.append(&button);
                preset_buttons.push((i, button));
                preset_areas.push((i, area));
            }
            for (i, (name, _)) in PRESETS.iter().enumerate() {
                let button = swatch(name);
                dots.append(&button);
                swatches.push((i, button));
            }
            let button = swatch("custom");
            let area = gtk4::DrawingArea::new();
            area.set_content_width(24);
            area.set_content_height(24);
            button.set_child(Some(&area));
            dots.append(&button);
            swatches.push((CUSTOM, button));
            custom_areas.push(area);
        }

        let current_dot = gtk4::DrawingArea::new();
        current_dot.set_content_width(24);
        current_dot.set_content_height(24);
        current_dot.set_valign(gtk4::Align::Center);
        let compact = gtk4::MenuButton::new();
        compact.add_css_class("flat");
        compact.set_tooltip_text(Some("Pens and colours"));
        compact.set_child(Some(&current_dot));
        let popover = gtk4::Popover::new();
        let folded = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        folded.append(&folded_presets);
        folded.append(&folded_dots);
        popover.set_child(Some(&folded));
        compact.set_popover(Some(&popover));

        // Keep the current width visible even when the popover closes.
        let width_button = gtk4::MenuButton::new();
        width_button.add_css_class("flat");
        width_button.set_tooltip_text(Some("Pen width"));
        let width_label = gtk4::Label::new(None);
        width_label.add_css_class("numeric");
        width_label.set_width_chars(5);
        width_button.set_child(Some(&width_label));
        let choices = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let mut sizes = Vec::new();
        for width in WIDTHS {
            let button = gtk4::Button::new();
            button.add_css_class("width-choice");
            button.set_size_request(62, 62);
            let name = format!("Pen width {width}");
            button.update_property(&[gtk4::accessible::Property::Label(&name)]);
            let face = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            face.set_valign(gtk4::Align::Center);
            let sample = gtk4::DrawingArea::new();
            sample.set_content_height(20);
            sample.set_content_width(40);
            sample.set_draw_func(move |area, cr, w, h| {
                let c = area.color();
                cr.set_source_rgba(
                    c.red().into(),
                    c.green().into(),
                    c.blue().into(),
                    c.alpha().into(),
                );
                cr.set_line_cap(gtk4::cairo::LineCap::Round);
                cr.set_line_width(width);
                let y = f64::from(h) / 2.;
                cr.move_to(7., y);
                cr.line_to(f64::from(w) - 7., y);
                let _ = cr.stroke();
            });
            face.append(&sample);
            face.append(&gtk4::Label::new(Some(&width.to_string())));
            button.set_child(Some(&face));
            choices.append(&button);
            sizes.push(button);
        }
        let width_pop = gtk4::Popover::new();
        width_pop.set_child(Some(&choices));
        width_button.set_popover(Some(&width_pop));

        let mut areas: Vec<gtk4::DrawingArea> =
            preset_areas.iter().map(|(_, a)| a.clone()).collect();
        areas.extend(custom_areas.iter().cloned());
        areas.push(current_dot.clone());

        let pens = Rc::new(Self {
            canvas: canvas.clone(),
            tool: Cell::new(Tool::Pen),
            colour: Cell::new(PRESETS[start].1),
            width: Cell::new(WIDTHS[0]),
            selected: Cell::new(None),
            slots: RefCell::new(prefs.presets),
            custom: Cell::new(prefs.custom.map(rgba)),
            dark: Cell::new(dark),
            changed,
            show_tool: RefCell::new(None),
            inline_presets,
            inline_dots,
            compact,
            width_button,
            popover,
            swatches,
            preset_buttons,
            areas,
            preset_areas,
            custom_areas,
            current_dot,
            width_label,
            sizes,
        });
        pens.wire();
        pens.refresh();
        pens
    }

    fn wire(self: &Rc<Self>) {
        for (i, area) in &self.preset_areas {
            let (weak, i) = (Rc::downgrade(self), *i);
            area.set_draw_func(move |area, cr, w, h| {
                if let Some(p) = weak.upgrade() {
                    p.draw_preset(area, cr, w, h, i);
                }
            });
        }
        for area in &self.custom_areas {
            let weak = Rc::downgrade(self);
            area.set_draw_func(move |area, cr, w, h| {
                if let Some(p) = weak.upgrade() {
                    p.draw_custom(area, cr, w, h);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.current_dot.set_draw_func(move |area, cr, w, h| {
            if let Some(p) = weak.upgrade() {
                let c = p.colour.get();
                dot(area, cr, w, h, 10.5, c, 1.0);
            }
        });
        for (button, width) in self.sizes.iter().zip(WIDTHS) {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    if p.width.replace(width) != width {
                        p.selected.set(None);
                        p.refresh();
                    }
                    p.width_button.popdown();
                }
            });
        }

        // Colour dots. The compact popover closes after a choice.
        for (n, (i, button)) in self.swatches.iter().enumerate() {
            let folded = n >= self.swatches.len() / 2;
            let (weak, i) = (Rc::downgrade(self), *i);
            let fired = if i == CUSTOM {
                let weak = weak.clone();
                secondary_action(button, move || {
                    if let Some(p) = weak.upgrade() {
                        p.ask_custom_colour();
                    }
                })
            } else {
                Rc::new(Cell::new(false))
            };
            button.connect_clicked(move |_| {
                let Some(p) = weak.upgrade() else { return };
                if fired.replace(false) {
                    return;
                }
                if folded && !(i == CUSTOM && p.custom.get().is_none()) {
                    p.popover.popdown();
                }
                p.pick_colour(i);
            });
        }

        // Presets: tap selects, long press or right-click opens the menu.
        for (n, (i, button)) in self.preset_buttons.iter().enumerate() {
            let folded = n >= self.preset_buttons.len() / 2;
            let (weak, i) = (Rc::downgrade(self), *i);
            let menu = gtk4::Popover::new();
            let items = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            for (label, save) in [("Save current pen here", true), ("Reset", false)] {
                let item = gtk4::Button::with_label(label);
                item.add_css_class("flat");
                item.connect_clicked({
                    let (weak, menu) = (weak.clone(), menu.clone());
                    move |_| {
                        menu.popdown();
                        if let Some(p) = weak.upgrade() {
                            if save {
                                p.save_slot(i);
                            } else {
                                p.reset_slot(i);
                            }
                        }
                    }
                });
                items.append(&item);
            }
            menu.set_child(Some(&items));
            menu.set_parent(button);
            button.connect_destroy({
                let menu = menu.clone();
                move |_| menu.unparent()
            });
            let fired = secondary_action(button, {
                let menu = menu.clone();
                move || menu.popup()
            });
            button.set_tooltip_text(Some("Pen preset (long press to save or reset)"));
            button.connect_clicked(move |_| {
                let Some(p) = weak.upgrade() else { return };
                if fired.replace(false) {
                    return;
                }
                if folded {
                    p.popover.popdown();
                }
                p.apply_preset(i);
            });
        }
    }

    /// The colour a preset has now (`None` follows the scheme).
    fn resolve(&self, preset: &PenPreset) -> Rgba {
        match preset.colour {
            Some(c) => rgba(c),
            None if self.dark.get() => PRESETS[WHITE].1,
            None => PRESETS[BLACK].1,
        }
    }

    /// Which swatch shows the current colour.
    fn swatch_of(&self) -> Option<usize> {
        let colour = self.colour.get();
        PRESETS
            .iter()
            .position(|(_, c)| *c == colour)
            .or_else(|| (self.custom.get() == Some(colour)).then_some(CUSTOM))
    }

    /// Bring every widget and the canvas in line with the state.
    fn refresh(&self) {
        self.width_label.set_text(&self.width.get().to_string());
        for (button, width) in self.sizes.iter().zip(WIDTHS) {
            let active = self.width.get() == width;
            if active {
                button.add_css_class("current-width");
            } else {
                button.remove_css_class("current-width");
            }
            button.update_state(&[gtk4::accessible::State::Selected(Some(active))]);
        }
        let chosen = self.swatch_of();
        for (i, button) in &self.swatches {
            if Some(*i) == chosen {
                button.add_css_class("selected");
            } else {
                button.remove_css_class("selected");
            }
        }
        for (i, button) in &self.preset_buttons {
            if Some(*i) == self.selected.get() {
                button.add_css_class("selected");
            } else {
                button.remove_css_class("selected");
            }
        }
        for area in &self.areas {
            area.queue_draw();
        }
        self.canvas
            .set_pen_style(self.colour.get(), self.width.get());
    }

    fn apply_preset(&self, i: usize) {
        let preset = self.slots.borrow()[i];
        let tool = if preset.highlighter {
            Tool::Highlighter
        } else {
            Tool::Pen
        };
        self.tool.set(tool);
        self.canvas.set_tool(tool);
        self.colour.set(self.resolve(&preset));
        self.width.set(preset.width);
        if let Some(show) = &*self.show_tool.borrow() {
            show(tool);
        }
        self.selected.set(Some(i));
        self.refresh();
    }

    /// A tool was picked by hand (`None`: the Image tool). The preset stops
    /// showing as selected unless it is that tool.
    fn tool_by_hand(&self, tool: Option<Tool>) {
        if let Some(tool) = tool {
            self.tool.set(tool);
        }
        if let Some(i) = self.selected.get() {
            let preset = self.slots.borrow()[i];
            let own = if preset.highlighter {
                Tool::Highlighter
            } else {
                Tool::Pen
            };
            if tool != Some(own) {
                self.selected.set(None);
                self.refresh();
            }
        }
    }

    fn pick_colour(self: &Rc<Self>, swatch: usize) {
        let colour = if swatch == CUSTOM {
            match self.custom.get() {
                Some(c) => c,
                None => {
                    self.ask_custom_colour();
                    return;
                }
            }
        } else {
            PRESETS[swatch].1
        };
        self.colour.set(colour);
        self.selected.set(None);
        self.refresh();
    }

    fn ask_custom_colour(self: &Rc<Self>) {
        let initial = self.custom.get().unwrap_or(self.colour.get());
        let initial = gdk::RGBA::new(initial.0, initial.1, initial.2, 1.0);
        let window = self.compact.root().and_downcast::<gtk4::Window>();
        let dialog = gtk4::ColorDialog::new();
        dialog.set_title("Pen colour");
        dialog.set_with_alpha(false);
        let weak = Rc::downgrade(self);
        dialog.choose_rgba(
            window.as_ref(),
            Some(&initial),
            gio::Cancellable::NONE,
            move |result| {
                let (Ok(c), Some(p)) = (result, weak.upgrade()) else {
                    return;
                };
                let c = Rgba(c.red(), c.green(), c.blue(), 1.0);
                p.custom.set(Some(c));
                p.colour.set(c);
                p.selected.set(None);
                p.notify();
                p.refresh();
            },
        );
    }

    fn notify(&self) {
        (self.changed)(PenPrefs {
            presets: *self.slots.borrow(),
            custom: self.custom.get().map(|c| [c.0, c.1, c.2]),
        });
    }

    fn save_slot(&self, i: usize) {
        {
            let mut slots = self.slots.borrow_mut();
            let c = self.colour.get();
            slots[i] = PenPreset {
                highlighter: match self.tool.get() {
                    Tool::Pen => false,
                    Tool::Highlighter => true,
                    _ => slots[i].highlighter,
                },
                colour: Some([c.0, c.1, c.2]),
                width: self.width.get(),
            };
        }
        self.selected.set(Some(i));
        self.notify();
        self.refresh();
    }

    fn reset_slot(&self, i: usize) {
        self.slots.borrow_mut()[i] = state::default_presets()[i];
        self.notify();
        if self.selected.get() == Some(i) {
            self.apply_preset(i);
        } else {
            self.refresh();
        }
    }

    /// The scheme changed: default-colour pens change with it.
    fn set_dark(&self, dark: bool) {
        self.dark.set(dark);
        match self.selected.get() {
            Some(i) if self.slots.borrow()[i].colour.is_none() => self.apply_preset(i),
            _ => self.refresh(),
        }
    }

    fn draw_preset(
        &self,
        area: &gtk4::DrawingArea,
        cr: &gtk4::cairo::Context,
        w: i32,
        h: i32,
        i: usize,
    ) {
        let preset = self.slots.borrow()[i];
        let colour = self.resolve(&preset);
        let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let ink = area.color();
        let outline = |cr: &gtk4::cairo::Context| {
            cr.set_source_rgba(
                f64::from(ink.red()),
                f64::from(ink.green()),
                f64::from(ink.blue()),
                0.35,
            );
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        };
        if preset.highlighter {
            let (bar_w, bar_h) = (20.0, (4.0 + preset.width * 2.0).min(14.0));
            let r = (bar_h / 2.0).min(4.0);
            let (x, y) = (cx - bar_w / 2.0, cy - bar_h / 2.0);
            let pi = std::f64::consts::PI;
            cr.new_sub_path();
            cr.arc(x + bar_w - r, y + r, r, -pi / 2.0, 0.0);
            cr.arc(x + bar_w - r, y + bar_h - r, r, 0.0, pi / 2.0);
            cr.arc(x + r, y + bar_h - r, r, pi / 2.0, pi);
            cr.arc(x + r, y + r, r, pi, 3.0 * pi / 2.0);
            cr.close_path();
            set_source(cr, colour, 0.85);
            let _ = cr.fill_preserve();
            outline(cr);
        } else {
            // Show a stroke sample so presets read differently from swatches.
            cr.move_to(cx - 10., cy + 4.);
            cr.curve_to(cx - 3., cy - 12., cx + 3., cy + 12., cx + 10., cy - 4.);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            let width = (preset.width * 1.5).clamp(1.5, 9.);
            cr.set_source_rgba(
                ink.red().into(),
                ink.green().into(),
                ink.blue().into(),
                0.35,
            );
            cr.set_line_width(width + 1.);
            let _ = cr.stroke_preserve();
            set_source(cr, colour, 1.0);
            cr.set_line_width(width);
            let _ = cr.stroke();
        }
    }

    /// The seventh swatch: a rainbow ring with a plus until a colour was
    /// picked, then that colour.
    fn draw_custom(&self, area: &gtk4::DrawingArea, cr: &gtk4::cairo::Context, w: i32, h: i32) {
        let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let pi = std::f64::consts::PI;
        if let Some(c) = self.custom.get() {
            dot(area, cr, w, h, 11.0, c, 1.0);
            return;
        }
        let segments = 18;
        cr.set_line_width(4.0);
        for n in 0..segments {
            let a0 = 2.0 * pi * f64::from(n) / f64::from(segments);
            let a1 = 2.0 * pi * f64::from(n + 1) / f64::from(segments);
            set_source(cr, hue(f64::from(n) / f64::from(segments)), 1.0);
            cr.arc(cx, cy, 9.0, a0, a1 + 0.05);
            let _ = cr.stroke();
        }
        let ink = area.color();
        cr.set_source_rgba(
            f64::from(ink.red()),
            f64::from(ink.green()),
            f64::from(ink.blue()),
            0.8,
        );
        cr.set_line_width(1.6);
        cr.move_to(cx - 3.5, cy);
        cr.line_to(cx + 3.5, cy);
        cr.move_to(cx, cy - 3.5);
        cr.line_to(cx, cy + 3.5);
        let _ = cr.stroke();
    }
}

/// A filled dot of `radius` with a faint outline in the widget's text colour.
pub(crate) fn dot(
    area: &gtk4::DrawingArea,
    cr: &gtk4::cairo::Context,
    w: i32,
    h: i32,
    radius: f64,
    colour: Rgba,
    alpha: f32,
) {
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    cr.arc(cx, cy, radius, 0.0, 2.0 * std::f64::consts::PI);
    set_source(cr, colour, alpha);
    let _ = cr.fill_preserve();
    let ink = area.color();
    cr.set_source_rgba(
        f64::from(ink.red()),
        f64::from(ink.green()),
        f64::from(ink.blue()),
        0.3,
    );
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

// ---- main menu -------------------------------------------------------------

/// The main menu button and the section that holds its export entries.
fn menu(
    bar: &adw::HeaderBar,
    canvas: &Canvas,
    initial: &Initial,
    changes: &Changes,
) -> (gtk4::MenuButton, gio::Menu) {
    let on_appearance = changes.appearance.clone();
    let on_pointer_draw = changes.pointer_draw.clone();
    let on_paper = changes.paper.clone();
    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, run: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| run());
        actions.add_action(&action);
    };
    add(
        "import",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            #[weak]
            bar,
            move || choose_pdf(&bar, canvas.clone())
        )),
    );
    add(
        "exercise",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.new_exercise_page()
        )),
    );
    add(
        "paste",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            move || canvas.paste(false)
        )),
    );
    add(
        "open-folder",
        Box::new(glib::clone!(
            #[weak]
            canvas,
            #[weak]
            bar,
            move || choose(&bar, None, canvas.clone())
        )),
    );

    let alternative = gio::SimpleAction::new("import-as", Some(glib::VariantTy::STRING));
    alternative.connect_activate(glib::clone!(
        #[weak]
        canvas,
        #[weak]
        bar,
        move |_, how| {
            let mode = match how.and_then(|v| v.str()) {
                Some("below") => DeckMode::Below,
                Some("annotate") => DeckMode::Annotate,
                Some("canvas") => DeckMode::Canvas,
                _ => DeckMode::Right,
            };
            choose(&bar, Some(mode), canvas.clone());
        }
    ));
    actions.add_action(&alternative);

    let export = gio::SimpleAction::new("export", Some(glib::VariantTy::STRING));
    export.connect_activate(glib::clone!(
        #[weak]
        canvas,
        #[weak]
        bar,
        move |_, how| {
            let paper = match how.and_then(|v| v.str()) {
                Some("print") => Paper::WhiteForPrint,
                Some("dark") => Paper::Dark,
                _ => Paper::White,
            };
            choose_export(&bar, canvas.clone(), paper);
        }
    ));
    actions.add_action(&export);

    let name = |a: Appearance| match a {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    let look = gio::SimpleAction::new_stateful(
        "appearance",
        Some(glib::VariantTy::STRING),
        &name(initial.appearance).to_variant(),
    );
    look.connect_activate(move |action, value| {
        let Some(value) = value else { return };
        action.set_state(value);
        on_appearance(match value.str() {
            Some("light") => Appearance::Light,
            Some("dark") => Appearance::Dark,
            _ => Appearance::System,
        });
    });
    actions.add_action(&look);
    let draw =
        gio::SimpleAction::new_stateful("pointer-draw", None, &initial.pointer_draw.to_variant());
    draw.connect_activate(move |action, _| {
        let on = !action
            .state()
            .and_then(|v| v.get::<bool>())
            .unwrap_or(false);
        action.set_state(&on.to_variant());
        on_pointer_draw(on);
    });
    actions.add_action(&draw);
    let on_transcribe = changes.transcribe.clone();
    let transcribe =
        gio::SimpleAction::new_stateful("transcribe", None, &initial.transcribe.to_variant());
    transcribe.connect_activate(move |action, _| {
        let on = !action
            .state()
            .and_then(|v| v.get::<bool>())
            .unwrap_or(false);
        action.set_state(&on.to_variant());
        on_transcribe(on);
    });
    actions.add_action(&transcribe);
    let paper = gio::SimpleAction::new_stateful(
        "paper",
        Some(glib::VariantTy::STRING),
        &match initial.paper {
            PaperPattern::Plain => "plain",
            PaperPattern::Squared => "squared",
        }
        .to_variant(),
    );
    paper.connect_activate(move |action, value| {
        let Some(value) = value else { return };
        action.set_state(value);
        on_paper(match value.str() {
            Some("squared") => PaperPattern::Squared,
            _ => PaperPattern::Plain,
        });
    });
    actions.add_action(&paper);
    ink_actions(&actions, initial.ink, changes.ink.clone());
    bar.insert_action_group("bar", Some(&actions));

    let model = gio::Menu::new();
    let new = gio::Menu::new();
    new.append(Some("Import PDF…"), Some("bar.import"));
    let modes = gio::Menu::new();
    modes.append(Some("Writing space on right…"), Some("bar.import"));
    modes.append(Some("Writing space below…"), Some("bar.import-as::below"));
    modes.append(Some("Annotate in place…"), Some("bar.import-as::annotate"));
    modes.append(
        Some("Movable slides on canvas…"),
        Some("bar.import-as::canvas"),
    );
    new.append_submenu(Some("Other PDF layouts"), &modes);
    new.append(Some("New exercise page"), Some("bar.exercise"));
    new.append(Some("Paste"), Some("bar.paste"));
    model.append_section(None, &new);
    let export_section = gio::Menu::new();
    model.append_section(None, &export_section);
    // Handled by the "obsidian" actions the window adds (window.rs).
    let obsidian = gio::Menu::new();
    obsidian.append(Some("Export to Obsidian…"), Some("obsidian.page"));
    obsidian.append(
        Some("Export notebook to Obsidian"),
        Some("obsidian.notebook"),
    );
    obsidian.append(
        Some("Choose Obsidian vault folder…"),
        Some("obsidian.choose"),
    );
    model.append_section(None, &obsidian);
    let open = gio::Menu::new();
    open.append(Some("Open page folder…"), Some("bar.open-folder"));
    model.append_section(None, &open);
    let input = gio::Menu::new();
    input.append(Some("Draw with mouse and touch"), Some("bar.pointer-draw"));
    input.append(Some("Transcribe handwriting"), Some("bar.transcribe"));
    model.append_section(None, &input);
    let looks = gio::Menu::new();
    looks.append(Some("Follow system"), Some("bar.appearance::system"));
    looks.append(Some("Light"), Some("bar.appearance::light"));
    looks.append(Some("Dark"), Some("bar.appearance::dark"));
    model.append_section(Some("Appearance"), &looks);
    let sheets = gio::Menu::new();
    sheets.append(Some("Plain"), Some("bar.paper::plain"));
    sheets.append(Some("Squared"), Some("bar.paper::squared"));
    model.append_section(Some("Paper"), &sheets);
    model.append_section(Some("Pen"), &ink_menu());

    let button = gtk4::MenuButton::new();
    button.set_icon_name("open-menu-symbolic");
    button.set_tooltip_text(Some("Menu"));
    button.add_css_class("flat");
    button.set_menu_model(Some(&model));
    (button, export_section)
}

/// Names of the pen settings in action targets, and back.
fn pressure_name(p: PenPressure) -> &'static str {
    match p {
        PenPressure::Off => "off",
        PenPressure::Light => "light",
        PenPressure::Normal => "normal",
        PenPressure::Firm => "firm",
    }
}

fn eraser_name(e: EraserMode) -> &'static str {
    match e {
        EraserMode::WholeStrokes => "whole",
        EraserMode::Partial => "partial",
    }
}

fn button_name(b: SideButton) -> &'static str {
    match b {
        SideButton::Select => "select",
        SideButton::Erase => "erase",
        SideButton::Nothing => "nothing",
    }
}

/// The pen settings' menu actions. Each change hands on the whole set.
fn ink_actions(
    actions: &gio::SimpleActionGroup,
    initial: InkSettings,
    on_change: Rc<dyn Fn(InkSettings)>,
) {
    let current = Rc::new(Cell::new(initial));
    let choice = |name: &str, value: &str, apply: fn(&mut InkSettings, &str)| {
        let action = gio::SimpleAction::new_stateful(
            name,
            Some(glib::VariantTy::STRING),
            &value.to_variant(),
        );
        let (current, on_change) = (current.clone(), on_change.clone());
        action.connect_activate(move |action, value| {
            let Some(value) = value else { return };
            action.set_state(value);
            let mut ink = current.get();
            apply(&mut ink, value.str().unwrap_or_default());
            current.set(ink);
            on_change(ink);
        });
        actions.add_action(&action);
    };
    choice("pressure", pressure_name(initial.pressure), |ink, v| {
        ink.pressure = match v {
            "off" => PenPressure::Off,
            "light" => PenPressure::Light,
            "firm" => PenPressure::Firm,
            _ => PenPressure::Normal,
        };
    });
    choice("eraser", eraser_name(initial.eraser), |ink, v| {
        ink.eraser = match v {
            "partial" => EraserMode::Partial,
            _ => EraserMode::WholeStrokes,
        };
    });
    choice("side-button", button_name(initial.side_button), |ink, v| {
        ink.side_button = match v {
            "erase" => SideButton::Erase,
            "nothing" => SideButton::Nothing,
            _ => SideButton::Select,
        };
    });
    let smooth =
        gio::SimpleAction::new_stateful("smoothing", None, &initial.smoothing.to_variant());
    smooth.connect_activate(move |action, _| {
        let on = !action.state().and_then(|v| v.get::<bool>()).unwrap_or(true);
        action.set_state(&on.to_variant());
        let mut ink = current.get();
        ink.smoothing = on;
        current.set(ink);
        on_change(ink);
    });
    actions.add_action(&smooth);
}

/// The main menu's Pen section.
fn ink_menu() -> gio::Menu {
    let radio = |items: &[(&str, &str)], action: &str| {
        let menu = gio::Menu::new();
        for (label, value) in items {
            menu.append(Some(label), Some(&format!("bar.{action}::{value}")));
        }
        menu
    };
    let section = gio::Menu::new();
    section.append_submenu(
        Some("Pen pressure"),
        &radio(
            &[
                ("Off (even lines)", pressure_name(PenPressure::Off)),
                ("Light touch", pressure_name(PenPressure::Light)),
                ("Normal", pressure_name(PenPressure::Normal)),
                ("Firm touch", pressure_name(PenPressure::Firm)),
            ],
            "pressure",
        ),
    );
    section.append(Some("Smooth strokes"), Some("bar.smoothing"));
    section.append_submenu(
        Some("Eraser"),
        &radio(
            &[
                ("Whole strokes", eraser_name(EraserMode::WholeStrokes)),
                ("Partial", eraser_name(EraserMode::Partial)),
            ],
            "eraser",
        ),
    );
    section.append_submenu(
        Some("Second pen button"),
        &radio(
            &[
                ("Select", button_name(SideButton::Select)),
                ("Erase", button_name(SideButton::Erase)),
                ("Nothing", button_name(SideButton::Nothing)),
            ],
            "side-button",
        ),
    );
    section
}

/// Ask for a PDF to import (used by the sidebar's New page menu).
pub fn choose_pdf(button: &impl IsA<gtk4::Widget>, canvas: Canvas) {
    choose(button, Some(DeckMode::Right), canvas);
}

/// Ask for a PDF to import, or a page folder to open.
fn choose(button: &impl IsA<gtk4::Widget>, mode: Option<DeckMode>, canvas: Canvas) {
    let dialog = gtk4::FileDialog::new();
    let window = button.root().and_downcast::<gtk4::Window>();
    let Some(mode) = mode else {
        dialog.set_title("Open a page folder");
        dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |result| {
            if let Some(path) = result.ok().and_then(|f| f.path()) {
                canvas.open_page(path);
            }
        });
        return;
    };
    {
        dialog.set_title(match mode {
            DeckMode::Right => "Import a lecture PDF",
            DeckMode::Below => "Import with writing space below each slide",
            DeckMode::Annotate => "Import for full-width annotation",
            DeckMode::Canvas => "Import as movable slides",
        });
        let filter = gtk4::FileFilter::new();
        filter.add_mime_type("application/pdf");
        filter.set_name(Some("PDF"));
        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));
        dialog.open(window.as_ref(), gio::Cancellable::NONE, move |result| {
            if let Some(path) = result.ok().and_then(|f| f.path()) {
                canvas.import_as(path, mode);
            }
        });
    }
}

/// Ask where to write the PDF.
fn choose_export(button: &impl IsA<gtk4::Widget>, canvas: Canvas, paper: Paper) {
    let dialog = gtk4::FileDialog::new();
    dialog.set_title("Export as PDF");
    if let Some(name) = canvas.export_name() {
        dialog.set_initial_name(Some(&name));
    }
    let window = button.root().and_downcast::<gtk4::Window>();
    dialog.save(window.as_ref(), gio::Cancellable::NONE, move |result| {
        if let Some(path) = result.ok().and_then(|f| f.path()) {
            canvas.export_pdf(path, paper);
        }
    });
}

#[test]
#[ignore = "requires a GTK display"]
fn pen_width_choices_keep_saved_pens() {
    gtk4::init().unwrap();
    let pens = Pens::new(
        &Canvas::new(),
        true,
        PenPrefs {
            presets: state::default_presets(),
            custom: None,
        },
        Rc::new(|_| {}),
    );
    assert_eq!(pens.width_label.text(), "1.5");
    for (button, width) in pens.sizes.iter().zip(WIDTHS) {
        button.emit_clicked();
        assert_eq!(pens.width.get(), width);
        assert!(button.has_css_class("current-width"));
        assert_eq!(
            pens.sizes
                .iter()
                .filter(|b| b.has_css_class("current-width"))
                .count(),
            1
        );
    }
    pens.apply_preset(2);
    assert_eq!(pens.width.get(), 4.);
    assert!(pens.sizes.iter().all(|b| !b.has_css_class("current-width")));
}
