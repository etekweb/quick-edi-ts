use crate::media::Result;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    Encoding,
    Verifying,
    Checking,
    Cancelling,
    Saving,
}

pub struct Progress {
    stage: Mutex<Stage>,
    encoded_ms: AtomicU64,
    pub total_ms: u64,
    pub started: Instant,
}

impl Progress {
    pub fn new(total_ms: u64) -> Self {
        Self {
            stage: Mutex::new(Stage::Encoding),
            encoded_ms: AtomicU64::new(0),
            total_ms,
            started: Instant::now(),
        }
    }

    pub fn stage(&self) -> Stage {
        *self.stage.lock().unwrap()
    }

    // Serialize the confirmation with the final rename. If the encoder finishes
    // while the dialog is open, the output must still be safe to discard.
    pub fn confirm_cancel(&self, confirm: impl FnOnce() -> bool) -> bool {
        let mut stage = self.stage.lock().unwrap();
        if matches!(*stage, Stage::Encoding | Stage::Verifying | Stage::Checking) && confirm() {
            *stage = Stage::Cancelling;
            return true;
        }
        false
    }

    pub fn advance(&self, next: Stage) -> Result<()> {
        let mut stage = self.stage.lock().unwrap();
        if *stage == Stage::Cancelling {
            return Err("Export cancelled".into());
        }
        if next == Stage::Checking {
            self.encoded_ms.store(0, Ordering::Relaxed);
        }
        *stage = next;
        Ok(())
    }

    fn record(&self, line: &str) {
        if let Some(us) = line
            .strip_prefix("out_time_us=")
            .and_then(|s| s.parse::<u64>().ok())
        {
            self.encoded_ms
                .fetch_max((us / 1000).min(self.total_ms), Ordering::Relaxed);
        }
    }

    pub fn encoded(&self) -> u64 {
        self.encoded_ms.load(Ordering::Relaxed)
    }

    // Poll the child independently of its progress stream. Long cuts can
    // produce no output for a while, and cancellation must still work.
    pub fn run(&self, cmd: &mut Command) -> Result<Vec<u8>> {
        let track_time = matches!(self.stage(), Stage::Encoding | Stage::Checking);
        if self.stage() == Stage::Cancelling {
            return Err("Export cancelled".into());
        }
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        thread::scope(|scope| {
            let output = scope.spawn(move || -> std::io::Result<Vec<u8>> {
                let mut reader = BufReader::new(stdout);
                let mut data = Vec::new();
                if track_time {
                    for line in reader.lines() {
                        self.record(&line?);
                    }
                } else {
                    reader.read_to_end(&mut data)?;
                }
                Ok(data)
            });
            let errors = scope.spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut data = Vec::new();
                let _ = reader.by_ref().take(2048).read_to_end(&mut data);
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                String::from_utf8_lossy(&data).into_owned()
            });
            loop {
                if self.stage() == Stage::Cancelling {
                    let _ = child.kill();
                    child.wait().map_err(|e| e.to_string())?;
                    return Err("Export cancelled".into());
                }
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => {
                        return output.join().unwrap().map_err(|e| e.to_string())
                    }
                    Ok(Some(status)) => {
                        let message = errors.join().unwrap();
                        return Err(format!("{} ({status})", message.trim()));
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(80)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(e.to_string());
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timestamps() {
        let p = Progress::new(8000);
        for line in [
            "out_time_us=N/A",
            "out_time_us=-1",
            "out_time_us=4123000",
            "out_time_us=1000",
        ] {
            p.record(line)
        }
        assert_eq!(p.encoded(), 4123);
        p.record("out_time_us=9000000");
        assert_eq!(p.encoded(), 8000);
    }
    #[test]
    fn cancellation_gate() {
        let p = Progress::new(8000);
        assert!(!p.confirm_cancel(|| false));
        p.advance(Stage::Verifying).unwrap();
        assert!(p.confirm_cancel(|| true));
        assert!(p.advance(Stage::Saving).is_err());
        let p = Progress::new(8000);
        p.advance(Stage::Saving).unwrap();
        assert!(!p.confirm_cancel(|| panic!("too late to ask")));
    }
}
