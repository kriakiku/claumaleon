//! Claude Code's own tools for a handed-over subagent: the tools its request offers become
//! tools the agent may call ([`claude_tools`]); a call goes back to Claude Code as the
//! subagent's `tool_use` ([`ToolUse`], ids from [`tool_use_id`]), Claude Code runs it its
//! own way (its permission rules, hooks and checkpoints) and its next request carries the
//! results ([`tool_results`]), which go back to the agent as MCP tool results.

use serde_json::{Map, Value, json};

/// How every `tool_use` id given to Claude Code for an agent's call starts; the rest is the
/// conversation's token, `_` and the call's number.
pub const TOOL_ID_PREFIX: &str = "toolu_cmln";

/// The most tools offered to the agent.
pub const MAX_TOOLS: usize = 128;

/// The most bytes of tool definitions (names, descriptions, schemas) offered.
pub const MAX_TOOLS_BYTES: usize = 512 * 1024;

/// The longest conversation token, in characters.
pub const MAX_TOKEN: usize = 32;

/// One of Claude Code's tools, as its request defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeTool {
    /// Its name (`Bash`, `Edit`, `mcp__github__search`, …).
    pub name: String,
    /// What it does, for the model.
    pub description: String,
    /// Its input's JSON schema (an object).
    pub input_schema: Value,
}

/// A call of one of Claude Code's tools the agent made: the subagent's `tool_use`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUse {
    /// Its id ([`tool_use_id`]).
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// Its input (an object).
    pub input: Value,
}

/// What Claude Code answered to a [`ToolUse`]: its `tool_result`, as MCP content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    /// The call's id.
    pub id: String,
    /// MCP content blocks: `{type: text, text}` or `{type: image, data, mimeType}`.
    pub content: Vec<Value>,
    /// Whether the call failed or was refused (by the user or Claude Code's rules).
    pub is_error: bool,
}

/// The tools a Messages request (parsed) offers that the agent can call: those with a name
/// and an object `input_schema` (server tools such as web search have neither), in order,
/// at most [`MAX_TOOLS`] and [`MAX_TOOLS_BYTES`].
pub fn claude_tools(request: &Value) -> Vec<ClaudeTool> {
    let mut out = Vec::new();
    let mut bytes = 0;
    let Some(tools) = request.get("tools").and_then(Value::as_array) else {
        return out;
    };
    for t in tools {
        if t.get("type")
            .and_then(Value::as_str)
            .is_some_and(|k| k != "custom")
        {
            continue;
        }
        let (Some(name), Some(schema)) = (
            t.get("name").and_then(Value::as_str),
            t.get("input_schema").filter(|s| s.is_object()),
        ) else {
            continue;
        };
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            continue;
        }
        let description = t
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        bytes += name.len() + description.len() + schema.to_string().len();
        if out.len() >= MAX_TOOLS || bytes > MAX_TOOLS_BYTES {
            break;
        }
        out.push(ClaudeTool {
            name: name.to_owned(),
            description,
            input_schema: schema.clone(),
        });
    }
    out
}

/// The id of the conversation `token`'s call number `n`.
pub fn tool_use_id(token: &str, n: u64) -> String {
    format!("{TOOL_ID_PREFIX}{token}_{n}")
}

/// The conversation token in a [`tool_use_id`]; `None` for any other id.
pub fn token_of(id: &str) -> Option<&str> {
    let rest = id.strip_prefix(TOOL_ID_PREFIX)?;
    let (token, n) = rest.split_once('_')?;
    let good = !token.is_empty()
        && token.len() <= MAX_TOKEN
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit());
    good.then_some(token)
}

