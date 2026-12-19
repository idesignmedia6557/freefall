//! One run at a time on a worker thread: a typed request or a Live session,
//! through the Linux client's engine. What it does comes back to the window
//! as [`Msg`]s; the window answers the consent question and can stop it.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TrySendError, channel};
use std::time::Duration;

use freefall_client_core::consent::{self, Gate};
use freefall_client_core::fakes;
use freefall_client_core::mic::{self, Microphone};
use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, FAKE_TARGET, RunEvent, RunHooks, Sink};
use freefall_client_core::session::ConfirmAsk;
use freefall_linux::monitor::{ChannelMonitor, Signal};

/// From a worker to the window.
pub enum Msg {
    Event(RunEvent),
    /// A terminal line, kept for the log.
    Line(String),
    /// Microphone loudness, 0 to 1, about every 20 ms.
    Level(f32),
    /// The consent question; answer with [`Run::answer`].
    Ask(String),
    /// The brain asks before a step (typed text that presses Return, a
    /// send): its summary. Answer with [`Run::answer`].
    Confirm(String),
    /// The confirmation went unanswered or the run stopped: hide it.
    ConfirmGone,
    /// A step the brain asked about ran without asking (Settings: allow all).
    Allowed(String),
    Finished(Result<(), String>),
    /// The brain started (or could not).
    Brain(Result<crate::brain::Brain, String>),
}

/// What to run.
pub enum Job {
    Live,
    Ask(String),
}

/// The running job, as the window holds it.
pub struct Run {
    stop: Arc<AtomicBool>,
    answer: Sender<bool>,
}

impl Run {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // A worker waiting for the consent answer hears no.
        let _ = self.answer.send(false);
    }
    pub fn answer(&self, yes: bool) {
        let _ = self.answer.send(yes);
    }
}

/// Where the brain is and how to prove this app started it.
#[derive(Clone)]
pub struct Target {
    pub url: String,
    pub token: String,
}

/// `FREEFALL_UI_FAKE=1`: the fixture screen and a synthetic voice, nothing
/// of this computer is captured or touched (for trying the window).
pub fn fake() -> bool {
    std::env::var("FREEFALL_UI_FAKE").is_ok_and(|v| v == "1")
}

pub fn start(job: Job, s: &crate::settings::Settings, target: Target, tx: Sender<Msg>) -> Run {
    let stop = Arc::new(AtomicBool::new(false));
    let (answer, answers) = channel();
    let mut args = vec!["--brain".to_string(), target.url.clone()];
    let background = s.mode == "background" && !s.app.trim().is_empty();
    if background {
        args.extend([
            "--mode".into(),
            "background".into(),
            "--private".into(),
            s.app.trim().into(),
        ]);
    }
    // Keyboard and mouse on the whole screen, only once the user allowed it
    // in Settings. The command line never offers it (runner::parse_args).
    let drive = s.mode == "drive" && s.drive_allowed;
    match job {
        Job::Live => args.extend(["--live".into(), "--seconds".into(), "3600".into()]),
        Job::Ask(text) => args.extend(["--text".into(), text, "--seconds".into(), "300".into()]),
    }
    if fake() {
        args.push("--fake".into());
    }
    let worker_stop = stop.clone();
    let allow_all = s.allow_all;
    std::thread::spawn(move || {
        let result = run(&args, drive, allow_all, target, tx.clone(), answers, worker_stop);
        let _ = tx.send(Msg::Finished(result));
    });
    Run { stop, answer }
}

fn run(
    args: &[String],
    drive: bool,
    allow_all: bool,
    target: Target,
    tx: Sender<Msg>,
    answers: Receiver<bool>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut a = runner::parse_args(args)?;
    if drive {
        // The user ticked "I allow Freefall to press keys…" in Settings.
        a.mode = Mode::Drive;
        a.drive_consent = true;
    }
    // One answer channel for the consent step and the brain's confirmations.
    let answers = Rc::new(answers);
    let ask_tx = tx.clone();
    let consent_answers = answers.clone();
    let ask: consent::Ask = Box::new(move |question: &str| {
        ask_tx.send(Msg::Ask(question.to_string())).ok()?;
        consent_answers
            .recv()
            .ok()
            .map(|yes| if yes { "y" } else { "n" }.to_string())
    });
    let confirm: Box<dyn ConfirmAsk> = if allow_all {
        Box::new(AllowAll { tx: tx.clone() })
    } else {
        Box::new(BubbleConfirm {
            tx: tx.clone(),
            answers,
        })
    };
    let level_tx = tx.clone();
    let gate = Gate::new(consent::default_path(), false, ask).sharing(freefall_linux::disclosure(&a));
    let mut sink = UiSink { tx, stop: stop.clone() };
    if a.fake {
        let mut hooks = RunHooks::fake();
        hooks.consent = Some(gate);
        hooks.confirm = Some(confirm);
        hooks.owner_token = Some(target.token);
        hooks.microphone = Some(Box::new(move || Ok(metered(mic::fake_voice(), level_tx))));
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        return runner::run_with_sink(freefall_linux::CLIENT_NAME, &a, backends, hooks, &mut sink);
    }
    // The screen picked once is reused (full screen only): main() sets
    // FREEFALL_PORTAL_RESTORE before any thread starts.
    let real = freefall_linux::real_backends(a.mode, a.private.as_deref())?;
    // Without the desktop's stop shortcut (Hyprland binds none by itself),
    // Stop on the bubble is the stop: it reaches the session as Esc twice,
    // checked before every command.
    let monitor = match real.monitor {
        None if !a.mode.posts_nothing() => Some(stop_button_monitor(stop.clone())),
        m => m,
    };
    let monitor = freefall_linux::require_monitor(a.mode, monitor)
        .map_err(|why| freefall_linux::with_cause(why, real.monitor_error))?;
    let hooks = RunHooks {
        confirm: Some(confirm),
        target: real.target.unwrap_or(FAKE_TARGET),
        user_events: freefall_linux::user_monitor(monitor),
        consent: Some(gate),
        owner_token: Some(target.token),
        microphone: Some(Box::new(move || Ok(metered(freefall_linux::mic::open()?, level_tx)))),
    };
    runner::run_with_sink(freefall_linux::CLIENT_NAME, &a, real.backends, hooks, &mut sink)
}

