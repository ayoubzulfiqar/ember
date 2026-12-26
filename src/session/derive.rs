use sha2::{Digest, Sha256};

pub fn resolve_conversation_id(
    header: Option<&str>,
    project_hash: &str,
    agent: &str,
    body: &serde_json::Value,
) -> String {
    if let Some(h) = header.map(str::trim).filter(|s| !s.is_empty()) {
        return sanitize_id(h);
    }
    if let Some(user) = body.get("user").and_then(|v| v.as_str()) {
        if !user.is_empty() {
            return hash_conversation(project_hash, agent, user);
        }
    }
    // Anthropic / OpenAI messages array
    if let Some(msgs) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in msgs {
            if msg.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(text) = extract_text_content(msg.get("content")) {
                    let prefix: String = text.chars().take(200).collect();
                    return hash_conversation(project_hash, agent, &prefix);
                }
            }
        }
    }
    // Gemini contents array
    if let Some(contents) = body.get("contents").and_then(|v| v.as_array()) {
        for item in contents {
            if item.get("role").and_then(|v| v.as_str()) == Some("user") {
                if let Some(parts) = item.get("parts").and_then(|v| v.as_array()) {
                    for part in parts {
                        if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                            let prefix: String = text.chars().take(200).collect();
                            return hash_conversation(project_hash, agent, &prefix);
                        }
                    }
                }
            }
        }
    }
    hash_conversation(project_hash, agent, "")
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

fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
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
        let id = resolve_conversation_id(Some("conv-123"), "proj", "claude-code", &json!({}));
        assert_eq!(id, "conv-123");
    }

    #[test]
    fn test_body_user_fallback() {
        let b = json!({"user": "alice@example.com"});
        let id1 = resolve_conversation_id(None, "proj", "codex-cli", &b);
        let id2 = resolve_conversation_id(None, "proj", "codex-cli", &b);
        let id3 = resolve_conversation_id(None, "other", "codex-cli", &b);
        assert_eq!(id1, id2);
        assert_eq!(id1.len(), 16);
        assert_ne!(id1, id3);
    }

    #[test]
    fn test_first_user_message_stable_across_turns() {
        let turn1 = json!({"messages": [{"role": "user", "content": "Refactor auth module"}]});
        let turn2 = json!({"messages": [
            {"role": "system", "content": "You are helpful"},
            {"role": "user", "content": "Refactor auth module"},
            {"role": "assistant", "content": "Sure!"},
            {"role": "user", "content": "Now add tests"}
        ]});
        let id1 = resolve_conversation_id(None, "p1", "claude-code", &turn1);
        let id2 = resolve_conversation_id(None, "p1", "claude-code", &turn2);
        assert_eq!(id1, id2);
    }

    #[test]
    fn test_array_content_blocks() {
        let body = json!({"messages": [
            {"role": "user", "content": [{"type": "text", "text": "Fix bug in router.rs"}]}
        ]});
        let id = resolve_conversation_id(None, "p1", "claude-code", &body);
        assert_eq!(id.len(), 16);
    }

    #[test]
    fn test_gemini_contents() {
        let body = json!({"contents": [
            {"role": "user", "parts": [{"text": "Explain prompt caching"}]}
        ]});
        let id = resolve_conversation_id(None, "p1", "gemini-cli", &body);
        assert_eq!(id.len(), 16);
    }
}
