//! `config.json` and `logs/state.json`, shared with the Python bot.
//!
//! Both files stay in the Python bot's format so either bot can run on the same data folder
//! (`%LOCALAPPDATA%\MelvorBot`). Typed views read what the Rust code uses; every key it does not
//! know is kept in `rest` and written back untouched (the Python bot once dropped keys on Save).

pub mod logfile;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the installed bot keeps its data: `%LOCALAPPDATA%\MelvorBot` (config.json, logs\state.json).
pub fn data_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("AppData/Local"));
    local.join("MelvorBot")
}

/// One rotation step, as `config.json` > `rotation` holds it. Unknown keys stay in `rest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub skill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// A number, `[min, max]` or 0 (stay); kept as JSON until the rotation is ported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Step {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

/// `config.json`. Only the fields the Rust code reads so far are typed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub rotation: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_seconds: Option<serde_json::Number>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// `logs/state.json`: what the bot learned and must survive restarts. Typed fields come per port step.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_build: Option<Value>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

pub fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

/// Write as the Python bot does (`json.dump(..., indent=2)`), through a temp file so a crash
/// never leaves half a file behind.
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keys_survive_a_round_trip() {
        let src = r#"{"rotation":[{"skill":"Mining","target":"best","minutes":[20,30],"until":1000}],
                     "tick_seconds":8,"thieving":{"min_success":50},"sell":{"keep_logs":250}}"#;
        let cfg: Config = serde_json::from_str(src).unwrap();
        assert_eq!(cfg.rotation[0].skill, "Mining");
        assert_eq!(cfg.rotation[0].rest["until"], 1000);
        let back: Value = serde_json::to_value(&cfg).unwrap();
        let orig: Value = serde_json::from_str(src).unwrap();
        assert_eq!(back, orig);
    }

    #[test]
    fn shipped_default_config_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config.default.json");
        let cfg: Config = load(&path).unwrap();
        assert!(!cfg.rotation.is_empty());
        let back = serde_json::to_value(&cfg).unwrap();
        let orig: Value = load(&path).unwrap();
        assert_eq!(back, orig, "a load + save must not change config.default.json");
    }
}
