// Without the gui feature the pen/draw half of the adapter has no caller.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

mod engine;
mod export;
mod free;
mod layout;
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

    let app = gtk4::Application::builder()
        .application_id("dev.snotes.Spike")
        .build();
    app.connect_activate(|app| {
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
                let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
                if ctrl && matches!(key, gtk4::gdk::Key::v | gtk4::gdk::Key::V) {
                    canvas.paste_image();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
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
