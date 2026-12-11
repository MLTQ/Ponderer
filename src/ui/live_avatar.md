# live_avatar.rs

## Purpose
Non-blocking egui viewport that renders the live `avatar-orb` diffusion stream at the top of the right-hand instrument rail whenever the `avatar-orb` plugin is enabled.

## Architecture
- `avatar_base_url_from_config`: Honors `PONDERER_AVATAR_URL` (for remote Linux-to-MacBook streaming over LAN/Tailscale), falling back to `plugin_settings["avatar-orb"]` (`enabled`, `stream_bind`) with wildcard binds normalized to `127.0.0.1`.
- `poll_avatar_stream`: Runs on the UI tokio runtime, watching the configured target via `tokio::sync::watch`. When disabled (`None`), it sleeps with zero CPU/network usage. When enabled, it polls `/state` and decodes updated `/frame.jpg` (or `/frame.png?transparent=1` while popped out) into `egui::ColorImage` off the UI thread.
- `LiveAvatarView::sync_and_render`: Drains decoded frames into an `egui::TextureHandle` without blocking `eframe::App::update`, renders the elevated rounded viewport with an audio-reactive speaking glow border, and supports toggling a frameless, always-on-top transparent corner pop-out window (`show_viewport_immediate`).

## Relationships
- Hosted by `src/ui/app.rs` (`AgentApp::live_avatar`) and rendered at the top of `instrument_rail` in `src/ui/workbench.rs`.
- Consumes HTTP endpoints served by `plugins/avatar-orb/avatar_orb/stream_server.py`.
