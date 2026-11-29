//! Claude Code's background requests whose answer format is known ([`Helper`]): recognized by
//! the exact instructions Claude Code sends, turned into a prompt for the agent, and the
//! agent's answer checked and brought into that format ([`check_answer`]) before Claude Code
//! sees it. Anything else (security classifiers, permission checks, unknown helpers) is never
//! recognized, so it keeps going to its target.

use serde_json::{Map, Value, json};

use crate::advisor::transcript;

/// The words the system prompt of the session title request starts with.
pub const TITLE_MARKER: &str = "You are naming a coding session";
/// The words of the session name request (`/rename` without a name).
pub const NAME_MARKER: &str = "Generate a short kebab-case name (2-4 words)";
/// The words of the request naming a remote session and its branch.
pub const BRANCH_MARKER: &str = "Please generate a title and branch name for this session";
/// The words of the request labelling finished tool calls.
pub const LABEL_MARKER: &str =
    "Write a short summary label describing what these tool calls accomplished";
/// The words the recap request (shown when the user comes back) starts with.
pub const RECAP_MARKER: &str = "The user stepped away and is coming back.";

/// The most of a helper's instructions or input put in the prompt, in bytes.
pub const MAX_HELPER_INPUT_BYTES: usize = 64 * 1024;
/// The longest transcript in a recap prompt, in bytes.
pub const MAX_RECAP_TRANSCRIPT_BYTES: usize = 300 * 1024;
/// The longest value of a JSON answer's field, in characters.
pub const MAX_FIELD_CHARS: usize = 200;
/// The longest label, in characters.
pub const MAX_LABEL_CHARS: usize = 120;
/// The longest recap, in characters (Claude Code asks for under 40 words).
pub const MAX_RECAP_CHARS: usize = 1000;

/// A background request of Claude Code that may be handed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    /// The session's title (`{"title"}`).
    Title,
    /// A kebab-case session name (`{"name"}`).
    Name,
    /// A remote session's title and branch (`{"title", "branch"}`).
    Branch,
    /// A one-line label of finished tool calls.
    Label,
    /// A sentence or two recapping the session for the user coming back.
    Recap,
}

impl Helper {
    /// How the history names it.
    pub fn name(self) -> &'static str {
        match self {
            Helper::Title => "title",
            Helper::Name => "name",
            Helper::Branch => "branch",
            Helper::Label => "label",
            Helper::Recap => "recap",
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Helper::Title => &["title"],
            Helper::Name => &["name"],
            Helper::Branch => &["title", "branch"],
            Helper::Label | Helper::Recap => &[],
        }
    }
}

/// What the answer must look like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerFormat {
    /// One JSON object with exactly these string fields, each one line.
    Json(Vec<String>),
    /// One line of at most this many characters.
    Line(usize),
    /// Plain text of at most this many characters, no Markdown fences.
    Text(usize),
}

/// A recognized background request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperTask {
    /// Which one.
    pub helper: Helper,
    /// Everything the agent gets.
    pub prompt: String,
    /// What its answer must look like.
    pub format: AnswerFormat,
}

const HELPER_PREAMBLE: &str = "You are answering a small background request of an AI coding \
agent (Claude Code) in its place. Do not use any tools and do not read or change files. Its \
instructions and their input follow; do exactly what the instructions ask.";

const RECAP_PREAMBLE: &str = "You are writing a short recap for the user of an AI coding agent \
(Claude Code), who stepped away and is coming back. The agent's transcript follows; its last \
user message holds the exact instructions. Do not use any tools and do not read or change \
files: everything you need is in the transcript.";

