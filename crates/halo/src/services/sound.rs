//! System sounds for timers, reminders, and prayer tone.

use crate::commands::Sound;
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

static CHIME_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static TICK_WAV: OnceLock<Vec<u8>> = OnceLock::new();

pub fn play(s: Sound) {
    let wav = match s {
        Sound::Chime => CHIME_WAV.get_or_init(build_chime_wav),
        Sound::Tick => TICK_WAV.get_or_init(build_tick_wav),
    };
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Soft two-note chime (C5 -> G5) in 22.05 kHz 16-bit mono PCM WAV.
fn build_chime_wav() -> Vec<u8> {
    const SR: u32 = 22_050;
    const LEN: usize = (SR as usize * 55) / 100; // 0.55 s
    const NOTE2_AT: usize = (SR as usize * 14) / 100; // 0.14 s
    let mut pcm = Vec::with_capacity(LEN);
    for i in 0..LEN {
        let t = i as f32 / SR as f32;
        let a1 = (t / 0.008).min(1.0) * (-t * 6.5).exp();
        let mut s = a1 * (0.45 * (std::f32::consts::TAU * 523.25 * t).sin() + 0.12 * (std::f32::consts::TAU * 1046.5 * t).sin());
        if i >= NOTE2_AT {
            let t2 = (i - NOTE2_AT) as f32 / SR as f32;
            let a2 = (t2 / 0.008).min(1.0) * (-t2 * 7.0).exp();
            s += a2 * (0.45 * (std::f32::consts::TAU * 783.99 * t2).sin() + 0.10 * (std::f32::consts::TAU * 1567.98 * t2).sin());
        }
        pcm.push((s.clamp(-1.0, 1.0) * 24_000.0) as i16);
    }
    encode_wav(SR, &pcm)
}

/// Short soft pip for timer ticks.
fn build_tick_wav() -> Vec<u8> {
    const SR: u32 = 22_050;
    const LEN: usize = (SR as usize * 6) / 100; // 0.06 s
    let mut pcm = Vec::with_capacity(LEN);
    for i in 0..LEN {
        let t = i as f32 / SR as f32;
        let env = (t / 0.004).min(1.0) * (-t * 45.0).exp();
        let s = env * 0.4 * (std::f32::consts::TAU * 880.0 * t).sin();
        pcm.push((s.clamp(-1.0, 1.0) * 24_000.0) as i16);
    }
    encode_wav(SR, &pcm)
}

fn encode_wav(sr: u32, pcm: &[i16]) -> Vec<u8> {
    let data_bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in pcm {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}
