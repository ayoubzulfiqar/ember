use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedSession {
    pub id: String,
    pub source: &'static str,
    pub fragile: bool,
}

/// Revised v0.2.0 session ID resolution order (most reliable to most fragile):
/// 1. `X-Ember-Session` header (or combined `X-Ember-Config` session)
/// 2. `EMBER_SESSION` env var
/// 3. `X-Ember-Conversation-ID` header
/// 4. `body.user` + hash of last user message
/// 5. `body.user` alone
/// 6. First user message prefix (last resort)
pub fn resolve_conversation(
    session_header: Option<&str>,
    conversation_header: Option<&str>,
    project_hash: &str,
    agent: &str,
    body: &serde_json::Value,
) -> DerivedSession {
    if let Some(h) = session_header.map(str::trim).filter(|s| !s.is_empty()) {
        return DerivedSession {
            id: sanitize_id(h),
            source: "header:x-ember-session",
            fragile: false,
        };
    }
    if let Ok(env_sess) = std::env::var("EMBER_SESSION") {
        let trimmed = env_sess.trim();
        if !trimmed.is_empty() {
            return DerivedSession {
                id: sanitize_id(trimmed),
                source: "env:EMBER_SESSION",
                fragile: false,
            };
        }
    }
    if let Some(h) = conversation_header.map(str::trim).filter(|s| !s.is_empty()) {
        return DerivedSession {
            id: sanitize_id(h),
            source: "header:x-ember-conversation-id",
            fragile: false,
        };
    }

    let body_user = body
        .get("user")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let last_user_msg = extract_last_user_text(body);
    let first_user_msg = extract_first_user_text(body);

    let derived = if let Some(user) = body_user {
        if let Some(last) = last_user_msg {
            let prefix: String = last.chars().take(200).collect();
            let seed = format!("{user}:{prefix}");
            DerivedSession {
                id: hash_conversation(project_hash, agent, &seed),
                source: "body:user+last_user",
                fragile: true,
            }
        } else {
            DerivedSession {
                id: hash_conversation(project_hash, agent, user),
                source: "body:user",
                fragile: true,
            }
        }
    } else if let Some(first) = first_user_msg {
        let prefix: String = first.chars().take(200).collect();
        DerivedSession {
            id: hash_conversation(project_hash, agent, &prefix),
            source: "body:first_user",
            fragile: true,
        }
    } else {
        DerivedSession {
            id: hash_conversation(project_hash, agent, ""),
            source: "body:empty",
            fragile: true,
        }
    };

    tracing::info!(
        session_derived_from = "body",
        source = derived.source,
        project_hash = project_hash,
        agent = agent,
        "session ID derived from request body (set X-Ember-Session for reliable tracking)"
    );
    derived
}

/// Backwards-compatible helper returning only the conversation ID string.
pub fn resolve_conversation_id(
    header: Option<&str>,
    project_hash: &str,
    agent: &str,
    body: &serde_json::Value,
) -> String {
    resolve_conversation(header, None, project_hash, agent, body).id
}

