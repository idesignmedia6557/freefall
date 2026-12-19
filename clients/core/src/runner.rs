//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//!                  [--live]
//! ```
//!
//! `--live` turns on Live mode instead of sending one typed request: the
//! brain's realtime model hears the microphone and watches the screen, and
//! acts while the user is still talking, until Esc twice, Ctrl+C or
//! `--seconds` (default 600 for Live).
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::consent;
use crate::disclosure;
use crate::fakes;
use crate::mic::{self, Microphone};
use crate::owner;
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{ANOTHER_FREEFALL, Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Accept the recipients the run names without being asked (real runs
    /// ask in the terminal before the first frame).
    pub yes: bool,
    /// Live mode: talk instead of `--text`; the brain acts while you speak.
    pub live: bool,
    /// The user allowed keyboard and mouse control (drive) in an app's own
    /// consent step. No flag sets it: an app sets it with `mode` Drive.
    pub drive_consent: bool,
}

/// How long a Live run lasts without `--seconds`.
pub const LIVE_SECONDS: u64 = 600;

/// "task stopped", with the brain's reason when its last note gives one.
fn stopped_because(notes: &[String]) -> String {
    match notes.last().map(|n| n.trim()) {
        Some(why) if !why.is_empty() => {
            let why = why.strip_prefix("Task stopped: ").unwrap_or(why);
            format!("task stopped: {}", why.chars().take(200).collect::<String>())
        }
        _ => "task stopped".into(),
    }
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        yes: false,
        live: false,
        drive_consent: false,
    };
    let mut seconds_given = false;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => {
                a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?;
                seconds_given = true;
            }
            "--live" => a.live = true,
            "--fake" => a.fake = true,
            "--yes" => a.yes = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // TODO(drive): drive stays refused until (1) a consent flow exists and
    // (2) the drive fixes from the #55 review have run on a real Windows
    // desktop: held keys left out of the modifier guard and released on Esc
    // twice, takeover, a cut-short SendInput and exit (plan::Held,
    // Input::release_all, Client's Drop); takeover firing while a batch runs
    // (Client::poll_user before every command); drive points and keys
    // refused outside the target in Private mode (keys::require_on_target).
    // All are built and tested with fakes; none has run on Windows yet.
    if a.mode == Mode::Drive {
        return Err("drive mode needs the app's consent flow, which this headless client does not have".into());
    }
    // Background acts only on a bound app, and only --private binds one: a full
    // screen session would answer every acting line with no_target_app (#1155).
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: add --private APP, for example --private notepad".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    if a.live && a.text.is_some() {
        return Err("--live listens to your voice: leave out --text".into());
    }
    if a.live && !seconds_given {
        a.seconds = LIVE_SECONDS;
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT | --live] [--mode dry-run|background|guide] [--private NAME] [--seconds N] [--yes]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";
/// Brain errors that refuse the request itself: the model has no key, or a
/// scripted demo model was asked to act outside dry-run.
const REFUSED_REQUEST: [&str; 2] = ["missing_key", "dry_run_only"];
/// Error codes the brain sends when a running task failed.
const TASK_FAILED: [&str; 3] = ["error", "timeout", "unverified"];
/// What a run without `--text` prints: it captured nothing.
pub const NO_SCREEN_SENT: &str = "connected, no screen sent (no --text: connection check only)";
/// Printed for a brain this launch did not start: it holds no token we
/// gave it, so it cannot prove what it is.
pub const NOT_VERIFIED: &str = "brain not verified: this launch did not start the brain";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 3 when another Freefall's brain refused
/// the run, 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            if e.starts_with(ANOTHER_FREEFALL) {
                ANOTHER_FREEFALL_EXIT
            } else {
                1
            }
        }
    }
}

