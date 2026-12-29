//! Low-latency Linux microphone capture streaming raw 16 kHz mono s16le PCM.
//!
//! Uses standard desktop audio CLI tools in priority order (`pw-record` for PipeWire,
//! `parecord` for PulseAudio / pipewire-pulse, `arecord` for ALSA) so `seemux` needs
//! zero extra C audio build dependencies while automatically respecting the user's
//! desktop default microphone and PipeWire routing.

use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Target audio format required by `gemini-transcribe-live-1`.
pub const SAMPLE_RATE_HZ: u32 = 16_000;
/// 100 ms of 16 kHz mono s16le PCM = 1,600 samples * 2 bytes = 3,200 bytes.
pub const CHUNK_BYTES: usize = 3_200;
/// Maximum queued chunks (~10 seconds) so capture never grows memory unboundedly.
const MAX_QUEUED_CHUNKS: usize = 100;
/// Maximum bytes of child stderr retained for error reporting.
const MAX_STDERR_BYTES: usize = 2_048;
/// Brief startup probe window to catch immediate backend crashes (e.g. bad flag or stopped daemon)
/// and transparently fall back to the next available audio backend.
const STARTUP_HEALTH_CHECK: Duration = Duration::from_millis(120);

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
    ///
    /// For PipeWire (`pw-record`), PipeWire 1.2+ requires `--raw` to avoid wrapping
    /// stdout (`-`) in an `.au` container, whereas PipeWire 1.0.x (Ubuntu 24.04 /
    /// Linux Mint 22) rejects `--raw` and streams raw PCM to `-` by default.
    pub fn build_args_for(self, device: Option<&str>, pw_supports_raw: bool) -> Vec<String> {
        let dev = device.map(str::trim).filter(|d| !d.is_empty());
        match self {
            Self::PipeWire => {
                let mut args = Vec::new();
                if pw_supports_raw {
                    args.push("--raw".to_string());
                }
                args.extend([
                    "--rate".to_string(),
                    SAMPLE_RATE_HZ.to_string(),
                    "--channels".to_string(),
                    "1".to_string(),
                    "--format".to_string(),
                    "s16".to_string(),
                ]);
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
                    "--latency-msec=40".to_string(),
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

    /// Convenience wrapper assuming modern `pw-record --raw` support.
    #[cfg(test)]
    pub fn build_args(self, device: Option<&str>) -> Vec<String> {
        self.build_args_for(device, true)
    }
}

/// Remove AppImage-injected library loader overrides before invoking host audio CLI tools
/// so system binaries like `/usr/bin/pw-record` link against the host's libraries cleanly.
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

/// Detect whether `pw-record` accepts `--raw` (PipeWire 1.2+) or not (PipeWire 1.0.x).
fn pw_record_supports_raw(bin_path: &Path) -> bool {
    let mut cmd = Command::new(bin_path);
    cmd.arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    sanitize_host_command(&mut cmd);

    let Ok(output) = cmd.output() else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    stdout.contains("--raw") || stderr.contains("--raw")
}

/// Detect the best available Linux audio capture backend on `$PATH`.
pub fn detect_backend() -> Option<(AudioBackend, PathBuf)> {
    detect_available_backends().into_iter().next()
}

/// Return all available Linux audio capture backends found on `$PATH` in priority order.
pub fn detect_available_backends() -> Vec<(AudioBackend, PathBuf)> {
    let mut found = Vec::new();
    for backend in [AudioBackend::PipeWire, AudioBackend::PulseAudio, AudioBackend::Alsa] {
        if let Some(path) = find_on_path(backend.binary_name()) {
            found.push((backend, path));
        }
    }
    found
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
    stderr_reader: Option<JoinHandle<()>>,
    stderr_buf: Arc<Mutex<String>>,
}

impl AudioCapture {
    /// Start capturing 16 kHz mono s16le PCM immediately, automatically falling back
    /// across available backends (`pw-record` → `parecord` → `arecord`) if a backend
    /// fails to launch or exits immediately on startup.
    pub fn start(device: Option<&str>) -> Result<Self, String> {
        let candidates = detect_available_backends();
        if candidates.is_empty() {
            return Err(
                "No audio capture tool found on PATH. Install PipeWire (`pw-record`), PulseAudio (`parecord`), or ALSA (`arecord`).".to_string()
            );
        }

        let mut failures: Vec<String> = Vec::new();
        for (backend, bin_path) in candidates {
            match Self::start_backend(backend, &bin_path, device) {
                Ok(capture) => return Ok(capture),
                Err(err) => {
                    eprintln!("seemux: voice audio backend {} failed: {err}", backend.binary_name());
                    failures.push(err);
                }
            }
        }

        Err(format!("Microphone capture failed: {}", failures.join(" | ")))
    }

    fn start_backend(
        backend: AudioBackend,
        bin_path: &Path,
        device: Option<&str>,
    ) -> Result<Self, String> {
        let pw_raw = if backend == AudioBackend::PipeWire {
            pw_record_supports_raw(bin_path)
        } else {
            false
        };
        let args = backend.build_args_for(device, pw_raw);

        let mut cmd = Command::new(bin_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sanitize_host_command(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start {}: {e}", backend.binary_name()))?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("{} did not expose stdout", backend.binary_name()))?;
        let stderr = child.stderr.take();

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_reader = stderr.and_then(|mut err_pipe| {
            let buf_arc = stderr_buf.clone();
            thread::Builder::new()
                .name("seemux-voice-mic-err".to_string())
                .spawn(move || {
                    let mut chunk = [0u8; 512];
                    while let Ok(n) = err_pipe.read(&mut chunk) {
                        if n == 0 {
                            break;
                        }
                        if let Ok(mut locked) = buf_arc.lock()
                            && locked.len() < MAX_STDERR_BYTES
                        {
                            let text = String::from_utf8_lossy(&chunk[..n]);
                            let remain = MAX_STDERR_BYTES - locked.len();
                            locked.push_str(&text.chars().take(remain).collect::<String>());
                        }
                    }
                })
                .ok()
        });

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

        let mut capture = Self {
            backend,
            child,
            rx,
            reader: Some(reader),
            stderr_reader,
            stderr_buf,
        };

        // Brief startup health check: if the recorder exits immediately (e.g. bad option,
        // no PipeWire daemon, invalid device), report the exact stderr and allow fallback.
        let deadline = Instant::now() + STARTUP_HEALTH_CHECK;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = capture.child.try_wait() {
                let err = capture.describe_exit_error();
                capture.cleanup_child();
                return Err(err);
            }
            thread::sleep(Duration::from_millis(15));
        }

        Ok(capture)
    }

    pub fn backend(&self) -> AudioBackend {
        self.backend
    }

    pub fn receiver(&self) -> &Receiver<Vec<u8>> {
        &self.rx
    }

    /// Build a human-readable error message when the audio capture subprocess exits unexpectedly.
    pub fn describe_exit_error(&mut self) -> String {
        let status_desc = match self.child.try_wait() {
            Ok(Some(status)) => format!(" ({status})"),
            _ => String::new(),
        };
        // Give stderr reader a tiny slice to flush any trailing error line.
        thread::sleep(Duration::from_millis(20));
        let stderr_text = self
            .stderr_buf
            .lock()
            .ok()
            .map(|s| s.trim().replace('\n', " "))
            .unwrap_or_default();

        if stderr_text.is_empty() {
            format!(
                "{} stopped unexpectedly{status_desc}. Check your microphone / audio service.",
                self.backend.display_name()
            )
        } else {
            format!(
                "{} failed{status_desc}: {stderr_text}",
                self.backend.display_name()
            )
        }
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
        if let Some(handle) = self.stderr_reader.take() {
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
        let pw = AudioBackend::PipeWire.build_args_for(None, true);
        assert_eq!(
            pw,
            vec!["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "-"]
        );

        let pw_legacy = AudioBackend::PipeWire.build_args_for(None, false);
        assert_eq!(
            pw_legacy,
            vec!["--rate", "16000", "--channels", "1", "--format", "s16", "-"]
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
