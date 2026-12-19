//! The Linux microphone for Live mode: the default input recorded by
//! PipeWire's `pw-record` (or PulseAudio's `parecord` where PipeWire's tools
//! are missing) as raw PCM16, 24 kHz, mono on its stdout. No new library: the
//! recorder is a child process, stopped when the [`Microphone`] is dropped.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread;

use freefall_client_core::mic::{self, Microphone};

/// The recorders tried in order: program and arguments for raw PCM16 24 kHz
/// mono on stdout with 20 ms latency.
pub fn recorders() -> [(&'static str, Vec<String>); 2] {
    let rate = mic::RATE.to_string();
    [
        (
            "pw-record",
            [
                "--raw",
                "--rate",
                &rate,
                "--channels",
                "1",
                "--format",
                "s16",
                "--latency",
                "20ms",
                "-",
            ]
            .map(String::from)
            .to_vec(),
        ),
        (
            "parecord",
            [
                "--raw",
                "--format=s16le",
                &format!("--rate={rate}"),
                "--channels=1",
                "--latency-msec=20",
            ]
            .map(String::from)
            .to_vec(),
        ),
    ]
}

/// Start the first recorder that runs and stream its audio.
pub fn open() -> Result<Microphone, String> {
    let mut tried = Vec::new();
    for (program, args) in recorders() {
        match Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => return Ok(stream(program, child)),
            Err(e) => tried.push(format!("{program}: {e}")),
        }
    }
    Err(format!(
        "no microphone recorder could start ({}); install PipeWire's tools (pw-record) or PulseAudio's (parecord)",
        tried.join("; ")
    ))
}

fn stream(program: &str, mut child: Child) -> Microphone {
    let (tx, rx) = Microphone::channel();
    let mut out = child.stdout.take().expect("stdout is piped");
    thread::spawn(move || {
        let mut buf = Vec::with_capacity(mic::CHUNK_BYTES * 2);
        let mut read = vec![0u8; mic::CHUNK_BYTES];
        loop {
            match out.read(&mut read) {
                Ok(0) | Err(_) => return, // the recorder ended: drain() says so
                Ok(n) => buf.extend_from_slice(&read[..n]),
            }
            if buf.len() >= mic::CHUNK_BYTES {
                let chunk = mic::take_samples(&mut buf);
                // A full backlog drops this chunk; a gone receiver ends us.
                if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = tx.try_send(chunk) {
                    return;
                }
            }
        }
    });
    Microphone::new(
        format!("your default microphone ({program})"),
        rx,
        Box::new(move || {
            let _ = child.kill();
            let _ = child.wait();
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorders_ask_for_raw_pcm16_at_the_live_rate() {
        let [(pw, pw_args), (pa, pa_args)] = recorders();
        assert_eq!((pw, pa), ("pw-record", "parecord"));
        let pw_args = pw_args.join(" ");
        assert!(pw_args.contains("--raw") && pw_args.contains("--rate 24000") && pw_args.contains("--channels 1"));
        assert!(pw_args.ends_with(" -"), "to stdout");
        let pa_args = pa_args.join(" ");
        assert!(pa_args.contains("--format=s16le") && pa_args.contains("--rate=24000"));
    }

    #[test]
    fn a_recorder_that_exits_is_reported() {
        // `true` stands in for a recorder that dies at once (no device).
        let child = Command::new("true").stdout(Stdio::piped()).spawn().unwrap();
        let mut m = stream("true", child);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match m.drain() {
                Err(e) => {
                    assert!(e.contains("stopped"), "{e}");
                    break;
                }
                Ok(_) if std::time::Instant::now() < deadline => thread::sleep(std::time::Duration::from_millis(10)),
                Ok(_) => panic!("never reported"),
            }
        }
    }
}
