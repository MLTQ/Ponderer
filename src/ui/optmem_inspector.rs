//! Interactive OptMem Episodic Memory Tree & Self-Model Inspector for the Mind workspace.

use eframe::egui::{self, RichText, Rounding, Stroke};
use ponderer_backend::database::{OptMemNode, OptMemNote, OptMemSnapshot, OptMemZoomResult};

use crate::api::SelfModelResponse;
use crate::ui::theme;

#[derive(Debug, Clone)]
pub enum OptMemUiAction {
    Refresh,
    AddNote(String),
    TriggerNap,
    Zoom { lo: i64, hi: i64 },
    Recall(String),
    Forget { lo: i64, hi: i64 },
    SaveSelfModel(String),
}

pub struct OptMemInspectorState {
    pub snapshot: Option<OptMemSnapshot>,
    pub self_model: SelfModelResponse,
    pub self_model_draft: String,
    pub self_model_dirty: bool,
    pub note_draft: String,
    pub recall_query: String,
    pub recall_results: Option<Vec<OptMemNote>>,
    pub zoomed: Option<OptMemZoomResult>,
    pub busy_status: Option<String>,
    pub status_banner: Option<String>,
    pub loaded_once: bool,
}

impl Default for OptMemInspectorState {
    fn default() -> Self {
        Self::new()
    }
}

impl OptMemInspectorState {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            self_model: SelfModelResponse::default(),
            self_model_draft: String::new(),
            self_model_dirty: false,
            note_draft: String::new(),
            recall_query: String::new(),
            recall_results: None,
            zoomed: None,
            busy_status: None,
            status_banner: None,
            loaded_once: false,
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: OptMemSnapshot) {
        self.snapshot = Some(snapshot);
        self.loaded_once = true;
        self.busy_status = None;
    }

    pub fn apply_self_model(&mut self, model: SelfModelResponse) {
        if !self.self_model_dirty {
            self.self_model_draft = model.content.clone();
        }
        self.self_model = model;
    }

    pub fn render(&mut self, ui: &mut egui::Ui) -> Vec<OptMemUiAction> {
        let mut actions = Vec::new();
        let colors = theme::palette(ui);

        // --- Header & Actions ---
        egui::Frame::none()
            .fill(colors.panel)
            .rounding(Rounding::same(10.0))
            .stroke(Stroke::new(1.0_f32, colors.border))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("OPTMEM EPISODIC TREE")
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(colors.accent),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let nap_enabled = self.busy_status.is_none()
                            && self
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.pending_merge_count > 0);
                        if ui
                            .add_enabled(nap_enabled, egui::Button::new("Nap (Consolidate)"))
                            .clicked()
                        {
                            self.busy_status = Some("Consolidating OptMem tree…".to_string());
                            actions.push(OptMemUiAction::TriggerNap);
                        }
                        if ui.button("Refresh").clicked() {
                            actions.push(OptMemUiAction::Refresh);
                        }
                    });
                });
                if let Some(snap) = &self.snapshot {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        pill(
                            ui,
                            &format!("{} notes", snap.total_notes),
                            colors.soft,
                            colors.text,
                        );
                        pill(
                            ui,
                            &format!("{} summary nodes", snap.all_nodes.len()),
                            colors.soft,
                            colors.muted,
                        );
                        if snap.pending_merge_count > 0 {
                            pill(
                                ui,
                                &format!("{} pending nap", snap.pending_merge_count),
                                colors.soft,
                                colors.warning,
                            );
                        }
                    });
                }

                if let Some(busy) = &self.busy_status {
                    ui.small(RichText::new(busy).color(colors.accent));
                } else if let Some(banner) = &self.status_banner {
                    ui.small(RichText::new(banner).color(colors.muted));
                }

                ui.add_space(6.0);

                // Quick manual note + Recall search bar side-by-side
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.note_draft)
                            .hint_text("Record an episodic memory note…")
                            .desired_width((ui.available_width() - 95.0).max(160.0)),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Add note").clicked() || enter)
                        && !self.note_draft.trim().is_empty()
                    {
                        actions.push(OptMemUiAction::AddNote(self.note_draft.trim().to_string()));
                        self.note_draft.clear();
                    }
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.recall_query)
                            .hint_text("Recall raw notes (keywords or regex)…")
                            .desired_width((ui.available_width() - 138.0).max(140.0)),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Recall").clicked() || enter)
                        && !self.recall_query.trim().is_empty()
                    {
                        actions.push(OptMemUiAction::Recall(self.recall_query.trim().to_string()));
                    }
                    if self.recall_results.is_some() && ui.small_button("Clear").clicked() {
                        self.recall_results = None;
                        self.recall_query.clear();
                    }
                });

                if let Some(results) = &self.recall_results {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("RECALL MATCHES ({})", results.len()))
                            .monospace()
                            .small()
                            .color(colors.accent),
                    );
                    if results.is_empty() {
                        ui.weak("No episodic notes matched that query.");
                    } else {
                        for note in results {
                            render_note_row(ui, note);
                        }
                    }
                }

                if let Some(zoom) = self.zoomed.clone() {
                    ui.add_space(8.0);
                    egui::Frame::none()
                        .fill(colors.raised)
                        .rounding(Rounding::same(8.0))
                        .stroke(Stroke::new(1.0_f32, colors.accent))
                        .inner_margin(egui::Margin::same(10.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("ZOOMED BRANCH")
                                        .monospace()
                                        .small()
                                        .color(colors.accent),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Close").clicked() {
                                            self.zoomed = None;
                                        }
                                    },
                                );
                            });
                            match zoom {
                                OptMemZoomResult::Children {
                                    parent,
                                    left,
                                    right,
                                } => {
                                    ui.small(format!(
                                        "Parent L{} #{}-{}",
                                        parent.level,
                                        parent.lo,
                                        parent.hi - 1
                                    ));
                                    render_node_card(ui, &left, &mut actions);
                                    render_node_card(ui, &right, &mut actions);
                                }
                                OptMemZoomResult::Notes {
                                    lo,
                                    hi,
                                    parent,
                                    notes,
                                } => {
                                    if let Some(p) = parent {
                                        ui.small(format!(
                                            "Leaf summary L{} #{}-{}: {}",
                                            p.level,
                                            p.lo,
                                            p.hi - 1,
                                            p.summary
                                        ));
                                    } else {
                                        ui.small(format!("Raw notes #{}-{}", lo, hi - 1));
                                    }
                                    for note in &notes {
                                        render_note_row(ui, note);
                                    }
                                }
                            }
                        });
                }

                ui.add_space(8.0);
                if let Some(snap) = &self.snapshot {
                    if snap.frontier_nodes.is_empty() && snap.recent_notes.is_empty() {
                        ui.weak("No OptMem episodic notes yet. Add one above or chat with your buddy.");
                    } else {
                        if !snap.frontier_nodes.is_empty() {
                            ui.label(
                                RichText::new("ACTIVE FRONTIER (INJECTED ON WAKE)")
                                    .monospace()
                                    .small()
                                    .color(colors.muted),
                            );
                            for node in &snap.frontier_nodes {
                                render_node_card(ui, node, &mut actions);
                            }
                            ui.add_space(6.0);
                        }

                        if !snap.tail_notes.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "UNCOMPRESSED TAIL ({} / {} before next L0 block)",
                                    snap.tail_notes.len(),
                                    snap.leaf_span
                                ))
                                .monospace()
                                .small()
                                .color(colors.muted),
                            );
                            for note in &snap.tail_notes {
                                render_note_row(ui, note);
                            }
                        }

                        if snap.all_nodes.len() > snap.frontier_nodes.len() {
                            ui.add_space(4.0);
                            egui::CollapsingHeader::new(format!(
                                "All tree nodes ({})",
                                snap.all_nodes.len()
                            ))
                            .show(ui, |ui| {
                                for node in &snap.all_nodes {
                                    render_node_card(ui, node, &mut actions);
                                }
                            });
                        }
                    }
                } else {
                    ui.weak("Loading OptMem episodic memory…");
                }
            });

        ui.add_space(10.0);

        // --- Editable Self-Model Card ---
        egui::Frame::none()
            .fill(colors.panel)
            .rounding(Rounding::same(10.0))
            .stroke(Stroke::new(1.0_f32, colors.border))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("SELF-MODEL (STABLE PREFIX)")
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(colors.accent),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(self.self_model_dirty, egui::Button::new("Save self-model"))
                            .clicked()
                        {
                            self.self_model_dirty = false;
                            actions.push(OptMemUiAction::SaveSelfModel(
                                self.self_model_draft.clone(),
                            ));
                        }
                    });
                });
                ui.small(
                    "Core enduring truths, preferences, and identity cues kept KV-cache-warm in every turn.",
                );
                let resp = ui.add(
                    egui::TextEdit::multiline(&mut self.self_model_draft)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("Optional curated self-model notes for your buddy…"),
                );
                if resp.changed() {
                    self.self_model_dirty = true;
                }
                if !self.self_model.derived_context.trim().is_empty() {
                    egui::CollapsingHeader::new("Derived continuity claims & drives").show(
                        ui,
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.self_model.derived_context)
                                        .monospace()
                                        .small(),
                                )
                                .wrap(),
                            );
                        },
                    );
                }
            });

        actions
    }
}