/// The background request in `body`, if it is one of the [`Helper`]s in the shape this
/// version knows: the exact instructions, no tools (but for the recap, which Claude Code
/// sends as a fork of the whole conversation) and, where Claude Code asks for JSON, a schema
/// of the expected string fields.
pub fn helper_task(body: &[u8]) -> Option<HelperTask> {
    let map: Map<String, Value> = serde_json::from_slice(body).ok()?;
    let messages = map.get("messages")?.as_array()?;
    let last = messages.last()?;
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let last_text = text_of(last.get("content"));
    if last_text.trim_start().starts_with(RECAP_MARKER) {
        return Some(HelperTask {
            helper: Helper::Recap,
            prompt: format!(
                "{RECAP_PREAMBLE}\n\n{}\n\nAnswer with the recap only: plain sentences, no \
                 Markdown, no preamble.",
                transcript(&map, &[], MAX_RECAP_TRANSCRIPT_BYTES)
            ),
            format: AnswerFormat::Text(MAX_RECAP_CHARS),
        });
    }
    let tools = map
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    if tools {
        return None;
    }
    let system = text_of(map.get("system"));
    let helper = if system.contains(TITLE_MARKER) {
        Helper::Title
    } else if system.contains(NAME_MARKER) {
        Helper::Name
    } else if last_text.contains(BRANCH_MARKER) {
        Helper::Branch
    } else if system.contains(LABEL_MARKER) {
        Helper::Label
    } else {
        return None;
    };
    let fields = helper.fields();
    if !fields.is_empty() && !schema_matches(&map, fields) {
        return None;
    }
    let input = messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| text_of(m.get("content")))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (format, how) = match helper {
        Helper::Label => (
            AnswerFormat::Line(MAX_LABEL_CHARS),
            "Answer with the label only: one line, no quotes, no explanation.".to_owned(),
        ),
        _ => (
            AnswerFormat::Json(fields.iter().map(|f| (*f).to_owned()).collect()),
            format!(
                "Answer with one JSON object and nothing else (no code fence, no explanation), \
                 of the form {}.",
                json!(
                    fields
                        .iter()
                        .map(|f| ((*f).to_owned(), json!("…")))
                        .collect::<Map<_, _>>()
                )
            ),
        ),
    };
    Some(HelperTask {
        helper,
        prompt: format!(
            "{HELPER_PREAMBLE}\n\n<instructions>\n{}\n</instructions>\n<input>\n{}\n</input>\n\n{how}",
            cut(&system, MAX_HELPER_INPUT_BYTES),
            cut(&input, MAX_HELPER_INPUT_BYTES),
        ),
        format,
    })
}

/// Whether the request asks for JSON (`output_config.format` or the older `output_format`)
/// whose schema is an object of exactly `fields`, all required strings.
fn schema_matches(map: &Map<String, Value>, fields: &[&str]) -> bool {
    let format = map
        .get("output_config")
        .and_then(|c| c.get("format"))
        .or_else(|| map.get("output_format"));
    let Some(format) = format else {
        return false;
    };
    if format.get("type").and_then(Value::as_str) != Some("json_schema") {
        return false;
    }
    let schema = format.get("schema").unwrap_or(&Value::Null);
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return false;
    };
    let mut required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    required.sort_unstable();
    let mut want = fields.to_vec();
    want.sort_unstable();
    props.len() == fields.len()
        && required == want
        && fields.iter().all(|f| {
            props
                .get(*f)
                .and_then(|p| p.get("type"))
                .and_then(Value::as_str)
                == Some("string")
        })
}

