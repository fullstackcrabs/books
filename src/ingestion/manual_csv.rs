use std::collections::HashMap;

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::accounting::bank_reference::{
    BankReferenceMatch, find_bank_reference_match, normalize_bank_reference, strong_bank_reference,
};
use crate::accounting::{parse_import_date, parse_import_decimal};
use crate::ingestion::{
    ArtifactKind, EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDedupeHashInput,
    ItemDirection, NewArtifact, NewEnvelope, NewItem, RetentionState, ReviewState, SourceChannel, StorageBackend,
    item_dedupe_hash,
};
use crate::models::IngestionEnvelope;

pub const MANUAL_CSV_PARSER_VERSION: &str = "books.manual-csv-parser.v1";
pub const MANUAL_CSV_NORMALIZER_VERSION: &str = "books.manual-csv-normalizer.v1";
pub const MAX_MANUAL_CSV_BYTES: i64 = 10 * 1024 * 1024;
const MAX_MANUAL_CSV_ROWS: usize = 5_000;
const MAX_STORED_VALIDATION_ERRORS: usize = 100;
const MAX_RAW_PAYLOAD_JSON_BYTES: usize = 64 * 1024;
const NUMERIC_20_8_EXCLUSIVE_MAGNITUDE: i64 = 1_000_000_000_000;

