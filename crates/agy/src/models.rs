//! The models agy offers, as `agy models` lists them, and the settings the chat view shows.

use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::State;

/// How hard a model thinks: the end of its ID, that of its name, and what agy's own server
/// calls it.
const LEVELS: [(&str, &str, &str); 4] = [
    ("low", "Low", "Low"),
    ("medium", "Medium", "Medium"),
    ("high", "High", "High"),
    ("xhigh", "XHigh", "Extra"),
];

/// The order in which Shift+Tab goes through them.
pub const MODES: [(&str, &str); 4] = [
    ("default", "Default"),
    ("accept-edits", "Accept edits"),
    ("auto", "Auto"),
    ("plan", "Plan"),
];

/// A model at one level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// Such as "gemini-4-neon-low".
    pub id: String,
    /// Such as "Gemini Neon (Low)".
    pub name: String,
}

impl Model {
    /// The ID and the name without the level, and the level.
    fn split(&self) -> (&str, &str, Option<&'static str>) {
        LEVELS
            .iter()
            .find_map(|(level, name, _)| {
                let id = self.id.strip_suffix(level)?.strip_suffix('-')?;
                let name = self.name.strip_suffix(&format!(" ({name})"))?;
                Some((id, name, Some(*level)))
            })
            .unwrap_or((&self.id, &self.name, None))
    }
}

/// The list, shared by all chats and kept from one start to the next.
#[derive(Default)]
pub struct Models(Mutex<Vec<Model>>);