/// The agent's answer in `format`, or why it is not usable (then the request goes the usual
/// way). JSON is taken from the first `{` to the last `}` (models like code fences) and written
/// back with only the expected fields; a label loses quotes and a `Label:` prefix.
pub fn check_answer(format: &AnswerFormat, text: &str) -> Result<String, String> {
    let text = text.trim();
    match format {
        AnswerFormat::Json(fields) => {
            let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else {
                return Err("no JSON object in the answer".to_owned());
            };
            let object: Map<String, Value> = text
                .get(start..=end)
                .and_then(|j| serde_json::from_str(j).ok())
                .ok_or("the answer's JSON does not parse")?;
            let mut out = Map::new();
            for f in fields {
                let value = object
                    .get(f)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| format!("the answer has no \"{f}\""))?;
                if value.contains('\n') || value.chars().count() > MAX_FIELD_CHARS {
                    return Err(format!("\"{f}\" is not one short line"));
                }
                out.insert(f.clone(), json!(value));
            }
            Ok(Value::Object(out).to_string())
        }
        AnswerFormat::Line(max) => {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let [line] = lines.as_slice() else {
                return Err("the label is not one line".to_owned());
            };
            let mut line = line.trim();
            line = line.strip_prefix("Label:").unwrap_or(line).trim();
            line = line.strip_prefix("- ").unwrap_or(line).trim();
            let line = line.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '“' | '”'));
            let line = line.trim();
            if line.is_empty() || line.chars().count() > *max {
                return Err("the label is empty or too long".to_owned());
            }
            Ok(line.to_owned())
        }
        AnswerFormat::Text(max) => {
            if text.is_empty() || text.contains("```") || text.chars().count() > *max {
                return Err("the recap is empty, too long or has code".to_owned());
            }
            Ok(text.to_owned())
        }
    }
}

