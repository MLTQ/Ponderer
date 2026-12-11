//! Local non-blocking Push-to-Talk voice input (`pw-record` / `arecord` -> local `whisper` CPU).
//!
//! Keeps GPU VRAM completely untouched (runs Whisper on CPU using your cached `base.pt`)
//! and never blocks the egui render thread.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use flume::{Receiver, Sender};

#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Transcribed { text: String, elapsed_ms: u64 },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Idle,
    Recording,
    Transcribing,
}

pub struct VoiceInputController {
    state: VoiceState,
    auto_send: bool,
    recorder: Option<Child>,
    recording_path: Option<PathBuf>,
    started_at: Option<Instant>,
    event_tx: Sender<VoiceEvent>,
    event_rx: Receiver<VoiceEvent>,
    last_error: Option<String>,
}

impl Default for VoiceInputController {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceInputController {
    pub fn new() -> Self {
        let (event_tx, event_rx) = flume::unbounded();
        Self {
            state: VoiceState::Idle,
            auto_send: true,
            recorder: None,
            recording_path: None,
            started_at: None,
            event_tx,
            event_rx,
            last_error: None,
        }
    }

    pub fn state(&self) -> VoiceState {
        self.state
    }

    pub fn auto_send(&self) -> bool {
        self.auto_send
    }

    pub fn set_auto_send(&mut self, value: bool) {
        self.auto_send = value;
    }

    pub fn recording_secs(&self) -> f32 {
        self.started_at
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(0.0)
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn toggle(&mut self) {
        match self.state {
            VoiceState::Idle => self.start_recording(),
            VoiceState::Recording => self.stop_and_transcribe(),
            VoiceState::Transcribing => {}
        }
    }

    pub fn poll(&mut self) -> Option<VoiceEvent> {
        let evt = self.event_rx.try_recv().ok()?;
        match &evt {
            VoiceEvent::Transcribed { .. } => {
                self.state = VoiceState::Idle;
                self.last_error = None;
            }
            VoiceEvent::Error(msg) => {
                self.state = VoiceState::Idle;
                self.last_error = Some(msg.clone());
            }
        }
        Some(evt)
    }

    fn start_recording(&mut self) {
        self.last_error = None;
        let wav_path = std::env::temp_dir().join(format!(
            "ponderer_voice_{}.wav",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));

        let child = spawn_recorder(&wav_path);
        match child {
            Ok(proc) => {
                self.recorder = Some(proc);
                self.recording_path = Some(wav_path);
                self.started_at = Some(Instant::now());
                self.state = VoiceState::Recording;
            }
            Err(err) => {
                self.last_error = Some(err);
                self.state = VoiceState::Idle;
            }
        }
    }

    fn stop_and_transcribe(&mut self) {
        if let Some(mut child) = self.recorder.take() {
            // Send SIGINT so pw-record / arecord flushes the WAV header cleanly before exit.
            #[cfg(unix)]
            {
                let pid = child.id().to_string();
                let _ = Command::new("kill").args(["-INT", &pid]).status();
            }
            let deadline = Instant::now() + std::time::Duration::from_millis(800);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        self.started_at = None;

        let Some(wav_path) = self.recording_path.take() else {
            self.state = VoiceState::Idle;
            return;
        };

        self.state = VoiceState::Transcribing;
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let result = transcribe_wav_file(&wav_path);
            let _ = std::fs::remove_file(&wav_path);
            match result {
                Ok(text) => {
                    let _ = tx.send(VoiceEvent::Transcribed {
                        text,
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                    });
                }
                Err(err) => {
                    let _ = tx.send(VoiceEvent::Error(err));
                }
            }
        });
    }
}

impl Drop for VoiceInputController {
    fn drop(&mut self) {
        if let Some(mut child) = self.recorder.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(path) = self.recording_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn spawn_recorder(wav_path: &PathBuf) -> Result<Child, String> {
    if let Ok(child) = Command::new("pw-record")
        .args([
            "--format=s16",
            "--rate=16000",
            "--channels=1",
            wav_path.to_string_lossy().as_ref(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        return Ok(child);
    }

    Command::new("arecord")
        .args([
            "-f",
            "S16_LE",
            "-r",
            "16000",
            "-c",
            "1",
            "-t",
            "wav",
            wav_path.to_string_lossy().as_ref(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("No local recorder found (tried pw-record and arecord): {e}"))
}

fn resolve_whisper_bin() -> PathBuf {
    if let Ok(custom) = std::env::var("PONDERER_WHISPER_BIN") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let local = home.join(".local/bin/whisper");
        if local.is_file() {
            return local;
        }
    }
    PathBuf::from("whisper")
}

fn transcribe_wav_file(wav_path: &PathBuf) -> Result<String, String> {
    let meta = std::fs::metadata(wav_path)
        .map_err(|e| format!("Recorded audio file unavailable: {e}"))?;
    if meta.len() < 512 {
        return Err("Recording was too short or silent.".to_string());
    }

    let out_dir = std::env::temp_dir().join(format!(
        "ponderer_stt_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("Failed to create STT output directory: {e}"))?;

    let whisper_bin = resolve_whisper_bin();
    let model = std::env::var("PONDERER_WHISPER_MODEL").unwrap_or_else(|_| "base".to_string());
    let output = Command::new(&whisper_bin)
        .args([
            wav_path.to_string_lossy().as_ref(),
            "--model",
            model.as_str(),
            "--device",
            "cpu",
            "--fp16",
            "False",
            "--output_format",
            "txt",
            "--output_dir",
            out_dir.to_string_lossy().as_ref(),
            "--verbose",
            "False",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "Failed to launch local whisper ({}): {e}",
                whisper_bin.display()
            )
        })?;

    let stem = wav_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let txt_path = out_dir.join(format!("{stem}.txt"));
    let text_res = if output.status.success() && txt_path.is_file() {
        std::fs::read_to_string(&txt_path)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .map_err(|e| format!("Failed to read transcript: {e}"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "Whisper STT failed (exit {:?}): {}",
            output.status.code(),
            stderr.chars().take(240).collect::<String>()
        ))
    };

    let _ = std::fs::remove_dir_all(&out_dir);
    let text = text_res?;
    if text.is_empty() {
        return Err("No speech detected.".to_string());
    }
    Ok(text)
}
