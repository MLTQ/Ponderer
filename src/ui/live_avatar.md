# live_avatar.rs

## Purpose
Non-blocking egui viewport that renders the live `avatar-orb` diffusion stream at the top of the right-hand instrument rail whenever the `avatar-orb` plugin is enabled.

## Architecture
- `avatar_base_url_from_config`: Reads `plugin_settings["avatar-orb"]` (`enabled`, `stream_bind`) and normalizes wildcard binds (`0.0.0.0`, `[::]`) to `127.0.0.1` for local polling.
- `poll_avatar_stream`: Runs on the UI tokio runtime, watching the configured URL via `tokio::sync::watch`. When disabled (`None`), it sleeps with zero CPU/network usage. When enabled, it polls `/state` and decodes updated `/frame.jpg` frames into `egui::ColorImage` off the UI thread.
- `LiveAvatarView::sync_and_render`: Drains decoded frames into an `egui::TextureHandle` without blocking `eframe::App::update`, renders the rounded viewport with an audio-reactive speaking glow border, and stays completely hidden when `avatar-orb` is disabled.

## Relationships
- Hosted by `src/ui/app.rs` (`AgentApp::live_avatar`) and rendered at the top of `instrument_rail` in `src/ui/workbench.rs`.
- Consumes HTTP endpoints served by `plugins/avatar-orb/avatar_orb/stream_server.py`.