#[derive(Debug, Clone)]
pub struct ManualCsvUploadInput {
    pub workspace_id: Uuid,
    pub filename: Option<String>,
    pub csv_bytes: Vec<u8>,
    pub ingestion_idempotency_key: String,
    pub financial_account_id: Option<Uuid>,
    pub date_format: String,
    pub positive_is_inflow: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ManualCsvUploadResult {
    pub envelope_id: Uuid,
    pub ingestion_state: String,
    pub idempotent_replay: bool,
    pub item_count: i64,
    pub validation_errors: Value,
    pub payload_reuse_envelope_ids: Vec<Uuid>,
    pub payload_reuse_truncated: bool,
    pub payload_sha256: String,
    pub normalized_payload_sha256: Option<String>,
    pub parser_version: String,
    pub normalization_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ManualCsvValidationError {
    pub row_index: Option<i32>,
    pub field: Option<String>,
    pub code: String,
    pub message: String,
}

impl ManualCsvValidationError {
    fn structural(code: &str, message: impl Into<String>) -> Self {
        Self {
            row_index: None,
            field: None,
            code: code.to_string(),
            message: bounded_validation_message(message),
        }
    }

    fn row(row_index: i32, field: Option<&str>, code: &str, message: impl Into<String>) -> Self {
        Self {
            row_index: Some(row_index),
            field: field.map(str::to_string),
            code: code.to_string(),
            message: bounded_validation_message(message),
        }
    }
}

fn bounded_validation_message(message: impl Into<String>) -> String {
    const MAX_MESSAGE_CHARS: usize = 512;
    let message = message.into();
    if message.chars().count() <= MAX_MESSAGE_CHARS {
        return message;
    }
    let mut bounded: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
    bounded.push('…');
    bounded
}

#[derive(Debug, Clone)]
pub struct ParsedManualCsvRow {
    pub row_index: i32,
    pub external_line_id: Option<String>,
    pub transaction_date: Date,
    pub description: String,
    pub description_normalized: String,
    pub reference: Option<String>,
    pub reference_normalized: Option<String>,
    pub strong_reference: Option<String>,
    pub amount: Decimal,
    pub currency_code: String,
    pub direction: ItemDirection,
    pub payee_name: Option<String>,
    pub payee_normalized: Option<String>,
    pub raw_payload: Value,
}

pub struct ParsedManualCsv {
    pub rows: Vec<ParsedManualCsvRow>,
    pub errors: Vec<ManualCsvValidationError>,
    pub normalized_payload_sha256: Option<String>,
    pub error_count: usize,
    pub errors_truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Column {
    Date,
    Description,
    Amount,
    Debit,
    Credit,
    Reference,
    Payee,
    Currency,
    Direction,
    ExternalLineId,
}

pub fn normalize_manual_csv_text(raw: &str) -> String {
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

pub fn parse_manual_csv(
    csv_bytes: &[u8],
    date_format: &str,
    positive_is_inflow: bool,
    default_currency: &str,
) -> ParsedManualCsv {
    let mut errors = Vec::new();
    let mut error_count = 0usize;
    let push_error =
        |error: ManualCsvValidationError, errors: &mut Vec<ManualCsvValidationError>, error_count: &mut usize| {
            *error_count += 1;
            if errors.len() < MAX_STORED_VALIDATION_ERRORS {
                errors.push(error);
            }
        };

    let Ok(csv_text) = std::str::from_utf8(csv_bytes) else {
        push_error(
            ManualCsvValidationError::structural("invalid_utf8", "CSV content must be valid UTF-8"),
            &mut errors,
            &mut error_count,
        );
        let errors_truncated = error_count > errors.len();
        return ParsedManualCsv {
            rows: Vec::new(),
            errors,
            normalized_payload_sha256: None,
            error_count,
            errors_truncated,
        };
    };

    let csv_text = csv_text.strip_prefix('\u{feff}').unwrap_or(csv_text);
    if csv_text.contains('\0') {
        push_error(
            ManualCsvValidationError::structural(
                "unsupported_null_character",
                "CSV content cannot contain NUL characters because durable PostgreSQL text/JSON provenance rejects them",
            ),
            &mut errors,
            &mut error_count,
        );
        let errors_truncated = error_count > errors.len();
        return ParsedManualCsv {
            rows: Vec::new(),
            errors,
            normalized_payload_sha256: None,
            error_count,
            errors_truncated,
        };
    }

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .trim(csv::Trim::All)
        .from_reader(csv_text.as_bytes());

    let headers = match reader.headers() {
        Ok(headers) => headers.clone(),
        Err(err) => {
            push_error(
                ManualCsvValidationError::structural("invalid_csv_header", format!("Invalid CSV header: {err}")),
                &mut errors,
                &mut error_count,
            );
            let errors_truncated = error_count > errors.len();
            return ParsedManualCsv {
                rows: Vec::new(),
                errors,
                normalized_payload_sha256: None,
                error_count,
                errors_truncated,
            };
        }
    };

    let mut columns: HashMap<Column, usize> = HashMap::new();
    for (index, header) in headers.iter().enumerate() {
        let Some(column) = canonical_header(header) else {
            continue;
        };
        if columns.insert(column, index).is_some() {
            push_error(
                ManualCsvValidationError::structural(
                    "duplicate_header",
                    format!("Duplicate normalized CSV header '{header}'"),
                ),
                &mut errors,
                &mut error_count,
            );
        }
    }

    for (column, name) in [(Column::Date, "date"), (Column::Description, "description")] {
        if !columns.contains_key(&column) {
            push_error(
                ManualCsvValidationError::structural(
                    "missing_header",
                    format!("CSV is missing required '{name}' column"),
                ),
                &mut errors,
                &mut error_count,
            );
        }
    }
    let has_amount = columns.contains_key(&Column::Amount);
    let has_debit_credit = columns.contains_key(&Column::Debit) || columns.contains_key(&Column::Credit);
    if !has_amount && !has_debit_credit {
        push_error(
            ManualCsvValidationError::structural(
                "missing_header",
                "CSV requires an amount column or debit/credit amount columns",
            ),
            &mut errors,
            &mut error_count,
        );
    }

    let mut rows = Vec::new();
    if error_count == 0 {
        for (row_index, record) in reader.records().enumerate() {
            if row_index >= MAX_MANUAL_CSV_ROWS {
                push_error(
                    ManualCsvValidationError::structural(
                        "row_limit_exceeded",
                        format!("CSV cannot contain more than {MAX_MANUAL_CSV_ROWS} data rows in v1"),
                    ),
                    &mut errors,
                    &mut error_count,
                );
                break;
            }
            let row_index = i32::try_from(row_index).unwrap_or(i32::MAX);
            let record = match record {
                Ok(record) => record,
                Err(err) => {
                    push_error(
                        ManualCsvValidationError::row(
                            row_index,
                            None,
                            "malformed_csv_row",
                            format!("Malformed CSV row: {err}"),
                        ),
                        &mut errors,
                        &mut error_count,
                    );
                    continue;
                }
            };
            match parse_row(
                &headers,
                &record,
                &columns,
                row_index,
                date_format,
                positive_is_inflow,
                default_currency,
            ) {
                Ok(row) => rows.push(row),
                Err(row_errors) => {
                    for error in row_errors {
                        push_error(error, &mut errors, &mut error_count);
                    }
                }
            }
        }
    }

    if rows.is_empty() && error_count == 0 {
        push_error(
            ManualCsvValidationError::structural("empty_csv", "CSV contains no data rows"),
            &mut errors,
            &mut error_count,
        );
    }

    let normalized_payload_sha256 = if error_count == 0 {
        let canonical_rows: Vec<Value> = rows.iter().map(canonical_row_json).collect();
        let canonical = json!({
            "parser_version": MANUAL_CSV_PARSER_VERSION,
            "normalization_version": MANUAL_CSV_NORMALIZER_VERSION,
            "date_format": canonical_date_format(date_format),
            "positive_is_inflow": positive_is_inflow,
            "rows": canonical_rows,
        });
        Some(hex::encode(Sha256::digest(canonical.to_string().as_bytes())))
    } else {
        None
    };

    ParsedManualCsv {
        rows,
        normalized_payload_sha256,
        error_count,
        errors_truncated: error_count > errors.len(),
        errors,
    }
}

fn canonical_header(raw: &str) -> Option<Column> {
    match normalize_manual_csv_text(raw).replace(' ', "_").as_str() {
        "date" | "transaction_date" | "posted_date" | "posting_date" => Some(Column::Date),
        "description" | "details" | "memo" | "narrative" | "transaction_description" => Some(Column::Description),
        "amount" | "signed_amount" | "transaction_amount" => Some(Column::Amount),
        "debit" | "debit_amount" | "withdrawal" | "withdrawal_amount" => Some(Column::Debit),
        "credit" | "credit_amount" | "deposit" | "deposit_amount" => Some(Column::Credit),
        "reference" | "ref" | "bank_reference" | "transaction_reference" => Some(Column::Reference),
        "payee" | "counterparty" | "vendor" | "merchant" => Some(Column::Payee),
        "currency" | "currency_code" => Some(Column::Currency),
        "direction" | "flow" | "type" | "transaction_type" => Some(Column::Direction),
        "external_line_id" | "line_id" | "transaction_id" | "id" => Some(Column::ExternalLineId),
        _ => None,
    }
}

fn parse_row(
    headers: &csv::StringRecord,
    record: &csv::StringRecord,
    columns: &HashMap<Column, usize>,
    row_index: i32,
    date_format: &str,
    positive_is_inflow: bool,
    default_currency: &str,
) -> Result<ParsedManualCsvRow, Vec<ManualCsvValidationError>> {
    let mut errors = Vec::new();
    let field = |column: Column| -> Option<&str> {
        columns
            .get(&column)
            .and_then(|index| record.get(*index))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };

    let transaction_date = match field(Column::Date) {
        Some(raw) => match parse_import_date(raw, date_format) {
            Ok(date) => Some(date),
            Err(message) => {
                errors.push(ManualCsvValidationError::row(
                    row_index,
                    Some("date"),
                    "invalid_date",
                    message,
                ));
                None
            }
        },
        None => {
            errors.push(ManualCsvValidationError::row(
                row_index,
                Some("date"),
                "required",
                "Date is required",
            ));
            None
        }
    };

    let description = field(Column::Description).map(str::to_string).unwrap_or_default();
    if description.is_empty() {
        errors.push(ManualCsvValidationError::row(
            row_index,
            Some("description"),
            "required",
            "Description is required",
        ));
    }

    let direction = field(Column::Direction).and_then(|raw| match normalize_manual_csv_text(raw).as_str() {
        "inflow" | "credit" | "deposit" => Some(ItemDirection::Inflow),
        "outflow" | "debit" | "withdrawal" => Some(ItemDirection::Outflow),
        _ => {
            errors.push(ManualCsvValidationError::row(
                row_index,
                Some("direction"),
                "invalid_direction",
                format!("Direction '{raw}' must be inflow/outflow or credit/debit"),
            ));
            None
        }
    });

    let amount_text = field(Column::Amount);
    let debit_text = field(Column::Debit);
    let credit_text = field(Column::Credit);
    if amount_text.is_some() && (debit_text.is_some() || credit_text.is_some()) {
        errors.push(ManualCsvValidationError::row(
            row_index,
            Some("amount"),
            "ambiguous_amount_columns",
            "Use either amount or debit/credit columns, not both",
        ));
    }

    let mut signed_amount: Option<Decimal> = None;
    let mut amount_direction: Option<ItemDirection> = None;
    if let Some(raw) = amount_text {
        match parse_import_decimal(raw) {
            Ok(amount) if numeric_20_8_out_of_range(&amount) => {
                errors.push(ManualCsvValidationError::row(
                    row_index,
                    Some("amount"),
                    "amount_out_of_range",
                    "Amount exceeds NUMERIC(20,8) storage bounds; absolute value must be below 1000000000000",
                ));
            }
            Ok(amount) if amount == Decimal::from(0) => {
                errors.push(ManualCsvValidationError::row(
                    row_index,
                    Some("amount"),
                    "zero_amount",
                    "Amount must be non-zero",
                ));
            }
            Ok(amount) => {
                if let Some(explicit_direction) = direction {
                    let valid = match explicit_direction {
                        ItemDirection::Inflow => amount > Decimal::from(0),
                        ItemDirection::Outflow => amount < Decimal::from(0),
                    };
                    if !valid {
                        errors.push(ManualCsvValidationError::row(
                            row_index,
                            Some("amount"),
                            "amount_direction_sign_mismatch",
                            "Signed amount must agree with explicit direction; use debit/credit columns for unsigned magnitude exports",
                        ));
                    } else {
                        amount_direction = Some(explicit_direction);
                        signed_amount = Some(amount);
                    }
                } else {
                    let signed = if positive_is_inflow { amount } else { -amount };
                    amount_direction = Some(if signed > Decimal::from(0) {
                        ItemDirection::Inflow
                    } else {
                        ItemDirection::Outflow
                    });
                    signed_amount = Some(signed);
                }
            }
            Err(message) => {
                errors.push(ManualCsvValidationError::row(
                    row_index,
                    Some("amount"),
                    "invalid_amount",
                    message,
                ));
            }
        }
    } else {
        match (debit_text, credit_text) {
            (Some(_), Some(_)) => errors.push(ManualCsvValidationError::row(
                row_index,
                Some("amount"),
                "ambiguous_debit_credit",
                "Only one of debit or credit may be populated per row",
            )),
            (Some(raw), None) | (None, Some(raw)) => {
                let is_debit = debit_text.is_some();
                match parse_import_decimal(raw) {
                    Ok(amount) if numeric_20_8_out_of_range(&amount) => {
                        errors.push(ManualCsvValidationError::row(
                            row_index,
                            Some(if is_debit { "debit" } else { "credit" }),
                            "amount_out_of_range",
                            "Amount exceeds NUMERIC(20,8) storage bounds; absolute value must be below 1000000000000",
                        ));
                    }
                    Ok(amount) if amount <= Decimal::from(0) => errors.push(ManualCsvValidationError::row(
                        row_index,
                        Some(if is_debit { "debit" } else { "credit" }),
                        "invalid_magnitude",
                        "Debit/credit magnitude must be positive and non-zero",
                    )),
                    Ok(amount) => {
                        let inferred = if is_debit {
                            ItemDirection::Outflow
                        } else {
                            ItemDirection::Inflow
                        };
                        if let Some(explicit_direction) = direction
                            && explicit_direction != inferred
                        {
                            errors.push(ManualCsvValidationError::row(
                                row_index,
                                Some("direction"),
                                "amount_direction_conflict",
                                "Direction conflicts with debit/credit amount column",
                            ));
                        } else {
                            amount_direction = Some(inferred);
                            signed_amount = Some(if is_debit { -amount } else { amount });
                        }
                    }
                    Err(message) => errors.push(ManualCsvValidationError::row(
                        row_index,
                        Some(if is_debit { "debit" } else { "credit" }),
                        "invalid_amount",
                        message,
                    )),
                }
            }
            (None, None) => errors.push(ManualCsvValidationError::row(
                row_index,
                Some("amount"),
                "required",
                "Amount is required",
            )),
        }
    }

    let currency_code = field(Column::Currency)
        .map(|raw| raw.trim().to_ascii_uppercase())
        .unwrap_or_else(|| default_currency.to_string());
    if currency_code.len() != 3 || !currency_code.bytes().all(|byte| byte.is_ascii_uppercase()) {
        errors.push(ManualCsvValidationError::row(
            row_index,
            Some("currency"),
            "invalid_currency",
            "Currency must be a three-letter uppercase ISO code; implicit FX conversion is not supported",
        ));
    } else if currency_code != default_currency {
        errors.push(ManualCsvValidationError::row(
            row_index,
            Some("currency"),
            "currency_mismatch",
            format!("Row currency {currency_code} does not match the workspace/account currency {default_currency}; implicit FX conversion is not supported"),
        ));
    }

    let reference = field(Column::Reference).map(str::to_string);
    let reference_normalized = reference.as_deref().map(normalize_manual_csv_text);
    let strong_reference = reference.as_deref().and_then(strong_bank_reference);
    let payee_name = field(Column::Payee).map(str::to_string);
    let payee_normalized = payee_name.as_deref().map(normalize_manual_csv_text);
    let external_line_id = field(Column::ExternalLineId).map(str::to_string);

    let mut raw_payload = Map::new();
    for (index, header) in headers.iter().enumerate() {
        raw_payload.insert(
            header.to_string(),
            Value::String(record.get(index).unwrap_or_default().to_string()),
        );
    }
    raw_payload.insert("row_index".to_string(), json!(row_index));
    let raw_payload = Value::Object(raw_payload);
    if serde_json::to_vec(&raw_payload)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
        > MAX_RAW_PAYLOAD_JSON_BYTES
    {
        errors.push(ManualCsvValidationError::row(
            row_index,
            None,
            "raw_payload_too_large",
            "Raw row payload exceeds 64 KiB",
        ));
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let (Some(transaction_date), Some(amount), Some(direction)) = (transaction_date, signed_amount, amount_direction)
    else {
        errors.push(ManualCsvValidationError::row(
            row_index,
            None,
            "parser_invariant_violation",
            "Parser could not construct a complete row despite successful field validation",
        ));
        return Err(errors);
    };

    let description_normalized = normalize_manual_csv_text(&description);
    Ok(ParsedManualCsvRow {
        row_index,
        external_line_id,
        transaction_date,
        description,
        description_normalized,
        reference,
        reference_normalized,
        strong_reference,
        amount,
        currency_code,
        direction,
        payee_name,
        payee_normalized,
        raw_payload,
    })
}

fn canonical_date_format(date_format: &str) -> String {
    let trimmed = date_format.trim();
    if trimmed.is_empty() {
        "YYYY-MM-DD".to_string()
    } else {
        trimmed.to_uppercase()
    }
}

fn supported_date_format(date_format: &str) -> bool {
    matches!(
        date_format,
        "YYYY-MM-DD"
            | "YYYY/MM/DD"
            | "MM/DD/YYYY"
            | "DD/MM/YYYY"
            | "MM-DD-YYYY"
            | "DD-MM-YYYY"
            | "MMM D, YYYY"
            | "MMM DD, YYYY"
            | "AUTO"
    )
}

fn numeric_20_8_out_of_range(amount: &Decimal) -> bool {
    amount.abs() >= Decimal::from(NUMERIC_20_8_EXCLUSIVE_MAGNITUDE)
}

fn input_error(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn canonical_row_json(row: &ParsedManualCsvRow) -> Value {
    json!({
        "row_index": row.row_index,
        "external_line_id": row.external_line_id,
        "transaction_date": row.transaction_date.to_string(),
        "description_normalized": row.description_normalized,
        "reference_normalized": row.reference_normalized,
        "strong_reference": row.strong_reference,
        "amount": row.amount.normalized().to_string(),
        "currency_code": row.currency_code,
        "direction": row.direction.as_str(),
        "payee_normalized": row.payee_normalized,
    })
}

struct PayloadReuse {
    envelope_ids: Vec<Uuid>,
    truncated: bool,
}

pub struct ManualCsvStagingService;

impl ManualCsvStagingService {
    /// Must run inside `with_workspace_context`: the upload is one tenant-scoped transaction,
    /// and its idempotency/payload advisory locks are transaction-scoped.
    pub async fn stage_upload(
        input: ManualCsvUploadInput,
        actor: IngestionActor,
    ) -> laravel::Result<ManualCsvUploadResult> {
        if input.ingestion_idempotency_key.trim().is_empty()
            || input.ingestion_idempotency_key.len() > 255
            || input.ingestion_idempotency_key.chars().any(char::is_control)
        {
            return Err(input_error(
                "ingestion_idempotency_key is required, must be at most 255 bytes, and cannot contain control characters",
            ));
        }
        if input.csv_bytes.len() as i64 > MAX_MANUAL_CSV_BYTES {
            return Err(input_error("manual CSV uploads cannot exceed 10 MiB"));
        }
        if input.filename.as_deref().is_some_and(|filename| {
            filename.trim().is_empty() || filename.len() > 255 || filename.chars().any(char::is_control)
        }) {
            return Err(input_error(
                "filename must be non-empty, at most 255 bytes, and contain no control characters when provided",
            ));
        }
        if input.date_format.len() > 64 || input.date_format.chars().any(char::is_control) {
            return Err(input_error(
                "date_format must be at most 64 bytes and contain no control characters",
            ));
        }

        let workspace_id = input.workspace_id;
        let filename = input.filename.clone();
        let idempotency_key = input.ingestion_idempotency_key.clone();
        let date_format = canonical_date_format(&input.date_format);
        if !supported_date_format(&date_format) {
            return Err(input_error(format!(
                "date_format '{date_format}' is unsupported; supported formats are YYYY-MM-DD, YYYY/MM/DD, MM/DD/YYYY, DD/MM/YYYY, MM-DD-YYYY, DD-MM-YYYY, MMM D, YYYY, MMM DD, YYYY, and AUTO"
            )));
        }
        let payload_sha256 = hex::encode(Sha256::digest(&input.csv_bytes));
        let lock_key = format!("manual-csv-upload:{workspace_id}:{idempotency_key}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;

        if let Some(existing) = find_accepted_upload_identity(workspace_id, &idempotency_key).await? {
            let (Some(original_payload_sha256), Some(original_date_format), Some(original_positive_is_inflow)) = (
                existing.payload_sha256.as_deref(),
                existing.date_format.as_deref(),
                existing.positive_is_inflow,
            ) else {
                return Err(laravel::Error::msg(
                    "accepted manual CSV upload is missing immutable parser identity metadata",
                ));
            };
            let mut conflicts = Vec::new();
            if original_payload_sha256 != payload_sha256 {
                conflicts.push("csv_bytes");
            }
            if existing.financial_account_id != input.financial_account_id {
                conflicts.push("financial_account_id");
            }
            if original_date_format != date_format {
                conflicts.push("date_format");
            }
            if original_positive_is_inflow != input.positive_is_inflow {
                conflicts.push("positive_is_inflow");
            }
            if existing.filename != input.filename {
                conflicts.push("filename");
            }
            if !conflicts.is_empty() {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    format!(
                        "manual_csv_idempotency_conflict: ingestion_idempotency_key was already used with different upload input ({})",
                        conflicts.join(", ")
                    ),
                ));
            }
            return load_upload_result(workspace_id, existing.id, true).await;
        }

        let (expected_currency, bank_ledger_account_id) =
            account_currency_and_ledger_account(workspace_id, input.financial_account_id).await?;
        let parsed = parse_manual_csv(
            &input.csv_bytes,
            &date_format,
            input.positive_is_inflow,
            &expected_currency,
        );
        let byte_size = input.csv_bytes.len() as i64;
        let payload_lock_key = format!("manual-csv-payload:{workspace_id}:{payload_sha256}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({payload_lock_key}, 0))")
            .statement()
            .await?;
        let payload_reuse = find_payload_reuse(workspace_id, &payload_sha256).await?;

        let mut envelope_input = NewEnvelope::manual(
            workspace_id,
            SourceChannel::ManualCsv,
            IngestionTargetKind::LedgerTransactionCandidate,
            format!("manual-csv:{payload_sha256}"),
            idempotency_key,
            payload_sha256.clone(),
            actor.user_id,
        );
        envelope_input.financial_account_id = input.financial_account_id;
        envelope_input.normalized_payload_sha256 = parsed.normalized_payload_sha256.clone();
        envelope_input.filename = filename.clone();
        envelope_input.content_type = Some("text/csv".to_string());
        envelope_input.byte_size = Some(byte_size);
        envelope_input.parser_version = Some(MANUAL_CSV_PARSER_VERSION.to_string());
        envelope_input.normalization_version = Some(MANUAL_CSV_NORMALIZER_VERSION.to_string());

        let envelope = IngestionService::create_envelope(envelope_input, actor).await?;
        IngestionService::create_artifact(
            NewArtifact {
                workspace_id,
                envelope_id: envelope.id,
                artifact_kind: ArtifactKind::OriginalUpload,
                storage_backend: StorageBackend::PostgresBytea,
                storage_key: None,
                data: Some(input.csv_bytes),
                sha256: payload_sha256.clone(),
                content_type: "text/csv".to_string(),
                byte_size,
                page_index: None,
                renderer_name: None,
                renderer_version: None,
                normalized_transform: Some(json!({
                    "parser_version": MANUAL_CSV_PARSER_VERSION,
                    "normalization_version": MANUAL_CSV_NORMALIZER_VERSION,
                    "payload_sha256": payload_sha256,
                    "filename": filename,
                    "financial_account_id": input.financial_account_id,
                    "date_format": date_format,
                    "positive_is_inflow": input.positive_is_inflow,
                    "expected_currency": expected_currency,
                })),
                retention_state: RetentionState::Retained,
                expires_at: None,
            },
            actor,
        )
        .await?;

        if parsed.error_count > 0 {
            let metadata = json!({
                "validation_errors": parsed.errors,
                "error_count": parsed.error_count,
                "errors_truncated": parsed.errors_truncated,
                "valid_row_count": parsed.rows.len(),
                "partial_rows_materialized": false,
                "payload_reuse_envelope_ids": payload_reuse.envelope_ids,
                "payload_reuse_truncated": payload_reuse.truncated,
            });
            IngestionService::transition_envelope_ingestion_state_with_metadata(
                workspace_id,
                envelope.id,
                EnvelopeIngestionState::Quarantined,
                actor,
                Some("manual CSV validation failed; no rows were materialized".to_string()),
                metadata,
            )
            .await?;
            return load_upload_result(workspace_id, envelope.id, false).await;
        }

        IngestionService::transition_envelope_ingestion_state_with_metadata(
            workspace_id,
            envelope.id,
            EnvelopeIngestionState::Normalizing,
            actor,
            Some("manual CSV normalization started".to_string()),
            json!({
                "payload_reuse_envelope_ids": payload_reuse.envelope_ids,
                "payload_reuse_truncated": payload_reuse.truncated,
            }),
        )
        .await?;

        let dedupe_groups = grouped_indexes(parsed.rows.iter().map(|row| {
            (
                row.row_index,
                item_dedupe_hash(ItemDedupeHashInput {
                    workspace_id,
                    target_kind: IngestionTargetKind::LedgerTransactionCandidate.as_str(),
                    financial_account_id: input.financial_account_id,
                    transaction_date: row.transaction_date,
                    amount: row.amount.clone(),
                    direction: row.direction.as_str(),
                    description_normalized: &row.description_normalized,
                    strong_reference: row.strong_reference.as_deref(),
                }),
            )
        }));
        let strong_groups = grouped_indexes(parsed.rows.iter().filter_map(|row| {
            row.strong_reference
                .as_ref()
                .map(|reference| (row.row_index, reference.clone()))
        }));

        for row in parsed.rows {
            let dedupe_hash = item_dedupe_hash(ItemDedupeHashInput {
                workspace_id,
                target_kind: IngestionTargetKind::LedgerTransactionCandidate.as_str(),
                financial_account_id: input.financial_account_id,
                transaction_date: row.transaction_date,
                amount: row.amount.clone(),
                direction: row.direction.as_str(),
                description_normalized: &row.description_normalized,
                strong_reference: row.strong_reference.as_deref(),
            });
            let duplicate_metadata = duplicate_metadata(
                workspace_id,
                envelope.id,
                bank_ledger_account_id,
                &row,
                &dedupe_hash,
                dedupe_groups.get(&dedupe_hash),
                row.strong_reference
                    .as_ref()
                    .and_then(|reference| strong_groups.get(reference)),
            )
            .await?;
            let needs_review = duplicate_metadata
                .get("duplicate_detected")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let item = IngestionService::create_item(
                NewItem {
                    workspace_id,
                    envelope_id: envelope.id,
                    row_index: row.row_index,
                    external_line_id: row.external_line_id,
                    transaction_date: row.transaction_date,
                    description: row.description,
                    description_normalized: row.description_normalized,
                    reference: row.reference,
                    reference_normalized: row.reference_normalized,
                    strong_reference: row.strong_reference,
                    amount: row.amount,
                    currency_code: row.currency_code,
                    direction: row.direction,
                    payee_name: row.payee_name,
                    payee_normalized: row.payee_normalized,
                    confidence: None,
                    extraction_id: None,
                    page: None,
                    bbox: None,
                    duplicate_metadata,
                    raw_payload: Some(row.raw_payload),
                },
                actor,
            )
            .await?;

            if needs_review {
                IngestionService::transition_review_state(
                    workspace_id,
                    item.id,
                    ReviewState::NeedsReview,
                    actor,
                    Some("duplicate or strong-reference metadata requires review".to_string()),
                )
                .await?;
            }
        }

        IngestionService::transition_envelope_ingestion_state_with_metadata(
            workspace_id,
            envelope.id,
            EnvelopeIngestionState::Normalized,
            actor,
            Some("manual CSV rows materialized".to_string()),
            json!({
                "payload_reuse_envelope_ids": payload_reuse.envelope_ids,
                "payload_reuse_truncated": payload_reuse.truncated,
            }),
        )
        .await?;

        load_upload_result(workspace_id, envelope.id, false).await
    }
}

async fn account_currency_and_ledger_account(
    workspace_id: Uuid,
    financial_account_id: Option<Uuid>,
) -> laravel::Result<(String, Option<Uuid>)> {
    if let Some(financial_account_id) = financial_account_id {
        #[derive(db::FromRow)]
        struct FinancialAccountShape {
            account_id: Uuid,
            currency_code: String,
        }
        let row: Option<FinancialAccountShape> = db::query!(
            "SELECT account_id, currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(input_error("Financial account not found in workspace"));
        };
        return Ok((row.currency_code, Some(row.account_id)));
    }

    let currency: Option<String> = db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id}")
        .scalar()
        .await?;
    currency
        .map(|currency| (currency, None))
        .ok_or_else(|| laravel::Error::msg("Workspace not found"))
}

async fn find_payload_reuse(workspace_id: Uuid, payload_sha256: &str) -> laravel::Result<PayloadReuse> {
    let envelope_ids: Vec<Uuid> = db::query!(
        "SELECT id FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id}
           AND source_channel = 'manual_csv'
           AND payload_sha256 = {payload_sha256}
         ORDER BY created_at ASC, id ASC
         LIMIT 25"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| row.try_get("id"))
    .collect::<Result<Vec<_>, _>>()?;
    let total_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id}
           AND source_channel = 'manual_csv'
           AND payload_sha256 = {payload_sha256}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    Ok(PayloadReuse {
        truncated: total_count as usize > envelope_ids.len(),
        envelope_ids,
    })
}

#[derive(db::FromRow)]
struct AcceptedUploadIdentity {
    id: Uuid,
    payload_sha256: Option<String>,
    financial_account_id: Option<Uuid>,
    filename: Option<String>,
    date_format: Option<String>,
    positive_is_inflow: Option<bool>,
}

async fn find_accepted_upload_identity(
    workspace_id: Uuid,
    idempotency_key: &str,
) -> laravel::Result<Option<AcceptedUploadIdentity>> {
    db::query!(
        "SELECT e.id,
                a.normalized_transform ->> 'payload_sha256' AS payload_sha256,
                CAST(a.normalized_transform ->> 'financial_account_id' AS uuid) AS financial_account_id,
                a.normalized_transform ->> 'filename' AS filename,
                a.normalized_transform ->> 'date_format' AS date_format,
                CAST(a.normalized_transform ->> 'positive_is_inflow' AS boolean) AS positive_is_inflow
         FROM ingestion_envelopes e
         LEFT JOIN ingestion_artifacts a
           ON a.workspace_id = e.workspace_id
          AND a.envelope_id = e.id
          AND a.artifact_kind = 'original_upload'
         WHERE e.workspace_id = {workspace_id}
           AND e.source_channel = 'manual_csv'
           AND e.ingestion_idempotency_key = {idempotency_key}"
    )
    .select_one_as()
    .await
}

async fn load_upload_result(
    workspace_id: Uuid,
    envelope_id: Uuid,
    idempotent_replay: bool,
) -> laravel::Result<ManualCsvUploadResult> {
    let envelope: Option<IngestionEnvelope> = db::query!(
        "SELECT * FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
    )
    .select_one_as()
    .await?;
    let Some(envelope) = envelope else {
        return Err(laravel::Error::msg("Ingestion envelope not found"));
    };
    let item_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND envelope_id = {envelope_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let accepted_ingestion_state: Option<String> = db::query!(
        "SELECT next_state FROM ingestion_events
         WHERE workspace_id = {workspace_id}
           AND envelope_id = {envelope_id}
           AND axis = 'envelope_ingestion'
           AND event_type = 'envelope.ingestion_state_changed'
           AND next_state IN ('normalized', 'quarantined')
         ORDER BY created_at ASC, id ASC
         LIMIT 1"
    )
    .scalar()
    .await?;
    let quarantine_metadata: Option<Value> = db::query!(
        "SELECT metadata FROM ingestion_events
         WHERE workspace_id = {workspace_id}
           AND envelope_id = {envelope_id}
           AND axis = 'envelope_ingestion'
           AND event_type = 'envelope.ingestion_state_changed'
           AND next_state = 'quarantined'
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?;
    let validation_errors = quarantine_metadata
        .as_ref()
        .and_then(|metadata| metadata.get("validation_errors"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let reuse_metadata: Option<Value> = db::query!(
        "SELECT metadata FROM ingestion_events
         WHERE workspace_id = {workspace_id}
           AND envelope_id = {envelope_id}
           AND axis = 'envelope_ingestion'
           AND event_type = 'envelope.ingestion_state_changed'
           AND metadata->'payload_reuse_envelope_ids' IS NOT NULL
         ORDER BY created_at ASC, id ASC
         LIMIT 1"
    )
    .scalar()
    .await?;
    let payload_reuse_truncated = reuse_metadata
        .as_ref()
        .and_then(|metadata| metadata.get("payload_reuse_truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let payload_reuse_envelope_ids = reuse_metadata
        .and_then(|metadata| metadata.get("payload_reuse_envelope_ids").cloned())
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();

    Ok(ManualCsvUploadResult {
        envelope_id,
        ingestion_state: accepted_ingestion_state.unwrap_or(envelope.ingestion_state),
        idempotent_replay,
        item_count,
        validation_errors,
        payload_reuse_envelope_ids,
        payload_reuse_truncated,
        payload_sha256: envelope.payload_sha256,
        normalized_payload_sha256: envelope.normalized_payload_sha256,
        parser_version: envelope
            .parser_version
            .unwrap_or_else(|| MANUAL_CSV_PARSER_VERSION.to_string()),
        normalization_version: envelope
            .normalization_version
            .unwrap_or_else(|| MANUAL_CSV_NORMALIZER_VERSION.to_string()),
    })
}

fn grouped_indexes(values: impl Iterator<Item = (i32, String)>) -> HashMap<String, Vec<i32>> {
    let mut groups: HashMap<String, Vec<i32>> = HashMap::new();
    for (row_index, key) in values {
        groups.entry(key).or_default().push(row_index);
    }
    groups.retain(|_, indexes| indexes.len() > 1);
    groups
}

async fn duplicate_metadata(
    workspace_id: Uuid,
    envelope_id: Uuid,
    bank_ledger_account_id: Option<Uuid>,
    row: &ParsedManualCsvRow,
    dedupe_hash: &str,
    within_dedupe_indexes: Option<&Vec<i32>>,
    within_strong_indexes: Option<&Vec<i32>>,
) -> laravel::Result<Value> {
    #[derive(db::FromRow)]
    struct ExistingStagingMatch {
        id: Uuid,
        envelope_id: Uuid,
    }

    let existing_staging: Vec<ExistingStagingMatch> = db::query!(
        "SELECT id, envelope_id FROM ingestion_items
         WHERE workspace_id = {workspace_id}
           AND envelope_id <> {envelope_id}
           AND dedupe_hash = {dedupe_hash}
         ORDER BY created_at ASC, id ASC
         LIMIT 10"
    )
    .select_as()
    .await?;

    let existing_journal =
        if let (Some(account_id), Some(strong_reference)) = (bank_ledger_account_id, row.strong_reference.as_deref()) {
            let absolute_amount = row.amount.abs();
            match find_bank_reference_match(
                workspace_id,
                account_id,
                row.transaction_date,
                absolute_amount,
                row.direction == ItemDirection::Inflow,
                strong_reference,
            )
            .await?
            {
                BankReferenceMatch::None => Value::Null,
                BankReferenceMatch::Duplicate(existing) => json!({
                    "match_type": "duplicate",
                    "journal_id": existing.journal_id,
                    "entry_number": existing.entry_number,
                    "status": existing.status,
                }),
                BankReferenceMatch::Conflict {
                    existing,
                    mismatched_fields,
                } => json!({
                    "match_type": "conflict",
                    "journal_id": existing.journal_id,
                    "entry_number": existing.entry_number,
                    "status": existing.status,
                    "mismatched_fields": mismatched_fields,
                }),
            }
        } else {
            Value::Null
        };

    let duplicate_detected = !existing_staging.is_empty()
        || within_dedupe_indexes.is_some()
        || within_strong_indexes.is_some()
        || !existing_journal.is_null();

    Ok(json!({
        "schema": "books.manual-csv.duplicate-metadata.v1",
        "duplicate_detected": duplicate_detected,
        "dedupe_hash": dedupe_hash,
        "strong_reference_normalized": row.strong_reference.as_deref().map(normalize_bank_reference),
        "within_upload": {
            "dedupe_row_indexes": within_dedupe_indexes.cloned().unwrap_or_default(),
            "strong_reference_row_indexes": within_strong_indexes.cloned().unwrap_or_default(),
        },
        "existing_staging_matches": existing_staging.into_iter().map(|row| json!({
            "item_id": row.id,
            "envelope_id": row.envelope_id,
            "match_type": "dedupe_hash",
        })).collect::<Vec<_>>(),
        "existing_journal_match": existing_journal,
    }))
}
