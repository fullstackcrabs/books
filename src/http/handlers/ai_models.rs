use laravel::auth::Auth;
use laravel::db::{self, Json as DbJson};
use laravel::http::{Json, Request, StatusCode};
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use serde::Deserialize;
use serde_json::Value;

use crate::http::handlers::ai_connections::{AiResourceParam, find_connection, with_id};
use crate::http::handlers::ai_settings::{AiAdmin, capability_list, parse_json, settings_payload};
use crate::models::{AiModel, User};

#[derive(Deserialize)]
struct StoreModelPayload {
    connection_id: Uuid,
    model_id: String,
    #[serde(flatten)]
    fields: ModelFields,
}

/// The editable fields of a model. Updates replace all of them, so the form always sends the full set.
#[derive(Deserialize)]
struct ModelFields {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    input_price_per_mtok: Option<String>,
    #[serde(default)]
    output_price_per_mtok: Option<String>,
    #[serde(default)]
    image_price: Option<String>,
}

fn default_true() -> bool {
    true
}

struct CleanFields {
    display_name: Option<String>,
    capabilities: DbJson<Vec<String>>,
    enabled: bool,
    input_price: Option<String>,
    output_price: Option<String>,
    image_price: Option<String>,
}

impl ModelFields {
    fn clean(self) -> laravel::Result<CleanFields> {
        let display_name = self
            .display_name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        if display_name.as_ref().is_some_and(|name| name.chars().count() > 120) {
            laravel::abort!(422, "Display name must be 120 characters or fewer.");
        }
        Ok(CleanFields {
            display_name,
            capabilities: capability_list(&self.capabilities)?,
            enabled: self.enabled,
            input_price: price(self.input_price_per_mtok)?,
            output_price: price(self.output_price_per_mtok)?,
            image_price: price(self.image_price)?,
        })
    }
}

/// An unknown price stays NULL so spend is reported as unknown rather than zero.
fn price(raw: Option<String>) -> laravel::Result<Option<String>> {
    match raw.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => match value.parse::<f64>() {
            Ok(parsed) if parsed.is_finite() && (0.0..1_000_000.0).contains(&parsed) => Ok(Some(value.to_string())),
            _ => laravel::abort!(422, "Prices must be non-negative USD amounts."),
        },
    }
}

pub async fn store(auth: Auth<User>, request: Request) -> laravel::Result<(StatusCode, Json<Value>)> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let payload: StoreModelPayload = parse_json(&request)?;
    let model_id = payload.model_id.trim().to_string();
    if model_id.is_empty() || model_id.chars().count() > 200 {
        laravel::abort!(422, "Enter the provider's model ID.");
    }
    let fields = payload.fields.clean()?;
    let connection_id = payload.connection_id;
    let ws_id = admin.ws_id;
    let id = str::uuid();

    let payload = admin
        .run(async move || {
            find_connection(ws_id, connection_id).await?;
            let existing: Option<Uuid> = db::query!(
                "SELECT id FROM ai_models
                 WHERE workspace_id = {ws_id} AND connection_id = {connection_id} AND model_id = {model_id}"
            )
            .select_one_as()
            .await?;
            if existing.is_some() {
                laravel::abort!(422, "That model is already added to this connection.");
            }
            let CleanFields {
                display_name,
                capabilities,
                enabled,
                input_price,
                output_price,
                image_price,
            } = fields;
            db::query!(
                "INSERT INTO ai_models
                     (id, workspace_id, connection_id, model_id, display_name, capabilities, enabled,
                      input_price_per_mtok, output_price_per_mtok, image_price)
                 VALUES ({id}, {ws_id}, {connection_id}, {model_id}, {display_name}, {capabilities}, {enabled},
                         {input_price}::numeric, {output_price}::numeric, {image_price}::numeric)"
            )
            .insert()
            .await?;
            settings_payload(ws_id).await
        })
        .await?;
    Ok((StatusCode::CREATED, Json(with_id(payload, "model_id", id))))
}

