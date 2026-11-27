use std::time::Duration;

use eframe::egui;
use flume::{Receiver, Sender};
use serde::Deserialize;
use tokio::sync::watch;

use crate::config::AgentConfig;

const DEFAULT_STREAM_BIND: &str = "127.0.0.1:8791";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AvatarFormMeta {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub mood: String,
    #[serde(default)]
    pub motion: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AvatarRemoteState {
    #[serde(default)]
    pub form: AvatarFormMeta,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub frame_id: u64,
    #[serde(default)]
    pub speaking: bool,
    #[serde(default)]
    pub audio_level: f32,
    #[serde(default)]
    pub diffusion_fps: f32,
    #[serde(default)]
    pub last_error: Option<String>,
}

enum AvatarUpdate {
    Frame {
        state: AvatarRemoteState,
        image: Option<egui::ColorImage>,
    },
    Offline(String),
}

pub struct LiveAvatarView {
    target_url_tx: watch::Sender<Option<String>>,
    last_target_url: Option<String>,
    update_rx: Receiver<AvatarUpdate>,
    texture: Option<egui::TextureHandle>,
    remote_state: Option<AvatarRemoteState>,
    online: bool,
    status_note: Option<String>,
}

impl LiveAvatarView {
    pub fn new(runtime: &tokio::runtime::Runtime, enabled_polling: bool) -> Self {
        let (target_url_tx, target_url_rx) = watch::channel::<Option<String>>(None);
        let (update_tx, update_rx) = flume::bounded::<AvatarUpdate>(2);

        if enabled_polling {
            runtime.spawn(poll_avatar_stream(target_url_rx, update_tx));
        }

        Self {
            target_url_tx,
            last_target_url: None,
            update_rx,
            texture: None,
            remote_state: None,
            online: false,
            status_note: None,
        }
    }

    /// Synchronize configured plugin target URL and drain any decoded frames without blocking UI.
    pub fn sync_and_render(&mut self, ui: &mut egui::Ui, config: &AgentConfig) -> bool {
        let desired_url = avatar_base_url_from_config(config);
        if desired_url != self.last_target_url {
            self.last_target_url = desired_url.clone();
            let _ = self.target_url_tx.send(desired_url.clone());
            if desired_url.is_none() {
                self.online = false;
                self.remote_state = None;
                self.status_note = None;
            }
        }

        let Some(base_url) = desired_url else {
            return false;
        };

        while let Ok(update) = self.update_rx.try_recv() {
            match update {
                AvatarUpdate::Frame { state, image } => {
                    self.online = true;
                    self.status_note = state.last_error.clone();
                    self.remote_state = Some(state);
                    if let Some(color_image) = image {
                        match &mut self.texture {
                            Some(tex) => {
                                tex.set(color_image, egui::TextureOptions::LINEAR);
                            }
                            None => {
                                self.texture = Some(ui.ctx().load_texture(
                                    "live_avatar_orb",
                                    color_image,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                }
                AvatarUpdate::Offline(note) => {
                    self.online = false;
                    self.status_note = Some(note);
                }
            }
        }

        // Request smooth animation repaints while enabled & live (or gentle retry while warming up).
        ui.ctx().request_repaint_after(if self.online {
            Duration::from_millis(55)
        } else {
            Duration::from_millis(500)
        });

        self.render_card(ui, &base_url);
        true
    }

    fn render_card(&self, ui: &mut egui::Ui, base_url: &str) {
        let speaking = self.remote_state.as_ref().is_some_and(|s| s.speaking);
        let audio_level = self
            .remote_state
            .as_ref()
            .map(|s| s.audio_level.clamp(0.0, 1.0))
            .unwrap_or(0.0);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("AVATAR")
                    .size(11.0)
                    .strong()
                    .color(ui.visuals().weak_text_color()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(st) = &self.remote_state {
                    let badge = if speaking {
                        "speaking"
                    } else if !st.form.motion.is_empty() {
                        st.form.motion.as_str()
                    } else {
                        "live"
                    };
                    let color = if speaking {
                        egui::Color32::from_rgb(110, 232, 255)
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.label(egui::RichText::new(badge).size(11.0).color(color));
                } else {
                    ui.small("warming up…");
                }
            });
        });

        let side = ui.available_width().clamp(140.0, 256.0);
        let border_color = if speaking {
            let glow = (110.0 + 145.0 * audio_level) as u8;
            egui::Color32::from_rgb(90, glow, 255)
        } else if self.online {
            ui.visuals().widgets.noninteractive.bg_stroke.color
        } else {
            ui.visuals().weak_text_color()
        };
        let stroke_width = if speaking { 1.5 + 2.0 * audio_level } else { 1.0 };

        ui.vertical_centered(|ui| {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(10, 12, 18))
                .rounding(egui::Rounding::same(12.0))
                .stroke(egui::Stroke::new(stroke_width, border_color))
                .inner_margin(egui::Margin::same(2.0))
                .show(ui, |ui| {
                    if let Some(tex) = &self.texture {
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(egui::vec2(side, side))
                                .rounding(egui::Rounding::same(10.0)),
                        );
                    } else {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(side, side * 0.62),
                            egui::Sense::hover(),
                        );
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Connecting to Avatar-Orb…",
                            egui::FontId::proportional(12.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                });
        });

        if let Some(st) = &self.remote_state {
            if !st.form.description.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&st.form.description)
                            .size(11.5)
                            .color(ui.visuals().text_color()),
                    )
                    .wrap(),
                );
            }
            let mut meta = Vec::new();
            if !st.form.mood.is_empty() {
                meta.push(st.form.mood.clone());
            }
            if !st.backend.is_empty() {
                meta.push(st.backend.clone());
            }
            if st.diffusion_fps > 0.1 {
                meta.push(format!("{:.1} fps", st.diffusion_fps));
            }
            if !meta.is_empty() {
                ui.small(meta.join(" · "));
            }
        } else if let Some(note) = &self.status_note {
            ui.small(format!("{note} ({base_url})"));
        }
    }
}

