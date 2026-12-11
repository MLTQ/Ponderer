//! Native egui workspaces. The instrument rail is independent of navigation and approvals.
use super::{
    conversation_display_label, format_elapsed, render_live_tool_entry, AgentApp, LiveToolProgress,
    Workspace,
};
use crate::api::AgentVisualState;
use crate::ui::voice_input::VoiceState;
use crate::ui::{chat, theme, token_monitor};
use eframe::egui::{self, RichText, Rounding, Stroke};

fn label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .monospace()
            .strong()
            .size(11.0)
            .color(theme::palette(ui).accent),
    );
}

fn status_dot(ui: &mut egui::Ui, state: &AgentVisualState) {
    let colors = theme::palette(ui);
    let color = match state {
        AgentVisualState::Writing | AgentVisualState::Happy => {
            egui::Color32::from_rgb(100, 228, 255)
        }
        AgentVisualState::Thinking | AgentVisualState::Reading => colors.accent,
        AgentVisualState::Paused | AgentVisualState::Confused => colors.warning,
        AgentVisualState::Idle => colors.muted,
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.2, color);
}

fn card_frame(colors: theme::Palette) -> egui::Frame {
    egui::Frame::none()
        .fill(colors.panel)
        .rounding(Rounding::same(11.0))
        .stroke(Stroke::new(1.0_f32, colors.border))
        .inner_margin(egui::Margin::same(11.0))
}

fn render_card<R>(
    ui: &mut egui::Ui,
    colors: theme::Palette,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    card_frame(colors).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui)
    })
}

