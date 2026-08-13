//! Persist UI / API settings between launches.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::metashape_worker::{FilterMode, QualityPreset};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub input_dir: String,
    pub output_path: String,
    pub quality: QualityPreset,
    pub filter: FilterMode,
    pub use_gpu: bool,
    pub cpu_enable: bool,
    pub api_port: u16,
    #[serde(default)]
    pub models: Vec<crate::library::ModelEntry>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            input_dir: String::new(),
            output_path: String::new(),
            quality: QualityPreset::Medium,
            filter: FilterMode::Mild,
            use_gpu: true,
            cpu_enable: false,
            api_port: 8787,
            models: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn path() -> PathBuf {
        if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
            return PathBuf::from(manifest_dir).join("settings.json");
        }
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("settings.json")))
            .unwrap_or_else(|| PathBuf::from("settings.json"))
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut settings = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        crate::library::prune_missing(&mut settings.models);
        crate::library::discover_into(&mut settings.models, &settings.output_path);
        settings
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("save settings: {e}"))
    }
}