impl Models {
    /// Uses the list kept in `file`, if there is one.
    pub fn load(&self, file: &Path) {
        if let Some(models) = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            *self.0.lock().unwrap() = models;
        }
    }

    /// Takes over what `agy models` printed, and keeps it in `file`.
    pub fn update(&self, output: &str, file: &Path) -> std::io::Result<()> {
        let models: Vec<Model> = output
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(id, name)| Model {
                id: id.trim().to_owned(),
                name: name.trim().to_owned(),
            })
            .filter(|model| !model.id.is_empty() && !model.id.contains(char::is_whitespace))
            .collect();
        if models.is_empty() {
            return Ok(());
        }
        let text = serde_json::to_string(&models)?;
        *self.0.lock().unwrap() = models;
        std::fs::write(file, text)
    }

    /// The model agy says it uses. Before its first message agy writes some names in
    /// another way: "Gemini 4 Neon (High)".
    pub fn named(&self, name: &str) -> Option<Model> {
        let models = self.0.lock().unwrap();
        let within = |model: &&Model| {
            let mut words = name.split_whitespace();
            model
                .name
                .split_whitespace()
                .all(|word| words.any(|other| other == word))
        };
        models
            .iter()
            .find(|model| model.name == name)
            .or_else(|| models.iter().find(within))
            .cloned()
    }

    /// The model that `setting`, a model or a level, changes `current` to.
    pub fn changed(&self, current: Option<&Model>, setting: &str, value: &str) -> Option<Model> {
        let (base, level) = current.map_or(("", None), |model| {
            let (base, _, level) = model.split();
            (base, level)
        });
        match setting {
            "model" => self.with_level(value, level),
            "thought_level" => self
                .with_level(base, Some(value))
                .filter(|model| model.split().2 == Some(value)),
            _ => None,
        }
    }

    /// The model at a level, or at another one if it does not have that.
    pub fn with_level(&self, base: &str, level: Option<&str>) -> Option<Model> {
        let models = self.0.lock().unwrap();
        let of_base = || models.iter().filter(|model| model.split().0 == base);
        let at = |level: Option<&str>| of_base().find(|model| model.split().2 == level);
        at(level)
            .or_else(|| at(Some("high")))
            .or_else(|| of_base().next())
            .cloned()
    }

    /// The settings of a conversation, in the form agy's own server gives them.
    pub fn settings(&self, current: Option<&Model>, state: &State) -> Vec<Value> {
        let models = self.0.lock().unwrap();
        let (base, name, level) = match current {
            Some(model) => model.split(),
            None => ("", state.model.display_name.as_str(), None),
        };
        let mut bases: Vec<Value> = Vec::new();
        for model in models.iter() {
            let (id, name, _) = model.split();
            if !bases.iter().any(|base| base["value"] == id) {
                bases.push(json!({"value": id, "name": name}));
            }
        }
        if current.is_none() && !name.is_empty() {
            bases.insert(0, json!({"value": base, "name": name}));
        }
        let levels: Vec<Value> = LEVELS
            .iter()
            .filter(|(level, ..)| {
                models
                    .iter()
                    .any(|model| model.split().0 == base && model.split().2 == Some(level))
            })
            .map(|(level, _, name)| json!({"value": level, "name": name}))
            .collect();
        let mut settings = Vec::new();
        if !bases.is_empty() {
            settings.push(json!({
                "id": "model", "name": "Model", "category": "model",
                "type": "select", "currentValue": base, "options": bases
            }));
        }
        if let Some(level) = level {
            settings.push(json!({
                "id": "thought_level", "name": "Thinking Level", "category": "thought_level",
                "type": "select", "currentValue": level, "options": levels
            }));
        }
        let modes: Vec<Value> = MODES
            .iter()
            .map(|(mode, name)| json!({"value": mode, "name": name}))
            .collect();
        settings.push(json!({
            "id": "mode", "name": "Mode", "category": "mode",
            "type": "select", "currentValue": state.mode(), "options": modes
        }));
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-xhigh\tGemini Neon (XHigh)\ngemini-4-neon-low\tGemini Neon (Low)\ngemini-4-carbon-high\tGemini Carbon (High)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";

    fn models() -> Models {
        let file = std::env::temp_dir().join(format!("mansio-models-{}", uuid::Uuid::new_v4()));
        let models = Models::default();
        models.update(LIST, &file).unwrap();
        let again = Models::default();
        again.load(&file);
        std::fs::remove_file(file).unwrap();
        again
    }

    #[test]
    fn a_model_and_a_level_make_an_id() {
        let models = models();
        let neon = models.named("Gemini 4 Neon (High)").unwrap();
        assert_eq!(neon.id, "gemini-4-neon-high");
        assert_eq!(models.named("Gemini 5"), None);
        let id = |current: &Model, setting: &str, value: &str| {
            models
                .changed(Some(current), setting, value)
                .map(|model| model.id)
        };
        assert_eq!(
            id(&neon, "thought_level", "xhigh").as_deref(),
            Some("gemini-4-neon-xhigh")
        );
        assert_eq!(id(&neon, "thought_level", "medium"), None);
        let low = models.named("Gemini Neon (Low)").unwrap();
        assert_eq!(
            id(&low, "model", "gemini-4-carbon").as_deref(),
            Some("gemini-4-carbon-high"),
            "it has no such level"
        );
        assert_eq!(
            id(&low, "model", "gemini-pro-orchestrator").as_deref(),
            Some("gemini-pro-orchestrator")
        );
    }

    #[test]
    fn settings_name_what_is_used() {
        let models = models();
        let state = State {
            cycle_mode: "plan".into(),
            ..State::default()
        };
        let neon = models.named("Gemini Neon (Low)");
        let settings = models.settings(neon.as_ref(), &state);
        assert_eq!(settings[0]["currentValue"], "gemini-4-neon");
        assert_eq!(settings[0]["options"].as_array().unwrap().len(), 3);
        assert_eq!(settings[1]["currentValue"], "low");
        assert_eq!(settings[1]["options"].as_array().unwrap().len(), 3);
        assert_eq!(settings[2]["currentValue"], "plan");
        // No list yet, as the first time.
        let unknown = State {
            model: crate::state::Model {
                display_name: "Gemini Neon (Low)".into(),
            },
            ..State::default()
        };
        let settings = Models::default().settings(None, &unknown);
        assert_eq!(settings[0]["options"][0]["name"], "Gemini Neon (Low)");
        assert_eq!(settings.len(), 2);
    }
}
