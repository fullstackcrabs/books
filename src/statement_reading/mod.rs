//! Reads statement images through the workspace's vision model and stores the
//! validated [`StatementExtraction`]. Upload wiring lives in the smart-upload handler.

pub mod benchmark;
pub mod extraction;
pub mod pdf;

use std::collections::HashMap;
use std::io::Cursor;
use std::time::Duration;

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use laravel::db::{self, Json};
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::extraction::{
    AccountCandidate, ExtractionPage, ExtractionStatus, PROMPT_VERSION, PageInput, PageReading, StatementExtraction,
    TextLineEvidence, assemble_with_text_lines,
};
use self::pdf::{PdfText, normalized_bbox, read_text_layer};
use crate::accounting::reconciliation::FinancialAccountService;
use crate::ai::{Ai, AiError, AiRequest, AiTask};
use crate::events::{StatementExtractionUpdated, now_iso8601};
pub mod bridge;

use crate::jobs::{ExtractStatementJob, NormalizeStatementExtractionJob};
use crate::models::{AiCapabilities, AiCapability, WorkspaceRole};
use crate::tenancy::{with_admin_context, with_workspace_context};

pub const STATEMENT_EXTRACTION: AiTask = AiTask {
    name: "statement_extraction",
    capability: AiCapability::Vision,
};
pub const MAX_IMAGE_BYTES: usize = 15 * 1024 * 1024;
const MAX_SOURCE_PIXELS: u32 = 12_000;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
const MAX_EDGE: u32 = 2000;
// Dense statements can legitimately take most of a minute to emit thousands of structured
// tokens. `send` also caps the whole provider call at twice this value, including its retries.
const PAGE_TIMEOUT: Duration = Duration::from_secs(120);

const SYSTEM_PROMPT: &str = "You read one page of a document for an accounting app. \
First decide what the document is from what is visible on the page, never from its file name. \
Only bank and credit card statements issued by a bank count as statements: a screenshot of an app, \
a dashboard, a benchmark, a chart, a spreadsheet, an invoice or a receipt is not a statement even if \
it shows bank names, account numbers or amounts. statement_score is your probability (0 to 1) that \
the page is part of a real bank or card statement. Copy values exactly as printed: dates as YYYY-MM-DD, \
money as plain decimal strings with a leading minus for withdrawals, debits and charges and no sign for \
deposits and credits; never compute or guess values, use null when a value is not printed on this page. \
account_mask_last4 is the last four digits of the account or card number. For every transaction row \
give bbox as [ymin, xmin, ymax, xmax] on a 0-1000 scale of the page, tightly covering that row only. \
List rows in printed order. If the page is not a statement return an empty lines array.";

#[derive(Debug, Clone)]
pub struct NormalizedImage {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Decodes an uploaded image under decompression limits, applies its EXIF
/// orientation, downsizes it and re-encodes it as PNG, which drops metadata.
pub fn normalize_image(bytes: &[u8]) -> laravel::Result<NormalizedImage> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(laravel::Error::msg("Statement images must be 15 MB or smaller"));
    }
    let unreadable = |_| laravel::Error::msg("The file isn't a readable PNG or JPEG image");
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| laravel::Error::msg("The file isn't a readable PNG or JPEG image"))?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(laravel::Error::msg("Statement images must be PNG or JPEG"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_PIXELS);
    limits.max_image_height = Some(MAX_SOURCE_PIXELS);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(unreadable)?;
    let orientation = decoder.orientation().map_err(unreadable)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, FilterType::Triangle);
    }
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|_| laravel::Error::msg("Couldn't prepare the statement image"))?;
    Ok(NormalizedImage {
        png,
        width: image.width(),
        height: image.height(),
    })
}

