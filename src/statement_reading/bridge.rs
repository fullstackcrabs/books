use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::accounting::money::normalize_currency;
use crate::ingestion::{
    ArtifactKind, EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDedupeHashInput,
    NewArtifact, NewEnvelope, NewItem, RetentionState, ReviewState, SourceChannel, StorageBackend, item_dedupe_hash,
};
use crate::statement_reading::extraction::{
    ExtractionSource, ExtractionStatus, Severity, StatementExtraction, parse_money, valid_bbox,
};

pub const EXTRACTION_BRIDGE_VERSION: &str = "statement-extraction-bridge.v1";
pub const SEMANTIC_INPUT_MODE: &str = "rendered_png";
pub const EXTRACTION_TEXT_NORMALIZER_VERSION: &str = "books.extraction-text-normalizer.v1";
const MAX_EVIDENCE_JSON_BYTES: usize = 1024 * 1024;
const MAX_LINE_PROVENANCE: usize = 500;
const MAX_TEXT_CHARS: usize = 1024;
const EXTRACTION_EVIDENCE_SCHEMA_VERSION: &str = "books.ingestion.extraction_evidence.v2";
const LINE_IDENTITY_ALGORITHM: &str = "books.ingestion.extraction-line-sha256-chain.v1";
const LINE_IDENTITY_DOMAIN: &[u8] = b"books.ingestion.extraction_line_identity.v2|";
const LINE_CHAIN_DOMAIN: &[u8] = b"books.ingestion.extraction_line_chain.v2|";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeDisposition {
    Bridged,
    AlreadyBridged,
    Quarantined,
    NotApplicable,
}

#[derive(Debug, Clone, Copy)]
pub struct BridgeOutcome {
    pub disposition: BridgeDisposition,
    pub envelope_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct ExtractionBridgeRow {
    status: String,
    page_count: i32,
    filename: String,
    content_type: String,
    file_sha256: String,
    file_data: Option<Vec<u8>>,
    source: String,
    model: Option<String>,
    prompt_version: Option<String>,
    result: Option<db::Json<Value>>,
}

#[derive(db::FromRow)]
struct ExtractionPageBridgeRow {
    page_index: i32,
    png: Option<Vec<u8>>,
    width: i32,
    height: i32,
    status: String,
    result: Option<db::Json<Value>>,
    model: Option<String>,
}

#[derive(db::FromRow)]
struct ExistingEnvelopeRow {
    id: Uuid,
    source_channel: String,
    target_kind: String,
    source_key: String,
    ingestion_idempotency_key: String,
    payload_sha256: String,
    normalized_payload_sha256: Option<String>,
    semantic_input_mode: Option<String>,
    prompt_version: Option<String>,
}

struct LinePlan {
    item: NewItem,
    review_reasons: Vec<String>,
}

struct ExtractionEvidenceContext<'a> {
    extraction_row_model: Option<&'a str>,
    extraction_row_source: &'a str,
    extraction_row_prompt_version: Option<&'a str>,
    semantic_input_mode: Option<&'a str>,
    financial_account_id: Option<Uuid>,
    result_sha256: String,
    line_identity_chain_sha256: Option<String>,
}

pub struct StatementExtractionBridge;