/// The exit code when another Freefall's brain refused this run: the Start
/// menu entry tells the user to close that Freefall instead of starting a
/// second brain that cannot get the port.
pub const ANOTHER_FREEFALL_EXIT: i32 = 3;

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    let mut hooks = RunHooks::fake();
    if !a.fake {
        hooks.consent = Some(consent::Gate::terminal(a.yes));
    }
    exit_code(run_with_output(client_name, &a, backends, hooks, |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// The consent step before the first frame. None only for `--fake`
    /// runs, which send the fixture frame, never this computer's screen.
    pub consent: Option<consent::Gate>,
    /// The owner token of the brain this run started itself (Windows starts
    /// the bundled brain). None: the token a launcher put in the environment
    /// for this brain URL, if any (`owner::from_env`).
    pub owner_token: Option<String>,
    /// Opens the microphone for `--live`, after the user accepted. None: this
    /// client has no microphone, and `--live` is refused.
    pub microphone: Option<OpenMicrophone>,
    /// Asks the user about the brain's confirmations (typed text with a line
    /// break, a send). None: every confirmation is denied.
    pub confirm: Option<Box<dyn crate::session::ConfirmAsk>>,
}

/// Opens the microphone once, when a Live run starts listening.
pub type OpenMicrophone = Box<dyn FnOnce() -> Result<Microphone, String>>;

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target, no user input, no
    /// consent step.
    pub fn fake() -> Self {
        RunHooks {
            confirm: None,
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            consent: None,
            owner_token: None,
            microphone: Some(Box::new(|| Ok(mic::fake_voice()))),
        }
    }
}

/// What a run reports besides its terminal lines, for a window that shows
/// progress as it happens (the Linux overlay). The terminal ignores these.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// The brain's status word: Listening, Thinking, Working, Paused,
    /// Waiting for you.
    Label(String),
    /// Live is on, with this model, and the microphone is open.
    LiveOn { provider: String },
    /// What the user is saying in Live mode: the utterance so far, `done`
    /// once they paused.
    Heard { text: String, done: bool },
    /// Freefall's words: a Live reply or a `say`.
    Reply(String),
    /// A command ran.
    /// `line` is the command as the brain wrote it (`open "Files"`), when known.
    Did {
        cmd_id: String,
        line: Option<String>,
        ok: bool,
        error: Option<String>,
    },
    /// The user talked over the Live model.
    Interrupted,
}

/// Where a run sends its lines and events, and how a window stops it.
pub trait Sink {
    /// One terminal line.
    fn line(&mut self, line: String);
    /// Progress for a window; the terminal ignores it.
    fn event(&mut self, _event: RunEvent) {}
    /// True once the user asked to stop from a window (its stop button).
    fn stop_requested(&mut self) -> bool {
        false
    }
}

/// Lines only: the terminal.
pub struct Lines<F: FnMut(String)>(pub F);

impl<F: FnMut(String)> Sink for Lines<F> {
    fn line(&mut self, line: String) {
        (self.0)(line)
    }
}

/// How much of the session's labels, results and replies a sink has seen.
#[derive(Default)]
struct Reported {
    labels: usize,
    results: usize,
    said: usize,
}