pub fn page_schema() -> Value {
    let text = json!({ "type": ["string", "null"] });
    json!({
        "type": "object",
        "properties": {
            "document_type": {
                "type": "string",
                "enum": ["bank_statement", "credit_card_statement", "screenshot", "table_or_chart", "invoice", "receipt", "other"]
            },
            "is_statement": { "type": "boolean" },
            "statement_score": { "type": "number" },
            "institution_name": text,
            "account_name": text,
            "account_mask_last4": text,
            "currency_code": text,
            "period_start": text,
            "period_end": text,
            "opening_balance": text,
            "closing_balance": text,
            "total_credits": text,
            "total_debits": text,
            "lines": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "transaction_date": text,
                        "description": text,
                        "reference": text,
                        "amount": text,
                        "running_balance": text,
                        "confidence": { "type": ["number", "null"] },
                        "bbox": { "type": ["array", "null"], "items": { "type": "integer" } }
                    },
                    "required": ["transaction_date", "description", "reference", "amount", "running_balance", "confidence", "bbox"],
                    "additionalProperties": false
                }
            }
        },
        "required": [
            "document_type", "is_statement", "statement_score", "institution_name", "account_name",
            "account_mask_last4", "currency_code", "period_start", "period_end", "opening_balance",
            "closing_balance", "total_credits", "total_debits", "lines"
        ],
        "additionalProperties": false
    })
}

fn page_request(page: &NormalizedImage, index: i32, page_count: i32) -> AiRequest {
    AiRequest::new(SYSTEM_PROMPT)
        .text(format!("Page {} of {page_count}.", index + 1))
        .image("image/png", page.png.clone())
        .schema("statement_page", page_schema())
        .max_tokens(8000)
        .timeout(PAGE_TIMEOUT)
}

fn pdf_text_evidence(text: PdfText) -> Vec<TextLineEvidence> {
    text.pages
        .into_iter()
        .flat_map(|page| {
            let index = page.index;
            let width = page.width_points;
            let height = page.height_points;
            page.lines.into_iter().filter_map(move |line| {
                normalized_bbox(line.bbox_points, width, height).map(|bbox| TextLineEvidence {
                    page: index,
                    bbox,
                    text: line.text,
                })
            })
        })
        .collect()
}

#[derive(db::FromRow)]
struct PageRow {
    page_index: i32,
    png: Option<Vec<u8>>,
    width: i32,
    height: i32,
    status: String,
    result: Option<Json<PageReading>>,
    model: Option<String>,
}

fn consistent_completed_page_model(pages: &[PageRow]) -> Option<String> {
    let mut models = pages
        .iter()
        .filter(|page| page.status == "completed")
        .map(|page| page.model.as_deref());
    let first = models.next()??;
    if models.all(|model| model == Some(first)) {
        Some(first.to_string())
    } else {
        None
    }
}

#[derive(db::FromRow)]
struct ExtractionRow {
    status: String,
    page_count: i32,
    uploaded_by: Option<i64>,
    content_type: String,
    file_data: Option<Vec<u8>>,
    result: Option<Json<StatementExtraction>>,
}

#[derive(db::FromRow)]
struct IdRow {
    id: Uuid,
}

#[derive(db::FromRow)]
struct ClosingRow {
    financial_account_id: Uuid,
    statement_ending_balance: Decimal,
}

#[derive(Debug, thiserror::Error)]
#[error("transient AI provider error: {0}")]
struct TransientProviderError(AiError);

fn retryable_provider_error(error: &AiError) -> bool {
    matches!(error, AiError::Timeout | AiError::Unreachable | AiError::RateLimited)
        || matches!(error, AiError::Provider(status) if *status >= 500)
}

pub struct StatementReading;

pub struct StatementExtractionStart {
    pub extraction_id: Uuid,
    pub reused: bool,
}

impl StatementReading {
    /// Stores the uploaded pages and queues the read. Returns `None` when the
    /// workspace has no vision model, so callers keep the manual flow.
    pub async fn start(
        workspace_id: Uuid,
        user_id: i64,
        filename: &str,
        content_type: &str,
        pages: Vec<NormalizedImage>,
    ) -> laravel::Result<Option<Uuid>> {
        Self::start_with_file(workspace_id, user_id, filename, content_type, pages, None).await
    }

