# voice_input.rs

## Purpose
Provides non-blocking local push-to-talk voice input for Ponderer's chat composer using `pw-record` (PipeWire) or `arecord` (ALSA) paired with local `whisper` on CPU (zero GPU VRAM impact).

## Relationships
- Hosted by `src/ui/app.rs` (`AgentApp::voice_input`) and triggered from the composer bar in `src/ui/workbench.rs`.
- Completes the full-duplex voice loop alongside `Avatar-Orb`'s ReverbTTS voice synthesis.
