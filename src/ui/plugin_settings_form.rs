use eframe::egui;
use serde_json::{Map, Number, Value};

use crate::api::{PluginSettingsFieldKind, PluginSettingsSchemaManifest};
use crate::config::AgentConfig;

pub struct PluginSettingsForm;

impl PluginSettingsForm {
    pub fn render(
        ui: &mut egui::Ui,
        config: &mut AgentConfig,
        plugin_id: &str,
        schema: &PluginSettingsSchemaManifest,
    ) {
        // Read existing plugin settings without mutating config.plugin_settings on view-only renders,
        // so opening a plugin tab does not falsely mark settings as having unsaved changes.
        let existing_snapshot = config
            .plugin_settings
            .get(plugin_id)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut working = existing_snapshot.clone();
        let mut modified = false;

        for field in &schema.fields {
            let effective = effective_field_value(&working, field);
            ui.group(|ui| {
                ui.label(&field.title);
                if render_field(ui, plugin_id, &mut working, field, &effective) {
                    modified = true;
                }
                if let Some(help) = &field.help {
                    ui.label(egui::RichText::new(help).small().weak());
                }
            });
            ui.add_space(8.0);
        }

        if modified {
            let values = plugin_settings_object_mut(config, plugin_id);
            *values = working;
        }
    }
}

fn effective_field_value(
    values: &Map<String, Value>,
    field: &crate::api::PluginSettingsFieldManifest,
) -> Value {
    if let Some(val) = values.get(&field.key) {
        return val.clone();
    }
    if let Some(default_value) = &field.default_value {
        return default_value.clone();
    }
    match field.kind {
        PluginSettingsFieldKind::Boolean => Value::Bool(false),
        PluginSettingsFieldKind::Number => Value::Number(Number::from(0)),
        _ => Value::String(String::new()),
    }
}

fn render_field(
    ui: &mut egui::Ui,
    plugin_id: &str,
    values: &mut Map<String, Value>,
    field: &crate::api::PluginSettingsFieldManifest,
    effective: &Value,
) -> bool {
    match field.kind {
        PluginSettingsFieldKind::Boolean => {
            let current = effective.as_bool().unwrap_or(false);
            let mut next = current;
            if ui.checkbox(&mut next, "Enabled").changed() {
                values.insert(field.key.clone(), Value::Bool(next));
                return true;
            }
            false
        }
        PluginSettingsFieldKind::Text | PluginSettingsFieldKind::Path => {
            let mut text = effective.as_str().unwrap_or_default().to_string();
            if ui.text_edit_singleline(&mut text).changed() {
                values.insert(field.key.clone(), Value::String(text));
                return true;
            }
            false
        }
        PluginSettingsFieldKind::Secret => {
            let mut text = effective.as_str().unwrap_or_default().to_string();
            if ui
                .add(egui::TextEdit::singleline(&mut text).password(true))
                .changed()
            {
                values.insert(field.key.clone(), Value::String(text));
                return true;
            }
            false
        }
        PluginSettingsFieldKind::Multiline => {
            let mut text = effective.as_str().unwrap_or_default().to_string();
            if ui.text_edit_multiline(&mut text).changed() {
                values.insert(field.key.clone(), Value::String(text));
                return true;
            }
            false
        }
        PluginSettingsFieldKind::Number => {
            let draft_id = ui.id().with(("plugin_num_draft", plugin_id, &field.key));
            let formatted = number_to_string(effective);
            let mut text = ui.data_mut(|data| {
                data.get_temp::<String>(draft_id)
                    .unwrap_or_else(|| formatted.clone())
            });
            let mut changed = false;
            if ui.text_edit_singleline(&mut text).changed() {
                if let Some(parsed) = parse_number_value(&text) {
                    values.insert(field.key.clone(), parsed);
                    changed = true;
                } else if text.trim().is_empty() {
                    values.remove(&field.key);
                    changed = true;
                }
            }
            ui.data_mut(|data| data.insert_temp(draft_id, text));
            changed
        }
        PluginSettingsFieldKind::Select => {
            let current = effective.as_str().unwrap_or_default().to_string();
            let mut selected = current.clone();

            egui::ComboBox::from_id_salt(format!("plugin_field_{}_{}", plugin_id, field.key))
                .selected_text(
                    field
                        .options
                        .iter()
                        .find(|option| option.value == selected)
                        .map(|option| option.label.clone())
                        .unwrap_or_else(|| selected.clone()),
                )
                .show_ui(ui, |ui| {
                    for option in &field.options {
                        ui.selectable_value(
                            &mut selected,
                            option.value.clone(),
                            option.label.clone(),
                        );
                    }
                });

            if selected != current {
                values.insert(field.key.clone(), Value::String(selected));
                true
            } else {
                false
            }
        }
    }
}

fn plugin_settings_object_mut<'a>(
    config: &'a mut AgentConfig,
    plugin_id: &str,
) -> &'a mut Map<String, Value> {
    let entry = config
        .plugin_settings
        .entry(plugin_id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("plugin settings object")
}

fn number_to_string(value: &Value) -> String {
    if let Some(number) = value.as_i64() {
        return number.to_string();
    }
    if let Some(number) = value.as_u64() {
        return number.to_string();
    }
    if let Some(number) = value.as_f64() {
        if number.fract() == 0.0 {
            return format!("{}", number as i64);
        }
        return number.to_string();
    }
    String::new()
}

fn parse_number_value(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('.') {
        let parsed = trimmed.parse::<f64>().ok()?;
        return Number::from_f64(parsed).map(Value::Number);
    }
    if let Ok(parsed) = trimmed.parse::<i64>() {
        return Some(Value::Number(Number::from(parsed)));
    }
    if let Ok(parsed) = trimmed.parse::<u64>() {
        return Some(Value::Number(Number::from(parsed)));
    }
    None
}
