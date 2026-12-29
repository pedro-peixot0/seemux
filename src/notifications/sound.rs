//! Pure-Rust synthesized notification sounds and non-blocking Linux playback.
//!
//! Generates crisp, pleasant PCM `.wav` chimes in memory (zero external audio files
//! and zero extra C library dependencies) and plays them asynchronously via standard
//! desktop CLI players (`pw-play`, `paplay`, `aplay`).

use std::env;
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const SAMPLE_RATE: u32 = 24_000;
const DEBOUNCE_MS: u64 = 350;

static LAST_PLAYED_MS: AtomicU64 = AtomicU64::new(0);

/// A selectable built-in notification sound preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundPreset {
    pub id: &'static str,
    pub label: &'static str,
}

/// Ordered list of built-in notification sounds exposed in Settings → General.
pub const SOUND_PRESETS: &[SoundPreset] = &[
    SoundPreset {
        id: "chime",
        label: "Soft Chime",
    },
    SoundPreset {
        id: "ping",
        label: "Glass Ping",
    },
    SoundPreset {
        id: "pop",
        label: "Subtle Pop",
    },
    SoundPreset {
        id: "bell",
        label: "Terminal Bell",
    },
    SoundPreset {
        id: "double",
        label: "Double Ding",
    },
];

/// Find the preset index for `id`, defaulting to `0` (`"chime"`) if unknown.
pub fn preset_index(id: &str) -> usize {
    SOUND_PRESETS
        .iter()
        .position(|p| p.id == id)
        .unwrap_or(0)
}

/// Return the canonical preset ID for `id`, falling back to `"chime"`.
pub fn resolve_preset_id(id: &str) -> &'static str {
    SOUND_PRESETS[preset_index(id)].id
}

/// Play the configured notification sound asynchronously (debounced so rapid bursts
/// don't overlap cacophonously).
pub fn play_notification_sound(preset_id: &str) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = LAST_PLAYED_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < DEBOUNCE_MS {
        return;
    }
    LAST_PLAYED_MS.store(now_ms, Ordering::Relaxed);

    spawn_play(resolve_preset_id(preset_id));
}

/// Immediately preview a notification sound preset (used by the Settings preview button).
pub fn preview_sound(preset_id: &str) {
    spawn_play(resolve_preset_id(preset_id));
}

fn spawn_play(preset_id: &'static str) {
    let _ = std::thread::Builder::new()
        .name("seemux-notif-sound".to_string())
        .spawn(move || {
            let Ok(wav_path) = ensure_cached_wav(preset_id) else {
                return;
            };
            play_wav_file(&wav_path);
        });
}

fn sounds_cache_dir() -> PathBuf {
    if let Some(rt) = dirs::runtime_dir() {
        return rt.join("seemux").join("sounds");
    }
    env::temp_dir().join("seemux-sounds")
}

