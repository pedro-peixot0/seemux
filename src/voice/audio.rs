//! Low-latency Linux microphone capture streaming raw 16 kHz mono s16le PCM.
//!
//! Uses standard desktop audio CLI tools in priority order (`pw-record` for PipeWire,
//! `parecord` for PulseAudio / pipewire-pulse, `arecord` for ALSA) so `seemux` needs
//! zero extra C audio build dependencies while automatically respecting the user's
//! desktop default microphone and PipeWire routing.

use std::env;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Target audio format required by `gemini-transcribe-live-1`.
pub const SAMPLE_RATE_HZ: u32 = 16_000;
/// 100 ms of 16 kHz mono s16le PCM = 1,600 samples * 2 bytes = 3,200 bytes.
pub const CHUNK_BYTES: usize = 3_200;
/// Maximum queued chunks (~10 seconds) so capture never grows memory unboundedly.
const MAX_QUEUED_CHUNKS: usize = 100;

/// Supported Linux command-line audio capture backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioBackend {
    PipeWire,
    PulseAudio,
    Alsa,
}

impl AudioBackend {
    pub fn binary_name(self) -> &'static str {
        match self {
            Self::PipeWire => "pw-record",
            Self::PulseAudio => "parecord",
            Self::Alsa => "arecord",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::PipeWire => "PipeWire (pw-record)",
            Self::PulseAudio => "PulseAudio (parecord)",
            Self::Alsa => "ALSA (arecord)",
        }
    }

    /// Build command arguments to stream 16 kHz mono s16le raw PCM to stdout.
    pub fn build_args(self, device: Option<&str>) -> Vec<String> {
        let dev = device.map(str::trim).filter(|d| !d.is_empty());
        match self {
            Self::PipeWire => {
                let mut args = vec![
                    "--raw".to_string(),
                    "--rate".to_string(),
                    SAMPLE_RATE_HZ.to_string(),
                    "--channels".to_string(),
                    "1".to_string(),
                    "--format".to_string(),
                    "s16".to_string(),
                ];
                if let Some(target) = dev {
                    args.push("--target".to_string());
                    args.push(target.to_string());
                }
                args.push("-".to_string());
                args
            }
            Self::PulseAudio => {
                let mut args = vec![
                    "--raw".to_string(),
                    "--format=s16le".to_string(),
                    format!("--rate={SAMPLE_RATE_HZ}"),
                    "--channels=1".to_string(),
                ];
                if let Some(source) = dev {
                    args.push(format!("--device={source}"));
                }
                args
            }
            Self::Alsa => {
                let mut args = vec![
                    "-q".to_string(),
                    "-t".to_string(),
                    "raw".to_string(),
                    "-f".to_string(),
                    "S16_LE".to_string(),
                    "-r".to_string(),
                    SAMPLE_RATE_HZ.to_string(),
                    "-c".to_string(),
                    "1".to_string(),
                    "--buffer-time=100000".to_string(),
                ];
                if let Some(pcm_dev) = dev {
                    args.push("-D".to_string());
                    args.push(pcm_dev.to_string());
                }
                args.push("-".to_string());
                args
            }
        }
    }
}