    /// Same as [`Self::start`], while retaining the original document for a later commit.
    pub async fn start_with_file(
        workspace_id: Uuid,
        user_id: i64,
        filename: &str,
        content_type: &str,
        pages: Vec<NormalizedImage>,
        file_data: Option<Vec<u8>>,
    ) -> laravel::Result<Option<Uuid>> {
        Self::start_with_file_outcome(workspace_id, user_id, filename, content_type, pages, file_data, false)
            .await
            .map(|outcome| outcome.map(|outcome| outcome.extraction_id))
    }

    /// Same as [`Self::start_with_file`], while reporting byte-identical reuse and
    /// optionally forcing a fresh read of the same original document.
    pub async fn start_with_file_outcome(
        workspace_id: Uuid,
        user_id: i64,
        filename: &str,
        content_type: &str,
        pages: Vec<NormalizedImage>,
        file_data: Option<Vec<u8>>,
        force_re_read: bool,
    ) -> laravel::Result<Option<StatementExtractionStart>> {
        if pages.is_empty() || !AiCapabilities::for_workspace(workspace_id).await?.vision {
            return Ok(None);
        }
        let file_sha256 = if let Some(bytes) = file_data.as_ref() {
            hex::encode(Sha256::digest(bytes))
        } else {
            let mut hasher = Sha256::new();
            for page in &pages {
                hasher.update(&page.png);
            }
            hex::encode(hasher.finalize())
        };

        let existing = file_sha256.clone();
        let current_prompt_version = PROMPT_VERSION;
        let reused: Option<IdRow> = if force_re_read {
            None
        } else {
            with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
                db::query!(
                    "SELECT id FROM statement_extractions
                 WHERE workspace_id = {workspace_id} AND file_sha256 = {existing}
                   AND prompt_version = {current_prompt_version}
                   AND status IN ('processing', 'completed') AND expires_at > now()
                 ORDER BY created_at DESC LIMIT 1"
                )
                .select_one_as()
                .await
            })
            .await?
        };
        if let Some(row) = reused {
            let reused_id = row.id;
            if let Some(bytes) = file_data {
                with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
                    db::query!(
                        "UPDATE statement_extractions
                         SET file_data = {bytes}, updated_at = now()
                         WHERE workspace_id = {workspace_id} AND id = {reused_id} AND file_data IS NULL"
                    )
                    .update()
                    .await
                })
                .await?;
            }
            return Ok(Some(StatementExtractionStart {
                extraction_id: reused_id,
                reused: true,
            }));
        }

        let id = str::uuid();
        let filename = filename.to_string();
        let content_type = content_type.to_string();
        let page_count = pages.len() as i32;
        let prompt_version = PROMPT_VERSION;
        let initial_result = Json(StatementExtraction::processing(
            pages
                .iter()
                .enumerate()
                .map(|(index, page)| ExtractionPage {
                    index: index as i32,
                    width: page.width as i32,
                    height: page.height as i32,
                    read: false,
                })
                .collect(),
        ));
        with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "INSERT INTO statement_extractions
                     (id, workspace_id, uploaded_by, file_sha256, filename, content_type, file_data, page_count, prompt_version, result)
                 VALUES ({id}, {workspace_id}, {user_id}, {file_sha256}, {filename}, {content_type}, {file_data}, {page_count}, {prompt_version}, {initial_result})"
            )
            .insert()
            .await?;
            for (index, page) in pages.into_iter().enumerate() {
                let page_id = str::uuid();
                let index = index as i32;
                let png = page.png;
                let width = page.width as i32;
                let height = page.height as i32;
                db::query!(
                    "INSERT INTO statement_extraction_pages (id, workspace_id, extraction_id, page_index, png, width, height)
                     VALUES ({page_id}, {workspace_id}, {id}, {index}, {png}, {width}, {height})"
                )
                .insert()
                .await?;
            }
            Ok(())
        })
        .await?;

        ExtractStatementJob {
            workspace_id,
            extraction_id: id,
        }
        .dispatch()
        .await?;
        Ok(Some(StatementExtractionStart {
            extraction_id: id,
            reused: false,
        }))
    }

    /// Reads every pending page, then validates and stores the result. Pages
    /// already read are skipped, so a retried job resumes where it stopped.
    pub async fn run(workspace_id: Uuid, extraction_id: Uuid) -> laravel::Result<StatementExtraction> {
        let Some(extraction) = Self::load(workspace_id, extraction_id).await? else {
            return Err(laravel::Error::msg("Statement extraction not found"));
        };
        if extraction.status != ExtractionStatus::Processing.as_str()
            && let Some(Json(result)) = extraction.result
        {
            return Ok(result);
        }
        let ai = Ai::for_workspace(workspace_id, extraction.uploaded_by);
        let mut pages = Self::pages(workspace_id, extraction_id).await?;

        for page in pages.iter_mut().filter(|page| page.status == "pending") {
            let image = NormalizedImage {
                png: page.png.clone().unwrap_or_default(),
                width: page.width as u32,
                height: page.height as u32,
            };
            let request = page_request(&image, page.page_index, extraction.page_count);
            match ai.json::<PageReading>(STATEMENT_EXTRACTION, &request).await? {
                Ok(outcome) => {
                    let outcome_model = outcome.model_label;
                    let not_statement = !outcome.value.is_statement;
                    Self::store_page(
                        workspace_id,
                        extraction_id,
                        page.page_index,
                        "completed",
                        Some(&outcome.value),
                        Some(&outcome_model),
                    )
                    .await?;
                    page.status = "completed".to_string();
                    page.result = Some(Json(outcome.value));
                    page.model = Some(outcome_model);
                    if page.page_index == 0 && not_statement {
                        break;
                    }
                }
                Err(error @ (AiError::Unconfigured(_) | AiError::Budget | AiError::Auth)) => {
                    let failed = StatementExtraction::failed(format!("{error}. Enter the statement details manually."));
                    Self::finish(workspace_id, extraction_id, &failed, Some(error.class())).await?;
                    return Ok(failed);
                }
                Err(error) if retryable_provider_error(&error) => {
                    return Err(laravel::Error::new(500, TransientProviderError(error)));
                }
                Err(error) => {
                    Self::store_page(workspace_id, extraction_id, page.page_index, "failed", None, None).await?;
                    page.status = format!("failed:{}", error.class());
                }
            }
        }

        let completed_page_model = consistent_completed_page_model(&pages);
        let first_page_rejected = pages
            .first()
            .and_then(|page| page.result.as_ref())
            .is_some_and(|Json(reading)| !reading.is_statement);
        let inputs: Vec<PageInput> = pages
            .into_iter()
            .filter(|page| !first_page_rejected || page.page_index == 0)
            .map(|page| PageInput {
                index: page.page_index,
                width: page.width,
                height: page.height,
                reading: page.result.map(|Json(reading)| reading),
            })
            .collect();

        let text_lines = if extraction.content_type == "application/pdf" {
            match extraction.file_data.as_deref() {
                Some(bytes) => pdf_text_evidence(read_text_layer(bytes).await?),
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };

        let accounts = with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
            FinancialAccountService::list(workspace_id).await
        })
        .await?;
        let closings = Self::previous_closings(workspace_id).await?;
        let accounts: Vec<AccountCandidate> = accounts.iter().map(AccountCandidate::from).collect();
        let mut result = assemble_with_text_lines(&inputs, &accounts, |id| closings.get(&id).cloned(), &text_lines);
        result.model = completed_page_model;
        Self::finish(workspace_id, extraction_id, &result, None).await?;
        Ok(result)
    }

    /// Removes expired transient artifacts. Uncommitted noncompleted extractions are deleted;
    /// committed or fully bridged rows remain for metadata provenance while their heavyweight
    /// bytes are removed only after no unresolved bridge needs them. Impossible completed rows
    /// with unsupported content keep metadata but lose heavyweight bytes because they can never
    /// enter the supported bridge recovery lane.
    pub async fn purge_expired() -> laravel::Result<()> {
        with_admin_context(|| async {
            db::query!(
                "DELETE FROM statement_extraction_pages
                 WHERE (workspace_id, extraction_id) IN (
                     SELECT workspace_id, id FROM statement_extractions e
                     WHERE expires_at <= now()
                       AND (
                           (
                               (
                                   reconciliation_id IS NOT NULL
                                   OR EXISTS (
                                       SELECT 1 FROM ingestion_envelopes i
                                       WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                                   )
                               )
                               AND NOT EXISTS (
                                   SELECT 1 FROM ingestion_envelopes i
                                   WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                                     AND i.ingestion_state IN ('received', 'normalizing', 'failed', 'quarantined')
                               )
                               AND NOT (
                                   e.status = 'completed'
                                   AND lower(e.content_type) IN ('application/pdf', 'image/png', 'image/jpeg')
                                   AND NOT EXISTS (
                                       SELECT 1 FROM ingestion_envelopes i
                                       WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                                   )
                               )
                           )
                           OR (
                               e.status = 'completed'
                               AND lower(e.content_type) NOT IN ('application/pdf', 'image/png', 'image/jpeg')
                               AND NOT EXISTS (
                                   SELECT 1 FROM ingestion_envelopes i
                                   WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                               )
                           )
                       )
                 )"
            )
            .delete()
            .await?;
            db::query!(
                "UPDATE statement_extractions e
                 SET file_data = NULL, updated_at = now()
                 WHERE expires_at <= now() AND file_data IS NOT NULL
                   AND (
                       (
                           (
                               reconciliation_id IS NOT NULL
                               OR EXISTS (
                                   SELECT 1 FROM ingestion_envelopes i
                                   WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                               )
                           )
                           AND NOT EXISTS (
                               SELECT 1 FROM ingestion_envelopes i
                               WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                                 AND i.ingestion_state IN ('received', 'normalizing', 'failed', 'quarantined')
                           )
                           AND NOT (
                               e.status = 'completed'
                               AND lower(e.content_type) IN ('application/pdf', 'image/png', 'image/jpeg')
                               AND NOT EXISTS (
                                   SELECT 1 FROM ingestion_envelopes i
                                   WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                               )
                           )
                       )
                       OR (
                           e.status = 'completed'
                           AND lower(e.content_type) NOT IN ('application/pdf', 'image/png', 'image/jpeg')
                           AND NOT EXISTS (
                               SELECT 1 FROM ingestion_envelopes i
                               WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                           )
                       )
                   )"
            )
            .update()
            .await?;
            db::query!(
                "DELETE FROM statement_extractions e
                 WHERE expires_at <= now() AND reconciliation_id IS NULL
                   AND status <> 'completed'
                   AND NOT EXISTS (
                       SELECT 1 FROM ingestion_envelopes i
                       WHERE i.workspace_id = e.workspace_id AND i.source_extraction_id = e.id
                   )"
            )
            .delete()
            .await?;
            Ok(())
        })
        .await
    }

    /// Marks an extraction the job gave up on as failed, so the upload falls
    /// back to the manual flow and a re-upload starts a fresh read.
    pub async fn abandon(workspace_id: Uuid, extraction_id: Uuid, error: &laravel::Error) -> laravel::Result<()> {
        let still_processing = Self::load(workspace_id, extraction_id)
            .await?
            .is_some_and(|row| row.status == ExtractionStatus::Processing.as_str());
        if !still_processing {
            return Ok(());
        }
        tracing::warn!(%extraction_id, %error, "statement extraction failed");
        let transient = error.downcast_ref::<TransientProviderError>().map(|error| &error.0);
        let (reason, error_class) = match transient {
            Some(AiError::Timeout) => (
                "The vision provider timed out before the statement could be read. Retry the upload, or enter the statement details manually."
                    .to_string(),
                "timeout",
            ),
            Some(AiError::RateLimited) => (
                "The vision provider is rate-limited. Retry the upload, or enter the statement details manually.".to_string(),
                "rate_limited",
            ),
            Some(_) => (
                "The vision provider was unavailable before the statement could be read. Retry the upload, or enter the statement details manually."
                    .to_string(),
                "provider_unavailable",
            ),
            None => (
                "The statement couldn't be read. Enter the statement details manually.".to_string(),
                "job_failed",
            ),
        };
        let failed = StatementExtraction::failed(reason);
        Self::finish(workspace_id, extraction_id, &failed, Some(error_class)).await
    }

    pub async fn find(
        workspace_id: Uuid,
        extraction_id: Uuid,
    ) -> laravel::Result<Option<(ExtractionStatus, Option<StatementExtraction>)>> {
        let Some(row) = Self::load(workspace_id, extraction_id).await? else {
            return Ok(None);
        };
        let status = match row.status.as_str() {
            "completed" => ExtractionStatus::Completed,
            "rejected" => ExtractionStatus::Rejected,
            "failed" => ExtractionStatus::Failed,
            _ => ExtractionStatus::Processing,
        };
        Ok(Some((status, row.result.map(|Json(result)| result))))
    }

    async fn load(workspace_id: Uuid, extraction_id: Uuid) -> laravel::Result<Option<ExtractionRow>> {
        with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "SELECT status, page_count, uploaded_by, content_type, file_data, result
                 FROM statement_extractions
                 WHERE workspace_id = {workspace_id} AND id = {extraction_id}"
            )
            .select_one_as()
            .await
        })
        .await
    }

    async fn pages(workspace_id: Uuid, extraction_id: Uuid) -> laravel::Result<Vec<PageRow>> {
        with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "SELECT page_index, png, width, height, status, result, model
                 FROM statement_extraction_pages
                 WHERE workspace_id = {workspace_id} AND extraction_id = {extraction_id}
                 ORDER BY page_index ASC"
            )
            .select_as()
            .await
        })
        .await
    }

    async fn store_page(
        workspace_id: Uuid,
        extraction_id: Uuid,
        page_index: i32,
        status: &str,
        reading: Option<&PageReading>,
        model: Option<&str>,
    ) -> laravel::Result<()> {
        let status = status.to_string();
        let result = reading.map(|reading| Json(reading.clone()));
        let model = model.map(str::to_string);
        with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE statement_extraction_pages
                 SET status = {status}, result = {result}, model = {model}, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND extraction_id = {extraction_id} AND page_index = {page_index}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await
    }

    async fn finish(
        workspace_id: Uuid,
        extraction_id: Uuid,
        result: &StatementExtraction,
        error: Option<&str>,
    ) -> laravel::Result<()> {
        let status = result.status.as_str().to_string();
        let model = result.model.clone();
        let error = error.map(str::to_string);
        let stored = Json(result.clone());
        with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE statement_extractions
                 SET status = {status}, model = {model}, result = {stored}, error = {error}, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {extraction_id}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await?;
        StatementExtractionUpdated {
            workspace_id,
            extraction_id,
            status: result.status.as_str().to_string(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;
        if result.status == ExtractionStatus::Completed {
            NormalizeStatementExtractionJob {
                workspace_id,
                extraction_id,
            }
            .dispatch()
            .await?;
        }
        Ok(())
    }

    async fn previous_closings(workspace_id: Uuid) -> laravel::Result<HashMap<Uuid, Decimal>> {
        let rows: Vec<ClosingRow> =
            with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
                db::query!(
                    "SELECT DISTINCT ON (financial_account_id) financial_account_id, statement_ending_balance
                 FROM reconciliations
                 WHERE workspace_id = {workspace_id} AND status = 'completed'
                 ORDER BY financial_account_id, statement_end_date DESC"
                )
                .select_as()
                .await
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.financial_account_id, row.statement_ending_balance))
            .collect())
    }
}