pub async fn update(
    auth: Auth<User>,
    Params(AiResourceParam { id, .. }): Params<AiResourceParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let fields: ModelFields = parse_json(&request)?;
    let CleanFields {
        display_name,
        capabilities,
        enabled,
        input_price,
        output_price,
        image_price,
    } = fields.clean()?;
    let ws_id = admin.ws_id;

    let payload = admin
        .run(async move || {
            let model = find_model(ws_id, id).await?;
            let verified = DbJson(
                model
                    .verified_capabilities
                    .0
                    .into_iter()
                    .filter(|capability| capabilities.0.contains(capability))
                    .collect::<Vec<_>>(),
            );
            db::query!(
                "UPDATE ai_models
                 SET display_name = {display_name},
                     capabilities = {capabilities},
                     verified_capabilities = {verified},
                     enabled = {enabled},
                     input_price_per_mtok = {input_price}::numeric,
                     output_price_per_mtok = {output_price}::numeric,
                     image_price = {image_price}::numeric,
                     updated_at = now()
                 WHERE workspace_id = {ws_id} AND id = {id}"
            )
            .update()
            .await?;
            prune_from_chains(ws_id, id, enabled.then_some(&capabilities)).await?;
            settings_payload(ws_id).await
        })
        .await?;
    Ok(Json(payload))
}

pub async fn destroy(
    auth: Auth<User>,
    Params(AiResourceParam { id, .. }): Params<AiResourceParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let ws_id = admin.ws_id;

    let payload = admin
        .run(async move || {
            find_model(ws_id, id).await?;
            db::query!("DELETE FROM ai_models WHERE workspace_id = {ws_id} AND id = {id}")
                .delete()
                .await?;
            prune_from_chains(ws_id, id, None).await?;
            settings_payload(ws_id).await
        })
        .await?;
    Ok(Json(payload))
}

/// Drops a model from every chain it can no longer serve, so saved chains only hold eligible models.
/// `capabilities` is the model's remaining declarations, or `None` when it is disabled or deleted.
async fn prune_from_chains(ws_id: Uuid, id: Uuid, capabilities: Option<&DbJson<Vec<String>>>) -> laravel::Result<()> {
    let id_text = id.to_string();
    let keep_all = capabilities.is_none();
    let declared = capabilities.cloned().unwrap_or(DbJson(Vec::new()));
    db::query!(
        "UPDATE ai_capability_defaults
         SET model_ids = model_ids - {id_text}::text, updated_at = now()
         WHERE workspace_id = {ws_id}
           AND model_ids @> jsonb_build_array({id_text}::text)
           AND ({keep_all} OR NOT ({declared}::jsonb @> jsonb_build_array(capability)))"
    )
    .update()
    .await?;
    db::query!("DELETE FROM ai_capability_defaults WHERE workspace_id = {ws_id} AND model_ids = '[]'::jsonb")
        .delete()
        .await?;
    if keep_all {
        db::query!(
            "UPDATE ai_task_overrides
             SET model_ids = model_ids - {id_text}::text, updated_at = now()
             WHERE workspace_id = {ws_id} AND model_ids @> jsonb_build_array({id_text}::text)"
        )
        .update()
        .await?;
        db::query!("DELETE FROM ai_task_overrides WHERE workspace_id = {ws_id} AND model_ids = '[]'::jsonb")
            .delete()
            .await?;
    }
    Ok(())
}

pub async fn find_model(ws_id: Uuid, id: Uuid) -> laravel::Result<AiModel> {
    let model: Option<AiModel> = db::query!(
        "SELECT m.* FROM ai_models m
         INNER JOIN ai_connections c ON c.id = m.connection_id AND c.revoked_at IS NULL
         WHERE m.workspace_id = {ws_id} AND m.id = {id}"
    )
    .select_one_as()
    .await?;
    match model {
        Some(model) => Ok(model),
        None => laravel::abort!(404, "AI model not found."),
    }
}
