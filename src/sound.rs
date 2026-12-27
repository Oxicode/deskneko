//! Cat sounds: small 16-bit mono WAVs embedded in the binary, played through
//! `PlaySoundW`. The volume is applied to the samples, so the system volume
//! and other apps are never touched.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

/// Sound levels go from 0 (off) to `MAX_LEVEL`.
pub const MAX_LEVEL: u8 = 3;
pub const DEFAULT_LEVEL: u8 = 1;

const WAV_HEADER: usize = 44;
const MEOWS: [&[u8]; 3] = [
    include_bytes!("../assets/meow-1.wav"),
    include_bytes!("../assets/meow-2.wav"),
    include_bytes!("../assets/meow-3.wav"),
];
const SLEEP: &[u8] = include_bytes!("../assets/sleep.wav");
const WAKE: &[u8] = include_bytes!("../assets/wake.wav");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Takes turns between the three meows.
    Meow,
    Sleep,
    Wake,
}

fn scaled(wav: &[u8], level: u8) -> Vec<u8> {
    let gain = match level {
        0 => 0.0,
        1 => 0.15,
        2 => 0.4,
        _ => 1.0,
    };
    let mut out = wav.to_vec();
    for s in out[WAV_HEADER..].chunks_exact_mut(2) {
        let v = i16::from_le_bytes([s[0], s[1]]) as f32 * gain;
        s.copy_from_slice(&(v as i16).to_le_bytes());
    }
    out
}

#[derive(Default)]
pub struct Player {
    next_meow: usize,
    /// `SND_ASYNC` reads this buffer while it plays: stop before replacing it.
    playing: Vec<u8>,
}

impl Player {
    pub fn play(&mut self, sound: Sound, level: u8) {
        self.stop();
        if level == 0 {
            return;
        }
        let wav = match sound {
            Sound::Meow => {
                self.next_meow = (self.next_meow + 1) % MEOWS.len();
                MEOWS[self.next_meow]
            }
            Sound::Sleep => SLEEP,
            Sound::Wake => WAKE,
        };
        self.playing = scaled(wav, level);
        unsafe {
            PlaySoundW(
                self.playing.as_ptr().cast(),
                null_mut(),
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }

    fn stop(&mut self) {
        if !self.playing.is_empty() {
            unsafe { PlaySoundW(null(), null_mut(), 0) };
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}
