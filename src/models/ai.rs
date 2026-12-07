use std::fmt;

use laravel::crypt;
use laravel::db::{self, Json};
use laravel::model::model;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::tenancy::with_admin_context;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    OpenAi,
    OpenAiCompatible,
    Anthropic,
    Gemini,
    SubQ,
    SystemOneCompatible,
    Classifier,
}

impl AiProviderKind {
    pub const ALL: [Self; 7] = [
        Self::OpenAi,
        Self::OpenAiCompatible,
        Self::Anthropic,
        Self::Gemini,
        Self::SubQ,
        Self::SystemOneCompatible,
        Self::Classifier,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::SubQ => "subq",
            Self::SystemOneCompatible => "systemone_compatible",
            Self::Classifier => "classifier",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == raw)
    }

    pub fn requires_base_url(self) -> bool {
        matches!(
            self,
            Self::OpenAiCompatible | Self::SystemOneCompatible | Self::Classifier
        )
    }

    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::Anthropic => Some("https://api.anthropic.com/v1"),
            Self::Gemini => Some("https://generativelanguage.googleapis.com/v1beta"),
            Self::SubQ => Some("https://api.subq.ai/v1"),
            Self::OpenAiCompatible | Self::SystemOneCompatible | Self::Classifier => None,
        }
    }
}

impl fmt::Display for AiProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AiCapability {
    Text,
    Vision,
    ImageGeneration,
    Decision,
    Embeddings,
}

impl AiCapability {
    pub const ALL: [Self; 5] = [
        Self::Text,
        Self::Vision,
        Self::ImageGeneration,
        Self::Decision,
        Self::Embeddings,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Vision => "vision",
            Self::ImageGeneration => "image_generation",
            Self::Decision => "decision",
            Self::Embeddings => "embeddings",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|capability| capability.as_str() == raw)
    }
}

impl fmt::Display for AiCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[model]
pub struct AiConnection {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub kind: String,
    pub label: String,
    pub base_url: Option<String>,
    #[serde(skip)]
    pub api_key_encrypted: String,
    pub key_mask: String,
    pub supports_json_schema: bool,
    pub classifier_mapping: Option<serde_json::Value>,
    pub status: String,
    pub last_tested_at: Option<Timestamp>,
    pub created_by: Option<i64>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl AiConnection {
    pub fn provider_kind(&self) -> Option<AiProviderKind> {
        AiProviderKind::parse(&self.kind)
    }

    pub fn api_key(&self) -> laravel::Result<String> {
        crypt::decrypt_string(&self.api_key_encrypted)
    }
}

#[model]
pub struct AiModel {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub connection_id: Uuid,
    pub model_id: String,
    pub display_name: Option<String>,
    pub capabilities: Json<Vec<String>>,
    pub verified_capabilities: Json<Vec<String>>,
    pub input_price_per_mtok: Option<Decimal>,
    pub output_price_per_mtok: Option<Decimal>,
    pub image_price: Option<Decimal>,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl AiModel {
    pub fn declares(&self, capability: AiCapability) -> bool {
        self.capabilities.iter().any(|declared| declared == capability.as_str())
    }
}

#[model]
pub struct AiCapabilityDefault {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub capability: String,
    pub model_ids: Json<Vec<Uuid>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct AiInvocation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Option<i64>,
    pub task: String,
    pub capability: String,
    pub connection_id: Option<Uuid>,
    pub model_id: Option<Uuid>,
    pub status: String,
    pub error_class: Option<String>,
    pub tokens_in: Option<i32>,
    pub tokens_out: Option<i32>,
    pub cost_usd: Option<Decimal>,
    pub latency_ms: Option<i32>,
    pub created_at: Timestamp,
}

/// Encrypts a provider key for storage; the plaintext never leaves this call.
pub fn encrypt_api_key(api_key: &str) -> laravel::Result<String> {
    crypt::encrypt_string(api_key.trim())
}

/// `sk-proj-abc…a9F2`-style mask: a short prefix (for recognising the provider) and the last 4 chars.
pub fn mask_api_key(api_key: &str) -> String {
    let key: Vec<char> = api_key.trim().chars().collect();
    if key.len() <= 8 {
        return "••••".to_string();
    }
    let prefix_len = key.iter().position(|c| *c == '-').map_or(0, |dash| dash + 1).min(4);
    let prefix: String = key[..prefix_len].iter().collect();
    let last4: String = key[key.len() - 4..].iter().collect();
    format!("{prefix}…{last4}")
}

/// Which capabilities a workspace can use right now. A capability counts only when its default's
/// primary model is enabled, declared for that capability, and on a connection that is not revoked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AiCapabilities {
    pub text: bool,
    pub vision: bool,
    pub image_generation: bool,
    pub decision: bool,
    pub embeddings: bool,
}

#[derive(db::FromRow)]
struct ReadyCapabilityRow {
    capability: String,
}

impl AiCapabilities {
    pub async fn for_workspace(workspace_id: Uuid) -> laravel::Result<Self> {
        let rows: Vec<ReadyCapabilityRow> = with_admin_context(async move || {
            db::query!(
                "SELECT DISTINCT d.capability
                 FROM ai_capability_defaults d
                 INNER JOIN ai_models m
                     ON m.workspace_id = d.workspace_id
                    AND d.model_ids @> jsonb_build_array(m.id::text)
                 INNER JOIN ai_connections c
                     ON c.workspace_id = m.workspace_id
                    AND c.id = m.connection_id
                 WHERE d.workspace_id = {workspace_id}
                   AND m.enabled
                   AND m.capabilities @> jsonb_build_array(d.capability)
                   AND c.revoked_at IS NULL"
            )
            .select_as()
            .await
        })
        .await?;

        let mut capabilities = Self::default();
        for row in rows {
            match AiCapability::parse(&row.capability) {
                Some(AiCapability::Text) => capabilities.text = true,
                Some(AiCapability::Vision) => capabilities.vision = true,
                Some(AiCapability::ImageGeneration) => capabilities.image_generation = true,
                Some(AiCapability::Decision) => capabilities.decision = true,
                Some(AiCapability::Embeddings) => capabilities.embeddings = true,
                None => {}
            }
        }
        Ok(capabilities)
    }
}