impl Reported {
    /// Hand the sink what the session gained since the last call.
    fn report<T: Transport>(&mut self, c: &Client<T>, sink: &mut dyn Sink) {
        for l in &c.labels[self.labels..] {
            sink.event(RunEvent::Label(l.clone()));
        }
        self.labels = c.labels.len();
        for r in &c.results[self.results..] {
            sink.event(RunEvent::Did {
                cmd_id: r.cmd_id.clone(),
                line: c.lines.get(&r.cmd_id).cloned(),
                ok: r.ok,
                error: r.error.clone(),
            });
        }
        self.results = c.results.len();
        for s in &c.said[self.said..] {
            sink.event(RunEvent::Reply(s.clone()));
        }
        self.said = c.said.len();
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: impl FnMut(String),
) -> Result<(), String> {
    run_with_sink(client_name, a, backends, hooks, &mut Lines(output))
}

/// [`run_with_output`] for a window: lines, progress events and a stop
/// request through `sink`.
pub fn run_with_sink(
    client_name: &str,
    a: &Args,
    backends: Backends,
    mut hooks: RunHooks,
    sink: &mut dyn Sink,
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    // A brain this launch started proves its token before anything is sent
    // (Session::start fails otherwise); any other brain is named unverified.
    cfg.owner_token = hooks.owner_token.clone().or_else(|| owner::from_env(&a.brain));
    let verified = cfg.owner_token.is_some();
    cfg.mode = a.mode;
    cfg.drive_consent = a.mode == Mode::Drive && a.drive_consent;
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    if let Some(ask) = hooks.confirm {
        c.set_confirm_ask(ask);
    }
    let created = c.start(Duration::from_secs(5))?;
    sink.line(format!("session {} with {}", created.session, created.brain));
    if verified {
        sink.line("brain verified: it is the brain this launch started".into());
    } else {
        sink.line(format!("{NOT_VERIFIED} at {}", a.brain));
    }
    sink.line(disclosure::line(&created, &disclosure::env_base_url));
    // No request, no frame: a bare launch (the Linux menu entry, the Windows
    // Start menu check) only checks the connection and sends no frame. The
    // binaries give such a run the fake backends, so no screen backend (on
    // Wayland, the screen-share dialog) is even opened.
    if a.live {
        return run_live(&mut c, a, &created, hooks.consent, hooks.microphone, sink);
    }
    let Some(text) = &a.text else {
        sink.line(NO_SCREEN_SENT.into());
        return Ok(());
    };
    // Real runs: the user accepts the recipients before the first frame.
    if let Some(gate) = &mut hooks.consent {
        // A brain on another machine receives the screen itself.
        let mut recipients = disclosure::recipients(&created, &disclosure::env_base_url);
        recipients.extend(disclosure::brain_recipient(&a.brain));
        gate.check(&recipients, &mut |l| sink.line(l))?;
    }
    let sent = c.capture_once()?;
    for line in log_lines("capture", c.log.drain(..)) {
        sink.line(line);
    }
    if !sent {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        sink.line("first capture sent no frame".into());
    }
    c.send_text(text)?;
    let start = Instant::now();
    let outcome = wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed(), sink);
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for r in &c.results {
        sink.line(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        sink.line(format!("say: {s}"));
    }
    if c.stopped() {
        sink.line("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        sink.line(format!("released: {}", released.join(", ")));
    }
    // Windows Background input refusals, one hint per command (public #900).
    for hint in c.refusal_hints() {
        sink.line(hint);
    }
    // The rest of the session log: capture refusals, brain errors,
    // confirmations and release failures (public #907, #806).
    for line in log_lines("log", c.log.drain(..)) {
        sink.line(line);
    }
    outcome
}

/// How long the brain has to turn Live on: it connects to the model first.
const LIVE_START_TIMEOUT: Duration = Duration::from_secs(20);
/// Frames per second at most, whatever the Live model asks for.
const LIVE_MAX_FPS: f64 = 2.0;
/// How long one loop turn waits for the brain: short, so microphone chunks
/// go out about every 20 ms and the model hears you without delay.
const LIVE_TICK: Duration = Duration::from_millis(20);

/// Live mode: turn it on, name who hears the voice and sees the screen, then
/// stream the microphone and frames while the brain acts, printing what was
/// said and done as it happens. Nothing of the user's (no audio, no frame) is
/// sent before the yes; the brain only connects to its model before it.
fn run_live<T: Transport>(
    c: &mut Client<T>,
    a: &Args,
    created: &crate::protocol::SessionCreated,
    mut consent: Option<consent::Gate>,
    microphone: Option<OpenMicrophone>,
    sink: &mut dyn Sink,
) -> Result<(), String> {
    let open = microphone.ok_or("--live needs a microphone, which this client does not have yet")?;
    c.live_start(false)?;
    let deadline = Instant::now() + LIVE_START_TIMEOUT;
    let state = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let _ = c.live_stop();
            return Err(format!(
                "Live mode did not start within {} s",
                LIVE_START_TIMEOUT.as_secs()
            ));
        }
        match c.pump(left.min(Duration::from_millis(100)))? {
            Some(BrainEvent::LiveState(s)) => break s,
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            _ => {}
        }
    };
    if !state.on {
        let why = state.error.unwrap_or_else(|| "the brain gave no reason".into());
        return Err(format!("Live mode did not start: {why}"));
    }
    let provider = state
        .provider
        .clone()
        .unwrap_or_else(|| "the brain's Live model".into());
    if let Some(gate) = &mut consent {
        let mut recipients = disclosure::recipients(created, &disclosure::env_base_url);
        recipients.extend(disclosure::brain_recipient(&a.brain));
        // Its own name, so a yes given for another job of the same company
        // never covers streaming the voice.
        if let Some(who) = disclosure::recipient(&provider, &disclosure::env_base_url) {
            recipients.push(format!("{who} (Live mode: your voice and screen)"));
        }
        if let Err(e) = gate.check(&recipients, &mut |l| sink.line(l)) {
            let _ = c.live_stop();
            return Err(e);
        }
    }
    let mut microphone = match open() {
        Ok(m) => m,
        Err(e) => {
            let _ = c.live_stop();
            return Err(e);
        }
    };
    sink.line(format!(
        "Live is on: {provider} hears {} and sees the screen, and acts while you talk. \
         Esc twice (on Wayland: your stop shortcut) or Ctrl+C ends it.",
        microphone.name
    ));
    sink.event(RunEvent::LiveOn {
        provider: provider.clone(),
    });
    let mut reported = Reported::default();
    let fps = state
        .fps
        .filter(|f| f.is_finite() && *f > 0.0)
        .unwrap_or(1.0)
        .min(LIVE_MAX_FPS);
    let frame_every = Duration::from_secs_f64(1.0 / fps);
    let budget = Duration::from_secs(a.seconds);
    let start = Instant::now();
    let mut last_frame: Option<Instant> = None;
    let (mut shown_results, mut shown_said) = (0, 0);
    let mut heard = String::new(); // the user's words so far, printed when they pause
    let outcome = loop {
        if start.elapsed() >= budget {
            sink.line("Live: time is up (--seconds)".into());
            break Ok(());
        }
        c.poll_user()?;
        if c.stopped() {
            sink.line("stopped: Esc pressed twice".into());
            break Ok(());
        }
        if sink.stop_requested() {
            sink.line("stopped: you pressed Stop".into());
            break Ok(());
        }
        match microphone.drain() {
            Ok(chunks) => {
                for chunk in chunks {
                    c.send_audio(&chunk)?;
                }
            }
            Err(e) => break Err(e),
        }
        if last_frame.is_none_or(|t| t.elapsed() >= frame_every) {
            c.capture_once()?;
            last_frame = Some(Instant::now());
        }
        let event = c.pump(LIVE_TICK)?;
        // Actions print the moment they ran, often before you finished talking.
        for r in &c.results[shown_results..] {
            sink.line(format!(
                "did: {} ok={} {}",
                r.cmd_id,
                r.ok,
                r.error.as_deref().unwrap_or_default()
            ));
        }
        shown_results = c.results.len();
        for s in &c.said[shown_said..] {
            sink.line(format!("say: {s}"));
        }
        shown_said = c.said.len();
        reported.report(c, sink);
        match event {
            Some(BrainEvent::LiveTranscript(t)) if t.role == "user" => {
                heard = t.text.trim().to_string();
                if !heard.is_empty() && t.r#final != Some(true) {
                    sink.event(RunEvent::Heard {
                        text: heard.clone(),
                        done: false,
                    });
                }
                if t.r#final == Some(true) {
                    print_heard(&mut heard, sink);
                }
            }
            Some(BrainEvent::LiveTranscript(t)) if t.r#final == Some(true) && !t.text.trim().is_empty() => {
                print_heard(&mut heard, sink);
                sink.line(format!("freefall: {}", t.text.trim()));
                sink.event(RunEvent::Reply(t.text.trim().to_string()));
            }
            Some(BrainEvent::LiveActivity(x)) if x.who == "user" && !x.active => print_heard(&mut heard, sink),
            Some(BrainEvent::LiveActivity(x)) if x.interrupted == Some(true) => {
                sink.line("(you interrupted it)".into());
                sink.event(RunEvent::Interrupted);
            }
            Some(BrainEvent::LiveState(s)) if !s.on => {
                break match s.error {
                    Some(e) => Err(format!("Live mode ended: {e}")),
                    None => Ok(()),
                };
            }
            _ => {}
        }
    };
    print_heard(&mut heard, sink);
    drop(microphone); // stop listening before anything else
    let _ = c.live_stop();
    let released = c.release_input();
    if !released.is_empty() {
        sink.line(format!("released: {}", released.join(", ")));
    }
    for hint in c.refusal_hints() {
        sink.line(hint);
    }
    for line in log_lines("log", c.log.drain(..)) {
        sink.line(line);
    }
    outcome
}