/// Detect the best available Linux audio capture backend on `$PATH`.
pub fn detect_backend() -> Option<(AudioBackend, PathBuf)> {
    for backend in [AudioBackend::PipeWire, AudioBackend::PulseAudio, AudioBackend::Alsa] {
        if let Some(path) = find_on_path(backend.binary_name()) {
            return Some((backend, path));
        }
    }
    None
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

/// Active microphone capture handle streaming PCM chunks to a channel.
pub struct AudioCapture {
    backend: AudioBackend,
    child: Child,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// Start capturing 16 kHz mono s16le PCM immediately.
    pub fn start(device: Option<&str>) -> Result<Self, String> {
        let (backend, bin_path) = detect_backend().ok_or_else(|| {
            "No audio capture tool found on PATH. Install PipeWire (`pw-record`), PulseAudio (`parecord`), or ALSA (`arecord`).".to_string()
        })?;

        let args = backend.build_args(device);
        let mut child = Command::new(&bin_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to start {}: {e}", backend.binary_name()))?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("{} did not expose stdout", backend.binary_name()))?;

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_CHUNKS);

        let reader = thread::Builder::new()
            .name("seemux-voice-mic".to_string())
            .spawn(move || {
                let mut buf = [0u8; CHUNK_BYTES];
                let mut pending = Vec::with_capacity(CHUNK_BYTES);

                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => {
                            if !pending.is_empty() {
                                let _ = tx.try_send(std::mem::take(&mut pending));
                            }
                            break;
                        }
                        Ok(n) => {
                            pending.extend_from_slice(&buf[..n]);
                            while pending.len() >= CHUNK_BYTES {
                                let rest = pending.split_off(CHUNK_BYTES);
                                let chunk = std::mem::replace(&mut pending, rest);
                                if tx.try_send(chunk).is_err() {
                                    // Receiver closed or temporarily saturated; keep reading so child doesn't block
                                    break;
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn audio reader thread: {e}"))?;

        Ok(Self {
            backend,
            child,
            rx,
            reader: Some(reader),
        })
    }

    pub fn backend(&self) -> AudioBackend {
        self.backend
    }

    pub fn receiver(&self) -> &Receiver<Vec<u8>> {
        &self.rx
    }

    /// Gracefully stop recording (`SIGTERM`) and drain any remaining buffered tail
    /// audio (up to ~250 ms) so the final syllable isn't clipped before `activityEnd`.
    pub fn stop_and_drain(&mut self) -> Vec<Vec<u8>> {
        let pid = self.child.id() as libc::pid_t;
        if pid > 0 {
            // SAFETY: `pid` is a valid child process we spawned and have not yet reaped.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }

        let mut tail = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(30)) {
                Ok(chunk) => tail.push(chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        // Drain anything already sitting in the channel
        while let Ok(chunk) = self.rx.try_recv() {
            tail.push(chunk);
        }

        self.cleanup_child();
        tail
    }

    /// Immediately terminate the recorder without draining (for Cancel/Drop).
    pub fn abort(&mut self) {
        self.cleanup_child();
    }

    fn cleanup_child(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.cleanup_child();
    }
}

/// Compute a normalized `[0.0, 1.0]` audio level meter value from raw s16le PCM bytes.
///
/// Uses a gentle perceptual curve (`sqrt` on amplified RMS) so normal speech
/// fills ~30%–85% of the UI meter while background silence stays near 0.
pub fn compute_pcm_level(pcm_s16le: &[u8]) -> f32 {
    let (pairs, _) = pcm_s16le.as_chunks::<2>();
    if pairs.is_empty() {
        return 0.0;
    }

    let mut sum_sq: f64 = 0.0;
    for pair in pairs {
        let sample = i16::from_le_bytes(*pair) as f64 / 32768.0;
        sum_sq += sample * sample;
    }

    let rms = (sum_sq / pairs.len() as f64).sqrt();
    // Map typical mic RMS (~0.01–0.25) to a readable [0.0, 1.0] meter
    ((rms * 4.5).sqrt() as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_args_include_expected_16khz_mono_s16_flags() {
        let pw = AudioBackend::PipeWire.build_args(None);
        assert_eq!(
            pw,
            vec!["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "-"]
        );

        let pw_dev = AudioBackend::PipeWire.build_args(Some("alsa_input.usb"));
        assert!(pw_dev.windows(2).any(|w| w == ["--target", "alsa_input.usb"]));
        assert_eq!(pw_dev.last().map(String::as_str), Some("-"));

        let pa = AudioBackend::PulseAudio.build_args(Some("mic1"));
        assert!(pa.contains(&"--raw".to_string()));
        assert!(pa.contains(&"--format=s16le".to_string()));
        assert!(pa.contains(&"--rate=16000".to_string()));
        assert!(pa.contains(&"--device=mic1".to_string()));

        let alsa = AudioBackend::Alsa.build_args(Some("hw:1,0"));
        assert!(alsa.windows(2).any(|w| w == ["-f", "S16_LE"]));
        assert!(alsa.windows(2).any(|w| w == ["-r", "16000"]));
        assert!(alsa.windows(2).any(|w| w == ["-D", "hw:1,0"]));
    }

    #[test]
    fn compute_pcm_level_handles_silence_and_speech() {
        assert_eq!(compute_pcm_level(&[]), 0.0);
        assert_eq!(compute_pcm_level(&[0u8; 64]), 0.0);

        let mut speech = Vec::new();
        for _ in 0..100 {
            speech.extend_from_slice(&4000i16.to_le_bytes());
        }
        let level = compute_pcm_level(&speech);
        assert!(level > 0.3 && level < 1.0, "unexpected speech level: {level}");

        let mut loud = Vec::new();
        for _ in 0..100 {
            loud.extend_from_slice(&i16::MAX.to_le_bytes());
        }
        assert_eq!(compute_pcm_level(&loud), 1.0);
    }
}
