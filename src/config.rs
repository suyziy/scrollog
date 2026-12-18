use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_api_key_env() -> String {
    "SCROLLOG_EMBEDDING_API_KEY".to_string()
}
fn default_chunk_chars() -> usize {
    800
}
fn default_overlap_chars() -> usize {
    120
}
fn default_batch_size() -> usize {
    16
}
fn default_provider() -> String {
    "openai".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct SemanticConfig {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// Optional direct API key. Prefer leaving this empty and using api_key_env.
    pub api_key: String,
    pub api_key_env: String,
    pub chunk_chars: usize,
    pub overlap_chars: usize,
    pub batch_size: usize,
}

impl Default for SemanticConfig {
    fn default() -> Self {
        SemanticConfig {
            enabled: false,
            provider: default_provider(),
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            api_key_env: default_api_key_env(),
            chunk_chars: default_chunk_chars(),
            overlap_chars: default_overlap_chars(),
            batch_size: default_batch_size(),
        }
    }
}

impl SemanticConfig {
    pub fn effective_provider(&self) -> &str {
        let p = self.provider.trim().to_ascii_lowercase();
        if p == "ollama" { "ollama" } else { "openai" }
    }
    pub fn effective_base_url(&self) -> String {
        let raw = self.base_url.trim().trim_end_matches('/');
        if !raw.is_empty() {
            return raw.to_string();
        }
        if self.effective_provider() == "ollama" {
            "http://127.0.0.1:11434".to_string()
        } else {
            "https://api.openai.com/v1".to_string()
        }
    }
    pub fn effective_model(&self) -> String {
        let m = self.model.trim();
        if !m.is_empty() {
            return m.to_string();
        }
        if self.effective_provider() == "ollama" {
            "nomic-embed-text".to_string()
        } else {
            "text-embedding-3-small".to_string()
        }
    }
    pub fn resolve_api_key(&self) -> Option<String> {
        if !self.api_key.trim().is_empty() {
            return Some(self.api_key.trim().to_string());
        }
        let env_name = self.api_key_env.trim();
        if !env_name.is_empty() {
            if let Ok(v) = std::env::var(env_name) {
                if !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
        None
    }
    /// Ready means the user enabled semantic search and a provider/model pair is configured.
    pub fn is_ready(&self) -> bool {
        self.enabled && !self.effective_model().is_empty() && !self.effective_base_url().is_empty()
    }
    pub fn sanitized(&self) -> SemanticConfig {
        let mut c = self.clone();
        if !c.api_key.is_empty() {
            c.api_key = String::new();
        }
        c
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub semantic: SemanticConfig,
    pub sync_interval_minutes: u32,
    pub close_to_tray: bool,
    pub autostart: bool,
    pub default_sort: String,
    /// Agent ids the user chose to read. None = not chosen yet (first run);
    /// Some([]) = explicitly chose to read none.
    pub selected_sources: Option<Vec<String>>,
    /// Last effective UI theme ("light" / "dark"), used to paint the window
    /// background before the frontend loads.
    pub theme: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            semantic: SemanticConfig::default(),
            sync_interval_minutes: 30,
            close_to_tray: true,
            autostart: false,
            default_sort: "relevance".to_string(),
            selected_sources: None,
            theme: None,
        }
    }
}

impl AppConfig {
    pub fn selected_sources(&self) -> Vec<String> {
        self.selected_sources.clone().unwrap_or_default()
    }
    pub fn source_enabled(&self, id: &str) -> bool {
        self.selected_sources
            .as_ref()
            .map(|v| v.iter().any(|s| s == id))
            .unwrap_or(false)
    }
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("SCROLLOG_CONFIG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    crate::util::home_dir().join(".scrollog").join("config.json")
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<AppConfig>(super::util::_strip_bom(&text)).unwrap_or_default(),
        Err(_) => AppConfig::default(),
    }
}

pub fn save_config(cfg: &AppConfig) -> Result<()> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(cfg)?;
    std::fs::write(&path, text).with_context(|| format!("cannot write config: {}", path.display()))?;
    Ok(())
}
