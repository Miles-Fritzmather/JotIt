//! `agent/config.json`: user-editable runner configuration (design doc 6.1).

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use super::{atomic_write, AGENT_CONFIG_FILE};

pub const DEFAULT_MODELS: [&str; 3] = [
    "claude-agent/claude-opus-5",
    "openai/gpt-5.6-sol",
    "ollama/glm-5.2:cloud",
];

fn default_schedule_time() -> String {
    "01:00".into()
}
fn default_models() -> Vec<String> {
    DEFAULT_MODELS.iter().map(|m| m.to_string()).collect()
}
fn default_max_jobs() -> u32 {
    3
}
fn default_max_minutes() -> u32 {
    120
}
fn default_ideas_directory() -> String {
    "~/Code_Projects/Ideas".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_schedule_time")]
    pub schedule_time: String,
    #[serde(default = "default_models")]
    pub models: Vec<String>,
    #[serde(default = "default_max_jobs")]
    pub max_jobs_per_night: u32,
    #[serde(default = "default_max_minutes")]
    pub max_minutes_per_job: u32,
    #[serde(default = "default_ideas_directory")]
    pub ideas_directory: String,
    #[serde(default = "default_true")]
    pub push_to_git_hub: bool,
    #[serde(default = "default_true")]
    pub open_pull_request: bool,
    #[serde(default = "default_true")]
    pub escalate_on_give_up: bool,
    #[serde(default)]
    pub opencode_path: Option<String>,
    #[serde(default)]
    pub executable_path: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        serde_json::from_str("{}").expect("defaults")
    }
}

impl AgentConfig {
    pub fn load(agent_dir: &Path) -> AgentConfig {
        fs::read_to_string(agent_dir.join(AGENT_CONFIG_FILE))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, agent_dir: &Path) -> Result<(), String> {
        self.validate()?;
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        atomic_write(&agent_dir.join(AGENT_CONFIG_FILE), raw.as_bytes())
    }

    pub fn validate(&self) -> Result<(), String> {
        parse_schedule_time(&self.schedule_time)?;
        if self.models.iter().all(|m| m.trim().is_empty()) {
            return Err("At least one model is required".into());
        }
        if !(1..=20).contains(&self.max_jobs_per_night) {
            return Err("Max jobs per night must be between 1 and 20".into());
        }
        if !(10..=480).contains(&self.max_minutes_per_job) {
            return Err("Max minutes per job must be between 10 and 480".into());
        }
        if self.ideas_directory.trim().is_empty() {
            return Err("Ideas directory is required".into());
        }
        Ok(())
    }

    pub fn models(&self) -> Vec<String> {
        self.models
            .iter()
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .collect()
    }

    pub fn ideas_dir(&self) -> std::path::PathBuf {
        expand_tilde(&self.ideas_directory)
    }
}

/// "HH:MM" (24h) → (hour, minute).
pub fn parse_schedule_time(value: &str) -> Result<(u32, u32), String> {
    let err = || format!("Invalid schedule time '{value}', expected HH:MM");
    let (h, m) = value.trim().split_once(':').ok_or_else(err)?;
    let h: u32 = h.parse().map_err(|_| err())?;
    let m: u32 = m.parse().map_err(|_| err())?;
    if h > 23 || m > 59 {
        return Err(err());
    }
    Ok((h, m))
}

pub fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/"))
}

pub fn expand_tilde(value: &str) -> std::path::PathBuf {
    let value = value.trim();
    if value == "~" {
        return home_dir();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    std::path::PathBuf::from(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AgentConfig::load(dir.path());
        assert!(!cfg.enabled);
        assert_eq!(cfg.models.len(), 3);
        assert_eq!(cfg.schedule_time, "01:00");
        let mut changed = cfg.clone();
        changed.enabled = true;
        changed.models = vec!["a/b".into()];
        changed.save(dir.path()).unwrap();
        assert_eq!(AgentConfig::load(dir.path()), changed);
    }

    #[test]
    fn partial_file_gets_defaults() {
        let cfg: AgentConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(cfg.enabled);
        assert!(cfg.push_to_git_hub);
        assert_eq!(cfg.max_jobs_per_night, 3);
    }

    #[test]
    fn validation() {
        assert_eq!(parse_schedule_time("01:30"), Ok((1, 30)));
        assert!(parse_schedule_time("24:00").is_err());
        let cfg = AgentConfig {
            models: vec![" ".into()],
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn tilde_expansion() {
        let p = expand_tilde("~/Ideas");
        assert!(p.ends_with("Ideas"));
        assert!(!p.to_string_lossy().contains('~'));
    }
}
