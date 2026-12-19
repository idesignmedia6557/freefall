//! The models each provider offers, read from its own model list with the
//! key the user entered. `curl` makes the request; the key goes to it on
//! standard input, never on its command line (which other users can read).

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

/// A provider Settings knows: its key, the brain's prefix, and where to get a key.
pub struct Provider {
    pub key: &'static str,
    pub prefix: &'static str,
    pub name: &'static str,
    pub get_key: &'static str,
    pub get_key_label: &'static str,
}

pub const PROVIDERS: [Provider; 6] = [
    Provider {
        key: "GEMINI_API_KEY",
        prefix: "gemini",
        name: "Gemini",
        get_key: "https://aistudio.google.com/apikey",
        get_key_label: "Get a key",
    },
    Provider {
        key: "ANTHROPIC_API_KEY",
        prefix: "anthropic",
        name: "Anthropic (Claude)",
        get_key: "https://console.anthropic.com/settings/keys",
        get_key_label: "Sign in to get a key",
    },
    Provider {
        key: "OPENAI_API_KEY",
        prefix: "openai",
        name: "OpenAI",
        get_key: "https://platform.openai.com/api-keys",
        get_key_label: "Get a key",
    },
    Provider {
        key: "OPENROUTER_API_KEY",
        prefix: "openrouter",
        name: "OpenRouter",
        get_key: "https://openrouter.ai/keys",
        get_key_label: "Get a key",
    },
    Provider {
        key: "ZAI_API_KEY",
        prefix: "zai",
        name: "Z.AI (GLM)",
        get_key: "https://z.ai/manage-apikey/apikey-list",
        get_key_label: "Get a key",
    },
    Provider {
        key: "NVIDIA_API_KEY",
        prefix: "nvidia",
        name: "NVIDIA NIM",
        get_key: "https://build.nvidia.com/settings/api-keys",
        get_key_label: "Get a key",
    },
];

pub fn provider(prefix: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.prefix == prefix)
}

/// One model: the id the brain takes after `prefix:`, and a name to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub label: String,
}

/// What a list is for: typed requests (reads screenshots), or Gemini Live.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Use {
    Typed,
    Live,
}

/// Fetch `prefix`'s models with `key`. Blocking: call it off the UI thread.
pub fn fetch(prefix: &str, key: &str, what: Use) -> Result<Vec<Model>, String> {
    let key = key.trim();
    if key.is_empty() || key.contains(['\n', '\r', '"', '\\']) {
        return Err("that key does not look right".into());
    }
    let (url, headers): (&str, Vec<String>) = match prefix {
        "anthropic" => (
            "https://api.anthropic.com/v1/models?limit=1000",
            vec![format!("x-api-key: {key}"), "anthropic-version: 2023-06-01".into()],
        ),
        "openai" => (
            "https://api.openai.com/v1/models",
            vec![format!("Authorization: Bearer {key}")],
        ),
        "gemini" => (
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000",
            vec![format!("x-goog-api-key: {key}")],
        ),
        "openrouter" => (
            "https://openrouter.ai/api/v1/models",
            vec![format!("Authorization: Bearer {key}")],
        ),
        "zai" => (
            "https://api.z.ai/api/paas/v4/models",
            vec![format!("Authorization: Bearer {key}")],
        ),
        "nvidia" => (
            "https://integrate.api.nvidia.com/v1/models",
            vec![format!("Authorization: Bearer {key}")],
        ),
        other => return Err(format!("no model list for {other}")),
    };
    let body = curl(url, &headers)?;
    let json: Value =
        serde_json::from_str(&body).map_err(|_| "the provider sent something other than a model list".to_string())?;
    if let Some(err) = json.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or(err.as_str())
            .unwrap_or("the key was refused");
        return Err(msg.chars().take(160).collect());
    }
    let mut models = parse(prefix, &json, what);
    models.sort_by_key(|m| m.label.to_lowercase());
    models.dedup_by(|a, b| a.id == b.id);
    if models.is_empty() {
        return Err("no models came back for this key".into());
    }
    Ok(models)
}