/// The results a Messages request (parsed) brings back for an agent's calls: its last message
/// is the user's and holds `tool_result` blocks, every one of them for a [`tool_use_id`] of
/// the same conversation. Other blocks beside them (Claude Code's reminders) are left out.
pub fn tool_results(request: &Value) -> Option<Vec<ToolResult>> {
    let last = request.get("messages")?.as_array()?.last()?;
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let blocks = last.get("content")?.as_array()?;
    let mut out = Vec::new();
    let mut token: Option<&str> = None;
    for b in blocks {
        if b.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let id = b.get("tool_use_id").and_then(Value::as_str)?;
        let t = token_of(id)?;
        if token.is_some_and(|known| known != t) {
            return None;
        }
        token = Some(t);
        out.push(ToolResult {
            id: id.to_owned(),
            content: mcp_content(b.get("content")),
            is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    (!out.is_empty()).then_some(out)
}

/// A `tool_result`'s content as MCP content blocks.
fn mcp_content(content: Option<&Value>) -> Vec<Value> {
    let text = |t: &str| json!({"type": "text", "text": t});
    match content {
        None | Some(Value::Null) => vec![text("")],
        Some(Value::String(s)) => vec![text(s)],
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| match b.get("type").and_then(Value::as_str) {
                Some("text") => text(b.get("text").and_then(Value::as_str).unwrap_or("")),
                Some("image")
                    if b.pointer("/source/type").and_then(Value::as_str) == Some("base64") =>
                {
                    json!({
                        "type": "image",
                        "data": b.pointer("/source/data").and_then(Value::as_str).unwrap_or(""),
                        "mimeType": b.pointer("/source/media_type").and_then(Value::as_str).unwrap_or("image/png"),
                    })
                }
                Some(other) => text(&format!("[{other} content left out]")),
                None => text("[content left out]"),
            })
            .collect(),
        Some(other) => vec![text(&other.to_string())],
    }
}

/// `input` as the tool takes it: an object, without the properties its schema does not name
/// when it names any and does not allow more (agents add their own, such as a summary, and
/// Claude Code refuses input with unknown keys).
pub fn fit_input(schema: &Value, input: Value) -> Value {
    let Value::Object(input) = input else {
        return Value::Object(Map::new());
    };
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Value::Object(input);
    };
    if schema.get("additionalProperties") == Some(&Value::Bool(true)) {
        return Value::Object(input);
    }
    Value::Object(
        input
            .into_iter()
            .filter(|(k, _)| props.contains_key(k))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_tools_are_offered_server_tools_not() {
        let r = json!({"tools": [
            {"name": "Bash", "description": "Run a command", "input_schema": {"type": "object", "properties": {"command": {"type": "string"}}}},
            {"type": "web_search_20250305", "name": "web_search", "max_uses": 5},
            {"name": "NoSchema"},
            {"type": "custom", "name": "mcp__gh__search", "input_schema": {"type": "object"}},
        ]});
        let tools = claude_tools(&r);
        let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Bash", "mcp__gh__search"]);
        assert_eq!(tools[0].description, "Run a command");
        assert!(claude_tools(&json!({})).is_empty());
        let many = json!({"tools": (0..500).map(|i| json!({"name": format!("t{i}"), "input_schema": {}})).collect::<Vec<_>>()});
        assert_eq!(claude_tools(&many).len(), MAX_TOOLS);
    }

    #[test]
    fn ids_carry_the_conversation() {
        let id = tool_use_id("a1b2", 7);
        assert_eq!(id, "toolu_cmlna1b2_7");
        assert_eq!(token_of(&id), Some("a1b2"));
        for other in [
            "toolu_01ABC",
            "toolu_cmln_7",
            "toolu_cmlna1b2_",
            "toolu_cmlna-b_1",
            "toolu_cmlna1b2_x",
        ] {
            assert_eq!(token_of(other), None, "{other}");
        }
    }

    #[test]
    fn results_come_back_only_for_our_calls() {
        let req = |blocks: Value| json!({"messages": [{"role": "user", "content": "go"}, {"role": "user", "content": blocks}]});
        let ours = req(json!([
            {"type": "tool_result", "tool_use_id": "toolu_cmlnab_1", "content": "file1\nfile2"},
            {"type": "tool_result", "tool_use_id": "toolu_cmlnab_2", "is_error": true, "content": [
                {"type": "text", "text": "The user doesn't want to proceed."},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBO"}},
                {"type": "document", "source": {}},
            ]},
            {"type": "text", "text": "<system-reminder>…</system-reminder>"},
        ]));
        let r = tool_results(&ours).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            r[0].content,
            [json!({"type": "text", "text": "file1\nfile2"})]
        );
        assert!(!r[0].is_error && r[1].is_error);
        assert_eq!(r[1].content[1]["mimeType"], "image/png");
        assert_eq!(r[1].content[2]["text"], "[document content left out]");

        let theirs =
            req(json!([{"type": "tool_result", "tool_use_id": "toolu_01X", "content": "x"}]));
        assert_eq!(tool_results(&theirs), None);
        let mixed = req(json!([
            {"type": "tool_result", "tool_use_id": "toolu_cmlnab_1", "content": "x"},
            {"type": "tool_result", "tool_use_id": "toolu_01X", "content": "y"},
        ]));
        assert_eq!(tool_results(&mixed), None, "not all ours");
        let two = req(json!([
            {"type": "tool_result", "tool_use_id": "toolu_cmlnab_1", "content": "x"},
            {"type": "tool_result", "tool_use_id": "toolu_cmlncd_1", "content": "y"},
        ]));
        assert_eq!(tool_results(&two), None, "two conversations");
        assert_eq!(
            tool_results(&req(json!([{"type": "text", "text": "hi"}]))),
            None
        );
        assert_eq!(tool_results(&json!({"messages": []})), None);
    }

    #[test]
    fn input_keeps_what_the_schema_names() {
        let schema = json!({"type": "object", "properties": {"file_path": {}, "old_string": {}}, "additionalProperties": false});
        let input = json!({"file_path": "a", "old_string": "b", "toolSummary": "Edit"});
        assert_eq!(
            fit_input(&schema, input.clone()),
            json!({"file_path": "a", "old_string": "b"})
        );
        let open = json!({"type": "object", "properties": {"a": {}}, "additionalProperties": true});
        assert_eq!(fit_input(&open, input.clone()), input);
        assert_eq!(fit_input(&json!({"type": "object"}), input.clone()), input);
        assert_eq!(fit_input(&schema, json!("text")), json!({}));
    }
}
