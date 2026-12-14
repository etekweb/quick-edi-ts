// Windows owns each queued header and its samples until unprepare succeeds.
use crate::media::*;
use crate::player::Decoder;
use eframe::egui::Context;
use std::{collections::VecDeque, mem::size_of, sync::mpsc::TryRecvError};
use windows_sys::Win32::Media::Audio::*;

const BYTES_PER_MS: usize = 48 * 2 * 2;
const HEADER_SIZE: u32 = size_of::<WAVEHDR>() as u32;

struct Buffer {
    header: *mut WAVEHDR,
    samples: Vec<u8>,
}

pub struct Audio {
    device: HWAVEOUT,
    queue: VecDeque<Buffer>,
    decoder: Decoder,
    played: u64,
    end: u64,
}

fn check(code: u32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "Audio output unavailable (Windows error {code}). Select Mute for silent playback."
        ))
    }
}

impl Audio {
    pub fn open(ctx: &Context, src: &Source, track: usize, start: u64, end: u64) -> Result<Self> {
        let decoder = Decoder::new(
            ctx,
            audio_span(src, track, start, end)?,
            FRAME_MS as usize * BYTES_PER_MS,
            (end - start) * BYTES_PER_MS as u64,
        );
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 192000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut device = std::ptr::null_mut();
        // No callbacks. Only the UI thread accesses the device.
        unsafe {
            check(waveOutOpen(&mut device, WAVE_MAPPER, &format, 0, 0, 0))?;
        }
        Ok(Self {
            device,
            queue: VecDeque::new(),
            decoder,
            played: start,
            end,
        })
    }

    fn submit(&mut self, mut samples: Vec<u8>) -> Result<()> {
        let header = Box::into_raw(Box::new(WAVEHDR {
            lpData: samples.as_mut_ptr(),
            dwBufferLength: samples.len() as u32,
            ..Default::default()
        }));
        // Both allocations stay at stable addresses while the device uses them.
        unsafe {
            let code = waveOutPrepareHeader(self.device, header, HEADER_SIZE);
            if code != 0 {
                drop(Box::from_raw(header));
                return check(code);
            }
            self.queue.push_back(Buffer { header, samples });
            check(waveOutWrite(self.device, header, HEADER_SIZE))
        }
    }

    // Advance video only as the device finishes each 40 ms block of audio.
    pub fn pump(&mut self, video_pos: u64) -> Result<Option<u64>> {
        while let Some(buffer) = self.queue.front() {
            let code = unsafe { waveOutUnprepareHeader(self.device, buffer.header, HEADER_SIZE) };
            if code == WAVERR_STILLPLAYING {
                break;
            }
            check(code)?;
            let buffer = self.queue.pop_front().unwrap();
            self.played += (buffer.samples.len() / BYTES_PER_MS) as u64;
            unsafe {
                drop(Box::from_raw(buffer.header));
            }
        }
        // Bound the lead even if a slow video decoder stalls.
        while self.played + (self.queue.len() as u64) * FRAME_MS < video_pos + 4 * FRAME_MS {
            match self.decoder.frames.try_recv() {
                Ok(samples) => self.submit(samples)?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.queue.is_empty() && self.played < self.end {
                        return Err("Audio decoding stopped. Choose another track or Mute.".into());
                    }
                    break;
                }
            }
        }
        Ok(
            (!self.queue.is_empty() || self.played > video_pos || self.played >= self.end)
                .then_some(self.played),
        )
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe {
            waveOutReset(self.device);
            for buffer in self.queue.drain(..) {
                if waveOutUnprepareHeader(self.device, buffer.header, HEADER_SIZE) == 0 {
                    drop(Box::from_raw(buffer.header));
                } else {
                    // Never free memory the driver may still be using.
                    std::mem::forget(buffer);
                }
            }
            waveOutClose(self.device);
        }
    }
}