fn pill(ui: &mut egui::Ui, text: &str, fill: egui::Color32, fg: egui::Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.5).color(fg));
        });
}

fn render_node_card(ui: &mut egui::Ui, node: &OptMemNode, actions: &mut Vec<OptMemUiAction>) {
    let colors = theme::palette(ui);
    egui::Frame::none()
        .fill(colors.background)
        .rounding(Rounding::same(8.0))
        .stroke(Stroke::new(1.0_f32, colors.border))
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                pill(
                    ui,
                    &format!("L{}", node.level),
                    colors.soft,
                    colors.accent,
                );
                ui.label(
                    RichText::new(format!("#{}-{}", node.lo, node.hi - 1))
                        .monospace()
                        .small()
                        .color(colors.muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(RichText::new("Forget").color(colors.warning))
                        .on_hover_text("Drop this summary branch (keeps raw notes) so next nap rebuilds it")
                        .clicked()
                    {
                        actions.push(OptMemUiAction::Forget {
                            lo: node.lo,
                            hi: node.hi,
                        });
                    }
                    if ui.small_button("Zoom").clicked() {
                        actions.push(OptMemUiAction::Zoom {
                            lo: node.lo,
                            hi: node.hi,
                        });
                    }
                });
            });
            ui.add(egui::Label::new(&node.summary).wrap());
        });
    ui.add_space(4.0);
}

fn render_note_row(ui: &mut egui::Ui, note: &OptMemNote) {
    let colors = theme::palette(ui);
    let date = note.created_at.get(0..10).unwrap_or("");
    ui.horizontal_top(|ui| {
        ui.label(
            RichText::new(format!("#{}", note.seq))
                .monospace()
                .small()
                .color(colors.accent),
        );
        ui.label(
            RichText::new(format!("[{date} · {}]", note.source))
                .monospace()
                .small()
                .color(colors.muted),
        );
        ui.add(egui::Label::new(&note.content).wrap());
    });
}
