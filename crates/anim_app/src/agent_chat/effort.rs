use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReasoningEffort {
    #[default]
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl ReasoningEffort {
    pub(super) const ALL: [Self; 6] = [
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
        Self::Ultra,
    ];

    pub(super) fn key(self) -> &'static str {
        ["low", "medium", "high", "xhigh", "max", "ultra"][self as usize]
    }
    pub(super) fn title(self) -> &'static str {
        t(
            ["낮음", "보통", "높음", "매우 높음", "최대", "울트라"][self as usize],
            ["Low", "Medium", "High", "Extra high", "Max", "Ultra"][self as usize],
        )
    }
    pub(super) fn nearest(self, available: &[Self]) -> Option<Self> {
        available
            .iter()
            .copied()
            .min_by_key(|e| (*e as usize).abs_diff(self as usize))
    }
}

pub(super) fn agy_variant(id: &str) -> Option<(&str, ReasoningEffort)> {
    let (family, key) = id.rsplit_once('-')?;
    Some((
        family,
        ReasoningEffort::ALL.into_iter().find(|e| e.key() == key)?,
    ))
}

pub(super) fn adaptive(id: &str) -> bool {
    [
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-fable",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
}
impl Profile {
    pub(super) fn levels(&self, p: Provider) -> Vec<ReasoningEffort> {
        use ReasoningEffort::*;
        let id = self.model.trim();
        let max = match p {
            Provider::Codex => {
                if let Some(levels) = self.models.codex_levels.get(id) {
                    return levels.clone();
                }
                if id.starts_with("gpt-6") && !id.contains("luna") {
                    Ultra
                } else if id.contains("luna") || id == "gpt-reserve" {
                    Max
                } else if id.starts_with("gpt-5.1") || id == "gpt-5" {
                    High
                } else {
                    XHigh
                }
            }
            Provider::Claude
                if id == "haiku"
                    || id.starts_with("claude-haiku-4")
                    || id.starts_with("claude-3") =>
            {
                return vec![]
            }
            Provider::Claude if id.contains("-4-6") => return vec![Low, Medium, High, Max],
            Provider::Claude if id.contains("-4-5") => High,
            Provider::Claude => Max,
            Provider::Agy => {
                if let Some((family, selected)) = agy_variant(id) {
                    if self.models.custom {
                        return vec![selected.min(Max)];
                    }
                    let mut levels = Vec::new();
                    for candidate in &self.models.list {
                        if let Some((other, e)) = agy_variant(candidate) {
                            if other == family {
                                levels.push(e.min(Max));
                            }
                        }
                    }
                    if levels.is_empty() {
                        levels.push(selected.min(Max))
                    }
                    levels.sort_unstable();
                    levels.dedup();
                    return levels;
                }
                Max
            }
            Provider::Local | Provider::OpenAI => High,
            Provider::Gemini if id.starts_with("gemini-3-pro") => return vec![Low, High],
            Provider::Gemini if id.contains("image") || id.contains("audio") => return vec![],
            Provider::Gemini
                if [
                    "gemini-2.5-pro",
                    "gemini-2.5-flash",
                    "gemini-4-neon",
                    "gemini-4-hydrogen",
                    "gemini-helium",
                ]
                .iter()
                .any(|s| id.starts_with(s)) =>
            {
                XHigh
            }
            Provider::Gemini
                if id.starts_with("gemini-3")
                    || id.starts_with("gemini-4-carbon")
                    || id.starts_with("gemini-4-argon") =>
            {
                High
            }
            Provider::Gemini => return vec![],
            Provider::Anthropic if adaptive(id) => Max,
            Provider::Anthropic
                if id.starts_with("claude-3-5")
                    || id.starts_with("claude-3-haiku")
                    || id.starts_with("claude-3-opus") =>
            {
                return vec![]
            }
            Provider::Anthropic => XHigh,
        };
        ReasoningEffort::ALL[..=max as usize].to_vec()
    }
}

impl Chat {
    // Preserve the user's preferred level when changing to a more limited model.
    pub(super) fn resolve_effort(&mut self) -> Option<ReasoningEffort> {
        let p = &mut self.profiles[self.provider as usize];
        let effort = self.effort.nearest(&p.levels(self.provider))?;
        if self.provider == Provider::Agy && !p.models.custom {
            if let Some((family, _)) = agy_variant(p.model.trim()) {
                let id = format!("{family}-{}", effort.key());
                if p.model != id && p.models.list.contains(&id) {
                    p.model = id;
                    self.consent = false;
                }
            }
        }
        Some(effort)
    }
}
#[test]
fn ordered_effort_and_model_limits() {
    use ReasoningEffort::*;
    assert_eq!(ReasoningEffort::default(), Low);
    assert_eq!(
        ReasoningEffort::ALL.map(|e| e.key()),
        ["low", "medium", "high", "xhigh", "max", "ultra"]
    );
    let mut c = Chat::new();
    c.provider = Provider::Agy;
    let i = Provider::Agy as usize;
    let p = &mut c.profiles[i];
    p.models.list = [
        "gemini-4-neon-high",
        "gemini-4-carbon-xhigh",
        "gemini-4-neon-low",
    ]
    .map(String::from)
    .to_vec();
    p.model = p.models.list[0].clone();
    assert_eq!(c.resolve_effort(), Some(Low));
    assert_eq!(c.profiles[i].model, "gemini-4-neon-low");
    c.effort = Ultra;
    assert_eq!(c.resolve_effort(), Some(High));
    assert_eq!(c.profiles[i].model, "gemini-4-neon-high");
    for (p, id, want) in [
        (Provider::Codex, "gpt-6.3-astra", Some(Ultra)),
        (Provider::Claude, "opus", Some(Max)),
        (Provider::Claude, "haiku", None),
        (Provider::Agy, "custom", Some(Max)),
        (Provider::Gemini, "gemini-2.0-flash", None),
        (Provider::Gemini, "gemini-4-argon", Some(High)),
        (Provider::Local, "local", Some(High)),
    ] {
        c.provider = p;
        c.profiles[p as usize].model = id.into();
        assert_eq!(c.resolve_effort(), want);
    }
}