/// Asks in the bubble about each brain confirmation. The session polls for
/// the click, so the brain connection stays alive while the question is up.
struct BubbleConfirm {
    tx: Sender<Msg>,
    answers: Rc<Receiver<bool>>,
}

impl ConfirmAsk for BubbleConfirm {
    fn ask(&mut self, summary: &str) {
        while self.answers.try_recv().is_ok() {} // a late click on an earlier question
        let _ = self.tx.send(Msg::Confirm(summary.to_string()));
    }
    fn answer(&mut self) -> Option<bool> {
        self.answers.try_recv().ok()
    }
    fn withdraw(&mut self) {
        let _ = self.tx.send(Msg::ConfirmGone);
    }
}

/// Settings > "Don't ask before steps": every step the brain asks about
/// runs, and the chat says which. Stop still ends the run at once.
struct AllowAll {
    tx: Sender<Msg>,
}

impl ConfirmAsk for AllowAll {
    fn ask(&mut self, summary: &str) {
        let _ = self.tx.send(Msg::Allowed(summary.to_string()));
    }
    fn answer(&mut self) -> Option<bool> {
        Some(true)
    }
    fn withdraw(&mut self) {}
}

/// A stop monitor fed by the bubble's Stop button.
fn stop_button_monitor(stop: Arc<AtomicBool>) -> ChannelMonitor {
    let (monitor, tx) = ChannelMonitor::new();
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            // The run is over and the window let go of it: nothing to stop.
            if Arc::strong_count(&stop) == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = tx.send(Signal::Stop);
    });
    monitor
}

struct UiSink {
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
}

impl Sink for UiSink {
    fn line(&mut self, line: String) {
        let _ = self.tx.send(Msg::Line(line));
    }
    fn event(&mut self, event: RunEvent) {
        let _ = self.tx.send(Msg::Event(event));
    }
    fn stop_requested(&mut self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// The microphone, passed through unchanged, with its loudness reported.
fn metered(mut inner: Microphone, tx: Sender<Msg>) -> Microphone {
    let (out, rx) = Microphone::channel();
    let name = inner.name.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::spawn(move || {
        while !stopped.load(Ordering::SeqCst) {
            match inner.drain() {
                Ok(chunks) => {
                    for chunk in chunks {
                        let _ = tx.send(Msg::Level(level(&chunk)));
                        if let Err(TrySendError::Disconnected(_)) = out.try_send(chunk) {
                            return;
                        }
                    }
                }
                Err(_) => return, // the recorder ended; the run sees the channel close
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    });
    Microphone::new(name, rx, Box::new(move || stop.store(true, Ordering::SeqCst)))
}

/// Loudness of PCM16 samples: RMS on a soft scale, 0 to 1.
pub fn level(pcm: &[u8]) -> f32 {
    let n = pcm.len() / 2;
    if n == 0 {
        return 0.0;
    }
    let sum: f64 = pcm
        .chunks_exact(2)
        .map(|b| {
            let v = i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0;
            v * v
        })
        .sum();
    let rms = (sum / n as f64).sqrt();
    // About -50 dB is silence, -10 dB is loud speech.
    let db = 20.0 * rms.max(1e-6).log10();
    (((db + 50.0) / 40.0).clamp(0.0, 1.0)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_zero_and_speech_is_loud() {
        assert_eq!(level(&[0u8; 960]), 0.0);
        let loud: Vec<u8> = (0..480)
            .flat_map(|i| (if i % 2 == 0 { 12000i16 } else { -12000 }).to_le_bytes())
            .collect();
        assert!(level(&loud) > 0.8, "{}", level(&loud));
        assert_eq!(level(&[]), 0.0);
    }

    #[test]
    fn the_meter_passes_audio_through() {
        let (tx, rx) = channel();
        let mut m = metered(mic::fake_voice(), tx);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut got = 0;
        while got < 10 && std::time::Instant::now() < deadline {
            got += m.drain().unwrap().len();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(got >= 10, "chunks came through: {got}");
        assert!(rx.try_iter().any(|m| matches!(m, Msg::Level(_))));
    }
}

#[cfg(test)]
mod auto_permit_tests {
    use super::*;

    #[test]
    fn auto_permit_says_yes_and_tells_the_chat() {
        let (tx, rx) = channel();
        let mut a = AllowAll { tx };
        a.ask("type \"hello\" and press Return");
        assert_eq!(a.answer(), Some(true));
        match rx.try_recv() {
            Ok(Msg::Allowed(s)) => assert_eq!(s, "type \"hello\" and press Return"),
            _ => panic!("expected Msg::Allowed"),
        }
    }
}
