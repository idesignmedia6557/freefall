//! Freefall Live for Linux: a floating companion over every app. Click the
//! drop to ask in words or turn on Live and talk; it acts while you speak.
//!
//! Started by the AppImage (`Freefall-Live.AppImage ui`), which sets
//! `FREEFALL_BRAIN_CMD`. Options: `--panel` opens the panel, `--settings` opens Settings, `--live` turns
//! Live on, `--ask TEXT` sends a typed request. `FREEFALL_UI_FAKE=1` uses the fixture screen and a
//! synthetic voice instead of this computer's screen and microphone.

mod brain;
mod claude;
mod draw;
mod engine;
mod models;
mod settings;
mod settings_ui;
mod theme;
mod ui;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

const APP_ID: &str = "dev.freefall.Live";

fn main() -> glib::ExitCode {
    // The screen picked once is reused, so the picker shows on the first
    // request only. SAFETY: no other thread exists yet.
    unsafe { std::env::set_var("FREEFALL_PORTAL_RESTORE", "1") };
    // One companion: a second launch hands its options to the running one
    // (`--ask` from a launcher or a script reaches the open window).
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let shown: Rc<RefCell<Option<Rc<ui::App>>>> = Rc::new(RefCell::new(None));
    app.connect_command_line(move |app, cmd| {
        let args: Vec<String> = cmd
            .arguments()
            .iter()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let existing = shown.borrow().clone();
        let a = match existing {
            Some(a) => {
                // A bare second launch (the app launcher) toggles the panel.
                if args.is_empty() {
                    a.toggle_panel();
                }
                a
            }
            None => {
                if !gtk4_layer_shell::is_supported() {
                    eprintln!(
                        "Freefall Live needs a Wayland desktop with the layer-shell protocol (Hyprland, Sway, KDE Plasma...)."
                    );
                }
                let p = theme::pick();
                let css = gtk::CssProvider::new();
                css.load_from_string(&theme::css(&p));
                if let Some(display) = gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
                }
                let a = ui::App::build(app, p);
                *shown.borrow_mut() = Some(a.clone());
                a
            }
        };
        // `--panel` opens the panel; `--live` turns Live on at once.
        if args.iter().any(|x| x == "--panel") {
            a.set_panel(true);
        }
        if args.iter().any(|x| x == "--live") {
            a.go_live();
        }
        // `--settings` opens Settings.
        if args.iter().any(|x| x == "--settings") {
            settings_ui::open(&a);
        }
        // `--ask TEXT` sends a typed request at once.
        if let Some(text) = args.iter().position(|x| x == "--ask").and_then(|i| args.get(i + 1)) {
            a.set_panel(true);
            a.ask(text);
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