impl AgentApp {
    pub(super) fn select_workspace(&mut self, workspace: Workspace) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.settings_panel.show = workspace == Workspace::Settings;
        self.character_panel.show = workspace == Workspace::Identity;
        if workspace == Workspace::Mind
            && !self.ui_snapshot
            && !self.optmem_inspector.loaded_once
        {
            self.refresh_optmem();
        }
        if workspace == Workspace::Settings
            && !self.ui_snapshot
            && !self.settings_panel.has_unsaved_schedule_changes()
        {
            self.refresh_scheduled_jobs();
        }
    }

    pub(super) fn render_workbench(
        &mut self,
        ctx: &egui::Context,
    ) -> (Option<String>, Option<String>) {
        let mut approve = None;
        let mut dismiss = None;
        let chrome_palette = theme::Palette::from_config(&self.settings_panel.config.appearance);
        egui::TopBottomPanel::top("workbench_chrome")
            .frame(
                egui::Frame::none()
                    .fill(chrome_palette.panel)
                    .stroke(Stroke::new(1.0_f32, chrome_palette.border))
                    .inner_margin(egui::Margin::symmetric(14.0, 9.0)),
            )
            .show(ctx, |ui| {
                let colors = theme::palette(ui);
                ui.horizontal_wrapped(|ui| {
                    crate::ui::sprite::render_agent_sprite(
                        ui,
                        &self.current_state,
                        self.avatars.as_mut(),
                    );
                    ui.label(
                        RichText::new(self.settings_panel.config.character_display_name())
                            .strong()
                            .size(16.5)
                            .color(colors.text),
                    );
                    if self.ui_snapshot {
                        ui.label(
                            RichText::new("snapshot")
                                .monospace()
                                .small()
                                .color(colors.muted),
                        );
                    }
                    egui::Frame::none()
                        .fill(colors.background)
                        .rounding(Rounding::same(12.0))
                        .stroke(Stroke::new(1.0_f32, colors.border))
                        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                status_dot(ui, &self.current_state);
                                ui.label(
                                    RichText::new(format!("{:?}", self.current_state))
                                        .monospace()
                                        .small()
                                        .color(colors.text),
                                );
                                if let Some(since) = self.visual_state_since {
                                    let elapsed = chrono::Utc::now()
                                        .signed_duration_since(since)
                                        .num_seconds()
                                        .max(0) as u64;
                                    ui.label(
                                        RichText::new(format_elapsed(elapsed))
                                            .monospace()
                                            .small()
                                            .color(if elapsed > 30 {
                                                colors.warning
                                            } else {
                                                colors.muted
                                            }),
                                    );
                                }
                            });
                        });

                    ui.add_space(6.0);
                    let paused = self.current_state == AgentVisualState::Paused;
                    if ui
                        .button(if paused { "Resume loop" } else { "Pause loop" })
                        .clicked()
                    {
                        self.toggle_pause_async();
                    }
                    if ui
                        .button(RichText::new("Stop turn").color(colors.error))
                        .clicked()
                    {
                        self.stop_active_turn_async();
                    }
                    if self.loose_mode {
                        if ui
                            .button(RichText::new("Disarm self-directed").color(colors.warning))
                            .clicked()
                        {
                            self.set_loose_mode_async(false);
                        }
                    } else {
                        ui.menu_button("Permissions", |ui| {
                            ui.small("Reflection does not expand tool permissions.");
                            ui.label("Self-directed (Loose) permits local shell and filesystem work without routine approval. External and identity gates remain.");
                            if ui.button("Arm self-directed work").clicked() {
                                self.show_loose_arm_confirmation = true;
                                ui.close_menu();
                            }
                            if ui.button("Autonomy & contact settings").clicked() {
                                self.select_workspace(Workspace::Settings);
                                self.settings_panel.open_tab("core.loops");
                                ui.close_menu();
                            }
                        });
                    }
                });
                if let Some(activity) = &self.current_activity {
                    ui.label(RichText::new(activity).small().color(colors.muted));
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (workspace, title) in Workspace::ALL {
                        let active = self.workspace == workspace;
                        let button = egui::Button::new(
                            RichText::new(title)
                                .strong()
                                .color(if active { colors.accent } else { colors.muted }),
                        )
                        .fill(if active {
                            colors.soft
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if active {
                                colors.accent
                            } else {
                                egui::Color32::TRANSPARENT
                            },
                        ))
                        .rounding(Rounding::same(8.0));
                        if ui.add(button).clicked() {
                            self.select_workspace(workspace);
                        }
                    }
                    if self.settings_panel.has_unsaved_changes() {
                        ui.label(
                            RichText::new("● UNSAVED DRAFT")
                                .monospace()
                                .small()
                                .color(colors.warning),
                        );
                    }
                    if let Some(error) = &self.settings_panel.save_error {
                        ui.colored_label(colors.error, error);
                    }
                });
            });

        // Never place approvals inside a hideable panel or behind a workspace tab.
        if !self.pending_approvals.is_empty() {
            let p = theme::Palette::from_config(&self.settings_panel.config.appearance);
            egui::TopBottomPanel::top("workbench_approvals")
                .frame(
                    egui::Frame::none()
                        .fill(p.raised)
                        .stroke(Stroke::new(1.5_f32, p.warning))
                        .inner_margin(egui::Margin::symmetric(14.0, 8.0)),
                )
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for (tool, reason) in &self.pending_approvals {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(format!("Approval: {tool}"))
                                            .monospace()
                                            .strong()
                                            .color(theme::palette(ui).warning),
                                    );
                                    if ui.button("Allow this session").clicked() {
                                        approve = Some(tool.clone());
                                    }
                                    if ui.button("Dismiss").clicked() {
                                        dismiss = Some(tool.clone());
                                    }
                                });
                                ui.add(egui::Label::new(reason).wrap());
                            }
                        });
                });
        }

        let footer_palette = theme::Palette::from_config(&self.settings_panel.config.appearance);
        egui::TopBottomPanel::bottom("workbench_footer")
            .frame(
                egui::Frame::none()
                    .fill(footer_palette.panel)
                    .stroke(Stroke::new(1.0_f32, footer_palette.border))
                    .inner_margin(egui::Margin::symmetric(14.0, 5.0)),
            )
            .show(ctx, |ui| {
                let colors = theme::palette(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Model: {}",
                            self.settings_panel.config.llm_model
                        ))
                        .monospace()
                        .small()
                        .color(colors.muted),
                    );
                    ui.label(RichText::new("·").color(colors.border));
                    let optmem_label = match &self.optmem_inspector.snapshot {
                        Some(s) => format!("OptMem: {} notes", s.total_notes),
                        None => "OptMem: active".to_string(),
                    };
                    ui.label(
                        RichText::new(optmem_label)
                            .monospace()
                            .small()
                            .color(colors.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("API: {}", self.api_client.base_url()))
                                .monospace()
                                .small()
                                .color(colors.muted),
                        );
                    });
                });
            });
        egui::TopBottomPanel::bottom(if self.show_event_tape {
            "event_tape_open"
        } else {
            "event_tape_closed"
        })
        .resizable(self.show_event_tape)
        .default_height(if self.show_event_tape { 142.0 } else { 32.0 })
        .height_range(if self.show_event_tape {
            70.0..=220.0
        } else {
            24.0..=40.0
        })
        .show(ctx, |ui| {
            if self.show_event_tape {
                ui.set_min_height(ui.available_height());
            }
            ui.horizontal(|ui| {
                label(ui, "EVENT TAPE");
                if ui
                    .small_button(if self.show_event_tape {
                        "Collapse"
                    } else {
                        "Expand"
                    })
                    .clicked()
                {
                    self.show_event_tape = !self.show_event_tape;
                }
                ui.small(format!("{} recorded events", self.events.len()));
            });
            if self.show_event_tape {
                chat::render_event_log(ui, &self.events, &mut self.event_detail_popup);
            }
        });

        egui::SidePanel::right("instrument_rail")
            .resizable(true)
            .default_width(326.0)
            .width_range(250.0..=520.0)
            .show(ctx, |ui| {
                let colors = theme::palette(ui);
                egui::ScrollArea::vertical()
                    .id_salt("instrument_rail_scroll")
                    .show(ui, |ui| {
                        if self
                            .live_avatar
                            .sync_and_render(ui, &self.settings_panel.config)
                        {
                            ui.add_space(8.0);
                        }

                        render_card(ui, colors, |ui| {
                            label(ui, "Novelty");
                            ui.add_space(4.0);
                            token_monitor::render(ui, &mut self.token_monitor);
                            ui.small(format!(
                                "{} samples · {} paths · latest {:.3}",
                                self.token_monitor.trace_len(),
                                self.token_monitor.path_count(),
                                self.token_monitor.last_novelty()
                            ));
                            if let Some(readout) = self.token_monitor.latest_readout() {
                                egui::Grid::new("token_readout")
                                    .num_columns(2)
                                    .show(ui, |ui| {
                                        ui.small("selected novelty");
                                        ui.monospace(format!("{:.3}", readout.novelty));
                                        ui.end_row();
                                        ui.small("logprob");
                                        ui.monospace(
                                            readout
                                                .logprob
                                                .map(|n| format!("{n:.3}"))
                                                .unwrap_or_else(|| "n/a".into()),
                                        );
                                        ui.end_row();
                                        ui.small("entropy");
                                        ui.monospace(
                                            readout
                                                .entropy
                                                .map(|n| format!("{n:.3}"))
                                                .unwrap_or_else(|| "n/a".into()),
                                        );
                                        ui.end_row();
                                    });
                                ui.small(format!("Metric: {}", readout.metric_source));
                                ui.small(format!("Generation: {}", readout.source));
                            } else {
                                ui.small("No token samples yet.");
                            }
                            egui::CollapsingHeader::new("About this plot").show(ui, |ui| {
                                ui.small("A deterministic novelty walk, not a projection of hidden activations. Lexical fallback is used when provider probabilities are missing.");
                                ui.small("Drag to orbit, scroll to zoom, double-click to reset. Camera motion does not add samples.");
                            });
                        });

                        ui.add_space(8.0);
                        render_card(ui, colors, |ui| {
                            self.render_intention(ui);
                        });

                        ui.add_space(8.0);
                        render_card(ui, colors, |ui| {
                            label(ui, "JOURNAL");
                            if let Some(journal) = &self.last_journal {
                                ui.add(egui::Label::new(journal).wrap());
                            } else {
                                ui.weak("No journal entry received in this session.");
                            }
                            if let Some(action) = &self.last_action {
                                ui.separator();
                                label(ui, "LAST ACTION");
                                ui.add(egui::Label::new(action).wrap());
                            }
                            ui.add_space(4.0);
                            egui::CollapsingHeader::new("Raw stream").show(ui, |ui| {
                                self.raw_feed.render(ui);
                            });
                        });
                    });
            });

        let mut config_to_save = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 9.0;
            match self.workspace {
                Workspace::Conversation => self.render_conversation(ui),
                Workspace::Mind => self.render_mind(ui),
                Workspace::Identity => {
                    // One shared draft: switching workspaces cannot overwrite unsaved appearance/provider edits.
                    self.character_panel.config = self.settings_panel.config.clone();
                    config_to_save = self.character_panel.render_contents(ui);
                    self.settings_panel.config = self.character_panel.config.clone();
                }
                Workspace::Settings => {
                    config_to_save = self.settings_panel.render_contents(ui);
                }
            }
        });
        if let Some(config) = config_to_save {
            self.persist_config(config);
        }
        (approve, dismiss)
    }

    fn render_intention(&self, ui: &mut egui::Ui) {
        label(ui, if self.loose_mode { "GOAL" } else { "INTENTION" });
        if let Some(intention) = &self.current_intention {
            ui.add(egui::Label::new(&intention.summary).wrap());
            ui.small(format!(
                "{} · {} attempts",
                intention.status, intention.attempt_count
            ));
            ui.add(egui::Label::new(format!("Reason: {}", intention.motivation)).wrap());
            if let Some(outcome) = &intention.last_outcome {
                ui.add(egui::Label::new(format!("Outcome: {outcome}")).wrap());
            }
        } else {
            ui.weak("No durable intention reported.");
        }
    }

    fn render_mind(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        ui.heading("Mind & Episodic Memory");
        egui::ScrollArea::vertical()
            .id_salt("mind_workspace")
            .show(ui, |ui| {
                let optmem_actions = self.optmem_inspector.render(ui);
                if !optmem_actions.is_empty() {
                    self.dispatch_optmem_actions(optmem_actions);
                }

                ui.add_space(10.0);
                render_card(ui, colors, |ui| {
                    self.render_intention(ui);
                    if let Some(orientation) = &self.last_orientation {
                        ui.separator();
                        label(ui, "ORIENTATION");
                        ui.label(&orientation.disposition);
                        ui.small(format!("{} anomalies", orientation.anomaly_count));
                    }
                    ui.separator();
                    label(ui, "LATEST REFLECTION");
                    if let Some(journal) = &self.last_journal {
                        ui.add(egui::Label::new(journal).wrap());
                    } else {
                        ui.weak("No journal entry received in this session.");
                    }
                    if let Some(action) = &self.last_action {
                        ui.separator();
                        label(ui, "LAST ACTION");
                        ui.add(egui::Label::new(action).wrap());
                    }
                });

                ui.add_space(10.0);
                render_card(ui, colors, |ui| {
                    label(ui, "RECORDED ACTIVITY");
                    chat::render_event_log(ui, &self.events, &mut self.event_detail_popup);
                });
            });
    }

    fn render_conversation(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            label(ui, "CONVERSATION");
            let previous = self.active_conversation_id.clone();
            let selected = self
                .conversations
                .iter()
                .find(|conversation| conversation.id == self.active_conversation_id)
                .map(conversation_display_label)
                .unwrap_or_else(|| "Default chat".into());
            egui::ComboBox::from_id_salt("chat_conversation_picker")
                .width(190.0)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for conversation in &self.conversations {
                        ui.selectable_value(
                            &mut self.active_conversation_id,
                            conversation.id.clone(),
                            conversation_display_label(conversation),
                        );
                    }
                });
            if ui.button("New chat").clicked() {
                self.create_new_conversation();
            }
            ui.menu_button("Conversation actions", |ui| {
                if ui.button("Rename").clicked() {
                    let title = self
                        .conversations
                        .iter()
                        .find(|conversation| conversation.id == self.active_conversation_id)
                        .map(|conversation| conversation.title.clone())
                        .unwrap_or_default();
                    self.rename_conversation = Some((self.active_conversation_id.clone(), title));
                    ui.close_menu();
                }
                if ui
                    .button(RichText::new("Delete").color(theme::palette(ui).error))
                    .clicked()
                {
                    self.confirm_delete_conversation_id = Some(self.active_conversation_id.clone());
                    ui.close_menu();
                }
            });
            if self.active_conversation_id != previous {
                self.streaming_chat_preview = None;
                self.refresh_chat_history();
            }
        });
        ui.separator();
        let preview = self
            .streaming_chat_preview
            .as_ref()
            .filter(|preview| preview.conversation_id == self.active_conversation_id)
            .map(|preview| preview.content.clone());
        let progress: Vec<LiveToolProgress> = self
            .live_tool_progress
            .iter()
            .filter(|entry| entry.conversation_id == self.active_conversation_id)
            .cloned()
            .collect();
        // Explicit regions keep growing tool text/media from moving the composer.
        let region = ui.available_rect_before_wrap();
        let composer_height = 108.0_f32.min(region.height());
        let composer_rect = egui::Rect::from_min_max(
            egui::pos2(region.left(), region.bottom() - composer_height),
            region.max,
        );
        let progress_height = if progress.is_empty() {
            0.0
        } else {
            ((region.height() - composer_height - 16.0).max(0.0) * 0.45).min(180.0)
        };
        let progress_bottom = composer_rect.top() - 8.0;
        let progress_rect = egui::Rect::from_min_max(
            egui::pos2(region.left(), progress_bottom - progress_height),
            egui::pos2(region.right(), progress_bottom),
        );
        let chat_bottom = if progress.is_empty() {
            composer_rect.top() - 8.0
        } else {
            progress_rect.top() - 8.0
        };
        let chat_rect = egui::Rect::from_min_max(
            region.min,
            egui::pos2(region.right(), chat_bottom.max(region.top())),
        );
        let layout = egui::Layout::top_down(egui::Align::Min);
        if chat_rect.height() > 0.0 {
            let mut chat_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("chat_region")
                    .max_rect(chat_rect)
                    .layout(layout),
            );
            chat_ui.set_clip_rect(chat_rect.intersect(ui.clip_rect()));
            if let Some(turn) = chat::render_private_chat(
                &mut chat_ui,
                &self.chat_history,
                preview.as_deref(),
                &mut self.chat_media_cache,
            ) {
                self.open_prompt_inspector_for_turn(&turn);
            }
        }
        if !progress.is_empty() && progress_height > 0.0 {
            let mut progress_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("progress_region")
                    .max_rect(progress_rect)
                    .layout(layout),
            );
            progress_ui.set_clip_rect(progress_rect.intersect(ui.clip_rect()));
            egui::CollapsingHeader::new("Live tools")
                .id_salt("live_agent_turn")
                .default_open(true)
                .show(&mut progress_ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(ui.available_height().max(0.0))
                        .stick_to_bottom(true)
                        .id_salt("live_turn_scroll")
                        .show(ui, |ui| {
                            for entry in &progress {
                                render_live_tool_entry(ui, entry);
                            }
                        });
                });
        }
        let mut composer_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("composer_region")
                .max_rect(composer_rect)
                .layout(layout),
        );
        composer_ui.set_clip_rect(composer_rect.intersect(ui.clip_rect()));
        let colors = theme::palette(&composer_ui);
        egui::Frame::none()
            .fill(colors.panel)
            .rounding(Rounding::same(12.0))
            .stroke(Stroke::new(1.0_f32, colors.border))
            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
            .show(&mut composer_ui, |ui| {
                ui.horizontal(|ui| {
                    let response = ui.add_sized(
                        [(ui.available_width() - 150.0).max(90.0), 66.0],
                        egui::TextEdit::multiline(&mut self.user_input)
                            .hint_text("Message your buddy… (Enter to send, Shift+Enter for newline)")
                            .desired_rows(3),
                    );
                    if response.changed() {
                        self.token_monitor.on_human_interaction();
                    }
                    let shortcut = response.has_focus()
                        && ui.input(|input| {
                            input.key_pressed(egui::Key::Enter)
                                && !input.modifiers.shift
                                && !input.modifiers.ctrl
                                && !input.modifiers.command
                                && !input.modifiers.alt
                        });

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        let send_btn = egui::Button::new(
                            RichText::new("Send").strong().color(colors.accent),
                        )
                        .fill(colors.soft)
                        .stroke(Stroke::new(1.0_f32, colors.accent));
                        let clicked = ui
                            .add_sized([134.0, 30.0], send_btn)
                            .on_hover_text("Enter to send; Shift+Enter for a new line.")
                            .clicked();

                        if (shortcut || clicked) && !self.user_input.trim().is_empty() {
                            let message = self.user_input.trim().to_string();
                            self.streaming_chat_preview = None;
                            self.send_chat_message(&message);
                            self.user_input.clear();
                        }

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let voice_state = self.voice_input.state();
                            let (mic_text, mic_color) = match voice_state {
                                VoiceState::Idle => ("Mic".to_string(), colors.text),
                                VoiceState::Recording => (
                                    format!("● {:.1}s", self.voice_input.recording_secs()),
                                    colors.error,
                                ),
                                VoiceState::Transcribing => ("STT…".to_string(), colors.warning),
                            };
                            let mic_btn = egui::Button::new(
                                RichText::new(mic_text).monospace().small().color(mic_color),
                            )
                            .min_size(egui::vec2(68.0, 26.0));
                            if ui
                                .add_enabled(voice_state != VoiceState::Transcribing, mic_btn)
                                .on_hover_text(
                                    "Click to record with local mic (pw-record/arecord -> local CPU Whisper)",
                                )
                                .clicked()
                            {
                                self.voice_input.toggle();
                            }

                            let mut auto = self.voice_input.auto_send();
                            if ui
                                .checkbox(&mut auto, RichText::new("Auto").small())
                                .on_hover_text("Automatically send voice transcripts to chat")
                                .changed()
                            {
                                self.voice_input.set_auto_send(auto);
                            }
                        });
                    });
                });
                if let Some(err) = self.voice_input.last_error() {
                    ui.label(RichText::new(err).small().color(colors.error));
                }
            });
        ui.allocate_rect(region, egui::Sense::hover());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentConfig;

    fn frame(
        app: &mut AgentApp,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| app.render_snapshot(ctx),
        )
    }

    fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Rect, egui::Rect)> {
        fn collect(
            shape: &egui::Shape,
            clip: egui::Rect,
            result: &mut Vec<(String, egui::Rect, egui::Rect)>,
        ) {
            match shape {
                egui::Shape::Text(text) => {
                    result.push((text.galley.text().into(), text.visual_bounding_rect(), clip))
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, clip, result)
                    }
                }
                _ => {}
            }
        }
        let mut result = Vec::new();
        for shape in &output.shapes {
            collect(&shape.shape, shape.clip_rect, &mut result);
        }
        result
    }

    fn click(app: &mut AgentApp, ctx: &egui::Context, size: egui::Vec2, title: &str) {
        let output = frame(app, ctx, size, Vec::new());
        let (_, rect, clip) = texts(&output)
            .into_iter()
            .find(|(text, rect, clip)| text == title && rect.intersects(*clip))
            .unwrap_or_else(|| panic!("missing control {title}"));
        let pos = rect.intersect(clip).center();
        frame(app, ctx, size, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                size,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
            );
        }
    }

    #[test]
    fn all_workspaces_keep_scope_and_approvals_visible_at_supported_sizes() {
        for size in [egui::vec2(840.0, 640.0), egui::vec2(1240.0, 900.0)] {
            for workspace in ["conversation", "mind", "identity", "models", "appearance"] {
                let mut app = AgentApp::isolated_snapshot(AgentConfig::default(), workspace);
                let ctx = egui::Context::default();
                frame(&mut app, &ctx, size, Vec::new());
                let output = frame(&mut app, &ctx, size, Vec::new());
                let labels = texts(&output);
                let scope = output
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        if let egui::Shape::Rect(rect) = &shape.shape {
                            if (rect.rect.height() - 220.0).abs() < 1.0 && rect.rect.width() > 180.0
                            {
                                return Some((rect.rect, shape.clip_rect));
                            }
                        }
                        None
                    })
                    .expect("scope canvas missing");
                assert!(
                    scope.1.expand(1.0).contains_rect(scope.0),
                    "{workspace} {size:?}: scope clipped"
                );
                for expected in ["Novelty", "Allow this session", "Dismiss"] {
                    let (_, rect, clip) = labels
                        .iter()
                        .find(|(text, _, _)| text == expected)
                        .unwrap_or_else(|| panic!("{workspace}: missing {expected}"));
                    assert!(
                        clip.expand(1.0).contains_rect(*rect),
                        "{workspace} {size:?}: clipped {expected}: {rect:?} by {clip:?}"
                    );
                }
                for removed in [
                    "PERSONAL AGENT / LOCAL WORKBENCH",
                    "UI OWNS RUNTIME",
                    "SURPRISAL / NOVELTY",
                    "CLOSE UI -> STOP AGENT + LOCAL HOST",
                ] {
                    assert!(!labels.iter().any(|(text, _, _)| text == removed));
                }
                if workspace == "conversation" {
                    let (_, rect, clip) =
                        labels.iter().find(|(text, _, _)| text == "Send").unwrap();
                    assert!(
                        clip.expand(1.0).contains_rect(*rect),
                        "composer clipped at {size:?}"
                    );
                }
                if workspace == "appearance" {
                    for expected in ["Save & apply", "Revert drafts"] {
                        let (_, rect, clip) =
                            labels.iter().find(|(text, _, _)| text == expected).unwrap();
                        assert!(
                            clip.expand(1.0).contains_rect(*rect),
                            "{expected} clipped at {size:?}"
                        );
                    }
                }
                for primitive in ctx.tessellate(output.shapes, output.pixels_per_point) {
                    if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                        assert!(mesh.vertices.iter().all(|vertex| vertex.pos.is_finite()));
                    }
                }
            }
        }
    }

    #[test]
    fn native_navigation_and_palette_controls_preserve_shared_drafts() {
        let ctx = egui::Context::default();
        let size = egui::vec2(1240.0, 900.0);
        let mut app = AgentApp::isolated_snapshot(AgentConfig::default(), "appearance");
        frame(&mut app, &ctx, size, Vec::new());
        click(&mut app, &ctx, size, "Copper");
        assert_eq!(
            app.settings_panel.config.appearance.base_color,
            [216, 166, 117]
        );
        app.settings_panel.config.username = "Unsaved agent name".into();
        click(&mut app, &ctx, size, "Identity");
        assert_eq!(app.workspace, Workspace::Identity);
        assert_eq!(
            app.character_panel.config.appearance.base_color,
            [216, 166, 117]
        );
        assert_eq!(app.character_panel.config.username, "Unsaved agent name");
        click(&mut app, &ctx, size, "Settings");
        assert_eq!(app.workspace, Workspace::Settings);
        assert!(app.settings_panel.has_unsaved_changes());
        click(&mut app, &ctx, size, "Revert drafts");
        assert!(!app.settings_panel.has_unsaved_changes());
        assert_eq!(
            app.settings_panel.config.appearance,
            AgentConfig::default().appearance
        );
        click(&mut app, &ctx, size, "Conversation");
        assert_eq!(app.workspace, Workspace::Conversation);
        assert!(!app.settings_panel.show);
    }

    #[test]
    fn live_tool_output_cannot_push_composer_out_of_compact_window() {
        let ctx = egui::Context::default();
        let size = egui::vec2(840.0, 640.0);
        let mut app = AgentApp::isolated_snapshot(AgentConfig::default(), "conversation");
        app.live_tool_progress.push(LiveToolProgress {
            conversation_id: app.active_conversation_id.clone(),
            tool_name: "fixture".into(),
            output_preview: "longtoken".repeat(300),
            subtask_id: None,
        });
        frame(&mut app, &ctx, size, Vec::new());
        let output = frame(&mut app, &ctx, size, Vec::new());
        let labels = texts(&output);
        let (_, rect, clip) = labels
            .iter()
            .find(|(text, _, _)| text == "Send")
            .expect("composer missing during tool output");
        assert!(
            clip.expand(1.0).contains_rect(*rect),
            "tool output clipped composer"
        );
    }
}
