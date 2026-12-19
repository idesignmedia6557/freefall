//! The companion window: a Wayland overlay in the bottom-right corner with
//! the drop, its status pill (state dot, word, microphone wave, stop), the
//! speech bubble, and the panel the drop opens (chat box, Live switch,
//! consent, recent messages, Settings, Quit).

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use freefall_client_core::runner::RunEvent;
use gtk::prelude::*;
use gtk::{Align, Orientation, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::brain::Brain;
use crate::draw::{self, DropFrame, State};
use crate::engine::{self, Job, Msg, Run, Target};
use crate::settings::{self, Settings};
use crate::theme::Palette;

const DROP_AREA: i32 = 76;
const DROP_SIZE: f64 = 44.0;
const CHAT_KEEP: usize = 80;

pub struct Widgets {
    pub win: gtk::ApplicationWindow,
    drop: gtk::DrawingArea,
    pill: gtk::Box,
    dot: gtk::DrawingArea,
    mic_icon: gtk::Image,
    word: gtk::Label,
    wave: gtk::DrawingArea,
    bubble: gtk::Label,
    panel: gtk::Box,
    status: gtk::Label,
    entry: gtk::Entry,
    send: gtk::Button,
    live: gtk::Switch,
    live_caption: gtk::Label,
    consent: gtk::Box,
    consent_text: gtk::Label,
    chat: gtk::Box,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
}

struct Bubble {
    text: String,
    transcript: bool,
    at: Instant,
}

pub struct Model {
    pub p: Palette,
    start: Instant,
    state: State,
    state_at: Instant,
    mic: f64,
    levels: VecDeque<f32>,
    bubble: Option<Bubble>,
    shown: (String, bool, f64),
    burst: Option<Instant>,
    hover: bool,
    pub settings: Settings,
    pub keys: BTreeMap<String, String>,
    brain: Option<Brain>,
    brain_starting: bool,
    /// Restart the brain once the running job ends (Settings changed).
    pub restart_brain: bool,
    pending: Option<Job>,
    run: Option<Run>,
    steps: usize,
    /// Live said it is on (the microphone is open).
    live_on: bool,
    quiet_switch: bool,
    tx: Sender<Msg>,
}

pub struct App {
    pub app: gtk::Application,
    pub w: Widgets,
    pub m: RefCell<Model>,
    rx: Receiver<Msg>,
    /// The rectangles that take clicks, last set on the surface.
    input: RefCell<Vec<[i32; 4]>>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class(class);
    l.set_xalign(0.0);
    l
}

fn button(text: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class(class);
    b.set_can_focus(false);
    b
}

fn icon_button(icon: &str, class: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class(class);
    b.set_tooltip_text(Some(tip));
    b.set_can_focus(false);
    b
}

impl App {
    pub fn build(app: &gtk::Application, p: Palette) -> Rc<App> {
        let s = settings::load();
        let keys = settings::load_keys();
        let (tx, rx) = channel();

        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Freefall")
            .build();
        win.add_css_class("freefall");
        win.add_css_class("ff");
        win.init_layer_shell();
        win.set_layer(Layer::Overlay);
        win.set_namespace(Some("freefall"));
        win.set_anchor(Edge::Bottom, true);
        win.set_anchor(Edge::Right, true);
        win.set_margin(Edge::Right, s.right);
        win.set_margin(Edge::Bottom, s.bottom);
        win.set_keyboard_mode(KeyboardMode::None);

        let root = gtk::Box::new(Orientation::Vertical, 10);
        root.add_css_class("root");
        root.set_halign(Align::End);
        root.set_valign(Align::End);
        root.set_margin_top(14);
        root.set_margin_start(14);

        // ---- panel
        let panel = gtk::Box::new(Orientation::Vertical, 12);
        panel.add_css_class("panel");
        panel.set_width_request(340);
        panel.set_halign(Align::End);
        panel.set_margin_end(14);
        panel.set_visible(false);

        let header = gtk::Box::new(Orientation::Horizontal, 8);
        let mini = gtk::DrawingArea::new();
        mini.set_content_width(18);
        mini.set_content_height(18);
        mini.set_draw_func(move |_, cr, w, h| {
            let f = DropFrame {
                state: State::Idle,
                time: 0.0,
                mic: 0.0,
                burst: None,
                hover: false,
            };
            draw::draw_drop(cr, w as f64, h as f64, 16.0, &f, &p);
        });
        let title = label("Freefall", "title");
        title.set_hexpand(true);
        let gear = icon_button("emblem-system-symbolic", "icon", "Settings");
        let close = icon_button("window-close-symbolic", "icon", "Close");
        header.append(&mini);
        header.append(&title);
        header.append(&gear);
        header.append(&close);
        panel.append(&header);

        let status = label("", "callout");
        status.set_wrap(true);
        status.set_visible(false);
        panel.append(&status);

        let ask_row = gtk::Box::new(Orientation::Horizontal, 8);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Ask Freefall to do something"));
        entry.set_hexpand(true);
        let send = gtk::Button::from_icon_name("go-up-symbolic");
        send.add_css_class("send");
        send.set_tooltip_text(Some("Send"));
        send.set_can_focus(false);
        ask_row.append(&entry);
        ask_row.append(&send);
        panel.append(&ask_row);
        let hint = label(
            "Instant: \u{201C}scroll down\u{201D}, \u{201C}open the second result\u{201D}",
            "caption",
        );
        panel.append(&hint);

        let live_row = gtk::Box::new(Orientation::Horizontal, 10);
        live_row.add_css_class("row");
        let live_text = gtk::Box::new(Orientation::Vertical, 2);
        live_text.append(&label("Live", "label"));
        let live_caption = label("Talk, and it acts while you speak", "caption");
        live_caption.set_wrap(true);
        live_text.append(&live_caption);
        live_text.set_hexpand(true);
        let live = gtk::Switch::new();
        live.set_valign(Align::Center);
        live.set_can_focus(false);
        live_row.append(&live_text);
        live_row.append(&live);
        panel.append(&live_row);

        let consent = gtk::Box::new(Orientation::Vertical, 8);
        consent.add_css_class("consent");
        consent.set_visible(false);
        let consent_text = gtk::Label::new(None);
        consent_text.set_wrap(true);
        consent_text.set_xalign(0.0);
        consent_text.set_max_width_chars(40);
        let consent_buttons = gtk::Box::new(Orientation::Horizontal, 8);
        consent_buttons.set_halign(Align::End);
        let deny = button("Not now", "secondary");
        let allow = button("Allow", "primary");
        consent_buttons.append(&deny);
        consent_buttons.append(&allow);
        consent.append(&consent_text);
        consent.append(&consent_buttons);
        panel.append(&consent);

        let hair = gtk::Box::new(Orientation::Horizontal, 0);
        hair.add_css_class("hairline");
        panel.append(&hair);
        let recent = gtk::Box::new(Orientation::Horizontal, 0);
        let recent_label = label("RECENT", "section");
        recent_label.set_hexpand(true);
        let clear = button("Clear", "fflink");
        recent.append(&recent_label);
        recent.append(&clear);
        panel.append(&recent);
        let chat = gtk::Box::new(Orientation::Vertical, 6);
        let empty = label(
            "Nothing yet. Ask for something above, or turn on Live and talk.",
            "callout",
        );
        empty.set_wrap(true);
        chat.append(&empty);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_max_content_height(240);
        scroller.set_propagate_natural_height(true);
        scroller.set_child(Some(&chat));
        panel.append(&scroller);

        let footer = gtk::Box::new(Orientation::Horizontal, 4);
        let open_settings = button("Settings", "fflink");
        let log = button("Brain log", "fflink");
        let claude = button("Ask Claude Code", "fflink");
        claude.set_tooltip_text(Some(
            "Open Claude Code in a terminal. It uses your Claude plan and works your screen through \
             Freefall's tools. What you typed above becomes its first message.",
        ));
        let spacer = gtk::Box::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let quit = button("Quit", "fflink");
        footer.append(&open_settings);
        footer.append(&log);
        footer.append(&claude);
        footer.append(&spacer);
        footer.append(&quit);
        panel.append(&footer);
        root.append(&panel);

        // ---- speech bubble
        let bubble = gtk::Label::new(None);
        bubble.add_css_class("bubble");
        bubble.set_wrap(true);
        bubble.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        bubble.set_max_width_chars(30);
        bubble.set_lines(4);
        bubble.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        bubble.set_xalign(0.0);
        bubble.set_halign(Align::End);
        bubble.set_margin_end(DROP_AREA / 2);
        bubble.set_visible(false);
        root.append(&bubble);

        // ---- pill + drop
        let row = gtk::Box::new(Orientation::Horizontal, 2);
        row.set_halign(Align::End);
        let pill = gtk::Box::new(Orientation::Horizontal, 7);
        pill.add_css_class("pill");
        pill.set_valign(Align::Center);
        pill.set_visible(false);
        let dot = gtk::DrawingArea::new();
        dot.set_content_width(6);
        dot.set_content_height(6);
        dot.set_valign(Align::Center);
        let mic_icon = gtk::Image::from_icon_name("audio-input-microphone-symbolic");
        mic_icon.add_css_class("mic");
        mic_icon.set_pixel_size(12);
        let word = label("", "word");
        let wave = gtk::DrawingArea::new();
        wave.set_content_width(46);
        wave.set_content_height(14);
        wave.set_valign(Align::Center);
        let stop = gtk::Button::new();
        stop.add_css_class("stop");
        stop.set_valign(Align::Center);
        stop.set_tooltip_text(Some("Stop"));
        stop.set_can_focus(false);
        let square = gtk::Box::new(Orientation::Horizontal, 0);
        square.add_css_class("square");
        square.set_halign(Align::Center);
        square.set_valign(Align::Center);
        stop.set_child(Some(&square));
        pill.append(&dot);
        pill.append(&mic_icon);
        pill.append(&word);
        pill.append(&wave);
        pill.append(&stop);
        let drop = gtk::DrawingArea::new();
        drop.set_content_width(DROP_AREA);
        drop.set_content_height(DROP_AREA);
        drop.set_tooltip_text(Some("Freefall: click to open, drag to move"));
        drop.set_cursor_from_name(Some("pointer"));
        row.append(&pill);
        row.append(&drop);
        root.append(&row);
        win.set_child(Some(&root));

        let this = Rc::new(App {
            app: app.clone(),
            w: Widgets {
                win,
                drop,
                pill,
                dot,
                mic_icon,
                word,
                wave,
                bubble,
                panel,
                status,
                entry,
                send,
                live,
                live_caption,
                consent,
                consent_text,
                chat,
                scroller,
                empty,
            },
            m: RefCell::new(Model {
                p,
                start: Instant::now(),
                state: State::Idle,
                state_at: Instant::now(),
                mic: 0.0,
                levels: VecDeque::new(),
                bubble: None,
                shown: (String::new(), false, -1.0),
                burst: None,
                hover: false,
                settings: s,
                keys,
                brain: None,
                brain_starting: false,
                restart_brain: false,
                pending: None,
                run: None,
                steps: 0,
                live_on: false,
                quiet_switch: false,
                tx,
            }),
            rx,
            input: RefCell::new(Vec::new()),
        });
        this.wire(&gear, &close, &allow, &deny, &clear, &open_settings, &log, &quit, &stop);
        this.wire_claude(&claude);
        this.start_brain();
        this.w.win.present();
        this
    }

    #[allow(clippy::too_many_arguments)]
    fn wire(
        self: &Rc<Self>,
        gear: &gtk::Button,
        close: &gtk::Button,
        allow: &gtk::Button,
        deny: &gtk::Button,
        clear: &gtk::Button,
        open_settings: &gtk::Button,
        log: &gtk::Button,
        quit: &gtk::Button,
        stop: &gtk::Button,
    ) {
        let w = &self.w;
        // Drawing.
        let me = Rc::downgrade(self);
        w.drop.set_draw_func(move |_, cr, width, height| {
            if let Some(a) = me.upgrade() {
                let m = a.m.borrow();
                let t = m.start.elapsed().as_secs_f64();
                let f = DropFrame {
                    state: m.state,
                    time: t,
                    mic: m.mic,
                    burst: m.burst.map(|b| b.elapsed().as_secs_f64()),
                    hover: m.hover,
                };
                draw::draw_drop(cr, width as f64, height as f64, DROP_SIZE, &f, &m.p);
            }
        });
        let me = Rc::downgrade(self);
        w.dot.set_draw_func(move |_, cr, width, height| {
            if let Some(a) = me.upgrade() {
                let m = a.m.borrow();
                draw::draw_dot(
                    cr,
                    width as f64,
                    height as f64,
                    m.state,
                    m.start.elapsed().as_secs_f64(),
                    &m.p,
                );
            }
        });
        let me = Rc::downgrade(self);
        w.wave.set_draw_func(move |_, cr, width, height| {
            if let Some(a) = me.upgrade() {
                let m = a.m.borrow();
                let levels: Vec<f32> = m.levels.iter().copied().collect();
                draw::draw_wave(
                    cr,
                    width as f64,
                    height as f64,
                    &levels,
                    m.start.elapsed().as_secs_f64(),
                    &m.p,
                );
            }
        });

        // Drop: click opens the panel, drag moves the companion.
        let drag = gtk::GestureDrag::new();
        let origin = Rc::new(RefCell::new((0, 0, false)));
        {
            let me = Rc::downgrade(self);
            let origin = origin.clone();
            drag.connect_drag_begin(move |_, _, _| {
                if let Some(a) = me.upgrade() {
                    let s = &a.m.borrow().settings;
                    *origin.borrow_mut() = (s.right, s.bottom, false);
                }
            });
        }
        {
            let me = Rc::downgrade(self);
            let origin = origin.clone();
            drag.connect_drag_update(move |_, dx, dy| {
                let Some(a) = me.upgrade() else { return };
                let (r0, b0, moved) = *origin.borrow();
                if !moved && dx.abs() < 4.0 && dy.abs() < 4.0 {
                    return;
                }
                origin.borrow_mut().2 = true;
                let right = (r0 - dx as i32).max(0);
                let bottom = (b0 - dy as i32).max(0);
                a.w.win.set_margin(Edge::Right, right);
                a.w.win.set_margin(Edge::Bottom, bottom);
                let mut m = a.m.borrow_mut();
                m.settings.right = right;
                m.settings.bottom = bottom;
            });
        }
        {
            let me = Rc::downgrade(self);
            let origin = origin.clone();
            drag.connect_drag_end(move |_, _, _| {
                let Some(a) = me.upgrade() else { return };
                let moved = origin.borrow().2;
                if moved {
                    let _ = settings::save(&a.m.borrow().settings);
                } else {
                    a.toggle_panel();
                }
            });
        }
        w.drop.add_controller(drag);
        let motion = gtk::EventControllerMotion::new();
        {
            let me = Rc::downgrade(self);
            motion.connect_enter(move |_, _, _| {
                if let Some(a) = me.upgrade() {
                    a.m.borrow_mut().hover = true;
                }
            });
            let me = Rc::downgrade(self);
            motion.connect_leave(move |_| {
                if let Some(a) = me.upgrade() {
                    a.m.borrow_mut().hover = false;
                }
            });
        }
        w.drop.add_controller(motion);

        // Esc closes the panel.
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && let Some(a) = me.upgrade()
                && a.w.panel.is_visible()
            {
                a.set_panel(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        w.win.add_controller(keys);

        let me = Rc::downgrade(self);
        w.entry.connect_activate(move |_| {
            if let Some(a) = me.upgrade() {
                a.submit();
            }
        });
        let me = Rc::downgrade(self);
        w.send.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.submit();
            }
        });
        let me = Rc::downgrade(self);
        w.live.connect_active_notify(move |sw| {
            let Some(a) = me.upgrade() else { return };
            if a.m.borrow().quiet_switch {
                return;
            }
            if sw.is_active() {
                a.start_job(Job::Live);
            } else {
                a.stop();
            }
        });
        let me = Rc::downgrade(self);
        stop.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.stop();
            }
        });
        let me = Rc::downgrade(self);
        allow.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.answer(true);
            }
        });
        let me = Rc::downgrade(self);
        deny.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.answer(false);
            }
        });
        let me = Rc::downgrade(self);
        clear.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                while let Some(c) = a.w.chat.first_child() {
                    a.w.chat.remove(&c);
                }
                a.w.chat.append(&a.w.empty);
            }
        });
        for b in [gear, open_settings] {
            let me = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(a) = me.upgrade() {
                    crate::settings_ui::open(&a);
                }
            });
        }
        let me = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.set_panel(false);
            }
        });
        log.connect_clicked(move |_| {
            let uri = format!("file://{}", crate::brain::log_path().display());
            let _ = gtk::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk::gio::AppLaunchContext>);
        });
        let me = Rc::downgrade(self);
        quit.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.quit();
            }
        });

        // Messages and animation, about 60 times a second.
        let me = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(a) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            while let Ok(msg) = a.rx.try_recv() {
                a.handle(msg);
            }
            a.tick();
            a.clip_input();
            glib::ControlFlow::Continue
        });
    }

    pub fn quit(&self) {
        if let Some(run) = self.m.borrow_mut().run.take() {
            run.stop();
        }
        self.m.borrow_mut().brain = None; // stops the brain
        self.app.quit();
    }

    /// Turn Live on, as the switch does.
    pub fn go_live(&self) {
        self.w.live.set_active(true);
    }

    /// A request or Live session is running.
    pub fn busy(&self) -> bool {
        self.m.borrow().run.is_some()
    }

    pub fn toggle_panel(&self) {
        let open = !self.w.panel.is_visible();
        self.set_panel(open);
    }

    /// "Ask Claude Code": the text in the box goes along as its first message.
    fn wire_claude(self: &Rc<Self>, claude: &gtk::Button) {
        let me = Rc::downgrade(self);
        claude.connect_clicked(move |_| {
            let Some(a) = me.upgrade() else { return };
            let text = a.w.entry.text().to_string();
            match crate::claude::open(&text) {
                Ok(()) => {
                    a.w.entry.set_text("");
                    a.set_status(Some(
                        "Claude Code is opening in a terminal. Sign in there with /login once.",
                    ));
                }
                Err(e) => a.set_status(Some(&e)),
            }
        });
    }

    pub fn set_panel(&self, open: bool) {
        self.w.panel.set_visible(open);
        // While Freefall types on the screen, the bubble never takes the
        // keyboard: its keys would land in the bubble instead of the app.
        let typing = self.types_on_screen();
        self.w.win.set_keyboard_mode(if open && !typing {
            KeyboardMode::OnDemand
        } else {
            KeyboardMode::None
        });
        if open && !typing {
            self.w.entry.grab_focus();
        }
    }

    /// A run is going that presses keys on the screen (drive mode).
    fn types_on_screen(&self) -> bool {
        let m = self.m.borrow();
        m.run.is_some() && m.settings.mode == "drive" && !settings::plans_only(&m.settings)
    }

    fn set_status(&self, text: Option<&str>) {
        self.w.status.set_visible(text.is_some());
        self.w.status.set_text(text.unwrap_or_default());
    }

    pub fn start_brain(&self) {
        let mut m = self.m.borrow_mut();
        if m.brain_starting {
            return;
        }
        m.brain = None;
        m.brain_starting = true;
        let keys = m.keys.clone();
        let planner = settings::planner(&m.settings, &m.keys);
        let live = Some(m.settings.live_model.trim().to_string()).filter(|l| !l.is_empty());
        let tx = m.tx.clone();
        drop(m);
        self.set_status(Some("Starting the brain\u{2026}"));
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Brain(Brain::start(&keys, planner.as_deref(), live.as_deref())));
        });
    }

    fn submit(&self) {
        let text = self.w.entry.text().trim().to_string();
        self.ask(&text);
    }

    /// Send a typed request, as the chat box does.
    pub fn ask(&self, text: &str) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.m.borrow().run.is_some() {
            self.set_status(Some("Freefall is busy: press Stop first, or wait for it to finish."));
            return;
        }
        self.w.entry.set_text("");
        self.chat_add(&text, "msg-you", Align::End);
        self.start_job(Job::Ask(text));
    }

    fn start_job(&self, job: Job) {
        let live = matches!(job, Job::Live);
        if live && !self.m.borrow().keys.contains_key("GEMINI_API_KEY") && !engine::fake() {
            self.quiet_live(false);
            self.set_panel(true);
            self.set_status(Some(
                "Live mode needs a Gemini API key: add it in Settings (aistudio.google.com/apikey).",
            ));
            return;
        }
        {
            let mut m = self.m.borrow_mut();
            if m.run.is_some() {
                return;
            }
            let running = m.brain.as_ref().is_some_and(|b| b.running());
            if !running {
                m.pending = Some(job);
                drop(m);
                self.start_brain();
                return;
            }
        }
        let mut m = self.m.borrow_mut();
        let b = m.brain.as_ref().expect("checked above");
        let target = Target {
            url: b.url.clone(),
            token: b.token.clone(),
        };
        let run = engine::start(job, &m.settings, target, m.tx.clone());
        m.run = Some(run);
        m.steps = 0;
        m.live_on = false;
        drop(m);
        if self.types_on_screen() {
            // Give the keyboard back to the app under the bubble.
            self.w.win.set_keyboard_mode(KeyboardMode::None);
        }
        if live {
            self.w.live_caption.set_text("Connecting\u{2026}");
        }
        self.set_state(State::Thinking);
        // The system may show its screen picker first (always on the first
        // request); cleared as soon as Freefall reports progress.
        if engine::fake() {
            self.set_status(None);
        } else {
            self.set_status(Some("If your system asks, pick the screen to share."));
        }
    }

    fn stop(&self) {
        if let Some(run) = self.m.borrow().run.as_ref() {
            run.stop();
        }
        self.w.consent.set_visible(false);
    }

    fn answer(&self, yes: bool) {
        if let Some(run) = self.m.borrow().run.as_ref() {
            run.answer(yes);
        }
        self.w.consent.set_visible(false);
    }

    fn quiet_live(&self, on: bool) {
        self.m.borrow_mut().quiet_switch = true;
        self.w.live.set_active(on);
        self.m.borrow_mut().quiet_switch = false;
    }

    fn set_state(&self, s: State) {
        let mut m = self.m.borrow_mut();
        if m.state != s {
            m.state = s;
            m.state_at = Instant::now();
        }
    }

    fn say(&self, text: &str, transcript: bool) {
        self.m.borrow_mut().bubble = Some(Bubble {
            text: text.to_string(),
            transcript,
            at: Instant::now(),
        });
    }

    fn chat_add(&self, text: &str, class: &str, align: Align) {
        if self.w.empty.parent().is_some() {
            self.w.chat.remove(&self.w.empty);
        }
        let l = gtk::Label::new(Some(text));
        l.add_css_class(class);
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_max_width_chars(34);
        l.set_selectable(true);
        l.set_halign(align);
        self.w.chat.append(&l);
        let mut n = 0;
        let mut c = self.w.chat.first_child();
        while let Some(child) = c {
            n += 1;
            c = child.next_sibling();
        }
        if n > CHAT_KEEP
            && let Some(first) = self.w.chat.first_child()
        {
            self.w.chat.remove(&first);
        }
        // Once now, and again after the new row is laid out (the list's
        // height grows only then).
        let adj = self.w.scroller.vadjustment();
        for ms in [0, 80] {
            let adj = adj.clone();
            glib::timeout_add_local_once(Duration::from_millis(ms), move || adj.set_value(adj.upper()));
        }
    }

    fn handle(&self, msg: Msg) {
        match msg {
            Msg::Brain(Ok(b)) => {
                let pending = {
                    let mut m = self.m.borrow_mut();
                    m.brain_starting = false;
                    m.brain = Some(b);
                    m.pending.take()
                };
                self.set_status(None);
                if let Some(job) = pending {
                    self.start_job(job);
                }
            }
            Msg::Brain(Err(e)) => {
                {
                    let mut m = self.m.borrow_mut();
                    m.brain_starting = false;
                    m.pending = None;
                }
                self.quiet_live(false);
                self.set_status(Some(&format!("The brain did not start: {e}")));
                self.set_state(State::Error);
                self.say("The brain did not start. Open the panel for details.", false);
            }
            Msg::Ask(q) => {
                let q = q
                    .split(" Press Enter to accept")
                    .next()
                    .unwrap_or(&q)
                    .replace("Freefall sends your screen", "Freefall will send your screen");
                self.w.consent_text.set_text(&format!("{q} Allow?"));
                self.w.consent.set_visible(true);
                self.set_panel(true);
            }
            Msg::Confirm(summary) => {
                let what = summary.trim().trim_end_matches('.');
                self.w
                    .consent_text
                    .set_text(&format!("Freefall wants to {what}. Allow this step?"));
                self.w.consent.set_visible(true);
                self.set_panel(true);
                self.set_status(Some("Waiting for you"));
            }
            Msg::ConfirmGone => {
                self.w.consent.set_visible(false);
                self.set_status(None);
            }
            Msg::Allowed(summary) => {
                self.chat_add(&format!("Allowed without asking: {summary}"), "msg-note", Align::Start)
            }
            Msg::Level(v) => {
                let mut m = self.m.borrow_mut();
                m.levels.push_back(v);
                while m.levels.len() > 64 {
                    m.levels.pop_front();
                }
                m.mic = (m.mic * 0.55 + v as f64 * 0.45).max(v as f64 * 0.8);
            }
            Msg::Line(l) => {
                eprintln!("{l}");
                if l.starts_with("consent: accepted") {
                    self.w.consent.set_visible(false);
                }
            }
            Msg::Event(e) => self.event(e),
            Msg::Finished(r) => {
                let restart = {
                    let mut m = self.m.borrow_mut();
                    m.run = None;
                    m.live_on = false;
                    m.levels.clear();
                    m.mic = 0.0;
                    std::mem::take(&mut m.restart_brain)
                };
                self.quiet_live(false);
                self.w.consent.set_visible(false);
                if self.w.panel.is_visible() {
                    // The run let go of the screen: the panel may take typing again.
                    self.w.win.set_keyboard_mode(KeyboardMode::OnDemand);
                }
                self.w.live_caption.set_text("Talk, and it acts while you speak");
                match r {
                    Ok(()) => {
                        self.set_state(State::Done);
                        self.m.borrow_mut().burst = Some(Instant::now());
                    }
                    Err(e) => {
                        self.set_state(State::Error);
                        let short = friendly(&e);
                        self.say(&short, false);
                        self.chat_add(&short, "msg-err", Align::Start);
                    }
                }
                if restart {
                    self.start_brain();
                }
            }
        }
    }

    fn event(&self, e: RunEvent) {
        let live = self.m.borrow().live_on;
        match e {
            RunEvent::Label(l) => {
                self.set_status(None);
                let s = State::from_label(&l);
                // A typed request ends on Listening (push to talk is ready):
                // that is not this window listening.
                if s == State::Idle || (s == State::Listening && !live) {
                    return;
                }
                self.set_state(s);
            }
            RunEvent::LiveOn { provider } => {
                self.m.borrow_mut().live_on = true;
                self.set_state(State::Listening);
                self.w
                    .live_caption
                    .set_text("Listening. Talk, and it acts while you speak.");
                self.chat_add(
                    &format!("Live is on with {provider}. Talk, and it acts while you speak."),
                    "msg-note",
                    Align::Start,
                );
                let chosen = self.m.borrow().settings.live_model.trim().to_string();
                if let Some(note) = live_fallback_note(&chosen, &provider) {
                    self.chat_add(&note, "msg-note", Align::Start);
                }
            }
            RunEvent::Heard { text, done } => {
                self.say(&text, true);
                if done {
                    self.chat_add(&text, "msg-you", Align::End);
                    self.set_state(State::Thinking);
                } else if self.m.borrow().state != State::Working {
                    self.set_state(State::Listening);
                }
            }
            RunEvent::Reply(t) => {
                self.say(&t, false);
                self.chat_add(&t, "msg-ff", Align::Start);
            }
            RunEvent::Did { line, ok, error, .. } => {
                let (n, planning) = {
                    let mut m = self.m.borrow_mut();
                    m.steps += 1;
                    (m.steps, settings::plans_only(&m.settings))
                };
                self.set_state(State::Working);
                // `done "summary"` is the model's closing words, not a step.
                if let Some(summary) = line.as_deref().and_then(done_summary) {
                    let text = if planning {
                        format!("Plan only, nothing was changed: {summary}")
                    } else {
                        summary
                    };
                    self.say(&text, false);
                    self.chat_add(&text, "msg-ff", Align::Start);
                    return;
                }
                // What the step was; "would" while only showing what it would do.
                let what = match line.as_deref().map(str::trim) {
                    Some(l) if !l.is_empty() => {
                        let short: String = l.chars().take(90).collect();
                        if planning { format!("would {short}") } else { short }
                    }
                    _ => format!("step {n}"),
                };
                let line = match (ok, error) {
                    (true, _) => format!("\u{2713} {what}"),
                    (false, Some(e)) if !e.is_empty() => format!("\u{2717} {what}: {e}"),
                    (false, _) => format!("\u{2717} {what}"),
                };
                self.chat_add(&line, "msg-step", Align::Start);
            }
            RunEvent::Interrupted => {
                self.chat_add("You talked over it; it stopped to listen.", "msg-note", Align::Start)
            }
        }
    }

    /// One animation frame: state timeouts, pill, bubble, redraws.
    /// The window keeps the size of its largest content (the open panel),
    /// and its transparent rest would take the clicks meant for windows
    /// below. Only the panel, the bubble, the pill and the drop take clicks.
    fn clip_input(&self) {
        let win = &self.w.win;
        let Some(surface) = win.surface() else { return };
        let (ox, oy) = win.surface_transform();
        let parts: [&gtk::Widget; 4] = [
            self.w.panel.upcast_ref(),
            self.w.bubble.upcast_ref(),
            self.w.pill.upcast_ref(),
            self.w.drop.upcast_ref(),
        ];
        let rects: Vec<[i32; 4]> = parts
            .iter()
            .filter(|w| w.is_mapped())
            .filter_map(|w| w.compute_bounds(win))
            .map(|b| {
                [
                    (b.x() + ox as f32).floor() as i32,
                    (b.y() + oy as f32).floor() as i32,
                    b.width().ceil() as i32 + 1,
                    b.height().ceil() as i32 + 1,
                ]
            })
            .collect();
        if *self.input.borrow() == rects {
            return;
        }
        let region = gtk::cairo::Region::create();
        for [x, y, w, h] in &rects {
            let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(*x, *y, *w, *h));
        }
        surface.set_input_region(Some(&region));
        *self.input.borrow_mut() = rects;
    }

    fn tick(&self) {
        let (state, since, live, running) = {
            let m = self.m.borrow();
            let live = m.live_on;
            (m.state, m.state_at.elapsed().as_secs_f64(), live, m.run.is_some())
        };
        // Settle back: Live returns to Listening, a finished run to idle.
        let settle = match (state, live, running) {
            (State::Working | State::Thinking | State::Done, true, true) if since > 2.5 => Some(State::Listening),
            (State::Done, _, false) if since > 1.6 => Some(State::Idle),
            (State::Error, _, false) if since > 6.0 => Some(State::Idle),
            (State::Thinking | State::Working | State::Listening, _, false) if since > 1.0 => Some(State::Idle),
            _ => None,
        };
        if let Some(s) = settle {
            self.set_state(s);
        }
        let m = self.m.borrow();
        let state = m.state;
        self.w.pill.set_visible(state != State::Idle);
        if self.w.word.text() != state.word() {
            self.w.word.set_text(state.word());
        }
        let listening = state == State::Listening;
        self.w.mic_icon.set_visible(listening);
        self.w.wave.set_visible(listening);
        self.w.send.set_sensitive(!m.run.is_some());

        // Bubble: typewriter for replies, fade after a while.
        let shown = match &m.bubble {
            None => (String::new(), false, 0.0),
            Some(b) => {
                let age = b.at.elapsed().as_secs_f64();
                let chars = b.text.chars().count();
                let hold = if b.transcript { 4.0 } else { 3.0 + chars as f64 / 18.0 };
                let alpha = if age < 0.18 {
                    age / 0.18
                } else if age > hold {
                    (1.0 - (age - hold) / 0.4).max(0.0)
                } else {
                    1.0
                };
                let visible = if b.transcript {
                    chars
                } else {
                    ((age * 70.0) as usize).min(chars)
                };
                let text: String = b.text.chars().take(visible).collect();
                let text = if b.transcript { format!("{text}\u{258F}") } else { text };
                (text, b.transcript, (alpha * 20.0).round() / 20.0)
            }
        };
        let p = m.p;
        drop(m);
        let _ = p;
        let mut m = self.m.borrow_mut();
        if m.shown != shown {
            let (text, transcript, alpha) = &shown;
            self.w.bubble.set_visible(*alpha > 0.0 && !text.is_empty());
            self.w.bubble.set_text(text);
            self.w.bubble.set_opacity(*alpha);
            if *transcript {
                self.w.bubble.add_css_class("transcript");
            } else {
                self.w.bubble.remove_css_class("transcript");
            }
            if *alpha == 0.0 && m.bubble.as_ref().is_some_and(|b| b.at.elapsed().as_secs_f64() > 1.0) {
                m.bubble = None;
            }
            m.shown = shown;
        }
        drop(m);
        self.w.drop.queue_draw();
        self.w.dot.queue_draw();
        if listening {
            self.w.wave.queue_draw();
        }
    }
}

