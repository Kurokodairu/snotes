// Without the gui feature the pen/draw half of the adapter has no caller.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

mod engine;
mod layout;
mod rows;
mod session;
mod snap;
mod store;

#[cfg(feature = "gui")]
mod canvas;
#[cfg(feature = "gui")]
mod toolbar;

#[cfg(feature = "gui")]
fn main() -> gtk4::glib::ExitCode {
    use gtk4::prelude::*;
    use gtk4::{gdk, glib};
    use rows::GrowthStep;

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
            move |_, key, _, _| {
                let step = match key {
                    gdk::Key::_0 => GrowthStep::Off,
                    gdk::Key::_1 => GrowthStep::Fixed(150.0),
                    gdk::Key::_2 => GrowthStep::Fixed(300.0),
                    gdk::Key::_3 => GrowthStep::SlideFraction(0.25),
                    gdk::Key::_4 => GrowthStep::SlideFraction(0.5),
                    _ => return glib::Propagation::Proceed,
                };
                canvas.set_growth(step);
                glib::Propagation::Stop
            }
        ));
        window.add_controller(keys);
        window.present();
    });
    app.run()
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
