use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

#[derive(Clone, Debug)]
pub enum Part {
    Text(String),
    Image { mime: String, data: Vec<u8> },
}

impl Part {
    pub(crate) fn base64(data: &[u8]) -> String {
        STANDARD.encode(data)
    }
}

/// A JSON Schema the reply must satisfy. Use `additionalProperties: false` and list every property
/// in `required` so OpenAI strict mode accepts it.
#[derive(Clone, Debug)]
pub struct OutputSchema {
    pub name: String,
    pub schema: Value,
}

#[derive(Clone, Debug)]
pub struct AiRequest {
    pub system: String,
    pub parts: Vec<Part>,
    pub schema: Option<OutputSchema>,
    pub max_tokens: u32,
    pub temperature: f32,
    pub timeout: Duration,
}

impl AiRequest {
    pub fn new(system: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            parts: Vec::new(),
            schema: None,
            max_tokens: 1024,
            temperature: 0.0,
            timeout: Duration::from_secs(60),
        }
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.parts.push(Part::Text(text.into()));
        self
    }

    pub fn image(mut self, mime: impl Into<String>, data: Vec<u8>) -> Self {
        self.parts.push(Part::Image {
            mime: mime.into(),
            data,
        });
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

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn has_images(&self) -> bool {
        self.parts.iter().any(|part| matches!(part, Part::Image { .. }))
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
}