fn extract_first_user_text(body: &serde_json::Value) -> Option<String> {
    if let Some(msgs) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in msgs {
            if msg.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(text) = extract_text_content(msg.get("content")) {
                    return Some(text);
                }
            }
        }
    }
    if let Some(contents) = body.get("contents").and_then(|v| v.as_array()) {
        for item in contents {
            if item.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(text) = extract_gemini_parts(item.get("parts")) {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn extract_last_user_text(body: &serde_json::Value) -> Option<String> {
    if let Some(msgs) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in msgs.iter().rev() {
            if msg.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(text) = extract_text_content(msg.get("content")) {
                    return Some(text);
                }
            }
        }
    }
    if let Some(contents) = body.get("contents").and_then(|v| v.as_array()) {
        for item in contents.iter().rev() {
            if item.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(text) = extract_gemini_parts(item.get("parts")) {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn extract_gemini_parts(parts: Option<&serde_json::Value>) -> Option<String> {
    let arr = parts?.as_array()?;
    for part in arr {
        if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
            return Some(text.to_string());
        }
    }
    None
}

pub fn extract_text_content(content: Option<&serde_json::Value>) -> Option<String> {
    let content = content?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        let mut out = String::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Sanitize explicit session ID: alphanumeric + `-_.` only, max 128 chars.
fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
        .take(128)
        .collect();
    if cleaned.is_empty() {
        hash_conversation("", "", raw)
    } else {
        cleaned
    }
}

fn hash_conversation(project_hash: &str, agent: &str, seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(project_hash.as_bytes());
    h.update(b":");
    h.update(agent.as_bytes());
    h.update(b":");
    h.update(seed.as_bytes());
    hex::encode(&h.finalize()[..8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_header_override() {
        let d = resolve_conversation(
            Some("conv-123.v2_a"),
            None,
            "proj",
            "claude-code",
            &json!({}),
        );
        assert_eq!(d.id, "conv-123.v2_a");
        assert!(!d.fragile);
    }

    #[test]
    fn test_sanitize_max_128_and_chars() {
        let raw = format!("bad!@#$%{}", "a".repeat(200));
        let id = sanitize_id(&raw);
        assert_eq!(id.len(), 128);
        assert!(id.starts_with("bad"));
    }

    #[test]
    fn test_conversation_id_header_fallback() {
        let d = resolve_conversation(None, Some("cid-99"), "proj", "codex-cli", &json!({}));
        assert_eq!(d.id, "cid-99");
        assert!(!d.fragile);
    }

    #[test]
    fn test_body_user_fallback() {
        let b = json!({"user": "alice@example.com"});
        let d1 = resolve_conversation(None, None, "proj", "codex-cli", &b);
        let d2 = resolve_conversation(None, None, "proj", "codex-cli", &b);
        let d3 = resolve_conversation(None, None, "other", "codex-cli", &b);
        assert_eq!(d1.id, d2.id);
        assert_eq!(d1.id.len(), 16);
        assert_ne!(d1.id, d3.id);
        assert!(d1.fragile);
    }

    #[test]
    fn test_five_simulated_turn_patterns() {
        // (a) Growing message array with system prompt prepended on turn 2 (c)
        let t1 = json!({"messages": [{"role": "user", "content": "Refactor auth module"}]});
        let t2 = json!({"messages": [
            {"role": "system", "content": "You are helpful"},
            {"role": "user", "content": "Refactor auth module"},
            {"role": "assistant", "content": "Sure!"},
            {"role": "user", "content": "Now add tests"}
        ]});
        assert_eq!(
            resolve_conversation_id(None, "p1", "claude-code", &t1),
            resolve_conversation_id(None, "p1", "claude-code", &t2)
        );

        // (b) Reordered prefix while keeping first user message intact
        let reordered = json!({"messages": [
            {"role": "user", "content": "Refactor auth module"},
            {"role": "system", "content": "Extra preamble"}
        ]});
        assert_eq!(
            resolve_conversation_id(None, "p1", "claude-code", &t1),
            resolve_conversation_id(None, "p1", "claude-code", &reordered)
        );

        // (d) body.user present on some turns only: deterministic when present
        let u1 = json!({"user": "u1", "messages": [{"role": "user", "content": "step 1"}]});
        let u1_same = json!({"user": "u1", "messages": [{"role": "user", "content": "step 1"}]});
        assert_eq!(
            resolve_conversation(None, None, "p1", "codex-cli", &u1).id,
            resolve_conversation(None, None, "p1", "codex-cli", &u1_same).id
        );

        // (e) X-Ember-Session header always wins and stays 100% stable across mutations
        let h1 = resolve_conversation(Some("sess-fixed"), None, "p1", "claude-code", &t1);
        let h2 = resolve_conversation(Some("sess-fixed"), None, "p1", "claude-code", &t2);
        let h3 = resolve_conversation(Some("sess-fixed"), None, "p1", "claude-code", &u1);
        assert_eq!(h1.id, "sess-fixed");
        assert_eq!(h1.id, h2.id);
        assert_eq!(h2.id, h3.id);
        assert!(!h1.fragile);
    }

    #[test]
    fn test_array_content_blocks_and_gemini() {
        let body = json!({"messages": [
            {"role": "user", "content": [{"type": "text", "text": "Fix bug in router.rs"}]}
        ]});
        assert_eq!(
            resolve_conversation_id(None, "p1", "claude-code", &body).len(),
            16
        );

        let gbody = json!({"contents": [
            {"role": "user", "parts": [{"text": "Explain prompt caching"}]}
        ]});
        assert_eq!(
            resolve_conversation_id(None, "p1", "gemini-cli", &gbody).len(),
            16
        );
    }
}