/// The text of a `done "..."` line.
fn done_summary(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("done")?;
    if !(rest.is_empty() || rest.starts_with([' ', '"'])) {
        return None;
    }
    let rest = rest.trim();
    let text = rest.strip_prefix('"').unwrap_or(rest);
    let text = text.strip_suffix('"').unwrap_or(text).trim();
    (!text.is_empty()).then(|| text.replace("\\\"", "\""))
}

/// A run's error in a sentence for the bubble.
fn friendly(e: &str) -> String {
    let lower = e.to_ascii_lowercase();
    if lower.contains("you did not accept") {
        "Stopped: nothing was sent, you said not now.".into()
    } else if lower.contains("insufficient credits") || lower.contains("(402)") {
        let who = if lower.contains("openrouter") {
            "Your OpenRouter account"
        } else {
            "The model's account"
        };
        format!("{who} has no credits left. Add credits there, or choose another model in Settings.")
    } else if lower.contains("api key") || lower.contains("missing_key") || lower.contains("no key") {
        format!("{e} Add a key in Settings.")
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::done_summary;

    #[test]
    fn done_lines_give_their_summary() {
        assert_eq!(
            done_summary(r#"done "Opened \"Files\"""#).as_deref(),
            Some(r#"Opened "Files""#)
        );
        assert_eq!(done_summary("done"), None);
        assert_eq!(done_summary("donezo x"), None);
        assert_eq!(done_summary("scroll 1 2 3 4"), None);
    }
}

/// When Live runs another model than the one chosen in Settings (the brain
/// falls back when Google refuses it, often for quota): say so.
fn live_fallback_note(chosen: &str, provider: &str) -> Option<String> {
    let chosen = if chosen.is_empty() { "gemini-live-1" } else { chosen };
    let running = provider.rsplit(':').next().unwrap_or(provider);
    (running != chosen).then(|| {
        format!(
            "{chosen} did not connect, so Live uses {running}. Google often refuses a model when your key's \
             quota for it is used up; Brain log has Google's reason."
        )
    })
}

#[cfg(test)]
mod live_note_tests {
    #[test]
    fn a_fallback_is_named_and_the_chosen_model_is_not() {
        assert_eq!(super::live_fallback_note("", "gemini-live:gemini-live-1"), None);
        assert_eq!(
            super::live_fallback_note("gemini-4-live", "gemini-live:gemini-4-live"),
            None
        );
        let note = super::live_fallback_note("", "gemini-live:gemini-4-live").unwrap();
        assert!(
            note.starts_with("gemini-live-1 did not connect, so Live uses gemini-4-live."),
            "{note}"
        );
    }
}
