// Without the gui feature the pen/draw half of the adapter has no caller.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

mod engine;
mod export;
mod free;
mod layout;
mod library;
#[cfg(test)]
mod pipeline_tests;
mod session;
mod snap;
mod store;

#[cfg(feature = "gui")]
mod canvas;
#[cfg(feature = "gui")]
mod toolbar;

#[cfg(feature = "gui")]
fn main() -> gtk4::glib::ExitCode {
    use gtk4::glib;
    use gtk4::prelude::*;

    // SNOTES_NON_UNIQUE=1 keeps a test run from handing over to a running
    // instance (and from opening windows in it).
    let flags = if std::env::var_os("SNOTES_NON_UNIQUE").is_some() {
        gtk4::gio::ApplicationFlags::NON_UNIQUE
    } else {
        gtk4::gio::ApplicationFlags::empty()
    };
    let app = gtk4::Application::builder()
        .application_id("dev.snotes.Spike")
        .flags(flags)
        .build();
    app.connect_activate(|app| {
        // Starting the app again focuses the window it already has.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let canvas = canvas::Canvas::new();
        let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        layout.append(&toolbar::build(&canvas));
        layout.append(&canvas);
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("SnoteS spike")
            .default_width(1000)
            .default_height(700)
            .child(&layout)
            .build();
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            canvas,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                use gtk4::gdk::Key;
                let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
                let shift = modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
                match key {
                    Key::v | Key::V if ctrl => canvas.paste_image(true),
                    Key::z | Key::Z if ctrl && shift => canvas.redo(),
                    Key::z | Key::Z if ctrl => canvas.undo(),
                    Key::y | Key::Y if ctrl => canvas.redo(),
                    Key::plus | Key::equal | Key::KP_Add if ctrl => canvas.zoom_step(1.25),
                    Key::minus | Key::KP_Subtract if ctrl => canvas.zoom_step(0.8),
                    Key::_0 | Key::KP_0 if ctrl => canvas.fit_view(),
                    Key::Delete | Key::BackSpace => canvas.delete_selected(),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        window.add_controller(keys);
        window.connect_close_request(glib::clone!(
            #[weak]
            canvas,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                canvas.save_blocking();
                glib::Propagation::Proceed
            }
        ));
        window.present();
        // `snotes lecture.pdf` imports it; `snotes <page folder>` opens that page.
        if let Some(arg) = std::env::args_os().nth(1) {
            let path = std::path::PathBuf::from(arg);
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                canvas.import_pdf(path);
            } else {
                canvas.open_page(path);
            }
        }
    });
    // Arguments are handled in `connect_activate`; GIO must not treat them as files.
    app.run_with_args::<&str>(&[])
}

#[cfg(not(feature = "gui"))]
fn main() {
    let engine = engine::InkEngine::new();
    println!(
        "SnoteS {} (document: {:?}); build with --features gui for the window",
        env!("CARGO_PKG_VERSION"),
        engine.document_size()
    );
}
