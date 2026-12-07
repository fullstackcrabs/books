use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

#[derive(Clone, Debug)]
pub enum Part {
    Text(String),
    Image {
        mime: String,
        data: Vec<u8>,
    },
    File {
        filename: String,
        mime: Option<String>,
        data: Vec<u8>,
    },
}

impl Part {
    pub(crate) fn base64(data: &[u8]) -> String {
        STANDARD.encode(data)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug)]
pub struct AiTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub strict: bool,
}

impl AiTool {
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
            strict: true,
        }
    }
}

#[derive(Clone, Debug)]
pub enum AiMessage {
    User(Vec<Part>),
    Assistant {
        content: Option<String>,
        tool_calls: Vec<AiToolCall>,
    },
    ToolResult {
        tool_call_id: String,
        content: String,
    },
}

/// A JSON Schema the reply must satisfy. Use `additionalProperties: false` and list every property
/// in `required` so strict provider modes accept it.
#[derive(Clone, Debug)]
pub struct OutputSchema {
    pub name: String,
    pub schema: Value,
}

#[derive(Clone, Debug)]
pub struct AiRequest {
    pub system: String,
    pub messages: Vec<AiMessage>,
    pub schema: Option<OutputSchema>,
    pub tools: Vec<AiTool>,
    pub max_tokens: u32,
    pub temperature: f32,
    pub reasoning_effort: Option<String>,
    pub timeout: Duration,
}

impl AiRequest {
    pub fn new(system: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            messages: Vec::new(),
            schema: None,
            tools: Vec::new(),
            max_tokens: 1024,
            temperature: 0.0,
            reasoning_effort: None,
            timeout: Duration::from_secs(60),
        }
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.push_part(Part::Text(text.into()));
        self
    }

    pub fn image(mut self, mime: impl Into<String>, data: Vec<u8>) -> Self {
        self.push_part(Part::Image {
            mime: mime.into(),
            data,
        });
        self
    }

    pub fn file(mut self, filename: impl Into<String>, mime: Option<String>, data: Vec<u8>) -> Self {
        self.push_part(Part::File {
            filename: filename.into(),
            mime,
            data,
        });
        self
    }

    pub fn message(mut self, message: AiMessage) -> Self {
        self.messages.push(message);
        self
    }

    pub fn assistant(mut self, content: Option<String>, tool_calls: Vec<AiToolCall>) -> Self {
        self.messages.push(AiMessage::Assistant { content, tool_calls });
        self
    }

    pub fn tool_result(mut self, tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        self.messages.push(AiMessage::ToolResult {
            tool_call_id: tool_call_id.into(),
            content: content.into(),
        });
        self
    }

    pub fn tool(mut self, tool: AiTool) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn schema(mut self, name: impl Into<String>, schema: Value) -> Self {
        self.schema = Some(OutputSchema {
            name: name.into(),
            schema,
        });
        self
    }

    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    pub fn reasoning_effort(mut self, effort: impl Into<String>) -> Self {
        self.reasoning_effort = Some(effort.into());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn has_images(&self) -> bool {
        self.messages.iter().any(|message| match message {
            AiMessage::User(parts) => parts.iter().any(|part| matches!(part, Part::Image { .. })),
            _ => false,
        })
    }

    /// Whether the request carries visual/document input. Books groups OCR-like PDF and image
    /// understanding under the vision capability even when a provider accepts it as a file part.
    pub fn requires_vision(&self) -> bool {
        self.messages.iter().any(|message| match message {
            AiMessage::User(parts) => parts.iter().any(|part| match part {
                Part::Image { .. } => true,
                Part::File { filename, mime, .. } => {
                    mime.as_deref()
                        .is_some_and(|mime| mime.starts_with("image/") || mime == "application/pdf")
                        || mime.is_none() && filename.to_ascii_lowercase().ends_with(".pdf")
                }
                Part::Text(_) => false,
            }),
            _ => false,
        })
    }

    /// The system prompt with the schema spelled out, for providers or servers without native
    /// structured output.
    pub(crate) fn system_with_schema_instructions(&self) -> String {
        match &self.schema {
            Some(schema) => format!(
                "{}\n\nReply with a single JSON object and nothing else. It must match this JSON Schema:\n{}",
                self.system, schema.schema
            ),
            None => self.system.clone(),
        }
    }

    fn push_part(&mut self, part: Part) {
        match self.messages.last_mut() {
            Some(AiMessage::User(parts)) => parts.push(part),
            _ => self.messages.push(AiMessage::User(vec![part])),
        }
    }
}