impl StatementExtractionBridge {
    /// Must run inside the tenant transaction. The statement extraction row lock serializes
    /// concurrent bridge attempts, so a replay observes the first exactly-once envelope.
    pub async fn bridge(workspace_id: Uuid, extraction_id: Uuid) -> laravel::Result<BridgeOutcome> {
        let extraction_id_for_lock = extraction_id;
        db::query!(
            "SELECT id FROM statement_extractions
             WHERE workspace_id = {workspace_id} AND id = {extraction_id_for_lock}
             FOR UPDATE"
        )
        .statement()
        .await?;

        let extraction: Option<ExtractionBridgeRow> = db::query!(
            "SELECT status, page_count, filename, content_type, file_sha256, file_data, source, model, prompt_version, result
             FROM statement_extractions
             WHERE workspace_id = {workspace_id} AND id = {extraction_id}"
        )
        .select_one_as()
        .await?;
        let Some(extraction) = extraction else {
            return Err(laravel::Error::msg("statement extraction not found"));
        };
        if extraction.status != ExtractionStatus::Completed.as_str() {
            return Ok(BridgeOutcome {
                disposition: BridgeDisposition::NotApplicable,
                envelope_id: None,
            });
        }
        let result_json = extraction
            .result
            .clone()
            .map(|db::Json(result)| result)
            .unwrap_or(Value::Null);
        let parsed_result = serde_json::from_value::<StatementExtraction>(result_json.clone());
        let content_type = extraction.content_type.to_ascii_lowercase();
        let source_channel = match content_type.as_str() {
            "application/pdf" => Some(SourceChannel::PdfStatement),
            "image/png" | "image/jpeg" => Some(SourceChannel::ImageStatement),
            _ => None,
        };
        let source_key = extraction_source_key(extraction_id);
        let idempotency_key = extraction_idempotency_key(extraction_id);
        let payload_sha256 = extraction.file_sha256.clone();

        let pages: Vec<ExtractionPageBridgeRow> = db::query!(
            "SELECT page_index, png, width, height, status, result, model
             FROM statement_extraction_pages
             WHERE workspace_id = {workspace_id} AND extraction_id = {extraction_id}
             ORDER BY page_index ASC"
        )
        .select_as()
        .await?;

        let normalized_payload_sha256 = match &parsed_result {
            Ok(result) => {
                normalized_payload_hash(result, &extraction.file_sha256, extraction.prompt_version.as_deref())
            }
            Err(_) => malformed_normalized_payload_hash(
                &result_json,
                &extraction.file_sha256,
                extraction.prompt_version.as_deref(),
            ),
        };

        let semantic_input_mode = match &parsed_result {
            Ok(result) if extraction.source == "vision" && result.source == ExtractionSource::Vision => {
                Some(SEMANTIC_INPUT_MODE)
            }
            _ => None,
        };

        let row_prompt_version = extraction
            .prompt_version
            .as_deref()
            .filter(|version| !version.trim().is_empty());
        let prompt_version = match (&parsed_result, row_prompt_version) {
            (Ok(result), Some(row_version)) => {
                let result_version = result.prompt_version.as_str();
                (!result_version.trim().is_empty() && result_version == row_version).then_some(row_version)
            }
            _ => None,
        };

        let existing: Option<ExistingEnvelopeRow> = db::query!(
            "SELECT id, source_channel, target_kind, source_key, ingestion_idempotency_key,
                    payload_sha256, normalized_payload_sha256, semantic_input_mode, prompt_version
             FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND source_extraction_id = {extraction_id}"
        )
        .select_one_as()
        .await?;
        if let Some(existing) = existing {
            let coherent = Some(existing.source_channel.as_str()) == source_channel.map(SourceChannel::as_str)
                && existing.target_kind == IngestionTargetKind::ReconciliationStatementCandidate.as_str()
                && existing.source_key == source_key
                && existing.ingestion_idempotency_key == idempotency_key
                && existing.payload_sha256 == payload_sha256
                && existing.normalized_payload_sha256.as_deref() == Some(normalized_payload_sha256.as_str())
                && existing.semantic_input_mode.as_deref() == semantic_input_mode
                && existing.prompt_version.as_deref() == prompt_version;
            if !coherent {
                return Err(laravel::Error::msg(format!(
                    "bridge_identity_conflict for extraction {extraction_id}"
                )));
            }
            return Ok(BridgeOutcome {
                disposition: BridgeDisposition::AlreadyBridged,
                envelope_id: Some(existing.id),
            });
        }

        let result = match parsed_result {
            Ok(result) => result,
            Err(error) => {
                let Some(source_channel) = source_channel else {
                    return Err(laravel::Error::msg(format!(
                        "unsupported_statement_content_type:{content_type}"
                    )));
                };
                return quarantine_malformed_extraction(MalformedExtractionInput {
                    workspace_id,
                    extraction_id,
                    extraction: &extraction,
                    result_json: &result_json,
                    pages: &pages,
                    normalized_payload_sha256,
                    source_channel,
                    parse_error: &error,
                })
                .await;
            }
        };

        let mut hard_errors = Vec::new();
        if result.status != ExtractionStatus::Completed {
            hard_errors.push(format!(
                "extraction_result_status_inconsistency:row=completed:result={}",
                result.status.as_str()
            ));
        }
        if extraction.source != "vision" {
            hard_errors.push(format!("unsupported_extraction_source:row={}", extraction.source));
        }
        if result.source != ExtractionSource::Vision {
            hard_errors.push(format!(
                "unsupported_extraction_source:result={}",
                result.source.as_str()
            ));
        }
        let result_prompt_version = Some(result.prompt_version.as_str()).filter(|version| !version.trim().is_empty());
        if row_prompt_version.is_none() {
            hard_errors.push("missing_extraction_row_prompt_provenance".to_string());
        }
        if result_prompt_version.is_none() {
            hard_errors.push("missing_result_prompt_provenance".to_string());
        }
        if let (Some(row), Some(result)) = (row_prompt_version, result_prompt_version)
            && row != result
        {
            hard_errors.push(format!("prompt_provenance_mismatch:row={row}:result={result}"));
        }
        if source_channel.is_none() {
            hard_errors.push(format!("unsupported_statement_content_type:{content_type}"));
        }
        if extraction.page_count < 1 || pages.len() != extraction.page_count as usize {
            hard_errors.push(format!(
                "inconsistent_page_count:recorded={}:stored={}",
                extraction.page_count,
                pages.len()
            ));
        }
        for (offset, page) in pages.iter().enumerate() {
            if page.page_index != offset as i32 {
                hard_errors.push(format!("missing_or_unordered_page_evidence:{}", page.page_index));
            }
            if page.png.as_ref().is_none_or(|png| png.is_empty()) {
                hard_errors.push(format!("missing_rendered_page_png:{}", page.page_index));
            }
            if page.status != "completed" || page.result.is_none() {
                hard_errors.push(format!("unread_or_missing_page_result:{}", page.page_index));
            } else if let Some(db::Json(page_result)) = &page.result
                && serde_json::from_value::<crate::statement_reading::extraction::PageReading>(page_result.clone())
                    .is_err()
            {
                hard_errors.push(format!("malformed_page_result:{}", page.page_index));
            }
            if page.width <= 0 || page.height <= 0 {
                hard_errors.push(format!("invalid_rendered_page_geometry:{}", page.page_index));
            }
        }
        let extraction_row_model = extraction
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let result_model = result.model.as_deref().map(str::trim).filter(|model| !model.is_empty());
        if extraction_row_model.is_none() {
            hard_errors.push("missing_extraction_row_model_provenance".to_string());
        }
        if result_model.is_none() {
            hard_errors.push("missing_result_model_provenance".to_string());
        }
        let mut page_models = std::collections::BTreeSet::new();
        for page in pages
            .iter()
            .filter(|page| page.status == "completed" && page.result.is_some())
        {
            if let Some(model) = page.model.as_deref().map(str::trim).filter(|model| !model.is_empty()) {
                page_models.insert(model.to_string());
            } else {
                hard_errors.push(format!("missing_page_model_provenance:{}", page.page_index));
            }
        }
        if page_models.len() > 1 {
            hard_errors.push("inconsistent_page_model_provenance".to_string());
        }
        if let Some(page_model) = page_models.iter().next()
            && page_models.len() == 1
        {
            if result_model.is_some_and(|model| model != page_model)
                || extraction_row_model.is_some_and(|model| model != page_model)
            {
                hard_errors.push(format!(
                    "model_provenance_mismatch:row={}:result={}:page={page_model}",
                    extraction_row_model.unwrap_or("missing"),
                    result_model.unwrap_or("missing"),
                ));
            }
        } else if extraction_row_model.is_some() && result_model.is_some() && extraction_row_model != result_model {
            hard_errors.push(format!(
                "model_provenance_mismatch:row={}:result={}",
                extraction_row_model.unwrap_or("missing"),
                result_model.unwrap_or("missing"),
            ));
        }
        if result.pages.len() != extraction.page_count as usize {
            hard_errors.push(format!(
                "inconsistent_result_page_count:recorded={}:result={}",
                extraction.page_count,
                result.pages.len()
            ));
        }
        let mut seen_result_pages = vec![false; extraction.page_count.max(0) as usize];
        for page in &result.pages {
            if page.index < 0 || page.index >= extraction.page_count || !page.read {
                hard_errors.push(format!("unread_result_page:{}", page.index));
            } else if seen_result_pages[page.index as usize] {
                hard_errors.push(format!("duplicate_result_page:{}", page.index));
            } else {
                seen_result_pages[page.index as usize] = true;
                if let Some(stored) = pages.iter().find(|stored| stored.page_index == page.index)
                    && (stored.width != page.width || stored.height != page.height)
                {
                    hard_errors.push(format!("result_page_geometry_mismatch:{}", page.index));
                }
            }
        }
        for (index, seen) in seen_result_pages.iter().enumerate() {
            if !seen {
                hard_errors.push(format!("missing_result_page:{index}"));
            }
        }
        if !result.classification.is_statement {
            hard_errors.push("non_statement_extraction".to_string());
        }

        let original_bytes = extraction.file_data.clone();
        let original_upload_sha256 = original_bytes
            .as_ref()
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| hex::encode(Sha256::digest(bytes)));
        if original_upload_sha256
            .as_deref()
            .is_some_and(|actual| actual != extraction.file_sha256)
        {
            hard_errors.push("original_upload_sha256_mismatch".to_string());
        }

