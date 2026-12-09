mod anthropic;
mod gemini;
mod openai;
mod subq;
mod systemone;

pub(crate) use systemone::validate_base_url as validate_systemone_base_url;

use laravel::config::app::Environment;
use laravel::http::client::{self, Backoff, PendingRequest, Response};
use laravel::prelude::*;

use typesafe_sdk::SystemOneResponse;

use crate::ai::decision::DecisionRequest;
use crate::ai::errors::AiError;
use crate::ai::request::{AiRequest, AiToolCall};
use crate::http::outbound::{ParsedOutboundUrl, pin_to_checked_addrs, validate_outbound_url, verify_outbound_target};
use crate::models::{AiCapability, AiProviderKind};

/// Everything an adapter needs for one call. The key is decrypted by the caller just before the call.
pub struct ProviderTarget<'a> {
    pub kind: AiProviderKind,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub model_id: &'a str,
    pub supports_json_schema: bool,
    /// Maximum HTTP attempts inside one logical provider call, including the first.
    pub max_http_attempts: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderReply {
    pub text: String,
    pub tokens_in: Option<i32>,
    pub tokens_out: Option<i32>,
    pub tool_calls: Vec<AiToolCall>,
    /// Whether the provider reported that output stopped at the token limit.
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct ProviderDecisionReply {
    pub response: SystemOneResponse,
    pub tokens_in: Option<i32>,
    pub tokens_out: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderModel {
    pub id: String,
    pub display_name: Option<String>,
    /// Capabilities the provider advertises. They are only shown as hints: the user declares capabilities.
    pub capability_hints: Vec<AiCapability>,
}

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    match target.kind {
        AiProviderKind::OpenAi | AiProviderKind::OpenAiCompatible => openai::complete(target, request).await,
        AiProviderKind::Anthropic => anthropic::complete(target, request).await,
        AiProviderKind::Gemini => gemini::complete(target, request).await,
        AiProviderKind::SubQ => subq::complete(target, request).await,
        AiProviderKind::SystemOneCompatible | AiProviderKind::Classifier => Err(AiError::Unsupported),
    }
}

pub(crate) fn decision_answers_match(request: &DecisionRequest, response: &SystemOneResponse) -> bool {
    systemone::answers_match(request, response)
}

pub async fn decide(target: &ProviderTarget<'_>, request: &DecisionRequest) -> Result<ProviderDecisionReply, AiError> {
    match target.kind {
        AiProviderKind::SubQ => subq::decide(target, request).await,
        AiProviderKind::SystemOneCompatible => systemone::decide(target, request).await,
        _ => Err(AiError::Unsupported),
    }
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    match target.kind {
        AiProviderKind::OpenAi | AiProviderKind::OpenAiCompatible => openai::list_models(target).await,
        AiProviderKind::Anthropic => anthropic::list_models(target).await,
        AiProviderKind::Gemini => gemini::list_models(target).await,
        AiProviderKind::SubQ => subq::list_models(target).await,
        AiProviderKind::SystemOneCompatible => systemone::list_models(target).await,
        AiProviderKind::Classifier => Ok(Vec::new()),
    }
}

/// User-supplied base URLs are re-checked on every call so a DNS change cannot point them inward.
async fn guard_base_url(target: &ProviderTarget<'_>) -> Result<Option<ParsedOutboundUrl>, AiError> {
    if !target.kind.requires_base_url() {
        return Ok(None);
    }
    let env = &laravel::config().app.env;
    let allow_local = env.is_local();
    let checked = if matches!(env, Environment::Testing) {
        validate_outbound_url(target.base_url, allow_local)
    } else {
        verify_outbound_target(target.base_url, allow_local).await
    };
    checked.map(Some).map_err(|err| AiError::BlockedUrl(err.to_string()))
}

pub(crate) fn endpoint(target: &ProviderTarget<'_>, path: &str) -> String {
    format!(
        "{}/{}",
        target.base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// Sends with retries on connection failures, 429 and 5xx (honouring `Retry-After`), and maps any
/// failure to an `AiError` without echoing the response body, which may contain the key.
pub(crate) async fn send(
    target: &ProviderTarget<'_>,
    request: PendingRequest,
    timeout: std::time::Duration,
) -> Result<Response, AiError> {
    let request = match guard_base_url(target).await? {
        Some(checked) => pin_to_checked_addrs(request, &checked),
        None => request,
    };
    let response = request
        .timeout(timeout)
        .retry(target.max_http_attempts, Backoff::exponential(250.milliseconds()))
        .retry_when(|error, _attempt| match error {
            client::Error::Connection(_) => true,
            client::Error::Status(response) => {
                let status = response.status().as_u16();
                status == 429 || status >= 500
            }
            _ => false,
        })
        .total_timeout(timeout * 2)
        .await
        .map_err(AiError::from_client)?;
    if !response.successful() {
        return Err(AiError::from_status(response.status().as_u16()));
    }
    Ok(response)
}

pub(crate) fn json_body(response: &Response) -> Result<serde_json::Value, AiError> {
    response.json::<serde_json::Value>().map_err(|_| AiError::SchemaInvalid)
}

pub(crate) fn token_count(value: &serde_json::Value) -> Option<i32> {
    value.as_i64().and_then(|n| i32::try_from(n).ok())
}
