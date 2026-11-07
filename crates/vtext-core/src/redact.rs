//! Secret redaction applied to context text before it is sent to the cloud.

use regex::Regex;
use std::sync::LazyLock;

/// Ordered (pattern, replacement) list. Replacements never match their own
/// pattern again, so `redact` is idempotent.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let rules: &[(&str, &str)] = &[
        // PEM private key blocks (multi-line).
        (
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
            "***",
        ),
        // Credentials in URLs: scheme://user:pass@host -> scheme://***@host
        (r"([A-Za-z][A-Za-z0-9+.\-]*://)[^\s/@:]+:[^\s/@]+@", "${1}***@"),
        // Bearer tokens.
        (r"(?i)(\bBearer\s+)[A-Za-z0-9._~+/=\-]{16,}", "${1}***"),
        // OpenAI-style keys (sk-..., sk-proj-...).
        (r"\bsk-[A-Za-z0-9_\-]{20,}", "***"),
        // GitHub tokens.
        (r"\bgh[pousr]_[A-Za-z0-9]{36,}", "***"),
        (r"\bgithub_pat_[A-Za-z0-9_]{22,}", "***"),
        // AWS access key ids.
        (r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b", "***"),
        // Slack tokens.
        (r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", "***"),
        // Stripe secret / restricted keys.
        (r"\b[sr]k_(?:live|test)_[A-Za-z0-9]{16,}", "***"),
        // Hugging Face tokens.
        (r"\bhf_[A-Za-z0-9]{30,}", "***"),
        // Google API keys.
        (r"\bAIza[0-9A-Za-z_\-]{35}", "***"),
        // npm access tokens.
        (r"\bnpm_[A-Za-z0-9]{36}", "***"),
    ];
    rules
        .iter()
        .map(|(p, r)| (Regex::new(p).expect("valid redaction regex"), *r))
        .collect()
});

/// key=value / "key": "value" where the key contains a secret-like name
/// (optionally followed by a letter/underscore suffix, e.g. `SECRET_KEY`).
/// Group 1 is the key and separator, group 2 the value.
static KV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)((?:password|passwd|secret|token|api_?key|private_key)[A-Za-z_]*["']?\s*[=:]\s*)("[^"\n]{6,}"|'[^'\n]{6,}'|[^\s"',;]{6,})"#,
    )
    .expect("valid redaction regex")
});

/// Decide whether a matched value looks like a literal secret rather than
/// code (type, identifier, call, path). Quoted strings always count.
fn looks_like_secret(key: &str, value: &str) -> bool {
    if value.starts_with('"') || value.starts_with('\'') {
        return true;
    }
    if value.chars().any(|c| "()<>[]{}:.".contains(c)) {
        return false;
    }
    let has_letter = value.chars().any(|c| c.is_alphabetic());
    let has_other = value
        .chars()
        .any(|c| c.is_ascii_digit() || "!@#$%^&*+/=~".contains(c));
    // ALL-CAPS keys are env-style assignments (OPENAI_API_KEY=...).
    let env_style = !key.chars().any(|c| c.is_lowercase());
    has_letter && (has_other || env_style)
}

/// A run of 20+ letters and digits with at least 4 of each: a random token, not a code name.
fn looks_like_token(word: &str) -> bool {
    word.split(|c: char| !c.is_ascii_alphanumeric()).any(|seg| {
        let digits = seg.chars().filter(char::is_ascii_digit).count();
        seg.len() >= 20 && digits >= 4 && seg.len() - digits >= 4
    })
}

/// True when a standalone word (a hotword) should not be sent to the cloud at all:
/// it is already masked, `redact` would change it, or it looks like a random token.
pub fn is_secret_like(word: &str) -> bool {
    word.contains("***") || redact(word) != word || looks_like_token(word)
}

/// Replace secrets in `text` with `***`.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for (re, rep) in RULES.iter() {
        out = re.replace_all(&out, *rep).into_owned();
    }
    KV.replace_all(&out, |c: &regex::Captures| {
        let value = &c[2];
        if looks_like_secret(&c[1], value) {
            let quote = &value[..1];
            if quote == "\"" || quote == "'" {
                format!("{}{q}***{q}", &c[1], q = quote)
            } else {
                format!("{}***", &c[1])
            }
        } else {
            c[0].to_string()
        }
    })
    .into_owned()
}