        let currency = result
            .account
            .currency_code
            .as_deref()
            .map(str::trim)
            .filter(|currency| {
                currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase()) && *currency != "XXX"
            })
            .and_then(|currency| normalize_currency(currency).ok());
        if currency.is_none() {
            hard_errors.push("missing_or_unusable_currency".to_string());
        }

        let mut financial_account_id = None;
        if let Some(candidate_id) = result.account.financial_account_id {
            let account_currency: Option<String> = db::query!(
                "SELECT currency_code FROM financial_accounts
                 WHERE workspace_id = {workspace_id} AND id = {candidate_id}"
            )
            .scalar()
            .await?;
            if let Some(account_currency) = account_currency
                && let Some(currency) = currency.as_deref()
            {
                if account_currency == currency {
                    financial_account_id = Some(candidate_id);
                } else {
                    hard_errors.push(format!(
                        "currency_mismatch:extraction={currency}:account={account_currency}"
                    ));
                }
            }
        }

        if financial_account_id.is_none()
            && let Some(currency) = currency.as_deref()
        {
            let workspace_currency: Option<String> =
                db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id}")
                    .scalar()
                    .await?;
            if workspace_currency.as_deref() != Some(currency) {
                hard_errors.push(format!(
                    "currency_mismatch:extraction={currency}:workspace={}",
                    workspace_currency.as_deref().unwrap_or("missing")
                ));
            }
        }

        let mut line_plans = Vec::new();
        if hard_errors.is_empty()
            && let Some(currency) = currency.clone()
        {
            let mut global_review_reasons = Vec::new();
            for check in &result.checks {
                if !check.passed {
                    let prefix = match check.severity {
                        Severity::Warning => "extraction_check_warning",
                        Severity::Error => "extraction_check_error",
                    };
                    global_review_reasons.push(format!("{prefix}:{}", check.name));
                }
            }
            if content_type == "application/pdf" {
                global_review_reasons.push("renderer_provenance_incomplete:poppler_version_unrecorded".to_string());
            }
            for (index, line) in result.lines.iter().enumerate() {
                match plan_line(workspace_id, extraction_id, index, line, &currency, &pages) {
                    Ok(mut plan) => {
                        plan.review_reasons.extend(global_review_reasons.iter().cloned());
                        line_plans.push(plan);
                    }
                    Err(reason) => hard_errors.push(format!("line:{index}:{reason}")),
                }
            }
        }

        if source_channel.is_none() {
            return Err(laravel::Error::msg(format!(
                "unsupported_statement_content_type:{content_type}"
            )));
        }

        let correlation_id = str::uuid();
        let actor = IngestionActor::job(correlation_id);
        let mut envelope_input = NewEnvelope::manual(
            workspace_id,
            source_channel.unwrap_or(SourceChannel::PdfStatement),
            IngestionTargetKind::ReconciliationStatementCandidate,
            source_key,
            idempotency_key,
            payload_sha256,
            None,
        );
        envelope_input.financial_account_id = financial_account_id;
        envelope_input.source_extraction_id = Some(extraction_id);
        envelope_input.external_object_id = Some(extraction_id.to_string());
        envelope_input.normalized_payload_sha256 = Some(normalized_payload_sha256);
        envelope_input.filename = Some(extraction.filename.clone());
        envelope_input.content_type = Some(content_type.clone());
        envelope_input.byte_size = original_bytes.as_ref().map(|bytes| bytes.len() as i64);
        envelope_input.extraction_version = Some(EXTRACTION_BRIDGE_VERSION.to_string());
        envelope_input.model_version = result.model.clone();
        envelope_input.normalization_version = Some(EXTRACTION_TEXT_NORMALIZER_VERSION.to_string());
        envelope_input.semantic_input_mode = semantic_input_mode.map(str::to_string);
        envelope_input.prompt_version = prompt_version.map(str::to_string);

        let envelope = IngestionService::create_envelope(envelope_input, actor).await?;

        copy_original_and_page_artifacts(ArtifactCopyInput {
            workspace_id,
            envelope_id: envelope.id,
            content_type: &content_type,
            declared_file_sha256: &extraction.file_sha256,
            original_bytes: original_bytes.as_deref(),
            original_upload_sha256: original_upload_sha256.as_deref(),
            pages: &pages,
            actor,
            hard_errors: &mut hard_errors,
            semantic_input_mode,
        })
        .await?;

        let result_sha256: String = db::query!(
            "SELECT encode(sha256(convert_to((result)::text, 'UTF8')), 'hex')
             FROM statement_extractions
             WHERE workspace_id = {workspace_id} AND id = {extraction_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("statement extraction result digest missing"))?;
        let line_identity_chain_sha256 = if hard_errors.is_empty() {
            let chain = extraction_line_chain_sha256(&result, &line_plans, extraction_id, financial_account_id);
            if chain.is_none() {
                hard_errors.push("line_identity_digest_unavailable".to_string());
            }
            chain
        } else {
            None
        };
        let evidence = bounded_extraction_evidence_json(
            &result,
            &pages,
            &hard_errors,
            ExtractionEvidenceContext {
                extraction_row_model: extraction.model.as_deref(),
                extraction_row_source: extraction.source.as_str(),
                extraction_row_prompt_version: extraction.prompt_version.as_deref(),
                semantic_input_mode,
                financial_account_id,
                result_sha256,
                line_identity_chain_sha256,
            },
        );
        let evidence_bytes = serde_json::to_vec(&evidence)?;
        if evidence_bytes.len() <= MAX_EVIDENCE_JSON_BYTES {
            let evidence_artifact = IngestionService::create_artifact(
                NewArtifact {
                    workspace_id,
                    envelope_id: envelope.id,
                    artifact_kind: ArtifactKind::ExtractionEvidence,
                    storage_backend: StorageBackend::PostgresBytea,
                    storage_key: None,
                    data: Some(evidence_bytes.clone()),
                    sha256: hex::encode(Sha256::digest(&evidence_bytes)),
                    content_type: "application/json".to_string(),
                    byte_size: evidence_bytes.len() as i64,
                    page_index: None,
                    renderer_name: None,
                    renderer_version: None,
                    normalized_transform: Some(json!({
                        "coordinate_space": "final_normalized_page_1000",
                        "normalization_version": 1,
                        "semantic_input_mode": semantic_input_mode,
                        "redaction": "provider_prompts_replies_and_secrets_never_included",
                    })),
                    retention_state: RetentionState::Retained,
                    expires_at: None,
                },
                actor,
            )
            .await?;
            let evidence_artifact_id = evidence_artifact.id;
            let envelope_id = envelope.id;
            db::query!(
                "UPDATE ingestion_envelopes
                 SET extraction_evidence_artifact_id = {evidence_artifact_id}
                 WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
            )
            .update()
            .await?;
        } else {
            hard_errors.push("oversized_extraction_evidence_artifact".to_string());
        }

        if !hard_errors.is_empty() {
            let reason = hard_errors.join(";");
            IngestionService::transition_envelope_ingestion_state_with_metadata(
                workspace_id,
                envelope.id,
                EnvelopeIngestionState::Quarantined,
                actor,
                Some(reason.clone()),
                json!({
                    "bridge_version": EXTRACTION_BRIDGE_VERSION,
                    "hard_validation_errors": hard_errors,
                    "line_count": result.lines.len(),
                    "items_materialized": 0,
                }),
            )
            .await?;
            return Ok(BridgeOutcome {
                disposition: BridgeDisposition::Quarantined,
                envelope_id: Some(envelope.id),
            });
        }

        IngestionService::transition_envelope_ingestion_state_with_metadata(
            workspace_id,
            envelope.id,
            EnvelopeIngestionState::Normalizing,
            actor,
            Some("statement extraction normalization started".to_string()),
            json!({"bridge_version": EXTRACTION_BRIDGE_VERSION}),
        )
        .await?;

        for mut plan in line_plans {
            plan.item.envelope_id = envelope.id;
            let review_reasons = plan.review_reasons.clone();
            let item = IngestionService::create_item(plan.item, actor).await?;
            if !review_reasons.is_empty() {
                IngestionService::transition_review_state(
                    workspace_id,
                    item.id,
                    ReviewState::NeedsReview,
                    actor,
                    Some(review_reasons.join(";")),
                )
                .await?;
            }
        }

        IngestionService::transition_envelope_ingestion_state_with_metadata(
            workspace_id,
            envelope.id,
            EnvelopeIngestionState::Normalized,
            actor,
            Some("statement extraction bridge normalized".to_string()),
            json!({
                "bridge_version": EXTRACTION_BRIDGE_VERSION,
                "line_count": result.lines.len(),
                "zero_line_extraction": result.lines.is_empty(),
            }),
        )
        .await?;

        Ok(BridgeOutcome {
            disposition: BridgeDisposition::Bridged,
            envelope_id: Some(envelope.id),
        })
    }
}