/// Print what the user said so far, once.
fn print_heard(heard: &mut String, sink: &mut dyn Sink) {
    if !heard.is_empty() {
        let text = std::mem::take(heard);
        sink.line(format!("you: {text}"));
        sink.event(RunEvent::Heard { text, done: true });
    }
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    sink: &mut dyn Sink,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    let mut reported = Reported::default();
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        if sink.stop_requested() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        reported.report(c, sink);
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        match event {
            Some(BrainEvent::TaskUpdated(t)) => match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err(stopped_because(&t.notes)),
                _ => {}
            },
            // The brain refused the request before any task existed: no task
            // will ever end, so stop now with its words instead of waiting
            // out --seconds and saying "timed out".
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            // The task failed (its model call, its time limit): its words,
            // rather than the bare "task stopped" that follows them.
            Some(BrainEvent::Error(e)) if TASK_FAILED.contains(&e.code.as_str()) => return Err(e.message),
            _ => {}
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stopped_task_says_why_when_the_brain_does() {
        assert_eq!(super::stopped_because(&[]), "task stopped");
        let notes = vec![
            "opened".to_string(),
            "Task stopped: command failed or denied: type x (no_focus)".into(),
        ];
        assert_eq!(
            super::stopped_because(&notes),
            "task stopped: command failed or denied: type x (no_focus)"
        );
    }

    use super::*;

    /// A scripted brain: Live turns on, and once the client streams audio and
    /// a frame, a command and the transcripts arrive, then Live turns off.
    #[test]
    fn live_streams_audio_and_prints_actions_as_they_run() {
        use crate::media::{self, MediaKind};
        use crate::transport::{Incoming, mem_pair};
        use crate::{Client, ClientConfig};

        let (client_end, mut brain) = mem_pair();
        let created = r#"{"type":"session.created","id":"e","session":"s_1","ts":1.0,"data":{"session":"s_1","brain":"freefall/0.2"}}"#;
        brain.send_text(created.into()).unwrap();
        let mut c = Client::new(
            ClientConfig::new("freefall-linux/0.3"),
            client_end,
            fakes::backends(None).0,
        );
        let created = c.start(Duration::from_secs(2)).unwrap();
        let script = std::thread::spawn(move || {
            let (mut audio, mut frame_seq, mut said) = (0, None, Vec::new());
            let send = |b: &mut crate::transport::MemTransport, kind: &str, data: &str| {
                b.send_text(format!(r#"{{"type":"{kind}","session":"s_1","ts":1.0,"data":{data}}}"#))
                    .unwrap()
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut phase = 0;
            while Instant::now() < deadline {
                match brain.recv(Duration::from_millis(50)).unwrap() {
                    Some(Incoming::Binary(b)) => match media::decode(&b).unwrap() {
                        (MediaKind::AudioIn, _, _, pcm) => {
                            assert_eq!(pcm.len() % 2, 0);
                            audio += 1;
                        }
                        (MediaKind::ScreenFrame, _, seq, _) => frame_seq = frame_seq.or(Some(seq)),
                        _ => {}
                    },
                    Some(Incoming::Text(t)) => {
                        let kind = serde_json::from_str::<serde_json::Value>(&t).unwrap()["type"].clone();
                        said.push(kind.as_str().unwrap_or_default().to_string());
                        if kind == "live.start" {
                            send(
                                &mut brain,
                                "live.state",
                                r#"{"on":true,"provider":"gemini-live:m","fps":1.0,"audio_rate":24000}"#,
                            );
                        }
                        if kind == "live.stop" {
                            return (audio, said);
                        }
                    }
                    Some(Incoming::Closed) => return (audio, said),
                    None => {}
                }
                if phase == 0
                    && audio >= 5
                    && let Some(seq) = frame_seq
                {
                    // Mid-sentence: the action comes before the user's final words.
                    send(
                        &mut brain,
                        "live.transcript",
                        r#"{"role":"user","text":"scroll down a","final":false}"#,
                    );
                    send(
                        &mut brain,
                        "computer.commands",
                        &format!(
                            r#"{{"cmds":[{{"cmd_id":"c1","line":"scroll 100 100 0 -3","seq":{seq},"frame_seq":{seq},"mode":"dry-run"}}]}}"#
                        ),
                    );
                    send(&mut brain, "live.activity", r#"{"who":"user","active":false}"#);
                    send(
                        &mut brain,
                        "live.transcript",
                        r#"{"role":"agent","text":"Scrolled.","final":true}"#,
                    );
                    send(&mut brain, "live.state", r#"{"on":false}"#);
                    phase = 1;
                }
            }
            panic!("the client never ended Live: {said:?}");
        });
        let a = parse_args(&["--fake".into(), "--live".into(), "--seconds".into(), "10".into()]).unwrap();
        assert_eq!(a.seconds, 10);
        let mut lines = Vec::new();
        let mic: OpenMicrophone = Box::new(|| Ok(mic::fake_voice()));
        run_live(&mut c, &a, &created, None, Some(mic), &mut Lines(|l| lines.push(l))).unwrap();
        let (audio, said) = script.join().unwrap();
        assert!(audio >= 5, "audio chunks reached the brain: {audio}");
        assert!(
            said.contains(&"live.start".to_string()) && said.contains(&"live.stop".to_string()),
            "{said:?}"
        );
        let text = lines.join("\n");
        assert!(
            lines[0].starts_with("Live is on: gemini-live:m hears fake voice"),
            "{text}"
        );
        let did = lines
            .iter()
            .position(|l| l.starts_with("did: c1 ok=true"))
            .expect(&text);
        let you = lines.iter().position(|l| l == "you: scroll down a").expect(&text);
        assert!(lines.iter().any(|l| l == "freefall: Scrolled."), "{text}");
        assert!(did < you, "the action printed before the user finished: {text}");
    }

    #[test]
    fn live_takes_no_text_and_runs_longer_by_default() {
        let a = parse_args(&["--live".into()]).unwrap();
        assert!(a.live && a.seconds == LIVE_SECONDS);
        assert!(parse_args(&["--live".into(), "--text".into(), "hi".into()]).is_err());
    }

    #[test]
    fn live_without_a_microphone_is_refused_before_anything_is_sent() {
        use crate::transport::mem_pair;
        use crate::{Client, ClientConfig};
        let (client_end, _brain) = mem_pair();
        let mut c = Client::new(
            ClientConfig::new("freefall-linux/0.3"),
            client_end,
            fakes::backends(None).0,
        );
        let a = parse_args(&["--live".into()]).unwrap();
        let created: crate::protocol::SessionCreated = serde_json::from_str(r#"{"session":"s","brain":"b"}"#).unwrap();
        let err = run_live(&mut c, &a, &created, None, None, &mut Lines(|_| {})).unwrap_err();
        assert!(err.contains("microphone"), "{err}");
    }

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    #[test]
    fn a_session_with_an_owner_token_needs_the_brains_matching_proof() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        // `answer`: what the brain puts in owner_proof for the nonce it got.
        let start = |answer: fn(&str, &str) -> Option<String>| {
            let (transport, mut brain) = mem_pair();
            let brain_token = token.clone();
            let brain_side = std::thread::spawn(move || {
                let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                    panic!("no session.create");
                };
                let create: Value = serde_json::from_str(&create).unwrap();
                let data = &create["data"];
                let nonce = data["owner_nonce"].as_str().unwrap().to_string();
                assert_eq!(nonce.len(), 64);
                assert_eq!(
                    data["owner_proof"].as_str().unwrap(),
                    owner::proof(&brain_token, owner::Role::App, &nonce),
                    "the client proves the token, never sends it"
                );
                assert!(!create.to_string().contains(&brain_token));
                let mut created = json!({"session": "s_1", "brain": "test"});
                if let Some(p) = answer(&brain_token, &nonce) {
                    created["owner_proof"] = p.into();
                }
                brain
                    .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                    .unwrap();
            });
            let mut cfg = ClientConfig::new("test");
            cfg.owner_token = Some(token.clone());
            let mut c = Client::new(cfg, transport, fakes::backends(None).0);
            let result = c.start(Duration::from_secs(5)).map(|_| ());
            brain_side.join().unwrap();
            result
        };
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::Brain, n))), Ok(()));
        let not_ours = Err(crate::session::NOT_OURS.to_string());
        assert_eq!(start(|_, _| None), not_ours, "a brain without the token");
        // The app's proof sent back (a replay) is not the brain's.
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::App, n))), not_ours);
    }

    #[test]
    fn nothing_the_brain_sends_before_its_proof_is_acted_on() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        let (transport, mut brain) = mem_pair();
        let brain_token = token.clone();
        let brain_side = std::thread::spawn(move || {
            let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                panic!("no session.create");
            };
            let create: Value = serde_json::from_str(&create).unwrap();
            let nonce = create["data"]["owner_nonce"].as_str().unwrap().to_string();
            // Before session.created: a click, an element query and a
            // confirmation. A brain that is not ours must not get any of them run.
            let click = json!({"cmds": [{"cmd_id": "c_1", "line": "click 10 10", "mode": "background"}]});
            brain
                .send_text(encode(ev::COMMANDS, Some("s_1"), 0.0, 1, &click))
                .unwrap();
            let query = json!({"query_id": "q_1"});
            brain
                .send_text(encode(ev::AX_QUERY, Some("s_1"), 0.0, 2, &query))
                .unwrap();
            let confirm = json!({"confirm_id": "k_1", "summary": "send it", "countdown_s": 5.0});
            brain
                .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 3, &confirm))
                .unwrap();
            let proof = owner::proof(&brain_token, owner::Role::Brain, &nonce);
            let created = json!({"session": "s_1", "brain": "test", "owner_proof": proof});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 4, &created))
                .unwrap();
            // Everything the client sent after its session.create.
            let mut sent = Vec::new();
            while let Ok(Some(Incoming::Text(t))) = brain.recv(Duration::from_millis(300)) {
                sent.push(t);
            }
            sent
        });
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.owner_token = Some(token);
        cfg.mode = Mode::Background;
        cfg.confirm = crate::safety::ConfirmPolicy::Approve;
        let mut c = Client::new(cfg, transport, backends);
        let created = c.start(Duration::from_secs(5)).unwrap();
        assert_eq!(created.session, "s_1");
        drop(c);
        let sent = brain_side.join().unwrap();
        assert!(sent.is_empty(), "nothing went back to the brain: {sent:?}");
        assert!(h.posted.borrow().is_empty(), "no input was posted");
        assert!(h.ax_reads.borrow().is_empty(), "no element table was read");
    }

    #[test]
    fn a_brain_that_serves_another_freefall_is_named_plainly() {
        use crate::session::ANOTHER_FREEFALL;
        assert_eq!(exit_code(Err(ANOTHER_FREEFALL.into())), ANOTHER_FREEFALL_EXIT);
        assert_eq!(exit_code(Err("cannot reach the brain: refused".into())), 1);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// What a stub brain received: frames, and the kinds of text messages.
    struct Received {
        frames: usize,
        kinds: Vec<String>,
    }

    /// A WebSocket brain on a free loopback port that answers
    /// `session.created` with `created` and ends any task at once.
    fn stub_brain(created: serde_json::Value) -> (String, std::thread::JoinHandle<Received>) {
        use crate::protocol::{encode, ev};
        use tungstenite::Message;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut got = Received {
                frames: 0,
                kinds: Vec::new(),
            };
            while let Ok(msg) = ws.read() {
                match msg {
                    Message::Binary(_) => got.frames += 1,
                    Message::Text(text) => {
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let kind = v["type"].as_str().unwrap_or_default().to_string();
                        let reply = match kind.as_str() {
                            ev::SESSION_CREATE => Some(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created)),
                            ev::INPUT_TEXT_APPEND => {
                                let task = serde_json::json!({"task_id": 1, "state": "done", "title": "t"});
                                Some(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
                            }
                            _ => None,
                        };
                        got.kinds.push(kind);
                        if let Some(reply) = reply {
                            ws.send(Message::text(reply)).unwrap();
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            got
        });
        (url, handle)
    }

    fn anthropic_brain() -> serde_json::Value {
        serde_json::json!({
            "session": "s_1", "brain": "freefall/0.2",
            "provider": "anthropic:claude-sonnet-5", "decider": "local", "stt": "off", "voice_local": false
        })
    }

    /// The hooks of a real run, with a consent gate that answers `answers`
    /// in order and records each question.
    fn real_hooks(
        path: &std::path::Path,
        answers: &[Option<&str>],
    ) -> (RunHooks, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers: Vec<Option<String>> = answers.iter().rev().map(|a| a.map(String::from)).collect();
        let gate = consent::Gate::new(
            Some(path.to_path_buf()),
            false,
            Box::new(move |q: &str| {
                log.borrow_mut().push(q.to_string());
                answers.pop().flatten()
            }),
        );
        let hooks = RunHooks {
            confirm: None,
            consent: Some(gate),
            ..RunHooks::fake()
        };
        (hooks, asked)
    }

    fn consent_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(consent::FILE)
    }

    #[test]
    fn a_bare_launch_connects_and_sends_no_frame() {
        // The Linux menu entry runs `freefall` with no arguments: it used to
        // send one full-screen frame before looking at --text.
        let (url, brain) = stub_brain(anthropic_brain());
        let a = parse_args(&s(&["--brain", &url])).unwrap();
        let path = consent_file("bare");
        let (hooks, asked) = real_hooks(&path, &[]);
        let mut out = Vec::new();
        run_with_output("test", &a, fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert_eq!(got.frames, 0, "{out:?}");
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(
            out.iter().any(|l| l.starts_with("connected, no screen sent")),
            "{out:?}"
        );
        assert!(asked.borrow().is_empty(), "nothing to consent to");
    }

    #[test]
    fn a_real_run_names_the_recipients_and_waits_for_a_yes_before_the_first_frame() {
        let path = consent_file("ask");
        let args = |url: &str| parse_args(&s(&["--brain", url, "--text", "hi", "--seconds", "5"])).unwrap();

        // No one answers (no terminal): no frame, no request.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[None]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        let got = brain.join().unwrap();
        assert!(err.starts_with("no screen sent"), "{err}");
        assert_eq!(got.frames, 0);
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(asked.borrow()[0].contains("to Anthropic"), "{:?}", asked.borrow());
        assert!(!path.exists());

        // Enter: the frame and the request go out, and the yes is kept.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, _) = real_hooks(&path, &[Some("\n")]);
        let mut out = Vec::new();
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert!(got.frames >= 1, "{out:?}");
        assert!(out.contains(&"consent: accepted for Anthropic".to_string()), "{out:?}");

        // The same recipients on the next run: no question.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[]);
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap();
        assert!(brain.join().unwrap().frames >= 1);
        assert!(asked.borrow().is_empty());

        // A hosted safety check adds OpenAI: ask again before any frame.
        let mut more = anthropic_brain();
        more["decider"] = "openai:gpt-6-luna".into();
        let (url, brain) = stub_brain(more);
        let (hooks, asked) = real_hooks(&path, &[Some("n\n")]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert_eq!(brain.join().unwrap().frames, 0);
        assert!(asked.borrow()[0].contains("OpenAI is new"), "{:?}", asked.borrow());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn yes_is_a_flag() {
        assert!(parse_args(&s(&["--yes"])).unwrap().yes);
        assert!(!parse_args(&s(&[])).unwrap().yes);
    }

    #[test]
    fn a_refused_request_ends_at_once_with_the_brains_words() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let cases = [
            (
                "freefall-windows/0.2",
                "missing_key",
                "No key for OpenRouter. Run setx OPENROUTER_API_KEY <your key> in a terminal, then start Freefall again.",
            ),
            (
                "freefall-linux/0.2",
                "missing_key",
                "No key for OpenRouter. Run export OPENROUTER_API_KEY=<your key>, then start Freefall from that terminal.",
            ),
            (
                "freefall-linux/0.2",
                "dry_run_only",
                "The demo model only runs in dry run.",
            ),
        ];
        for (client, code, message) in cases {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new(client), transport, fakes::backends(None).0);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let error = json!({"code": code, "message": message});
            brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 2, &error)).unwrap();
            // The clock stands still for a few reads: without the fix the
            // loop waits out the whole budget and says "timed out".
            let budget = Duration::from_secs(30);
            let mut clock = [0, 0, 0, 0].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut Lines(|_| {}));
            assert_eq!(outcome, Err(message.to_string()), "{client} {code}");
        }
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut Lines(|_| {}));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        assert!(
            parse_args(&s(&["--mode", "background"]))
                .unwrap_err()
                .contains("--private"),
            "full screen binds no app, so background could never act"
        );
        for mode in ["dry-run", "guide"] {
            assert!(parse_args(&s(&["--mode", mode])).is_ok(), "{mode} needs no --private");
        }
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