pub fn avatar_base_url_from_config(config: &AgentConfig) -> Option<String> {
    let settings = config.plugin_settings.get("avatar-orb")?.as_object()?;
    let enabled = settings
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let bind = settings
        .get("stream_bind")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_STREAM_BIND);
    Some(normalize_bind_to_base_url(bind))
}

fn normalize_bind_to_base_url(bind: &str) -> String {
    let trimmed = bind.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    let (host, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) => (h.trim_matches(|c| c == '[' || c == ']'), p),
        None => (trimmed, "8791"),
    };
    let local_host = match host {
        "" | "0.0.0.0" | "::" => "127.0.0.1",
        other => other,
    };
    format!("http://{local_host}:{port}")
}

async fn poll_avatar_stream(
    mut target_rx: watch::Receiver<Option<String>>,
    update_tx: Sender<AvatarUpdate>,
) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
    {
        Ok(c) => c,
        Err(_) => return,
    };

    let mut last_frame_id: u64 = 0;

    loop {
        let base_url = target_rx.borrow().clone();
        let Some(base_url) = base_url else {
            last_frame_id = 0;
            if target_rx.changed().await.is_err() {
                return;
            }
            continue;
        };

        let state_url = format!("{base_url}/state");
        match client.get(&state_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(state) = resp.json::<AvatarRemoteState>().await {
                    let mut decoded_image = None;
                    if state.frame_id != last_frame_id {
                        let frame_url = format!("{base_url}/frame.jpg");
                        if let Ok(frame_resp) = client.get(&frame_url).send().await {
                            if frame_resp.status().is_success() {
                                if let Ok(bytes) = frame_resp.bytes().await {
                                    if let Some(color_img) = decode_jpeg_to_color_image(&bytes) {
                                        last_frame_id = state.frame_id;
                                        decoded_image = Some(color_img);
                                    }
                                }
                            }
                        }
                    }
                    let _ = update_tx.try_send(AvatarUpdate::Frame {
                        state,
                        image: decoded_image,
                    });
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(55)) => {}
                    changed = target_rx.changed() => {
                        if changed.is_err() { return; }
                        last_frame_id = 0;
                    }
                }
            }
            _ => {
                let _ = update_tx.try_send(AvatarUpdate::Offline(
                    "Waiting for Avatar-Orb stream".to_string(),
                ));
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(750)) => {}
                    changed = target_rx.changed() => {
                        if changed.is_err() { return; }
                        last_frame_id = 0;
                    }
                }
            }
        }
    }
}

fn decode_jpeg_to_color_image(bytes: &[u8]) -> Option<egui::ColorImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(
        size,
        img.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_wildcard_stream_bind_to_loopback() {
        assert_eq!(
            normalize_bind_to_base_url("0.0.0.0:8791"),
            "http://127.0.0.1:8791"
        );
        assert_eq!(
            normalize_bind_to_base_url("[::]:9000"),
            "http://127.0.0.1:9000"
        );
        assert_eq!(
            normalize_bind_to_base_url("192.168.1.42:8791"),
            "http://192.168.1.42:8791"
        );
        assert_eq!(
            normalize_bind_to_base_url("http://100.64.0.5:8791/"),
            "http://100.64.0.5:8791"
        );
    }

    #[test]
    fn disabled_or_missing_avatar_orb_returns_none() {
        let mut cfg = AgentConfig::default();
        assert_eq!(avatar_base_url_from_config(&cfg), None);

        cfg.plugin_settings.insert(
            "avatar-orb".to_string(),
            serde_json::json!({"enabled": false, "stream_bind": "127.0.0.1:8791"}),
        );
        assert_eq!(avatar_base_url_from_config(&cfg), None);

        cfg.plugin_settings.insert(
            "avatar-orb".to_string(),
            serde_json::json!({"enabled": true, "stream_bind": "0.0.0.0:8791"}),
        );
        assert_eq!(
            avatar_base_url_from_config(&cfg).as_deref(),
            Some("http://127.0.0.1:8791")
        );
    }

    #[test]
    fn bundled_avatar_orb_package_passes_strict_v1_catalog_discovery() {
        let plugins_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let catalog =
            ponderer_backend::runtime_process_plugin::RuntimeProcessPluginCatalog::discover_from_dir(
                plugins_dir,
            )
            .expect("catalog discovery should succeed");
        let bundle = catalog
            .get("avatar-orb")
            .expect("avatar-orb bundle must load cleanly without manifest/schema diagnostics");
        let manifest = bundle.manifest();
        assert_eq!(manifest.id, "avatar-orb");
        assert_eq!(
            manifest
                .settings_tab
                .as_ref()
                .map(|tab| tab.title.as_str()),
            Some("Avatar")
        );
        assert!(manifest.settings_schema.is_some());
        assert_eq!(manifest.provided_tools.len(), 3);
    }
}