struct ArtifactCopyInput<'a> {
    workspace_id: Uuid,
    envelope_id: Uuid,
    content_type: &'a str,
    declared_file_sha256: &'a str,
    original_bytes: Option<&'a [u8]>,
    original_upload_sha256: Option<&'a str>,
    pages: &'a [ExtractionPageBridgeRow],
    actor: IngestionActor,
    hard_errors: &'a mut Vec<String>,
    semantic_input_mode: Option<&'a str>,
}

async fn copy_original_and_page_artifacts(input: ArtifactCopyInput<'_>) -> laravel::Result<()> {
    if let Some(bytes) = input.original_bytes.filter(|bytes| !bytes.is_empty()) {
        if bytes.len() as i64 <= 15 * 1024 * 1024 {
            IngestionService::create_artifact(
                NewArtifact {
                    workspace_id: input.workspace_id,
                    envelope_id: input.envelope_id,
                    artifact_kind: ArtifactKind::OriginalUpload,
                    storage_backend: StorageBackend::PostgresBytea,
                    storage_key: None,
                    data: Some(bytes.to_vec()),
                    sha256: input
                        .original_upload_sha256
                        .unwrap_or(input.declared_file_sha256)
                        .to_string(),
                    content_type: input.content_type.to_string(),
                    byte_size: bytes.len() as i64,
                    page_index: None,
                    renderer_name: None,
                    renderer_version: None,
                    normalized_transform: Some(json!({
                        "evidence_role": "original_upload",
                        "semantic_input_mode": input.semantic_input_mode,
                        "declared_extraction_file_sha256": input.declared_file_sha256,
                        "sha256_mismatch": input.original_upload_sha256 != Some(input.declared_file_sha256),
                    })),
                    retention_state: RetentionState::Retained,
                    expires_at: None,
                },
                input.actor,
            )
            .await?;
        } else {
            input.hard_errors.push("oversized_original_upload_artifact".to_string());
        }
    } else {
        input.hard_errors.push("missing_original_upload_bytes".to_string());
    }

    for page in input.pages {
        if let Some(png) = page.png.as_ref().filter(|png| !png.is_empty()) {
            if png.len() as i64 <= 15 * 1024 * 1024 {
                let pipeline = if input.content_type == "application/pdf" {
                    json!(["poppler_pdftoppm_cropbox_scale_to_2000", "books_normalize_image_png"])
                } else {
                    json!(["books_normalize_image_decode_exif_resize_png"])
                };
                IngestionService::create_artifact(
                    NewArtifact {
                        workspace_id: input.workspace_id,
                        envelope_id: input.envelope_id,
                        artifact_kind: ArtifactKind::RenderedPage,
                        storage_backend: StorageBackend::PostgresBytea,
                        storage_key: None,
                        data: Some(png.clone()),
                        sha256: hex::encode(Sha256::digest(png)),
                        content_type: "image/png".to_string(),
                        byte_size: png.len() as i64,
                        page_index: Some(page.page_index),
                        renderer_name: Some("books-statement-normalized-png".to_string()),
                        renderer_version: Some("books-statement-normalized-png.v1".to_string()),
                        normalized_transform: Some(json!({
                            "coordinate_space": "final_normalized_page_1000",
                            "normalization_version": 1,
                            "semantic_input_mode": input.semantic_input_mode,
                            "pipeline": pipeline,
                            "width": page.width,
                            "height": page.height,
                            "model": page.model,
                            "rotation": if input.content_type == "application/pdf" { Value::Null } else { json!("exif_applied") },
                            "crop": if input.content_type == "application/pdf" { json!("pdf_cropbox") } else { Value::Null },
                            "perspective": Value::Null,
                            "metadata_dropped": true,
                            "renderer_detail_unrecorded": input.content_type == "application/pdf",
                        })),
                        retention_state: RetentionState::Retained,
                        expires_at: None,
                    },
                    input.actor,
                )
                .await?;
            } else {
                input
                    .hard_errors
                    .push(format!("oversized_rendered_page_artifact:{}", page.page_index));
            }
        } else {
            input
                .hard_errors
                .push(format!("missing_rendered_page_png:{}", page.page_index));
        }
    }
    Ok(())
}

struct MalformedExtractionInput<'a> {
    workspace_id: Uuid,
    extraction_id: Uuid,
    extraction: &'a ExtractionBridgeRow,
    result_json: &'a Value,
    pages: &'a [ExtractionPageBridgeRow],
    normalized_payload_sha256: String,
    source_channel: SourceChannel,
    parse_error: &'a serde_json::Error,
}

