//! Rebuilds an assistant message from its stream, so a turn can be continued.

use serde_json::{Map, Value, json};

use crate::rewrite::MAX_BODY_BYTES;

/// Why a stream could not be rebuilt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// An event is not the JSON object the Messages API sends.
    #[error("malformed stream event")]
    Malformed,
    /// The message grew over the body limit.
    #[error("streamed message too large")]
    TooLarge,
}

/// A `type: "tool_use"` block seen in the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// The block's index in the stream.
    pub index: usize,
    /// The tool use id.
    pub id: String,
    /// The tool name.
    pub name: String,
}

/// The state of one streamed message: content blocks with their deltas applied, the stop
/// reason and the usage of `message_start` and `message_delta`.
#[derive(Debug, Default)]
pub struct MessageBuilder {
    blocks: Vec<Option<Map<String, Value>>>,
    partial_json: Vec<String>,
    size: usize,
    /// The `message` object of `message_start`, without content.
    pub start: Option<Map<String, Value>>,
    /// `stop_reason` of the last `message_delta`.
    pub stop_reason: Option<String>,
    /// `usage` of `message_start` overlaid with the fields of every `message_delta`.
    pub usage: Map<String, Value>,
}

impl MessageBuilder {
    /// An empty message.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one event (its `data` parsed). Events of other types are ignored.
    pub fn apply(&mut self, data: &Value) -> Result<(), MessageError> {
        let kind = data.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                let mut message = data
                    .get("message")
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or(MessageError::Malformed)?;
                if let Some(Value::Object(usage)) = message.remove("usage") {
                    self.usage = usage;
                }
                message.remove("content");
                self.start = Some(message);
            }
            "content_block_start" => {
                let index = index_of(data)?;
                let block = data
                    .get("content_block")
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or(MessageError::Malformed)?;
                self.grow(serde_json::to_string(&block).map_or(0, |s| s.len()))?;
                if self.blocks.len() <= index {
                    if index > self.blocks.len() + 1024 {
                        return Err(MessageError::Malformed);
                    }
                    self.blocks.resize(index + 1, None);
                    self.partial_json.resize(index + 1, String::new());
                }
                self.blocks[index] = Some(block);
            }
            "content_block_delta" => {
                let index = index_of(data)?;
                let delta = data.get("delta").ok_or(MessageError::Malformed)?;
                let block = self
                    .blocks
                    .get_mut(index)
                    .and_then(Option::as_mut)
                    .ok_or(MessageError::Malformed)?;
                let text = |field: &str| delta.get(field).and_then(Value::as_str).unwrap_or("");
                let (field, piece) = match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => ("text", text("text")),
                    Some("thinking_delta") => ("thinking", text("thinking")),
                    Some("signature_delta") => ("signature", text("signature")),
                    Some("input_json_delta") => ("", text("partial_json")),
                    Some("citations_delta") => {
                        if let Some(c) = delta.get("citation") {
                            let size = c.to_string().len();
                            let list = block
                                .entry("citations")
                                .or_insert_with(|| Value::Array(Vec::new()));
                            if let Value::Array(list) = list {
                                list.push(c.clone());
                            }
                            self.grow(size)?;
                        }
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                let size = piece.len();
                if field.is_empty() {
                    self.partial_json[index].push_str(piece);
                } else {
                    let slot = block
                        .entry(field)
                        .or_insert_with(|| Value::String(String::new()));
                    if let Value::String(s) = slot {
                        s.push_str(piece);
                    }
                }
                self.grow(size)?;
            }
            "content_block_stop" => {
                let index = index_of(data)?;
                let json = self
                    .partial_json
                    .get_mut(index)
                    .map(std::mem::take)
                    .unwrap_or_default();
                if let Some(Some(block)) = self.blocks.get_mut(index)
                    && block.contains_key("input")
                    && !json.is_empty()
                {
                    let input = serde_json::from_str(&json).map_err(|_| MessageError::Malformed)?;
                    block.insert("input".to_owned(), input);
                }
            }
            "message_delta" => {
                if let Some(reason) = data
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.stop_reason = Some(reason.to_owned());
                }
                if let Some(Value::Object(usage)) = data.get("usage") {
                    for (k, v) in usage {
                        self.usage.insert(k.clone(), v.clone());
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The content blocks, in stream order.
    pub fn content(&self) -> Vec<Value> {
        self.blocks
            .iter()
            .flatten()
            .map(|b| Value::Object(b.clone()))
            .collect()
    }

    /// The `tool_use` blocks.
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.blocks
            .iter()
            .enumerate()
            .filter_map(|(index, b)| {
                let b = b.as_ref()?;
                if b.get("type")?.as_str()? != "tool_use" {
                    return None;
                }
                Some(ToolCall {
                    index,
                    id: b.get("id")?.as_str()?.to_owned(),
                    name: b.get("name")?.as_str()?.to_owned(),
                })
            })
            .collect()
    }

    /// The model `message_start` named.
    pub fn model(&self) -> Option<&str> {
        self.start.as_ref()?.get("model")?.as_str()
    }

    /// The whole message as a non-streamed response would carry it.
    pub fn to_message(&self) -> Value {
        let mut m = self.start.clone().unwrap_or_default();
        m.insert("content".to_owned(), Value::Array(self.content()));
        m.insert(
            "stop_reason".to_owned(),
            self.stop_reason.clone().map_or(Value::Null, Value::String),
        );
        m.insert("usage".to_owned(), Value::Object(self.usage.clone()));
        if !m.contains_key("type") {
            m.insert("type".to_owned(), json!("message"));
        }
        Value::Object(m)
    }

    fn grow(&mut self, n: usize) -> Result<(), MessageError> {
        self.size = self.size.saturating_add(n);
        if self.size > MAX_BODY_BYTES {
            Err(MessageError::TooLarge)
        } else {
            Ok(())
        }
    }
}

fn index_of(data: &Value) -> Result<usize, MessageError> {
    data.get("index")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or(MessageError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(events: &[Value]) -> MessageBuilder {
        let mut b = MessageBuilder::new();
        for e in events {
            b.apply(e).unwrap();
        }
        b
    }

    #[test]
    fn rebuilds_text_thinking_and_tool_use() {
        let b = build(&[
            json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"m","content":[],"usage":{"input_tokens":10,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"advisor","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"a\""}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":":1}"}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":42}}),
        ]);
        assert_eq!(
            b.content(),
            vec![
                json!({"type":"thinking","thinking":"hm","signature":"sig"}),
                json!({"type":"text","text":"Hello"}),
                json!({"type":"tool_use","id":"toolu_1","name":"advisor","input":{"a":1}}),
            ]
        );
        assert_eq!(b.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(b.usage["input_tokens"], 10);
        assert_eq!(b.usage["output_tokens"], 42);
        assert_eq!(b.model(), Some("m"));
        assert_eq!(
            b.tool_calls(),
            vec![ToolCall {
                index: 2,
                id: "toolu_1".into(),
                name: "advisor".into()
            }]
        );
    }

    #[test]
    fn refuses_nonsense() {
        let mut b = MessageBuilder::new();
        assert!(
            b.apply(&json!({"type":"content_block_delta","index":0,"delta":{}}))
                .is_err()
        );
        assert!(
            b.apply(&json!({"type":"content_block_start","index":999999,"content_block":{}}))
                .is_err()
        );
        assert!(b.apply(&json!({"type":"message_start"})).is_err());
    }
}
