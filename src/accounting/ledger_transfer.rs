use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use laravel::db::{self, FromRow};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::accounting::bank_reference::{BankReferenceMatch, find_bank_reference_match, strong_bank_reference};
use crate::accounting::{
    CreateJournalInput, JournalLineInput, JournalService, LedgerQueryFilter, LedgerReadContext, LedgerReadService,
    LedgerRowItem, PeriodCloseService, ReportService, TransactionKind,
};
use crate::models::{Account, Dimension, Party, WorkspaceRole};

// ---------------------------------------------------------------------------
// Public DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct FinancialPackageRequest {
    pub date_from: String,
    pub date_to: String,
    #[serde(default = "default_true")]
    pub include_transaction_list: bool,
    #[serde(default = "default_true")]
    pub include_trial_balance: bool,
    #[serde(default = "default_true")]
    pub include_profit_loss: bool,
    #[serde(default = "default_true")]
    pub include_balance_sheet: bool,
    #[serde(default = "default_true")]
    pub include_cash_flow: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct BankImportRowInput {
    pub row: usize,
    pub date: String,
    pub amount: String,
    pub description: String,
    #[serde(default)]
    pub party: Option<String>,
    #[serde(default)]
    pub category_id: Option<Uuid>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BankImportRequest {
    pub bank_account_id: Uuid,
    pub default_category_id: Uuid,
    #[serde(default = "default_date_format")]
    pub date_format: String,
    #[serde(default = "default_true")]
    pub positive_is_inflow: bool,
    #[serde(default)]
    pub post: bool,
    pub rows: Vec<BankImportRowInput>,
}

fn default_date_format() -> String {
    "YYYY-MM-DD".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportRowValidation {
    pub row: usize,
    pub valid: bool,
    pub normalized_date: Option<String>,
    pub normalized_amount: Option<String>,
    pub errors: Vec<String>,
    /// Advisory AI category metadata for valid rows without an explicit category.
    /// Absent for invalid rows and rows that already carry an explicit category.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_suggestion: Option<crate::accounting::BankImportCategorySuggestion>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportValidationResult {
    pub rows: Vec<BankImportRowValidation>,
    pub valid_count: usize,
    pub invalid_count: usize,
}

/// Deterministic validation output plus tenant-scoped inputs needed by advisory AI.
/// The AI phase intentionally runs after the workspace transaction has exited.
pub struct BankImportValidationPlan {
    pub result: BankImportValidationResult,
    pub classification_rows: Vec<crate::accounting::BankImportClassificationRow>,
    pub accounts: Vec<Account>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BankImportRowOutcome {
    Created,
    AlreadyImported,
    Duplicate,
    Conflict,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportReferenceDetails {
    pub code: &'static str,
    pub message: String,
    pub correction: &'static str,
    pub existing_journal_id: Uuid,
    pub existing_entry_number: String,
    pub existing_status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mismatched_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportCommitRowResult {
    pub row: usize,
    pub success: bool,
    pub outcome: BankImportRowOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journal_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journal_status: Option<String>,
    /// Whether the returned journal has been reversed by a later amendment.
    /// Semantic duplicate candidates are never reversed, but exact replay can
    /// truthfully return a reversed original because replay identity is durable.
    pub journal_reversed: bool,
    /// Whether this row mutated the ledger. Reused, conflicting, and failed rows are false.
    pub mutated: bool,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<BankImportReferenceDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<BankImportReferenceDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportCommitResult {
    /// Legacy compatibility count: rows whose outcome is successful, including
    /// exact replays and semantic duplicates. Use `created` for new journals.
    pub imported: usize,
    pub failed: usize,
    pub created: usize,
    pub already_imported: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub total: usize,
    pub results: Vec<BankImportCommitRowResult>,
}

#[derive(Debug)]
struct BankImportRowSuccess {
    journal_id: Uuid,
    entry_number: String,
    status: String,
    journal_reversed: bool,
    outcome: BankImportRowOutcome,
}

#[derive(Debug)]
enum BankImportRowFailure {
    Error(String),
    Conflict {
        message: String,
        existing: crate::accounting::bank_reference::BankReferenceExisting,
        mismatched_fields: Vec<&'static str>,
    },
}

impl From<String> for BankImportRowFailure {
    fn from(message: String) -> Self {
        Self::Error(message)
    }
}

fn duplicate_details(existing: crate::accounting::bank_reference::BankReferenceExisting) -> BankImportReferenceDetails {
    let message = format!(
        "Already imported as {}. The row was not imported again because workspace, bank account, direction, amount, date, and strong reference all match.",
        existing.entry_number
    );
    BankImportReferenceDetails {
        code: "strong_reference_duplicate",
        message,
        correction: "Edit the existing journal to correct category, party, or dimensions; use the journal correction workflow for accounting changes.",
        existing_journal_id: existing.journal_id,
        existing_entry_number: existing.entry_number,
        existing_status: existing.status,
        mismatched_fields: Vec::new(),
    }
}

fn conflict_details(
    existing: crate::accounting::bank_reference::BankReferenceExisting,
    mismatched_fields: Vec<&'static str>,
) -> BankImportReferenceDetails {
    let fields = mismatched_fields.join(", ");
    let message = format!(
        "Strong reference conflict with {}: mismatched {fields}. The row was not imported because duplicate resolution is not available yet.",
        existing.entry_number
    );
    BankImportReferenceDetails {
        code: "strong_reference_conflict",
        message,
        correction: "Review the existing journal and either correct it through the journal workflow or use a distinct bank reference for a legitimately different transaction.",
        existing_journal_id: existing.journal_id,
        existing_entry_number: existing.entry_number,
        existing_status: existing.status,
        mismatched_fields: mismatched_fields.iter().map(|field| (*field).to_string()).collect(),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct JournalImportRowInput {
    pub row: usize,
    pub reference_number: String,
    pub date: String,
    #[serde(default)]
    pub category_name: Option<String>,
    #[serde(default)]
    pub category_number: Option<String>,
    #[serde(default)]
    pub party: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub debit: Option<String>,
    #[serde(default)]
    pub credit: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JournalImportRequest {
    #[serde(default = "default_date_format")]
    pub date_format: String,
    #[serde(default)]
    pub post: bool,
    pub rows: Vec<JournalImportRowInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalImportLineValidation {
    pub row: usize,
    pub account_id: Option<Uuid>,
    pub account_name: Option<String>,
    pub debit: String,
    pub credit: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalImportGroupValidation {
    pub reference_number: String,
    pub entry_date: Option<String>,
    pub valid: bool,
    pub total_debit: String,
    pub total_credit: String,
    pub errors: Vec<String>,
    pub lines: Vec<JournalImportLineValidation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalImportValidationResult {
    pub groups: Vec<JournalImportGroupValidation>,
    pub valid_count: usize,
    pub invalid_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalImportCommitGroupResult {
    pub reference_number: String,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalImportCommitResult {
    pub imported: usize,
    pub failed: usize,
    pub total: usize,
    pub results: Vec<JournalImportCommitGroupResult>,
}

// ---------------------------------------------------------------------------
// CSV & ZIP helpers (zero external deps, exact decimal preservation)
// ---------------------------------------------------------------------------

/// Escape a text cell per RFC 4180 and neutralize spreadsheet formula injection,
/// including cells with leading whitespace before a formula trigger character.
fn csv_text(raw: &str) -> String {
    let needs_neutralize = matches!(raw.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r'))
        || matches!(raw.trim_start().chars().next(), Some('=' | '+' | '-' | '@'));
    let safe = if needs_neutralize {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

fn import_idempotency_key<T: Serialize>(prefix: &str, payload: &T) -> String {
    let bytes = serde_json::to_vec(payload).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("{prefix}:{hex}")
}

/// Emit an exact numeric decimal cell without formula-prefixing negative signs.
fn csv_num(raw: &str) -> String {
    if raw.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw.to_string()
    }
}

/// Format an exact decimal with at least 2 fractional digits while preserving any
/// non-zero precision beyond 2 decimal places (never truncating or rounding).
fn fmt_dec2(d: &Decimal) -> String {
    let s = d.to_string();
    match s.split_once('.') {
        Some((whole, frac)) => {
            let trimmed = frac.trim_end_matches('0');
            if trimmed.len() >= 2 {
                format!("{whole}.{trimmed}")
            } else {
                format!("{whole}.{trimmed:0<2}")
            }
        }
        None => format!("{s}.00"),
    }
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Build a standard STORE-method (compression 0) ZIP archive with IEEE CRC-32 and UTF-8 filenames.
pub fn build_zip_archive(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let name_len = name_bytes.len() as u16;

        // Local file header (30 bytes + filename)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes()); // signature
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&0u16.to_le_bytes()); // method: STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + filename)
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // signature
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // method: STORE
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central_dir.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&name_len.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    let count = entries.len() as u16;

    out.extend_from_slice(&central_dir);

    // End of central directory record (22 bytes)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    out
}

// ---------------------------------------------------------------------------
// Date & exact Decimal parsing for CSV imports
// ---------------------------------------------------------------------------

pub fn parse_import_date(raw: &str, format: &str) -> Result<Date, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Date is required".to_string());
    }
    let fmt = format.trim().to_uppercase();

    let parse_ymd = |y: i32, m: i32, d: i32| -> Result<Date, String> {
        if !(1900..=2200).contains(&y) {
            return Err(format!("Date '{s}' has out-of-range year {y}"));
        }
        let y16 = i16::try_from(y).map_err(|_| format!("Date '{s}' has invalid year {y}"))?;
        let m8 = i8::try_from(m).map_err(|_| format!("Invalid month in date '{s}'"))?;
        let d8 = i8::try_from(d).map_err(|_| format!("Invalid day in date '{s}'"))?;
        Date::new(y16, m8, d8).map_err(|_| format!("Invalid calendar date '{s}'"))
    };

    let split_numeric = |input: &str, sep: char| -> Option<(i32, i32, i32)> {
        let parts: Vec<&str> = input.split(sep).collect();
        if parts.len() != 3 {
            return None;
        }
        Some((
            parts[0].trim().parse().ok()?,
            parts[1].trim().parse().ok()?,
            parts[2].trim().parse().ok()?,
        ))
    };

    match fmt.as_str() {
        "" | "YYYY-MM-DD" => {
            if let Some((y, m, d)) = split_numeric(s, '-') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match YYYY-MM-DD"))
        }
        "YYYY/MM/DD" => {
            if let Some((y, m, d)) = split_numeric(s, '/') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match YYYY/MM/DD"))
        }
        "MM/DD/YYYY" => {
            if let Some((m, d, y)) = split_numeric(s, '/') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match MM/DD/YYYY"))
        }
        "DD/MM/YYYY" => {
            if let Some((d, m, y)) = split_numeric(s, '/') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match DD/MM/YYYY"))
        }
        "MM-DD-YYYY" => {
            if let Some((m, d, y)) = split_numeric(s, '-') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match MM-DD-YYYY"))
        }
        "DD-MM-YYYY" => {
            if let Some((d, m, y)) = split_numeric(s, '-') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Date '{s}' does not match DD-MM-YYYY"))
        }
        "MMM D, YYYY" | "MMM DD, YYYY" => parse_month_name_date(s),
        "AUTO" => {
            if let Some((y, m, d)) = split_numeric(s, '-')
                && y >= 1000
            {
                return parse_ymd(y, m, d);
            }
            if let Some((y, m, d)) = split_numeric(s, '/')
                && y >= 1000
            {
                return parse_ymd(y, m, d);
            }
            if let Some((m, d, y)) = split_numeric(s, '/') {
                return parse_ymd(y, m, d);
            }
            parse_month_name_date(s).map_err(|_| format!("Unable to parse date '{s}'"))
        }
        _ => {
            // Fall back to ISO YYYY-MM-DD if unrecognized format token
            if let Some((y, m, d)) = split_numeric(s, '-') {
                return parse_ymd(y, m, d);
            }
            Err(format!("Unsupported date_format '{format}' for date '{s}'"))
        }
    }
}

fn parse_month_name_date(s: &str) -> Result<Date, String> {
    let cleaned = s.replace(',', " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() != 3 {
        return Err(format!("Date '{s}' does not match MMM D, YYYY"));
    }
    let month: i8 = match parts[0].to_ascii_lowercase().as_str() {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return Err(format!("Unknown month '{}' in date '{s}'", parts[0])),
    };
    let day: i8 = parts[1]
        .parse()
        .map_err(|_| format!("Invalid day '{}' in date '{s}'", parts[1]))?;
    let year: i16 = parts[2]
        .parse()
        .map_err(|_| format!("Invalid year '{}' in date '{s}'", parts[2]))?;
    if !(1900..=2200).contains(&year) {
        return Err(format!("Date '{s}' has out-of-range year {year}"));
    }
    Date::new(year, month, day).map_err(|_| format!("Invalid calendar date '{s}'"))
}

/// Parse an exact decimal amount string (handles validated thousands commas, currency symbols,
/// and accounting parentheses; rejects European decimal commas and >8 decimal places).
pub fn parse_import_decimal(raw: &str) -> Result<Decimal, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Amount is required".to_string());
    }

    let (neg_parens, inner) = if trimmed.starts_with('(') && trimmed.ends_with(')') && trimmed.len() >= 2 {
        (true, trimmed[1..trimmed.len() - 1].trim())
    } else {
        (false, trimmed)
    };

    let no_sym = inner
        .replace(['₱', '$', '€', '£', ' '], "")
        .trim_start_matches("PHP")
        .trim_start_matches("USD")
        .trim()
        .to_string();

    if no_sym.is_empty() {
        return Err(format!("Invalid amount '{raw}'"));
    }

    if no_sym.contains(',') {
        let mut dot_parts = no_sym.split('.');
        let int_part = dot_parts.next().unwrap_or("");
        let frac_part = dot_parts.next();
        if dot_parts.next().is_some() || frac_part.is_some_and(|f| f.contains(',')) {
            return Err(format!("Invalid decimal format '{raw}'"));
        }
        let unsigned_int = int_part.strip_prefix(['+', '-']).unwrap_or(int_part);
        let groups: Vec<&str> = unsigned_int.split(',').collect();
        let valid_grouping = groups.len() >= 2
            && (1..=3).contains(&groups[0].len())
            && groups[0].bytes().all(|b| b.is_ascii_digit())
            && groups[1..]
                .iter()
                .all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
        if !valid_grouping {
            return Err(format!(
                "Invalid decimal format '{raw}' (use '.' as the decimal separator)"
            ));
        }
    }

    let stripped = no_sym.replace(',', "");
    if stripped.bytes().any(|byte| matches!(byte, b'e' | b'E')) {
        return Err(format!(
            "Invalid decimal amount '{raw}' (exponent notation is not an exact import decimal)"
        ));
    }
    if let Some((_, frac)) = stripped.split_once('.')
        && frac.trim_end_matches('0').len() > 8
    {
        return Err(format!("Amount '{raw}' exceeds maximum precision of 8 decimal places"));
    }

    let parsed = Decimal::from_str(&stripped).map_err(|_| format!("Invalid decimal amount '{raw}'"))?;
    Ok(if neg_parens { -parsed } else { parsed })
}

// ---------------------------------------------------------------------------
// Lookup caches for import validation / commit
// ---------------------------------------------------------------------------

struct WorkspaceLookups {
    accounts_by_id: HashMap<Uuid, Account>,
    accounts_by_number: HashMap<String, Uuid>,
    accounts_by_name: HashMap<String, Option<Uuid>>,
    departments_by_name: HashMap<String, Uuid>,
    locations_by_name: HashMap<String, Uuid>,
    parties_by_name: HashMap<String, Uuid>,
    party_ids: HashSet<Uuid>,
}

impl WorkspaceLookups {
    async fn load(ws_id: Uuid) -> laravel::Result<Self> {
        let accounts: Vec<Account> =
            db::query!("SELECT * FROM accounts WHERE workspace_id = {ws_id} ORDER BY account_number ASC")
                .select_as()
                .await?;

        let dimensions: Vec<Dimension> =
            db::query!("SELECT * FROM dimensions WHERE workspace_id = {ws_id} AND is_active = true")
                .select_as()
                .await?;

        let parties: Vec<Party> = db::query!("SELECT * FROM parties WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;

        let mut accounts_by_id = HashMap::new();
        let mut accounts_by_number = HashMap::new();
        let mut accounts_by_name: HashMap<String, Option<Uuid>> = HashMap::new();
        for a in accounts {
            if a.is_active {
                accounts_by_number.insert(a.account_number.trim().to_ascii_lowercase(), a.id);
                let name_key = a.name.trim().to_ascii_lowercase();
                accounts_by_name
                    .entry(name_key)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(a.id));
            }
            accounts_by_id.insert(a.id, a);
        }

        let mut departments_by_name = HashMap::new();
        let mut locations_by_name = HashMap::new();
        for d in dimensions {
            let key = d.name.trim().to_ascii_lowercase();
            if d.dimension_type.eq_ignore_ascii_case("location") {
                locations_by_name.insert(key, d.id);
            } else if d.dimension_type.eq_ignore_ascii_case("department") {
                departments_by_name.insert(key, d.id);
            }
        }

        let mut parties_by_name = HashMap::new();
        let mut party_ids = HashSet::new();
        for p in parties {
            party_ids.insert(p.id);
            parties_by_name.insert(p.name.trim().to_ascii_lowercase(), p.id);
        }

        Ok(Self {
            accounts_by_id,
            accounts_by_number,
            accounts_by_name,
            departments_by_name,
            locations_by_name,
            parties_by_name,
            party_ids,
        })
    }

    fn resolve_department(&self, raw: Option<&str>) -> Result<Option<Uuid>, String> {
        let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if let Ok(id) = Uuid::parse_str(name)
            && self.departments_by_name.values().any(|&v| v == id)
        {
            return Ok(Some(id));
        }
        self.departments_by_name
            .get(&name.to_ascii_lowercase())
            .copied()
            .map(Some)
            .ok_or_else(|| format!("Unknown department '{name}'"))
    }

    fn resolve_location(&self, raw: Option<&str>) -> Result<Option<Uuid>, String> {
        let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if let Ok(id) = Uuid::parse_str(name)
            && self.locations_by_name.values().any(|&v| v == id)
        {
            return Ok(Some(id));
        }
        self.locations_by_name
            .get(&name.to_ascii_lowercase())
            .copied()
            .map(Some)
            .ok_or_else(|| format!("Unknown location '{name}'"))
    }

    fn resolve_party_optional(&self, raw: Option<&str>) -> Option<Uuid> {
        let name = raw.map(str::trim).filter(|s| !s.is_empty())?;
        if let Ok(id) = Uuid::parse_str(name)
            && self.party_ids.contains(&id)
        {
            return Some(id);
        }
        self.parties_by_name.get(&name.to_ascii_lowercase()).copied()
    }

    fn validate_postable_account(&self, id: Uuid, label: &str) -> Result<&Account, String> {
        let Some(acct) = self.accounts_by_id.get(&id) else {
            return Err(format!("{label} does not belong to this workspace"));
        };
        if !acct.is_active {
            return Err(format!("{label} '{}' is inactive", acct.name));
        }
        Ok(acct)
    }

    fn resolve_journal_account(
        &self,
        category_number: Option<&str>,
        category_name: Option<&str>,
    ) -> Result<&Account, String> {
        if let Some(num) = category_number.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&id) = self.accounts_by_number.get(&num.to_ascii_lowercase())
            && let Some(acct) = self.accounts_by_id.get(&id)
        {
            return Ok(acct);
        }
        if let Some(name) = category_name.map(str::trim).filter(|s| !s.is_empty())
            && let Some(slot) = self.accounts_by_name.get(&name.to_ascii_lowercase())
        {
            return match slot {
                Some(id) => self
                    .accounts_by_id
                    .get(id)
                    .ok_or_else(|| format!("Unknown or non-postable account '{name}'")),
                None => Err(format!(
                    "Ambiguous account name '{name}'; specify category_number to disambiguate"
                )),
            };
        }
        let label = category_number
            .filter(|s| !s.trim().is_empty())
            .or(category_name.filter(|s| !s.trim().is_empty()))
            .unwrap_or("(empty)");
        Err(format!("Unknown or non-postable account '{label}'"))
    }
}

#[derive(FromRow)]
struct LineIdNumberRow {
    id: Uuid,
    line_number: i32,
}

// ---------------------------------------------------------------------------
// Service implementation
// ---------------------------------------------------------------------------

pub struct LedgerTransferService;

impl LedgerTransferService {
    /// Render filtered ledger rows as RFC 4180 CSV with exact decimal strings.
    pub async fn export_transactions_csv(
        ctx: &LedgerReadContext<'_>,
        filter: &LedgerQueryFilter,
    ) -> laravel::Result<(String, String, Vec<u8>)> {
        let result = LedgerReadService::query_with_limit(ctx, filter, None).await?;
        let mut out = String::from(
            "Date,Entry #,Type,Status,Source,Party,Description,Reference,Category,Department,Location,Debit,Credit,Currency\r\n",
        );

        let write_row = |buf: &mut String, row: &LedgerRowItem, fallback_category: Option<&str>| {
            let category = row.category_name.as_deref().or(fallback_category).unwrap_or("");
            buf.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
                csv_text(&row.entry_date),
                csv_text(&row.entry_number),
                csv_text(&row.transaction_type),
                csv_text(&row.status),
                csv_text(&row.source),
                csv_text(row.party_name.as_deref().unwrap_or("")),
                csv_text(&row.description),
                csv_text(row.reference.as_deref().unwrap_or("")),
                csv_text(category),
                csv_text(row.department_name.as_deref().unwrap_or("")),
                csv_text(row.location_name.as_deref().unwrap_or("")),
                csv_num(&row.debit),
                csv_num(&row.credit),
                csv_text(ctx.functional_currency),
            ));
        };

        if filter.account_id.is_some() {
            for row in &result.rows {
                write_row(&mut out, row, None);
            }
        } else {
            for group in &result.groups {
                for row in &group.transactions {
                    write_row(&mut out, row, Some(&group.account_name));
                }
            }
        }

        Ok((result.date_range.from, result.date_range.to, out.into_bytes()))
    }

    /// Build a ZIP archive containing exact-decimal CSVs for the requested financial reports.
    pub async fn build_financial_package_zip(
        ctx: &LedgerReadContext<'_>,
        req: &FinancialPackageRequest,
    ) -> laravel::Result<Vec<u8>> {
        let from_date = Date::from_str(req.date_from.trim())
            .map_err(|_| laravel::Error::msg("Invalid date_from (expected YYYY-MM-DD)"))?;
        let to_date = Date::from_str(req.date_to.trim())
            .map_err(|_| laravel::Error::msg("Invalid date_to (expected YYYY-MM-DD)"))?;
        if from_date > to_date {
            return Err(laravel::Error::msg("date_from must be on or before date_to"));
        }

        if !req.include_transaction_list
            && !req.include_trial_balance
            && !req.include_profit_loss
            && !req.include_balance_sheet
            && !req.include_cash_flow
        {
            return Err(laravel::Error::msg(
                "Select at least one report to include in the financial package",
            ));
        }

        let mut files: Vec<(&str, Vec<u8>)> = Vec::new();

        if req.include_transaction_list {
            let filter = LedgerQueryFilter {
                date_from: Some(from_date),
                date_to: Some(to_date),
                ..Default::default()
            };
            let (_, _, csv_bytes) = Self::export_transactions_csv(ctx, &filter).await?;
            files.push(("transaction-list.csv", csv_bytes));
        }

        if req.include_trial_balance {
            let tb = ReportService::trial_balance(ctx.workspace_id, Some(from_date), to_date).await?;
            let mut csv = String::from(
                "Account Number,Account Name,Account Type,Normal Balance,Total Debit,Total Credit,Net Debit,Net Credit\r\n",
            );
            for r in &tb.rows {
                csv.push_str(&format!(
                    "{},{},{},{},{},{},{},{}\r\n",
                    csv_text(&r.account_number),
                    csv_text(&r.account_name),
                    csv_text(&r.account_type),
                    csv_text(&r.normal_balance),
                    csv_num(&fmt_dec2(&r.total_debit)),
                    csv_num(&fmt_dec2(&r.total_credit)),
                    csv_num(&fmt_dec2(&r.net_debit)),
                    csv_num(&fmt_dec2(&r.net_credit)),
                ));
            }
            csv.push_str(&format!(
                ",TOTAL,,,{},{},,\r\n",
                csv_num(&fmt_dec2(&tb.total_debits)),
                csv_num(&fmt_dec2(&tb.total_credits)),
            ));
            files.push(("trial-balance.csv", csv.into_bytes()));
        }

        if req.include_profit_loss {
            let pnl = ReportService::profit_and_loss(ctx.workspace_id, from_date, to_date).await?;
            let mut csv = String::from("Section,Account Number,Account Name,Amount\r\n");
            for (section, rows) in [
                ("Revenue", &pnl.revenue),
                ("Cost of Revenue", &pnl.cost_of_revenue),
                ("Operating Expenses", &pnl.expenses),
                ("Other Income", &pnl.other_income),
                ("Other Expenses", &pnl.other_expenses),
            ] {
                for r in rows {
                    csv.push_str(&format!(
                        "{},{},{},{}\r\n",
                        csv_text(section),
                        csv_text(&r.account_number),
                        csv_text(&r.account_name),
                        csv_num(&fmt_dec2(&r.amount)),
                    ));
                }
            }
            csv.push_str(&format!(
                "Summary,,Total Revenue,{}\r\n",
                csv_num(&fmt_dec2(&pnl.total_revenue))
            ));
            csv.push_str(&format!(
                "Summary,,Total Cost of Revenue,{}\r\n",
                csv_num(&fmt_dec2(&pnl.total_cost_of_revenue))
            ));
            csv.push_str(&format!(
                "Summary,,Gross Profit,{}\r\n",
                csv_num(&fmt_dec2(&pnl.gross_profit))
            ));
            csv.push_str(&format!(
                "Summary,,Total Operating Expenses,{}\r\n",
                csv_num(&fmt_dec2(&pnl.total_expenses))
            ));
            csv.push_str(&format!(
                "Summary,,Operating Income,{}\r\n",
                csv_num(&fmt_dec2(&pnl.operating_income))
            ));
            csv.push_str(&format!(
                "Summary,,Net Other Income,{}\r\n",
                csv_num(&fmt_dec2(&pnl.net_other_income))
            ));
            csv.push_str(&format!(
                "Summary,,Net Income,{}\r\n",
                csv_num(&fmt_dec2(&pnl.net_income))
            ));
            files.push(("profit-loss.csv", csv.into_bytes()));
        }

        if req.include_balance_sheet {
            let bs = ReportService::balance_sheet(ctx.workspace_id, to_date).await?;
            let mut csv = String::from("Section,Account Number,Account Name,Amount\r\n");
            for (section, rows) in [
                ("Assets", &bs.assets),
                ("Liabilities", &bs.liabilities),
                ("Equity", &bs.equity),
            ] {
                for r in rows {
                    csv.push_str(&format!(
                        "{},{},{},{}\r\n",
                        csv_text(section),
                        csv_text(&r.account_number),
                        csv_text(&r.account_name),
                        csv_num(&fmt_dec2(&r.amount)),
                    ));
                }
            }
            csv.push_str(&format!(
                "Equity,,Current Period Earnings,{}\r\n",
                csv_num(&fmt_dec2(&bs.current_earnings))
            ));
            csv.push_str(&format!(
                "Summary,,Total Assets,{}\r\n",
                csv_num(&fmt_dec2(&bs.total_assets))
            ));
            csv.push_str(&format!(
                "Summary,,Total Liabilities,{}\r\n",
                csv_num(&fmt_dec2(&bs.total_liabilities))
            ));
            csv.push_str(&format!(
                "Summary,,Total Equity,{}\r\n",
                csv_num(&fmt_dec2(&bs.total_equity))
            ));
            csv.push_str(&format!(
                "Summary,,Total Liabilities & Equity,{}\r\n",
                csv_num(&fmt_dec2(&bs.liabilities_and_equity))
            ));
            files.push(("balance-sheet.csv", csv.into_bytes()));
        }

        if req.include_cash_flow {
            let cf = ReportService::cash_flow(ctx.workspace_id, from_date, to_date).await?;
            let mut csv = String::from("Section,Label,Amount\r\n");
            csv.push_str(&format!(
                "Operating,Net Income,{}\r\n",
                csv_num(&fmt_dec2(&cf.net_income))
            ));
            for (section, items) in [
                ("Operating", &cf.operating_items),
                ("Investing", &cf.investing_items),
                ("Financing", &cf.financing_items),
            ] {
                for item in items {
                    csv.push_str(&format!(
                        "{},{},{}\r\n",
                        csv_text(section),
                        csv_text(&item.label),
                        csv_num(&fmt_dec2(&item.amount)),
                    ));
                }
            }
            csv.push_str(&format!(
                "Summary,Operating Cash Flow,{}\r\n",
                csv_num(&fmt_dec2(&cf.operating_cash_flow))
            ));
            csv.push_str(&format!(
                "Summary,Investing Cash Flow,{}\r\n",
                csv_num(&fmt_dec2(&cf.investing_cash_flow))
            ));
            csv.push_str(&format!(
                "Summary,Financing Cash Flow,{}\r\n",
                csv_num(&fmt_dec2(&cf.financing_cash_flow))
            ));
            csv.push_str(&format!(
                "Summary,Net Change in Cash,{}\r\n",
                csv_num(&fmt_dec2(&cf.net_change_in_cash))
            ));
            csv.push_str(&format!(
                "Summary,Beginning Cash,{}\r\n",
                csv_num(&fmt_dec2(&cf.beginning_cash))
            ));
            csv.push_str(&format!(
                "Summary,Ending Cash,{}\r\n",
                csv_num(&fmt_dec2(&cf.ending_cash))
            ));
            files.push(("cash-flow.csv", csv.into_bytes()));
        }

        Ok(build_zip_archive(&files))
    }

    // -----------------------------------------------------------------------
    // Bank Transactions CSV Import
    // -----------------------------------------------------------------------

    pub async fn validate_bank_import_deterministic(
        ws_id: Uuid,
        req: &BankImportRequest,
    ) -> laravel::Result<BankImportValidationPlan> {
        let lookups = WorkspaceLookups::load(ws_id).await?;
        let mut header_errors = Vec::new();

        if let Err(e) = lookups.validate_postable_account(req.bank_account_id, "Bank account") {
            header_errors.push(e);
        }
        if let Err(e) = lookups.validate_postable_account(req.default_category_id, "Default category account") {
            header_errors.push(e);
        }
        if req.bank_account_id == req.default_category_id {
            header_errors.push("Bank account and default category account must be different".to_string());
        }

        let mut rows = Vec::with_capacity(req.rows.len());
        let mut classification_rows = Vec::new();
        let mut valid_count = 0usize;
        let mut invalid_count = 0usize;

        for row in &req.rows {
            let mut errors = header_errors.clone();

            let parsed_date = match parse_import_date(&row.date, &req.date_format) {
                Ok(d) => {
                    if let Err(err) = PeriodCloseService::assert_date_open(ws_id, d).await {
                        errors.push(err.to_string());
                    }
                    Some(d)
                }
                Err(e) => {
                    errors.push(e);
                    None
                }
            };

            let (normalized_amount, signed_amount) = match parse_import_decimal(&row.amount) {
                Ok(amt) => {
                    if amt.is_zero() {
                        errors.push("Amount must be non-zero".to_string());
                        (None, None)
                    } else {
                        let signed = if req.positive_is_inflow { amt } else { -amt };
                        (Some(fmt_dec2(&signed)), Some(signed))
                    }
                }
                Err(e) => {
                    errors.push(e);
                    (None, None)
                }
            };

            if row.description.trim().is_empty() {
                errors.push("Description is required".to_string());
            }

            if let Some(cat_id) = row.category_id {
                if let Err(e) = lookups.validate_postable_account(cat_id, "Row category account") {
                    errors.push(e);
                }
                if cat_id == req.bank_account_id {
                    errors.push("Row category account cannot be the same as the bank account".to_string());
                }
            }

            if let Err(e) = lookups.resolve_department(row.department.as_deref()) {
                errors.push(e);
            }
            if let Err(e) = lookups.resolve_location(row.location.as_deref()) {
                errors.push(e);
            }

            let valid = errors.is_empty();
            if valid {
                valid_count += 1;
            } else {
                invalid_count += 1;
            }

            if valid
                && row.category_id.is_none()
                && let (Some(entry_date), Some(signed)) = (parsed_date, &signed_amount)
            {
                let is_inflow = *signed > Decimal::from(0);
                let absolute = if is_inflow { signed.clone() } else { -signed.clone() };
                classification_rows.push(crate::accounting::BankImportClassificationRow {
                    row: row.row,
                    entry_date: entry_date.to_string(),
                    amount: fmt_dec2(&absolute),
                    is_inflow,
                    description: row.description.trim().to_string(),
                    reference: row
                        .reference
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    party: row
                        .party
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                });
            }

            rows.push(BankImportRowValidation {
                row: row.row,
                valid,
                normalized_date: parsed_date.map(|d| d.to_string()),
                normalized_amount,
                errors,
                category_suggestion: None,
            });
        }

        let accounts = lookups.accounts_by_id.values().cloned().collect();
        Ok(BankImportValidationPlan {
            result: BankImportValidationResult {
                rows,
                valid_count,
                invalid_count,
            },
            classification_rows,
            accounts,
        })
    }

    pub async fn commit_bank_import(
        ws_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        role: WorkspaceRole,
        req: &BankImportRequest,
    ) -> laravel::Result<BankImportCommitResult> {
        if !role.can_draft_journals() {
            return Err(laravel::Error::msg("Forbidden: role cannot import transactions"));
        }
        if req.post && !role.can_post_journals() {
            return Err(laravel::Error::msg("Forbidden: role cannot post imported transactions"));
        }

        let lookups = WorkspaceLookups::load(ws_id).await?;
        lookups
            .validate_postable_account(req.bank_account_id, "Bank account")
            .map_err(laravel::Error::msg)?;
        lookups
            .validate_postable_account(req.default_category_id, "Default category account")
            .map_err(laravel::Error::msg)?;
        if req.bank_account_id == req.default_category_id {
            return Err(laravel::Error::msg(
                "Bank account and default category account must be different",
            ));
        }

        // Serialize bank-import commits in a workspace so concurrent strong-reference
        // checks cannot both pass before either journal insert becomes visible.
        let _: Option<Uuid> = db::query!("SELECT id FROM workspaces WHERE id = {ws_id} FOR UPDATE")
            .scalar()
            .await?;

        let mut results = Vec::with_capacity(req.rows.len());
        let mut imported = 0usize;
        let mut failed = 0usize;
        let mut created_count = 0usize;
        let mut already_imported_count = 0usize;
        let mut duplicates_count = 0usize;
        let mut conflicts_count = 0usize;

        for row in &req.rows {
            db::query!("SAVEPOINT ledger_bank_import_row").statement().await?;

            let outcome: Result<BankImportRowSuccess, BankImportRowFailure> = async {
                let entry_date = parse_import_date(&row.date, &req.date_format)?;
                PeriodCloseService::assert_date_open(ws_id, entry_date)
                    .await
                    .map_err(|e| e.to_string())?;

                let raw_amount = parse_import_decimal(&row.amount)?;
                if raw_amount.is_zero() {
                    return Err(BankImportRowFailure::Error("Amount must be non-zero".to_string()));
                }
                let signed = if req.positive_is_inflow {
                    raw_amount
                } else {
                    -raw_amount
                };
                let signed_str = signed.to_string();
                let is_inflow = signed > Decimal::from(0);
                let abs_amount = if is_inflow { signed } else { -signed };

                let description = row.description.trim();
                if description.is_empty() {
                    return Err(BankImportRowFailure::Error("Description is required".to_string()));
                }

                let category_id = row.category_id.unwrap_or(req.default_category_id);
                lookups.validate_postable_account(category_id, "Row category account")?;
                if category_id == req.bank_account_id {
                    return Err(BankImportRowFailure::Error(
                        "Row category account cannot be the same as the bank account".to_string(),
                    ));
                }

                let dept_id = lookups.resolve_department(row.department.as_deref())?;
                let loc_id = lookups.resolve_location(row.location.as_deref())?;
                let party_id = lookups.resolve_party_optional(row.party.as_deref());

                let (tx_type, lines) = if is_inflow {
                    (
                        TransactionKind::PayIn,
                        vec![
                            JournalLineInput {
                                account_id: req.bank_account_id,
                                debit: abs_amount.clone(),
                                credit: Decimal::from(0),
                                description: Some(description.to_string()),
                                party_id,
                                tax_code_id: None,
                                dimension_id: dept_id,
                            },
                            JournalLineInput {
                                account_id: category_id,
                                debit: Decimal::from(0),
                                credit: abs_amount.clone(),
                                description: Some(description.to_string()),
                                party_id,
                                tax_code_id: None,
                                dimension_id: dept_id,
                            },
                        ],
                    )
                } else {
                    (
                        TransactionKind::PayOut,
                        vec![
                            JournalLineInput {
                                account_id: category_id,
                                debit: abs_amount.clone(),
                                credit: Decimal::from(0),
                                description: Some(description.to_string()),
                                party_id,
                                tax_code_id: None,
                                dimension_id: dept_id,
                            },
                            JournalLineInput {
                                account_id: req.bank_account_id,
                                debit: Decimal::from(0),
                                credit: abs_amount.clone(),
                                description: Some(description.to_string()),
                                party_id,
                                tax_code_id: None,
                                dimension_id: dept_id,
                            },
                        ],
                    )
                };

                let trimmed_ref = row
                    .reference
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let idem_key = import_idempotency_key(
                    "bank-import",
                    &(
                        ws_id,
                        req.bank_account_id,
                        row.row,
                        entry_date.to_string(),
                        signed_str,
                        description,
                        category_id,
                        trimmed_ref.as_deref(),
                        party_id,
                        dept_id,
                        loc_id,
                    ),
                );

                let strong_reference = trimmed_ref.as_deref().and_then(strong_bank_reference);
                let input = CreateJournalInput {
                    entry_date,
                    transaction_type: tx_type,
                    description: description.to_string(),
                    reference: trimmed_ref,
                    party_id,
                    currency_code: functional_currency.to_string(),
                    exchange_rate: None,
                    idempotency_key: Some(idem_key),
                    lines,
                };

                let exact_replay = JournalService::lookup_exact_journal_replay(ws_id, &input, false)
                    .await
                    .map_err(|e| e.to_string())?;

                let (journal, row_outcome) = if let Some(existing) = exact_replay {
                    (existing, BankImportRowOutcome::AlreadyImported)
                } else {
                    if let Some(reference) = strong_reference.as_deref() {
                        match find_bank_reference_match(
                            ws_id,
                            req.bank_account_id,
                            entry_date,
                            abs_amount.clone(),
                            is_inflow,
                            reference,
                        )
                        .await
                        .map_err(|e| e.to_string())?
                        {
                            BankReferenceMatch::Duplicate(existing) => {
                                return Ok(BankImportRowSuccess {
                                    journal_id: existing.journal_id,
                                    entry_number: existing.entry_number,
                                    status: existing.status,
                                    journal_reversed: false,
                                    outcome: BankImportRowOutcome::Duplicate,
                                });
                            }
                            BankReferenceMatch::Conflict {
                                existing,
                                mismatched_fields,
                            } => {
                                let details = conflict_details(existing.clone(), mismatched_fields.clone());
                                return Err(BankImportRowFailure::Conflict {
                                    message: details.message,
                                    existing,
                                    mismatched_fields,
                                });
                            }
                            BankReferenceMatch::None => {}
                        }
                    }

                    let created =
                        JournalService::create_journal(ws_id, functional_currency, actor_user_id, input, false)
                            .await
                            .map_err(|e| e.to_string())?;
                    (created, BankImportRowOutcome::Created)
                };

                let mut final_status = journal.header.status.clone();
                if row_outcome == BankImportRowOutcome::Created && journal.header.status == "draft" {
                    let jid = journal.header.id;
                    db::query!(
                        "UPDATE journal_headers SET source = 'import' WHERE workspace_id = {ws_id} AND id = {jid}"
                    )
                    .statement()
                    .await
                    .map_err(|e| e.to_string())?;

                    if let Some(lid) = loc_id {
                        db::query!(
                            "UPDATE journal_lines SET location_dimension_id = {lid}
                             WHERE workspace_id = {ws_id} AND journal_header_id = {jid}"
                        )
                        .statement()
                        .await
                        .map_err(|e| e.to_string())?;
                    }

                    if req.post {
                        JournalService::post_draft(ws_id, actor_user_id, jid)
                            .await
                            .map_err(|e| e.to_string())?;
                        final_status = "posted".to_string();
                    }
                }

                Ok(BankImportRowSuccess {
                    journal_id: journal.header.id,
                    entry_number: journal.header.entry_number,
                    status: final_status,
                    journal_reversed: journal.header.reversed_by_journal_id.is_some(),
                    outcome: row_outcome,
                })
            }
            .await;

            match outcome {
                Ok(success) => {
                    db::query!("RELEASE SAVEPOINT ledger_bank_import_row")
                        .statement()
                        .await?;
                    imported += 1;
                    match success.outcome {
                        BankImportRowOutcome::Created => created_count += 1,
                        BankImportRowOutcome::AlreadyImported => already_imported_count += 1,
                        BankImportRowOutcome::Duplicate => duplicates_count += 1,
                        BankImportRowOutcome::Conflict | BankImportRowOutcome::Failed => {}
                    }
                    let duplicate = if matches!(success.outcome, BankImportRowOutcome::Duplicate) {
                        Some(duplicate_details(
                            crate::accounting::bank_reference::BankReferenceExisting {
                                journal_id: success.journal_id,
                                entry_number: success.entry_number.clone(),
                                status: success.status.clone(),
                            },
                        ))
                    } else {
                        None
                    };
                    results.push(BankImportCommitRowResult {
                        row: row.row,
                        success: true,
                        outcome: success.outcome,
                        entry_number: Some(success.entry_number),
                        journal_id: Some(success.journal_id),
                        journal_status: Some(success.status),
                        journal_reversed: success.journal_reversed,
                        mutated: matches!(success.outcome, BankImportRowOutcome::Created),
                        warnings: Vec::new(),
                        duplicate,
                        conflict: None,
                        error: None,
                    });
                }
                Err(failure) => {
                    db::query!("ROLLBACK TO SAVEPOINT ledger_bank_import_row")
                        .statement()
                        .await?;
                    db::query!("RELEASE SAVEPOINT ledger_bank_import_row")
                        .statement()
                        .await?;
                    failed += 1;
                    let (message, conflict, outcome, entry_number, journal_id, journal_status) = match failure {
                        BankImportRowFailure::Error(message) => {
                            (message, None, BankImportRowOutcome::Failed, None, None, None)
                        }
                        BankImportRowFailure::Conflict {
                            message,
                            existing,
                            mismatched_fields,
                        } => {
                            conflicts_count += 1;
                            let details = conflict_details(existing.clone(), mismatched_fields);
                            (
                                message,
                                Some(details),
                                BankImportRowOutcome::Conflict,
                                Some(existing.entry_number),
                                Some(existing.journal_id),
                                Some(existing.status),
                            )
                        }
                    };
                    results.push(BankImportCommitRowResult {
                        row: row.row,
                        success: false,
                        outcome,
                        entry_number,
                        journal_id,
                        journal_status,
                        journal_reversed: false,
                        mutated: false,
                        warnings: Vec::new(),
                        duplicate: None,
                        conflict,
                        error: Some(message),
                    });
                }
            }
        }

        if imported > 0 {
            let meta = json!({
                "kind": "bank_csv",
                "imported": imported,
                "failed": failed,
                "created": created_count,
                "already_imported": already_imported_count,
                "duplicates": duplicates_count,
                "conflicts": conflicts_count,
                "posted": req.post,
                "bank_account_id": req.bank_account_id,
            });
            let log_id = laravel::str::uuid();
            db::query!(
                "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
                 VALUES ({log_id}, {ws_id}, {actor_user_id}, 'journal.batch_imported', 'workspace', {ws_id}, {meta}::jsonb)"
            )
            .statement()
            .await?;
        }

        Ok(BankImportCommitResult {
            imported,
            failed,
            created: created_count,
            already_imported: already_imported_count,
            duplicates: duplicates_count,
            conflicts: conflicts_count,
            total: req.rows.len(),
            results,
        })
    }

    // -----------------------------------------------------------------------
    // Journal Entries CSV Import
    // -----------------------------------------------------------------------

    fn group_journal_rows<'a>(rows: &'a [JournalImportRowInput]) -> Vec<(String, Vec<&'a JournalImportRowInput>)> {
        let mut order: Vec<String> = Vec::new();
        let mut by_ref: HashMap<String, Vec<&'a JournalImportRowInput>> = HashMap::new();
        for r in rows {
            let key = r.reference_number.trim().to_string();
            if !by_ref.contains_key(&key) {
                order.push(key.clone());
            }
            by_ref.entry(key).or_default().push(r);
        }
        order
            .into_iter()
            .map(|k| {
                let items = by_ref.remove(&k).unwrap_or_default();
                (k, items)
            })
            .collect()
    }

    pub async fn validate_journal_import(
        ws_id: Uuid,
        req: &JournalImportRequest,
    ) -> laravel::Result<JournalImportValidationResult> {
        let lookups = WorkspaceLookups::load(ws_id).await?;
        let grouped = Self::group_journal_rows(&req.rows);

        let mut groups = Vec::with_capacity(grouped.len());
        let mut valid_count = 0usize;
        let mut invalid_count = 0usize;

        for (ref_num, group_rows) in grouped {
            let mut errors = Vec::new();
            let mut lines = Vec::with_capacity(group_rows.len());
            let mut group_date: Option<Date> = None;
            let mut total_debit = Decimal::from(0);
            let mut total_credit = Decimal::from(0);

            if ref_num.is_empty() {
                errors.push("reference_number is required".to_string());
            }
            if group_rows.len() < 2 {
                errors.push("Journal entry must have at least 2 lines".to_string());
            }

            for r in &group_rows {
                match parse_import_date(&r.date, &req.date_format) {
                    Ok(d) => {
                        if let Some(prev) = group_date {
                            if prev != d {
                                errors.push(format!(
                                    "Row {}: date '{}' does not match group date '{}'",
                                    r.row, d, prev
                                ));
                            }
                        } else {
                            group_date = Some(d);
                        }
                    }
                    Err(e) => errors.push(format!("Row {}: {e}", r.row)),
                }

                let acct_opt =
                    match lookups.resolve_journal_account(r.category_number.as_deref(), r.category_name.as_deref()) {
                        Ok(a) => Some(a),
                        Err(e) => {
                            errors.push(format!("Row {}: {e}", r.row));
                            None
                        }
                    };

                let debit = match r.debit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(raw) => match parse_import_decimal(raw) {
                        Ok(v) if v < Decimal::from(0) => {
                            errors.push(format!("Row {}: debit must be non-negative", r.row));
                            Decimal::from(0)
                        }
                        Ok(v) => v,
                        Err(e) => {
                            errors.push(format!("Row {}: {e}", r.row));
                            Decimal::from(0)
                        }
                    },
                    None => Decimal::from(0),
                };

                let credit = match r.credit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(raw) => match parse_import_decimal(raw) {
                        Ok(v) if v < Decimal::from(0) => {
                            errors.push(format!("Row {}: credit must be non-negative", r.row));
                            Decimal::from(0)
                        }
                        Ok(v) => v,
                        Err(e) => {
                            errors.push(format!("Row {}: {e}", r.row));
                            Decimal::from(0)
                        }
                    },
                    None => Decimal::from(0),
                };

                if debit > Decimal::from(0) && credit > Decimal::from(0) {
                    errors.push(format!(
                        "Row {}: line cannot have both debit and credit greater than 0",
                        r.row
                    ));
                } else if debit.is_zero() && credit.is_zero() {
                    errors.push(format!(
                        "Row {}: line must have either debit or credit greater than 0",
                        r.row
                    ));
                }

                if let Err(e) = lookups.resolve_department(r.department.as_deref()) {
                    errors.push(format!("Row {}: {e}", r.row));
                }
                if let Err(e) = lookups.resolve_location(r.location.as_deref()) {
                    errors.push(format!("Row {}: {e}", r.row));
                }

                total_debit += debit.clone();
                total_credit += credit.clone();

                let line_desc = r
                    .description
                    .as_deref()
                    .or(r.memo.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);

                lines.push(JournalImportLineValidation {
                    row: r.row,
                    account_id: acct_opt.map(|a| a.id),
                    account_name: acct_opt.map(|a| a.name.clone()),
                    debit: fmt_dec2(&debit),
                    credit: fmt_dec2(&credit),
                    description: line_desc,
                });
            }

            if let Some(d) = group_date
                && let Err(err) = PeriodCloseService::assert_date_open(ws_id, d).await
            {
                errors.push(err.to_string());
            }

            if total_debit != total_credit {
                errors.push(format!(
                    "Unbalanced journal: total debit {} != total credit {}",
                    fmt_dec2(&total_debit),
                    fmt_dec2(&total_credit)
                ));
            } else if total_debit.is_zero() {
                errors.push("Journal total must be greater than 0".to_string());
            }

            let valid = errors.is_empty();
            if valid {
                valid_count += 1;
            } else {
                invalid_count += 1;
            }

            groups.push(JournalImportGroupValidation {
                reference_number: ref_num,
                entry_date: group_date.map(|d| d.to_string()),
                valid,
                total_debit: fmt_dec2(&total_debit),
                total_credit: fmt_dec2(&total_credit),
                errors,
                lines,
            });
        }

        Ok(JournalImportValidationResult {
            groups,
            valid_count,
            invalid_count,
        })
    }

    pub async fn commit_journal_import(
        ws_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        role: WorkspaceRole,
        req: &JournalImportRequest,
    ) -> laravel::Result<JournalImportCommitResult> {
        if !role.can_draft_journals() {
            return Err(laravel::Error::msg("Forbidden: role cannot import journals"));
        }
        if req.post && !role.can_post_journals() {
            return Err(laravel::Error::msg("Forbidden: role cannot post imported journals"));
        }

        let lookups = WorkspaceLookups::load(ws_id).await?;
        let grouped = Self::group_journal_rows(&req.rows);
        let total = grouped.len();

        let mut results = Vec::with_capacity(total);
        let mut imported = 0usize;
        let mut failed = 0usize;

        for (ref_num, group_rows) in grouped {
            db::query!("SAVEPOINT ledger_journal_import_group").statement().await?;

            let outcome: Result<String, String> = async {
                if ref_num.is_empty() {
                    return Err("reference_number is required".to_string());
                }
                if group_rows.len() < 2 {
                    return Err("Journal entry must have at least 2 lines".to_string());
                }

                let mut entry_date: Option<Date> = None;
                let mut total_debit = Decimal::from(0);
                let mut total_credit = Decimal::from(0);
                let mut line_inputs = Vec::with_capacity(group_rows.len());
                let mut line_locations: Vec<Option<Uuid>> = Vec::with_capacity(group_rows.len());
                let mut header_party: Option<Uuid> = None;
                let mut header_desc: Option<String> = None;

                for r in &group_rows {
                    let d = parse_import_date(&r.date, &req.date_format)?;
                    if let Some(prev) = entry_date {
                        if prev != d {
                            return Err(format!("Row {}: date '{d}' does not match group date '{prev}'", r.row));
                        }
                    } else {
                        entry_date = Some(d);
                    }

                    let acct =
                        lookups.resolve_journal_account(r.category_number.as_deref(), r.category_name.as_deref())?;

                    let debit = match r.debit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(raw) => {
                            let v = parse_import_decimal(raw)?;
                            if v < Decimal::from(0) {
                                return Err(format!("Row {}: debit must be non-negative", r.row));
                            }
                            v
                        }
                        None => Decimal::from(0),
                    };
                    let credit = match r.credit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(raw) => {
                            let v = parse_import_decimal(raw)?;
                            if v < Decimal::from(0) {
                                return Err(format!("Row {}: credit must be non-negative", r.row));
                            }
                            v
                        }
                        None => Decimal::from(0),
                    };

                    if debit > Decimal::from(0) && credit > Decimal::from(0) {
                        return Err(format!("Row {}: line cannot have both debit and credit", r.row));
                    }
                    if debit.is_zero() && credit.is_zero() {
                        return Err(format!("Row {}: line must have debit or credit > 0", r.row));
                    }

                    let dept_id = lookups.resolve_department(r.department.as_deref())?;
                    let loc_id = lookups.resolve_location(r.location.as_deref())?;
                    let line_party = lookups.resolve_party_optional(r.party.as_deref());
                    if header_party.is_none() {
                        header_party = line_party;
                    }

                    let line_desc = r
                        .description
                        .as_deref()
                        .or(r.memo.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if header_desc.is_none() {
                        header_desc = r
                            .memo
                            .as_deref()
                            .or(r.description.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                    }

                    total_debit += debit.clone();
                    total_credit += credit.clone();
                    line_locations.push(loc_id);
                    line_inputs.push(JournalLineInput {
                        account_id: acct.id,
                        debit,
                        credit,
                        description: line_desc,
                        party_id: line_party,
                        tax_code_id: None,
                        dimension_id: dept_id,
                    });
                }

                let entry_date = entry_date.ok_or_else(|| "Date is required".to_string())?;
                PeriodCloseService::assert_date_open(ws_id, entry_date)
                    .await
                    .map_err(|e| e.to_string())?;

                if total_debit != total_credit || total_debit.is_zero() {
                    return Err(format!(
                        "Unbalanced journal: total debit {} != total credit {}",
                        fmt_dec2(&total_debit),
                        fmt_dec2(&total_credit)
                    ));
                }

                let idem_key = import_idempotency_key(
                    "journal-import",
                    &(ws_id, &ref_num, entry_date.to_string(), &line_inputs, &line_locations),
                );

                let created = JournalService::create_journal(
                    ws_id,
                    functional_currency,
                    actor_user_id,
                    CreateJournalInput {
                        entry_date,
                        transaction_type: TransactionKind::Journal,
                        description: header_desc.unwrap_or_else(|| format!("Imported journal {ref_num}")),
                        reference: Some(ref_num.clone()),
                        party_id: header_party,
                        currency_code: functional_currency.to_string(),
                        exchange_rate: None,
                        idempotency_key: Some(idem_key),
                        lines: line_inputs,
                    },
                    false,
                )
                .await
                .map_err(|e| e.to_string())?;

                if created.header.status == "draft" {
                    let jid = created.header.id;
                    db::query!(
                        "UPDATE journal_headers SET source = 'import' WHERE workspace_id = {ws_id} AND id = {jid}"
                    )
                    .statement()
                    .await
                    .map_err(|e| e.to_string())?;

                    if line_locations.iter().any(Option::is_some) {
                        let inserted: Vec<LineIdNumberRow> = db::query!(
                            "SELECT id, line_number FROM journal_lines
                             WHERE workspace_id = {ws_id} AND journal_header_id = {jid}
                             ORDER BY line_number ASC"
                        )
                        .select_as()
                        .await
                        .map_err(|e| e.to_string())?;

                        for (row_meta, loc_opt) in inserted.into_iter().zip(line_locations) {
                            if let Some(lid) = loc_opt {
                                let line_id = row_meta.id;
                                let _ = row_meta.line_number;
                                db::query!(
                                    "UPDATE journal_lines SET location_dimension_id = {lid}
                                     WHERE workspace_id = {ws_id} AND id = {line_id}"
                                )
                                .statement()
                                .await
                                .map_err(|e| e.to_string())?;
                            }
                        }
                    }

                    if req.post {
                        JournalService::post_draft(ws_id, actor_user_id, jid)
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                }

                Ok(created.header.entry_number)
            }
            .await;

            match outcome {
                Ok(entry_number) => {
                    db::query!("RELEASE SAVEPOINT ledger_journal_import_group")
                        .statement()
                        .await?;
                    imported += 1;
                    results.push(JournalImportCommitGroupResult {
                        reference_number: ref_num,
                        success: true,
                        entry_number: Some(entry_number),
                        error: None,
                    });
                }
                Err(msg) => {
                    db::query!("ROLLBACK TO SAVEPOINT ledger_journal_import_group")
                        .statement()
                        .await?;
                    db::query!("RELEASE SAVEPOINT ledger_journal_import_group")
                        .statement()
                        .await?;
                    failed += 1;
                    results.push(JournalImportCommitGroupResult {
                        reference_number: ref_num,
                        success: false,
                        entry_number: None,
                        error: Some(msg),
                    });
                }
            }
        }

        if imported > 0 {
            let meta = json!({
                "kind": "journal_csv",
                "imported": imported,
                "failed": failed,
                "posted": req.post,
            });
            let log_id = laravel::str::uuid();
            db::query!(
                "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
                 VALUES ({log_id}, {ws_id}, {actor_user_id}, 'journal.batch_imported', 'workspace', {ws_id}, {meta}::jsonb)"
            )
            .statement()
            .await?;
        }

        Ok(JournalImportCommitResult {
            imported,
            failed,
            total,
            results,
        })
    }
}