async fn quarantine_malformed_extraction(input: MalformedExtractionInput<'_>) -> laravel::Result<BridgeOutcome> {
    let workspace_id = input.workspace_id;
    let extraction_id = input.extraction_id;
    let extraction = input.extraction;
    let result_json = input.result_json;
    let pages = input.pages;
    let normalized_payload_sha256 = input.normalized_payload_sha256;
    let source_channel = input.source_channel;
    let parse_error = input.parse_error;
    let correlation_id = str::uuid();
    let actor = IngestionActor::job(correlation_id);
    let content_type = extraction.content_type.to_ascii_lowercase();
    let original_bytes = extraction.file_data.clone();
    let original_upload_sha256 = original_bytes
        .as_ref()
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| hex::encode(Sha256::digest(bytes)));
    let mut hard_errors = vec![format!(
        "malformed_extraction_result:{}",
        cap_text(&parse_error.to_string())
    )];
    if original_upload_sha256
        .as_deref()
        .is_some_and(|actual| actual != extraction.file_sha256)
    {
        hard_errors.push("original_upload_sha256_mismatch".to_string());
    }

    let mut envelope_input = NewEnvelope::manual(
        workspace_id,
        source_channel,
        IngestionTargetKind::ReconciliationStatementCandidate,
        extraction_source_key(extraction_id),
        extraction_idempotency_key(extraction_id),
        extraction.file_sha256.clone(),
        None,
    );
    envelope_input.source_extraction_id = Some(extraction_id);
    envelope_input.external_object_id = Some(extraction_id.to_string());
    envelope_input.normalized_payload_sha256 = Some(normalized_payload_sha256);
    envelope_input.filename = Some(extraction.filename.clone());
    envelope_input.content_type = Some(content_type.clone());
    envelope_input.byte_size = original_bytes.as_ref().map(|bytes| bytes.len() as i64);
    envelope_input.extraction_version = Some(EXTRACTION_BRIDGE_VERSION.to_string());
    envelope_input.model_version = None;
    envelope_input.normalization_version = Some(EXTRACTION_TEXT_NORMALIZER_VERSION.to_string());
    envelope_input.semantic_input_mode = None;
    envelope_input.prompt_version = None;

    let envelope = IngestionService::create_envelope(envelope_input, actor).await?;

    copy_original_and_page_artifacts(ArtifactCopyInput {
        workspace_id,
        envelope_id: envelope.id,
        content_type: &content_type,
        declared_file_sha256: &extraction.file_sha256,
        original_bytes: original_bytes.as_deref(),
        original_upload_sha256: original_upload_sha256.as_deref(),
        pages,
        actor,
        hard_errors: &mut hard_errors,
        semantic_input_mode: None,
    })
    .await?;

    let result_bytes = serde_json::to_vec(result_json).unwrap_or_default();
    let line_count = result_json.get("lines").and_then(Value::as_array).map(Vec::len);
    let evidence = json!({
        "schema_version": EXTRACTION_EVIDENCE_SCHEMA_VERSION,
        "status": "malformed",
        "extraction_row_source": extraction.source,
        "extraction_row_prompt_version": extraction.prompt_version,
        "semantic_input_mode": Option::<&str>::None,
        "text_normalization": {
            "version": EXTRACTION_TEXT_NORMALIZER_VERSION,
            "transform": "nfkc_lowercase_control_to_space_collapse_whitespace",
        },
        "evidence_normalization": {
            "coordinate_space": "final_normalized_page_1000",
            "normalization_version": 1,
        },
        "model_present": result_json.get("model").is_some(),
        "prompt_version_present": result_json.get("prompt_version").is_some(),
        "malformed_result": {
            "parse_error": cap_text(&parse_error.to_string()),
            "json_sha256": hex::encode(Sha256::digest(&result_bytes)),
            "json_byte_size": result_bytes.len(),
            "top_level_type": match result_json {
                Value::Object(_) => "object",
                Value::Array(_) => "array",
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Bool(_) => "boolean",
                Value::Null => "null",
            },
            "line_count_if_array": line_count,
        },
        "pages": pages.iter().map(|page| json!({
            "page_index": page.page_index,
            "width": page.width,
            "height": page.height,
            "status": page.status,
            "has_png": page.png.as_ref().is_some_and(|png| !png.is_empty()),
            "png_sha256": page.png.as_ref().map(|png| hex::encode(Sha256::digest(png))),
            "has_page_result": page.result.is_some(),
            "model": page.model,
        })).collect::<Vec<_>>(),
        "hard_validation_errors": hard_errors,
        "omitted": ["malformed_result_json", "provider_prompts", "provider_replies", "secrets"],
    });
    let evidence_bytes = serde_json::to_vec(&evidence)?;
    if evidence_bytes.len() <= MAX_EVIDENCE_JSON_BYTES {
        IngestionService::create_artifact(
            NewArtifact {
                workspace_id,
                envelope_id: envelope.id,
                artifact_kind: ArtifactKind::ExtractionEvidence,
                storage_backend: StorageBackend::PostgresBytea,
                storage_key: None,
                data: Some(evidence_bytes.clone()),
                sha256: hex::encode(Sha256::digest(&evidence_bytes)),
                content_type: "application/json".to_string(),
                byte_size: evidence_bytes.len() as i64,
                page_index: None,
                renderer_name: None,
                renderer_version: None,
                normalized_transform: Some(json!({
                    "coordinate_space": "final_normalized_page_1000",
                    "normalization_version": 1,
                    "semantic_input_mode": Option::<&str>::None,
                    "redaction": "malformed_result_provider_prompts_replies_and_secrets_never_included",
                })),
                retention_state: RetentionState::Retained,
                expires_at: None,
            },
            actor,
        )
        .await?;
    } else {
        hard_errors.push("oversized_extraction_evidence_artifact".to_string());
    }

    let reason = hard_errors.join(";");
    IngestionService::transition_envelope_ingestion_state_with_metadata(
        workspace_id,
        envelope.id,
        EnvelopeIngestionState::Quarantined,
        actor,
        Some(reason),
        json!({
            "bridge_version": EXTRACTION_BRIDGE_VERSION,
            "hard_validation_errors": hard_errors,
            "line_count": line_count,
            "items_materialized": 0,
        }),
    )
    .await?;
    Ok(BridgeOutcome {
        disposition: BridgeDisposition::Quarantined,
        envelope_id: Some(envelope.id),
    })
}

