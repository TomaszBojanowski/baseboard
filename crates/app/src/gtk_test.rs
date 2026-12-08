// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests with widgets. GTK runs on the one thread that initialized it,
//! while each test has a thread of its own, so the tests hand their
//! widgets work to one thread of GTK's and wait for it. GTK starts only on
//! the invisible X server of `tests/gtk-tests.sh`, which `meson test` runs
//! these tests on (D145), so that no test opens a window on the desktop of
//! whoever runs them. Elsewhere, and without a display, the tests with
//! widgets are skipped (`test_env::skip`). A warning or an error of GTK or
//! GLib during a test fails it.

use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use gtk::glib;

type Job = Box<dyn FnOnce() + Send>;

/// The warnings and errors logged since the last test took them.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Keeps the warnings and errors for `run` and logs everything as GLib
/// would.
fn record_warnings() {
    glib::log_set_writer_func(|level, fields| {
        if matches!(
            level,
            glib::LogLevel::Warning | glib::LogLevel::Critical | glib::LogLevel::Error
        ) {
            let field = |key| {
                fields
                    .iter()
                    .find(|field| field.key() == key)
                    .and_then(|field| field.value_str())
                    .unwrap_or_default()
            };
            let text = format!("{}: {}", field("GLIB_DOMAIN"), field("MESSAGE"));
            WARNINGS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(text);
        }
        glib::log_writer_default(level, fields)
    });
}

/// The thread of GTK, or why there is none.
fn gtk_thread() -> Result<&'static Mutex<mpsc::Sender<Job>>, &'static str> {
    static THREAD: OnceLock<Result<Mutex<mpsc::Sender<Job>>, &'static str>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            if std::env::var_os("BASEBOARD_TEST_DISPLAY").is_none_or(|display| display != "xvfb") {
                return Err(
                    "tests with widgets run only on the invisible X server of tests/gtk-tests.sh \
                     (meson test), never on the desktop",
                );
            }
            let (jobs, receive_jobs) = mpsc::channel::<Job>();
            let (started, receive_started) = mpsc::channel();
            thread::spawn(move || {
                // The tests share one process, which stays in the "C"
                // locale: the texts are the English ones.
                gtk::disable_setlocale();
                record_warnings();
                // libadwaita as in the app: its widgets build their
                // content only after it has started.
                let ok = adw::init().is_ok();
                let _ = started.send(ok);
                if ok {
                    for job in receive_jobs {
                        job();
                    }
                }
            });
            receive_started
                .recv()
                .unwrap_or(false)
                .then(|| Mutex::new(jobs))
                .ok_or("no display")
        })
        .as_ref()
        .map_err(|why| *why)
}

/// Registers the resources of the app, once, for a test of a page made
/// from its template.
pub fn resources() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        gtk::gio::resources_register_include!("baseboard.gresource")
            .expect("the resource bundle is built into the tests");
    });
}

/// Runs `f` with the styles of the app and the font of a GNOME session
/// (Adwaita Sans 11), as its window has them, then takes them off again:
/// for tests that measure text.
pub fn in_app_style(f: impl FnOnce()) {
    let display = gtk::gdk::Display::default().expect("the tests of GTK have a display");
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let settings = gtk::Settings::for_display(&display);
    let font = settings.gtk_font_name();
    settings.set_gtk_font_name(Some("Adwaita Sans 11"));
    f();
    settings.set_gtk_font_name(font.as_deref());
    gtk::style_context_remove_provider_for_display(&display, &css);
}

/// How many times `object` notifies `property` while `f` runs.
pub fn notifications(
    object: &impl glib::prelude::IsA<glib::Object>,
    property: &str,
    f: impl FnOnce(),
) -> u32 {
    use glib::prelude::ObjectExt;

    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = count.clone();
    let handler = object.connect_notify_local(Some(property), move |_, _| {
        seen.set(seen.get() + 1);
    });
    f();
    object.disconnect(handler);
    count.get()
}

/// Lets the main loop of GTK run for `time`, e.g. for a timeout.
pub fn wait(time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(5));
    }
}

/// Lets `window`, which is shown, draw `frames` more frames, as GTK does
/// by itself after a change: each one lays out what changed before it is
/// drawn. Fails after ten seconds without them.
pub fn draw(window: &gtk::Window, frames: u32) {
    use gtk::prelude::*;

    let clock = window
        .frame_clock()
        .expect("a window that is shown has a frame clock");
    let drawn = std::rc::Rc::new(std::cell::Cell::new(0));
    let handler = clock.connect_after_paint({
        let drawn = drawn.clone();
        move |_| drawn.set(drawn.get() + 1)
    });
    let start = Instant::now();
    while drawn.get() < frames {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no frame in 10 s"
        );
        clock.request_phase(gtk::gdk::FrameClockPhase::AFTER_PAINT);
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(1));
    }
    clock.disconnect(handler);
}

/// Runs `test` on the thread of GTK; a failure there fails the test.
/// Outside `tests/gtk-tests.sh`, and without a display, the test is
/// skipped.
pub fn run(name: &str, test: impl FnOnce() + Send + 'static) {
    let thread = match gtk_thread() {
        Ok(thread) => thread,
        Err(why) => {
            crate::test_env::skip(name, why);
            return;
        }
    };
    let (done, receive_done) = mpsc::channel();
    let job: Job = Box::new(move || {
        let result = panic::catch_unwind(AssertUnwindSafe(test));
        let warnings = std::mem::take(&mut *WARNINGS.lock().unwrap_or_else(|e| e.into_inner()));
        let result = match result {
            Ok(()) if !warnings.is_empty() => {
                panic::catch_unwind(|| panic!("GTK or GLib warned: {warnings:#?}"))
            }
            other => other,
        };
        let _ = done.send(result);
    });
    thread
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(job)
        .expect("the thread of GTK is gone");
    if let Err(failure) = receive_done.recv().expect("the thread of GTK is gone") {
        panic::resume_unwind(failure);
    }
}
