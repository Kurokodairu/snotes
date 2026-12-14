//! GTK regression coverage for navigation while writes and reads overlap.
use super::*;
use crate::store::PageDir;
use std::fs;

fn wait_for(ready: impl Fn() -> bool) {
    let ctx = glib::MainContext::default();
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "GTK operation timed out"
        );
        ctx.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires a GTK display"]
fn navigation_and_write_races() {
    gtk4::init().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("A");
    let b = tmp.path().join("B");
    FreeSession::create(&a, None).unwrap();
    FreeSession::create(&b, None).unwrap();
    let canvas = Canvas::new();
    let window = gtk4::Window::builder()
        .default_width(820)
        .default_height(600)
        .child(&canvas)
        .build();
    window.present();
    wait_for(|| canvas.width() > 600);
    canvas.open_page(a.clone());
    wait_for(|| canvas.page_path().as_ref() == Some(&a));
    let line = |y| canvas.test_line((180., y), (380., y));
    line(120.);
    canvas.save_in_background();
    assert!(canvas.imp().saving.get());
    // Write two must include write one, even if its completion callback has
    // not been dispatched by GTK when the close request arrives.
    line(180.);
    assert!(canvas.save_blocking());
    assert_eq!(PageDir::new(&a).load_free_ink().unwrap().strokes.len(), 2);
    line(240.);
    canvas.save_in_background();
    line(300.);
    canvas.open_page(b.clone());
    wait_for(|| canvas.page_path().as_ref() == Some(&b));
    assert_eq!(PageDir::new(&a).load_free_ink().unwrap().strokes.len(), 4);

    line(360.);
    let moved = tmp.path().join("Moved");
    fs::rename(&b, &moved).unwrap();
    assert!(!canvas.close_page());
    assert!(!b.exists());
    assert_eq!(canvas.test_ink().len(), 1);
    canvas.open_page(a.clone());
    wait_for(|| !canvas.imp().saving.get() && canvas.imp().save_failed.get());
    assert_eq!(canvas.page_path().as_ref(), Some(&b));
    fs::rename(moved, &b).unwrap();
    assert!(canvas.save_blocking());
    assert_eq!(PageDir::new(&b).load_free_ink().unwrap().strokes.len(), 1);
    // Click A then B before A completes. A must never replace B.
    let target = a.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    canvas.start_session(move || {
        let loaded = open_any(&target);
        tx.send(()).unwrap();
        loaded
    });
    canvas.open_page(b.clone());
    wait_for(|| rx.try_recv().is_ok());
    let end = Instant::now() + Duration::from_millis(100);
    wait_for(|| Instant::now() >= end);
    assert_eq!(canvas.page_path(), Some(b));
    assert!(canvas.close_page());
    window.close();
}
