use super::*;
use std::path::PathBuf;
type Levels = std::collections::HashMap<String, Vec<ReasoningEffort>>;
type Inventory = (Vec<String>, Levels);

fn codex_levels(text: &str) -> Levels {
    let mut map = Levels::new();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        for m in v["models"].as_array().into_iter().flatten() {
            if let (Some(id), Some(list)) = (
                m["slug"].as_str(),
                m["supported_reasoning_levels"].as_array(),
            ) {
                let levels = ReasoningEffort::ALL
                    .into_iter()
                    .filter(|e| list.iter().any(|item| item["effort"] == e.key()))
                    .collect();
                map.insert(id.into(), levels);
            }
        }
    }
    map
}
#[test]
fn codex_cache_filters_unknown_and_sorts_levels() {
    let cache = codex_levels(
        r#"{"models":[{"slug":"example","supported_reasoning_levels":[{"effort":"max"},{"effort":"persistent"},{"effort":"low"}]}]}"#,
    );
    assert_eq!(
        cache["example"],
        [ReasoningEffort::Low, ReasoningEffort::Max]
    );
}

#[derive(Default)]
pub(super) struct Cache {
    pub list: Vec<String>,
    pub custom: bool,
    pub codex_levels: Levels,
    pub rx: Option<Receiver<Inventory>>,
    pub attempted: bool,
    pub fallback: bool,
}
fn add(out: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 256
        && out.len() < 1024
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/@+".contains(c))
        && !out.iter().any(|x| x == id)
    {
        out.push(id.into())
    }
}
fn parse(p: Provider, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if p == Provider::Agy {
        for line in text.lines() {
            if let Some((id, _)) = line.split_once('\t') {
                add(&mut out, id)
            }
        }
    } else if let Ok(v) = serde_json::from_str::<Value>(text) {
        if let Some(model) = v["model"].as_str() {
            add(&mut out, model)
        }
        for m in v["models"]
            .as_array()
            .or_else(|| v["data"].as_array())
            .into_iter()
            .flatten()
        {
            if m["visibility"] == "hide"
                || (p == Provider::Gemini
                    && m["supportedGenerationMethods"]
                        .as_array()
                        .is_some_and(|a| !a.iter().any(|x| x == "generateContent")))
            {
                continue;
            }
            if let Some(id) = m["slug"]
                .as_str()
                .or_else(|| m["id"].as_str())
                .or_else(|| m["name"].as_str())
            {
                add(
                    &mut out,
                    if p == Provider::Gemini {
                        id.trim_start_matches("models/")
                    } else {
                        id
                    },
                )
            }
        }
    }
    out
}
fn detect(req: Request) -> Inventory {
    let p = req.provider;
    if p == Provider::Agy {
        return (
            parse(p, &cli::agy_models().unwrap_or_default()),
            Levels::new(),
        );
    }
    if !p.cli() {
        return (
            http::list_models(&req).map_or_else(Vec::new, |v| parse(p, &v.to_string())),
            Levels::new(),
        );
    }
    let codex = p == Provider::Codex;
    let root = std::env::var_os(if codex {
        "CODEX_HOME"
    } else {
        "CLAUDE_CONFIG_DIR"
    })
    .map(PathBuf::from)
    .unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(if codex {
            ".codex"
        } else {
            ".claude"
        })
    });
    if !root.is_absolute() {
        return Inventory::default();
    }
    let read = |file: &str| -> Option<String> {
        let path = root.join(file);
        if std::fs::metadata(&path).ok()?.len() > 4 * 1024 * 1024 {
            return None;
        }
        std::fs::read_to_string(path).ok()
    };
    let mut out = Vec::new();
    if codex {
        if let Ok(doc) = read("config.toml")
            .unwrap_or_default()
            .parse::<toml_edit::DocumentMut>()
        {
            if let Some(id) = doc.get("model").and_then(|x| x.as_str()) {
                add(&mut out, id)
            }
        }
    }
    let text = read(if codex {
        "models_cache.json"
    } else {
        "settings.json"
    })
    .unwrap_or_default();
    for id in parse(p, &text) {
        add(&mut out, &id)
    }
    (
        out,
        if codex {
            codex_levels(&text)
        } else {
            Levels::new()
        },
    )
}
pub(super) fn presets(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::Claude => &[
            "sonnet",
            "opus",
            "haiku",
            "claude-sonnet-5",
            "claude-opus-5",
            "claude-sonnet-4-6",
            "claude-opus-4-6",
            "claude-haiku-4-5",
        ],
        Provider::Codex => &["gpt-6.3-astra", "gpt-5.4", "gpt-5.3-codex"],
        Provider::Gemini => &["gemini-3.5-flash", "gemini-2.5-flash", "gemini-2.5-pro"],
        Provider::Anthropic => &[
            "claude-sonnet-5",
            "claude-opus-5",
            "claude-sonnet-4-6",
            "claude-opus-4-6",
            "claude-haiku-4-5",
        ],
        _ => &[],
    }
}
impl Chat {
    pub(super) fn refresh_models(&mut self, explicit: bool, ctx: &egui::Context) {
        self.refresh_models_using(explicit, ctx, |name| {
            std::env::var(name).unwrap_or_default()
        })
    }
    fn refresh_models_using(
        &mut self,
        explicit: bool,
        ctx: &egui::Context,
        env_key: impl FnOnce(&str) -> String,
    ) {
        let p = self.provider;
        let profile = &mut self.profiles[p as usize];
        if let Some(rx) = &profile.models.rx {
            let (mut list, levels) = match rx.try_recv() {
                Ok(list) => list,
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => Inventory::default(),
            };
            profile.models.fallback = list.is_empty();
            for id in presets(p) {
                add(&mut list, id)
            }
            if self.run.is_none() && !profile.models.custom && profile.model.is_empty() {
                profile.model = list.first().cloned().unwrap_or_default();
                if !profile.model.is_empty() {
                    self.consent = false
                }
            }
            profile.models.codex_levels = levels;
            profile.models.list = list;
            profile.models.rx = None;
            if self.run.is_none() {
                self.resolve_effort();
            }
        }
        let profile = &mut self.profiles[p as usize];
        if self.run.is_some() || (!explicit && profile.models.attempted) {
            return;
        }
        // Presets never require a remote lookup. Selecting agy can contact
        // its service, even though it runs as a CLI on this computer.
        if profile.models.list.is_empty() {
            profile.models.list = presets(p).iter().map(|s| s.to_string()).collect();
        }
        let before_consent = !explicit && !self.consent;
        if before_consent
            && !matches!(p, Provider::Codex | Provider::Claude)
            && !(p == Provider::Local && profile.base == p.base())
        {
            return;
        }
        let key = if profile.env {
            env_key(p.env())
        } else {
            profile.key.clone()
        };
        if before_consent && p == Provider::Local && !key.is_empty() {
            return;
        }
        if !p.cli() && p != Provider::Local && key.is_empty() {
            return;
        }
        let req = Request {
            effort: Some(ReasoningEffort::Low),
            provider: p,
            key,
            base: profile.base.trim_end_matches('/').into(),
            model: "list".into(),
            timeout: 10,
            prompt: String::new(),
            cli_config: None,
        };
        let (tx, rx) = mpsc::channel();
        profile.models.rx = Some(rx);
        profile.models.attempted = true;
        // Keep the real permission check and dispatch state in offline UI
        // tests. Only the actual I/O is replaced.
        #[cfg(not(test))]
        std::thread::spawn(move || {
            let _ = tx.send(detect(req));
        });
        #[cfg(test)]
        let _ = (tx.send(Inventory::default()), req);
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}
#[test]
fn provider_lists() {
    for (p, text, expected) in [
        (Provider::Agy, "banner\nid\tLabel\nid\tDuplicate", "id"),
        (Provider::Claude, r#"{"model":"opus"}"#, "opus"),
        (Provider::Codex, r#"{"models":[{"slug":"gpt-6"}]}"#, "gpt-6"),
        (
            Provider::Gemini,
            r#"{"models":[{"name":"models/flash"}]}"#,
            "flash",
        ),
        (
            Provider::Anthropic,
            r#"{"data":[{"id":"sonnet"}]}"#,
            "sonnet",
        ),
        (
            Provider::Local,
            r#"{"data":[{"id":"local:7b"}]}"#,
            "local:7b",
        ),
        (Provider::OpenAI, r#"{"data":[{"id":"test"}]}"#, "test"),
    ] {
        assert_eq!(parse(p, text), [expected])
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "reads installed CLI configuration and runs agy models"]
fn installed_model_inventory() {
    for provider in [Provider::Codex, Provider::Claude, Provider::Agy] {
        let inventory = detect(Request {
            provider,
            effort: None,
            key: String::new(),
            base: String::new(),
            model: String::new(),
            timeout: 10,
            prompt: String::new(),
            cli_config: None,
        });
        let raw = inventory.0.len();
        let mut chat = Chat::new();
        chat.provider = provider;
        let (tx, rx) = mpsc::channel();
        tx.send(inventory).unwrap();
        let cache = &mut chat.profiles[provider as usize].models;
        cache.rx = Some(rx);
        cache.attempted = true;
        chat.refresh_models(false, &egui::Context::default());
        let profile = &chat.profiles[provider as usize];
        let list = &profile.models.list;
        if provider == Provider::Agy {
            if let Some((family, _)) = effort::agy_variant(&list[0]) {
                let low = format!("{family}-low");
                if list.contains(&low) {
                    assert_eq!(profile.model, low);
                }
            }
        }
        println!(
            "{} detected {} with presets {} default {}",
            provider.title(),
            raw,
            list.len(),
            profile.model
        );
        assert!(!list.is_empty());
    }
}

#[test]
fn automatic_model_lookup_requires_consent_except_offline_and_keyless_default_local() {
    let ctx = egui::Context::default();
    for p in Provider::ALL {
        for explicit in [false, true] {
            for consent in [false, true] {
                let mut c = Chat::new();
                c.provider = p;
                c.consent = consent;
                c.profiles[p as usize].key = "fixture-key".into();
                c.refresh_models(explicit, &ctx);
                let cache = &c.profiles[p as usize].models;
                let expected =
                    explicit || consent || matches!(p, Provider::Codex | Provider::Claude);
                assert_eq!(
                    cache.attempted,
                    expected,
                    "{} explicit={explicit} consent={consent}",
                    p.title()
                );
                assert_eq!(cache.rx.is_some(), expected);
                assert_eq!(c.consent, consent);
                if !presets(p).is_empty() {
                    assert!(!cache.list.is_empty())
                }
            }
        }
    }
    for (base, expected) in [
        (Provider::Local.base(), true),
        ("http://localhost:11434/v1", false),
    ] {
        let mut c = Chat::new();
        c.provider = Provider::Local;
        c.profiles[Provider::Local as usize].base = base.into();
        c.refresh_models(false, &ctx);
        assert_eq!(
            c.profiles[Provider::Local as usize].models.attempted,
            expected
        );
    }
}

#[test]
fn environment_toggle_does_not_read_or_send_cloud_keys_before_consent() {
    let ctx = egui::Context::default();
    for p in [Provider::OpenAI, Provider::Gemini, Provider::Anthropic] {
        let mut c = Chat::new();
        c.provider = p;
        c.profiles[p as usize].env = true;
        c.refresh_models_using(false, &ctx, |_| {
            panic!("credential requested without consent")
        });
        assert!(!c.profiles[p as usize].models.attempted);
        c.consent = true;
        c.refresh_models_using(false, &ctx, |_| "key-canary".into());
        assert!(c.profiles[p as usize].models.attempted);
    }
    let mut local = Chat::new();
    local.provider = Provider::Local;
    local.profiles[Provider::Local as usize].env = true;
    local.refresh_models_using(false, &ctx, |_| "key-canary".into());
    assert!(!local.profiles[Provider::Local as usize].models.attempted);
}