fn plan_line(
    workspace_id: Uuid,
    extraction_id: Uuid,
    index: usize,
    line: &crate::statement_reading::extraction::ExtractedLine,
    currency: &str,
    pages: &[ExtractionPageBridgeRow],
) -> Result<LinePlan, String> {
    if line.page < 0 || !pages.iter().any(|page| page.page_index == line.page) {
        return Err(format!("page_out_of_range:{}", line.page));
    }
    let amount = parse_money(&line.amount).ok_or_else(|| "invalid_amount".to_string())?;
    if amount == Decimal::from(0) {
        return Err("zero_amount".to_string());
    }
    if money_fractional_digits(&line.amount).is_none_or(|digits| digits > 8) {
        return Err("amount_exceeds_scale_8".to_string());
    }
    if amount.abs() >= Decimal::from(1_000_000_000_000_i64) {
        return Err("amount_exceeds_precision_20_8".to_string());
    }
    if !line.confidence.is_finite() || !(0.0..=1.0).contains(&line.confidence) {
        return Err("invalid_confidence".to_string());
    }
    let direction = if amount > Decimal::from(0) {
        crate::ingestion::ItemDirection::Inflow
    } else {
        crate::ingestion::ItemDirection::Outflow
    };
    let description = line.description.clone();
    if description.trim().is_empty() {
        return Err("empty_description".to_string());
    }
    let description_normalized = normalize_extraction_text(&description);
    if description_normalized.is_empty() {
        return Err("empty_normalized_description".to_string());
    }
    let bbox = match line.bbox {
        Some(raw) if valid_bbox(&raw).is_some() => Some(json!(raw)),
        Some(_) => return Err("malformed_bbox".to_string()),
        None => None,
    };

    let mut review_reasons = Vec::new();
    if line.confidence < 0.5 {
        review_reasons.push("low_confidence".to_string());
    }
    if !line.flags.is_empty() {
        review_reasons.push(format!("line_flags:{}", line.flags.join(",")));
    }
    if bbox.is_none() {
        review_reasons.push("missing_bbox_evidence".to_string());
    }

    let reference = line.reference.clone();
    let reference_normalized = reference.as_deref().map(normalize_extraction_text);
    let confidence = format!("{:.3}", line.confidence)
        .parse::<Decimal>()
        .map_err(|_| "invalid_confidence_scale".to_string())?;
    let raw_payload = json!({
        "schema_version": "books.ingestion.extraction_line.v1",
        "extraction_id": extraction_id,
        "line_index": index,
        "transaction_date": line.transaction_date.to_string(),
        "description": cap_text(&line.description),
        "description_truncated": line.description.chars().count() > MAX_TEXT_CHARS,
        "reference": line.reference.as_deref().map(cap_text),
        "reference_truncated": line.reference.as_deref().is_some_and(|reference| reference.chars().count() > MAX_TEXT_CHARS),
        "amount": line.amount,
        "running_balance": line.running_balance,
        "confidence": line.confidence,
        "page": line.page,
        "bbox": line.bbox,
        "flags": line.flags,
        "coordinate_space": "final_normalized_page_1000",
        "text_normalization_version": EXTRACTION_TEXT_NORMALIZER_VERSION,
        "semantic_input_mode": SEMANTIC_INPUT_MODE,
    });
    if serde_json::to_vec(&raw_payload)
        .map_err(|_| "oversized_raw_payload".to_string())?
        .len()
        > 64 * 1024
    {
        return Err("oversized_row_payload".to_string());
    }

    Ok(LinePlan {
        item: NewItem {
            workspace_id,
            envelope_id: Uuid::nil(),
            row_index: index as i32,
            external_line_id: Some(format!("extraction:{extraction_id}:line:{index}")),
            transaction_date: line.transaction_date,
            description,
            description_normalized,
            reference,
            reference_normalized,
            strong_reference: None,
            amount,
            currency_code: currency.to_string(),
            direction,
            payee_name: None,
            payee_normalized: None,
            confidence: Some(confidence),
            extraction_id: Some(extraction_id),
            page: Some(line.page),
            bbox,
            duplicate_metadata: json!({}),
            raw_payload: Some(raw_payload),
        },
        review_reasons,
    })
}

fn push_identity_text(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
    bytes.extend_from_slice(value.as_bytes());
}

fn push_identity_bool(bytes: &mut Vec<u8>, value: bool) {
    bytes.push(u8::from(value));
}

fn push_identity_i32(bytes: &mut Vec<u8>, value: i32) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn push_identity_optional_i32(bytes: &mut Vec<u8>, value: Option<i32>) {
    push_identity_bool(bytes, value.is_some());
    if let Some(value) = value {
        push_identity_i32(bytes, value);
    }
}

fn push_identity_f64(bytes: &mut Vec<u8>, value: f64) {
    bytes.extend_from_slice(&value.to_bits().to_be_bytes());
}

fn push_identity_hash_text(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&Sha256::digest(value.as_bytes()));
}

fn push_identity_optional_hash_text(bytes: &mut Vec<u8>, value: Option<&str>) {
    push_identity_bool(bytes, value.is_some());
    if let Some(value) = value {
        push_identity_hash_text(bytes, value);
    }
}

fn push_identity_decimal_text(bytes: &mut Vec<u8>, value: Option<&Decimal>) {
    push_identity_bool(bytes, value.is_some());
    if let Some(value) = value {
        push_identity_text(bytes, &value.normalized().to_string());
    }
}

fn push_identity_bbox(bytes: &mut Vec<u8>, bbox: Option<[i32; 4]>) {
    push_identity_bool(bytes, bbox.is_some());
    if let Some(bbox) = bbox {
        for coordinate in bbox {
            push_identity_i32(bytes, coordinate);
        }
    }
}

fn push_identity_bbox_json(bytes: &mut Vec<u8>, bbox: Option<&Value>) -> Result<(), String> {
    let Some(value) = bbox else {
        push_identity_bool(bytes, false);
        return Ok(());
    };
    if value.is_null() {
        push_identity_bool(bytes, false);
        return Ok(());
    }
    let coordinates = value.as_array().ok_or_else(|| "malformed_bbox_identity".to_string())?;
    if coordinates.len() != 4 {
        return Err("malformed_bbox_identity".to_string());
    }
    push_identity_bool(bytes, true);
    for coordinate in coordinates {
        let coordinate = coordinate
            .as_i64()
            .and_then(|coordinate| i32::try_from(coordinate).ok())
            .ok_or_else(|| "malformed_bbox_identity".to_string())?;
        push_identity_i32(bytes, coordinate);
    }
    Ok(())
}

fn push_identity_flags(bytes: &mut Vec<u8>, flags: &[String]) {
    push_identity_i32(bytes, flags.len() as i32);
    for flag in flags {
        push_identity_hash_text(bytes, flag);
    }
}

fn push_identity_flags_json(bytes: &mut Vec<u8>, value: &Value) -> Result<(), String> {
    let flags = value.as_array().ok_or_else(|| "malformed_flags_identity".to_string())?;
    push_identity_i32(bytes, flags.len() as i32);
    for flag in flags {
        let flag = flag.as_str().ok_or_else(|| "malformed_flags_identity".to_string())?;
        push_identity_hash_text(bytes, flag);
    }
    Ok(())
}

fn payload_field<'a>(payload: &'a Value, key: &str) -> Result<&'a Value, String> {
    payload
        .get(key)
        .ok_or_else(|| format!("missing_raw_payload_identity_field:{key}"))
}

fn payload_text<'a>(payload: &'a Value, key: &str) -> Result<&'a str, String> {
    payload_field(payload, key)?
        .as_str()
        .ok_or_else(|| format!("malformed_raw_payload_identity_field:{key}"))
}

fn payload_optional_text<'a>(payload: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    let value = payload_field(payload, key)?;
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .map(Some)
        .ok_or_else(|| format!("malformed_raw_payload_identity_field:{key}"))
}

fn payload_i32(payload: &Value, key: &str) -> Result<i32, String> {
    payload_field(payload, key)?
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| format!("malformed_raw_payload_identity_field:{key}"))
}

fn payload_f64(payload: &Value, key: &str) -> Result<f64, String> {
    payload_field(payload, key)?
        .as_f64()
        .ok_or_else(|| format!("malformed_raw_payload_identity_field:{key}"))
}

fn payload_bool(payload: &Value, key: &str) -> Result<bool, String> {
    payload_field(payload, key)?
        .as_bool()
        .ok_or_else(|| format!("malformed_raw_payload_identity_field:{key}"))
}

