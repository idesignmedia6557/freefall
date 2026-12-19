//! The brain the companion starts and owns: one process on a free loopback
//! port, with the saved keys and an owner token only this app knows.
//!
//! `FREEFALL_BRAIN_CMD` is the command that runs `serve --host 127.0.0.1`
//! (the AppImage sets it to `AppRun brain`); `--port N --only-named-hosted`
//! is appended.
//!
//! The brain never outlives the companion: it is started from a keeper
//! thread that lives as long as it does, with the parent-death signal set,
//! so the kernel stops it if the companion is killed or crashes.

use std::collections::BTreeMap;
use std::io::Read;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn prctl(option: std::ffi::c_int, ...) -> std::ffi::c_int;
}
const PR_SET_PDEATHSIG: std::ffi::c_int = 1;
const SIGTERM: std::ffi::c_ulong = 15;

/// The running brain, as the window holds it. Dropping it stops the brain.
pub struct Brain {
    pub url: String,
    pub token: String,
    alive: Arc<AtomicBool>,
    _keeper: Sender<()>,
}

impl Brain {
    /// Start the brain and wait until it listens.
    pub fn start(keys: &BTreeMap<String, String>, planner: Option<&str>, live: Option<&str>) -> Result<Brain, String> {
        let (ready_tx, ready_rx) = channel();
        let (stop_tx, stop_rx) = channel::<()>();
        let alive = Arc::new(AtomicBool::new(false));
        let keeper_alive = alive.clone();
        let keys = keys.clone();
        let planner = planner.map(str::to_string);
        let live = live.map(str::to_string);
        std::thread::spawn(move || {
            let mut p = match Process::start(&keys, planner.as_deref(), live.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            keeper_alive.store(true, Ordering::SeqCst);
            let _ = ready_tx.send(Ok((p.url.clone(), p.token.clone())));
            // Until the window lets go of the Brain (or the brain exits).
            loop {
                match stop_rx.recv_timeout(Duration::from_millis(500)) {
                    Err(RecvTimeoutError::Timeout) if p.running() => {}
                    _ => break,
                }
            }
            keeper_alive.store(false, Ordering::SeqCst);
        });
        let (url, token) = ready_rx.recv().map_err(|_| "the brain keeper stopped".to_string())??;
        Ok(Brain {
            url,
            token,
            alive,
            _keeper: stop_tx,
        })
    }

    pub fn running(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

struct Process {
    child: Child,
    url: String,
    token: String,
    log: PathBuf,
}

/// Freefall's own port first: `freefall mcp` (Claude Code, Codex, Cursor)
/// finds the brain's control socket there. Then a range of our own.
const MCP_PORT: u16 = 8765;
const FIRST_PORT: u16 = 8767;
const START_TIMEOUT: Duration = Duration::from_secs(45);

impl Process {
    fn start(keys: &BTreeMap<String, String>, planner: Option<&str>, live: Option<&str>) -> Result<Process, String> {
        let cmd = std::env::var("FREEFALL_BRAIN_CMD").map_err(|_| {
            "FREEFALL_BRAIN_CMD is not set: start the companion from the AppImage (Freefall-Live.AppImage ui)"
                .to_string()
        })?;
        let mut words = cmd.split_whitespace();
        let program = words.next().ok_or("FREEFALL_BRAIN_CMD is empty")?;
        let port = free_port()?;
        let token = token()?;
        let log = log_path();
        if let Some(dir) = log.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let out = std::fs::File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let mut c = Command::new(program);
        c.args(words)
            .args(["--port", &port.to_string(), "--only-named-hosted"])
            .env("FREEFALL_OWNER_TOKEN", &token)
            .env_remove("FREEFALL_OWNER_BRAIN")
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        for (name, _) in crate::settings::KEYS {
            c.env_remove(name);
        }
        for (k, v) in keys {
            c.env(k, v);
        }
        if let Some(p) = planner {
            c.env("FREEFALL_PROVIDER", p);
        }
        if let Some(model) = live {
            c.env("FREEFALL_LIVE_PROVIDER", live_spec(model));
        }
        // SAFETY: prctl is async-signal-safe; it only sets this child's
        // parent-death signal (it follows the keeper thread, which lives as
        // long as the brain is wanted).
        unsafe {
            c.pre_exec(|| {
                prctl(PR_SET_PDEATHSIG, SIGTERM);
                Ok(())
            });
        }
        let child = c
            .spawn()
            .map_err(|e| format!("cannot start the brain ({program}): {e}"))?;
        let mut brain = Process {
            child,
            url: format!("ws://127.0.0.1:{port}/v1/session"),
            token,
            log,
        };
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let start = Instant::now();
        loop {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
                return Ok(brain);
            }
            if let Ok(Some(status)) = brain.child.try_wait() {
                return Err(format!("the brain stopped ({status}): {}", brain.last_words()));
            }
            if start.elapsed() > START_TIMEOUT {
                return Err(format!("the brain did not start within {} s", START_TIMEOUT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// The end of the brain's log, for an error message.
    fn last_words(&self) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(3)..].join(" / ")
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn log_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("freefall-live").join("brain.log")
}

fn free_port() -> Result<u16, String> {
    std::iter::once(MCP_PORT)
        .chain(FIRST_PORT..FIRST_PORT + 40)
        .find(|p| TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .ok_or_else(|| "no free port for the brain".into())
}

fn token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("no random source for the brain token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The brain's spec for a Live model: the full-duplex models speak another
/// protocol (`gemini-duplex:`), every other one the Gemini Live API.
pub fn live_spec(model: &str) -> String {
    if model.contains("duplex") {
        format!("gemini-duplex:{model}")
    } else {
        format!("gemini-live:{model}")
    }
}

#[cfg(test)]
mod live_spec_tests {
    #[test]
    fn duplex_models_get_their_own_protocol() {
        assert_eq!(super::live_spec("gemini-live-1"), "gemini-live:gemini-live-1");
        assert_eq!(super::live_spec("gemini-4-live"), "gemini-live:gemini-4-live");
        assert_eq!(
            super::live_spec("gemini-live-duplex-1"),
            "gemini-duplex:gemini-live-duplex-1"
        );
    }
}