fn curl(url: &str, headers: &[String]) -> Result<String, String> {
    // curl's config, read from standard input: the URL and the headers.
    let mut config = format!("url = \"{url}\"\n");
    for h in headers {
        config.push_str(&format!("header = \"{h}\"\n"));
    }
    let mut child = Command::new("curl")
        .args(["--silent", "--show-error", "--max-time", "20", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl ({e}): type the model's name instead"))?;
    child
        .stdin
        .take()
        .ok_or("curl has no input")?
        .write_all(config.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "could not reach the provider: {}",
            err.trim().trim_start_matches("curl: ")
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn str_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// The models in a provider's list answer that can do `what`.
pub fn parse(prefix: &str, json: &Value, what: Use) -> Vec<Model> {
    let empty = Vec::new();
    let items = json
        .get("data")
        .or_else(|| json.get("models"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let mut out = Vec::new();
    for m in items {
        let model = match prefix {
            "gemini" => {
                let Some(id) = str_of(m, "name").map(|n| n.trim_start_matches("models/")) else {
                    continue;
                };
                let methods: Vec<&str> = m
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let fits = match what {
                    Use::Typed => {
                        methods.contains(&"generateContent") && !id.contains("embedding") && !id.contains("tts")
                    }
                    Use::Live => live_agent(id, &methods),
                };
                if !fits {
                    continue;
                }
                let label = str_of(m, "displayName").unwrap_or(id);
                Model {
                    id: id.into(),
                    label: format!("{label} ({id})"),
                }
            }
            "anthropic" => {
                let Some(id) = str_of(m, "id") else { continue };
                let label = str_of(m, "display_name").unwrap_or(id);
                Model {
                    id: id.into(),
                    label: format!("{label} ({id})"),
                }
            }
            "openai" => {
                let Some(id) = str_of(m, "id") else { continue };
                // Chat models only: no audio, speech, image, embedding or moderation models.
                let chat = (id.starts_with("gpt-") || id.starts_with("chatgpt") || id.starts_with('o'))
                    && ![
                        "audio",
                        "realtime",
                        "tts",
                        "transcribe",
                        "image",
                        "embedding",
                        "moderation",
                        "search",
                        "dall-e",
                        "whisper",
                    ]
                    .iter()
                    .any(|w| id.contains(w));
                if !chat {
                    continue;
                }
                Model {
                    id: id.into(),
                    label: id.into(),
                }
            }
            "openrouter" => {
                let Some(id) = str_of(m, "id") else { continue };
                // Freefall sends screenshots: models that read images only.
                let sees = m
                    .pointer("/architecture/input_modalities")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x == "image"));
                if !sees {
                    continue;
                }
                let label = str_of(m, "name").unwrap_or(id);
                Model {
                    id: id.into(),
                    label: format!("{label} ({id})"),
                }
            }
            // Neither list says which models read images: GLM-V names end
            // their version with "v" (glm-4.6v, glm-4.5v-flash); NVIDIA's
            // vision models name it (vl, vision, omni) or are known to.
            "zai" | "nvidia" => {
                let Some(id) = str_of(m, "id") else { continue };
                if !reads_images(prefix, id) {
                    continue;
                }
                Model {
                    id: id.into(),
                    label: id.into(),
                }
            }
            _ => continue,
        };
        if what == Use::Live && prefix != "gemini" {
            continue;
        }
        out.push(model);
    }
    out
}

/// Whether a Gemini model can run Live (hear, see and act). gemini-live-1
/// and gemini-live-duplex-1 list no methods (they speak a newer protocol);
/// transcription, translation and robotics models stream but cannot act.
fn live_agent(id: &str, methods: &[&str]) -> bool {
    let not_agents = ["transcribe", "translate", "robotics", "embedding", "tts"];
    if not_agents.iter().any(|w| id.contains(w)) {
        return false;
    }
    id.starts_with("gemini-live-") || methods.contains(&"bidiGenerateContent")
}

/// Whether a Z.AI or NVIDIA model id names a model that reads screenshots.
fn reads_images(prefix: &str, id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    let name = id.rsplit('/').next().unwrap_or(&id);
    if prefix == "zai" {
        // glm-4.6v, glm-4.5v, glm-4.6v-flash
        return name.split('-').any(|p| {
            p.len() > 1 && p.ends_with('v') && p[..p.len() - 1].chars().all(|c| c.is_ascii_digit() || c == '.')
        });
    }
    let not_chat = [
        "embed", "retriev", "rerank", "reward", "guard", "safety", "pii", "parse", "ocr",
    ];
    if not_chat.iter().any(|w| name.contains(w)) {
        return false;
    }
    let vision = [
        "-vl",
        "vl-",
        "vision",
        "omni",
        "multimodal",
        "gemma-3",
        "llama-4",
        "kimi",
    ];
    vision.iter().any(|w| name.contains(w)) || name.ends_with("vl")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_list_keeps_the_models_that_fit() {
        let gemini = json!({"models": [
            {"name": "models/gemini-3.1-flash-lite", "displayName": "Gemini 3.1 Flash-Lite", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-live-1", "displayName": "Gemini Live", "supportedGenerationMethods": []},
            {"name": "models/gemini-4-live", "displayName": "Gemini 4 Live", "supportedGenerationMethods": ["bidiGenerateContent"]},
            {"name": "models/gemini-transcribe-live-1", "supportedGenerationMethods": ["bidiGenerateContent"]},
            {"name": "models/gemini-4-live-translate", "supportedGenerationMethods": ["bidiGenerateContent"]},
            {"name": "models/text-embedding-5", "supportedGenerationMethods": ["embedContent"]}
        ]});
        let typed = parse("gemini", &gemini, Use::Typed);
        assert_eq!(typed.len(), 1);
        assert_eq!(typed[0].id, "gemini-3.1-flash-lite");
        assert_eq!(typed[0].label, "Gemini 3.1 Flash-Lite (gemini-3.1-flash-lite)");
        let live = parse("gemini", &gemini, Use::Live);
        assert_eq!(
            live.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gemini-live-1", "gemini-4-live"]
        );

        let anthropic =
            json!({"data": [{"id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5", "type": "model"}]});
        assert_eq!(
            parse("anthropic", &anthropic, Use::Typed)[0].label,
            "Claude Haiku 5.5 (claude-haiku-5-5)"
        );
        assert!(
            parse("anthropic", &anthropic, Use::Live).is_empty(),
            "Live is Gemini only"
        );

        let openai = json!({"data": [{"id": "gpt-6-luna"}, {"id": "gpt-4o-mini-transcribe"}, {"id": "text-embedding-3-small"}, {"id": "o5"}]});
        let ids: Vec<String> = parse("openai", &openai, Use::Typed).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["gpt-6-luna", "o5"]);

        let openrouter = json!({"data": [
            {"id": "anthropic/claude-haiku-5.5", "name": "Claude Haiku 5.5", "architecture": {"input_modalities": ["text", "image"]}},
            {"id": "some/text-only", "name": "Text", "architecture": {"input_modalities": ["text"]}}
        ]});
        let ids: Vec<String> = parse("openrouter", &openrouter, Use::Typed)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["anthropic/claude-haiku-5.5"]);

        let zai =
            json!({"data": [{"id": "glm-4.6"}, {"id": "glm-4.6v"}, {"id": "glm-4.5v-flash"}, {"id": "glm-4-32b"}]});
        let ids: Vec<String> = parse("zai", &zai, Use::Typed).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["glm-4.6v", "glm-4.5v-flash"]);

        let nvidia = json!({"data": [
            {"id": "nvidia/nemotron-3.5-super-vl-120b-a12b"}, {"id": "google/gemma-3-12b-it"},
            {"id": "nvidia/llama-3.2-nemoretriever-1b-vlm-embed-v1"}, {"id": "bigcode/starcoder2-15b"},
            {"id": "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning"}, {"id": "fastino/gliner2-pii"}
        ]});
        let ids: Vec<String> = parse("nvidia", &nvidia, Use::Typed).into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            [
                "nvidia/nemotron-3.5-super-vl-120b-a12b",
                "google/gemma-3-12b-it",
                "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning"
            ]
        );
        assert!(parse("nvidia", &nvidia, Use::Live).is_empty(), "Live is Gemini only");
    }

    /// With the keys saved in Settings: `cargo test -- --ignored lists_with_saved`.
    /// Prints counts and a few ids, never the keys.
    #[test]
    #[ignore]
    fn lists_with_saved_keys() {
        let keys = crate::settings::load_keys();
        for p in &PROVIDERS {
            let Some(key) = keys.get(p.key) else { continue };
            for what in [Use::Typed, Use::Live] {
                if what == Use::Live && p.prefix != "gemini" {
                    continue;
                }
                match fetch(p.prefix, key, what) {
                    Ok(list) => eprintln!(
                        "{} {:?}: {} models, e.g. {:?}",
                        p.prefix,
                        what,
                        list.len(),
                        list.iter().take(3).map(|m| &m.id).collect::<Vec<_>>()
                    ),
                    Err(e) => eprintln!("{} {:?}: error {e}", p.prefix, what),
                }
            }
        }
    }

    #[test]
    fn keys_that_could_break_the_request_are_refused() {
        for bad in ["", "  ", "abc\ndef", "a\"b", "a\\b"] {
            assert!(fetch("gemini", bad, Use::Typed).is_err(), "{bad:?}");
        }
        assert!(fetch("nobody", "k", Use::Typed).is_err());
        assert_eq!(provider("anthropic").unwrap().get_key_label, "Sign in to get a key");
    }
}