fn extraction_line_identity_bytes(
    index: usize,
    line: &crate::statement_reading::extraction::ExtractedLine,
    item: &NewItem,
    extraction_id: Uuid,
    financial_account_id: Option<Uuid>,
) -> Result<Vec<u8>, String> {
    let raw_payload = item
        .raw_payload
        .as_ref()
        .ok_or_else(|| "missing_raw_payload_identity".to_string())?;
    if item.row_index != index as i32 {
        return Err("line_identity_row_index_mismatch".to_string());
    }
    let mut bytes = LINE_IDENTITY_DOMAIN.to_vec();
    push_identity_text(&mut bytes, &extraction_id.to_string());
    push_identity_text(
        &mut bytes,
        &item
            .extraction_id
            .ok_or_else(|| "missing_item_extraction_identity".to_string())?
            .to_string(),
    );
    push_identity_i32(&mut bytes, index as i32);
    push_identity_text(
        &mut bytes,
        item.external_line_id
            .as_deref()
            .ok_or_else(|| "missing_external_line_identity".to_string())?,
    );
    push_identity_text(&mut bytes, &line.transaction_date.to_string());
    push_identity_hash_text(&mut bytes, &line.amount);
    push_identity_text(&mut bytes, &item.transaction_date.to_string());
    push_identity_text(&mut bytes, &item.amount.normalized().to_string());
    push_identity_text(&mut bytes, &item.currency_code);
    push_identity_text(&mut bytes, item.direction.as_str());
    push_identity_hash_text(&mut bytes, &line.description);
    push_identity_hash_text(&mut bytes, &item.description);
    push_identity_hash_text(&mut bytes, &item.description_normalized);
    push_identity_optional_hash_text(&mut bytes, line.reference.as_deref());
    push_identity_optional_hash_text(&mut bytes, item.reference.as_deref());
    push_identity_optional_hash_text(&mut bytes, item.reference_normalized.as_deref());
    push_identity_optional_hash_text(&mut bytes, line.running_balance.as_deref());
    push_identity_optional_hash_text(&mut bytes, payload_optional_text(raw_payload, "running_balance")?);
    push_identity_f64(&mut bytes, line.confidence);
    push_identity_decimal_text(&mut bytes, item.confidence.as_ref());
    push_identity_f64(&mut bytes, payload_f64(raw_payload, "confidence")?);
    push_identity_i32(&mut bytes, line.page);
    push_identity_optional_i32(&mut bytes, item.page);
    push_identity_i32(&mut bytes, payload_i32(raw_payload, "page")?);
    push_identity_bbox(&mut bytes, line.bbox);
    push_identity_bbox_json(&mut bytes, item.bbox.as_ref())?;
    push_identity_bbox_json(&mut bytes, Some(payload_field(raw_payload, "bbox")?))?;
    push_identity_flags(&mut bytes, &line.flags);
    push_identity_flags_json(&mut bytes, payload_field(raw_payload, "flags")?)?;
    let dedupe_hash = item_dedupe_hash(ItemDedupeHashInput {
        workspace_id: item.workspace_id,
        target_kind: IngestionTargetKind::ReconciliationStatementCandidate.as_str(),
        financial_account_id,
        transaction_date: item.transaction_date,
        amount: item.amount.clone(),
        direction: item.direction.as_str(),
        description_normalized: &item.description_normalized,
        strong_reference: item.strong_reference.as_deref(),
    });
    push_identity_text(&mut bytes, &dedupe_hash);
    push_identity_text(&mut bytes, payload_text(raw_payload, "schema_version")?);
    push_identity_text(&mut bytes, payload_text(raw_payload, "extraction_id")?);
    push_identity_i32(&mut bytes, payload_i32(raw_payload, "line_index")?);
    push_identity_text(&mut bytes, payload_text(raw_payload, "transaction_date")?);
    push_identity_hash_text(&mut bytes, payload_text(raw_payload, "amount")?);
    push_identity_hash_text(&mut bytes, payload_text(raw_payload, "description")?);
    push_identity_bool(&mut bytes, payload_bool(raw_payload, "description_truncated")?);
    push_identity_optional_hash_text(&mut bytes, payload_optional_text(raw_payload, "reference")?);
    push_identity_bool(&mut bytes, payload_bool(raw_payload, "reference_truncated")?);
    push_identity_text(&mut bytes, payload_text(raw_payload, "coordinate_space")?);
    push_identity_text(&mut bytes, payload_text(raw_payload, "text_normalization_version")?);
    push_identity_text(&mut bytes, payload_text(raw_payload, "semantic_input_mode")?);
    Ok(bytes)
}

fn extraction_line_chain_sha256(
    result: &StatementExtraction,
    line_plans: &[LinePlan],
    extraction_id: Uuid,
    financial_account_id: Option<Uuid>,
) -> Option<String> {
    if result.lines.len() != line_plans.len() || result.lines.len() > i32::MAX as usize {
        return None;
    }
    let mut seed = LINE_CHAIN_DOMAIN.to_vec();
    seed.extend_from_slice(&(result.lines.len() as i32).to_be_bytes());
    let mut chain = Sha256::digest(seed).to_vec();
    for ((index, line), plan) in result.lines.iter().enumerate().zip(line_plans.iter()) {
        let identity =
            extraction_line_identity_bytes(index, line, &plan.item, extraction_id, financial_account_id).ok()?;
        let line_hash = Sha256::digest(identity);
        chain.extend_from_slice(&line_hash);
        chain = Sha256::digest(chain).to_vec();
    }
    Some(hex::encode(chain))
}

fn bounded_extraction_evidence_json(
    result: &StatementExtraction,
    pages: &[ExtractionPageBridgeRow],
    hard_errors: &[String],
    context: ExtractionEvidenceContext<'_>,
) -> Value {
    let mut evidence = extraction_evidence_json(result, pages, hard_errors, context);
    let mut omissions = Vec::new();
    if serde_json::to_vec(&evidence)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
        > MAX_EVIDENCE_JSON_BYTES
    {
        omissions.push("line_provenance");
        if let Some(object) = evidence.as_object_mut() {
            object.insert("line_provenance".to_string(), json!([]));
            object.insert("line_provenance_truncated".to_string(), json!(true));
        }
    }
    if serde_json::to_vec(&evidence)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
        > MAX_EVIDENCE_JSON_BYTES
    {
        omissions.push("check_details");
        if let Some(checks) = evidence.get_mut("checks").and_then(Value::as_array_mut) {
            for check in checks {
                if let Some(object) = check.as_object_mut() {
                    object.insert("detail".to_string(), Value::Null);
                }
            }
        }
    }
    if serde_json::to_vec(&evidence)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
        > MAX_EVIDENCE_JSON_BYTES
    {
        omissions.push("checks_after_100");
        if let Some(checks) = evidence.get_mut("checks").and_then(Value::as_array_mut) {
            checks.truncate(100);
        }
    }
    if serde_json::to_vec(&evidence)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
        > MAX_EVIDENCE_JSON_BYTES
    {
        omissions.push("reasons_after_100");
        if let Some(reasons) = evidence.get_mut("reasons").and_then(Value::as_array_mut) {
            reasons.truncate(100);
        }
    }
    if let Some(object) = evidence.as_object_mut() {
        object.insert("bounded_omissions".to_string(), json!(omissions));
    }
    evidence
}

