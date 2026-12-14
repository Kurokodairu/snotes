// Without the gui feature the pen/draw half of the adapter has no caller.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

mod chat;
mod engine;
mod export;
mod free;
mod index;
mod layout;
mod library;
mod markdown;
mod obsidian;
mod pen_stats;
#[cfg(test)]
mod pipeline_tests;
mod search;
mod session;
mod snap;
mod state;
mod store;
mod transcribe;
mod transcript;
mod typed;

#[cfg(feature = "gui")]
mod canvas;
#[cfg(feature = "gui")]
mod icons;
#[cfg(feature = "gui")]
mod panel;
#[cfg(feature = "gui")]
mod selection_bar;
#[cfg(feature = "gui")]
mod sidebar;
#[cfg(feature = "gui")]
mod toolbar;
#[cfg(feature = "gui")]
mod window;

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

/// Loads the one stylesheet for the whole app. It only styles SnoteS's own
/// classes, and sits just above the user's `gtk.css` so a desktop theme that
/// restyles rows or header buttons cannot bend the layout; colours still come
/// from the theme's named colours.
#[cfg(feature = "gui")]
pub fn load_style() {
    if let Some(display) = gtk4::gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER + 1,
        );
    }
}

/// `snotes transcribe <model> <row.png> [slide text]`: the Phase 0 OpenRouter
/// test without a window. Prints the transcript, or the error to stderr.
fn transcribe_cli(args: &[String]) -> i32 {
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
    let t = transcribe::configured(model);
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

/// `snotes transcribe-page <page folder>`: the background pipeline, run once
/// in the foreground. Prints one line per block, never the key.
fn transcribe_page_cli(args: &[String]) -> i32 {
    let [dir] = args else {
        eprintln!("usage: snotes transcribe-page <page folder>");
        return 2;
    };
    let model = transcript::model();
    eprintln!("model: {model}");
    if let Some(error) = transcribe::configuration_error() {
        eprintln!("Cannot transcribe changed blocks. {error}");
    }
    let t = transcribe::configured(&model);
    let result = transcript::run_page(
        std::path::Path::new(dir),
        t.as_ref(),
        &mut |block, outcome| {
            let what = match outcome {
                transcript::Outcome::Reused => "unchanged, kept".to_string(),
                transcript::Outcome::Sent => "transcribed".to_string(),
                transcript::Outcome::Failed(e) => format!("failed: {e}"),
            };
            eprintln!("{}: {what}", block.key.heading());
        },
    );
    match result {
        Ok(r) => {
            eprintln!(
                "{} blocks: {} transcribed, {} kept, {} failed; transcript.md {}",
                r.blocks,
                r.sent,
                r.reused,
                r.failed,
                if r.wrote { "written" } else { "unchanged" }
            );
            i32::from(r.failed > 0)
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// `snotes export-md <page folder> <vault folder>`: write the page's note
/// into the Obsidian vault (under `SnoteS/`) and print its path.
fn export_md_cli(args: &[String]) -> i32 {
    let [page, vault] = args else {
        eprintln!("usage: snotes export-md <page folder> <vault folder>");
        return 2;
    };
    match obsidian::export_page(std::path::Path::new(page), std::path::Path::new(vault)) {
        Ok(path) => {
            println!("{}", path.display());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Runs a command-line subcommand, or returns `None` to start normally.
fn subcommand(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("transcribe") => Some(transcribe_cli(&args[1..])),
        Some("transcribe-page") => Some(transcribe_page_cli(&args[1..])),
        Some("export-md") => Some(export_md_cli(&args[1..])),
        _ => None,
    }
}

#[cfg(feature = "gui")]
fn main() -> gtk4::glib::ExitCode {
    use adw::prelude::*;
    use gtk4::glib;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = subcommand(&args) {
        return glib::ExitCode::from(code as u8);
    }

    // SNOTES_NON_UNIQUE=1 keeps a test run from handing over to a running
    // instance (and from opening windows in it).
    let flags = if std::env::var_os("SNOTES_NON_UNIQUE").is_some() {
        gtk4::gio::ApplicationFlags::NON_UNIQUE
    } else {
        gtk4::gio::ApplicationFlags::empty()
    };
    let app = adw::Application::builder()
        .application_id("dev.snotes.SnoteS")
        .flags(flags)
        .build();
    app.connect_activate(|app| {
        gtk4::Window::set_default_icon_name("dev.snotes.SnoteS");
        // Starting the app again focuses the window it already has.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let (window, parts) = window::build(app, library::Library::new(library_root()));
        window.present();
        // `snotes lecture.pdf` imports it into the selected section;
        // `snotes <page folder>` opens that page; else the last page opens.
        parts
            .sidebar
            .start(std::env::args_os().nth(1).map(std::path::PathBuf::from));
    });
    // Arguments are handled in `connect_activate`; GIO must not treat them as files.
    app.run_with_args::<&str>(&[])
}

#[cfg(not(feature = "gui"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = subcommand(&args) {
        std::process::exit(code);
    }
    let engine = engine::InkEngine::new();
    println!(
        "SnoteS {} (document: {:?}); build with --features gui for the window",
        env!("CARGO_PKG_VERSION"),
        engine.document_size()
    );
}
