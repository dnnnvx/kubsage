//! Removes credentials from untrusted text (logs, event messages) before it reaches the prompt.
//! Best effort: pattern matching misses secrets it doesn't recognise, so the other defences
//! (no tools, sanitized output, ops room only) stay in place.

use std::sync::LazyLock;

use leakguard::{FnDetector, Kind, Match, Redactor};

/// leakguard's default set: URL credentials, JWTs, private keys, cloud and SaaS tokens, emails.
/// - IPs stay: `connect ECONNREFUSED 10.96.41.7:5432` is evidence, and cluster IPs aren't secrets.
/// - Its entropy detector (`GenericSecret`) isn't in the default set and stays off: it would also
///   eat image digests and pod hashes, which are evidence. Bare random tokens with no key in
///   front can get through; `key=value` and `Bearer` ones are caught by `secret_values`.
static REDACTOR: LazyLock<Redactor> = LazyLock::new(|| {
    Redactor::new()
        .without(&Kind::IpV4)
        .without(&Kind::IpV6)
        .with_detector(FnDetector::new(SECRET, secret_values))
});

const SECRET: Kind = Kind::Custom("SECRET");

/// Keys whose value is a credential. Matched anywhere in a word (`DB_PASSWORD`, `access_token`),
/// so they over-redact a little (`secret: false`), which is the safe direction.
const KEYS: [&str; 6] = ["password", "passwd", "pwd", "secret", "token", "apikey"];

pub fn redact(text: &str) -> String {
    REDACTOR.clean(text)
}

/// Low-entropy credentials leakguard can't see: `password=hunter2`, `"token": "abc"`,
/// `DB_PASSWORD: abc`, `Authorization: Bearer abc`. Only the value is replaced, so the model
/// still sees that a password was there.
fn secret_values(input: &str, out: &mut Vec<Match>) {
    // ASCII lowercasing keeps byte offsets, so matches on `lower` index `input` too. The two
    // replacements keep the length (7 bytes each) for the same reason: they fold `api_key` and
    // `api-key` into the `apikey` key, and `skip` steps over the trailing `_`.
    let lower = input
        .to_ascii_lowercase()
        .replace("api_key", "apikey_")
        .replace("api-key", "apikey_");
    let bytes = lower.as_bytes();
    for key in KEYS {
        for (at, _) in lower.match_indices(key) {
            let mut i = skip(bytes, at + key.len(), |b| {
                b == b'"' || b == b'\'' || b == b'_'
            });
            i = skip(bytes, i, |b| b == b' ');
            if !matches!(bytes.get(i), Some(b'=' | b':')) {
                continue;
            }
            push_value(bytes, skip(bytes, i + 1, |b| b == b' '), out);
        }
    }
    for (at, _) in lower.match_indices("bearer ") {
        push_value(bytes, skip(bytes, at + "bearer ".len(), |b| b == b' '), out);
    }
}

/// Pushes the value starting at `start` (after one optional opening quote) up to the next
/// separator.
fn push_value(bytes: &[u8], start: usize, out: &mut Vec<Match>) {
    let start = skip(bytes, start, |b| b == b'"' || b == b'\'').min(start + 1);
    let end = skip(bytes, start, |b| {
        !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b'&' | b',' | b';' | b'}' | b')')
    });
    if end > start {
        out.push(Match::new(SECRET, start, end));
    }
}

fn skip(bytes: &[u8], from: usize, keep: impl Fn(u8) -> bool) -> usize {
    from + bytes
        .get(from..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&b| keep(b))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_credentials() {
        for (text, secret) in [
            (
                "Connecting to postgres://app-001:hunter2-Sup3r@app-001-db-rw.app-001.svc:5432/app-001",
                "hunter2-Sup3r",
            ),
            ("password=hunter2 user=app-001", "hunter2"),
            (r#"{"password": "hunter2", "user": "app-001"}"#, "hunter2"),
            ("DB_PASSWORD: hunter2", "hunter2"),
            ("GET /callback?access_token=abc123xyz&state=1", "abc123xyz"),
            ("api_key=k3y-value", "k3y-value"),
            ("Authorization: Bearer abc123xyz", "abc123xyz"),
        ] {
            let clean = redact(text);
            assert!(!clean.contains(secret), "{text:?} -> {clean:?}");
            assert!(clean.contains("[REDACTED:"), "{text:?} -> {clean:?}");
        }
    }

    #[test]
    fn keeps_evidence() {
        for text in [
            "Error: connect ECONNREFUSED 10.96.41.7:5432",
            r#"error: password authentication failed for user "app-001""#,
            "Back-off restarting failed container app-001 in pod app-001-79586b6c84-q7x2m_app-001",
            "image ghcr.io/x/y:v1@sha256:3f1a9c0e5b7d2468ace013579bdf2468ace013579bdf2468ace013579bdf2468",
            "tokenizer: porter, secret rotation scheduled",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn keeps_the_rest_of_the_line() {
        assert_eq!(
            redact("token=abc123&state=xyz user=app-001"),
            "token=[REDACTED:SECRET]&state=xyz user=app-001"
        );
    }
}