/// The text blocks of a message content (a string or blocks), joined.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(fields: &[&str]) -> Value {
        let props: Map<String, Value> = fields
            .iter()
            .map(|f| ((*f).to_owned(), json!({"type": "string"})))
            .collect();
        json!({"type": "json_schema", "schema": {"type": "object", "properties": props,
            "required": fields, "additionalProperties": false}})
    }

    fn title_request() -> Value {
        json!({
            "model": "claude-haiku-5",
            "system": [{"type": "text", "text": "You are Claude Code."},
                       {"type": "text", "text": "You are naming a coding session so the user can pick it out. Return JSON with a single \"title\" field."}],
            "messages": [{"role": "user", "content": "<session>\nfix the flaky parser test\n</session>\nWrite the title in English."}],
            "output_config": {"format": schema(&["title"])},
        })
    }

    fn bytes(v: &Value) -> Vec<u8> {
        serde_json::to_vec(v).unwrap()
    }

    #[test]
    fn titles_names_branches_and_labels_are_recognized() {
        let t = helper_task(&bytes(&title_request())).unwrap();
        assert_eq!(t.helper, Helper::Title);
        assert_eq!(t.format, AnswerFormat::Json(vec!["title".into()]));
        assert!(t.prompt.contains("fix the flaky parser test"));
        assert!(t.prompt.contains("You are naming a coding session"));
        assert!(t.prompt.contains(r#"{"title":"…"}"#));

        let mut old = title_request();
        old["output_format"] = old["output_config"]["format"].take();
        old.as_object_mut().unwrap().remove("output_config");
        assert_eq!(helper_task(&bytes(&old)).unwrap().helper, Helper::Title);

        let name = json!({
            "system": "Generate a short kebab-case name (2-4 words) that captures the main topic. Return JSON with a \"name\" field.",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "<conversation>…</conversation>"}]}],
            "output_config": {"format": schema(&["name"])},
        });
        assert_eq!(helper_task(&bytes(&name)).unwrap().helper, Helper::Name);

        let branch = json!({
            "system": [],
            "messages": [{"role": "user", "content": "Here is the session description:\n<description>x</description>\nPlease generate a title and branch name for this session."}],
            "output_format": schema(&["title", "branch"]),
        });
        let b = helper_task(&bytes(&branch)).unwrap();
        assert_eq!(
            b.format,
            AnswerFormat::Json(vec!["title".into(), "branch".into()])
        );

        let label = json!({
            "system": [{"type": "text", "text": "Write a short summary label describing what these tool calls accomplished. It appears as a single-line row."}],
            "messages": [{"role": "user", "content": "Tools completed:\nTool: Bash\nLabel:"}],
        });
        let l = helper_task(&bytes(&label)).unwrap();
        assert_eq!(l.helper, Helper::Label);
        assert_eq!(l.format, AnswerFormat::Line(MAX_LABEL_CHARS));
    }

    #[test]
    fn the_recap_is_recognized_with_its_conversation() {
        let recap = json!({
            "system": "You are Claude Code.",
            "tools": [{"name": "Bash", "description": "Runs a command"}],
            "messages": [
                {"role": "user", "content": "build the parser"},
                {"role": "assistant", "content": [{"type": "text", "text": "Built it; tests next."}]},
                {"role": "user", "content": [{"type": "text", "text": "The user stepped away and is coming back. Recap in under 40 words."}]},
            ],
        });
        let r = helper_task(&bytes(&recap)).unwrap();
        assert_eq!(r.helper, Helper::Recap);
        assert!(r.prompt.contains("Built it; tests next."));
        assert_eq!(r.format, AnswerFormat::Text(MAX_RECAP_CHARS));
    }

    #[test]
    fn anything_else_stays() {
        // Tools: a real turn, not a helper.
        let mut with_tools = title_request();
        with_tools["tools"] = json!([{"name": "Bash"}]);
        assert!(helper_task(&bytes(&with_tools)).is_none());
        // A schema this version does not know: Claude Code changed the request.
        let mut other = title_request();
        other["output_config"]["format"] = schema(&["title", "emoji"]);
        assert!(helper_task(&bytes(&other)).is_none());
        let mut none = title_request();
        none.as_object_mut().unwrap().remove("output_config");
        assert!(helper_task(&bytes(&none)).is_none());
        // Classifiers and other background requests.
        let classifier = json!({
            "system": "Your task is to process Bash commands that an AI coding agent wants to run.",
            "messages": [{"role": "user", "content": "Command: git status"}],
        });
        assert!(helper_task(&bytes(&classifier)).is_none());
        // The assistant spoke last, or the body is not JSON.
        let mut assistant_last = title_request();
        assistant_last["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role": "assistant", "content": "x"}));
        assert!(helper_task(&bytes(&assistant_last)).is_none());
        assert!(helper_task(b"not json").is_none());
    }

    #[test]
    fn answers_are_checked_and_brought_into_shape() {
        let title = AnswerFormat::Json(vec!["title".into()]);
        assert_eq!(
            check_answer(&title, "```json\n{\"title\": \" Parser flaky test \"}\n```").unwrap(),
            r#"{"title":"Parser flaky test"}"#
        );
        assert_eq!(
            check_answer(&title, r#"{"title":"Парсер","extra":1}"#).unwrap(),
            r#"{"title":"Парсер"}"#
        );
        assert!(check_answer(&title, "Parser flaky test").is_err());
        assert!(check_answer(&title, r#"{"name":"x"}"#).is_err());
        assert!(check_answer(&title, r#"{"title":""}"#).is_err());
        assert!(check_answer(&title, r#"{"title":"a\nb"}"#).is_err());
        assert!(check_answer(&title, &format!(r#"{{"title":"{}"}}"#, "x".repeat(300))).is_err());
        let both = AnswerFormat::Json(vec!["title".into(), "branch".into()]);
        assert!(check_answer(&both, r#"{"title":"x"}"#).is_err());

        let label = AnswerFormat::Line(MAX_LABEL_CHARS);
        assert_eq!(
            check_answer(&label, "Label: \"Fixed NPE in UserService\"").unwrap(),
            "Fixed NPE in UserService"
        );
        assert_eq!(
            check_answer(&label, "\n- Ran failing tests\n").unwrap(),
            "Ran failing tests"
        );
        assert!(check_answer(&label, "Fixed it\nand more").is_err());
        assert!(check_answer(&label, "\"\"").is_err());

        let recap = AnswerFormat::Text(MAX_RECAP_CHARS);
        assert_eq!(
            check_answer(&recap, " Building the parser; next, run the tests. ").unwrap(),
            "Building the parser; next, run the tests."
        );
        assert!(check_answer(&recap, "```\ncode\n```").is_err());
        assert!(check_answer(&recap, &"word ".repeat(400)).is_err());
    }
}
