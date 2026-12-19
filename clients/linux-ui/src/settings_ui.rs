//! Settings: what Freefall may do when you ask, the API keys the brain
//! gets, the models it uses (listed by each provider as soon as its key is
//! there), and where the drop sits.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{Align, Orientation, glib};
use gtk4_layer_shell::{Edge, LayerShell};

use crate::models::{self, Model, PROVIDERS, Use};
use crate::settings::{self, Settings};
use crate::ui::App;

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class(class);
    l.set_xalign(0.0);
    l.set_wrap(true);
    l
}

fn card(title: &str) -> gtk::Box {
    let b = gtk::Box::new(Orientation::Vertical, 10);
    b.add_css_class("card");
    b.append(&label(title, "label"));
    b
}

fn link(text: &str, url: &'static str, win: &gtk::Window) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("fflink");
    b.set_tooltip_text(Some(url));
    let win = win.downgrade();
    b.connect_clicked(move |_| {
        let parent = win.upgrade();
        gtk::UriLauncher::new(url).launch(parent.as_ref(), None::<&gtk::gio::Cancellable>, |_| {});
    });
    b
}

/// Fills a model list: the pick, the provider prefix, what for, the model to keep.
type Loader = dyn Fn(&ModelPick, &'static str, Use, String);

/// A drop-down of models: the ids behind its rows, "Default" first.
#[derive(Clone)]
struct ModelPick {
    drop: gtk::DropDown,
    list: gtk::StringList,
    ids: Rc<RefCell<Vec<String>>>,
    note: gtk::Label,
}

impl ModelPick {
    fn new(first: &str) -> ModelPick {
        let list = gtk::StringList::new(&[first]);
        // Typing in the open list filters it (OpenRouter lists hundreds).
        let by_name = gtk::PropertyExpression::new(gtk::StringObject::static_type(), None::<gtk::Expression>, "string");
        let drop = gtk::DropDown::new(Some(list.clone()), Some(by_name));
        drop.set_enable_search(true);
        drop.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
        drop.set_hexpand(true);
        let note = label("", "caption");
        note.set_visible(false);
        ModelPick {
            drop,
            list,
            ids: Rc::new(RefCell::new(vec![String::new()])),
            note,
        }
    }

    /// Show `models`, keeping `keep` selected (added when the list lacks it).
    fn fill(&self, models: &[Model], keep: &str) {
        let mut ids = vec![String::new()];
        let mut names: Vec<String> = Vec::new();
        for m in models {
            ids.push(m.id.clone());
            names.push(m.label.clone());
        }
        if !keep.is_empty() && !ids.iter().any(|i| i == keep) {
            ids.push(keep.to_string());
            names.push(format!("{keep} (saved)"));
        }
        let first = self.list.string(0).map(|s| s.to_string()).unwrap_or_default();
        let refs: Vec<&str> = std::iter::once(first.as_str())
            .chain(names.iter().map(String::as_str))
            .collect();
        self.list.splice(0, self.list.n_items(), &refs);
        let at = ids.iter().position(|i| i == keep).unwrap_or(0);
        *self.ids.borrow_mut() = ids;
        self.drop.set_selected(at as u32);
    }

    fn selected(&self) -> String {
        self.ids
            .borrow()
            .get(self.drop.selected() as usize)
            .cloned()
            .unwrap_or_default()
    }

    fn say(&self, text: &str) {
        self.note.set_text(text);
        self.note.set_visible(!text.is_empty());
    }
}

pub fn open(app: &Rc<App>) {
    let (s, keys) = {
        let m = app.m.borrow();
        (m.settings.clone(), m.keys.clone())
    };
    let win = gtk::Window::builder()
        .title("Freefall Settings")
        .default_width(520)
        .default_height(760)
        .modal(false)
        .build();
    win.set_application(Some(&app.app));
    win.add_css_class("settings");
    win.add_css_class("ff");

    let root = gtk::Box::new(Orientation::Vertical, 14);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);
    root.append(&label("Settings", "heading"));

    // ---- when you ask
    let ask = card("When you ask");
    let segments = gtk::Box::new(Orientation::Horizontal, 2);
    segments.add_css_class("segments");
    segments.set_homogeneous(true);
    let choices = [
        ("dry-run", gtk::Button::with_label("Show what it would do")),
        ("background", gtk::Button::with_label("Work in an app")),
        ("drive", gtk::Button::with_label("Use keyboard and mouse")),
    ];
    for (_, b) in &choices {
        b.add_css_class("segment");
        b.child()
            .and_then(|c| c.downcast::<gtk::Label>().ok())
            .inspect(|l| l.set_wrap(true));
        segments.append(b);
    }
    ask.append(&segments);
    let app_row = gtk::Box::new(Orientation::Horizontal, 10);
    let app_label = label("App", "callout");
    app_label.set_width_chars(10);
    let app_entry = gtk::Entry::new();
    app_entry.set_placeholder_text(Some("for example: firefox"));
    app_entry.set_text(&s.app);
    app_entry.set_hexpand(true);
    app_row.append(&app_label);
    app_row.append(&app_entry);
    ask.append(&app_row);
    let allow = gtk::CheckButton::with_label(
        "I allow Freefall to press keys, click and open apps anywhere on my screen. Stop on the bubble ends it at once.",
    );
    allow.set_active(s.drive_allowed);
    if let Some(l) = allow.last_child().and_then(|c| c.downcast::<gtk::Label>().ok()) {
        l.set_wrap(true);
    }
    ask.append(&allow);
    let mode_caption = label("", "caption");
    ask.append(&mode_caption);
    let mode = Rc::new(RefCell::new(s.mode.clone()));
    let paint = {
        let buttons: Vec<(&'static str, gtk::Button)> = choices.iter().map(|(k, b)| (*k, b.clone())).collect();
        let (app_row, allow, mode_caption, mode) = (app_row.clone(), allow.clone(), mode_caption.clone(), mode.clone());
        move || {
            let now = mode.borrow().clone();
            for (k, b) in &buttons {
                b.set_css_classes(if *k == now { &["segment", "on"] } else { &["segment"] });
            }
            app_row.set_visible(now == "background");
            allow.set_visible(now == "drive");
            mode_caption.set_text(match now.as_str() {
                "background" => {
                    "Freefall presses buttons and types inside this app only, without moving your mouse. \
                     Stop on the bubble ends it."
                }
                "drive" => {
                    "Freefall opens apps, types and clicks on your whole screen, as you would. \
                     Watch it, and press Stop on the bubble to end it at any moment."
                }
                _ => "Freefall plans each step and shows it, and clicks nothing. Safe for trying it out.",
            });
        }
    };
    paint();
    for (k, b) in &choices {
        let (mode, paint, k) = (mode.clone(), paint.clone(), *k);
        b.connect_clicked(move |_| {
            *mode.borrow_mut() = k.into();
            paint();
        });
    }
    root.append(&ask);

    // ---- permission: ask before steps, or not
    let perm = card("Permission");
    let perm_row = gtk::Box::new(Orientation::Horizontal, 2);
    perm_row.add_css_class("segments");
    perm_row.set_homogeneous(true);
    let auto_btn = gtk::Button::with_label("Auto permit");
    let manual_btn = gtk::Button::with_label("Manual");
    for b in [&auto_btn, &manual_btn] {
        b.add_css_class("segment");
        perm_row.append(b);
    }
    perm.append(&perm_row);
    let perm_caption = label("", "caption");
    perm.append(&perm_caption);
    let allow_all = Rc::new(Cell::new(s.allow_all));
    let paint_perm = {
        let (auto_btn, manual_btn, perm_caption, allow_all) = (
            auto_btn.clone(),
            manual_btn.clone(),
            perm_caption.clone(),
            allow_all.clone(),
        );
        move || {
            let on = allow_all.get();
            auto_btn.set_css_classes(if on { &["segment", "on"] } else { &["segment"] });
            manual_btn.set_css_classes(if on { &["segment"] } else { &["segment", "on"] });
            perm_caption.set_text(if on {
                "Freefall types, presses Enter and sends without asking first. The chat lists each step it \
                 allowed itself. Stop on the bubble still ends everything at once."
            } else {
                "Before typing that presses Enter, or sending anything, Freefall asks \"Allow this step?\" \
                 in the bubble and waits for you."
            });
        }
    };
    paint_perm();
    for (b, on) in [(&auto_btn, true), (&manual_btn, false)] {
        let (allow_all, paint_perm) = (allow_all.clone(), paint_perm.clone());
        b.connect_clicked(move |_| {
            allow_all.set(on);
            paint_perm();
        });
    }
    root.append(&perm);

    // ---- keys
    let keys_card = card("API keys");
    let grid = gtk::Grid::new();
    grid.set_row_spacing(8);
    grid.set_column_spacing(10);
    let mut fields: Vec<(String, gtk::PasswordEntry, Rc<Cell<bool>>)> = Vec::new();
    for (i, p) in PROVIDERS.iter().enumerate() {
        let row = i as i32 * 2;
        let l = label(p.name, "callout");
        l.set_width_chars(16);
        let e = gtk::PasswordEntry::new();
        e.set_show_peek_icon(true);
        e.set_hexpand(true);
        let saved = keys.get(p.key).is_some_and(|v| !v.is_empty());
        e.set_placeholder_text(Some(if saved { "Saved (type to replace)" } else { "Not set" }));
        let forget = gtk::Button::with_label("Remove");
        forget.add_css_class("fflink");
        forget.set_sensitive(saved);
        let removed = Rc::new(Cell::new(false));
        {
            let (e, removed) = (e.clone(), removed.clone());
            forget.connect_clicked(move |b| {
                removed.set(true);
                e.set_text("");
                e.set_placeholder_text(Some("Removed when you save"));
                b.set_sensitive(false);
            });
        }
        let get = link(p.get_key_label, p.get_key, &win);
        get.set_halign(Align::Start);
        grid.attach(&l, 0, row, 1, 1);
        grid.attach(&e, 1, row, 1, 1);
        grid.attach(&forget, 2, row, 1, 1);
        grid.attach(&get, 1, row + 1, 2, 1);
        fields.push((p.key.to_string(), e, removed));
    }
    keys_card.append(&grid);
    keys_card.append(&label(
        "Live mode needs a Gemini key. For Claude models, sign in to the Anthropic Console with your Claude account \
         and create a key: a Claude Pro or Max plan itself cannot be used by other apps (Anthropic's terms), but \
         Claude Code on your plan can drive Freefall through its MCP connection. Keys stay in \
         ~/.config/freefall-live/keys.env, readable only by you.",
        "caption",
    ));
    root.append(&keys_card);

    // ---- models
    let models_card = card("Models");
    // The key for a provider: the one being typed, else the saved one.
    let key_for = {
        let fields: Vec<(String, gtk::PasswordEntry, Rc<Cell<bool>>)> = fields.clone();
        let keys = keys.clone();
        Rc::new(move |env: &str| -> Option<String> {
            let (_, e, removed) = fields.iter().find(|(n, _, _)| n == env)?;
            let typed = e.text().trim().to_string();
            if !typed.is_empty() {
                return Some(typed);
            }
            if removed.get() {
                return None;
            }
            keys.get(env).filter(|v| !v.is_empty()).cloned()
        })
    };
    let (saved_prefix, saved_model) = match s.planner.split_once(':') {
        Some((p, m)) => (p.to_string(), m.to_string()),
        None => (String::new(), String::new()),
    };
    let names: Vec<&str> = std::iter::once("Automatic")
        .chain(PROVIDERS.iter().map(|p| p.name))
        .collect();
    let provider_drop = gtk::DropDown::from_strings(&names);
    let at = PROVIDERS
        .iter()
        .position(|p| p.prefix == saved_prefix)
        .map(|i| i + 1)
        .unwrap_or(0);
    provider_drop.set_selected(at as u32);
    let typed_pick = ModelPick::new("Provider's default");
    let typed_row = gtk::Box::new(Orientation::Horizontal, 10);
    let typed_label = label("Typed requests", "callout");
    typed_label.set_width_chars(16);
    typed_row.append(&typed_label);
    typed_row.append(&provider_drop);
    models_card.append(&typed_row);
    let typed_model_row = gtk::Box::new(Orientation::Horizontal, 10);
    let spacer = label("", "callout");
    spacer.set_width_chars(16);
    typed_model_row.append(&spacer);
    typed_model_row.append(&typed_pick.drop);
    models_card.append(&typed_model_row);
    models_card.append(&typed_pick.note);
    let live_pick = ModelPick::new("Default (gemini-live)");
    let live_row = gtk::Box::new(Orientation::Horizontal, 10);
    let live_label = label("Live voice (Gemini)", "callout");
    live_label.set_width_chars(16);
    live_row.append(&live_label);
    live_row.append(&live_pick.drop);
    models_card.append(&live_row);
    models_card.append(&live_pick.note);
    let auto = settings::planner(
        &Settings {
            planner: String::new(),
            ..s.clone()
        },
        &keys,
    )
    .unwrap_or_else(|| "the brain's default".into());
    models_card.append(&label(
        &format!("Automatic uses {auto}. Each list comes from the provider as soon as its key is entered."),
        "caption",
    ));
    root.append(&models_card);

    // Lists already fetched, by provider, use and key.
    type Cache = HashMap<(String, bool, String), Result<Vec<Model>, String>>;
    let cache: Rc<RefCell<Cache>> = Rc::new(RefCell::new(HashMap::new()));
    // Fill `pick` with `prefix`'s models (`what`), fetching them off the UI thread.
    let load: Rc<Loader> = {
        let (cache, key_for) = (cache.clone(), key_for.clone());
        Rc::new(move |pick: &ModelPick, prefix: &'static str, what: Use, keep: String| {
            let Some(p) = models::provider(prefix) else { return };
            let Some(key) = key_for(p.key) else {
                pick.fill(&[], &keep);
                pick.say(&format!("Add a {} key above to see its models.", p.name));
                return;
            };
            let id = (prefix.to_string(), what == Use::Live, key.clone());
            if let Some(found) = cache.borrow().get(&id).cloned() {
                match found {
                    Ok(list) => {
                        pick.fill(&list, &keep);
                        pick.say("");
                    }
                    Err(e) => {
                        pick.fill(&[], &keep);
                        pick.say(&format!("Could not list {} models: {e}", p.name));
                    }
                }
                return;
            }
            pick.say(&format!("Loading {} models\u{2026}", p.name));
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(models::fetch(prefix, &key, what));
            });
            let (pick, cache, name) = (pick.clone(), cache.clone(), p.name);
            glib::timeout_add_local(Duration::from_millis(100), move || match rx.try_recv() {
                Ok(result) => {
                    match &result {
                        Ok(list) => {
                            pick.fill(list, &keep);
                            pick.say("");
                        }
                        Err(e) => {
                            pick.fill(&[], &keep);
                            pick.say(&format!("Could not list {name} models: {e}"));
                        }
                    }
                    cache.borrow_mut().insert(id.clone(), result);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            });
        })
    };
    let refresh_typed = {
        let (provider_drop, typed_pick, load) = (provider_drop.clone(), typed_pick.clone(), load.clone());
        let (saved_prefix, saved_model) = (saved_prefix.clone(), saved_model.clone());
        Rc::new(move || {
            let i = provider_drop.selected() as usize;
            match i.checked_sub(1).and_then(|i| PROVIDERS.get(i)) {
                None => {
                    typed_pick.fill(&[], "");
                    typed_pick.drop.set_sensitive(false);
                    typed_pick.say("");
                }
                Some(p) => {
                    typed_pick.drop.set_sensitive(true);
                    let keep = if p.prefix == saved_prefix {
                        saved_model.clone()
                    } else {
                        String::new()
                    };
                    load(&typed_pick, p.prefix, Use::Typed, keep);
                }
            }
        })
    };
    let refresh_live = {
        let (live_pick, load, keep) = (live_pick.clone(), load.clone(), s.live_model.clone());
        Rc::new(move || load(&live_pick, "gemini", Use::Live, keep.clone()))
    };
    refresh_typed();
    refresh_live();
    {
        let refresh_typed = refresh_typed.clone();
        provider_drop.connect_selected_notify(move |_| refresh_typed());
    }
    // A key typed or pasted: list its models once typing pauses.
    for (env, e, _) in &fields {
        let generation = Rc::new(Cell::new(0u32));
        let (env, refresh_typed, refresh_live, provider_drop) = (
            env.clone(),
            refresh_typed.clone(),
            refresh_live.clone(),
            provider_drop.clone(),
        );
        e.connect_changed(move |_| {
            let g = generation.get() + 1;
            generation.set(g);
            let (generation, env, refresh_typed, refresh_live, provider_drop) = (
                generation.clone(),
                env.clone(),
                refresh_typed.clone(),
                refresh_live.clone(),
                provider_drop.clone(),
            );
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                if generation.get() != g {
                    return;
                }
                let shown = (provider_drop.selected() as usize)
                    .checked_sub(1)
                    .and_then(|i| PROVIDERS.get(i))
                    .is_some_and(|p| p.key == env);
                if shown {
                    refresh_typed();
                } else if let Some(i) = PROVIDERS.iter().position(|p| p.key == env)
                    && provider_drop.selected() == 0
                {
                    // A first key: show its models straight away.
                    provider_drop.set_selected(i as u32 + 1);
                }
                if env == "GEMINI_API_KEY" {
                    refresh_live();
                }
            });
        });
    }

    // ---- position
    let place = card("The bubble");
    let place_row = gtk::Box::new(Orientation::Horizontal, 10);
    place_row.append(&label("Drag the drop to move it.", "callout"));
    let spacer = gtk::Box::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    place_row.append(&spacer);
    let reset = gtk::Button::with_label("Back to the corner");
    reset.add_css_class("secondary");
    place_row.append(&reset);
    place.append(&place_row);
    root.append(&place);
    {
        let a = Rc::downgrade(app);
        reset.connect_clicked(move |_| {
            let Some(a) = a.upgrade() else { return };
            let d = Settings::default();
            a.w.win.set_margin(Edge::Right, d.right);
            a.w.win.set_margin(Edge::Bottom, d.bottom);
            let mut m = a.m.borrow_mut();
            m.settings.right = d.right;
            m.settings.bottom = d.bottom;
            let _ = settings::save(&m.settings);
        });
    }

    let error = label("", "error");
    error.set_visible(false);
    root.append(&error);
    let buttons = gtk::Box::new(Orientation::Horizontal, 8);
    buttons.set_halign(Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    cancel.add_css_class("secondary");
    let save = gtk::Button::with_label("Save");
    save.add_css_class("primary");
    buttons.append(&cancel);
    buttons.append(&save);
    root.append(&buttons);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&root));
    win.set_child(Some(&scroll));

    {
        let win = win.clone();
        cancel.connect_clicked(move |_| win.close());
    }
    {
        let (win, a) = (win.clone(), Rc::downgrade(app));
        save.connect_clicked(move |_| {
            let Some(a) = a.upgrade() else { return };
            let mut m = a.m.borrow_mut();
            let mut new_keys: BTreeMap<String, String> = m.keys.clone();
            for (name, e, removed) in &fields {
                let typed = e.text().trim().to_string();
                if !typed.is_empty() {
                    new_keys.insert(name.clone(), typed);
                } else if removed.get() {
                    new_keys.remove(name);
                }
            }
            let mut new = m.settings.clone();
            new.mode = mode.borrow().clone();
            new.app = app_entry.text().trim().to_string();
            new.drive_allowed = allow.is_active();
            new.allow_all = allow_all.get();
            new.planner = match (provider_drop.selected() as usize)
                .checked_sub(1)
                .and_then(|i| PROVIDERS.get(i))
            {
                None => String::new(),
                Some(p) => {
                    let model = typed_pick.selected();
                    if model.is_empty() {
                        // The provider's default: what Automatic would pick for this key alone.
                        let only: BTreeMap<String, String> = new_keys
                            .iter()
                            .filter(|(k, _)| *k == p.key)
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        settings::planner(&Settings::default(), &only).unwrap_or_default()
                    } else {
                        format!("{}:{model}", p.prefix)
                    }
                }
            };
            new.live_model = live_pick.selected();
            if new.mode == "background" && new.app.is_empty() {
                error.set_text("Work in an app needs the app's name, for example firefox.");
                error.set_visible(true);
                return;
            }
            if new.mode == "drive" && !new.drive_allowed {
                error.set_text("Tick the box to allow keyboard and mouse control, or choose another option.");
                error.set_visible(true);
                return;
            }
            let brain_changed =
                new_keys != m.keys || new.planner != m.settings.planner || new.live_model != m.settings.live_model;
            if let Err(e) = settings::save(&new).and_then(|_| settings::save_keys(&new_keys)) {
                error.set_text(&e);
                error.set_visible(true);
                return;
            }
            m.settings = new;
            m.keys = new_keys;
            drop(m);
            if brain_changed {
                // The brain reads keys at start: restart it now, or after
                // the running request.
                if a.busy() {
                    a.m.borrow_mut().restart_brain = true;
                } else {
                    a.start_brain();
                }
            }
            win.close();
        });
    }
    win.present();
}
