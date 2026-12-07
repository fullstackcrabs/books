use super::{ProviderDecisionReply, ProviderModel, ProviderReply, ProviderTarget, openai, systemone};
use crate::ai::decision::DecisionRequest;
use crate::ai::errors::AiError;
use crate::ai::request::AiRequest;
use crate::models::AiCapability;

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    if target.model_id.starts_with("subq-snap") {
        return Err(AiError::Unsupported);
    }
    openai::complete(target, request).await
}

pub async fn decide(target: &ProviderTarget<'_>, request: &DecisionRequest) -> Result<ProviderDecisionReply, AiError> {
    if !target.model_id.starts_with("subq-snap") {
        return Err(AiError::Unsupported);
    }
    systemone::decide_inline_images(target, request).await
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    let models = openai::list_models(target).await?;
    Ok(models
        .into_iter()
        .map(|mut model| {
            let id = model.id.to_ascii_lowercase();
            model.capability_hints = if id.starts_with("subq-snap") {
                vec![AiCapability::Decision, AiCapability::Vision]
            } else if id.starts_with("subq-savant") {
                vec![AiCapability::Text, AiCapability::Vision]
            } else {
                model.capability_hints
            };
            model
        })
        .collect())
}
