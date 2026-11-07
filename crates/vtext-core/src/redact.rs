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
        // key=value / "key": "value" where the key ends in a secret-like name.
        (
            r#"(?i)((?:password|passwd|secret|token|api_key|apikey)["']?\s*[=:]\s*["']?)[^\s"',;]{6,}"#,
            "${1}***",
        ),
    ];
    rules
        .iter()
        .map(|(p, r)| (Regex::new(p).expect("valid redaction regex"), *r))
        .collect()
});

/// Replace secrets in `text` with `***`.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for (re, rep) in RULES.iter() {
        out = re.replace_all(&out, *rep).into_owned();
    }
    out
}
