//! What the companion remembers: its settings (`settings.json`) and the API
//! keys the brain gets (`keys.env`, readable by this user only), both in
//! `~/.config/freefall-live/`.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `dry-run` shows what it would do; `background` works inside `app`;
    /// `drive` uses the keyboard and mouse on the whole screen.
    pub mode: String,
    /// The user allowed keyboard and mouse control (drive mode) in Settings.
    pub drive_allowed: bool,
    /// Steps the brain asks about first (typing that presses Return, a
    /// send) run without the "Allow this step?" question.
    pub allow_all: bool,
    /// The Gemini Live model (`gemini-live-1`); empty: the brain's default.
    pub live_model: String,
    /// The app Background mode works in, for example `firefox`.
    pub app: String,
    /// The model for typed requests (`provider:model`); empty: picked from
    /// the keys.
    pub planner: String,
    /// Where the drop sits: its distance from the bottom-right corner.
    pub right: i32,
    pub bottom: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: "dry-run".into(),
            drive_allowed: false,
            allow_all: false,
            live_model: String::new(),
            app: String::new(),
            planner: String::new(),
            right: 24,
            bottom: 24,
        }
    }
}

/// A run with these settings only plans and shows its steps: it changes
/// nothing on screen (see engine::start, which picks the mode the same way).
pub fn plans_only(s: &Settings) -> bool {
    let background = s.mode == "background" && !s.app.trim().is_empty();
    let drive = s.mode == "drive" && s.drive_allowed;
    !(background || drive)
}

/// The keys Settings offers: environment name and what it is called.
pub const KEYS: [(&str, &str); 6] = [
    ("GEMINI_API_KEY", "Gemini (Live mode)"),
    ("OPENROUTER_API_KEY", "OpenRouter"),
    ("OPENAI_API_KEY", "OpenAI"),
    ("ANTHROPIC_API_KEY", "Anthropic"),
    ("ZAI_API_KEY", "Z.AI"),
    ("NVIDIA_API_KEY", "NVIDIA NIM"),
];

pub fn dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("freefall-live")
}

pub fn load() -> Settings {
    std::fs::read_to_string(dir().join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) -> Result<(), String> {
    private_dir()?;
    let text = serde_json::to_string_pretty(s).expect("settings serialize");
    std::fs::write(dir().join("settings.json"), text).map_err(|e| format!("cannot save Settings: {e}"))
}

/// `KEY=value` lines; quotes around the value are dropped.
pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            let v = v
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .or_else(|| v.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
                .unwrap_or(v);
            if !v.is_empty() {
                out.insert(k.trim().to_string(), v.to_string());
            }
        }
    }
    out
}

/// The saved keys; a Gemini key the terminal launcher saved
/// (`gemini.env`) counts too, and so does one already in the environment.
pub fn load_keys() -> BTreeMap<String, String> {
    let mut keys = std::fs::read_to_string(dir().join("keys.env"))
        .map(|t| parse_env(&t))
        .unwrap_or_default();
    if let Ok(t) = std::fs::read_to_string(dir().join("gemini.env")) {
        for (k, v) in parse_env(&t) {
            keys.entry(k).or_insert(v);
        }
    }
    for (name, _) in KEYS {
        if let Ok(v) = std::env::var(name)
            && !v.is_empty()
        {
            keys.entry(name.to_string()).or_insert(v);
        }
    }
    keys
}

pub fn save_keys(keys: &BTreeMap<String, String>) -> Result<(), String> {
    private_dir()?;
    let mut text = String::from("# Freefall Live: API keys the brain gets. Only you can read this file.\n");
    for (k, v) in keys {
        if !v.is_empty() {
            text.push_str(&format!("{k}={v}\n"));
        }
    }
    let path = dir().join("keys.env");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("cannot save the keys: {e}"))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    f.write_all(text.as_bytes())
        .map_err(|e| format!("cannot save the keys: {e}"))
}

fn private_dir() -> Result<(), String> {
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
    Ok(())
}

/// The model for typed requests: the one chosen in Settings, else one for
/// the first key saved (OpenRouter keeps the brain's own default).
pub fn planner(s: &Settings, keys: &BTreeMap<String, String>) -> Option<String> {
    if !s.planner.trim().is_empty() {
        return Some(s.planner.trim().to_string());
    }
    // Gemini first: Live needs that key anyway, so it is the one known to
    // be set up. OpenRouter last, with the brain's own default model.
    let has = |k: &str| keys.get(k).is_some_and(|v| !v.is_empty());
    if has("GEMINI_API_KEY") {
        Some("gemini:gemini-3.1-flash-lite".into())
    } else if has("ANTHROPIC_API_KEY") {
        Some("anthropic:claude-haiku-5-5".into())
    } else if has("OPENAI_API_KEY") {
        Some("openai:gpt-6-luna".into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_lines_with_quotes_and_exports() {
        let k = parse_env("# c\nGEMINI_API_KEY=abc\nexport OPENAI_API_KEY='x y'\nEMPTY=\nB=\"q\"\n");
        assert_eq!(k.get("GEMINI_API_KEY").unwrap(), "abc");
        assert_eq!(k.get("OPENAI_API_KEY").unwrap(), "x y");
        assert_eq!(k.get("B").unwrap(), "q");
        assert!(!k.contains_key("EMPTY"));
    }

    #[test]
    fn the_planner_follows_the_keys() {
        let s = Settings::default();
        let mut keys = BTreeMap::new();
        assert_eq!(planner(&s, &keys), None);
        keys.insert("GEMINI_API_KEY".to_string(), "k".to_string());
        assert_eq!(planner(&s, &keys).as_deref(), Some("gemini:gemini-3.1-flash-lite"));
        keys.insert("OPENROUTER_API_KEY".to_string(), "k".to_string());
        assert_eq!(
            planner(&s, &keys).as_deref(),
            Some("gemini:gemini-3.1-flash-lite"),
            "Gemini before OpenRouter"
        );
        keys.remove("GEMINI_API_KEY");
        assert_eq!(planner(&s, &keys), None, "OpenRouter keeps the brain's default");
        let chosen = Settings {
            planner: "openai:gpt-6-luna".into(),
            ..Settings::default()
        };
        assert_eq!(planner(&chosen, &keys).as_deref(), Some("openai:gpt-6-luna"));
    }
}