fn ensure_cached_wav(preset_id: &str) -> std::io::Result<PathBuf> {
    let dir = sounds_cache_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{preset_id}.wav"));
    if path.is_file() {
        return Ok(path);
    }
    let wav = synthesize_wav(preset_id);
    let tmp = dir.join(format!(".{preset_id}.{}.tmp", std::process::id()));
    fs::write(&tmp, &wav)?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

fn sanitize_host_command(cmd: &mut Command) {
    if env::var_os("APPIMAGE").is_some() {
        for var in [
            "APPIMAGE",
            "APPDIR",
            "ARGV0",
            "OWD",
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "SHARUN_DIR",
        ] {
            cmd.env_remove(var);
        }
    }
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn play_wav_file(wav_path: &Path) {
    let players: &[(&str, &[&str])] = &[
        ("pw-play", &[]),
        ("paplay", &[]),
        ("aplay", &["-q"]),
    ];

    for (bin, extra_args) in players {
        let Some(bin_path) = find_on_path(bin) else {
            continue;
        };
        let mut cmd = Command::new(&bin_path);
        cmd.args(*extra_args)
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        sanitize_host_command(&mut cmd);

        if let Ok(status) = cmd.status()
            && status.success()
        {
            return;
        }
    }
}

/// Synthesize a complete mono 16-bit 24 kHz RIFF/WAVE byte buffer for `preset_id`.
pub fn synthesize_wav(preset_id: &str) -> Vec<u8> {
    let samples = match resolve_preset_id(preset_id) {
        "ping" => synth_glass_ping(),
        "pop" => synth_subtle_pop(),
        "bell" => synth_terminal_bell(),
        "double" => synth_double_ding(),
        _ => synth_soft_chime(),
    };
    encode_wav_s16le(&samples, SAMPLE_RATE)
}

fn add_tone(
    buf: &mut [f64],
    start_sec: f64,
    dur_sec: f64,
    freq_hz: f64,
    amp: f64,
    decay_rate: f64,
    overtone_amp: f64,
) {
    let sr = f64::from(SAMPLE_RATE);
    let start_idx = (start_sec * sr) as usize;
    let count = (dur_sec * sr) as usize;
    let attack_samples = (0.008 * sr).max(1.0);

    for i in 0..count {
        let idx = start_idx + i;
        if idx >= buf.len() {
            break;
        }
        let t = i as f64 / sr;
        let attack = if (i as f64) < attack_samples {
            (i as f64 / attack_samples).sin()
        } else {
            1.0
        };
        let env = attack * (-decay_rate * t).exp();
        let fundamental = (2.0 * PI * freq_hz * t).sin();
        let overtone = (2.0 * PI * (freq_hz * 2.0) * t).sin() * overtone_amp;
        buf[idx] += (fundamental + overtone) * amp * env;
    }
}

fn synth_soft_chime() -> Vec<f64> {
    let mut buf = vec![0.0; (0.44 * f64::from(SAMPLE_RATE)) as usize];
    // C6 -> E6 warm harmonic chime
    add_tone(&mut buf, 0.0, 0.28, 1046.50, 0.28, 10.5, 0.22);
    add_tone(&mut buf, 0.11, 0.32, 1318.51, 0.26, 9.5, 0.18);
    buf
}

fn synth_glass_ping() -> Vec<f64> {
    let mut buf = vec![0.0; (0.34 * f64::from(SAMPLE_RATE)) as usize];
    // Crystalline A5 ping with shimmering 2x and 3x overtones
    add_tone(&mut buf, 0.0, 0.32, 880.0, 0.30, 12.0, 0.28);
    add_tone(&mut buf, 0.0, 0.14, 2640.0, 0.07, 26.0, 0.0);
    buf
}

fn synth_subtle_pop() -> Vec<f64> {
    let sr = f64::from(SAMPLE_RATE);
    let len = (0.15 * sr) as usize;
    let mut buf = vec![0.0; len];
    let mut phase = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let t = i as f64 / sr;
        let progress = (t / 0.12).min(1.0);
        // Gentle upward waterdrop pitch glide 420 Hz -> 820 Hz
        let freq = 420.0 + 400.0 * progress * progress;
        phase += 2.0 * PI * freq / sr;
        let attack = (t / 0.006).min(1.0);
        let env = attack * (-24.0 * t).exp();
        *sample = phase.sin() * 0.34 * env;
    }
    buf
}

fn synth_terminal_bell() -> Vec<f64> {
    let mut buf = vec![0.0; (0.46 * f64::from(SAMPLE_RATE)) as usize];
    // Soft metallic bell: G5 + 2x + slightly bright 2.76x bell partial
    add_tone(&mut buf, 0.0, 0.44, 783.99, 0.28, 7.5, 0.20);
    add_tone(&mut buf, 0.0, 0.22, 2163.8, 0.08, 16.0, 0.0);
    buf
}

fn synth_double_ding() -> Vec<f64> {
    let mut buf = vec![0.0; (0.38 * f64::from(SAMPLE_RATE)) as usize];
    // Brisk ascending fifth: G5 -> C6
    add_tone(&mut buf, 0.0, 0.17, 783.99, 0.28, 15.0, 0.16);
    add_tone(&mut buf, 0.13, 0.24, 1046.50, 0.30, 12.0, 0.20);
    buf
}

fn encode_wav_s16le(samples: &[f64], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_len);
    let byte_rate = sample_rate * 2;

    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format = 1
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());

    for &s in samples {
        let clamped = s.clamp(-0.98, 0.98);
        let pcm = (clamped * f64::from(i16::MAX)) as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_synthesize_valid_non_silent_wav() {
        for preset in SOUND_PRESETS {
            let wav = synthesize_wav(preset.id);
            assert!(wav.len() > 1000, "preset {} wav too short", preset.id);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");

            let pcm_bytes = &wav[44..];
            let peak = pcm_bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max()
                .unwrap_or(0);
            assert!(
                peak > 2000 && peak < 32000,
                "preset {} unexpected peak amplitude: {peak}",
                preset.id
            );
        }
    }

    #[test]
    fn unknown_preset_falls_back_to_chime() {
        assert_eq!(preset_index("chime"), 0);
        assert_eq!(preset_index("bell"), 3);
        assert_eq!(preset_index("unknown-sound"), 0);
        assert_eq!(resolve_preset_id("nope"), "chime");
    }
}
