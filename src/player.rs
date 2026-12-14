use crate::media::*;
use eframe::egui::Context;
use std::{
    io::Read,
    process::Child,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub enum Tick {
    Waiting,
    Frame(u64, Vec<u8>),
    Finished(u64),
}

pub struct Player {
    pub spans: Vec<Span>,
    index: usize,
    video: Decoder,
    pending: Option<Vec<u8>>,
    pub track: Option<usize>,
    #[cfg(windows)]
    audio: Option<crate::audio::Audio>,
    next: u64,
    due: Option<Instant>,
}

pub struct Decoder {
    child: Child,
    pub frames: Receiver<Vec<u8>>,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Resume in a kept range, jump forward over a cut, or replay after the end.
fn resume(spans: &[Span], pos: u64) -> (usize, u64) {
    match spans.iter().position(|&(_, end)| pos < end) {
        Some(i) => (i, pos.max(spans[i].0)),
        None => (0, spans[0].0),
    }
}

impl Decoder {
    pub fn new(ctx: &Context, mut child: Child, block: usize, mut remaining: u64) -> Self {
        let mut pipe = child.stdout.take().unwrap();
        let (tx, frames) = mpsc::sync_channel(3);
        let ctx = ctx.clone();
        thread::spawn(move || {
            while remaining > 0 {
                let mut frame = vec![0; remaining.min(block as u64) as usize];
                remaining -= frame.len() as u64;
                if pipe.read_exact(&mut frame).is_err() || tx.send(frame).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
            drop(tx);
            ctx.request_repaint();
        });
        Self { child, frames }
    }
}

impl Player {
    pub fn start(
        ctx: &Context,
        src: &Source,
        spans: Vec<Span>,
        pos: u64,
        track: Option<usize>,
    ) -> Result<Self> {
        let (index, next) = resume(&spans, pos);
        let end = spans[index].1;
        let video = Decoder::new(ctx, play_span(src, next, end)?, FRAME_BYTES, u64::MAX);
        #[cfg(windows)]
        let audio = track
            .map(|i| crate::audio::Audio::open(ctx, src, i, next, end))
            .transpose()?;
        Ok(Self {
            spans,
            index,
            video,
            pending: None,
            track,
            #[cfg(windows)]
            audio,
            next,
            due: None,
        })
    }

    // Hold the last included frame at the exclusive end of the final range.
    pub fn tick(&mut self, ctx: &Context, src: &Source) -> Result<Tick> {
        let now = Instant::now();
        let due = self.due.unwrap_or(now);
        let end = self.spans[self.index].1;
        #[cfg(windows)]
        if let Some(audio) = &mut self.audio {
            // Wait for the first picture before starting the audio clock.
            if self.due.is_none() && self.pending.is_none() {
                match self.video.frames.try_recv() {
                    Ok(rgb) => self.pending = Some(rgb),
                    Err(TryRecvError::Empty) => return Ok(Tick::Waiting),
                    Err(TryRecvError::Disconnected) => return Err("Video unavailable here.".into()),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(8));
            if audio.pump(self.next)?.is_none_or(|pos| pos < self.next) {
                return Ok(Tick::Waiting);
            }
        }
        if self.track.is_none() && now < due {
            ctx.request_repaint_after(due - now);
            return Ok(Tick::Waiting);
        }
        if self.next < end {
            match self
                .pending
                .take()
                .map_or_else(|| self.video.frames.try_recv(), Ok)
            {
                Ok(rgb) => {
                    let pos = self.next;
                    self.next = (self.next + FRAME_MS).min(end);
                    let deadline = due + Duration::from_millis(self.next - pos);
                    self.due = Some(deadline.max(now));
                    ctx.request_repaint_after(deadline.saturating_duration_since(now));
                    return Ok(Tick::Frame(pos, rgb));
                }
                Err(TryRecvError::Empty) => return Ok(Tick::Waiting),
                Err(TryRecvError::Disconnected) => {
                    let status = self.video.child.wait().map_err(|e| e.to_string())?;
                    if !status.success() || (self.due.is_none() && end - self.next > 100) {
                        return Err("Playback failed here. Try seeking to another time.".into());
                    }
                    if self.track.is_some() {
                        // Audio can extend past the last available picture.
                        self.next = end;
                        return Ok(Tick::Waiting);
                    }
                }
            }
        }

        if self.index + 1 == self.spans.len() {
            return Ok(Tick::Finished(end));
        }
        *self = Self::start(ctx, src, std::mem::take(&mut self.spans), end, self.track)?;
        Ok(Tick::Waiting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_and_replay() {
        let spans = [(100, 200), (400, 600)];
        assert_eq!(resume(&spans, 0), (0, 100));
        assert_eq!(resume(&spans, 150), (0, 150));
        assert_eq!(resume(&spans, 200), (1, 400));
        assert_eq!(resume(&spans, 350), (1, 400));
        assert_eq!(resume(&spans, 600), (0, 100));
    }
}
