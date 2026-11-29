//! `…-latest` aliases for agent models: `claude-opus-latest` is the newest `claude-opus-N-N`
//! the agent offers, `gemini-neon-latest` the newest `gemini-N-neon`.
//!
//! A model's family is its name without the version parts (`-`-separated parts made of digits
//! and dots: `4`, `3.8`, `5`); its alias is the family plus `-latest`. Names without a version
//! part (`gpt-oss-120b-medium`) have no alias. The newest is the one with the greatest version
//! numbers, compared part by part.

/// What every alias ends with.
pub const LATEST: &str = "-latest";

fn version_part(part: &str) -> Option<Vec<u32>> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    part.split('.').map(|n| n.parse().ok()).collect()
}

/// The alias of `model` and its version numbers; `None` without a version part.
pub fn family(model: &str) -> Option<(String, Vec<u32>)> {
    let mut name = Vec::new();
    let mut version = Vec::new();
    for part in model.split('-') {
        match version_part(part) {
            Some(v) => version.extend(v),
            None => name.push(part),
        }
    }
    if version.is_empty() || name.is_empty() {
        return None;
    }
    Some((format!("{}{LATEST}", name.join("-")), version))
}

/// Whether `model` is a `…-latest` alias.
pub fn is_alias(model: &str) -> bool {
    model.ends_with(LATEST)
}

/// The model `wanted` names among `available`: itself unless it is an alias, else the newest
/// model of its family (`None` when the agent offers none).
pub fn resolve<'a>(wanted: &str, available: impl IntoIterator<Item = &'a str>) -> Option<String> {
    if !is_alias(wanted) {
        return Some(wanted.to_owned());
    }
    available
        .into_iter()
        .filter_map(|m| {
            family(m)
                .filter(|(alias, _)| alias == wanted)
                .map(|(_, v)| (v, m))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, m)| m.to_owned())
}

/// Every alias the `available` models make, each with the model it resolves to, in the order
/// the families first appear.
pub fn aliases<'a>(available: impl IntoIterator<Item = &'a str> + Clone) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for m in available.clone() {
        if let Some((alias, _)) = family(m)
            && !out.iter().any(|(a, _)| *a == alias)
            && let Some(newest) = resolve(&alias, available.clone())
        {
            out.push((alias, newest));
        }
    }
    out
}

/// Antigravity's limit groups: each model's use counts against one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaGroup {
    /// Gemini models (`Gemini Models` in `agy /usage`).
    Gemini,
    /// Claude and GPT models (`Claude and GPT models`).
    ClaudeGpt,
}

impl QuotaGroup {
    /// The group `model` (or alias) counts against; `None` for a family not known.
    pub fn of_model(model: &str) -> Option<Self> {
        let model = model.to_ascii_lowercase();
        if model.starts_with("gemini") {
            Some(Self::Gemini)
        } else if model.starts_with("claude") || model.starts_with("gpt") {
            Some(Self::ClaudeGpt)
        } else {
            None
        }
    }

    /// The group a limit group named `name` by `agy /usage` is.
    pub fn of_limit(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        if name.contains("claude") || name.contains("gpt") {
            Some(Self::ClaudeGpt)
        } else if name.contains("gemini") {
            Some(Self::Gemini)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_count_against_their_group() {
        assert_eq!(
            QuotaGroup::of_model("claude-opus-latest"),
            Some(QuotaGroup::ClaudeGpt)
        );
        assert_eq!(
            QuotaGroup::of_model("gpt-oss-120b-medium"),
            Some(QuotaGroup::ClaudeGpt)
        );
        assert_eq!(
            QuotaGroup::of_model("gemini-4-neon"),
            Some(QuotaGroup::Gemini)
        );
        assert_eq!(QuotaGroup::of_model("llama"), None);
        assert_eq!(
            QuotaGroup::of_limit("Claude and GPT models"),
            Some(QuotaGroup::ClaudeGpt)
        );
        assert_eq!(
            QuotaGroup::of_limit("Gemini Models"),
            Some(QuotaGroup::Gemini)
        );
        assert_eq!(QuotaGroup::of_limit("All models"), None);
    }

    const AGY: &[&str] = &[
        "gemini-4-neon",
        "gemini-4-carbon",
        "gemini-pro-orchestrator-neon",
        "gemini-3.8-flash",
        "claude-opus-5-5",
        "claude-opus-4-8",
        "claude-sonnet-5-5",
        "gpt-oss-120b-medium",
    ];

    #[test]
    fn families_drop_the_version() {
        assert_eq!(
            family("claude-opus-5-5"),
            Some(("claude-opus-latest".into(), vec![5, 5]))
        );
        assert_eq!(
            family("gemini-3.8-flash"),
            Some(("gemini-flash-latest".into(), vec![3, 8]))
        );
        assert_eq!(
            family("gemini-4-neon"),
            Some(("gemini-neon-latest".into(), vec![4]))
        );
        assert_eq!(family("gpt-oss-120b-medium"), None);
        assert_eq!(family("gemini-pro-orchestrator-neon"), None);
        assert_eq!(family("4-5"), None);
        assert_eq!(family("x-1..2"), None);
    }

    #[test]
    fn aliases_resolve_to_the_newest() {
        let agy = AGY.iter().copied();
        assert_eq!(
            resolve("claude-opus-latest", agy.clone()).as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            resolve("gemini-neon-latest", agy.clone()).as_deref(),
            Some("gemini-4-neon")
        );
        assert_eq!(
            resolve("gemini-4-neon", agy.clone()).as_deref(),
            Some("gemini-4-neon")
        );
        assert_eq!(resolve("mistral-latest", agy.clone()), None);
        let newer = ["claude-opus-5-5", "claude-opus-5-10", "claude-opus-6"];
        assert_eq!(
            resolve("claude-opus-latest", newer).as_deref(),
            Some("claude-opus-6")
        );
        assert_eq!(
            resolve(
                "claude-opus-latest",
                ["claude-opus-5-9", "claude-opus-5-10"]
            )
            .as_deref(),
            Some("claude-opus-5-10")
        );
        assert_eq!(
            aliases(agy),
            vec![
                ("gemini-neon-latest".into(), "gemini-4-neon".into()),
                ("gemini-carbon-latest".into(), "gemini-4-carbon".into()),
                ("gemini-flash-latest".into(), "gemini-3.8-flash".into()),
                ("claude-opus-latest".into(), "claude-opus-5-5".into()),
                ("claude-sonnet-latest".into(), "claude-sonnet-5-5".into()),
            ]
        );
    }
}
