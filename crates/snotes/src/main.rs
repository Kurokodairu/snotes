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
mod state;
mod store;
mod transcribe;

#[cfg(feature = "gui")]
mod canvas;
#[cfg(feature = "gui")]
mod sidebar;
#[cfg(feature = "gui")]
mod toolbar;

/// The library folder: `$SNOTES_ROOT`, else `~/Documents/SnoteS`.
#[cfg(feature = "gui")]
fn library_root() -> std::path::PathBuf {
    std::env::var_os("SNOTES_ROOT")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Documents/SnoteS"))
        })
        .unwrap_or_else(|| std::path::PathBuf::from("SnoteS"))
}

/// Loads the one stylesheet for the whole app.
#[cfg(feature = "gui")]
pub fn load_style() {
    if let Some(display) = gtk4::gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// `snotes transcribe <model> <row.png> [slide text]`: the Phase 0 OpenRouter
/// test without a window. Prints the transcript, or the error to stderr.
fn transcribe_cli(args: &[String]) -> i32 {
    use transcribe::Transcriber;
    let [model, png, rest @ ..] = args else {
        eprintln!("usage: snotes transcribe <model> <row.png> [slide text]");
        return 2;
    };
    let bytes = match std::fs::read(png) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {png}: {e}");
            return 1;
        }
    };
    let slide = rest.first().map(String::as_str);
    let t = transcribe::OpenRouter::from_env(transcribe::Curl, model);
    match t.transcribe(&bytes, slide) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(feature = "gui")]
fn main() -> gtk4::glib::ExitCode {
    use gtk4::glib;
    use gtk4::prelude::*;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("transcribe") {
        return glib::ExitCode::from(transcribe_cli(&args[1..]) as u8);
    }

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
        load_style();
        let canvas = canvas::Canvas::new();
        let sidebar = sidebar::Sidebar::new(library::Library::new(library_root()), &canvas);
        let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        layout.append(&toolbar::build(&canvas, {
            let sidebar = sidebar.clone();
            move || sidebar.toggle()
        }));
        let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        body.append(sidebar.widget());
        body.append(&canvas);
        layout.append(&body);
        layout.append(sidebar.toast_widget());
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("SnoteS")
            .default_width(1200)
            .default_height(750)
            .child(&layout)
            .build();
        sidebar.watch_window(window.upcast_ref());
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            canvas,
            #[strong]
            sidebar,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                use gtk4::gdk::Key;
                let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
                let shift = modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
                match key {
                    Key::b | Key::B if ctrl => sidebar.toggle(),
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
        // `snotes lecture.pdf` imports it into the selected section;
        // `snotes <page folder>` opens that page; else the last page opens.
        sidebar.start(std::env::args_os().nth(1).map(std::path::PathBuf::from));
    });
    // Arguments are handled in `connect_activate`; GIO must not treat them as files.
    app.run_with_args::<&str>(&[])
}

#[cfg(not(feature = "gui"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("transcribe") {
        std::process::exit(transcribe_cli(&args[1..]));
    }
    let engine = engine::InkEngine::new();
    println!(
        "SnoteS {} (document: {:?}); build with --features gui for the window",
        env!("CARGO_PKG_VERSION"),
        engine.document_size()
    );
}
