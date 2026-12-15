//! Context windows for endpoints that omit model metadata.

/// An explicit provider or user setting always takes precedence over this estimate.
pub fn known_context_window(model: &str) -> Option<u64> {
    let id = model.trim().rsplit('/').next()?.to_ascii_lowercase();
    let matches = |prefixes: &[&str]| prefixes.iter().any(|prefix| id.starts_with(prefix));
    if id.starts_with("claude-") && (id.contains("[1m]") || id.contains("-1m"))
        || id.starts_with("qwen-long")
    {
        Some(1_000_000)
    } else if matches(&[
        "deepseek-flash",
        "deepseek-v4",
        "gpt-4.1",
        "gemini-1.5",
        "gemini-2",
        "gemini-3",
        "gemini-4",
    ]) {
        Some(1_048_576)
    } else if matches(&["gpt-4o", "gpt-4-turbo"]) {
        Some(128_000)
    } else if matches(&[
        "o1",
        "o3",
        "o4",
        "claude-3",
        "claude-4",
        "claude-sonnet",
        "claude-opus",
        "claude-haiku",
    ]) {
        Some(200_000)
    } else if matches(&["gpt-5", "gpt-6"]) {
        Some(400_000)
    } else if matches(&[
        "deepseek-chat",
        "deepseek-reasoner",
        "deepseek-v3",
        "deepseek-r1",
        "qwen2.5",
        "qwen3",
        "qwen4",
        "qwen-plus",
        "qwen-max",
        "qwen-turbo",
        "glm-4",
        "glm-5",
        "kimi-k2",
    ]) {
        Some(131_072)
    } else if id.starts_with("minimax-m") {
        Some(204_800)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_prefixed_models_and_version_suffixes() {
        for (model, window) in [
            ("deepseek/deepseek-flash", 1_048_576),
            ("DeepSeek-V4-pro", 1_048_576),
            ("deepseek-r1-0528", 131_072),
            ("openai/gpt-4o-2024-08-06", 128_000),
            ("azure/OpenAI/GPT-4.1-mini", 1_048_576),
            ("gpt-5.1", 400_000),
            ("o3-mini", 200_000),
            ("anthropic/claude-sonnet-4-5", 200_000),
            ("claude-sonnet-4-5[1m]", 1_000_000),
            ("claude-opus-4-1m", 1_000_000),
            ("google/gemini-2.5-pro", 1_048_576),
            ("Qwen/Qwen3-32B", 131_072),
            ("qwen-long-latest", 1_000_000),
            ("glm-5", 131_072),
            ("moonshotai/kimi-k2-thinking", 131_072),
            ("MiniMax-M2", 204_800),
        ] {
            assert_eq!(known_context_window(model), Some(window), "{model}");
        }
        for model in ["", "local/unknown", "other-1m", "gpt-unknown"] {
            assert_eq!(known_context_window(model), None);
        }
    }
}
