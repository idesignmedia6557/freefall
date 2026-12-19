//! The microphone for Live mode: chunks of PCM16, 24 kHz, mono, little
//! endian (media kind `audio_in`), from an OS source on its own thread.
//!
//! The OS binary opens the source (Linux: PipeWire's `pw-record`); `--fake`
//! runs use [`fake_voice`], a synthetic "voice" (a tone burst, then quiet)
//! that never touches a real microphone. Dropping a [`Microphone`] stops its
//! source.

use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

/// Samples per second the brain's Live path hears (protocol `audio_in`).
pub const RATE: u32 = 24_000;
/// Bytes in 20 ms of audio: the chunk size sources send.
pub const CHUNK_BYTES: usize = (RATE as usize / 50) * 2;
/// Chunks buffered before the oldest are dropped (about 4 s): a stalled
/// session must not grow memory without bound.
const BACKLOG: usize = 200;

pub struct Microphone {
    /// What the run prints: which source is listening.
    pub name: String,
    rx: Receiver<Vec<u8>>,
    stop: Option<Box<dyn FnOnce() + Send>>,
}

impl Microphone {
    /// A source that sends chunks on `rx` and is stopped by `stop` (called
    /// once, on drop).
    pub fn new(name: impl Into<String>, rx: Receiver<Vec<u8>>, stop: Box<dyn FnOnce() + Send>) -> Self {
        Microphone {
            name: name.into(),
            rx,
            stop: Some(stop),
        }
    }

    /// The bounded channel a source thread sends on, and its receiver.
    pub fn channel() -> (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) {
        mpsc::sync_channel(BACKLOG)
    }

    /// Every chunk that arrived since the last call. An error once the source
    /// ended (the recorder exited, the device went away) and nothing is left.
    pub fn drain(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => out.push(chunk),
                Err(TryRecvError::Empty) => return Ok(out),
                Err(TryRecvError::Disconnected) if out.is_empty() => {
                    return Err(format!("the microphone ({}) stopped", self.name));
                }
                Err(TryRecvError::Disconnected) => return Ok(out),
            }
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

/// Split `buf` into whole samples: the even-length front to send, keeping a
/// trailing odd byte in `buf` for the next read.
pub fn take_samples(buf: &mut Vec<u8>) -> Vec<u8> {
    let even = buf.len() & !1;
    let rest = buf.split_off(even);
    std::mem::replace(buf, rest)
}

/// One 20 ms chunk of the fake voice at `t` seconds: quiet for 1 s, a loud
/// 220 Hz tone for 0.8 s (speech to an energy VAD), then quiet, every 6 s.
pub fn fake_chunk(t: f64) -> Vec<u8> {
    let phase = t % 6.0;
    let loud = (1.0..1.8).contains(&phase);
    let mut out = Vec::with_capacity(CHUNK_BYTES);
    for i in 0..CHUNK_BYTES / 2 {
        let s = t + i as f64 / RATE as f64;
        let v = if loud {
            ((s * 220.0 * std::f64::consts::TAU).sin() * 12_000.0) as i16
        } else {
            0
        };
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// A synthetic voice at real-time pace, for `--fake` runs and tests: no
/// microphone is opened.
pub fn fake_voice() -> Microphone {
    let (tx, rx) = Microphone::channel();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    thread::spawn(move || {
        let start = Instant::now();
        let mut sent = 0u32;
        loop {
            let due = start + Duration::from_millis(20 * u64::from(sent));
            // Stopped, or the stopper went away: end. Otherwise wait for the
            // next chunk's time (no wait when behind).
            if stop_rx.recv_timeout(due.saturating_duration_since(Instant::now()))
                != Err(mpsc::RecvTimeoutError::Timeout)
            {
                return;
            }
            match tx.try_send(fake_chunk(f64::from(sent) * 0.02)) {
                Err(mpsc::TrySendError::Disconnected(_)) => return,
                _ => sent += 1, // a full backlog drops the chunk, as a real source would
            }
        }
    });
    Microphone::new(
        "fake voice",
        rx,
        Box::new(move || {
            let _ = stop_tx.send(());
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_twenty_ms_of_pcm16() {
        assert_eq!(CHUNK_BYTES, 960);
        assert_eq!(fake_chunk(0.0).len(), CHUNK_BYTES);
        assert!(fake_chunk(0.5).iter().all(|b| *b == 0), "quiet first");
        assert!(fake_chunk(1.2).iter().any(|b| *b != 0), "then a tone");
    }

    #[test]
    fn odd_bytes_wait_for_the_next_read() {
        let mut buf = vec![1, 2, 3];
        assert_eq!(take_samples(&mut buf), vec![1, 2]);
        assert_eq!(buf, vec![3]);
        buf.extend([4, 5, 6]);
        assert_eq!(take_samples(&mut buf), vec![3, 4, 5, 6]);
        assert!(buf.is_empty());
    }

    #[test]
    fn a_source_that_ends_says_so_once_drained() {
        let (tx, rx) = Microphone::channel();
        let mut mic = Microphone::new("test", rx, Box::new(|| {}));
        tx.send(vec![0, 0]).unwrap();
        drop(tx);
        assert_eq!(mic.drain().unwrap(), vec![vec![0, 0]]);
        assert!(mic.drain().unwrap_err().contains("stopped"));
    }

    #[test]
    fn the_fake_voice_streams_and_stops_on_drop() {
        let mut mic = fake_voice();
        thread::sleep(Duration::from_millis(120));
        let got = mic.drain().unwrap();
        assert!(!got.is_empty() && got.iter().all(|c| c.len() == CHUNK_BYTES));
        drop(mic);
    }
}