fn extraction_evidence_json(
    result: &StatementExtraction,
    pages: &[ExtractionPageBridgeRow],
    hard_errors: &[String],
    context: ExtractionEvidenceContext<'_>,
) -> Value {
    let truncated = result.lines.len() > MAX_LINE_PROVENANCE;
    let line_provenance: Vec<Value> = result
        .lines
        .iter()
        .take(MAX_LINE_PROVENANCE)
        .enumerate()
        .map(|(index, line)| {
            json!({
                "line_index": index,
                "page": line.page,
                "bbox": line.bbox,
                "confidence": line.confidence,
                "flags": line.flags,
                "amount_sha256": hex::encode(Sha256::digest(line.amount.as_bytes())),
                "description_sha256": hex::encode(Sha256::digest(line.description.as_bytes())),
                "reference_sha256": line.reference.as_ref().map(|reference| hex::encode(Sha256::digest(reference.as_bytes()))),
            })
        })
        .collect();
    json!({
        "schema_version": EXTRACTION_EVIDENCE_SCHEMA_VERSION,
        "status": result.status,
        "confidence": result.confidence,
        "classification": result.classification,
        "account": {
            "institution_name": result.account.institution_name.as_deref().map(cap_text),
            "account_name": result.account.account_name.as_deref().map(cap_text),
            "account_mask_last4": result.account.account_mask_last4,
            "currency_code": result.account.currency_code,
            "financial_account_id": result.account.financial_account_id,
            "financial_account_name": result.account.financial_account_name.as_deref().map(cap_text),
        },
        "period": result.period,
        "balances": result.balances,
        "model": result.model,
        "extraction_row_model": context.extraction_row_model,
        "extraction_row_source": context.extraction_row_source,
        "source": result.source,
        "extraction_row_prompt_version": context.extraction_row_prompt_version,
        "prompt_version": result.prompt_version,
        "semantic_input_mode": context.semantic_input_mode,
        "text_normalization": {
            "version": EXTRACTION_TEXT_NORMALIZER_VERSION,
            "transform": "nfkc_lowercase_control_to_space_collapse_whitespace",
        },
        "evidence_normalization": {
            "coordinate_space": "final_normalized_page_1000",
            "normalization_version": 1,
        },
        "dedupe_financial_account_scope": {
            "present": context.financial_account_id.is_some(),
            "financial_account_id": context.financial_account_id,
        },
        "pages": pages.iter().map(|page| json!({
            "page_index": page.page_index,
            "width": page.width,
            "height": page.height,
            "status": page.status,
            "has_png": page.png.as_ref().is_some_and(|png| !png.is_empty()),
            "png_sha256": page.png.as_ref().map(|png| hex::encode(Sha256::digest(png))),
            "has_page_result": page.result.is_some(),
            "model": page.model,
        })).collect::<Vec<_>>(),
        "result_pages": result.pages,
        "result_sha256": context.result_sha256,
        "checks": result.checks.iter().map(|check| json!({
            "name": cap_text(&check.name),
            "passed": check.passed,
            "severity": check.severity,
            "detail": check.detail.as_deref().map(cap_text),
        })).collect::<Vec<_>>(),
        "reasons": result.reasons.iter().map(|reason| cap_text(reason)).collect::<Vec<_>>(),
        "line_count": result.lines.len(),
        "line_identity_algorithm": LINE_IDENTITY_ALGORITHM,
        "line_identity_chain_sha256": context.line_identity_chain_sha256.as_deref(),
        "line_provenance": line_provenance,
        "line_provenance_truncated": truncated,
        "hard_validation_errors": hard_errors,
        "omitted": if truncated {
            json!(["provider_prompts", "provider_replies", "secrets", "line_provenance_after_500"])
        } else {
            json!(["provider_prompts", "provider_replies", "secrets"])
        },
        "redaction_limits": {
            "text_field_max_chars": MAX_TEXT_CHARS,
            "line_provenance_max_entries": MAX_LINE_PROVENANCE,
        },
    })
}

fn normalize_extraction_text(raw: &str) -> String {
    raw.nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .nfkc()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn malformed_normalized_payload_hash(
    result_json: &Value,
    file_sha256: &str,
    row_prompt_version: Option<&str>,
) -> String {
    let manifest = json!({
        "schema_version": "books.ingestion.extraction_bridge_payload.v1",
        "file_sha256": file_sha256,
        "extraction_row_prompt_version": row_prompt_version,
        "text_normalization_version": EXTRACTION_TEXT_NORMALIZER_VERSION,
        "malformed_result_json": result_json,
    });
    hex::encode(Sha256::digest(serde_json::to_vec(&manifest).unwrap_or_default()))
}

fn normalized_payload_hash(
    result: &StatementExtraction,
    file_sha256: &str,
    row_prompt_version: Option<&str>,
) -> String {
    // Only immutable extraction identity is replay-safe: rendered page byte rows are transient
    // evidence and may be purged after the retained ingestion artifacts are written.
    let manifest = json!({
        "schema_version": "books.ingestion.extraction_bridge_payload.v1",
        "file_sha256": file_sha256,
        "extraction_row_prompt_version": row_prompt_version,
        "text_normalization_version": EXTRACTION_TEXT_NORMALIZER_VERSION,
        "result": result,
    });
    hex::encode(Sha256::digest(serde_json::to_vec(&manifest).unwrap_or_default()))
}

fn money_fractional_digits(raw: &str) -> Option<usize> {
    let upper = raw.trim().to_uppercase();
    let (body, _) = match upper.strip_suffix("DR").or_else(|| upper.strip_suffix("CR")) {
        Some(rest) => (rest.trim_end(), true),
        None => (upper.as_str(), false),
    };
    let (body, _) = match body.strip_prefix('(').and_then(|body| body.strip_suffix(')')) {
        Some(inner) => (inner.trim(), true),
        None => (body, false),
    };
    let mut core = String::new();
    let mut minus = false;
    for character in body.chars() {
        match character {
            '0'..='9' | '.' => core.push(character),
            ',' | ' ' if !core.is_empty() => {}
            '-' | '\u{2212}' | '\u{2013}' if core.is_empty() && !minus => minus = true,
            '+' | ' ' if core.is_empty() => {}
            character
                if core.is_empty()
                    && (character.is_ascii_alphabetic() || character == '$' || !character.is_ascii()) => {}
            _ => return None,
        }
    }
    if core.is_empty() || core.matches('.').count() > 1 {
        return None;
    }
    Some(core.split_once('.').map(|(_, fraction)| fraction.len()).unwrap_or(0))
}

fn extraction_source_key(extraction_id: Uuid) -> String {
    format!("statement-extraction:{extraction_id}")
}

fn extraction_idempotency_key(extraction_id: Uuid) -> String {
    format!("normalize-statement-extraction:{extraction_id}")
}

fn cap_text(value: &str) -> String {
    value.chars().take(MAX_TEXT_CHARS).collect()
}
