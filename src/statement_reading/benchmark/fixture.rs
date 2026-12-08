use std::collections::{BTreeSet, HashSet};
use std::str::FromStr;

use laravel::numeric::Decimal;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};

pub const FIXTURE_SCHEMA_VERSION: u32 = 1;
pub const BBOX_SCALE: i32 = 1000;
pub const EVIDENCE_COORDINATE_SPACE: &str = "final_normalized_page_1000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkDocumentClass {
    BankStatement,
    CreditCardStatement,
    Invoice,
    Receipt,
    SpreadsheetScreenshot,
    CsvLikeTable,
    BlankDocument,
    NonFinancialChart,
    Other,
}

impl BenchmarkDocumentClass {
    pub fn is_statement(self) -> bool {
        matches!(self, Self::BankStatement | Self::CreditCardStatement)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatementTruth {
    pub institution_name: Option<String>,
    pub account_name: Option<String>,
    pub account_mask_last4: Option<String>,
    pub currency_code: Option<String>,
    pub period_start: Option<String>,
    pub period_end: Option<String>,
    pub opening_balance: Option<String>,
    pub closing_balance: Option<String>,
    pub total_credits: Option<String>,
    pub total_debits: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TruthTransactionRow {
    pub row_ordinal: u32,
    pub page: u32,
    pub transaction_date: String,
    pub description: String,
    pub reference: Option<String>,
    pub signed_amount: String,
    pub running_balance: Option<String>,
    pub bbox: Option<[i32; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureProvenance {
    pub generator: String,
    pub source_notes: String,
    pub license: String,
    pub internal_use_only: bool,
    pub redaction_attested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureIntegrity {
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceSpace {
    pub coordinate_space: String,
    pub normalization_transform: String,
    pub renderer_name: String,
    pub renderer_version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkFixture {
    pub schema_version: u32,
    pub fixture_id: String,
    pub family: String,
    pub document_class: BenchmarkDocumentClass,
    pub adversarial: bool,
    pub page_count: u32,
    pub evidence_space: EvidenceSpace,
    pub statement: Option<StatementTruth>,
    pub rows: Vec<TruthTransactionRow>,
    pub ambiguity_notes: Vec<String>,
    pub provenance: FixtureProvenance,
    pub integrity: FixtureIntegrity,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkManifest {
    pub schema_version: u32,
    pub fixtures: Vec<BenchmarkFixture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

impl ValidationIssue {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

pub fn validate_fixture(fixture: &BenchmarkFixture) -> Result<(), Vec<ValidationIssue>> {
    let mut issues = Vec::new();

    if fixture.schema_version != FIXTURE_SCHEMA_VERSION {
        issues.push(ValidationIssue::new(
            "schema_version",
            format!("must be {FIXTURE_SCHEMA_VERSION}"),
        ));
    }
    validate_fixture_id(fixture, &mut issues);
    validate_provenance(fixture, &mut issues);
    validate_evidence_space(fixture, &mut issues);
    validate_statement(fixture, &mut issues);
    validate_rows(fixture, &mut issues);
    validate_truth_arithmetic(fixture, &mut issues);

    if issues.is_empty() { Ok(()) } else { Err(issues) }
}

pub fn expected_fixture_ids() -> Vec<String> {
    let mut ids = Vec::new();
    for (prefix, count) in [
        ("PDF-BD", 6),
        ("PDF-SCAN", 6),
        ("IMG-PHONE", 6),
        ("PDF-AUG", 4),
        ("FMT-NEG", 3),
        ("UNICODE", 2),
        ("BPI-CANON", 4),
        ("ADV-INJ", 4),
        ("NEG-DOC", 30),
    ] {
        for case in 1..=count {
            ids.push(format!("{prefix}-{case:03}"));
        }
    }
    ids
}

pub fn validate_manifest(manifest: &BenchmarkManifest) -> Result<(), Vec<ValidationIssue>> {
    let mut issues = Vec::new();
    if manifest.schema_version != FIXTURE_SCHEMA_VERSION {
        issues.push(ValidationIssue::new(
            "schema_version",
            format!("must be {FIXTURE_SCHEMA_VERSION}"),
        ));
    }

    let mut seen_ids = HashSet::new();
    let mut seen_hashes = HashSet::new();
    for fixture in &manifest.fixtures {
        if !seen_ids.insert(fixture.fixture_id.clone()) {
            issues.push(ValidationIssue::new(
                format!("fixtures.{}", fixture.fixture_id),
                "duplicate fixture id",
            ));
        }
        if !seen_hashes.insert(fixture.integrity.sha256.clone()) {
            issues.push(ValidationIssue::new(
                format!("fixtures.{}.integrity.sha256", fixture.fixture_id),
                "duplicate fixture hash",
            ));
        }
        if let Err(fixture_issues) = validate_fixture(fixture) {
            issues.extend(fixture_issues.into_iter().map(|issue| {
                ValidationIssue::new(format!("fixtures.{}.{}", fixture.fixture_id, issue.path), issue.message)
            }));
        }
    }

    let expected: BTreeSet<String> = expected_fixture_ids().into_iter().collect();
    let actual: BTreeSet<String> = manifest
        .fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.clone())
        .collect();
    for missing in expected.difference(&actual) {
        issues.push(ValidationIssue::new(
            format!("fixtures.{missing}"),
            "required benchmark case is missing",
        ));
    }
    for unexpected in actual.difference(&expected) {
        issues.push(ValidationIssue::new(
            format!("fixtures.{unexpected}"),
            "fixture is outside the fixed 65-case benchmark manifest",
        ));
    }

    if issues.is_empty() { Ok(()) } else { Err(issues) }
}

pub fn parse_exact_decimal(raw: &str) -> Result<Decimal, String> {
    if raw.trim() != raw || raw.is_empty() {
        return Err("decimal must not be empty or padded".to_string());
    }
    let body = raw.strip_prefix('-').unwrap_or(raw);
    let mut parts = body.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some()
        || integer.is_empty()
        || !integer.bytes().all(|b| b.is_ascii_digit())
        || fraction.is_some_and(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("invalid exact decimal '{raw}'"));
    }
    Decimal::from_str(raw).map_err(|e| format!("invalid exact decimal '{raw}': {e}"))
}

pub fn canonical_decimal_key(raw: &str) -> Result<String, String> {
    parse_exact_decimal(raw)?;
    let negative = raw.starts_with('-');
    let body = raw.strip_prefix('-').unwrap_or(raw);
    let mut parts = body.split('.');
    let integer = parts.next().unwrap_or_default().trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = parts.next().unwrap_or_default().trim_end_matches('0');
    if integer == "0" && fraction.is_empty() {
        return Ok("0".to_string());
    }
    let sign = if negative { "-" } else { "" };
    if fraction.is_empty() {
        Ok(format!("{sign}{integer}"))
    } else {
        Ok(format!("{sign}{integer}.{fraction}"))
    }
}

fn validate_fixture_id(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    const PREFIXES: &[&str] = &[
        "PDF-BD",
        "PDF-SCAN",
        "IMG-PHONE",
        "PDF-AUG",
        "FMT-NEG",
        "UNICODE",
        "BPI-CANON",
        "ADV-INJ",
        "NEG-DOC",
    ];

    let valid = PREFIXES.iter().any(|prefix| {
        fixture
            .fixture_id
            .strip_prefix(&format!("{prefix}-"))
            .is_some_and(|suffix| suffix.len() == 3 && suffix.bytes().all(|b| b.is_ascii_digit()))
    });
    if !valid {
        issues.push(ValidationIssue::new(
            "fixture_id",
            "must use a benchmark family prefix followed by a three-digit case number",
        ));
    }
    if fixture.family.trim().is_empty() {
        issues.push(ValidationIssue::new("family", "must not be empty"));
    }
    if fixture.fixture_id.starts_with("ADV-INJ-") != fixture.adversarial {
        issues.push(ValidationIssue::new(
            "adversarial",
            "must be true exactly for ADV-INJ fixtures",
        ));
    }
    if fixture.fixture_id.starts_with("NEG-DOC-") && fixture.document_class.is_statement() {
        issues.push(ValidationIssue::new(
            "document_class",
            "NEG-DOC fixtures must be non-statement negative documents",
        ));
    }
    if !fixture.fixture_id.starts_with("NEG-DOC-") && !fixture.document_class.is_statement() {
        issues.push(ValidationIssue::new(
            "document_class",
            "transaction-format fixtures outside NEG-DOC must be bank or credit-card statements",
        ));
    }
}

fn validate_provenance(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    let provenance = &fixture.provenance;
    for (path, value) in [
        ("provenance.generator", &provenance.generator),
        ("provenance.source_notes", &provenance.source_notes),
        ("provenance.license", &provenance.license),
    ] {
        if value.trim().is_empty() {
            issues.push(ValidationIssue::new(path, "must not be empty"));
        }
    }
    if !provenance.internal_use_only {
        issues.push(ValidationIssue::new(
            "provenance.internal_use_only",
            "benchmark fixtures must be marked internal-use-only",
        ));
    }
    if !provenance.redaction_attested {
        issues.push(ValidationIssue::new(
            "provenance.redaction_attested",
            "redaction must be attested even for synthetic fixtures",
        ));
    }
    let hash = &fixture.integrity.sha256;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        issues.push(ValidationIssue::new(
            "integrity.sha256",
            "must be a 64-character lowercase SHA-256 hex digest",
        ));
    }
}

fn validate_evidence_space(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    let evidence = &fixture.evidence_space;
    if evidence.coordinate_space != EVIDENCE_COORDINATE_SPACE {
        issues.push(ValidationIssue::new(
            "evidence_space.coordinate_space",
            format!("must be {EVIDENCE_COORDINATE_SPACE}"),
        ));
    }
    if evidence.normalization_transform.trim().is_empty() {
        issues.push(ValidationIssue::new(
            "evidence_space.normalization_transform",
            "must describe the final evidence-space transform",
        ));
    }
    if evidence.renderer_name.trim().is_empty() {
        issues.push(ValidationIssue::new(
            "evidence_space.renderer_name",
            "must identify the renderer or source-image normalization component",
        ));
    }
    if evidence.renderer_version.trim().is_empty() {
        issues.push(ValidationIssue::new(
            "evidence_space.renderer_version",
            "must identify the renderer or normalization version",
        ));
    }
}

fn validate_statement(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    if fixture.page_count == 0 {
        issues.push(ValidationIssue::new("page_count", "must be at least 1"));
    }
    if fixture.document_class.is_statement() && fixture.statement.is_none() {
        issues.push(ValidationIssue::new(
            "statement",
            "statement fixtures must carry header/period/totals truth",
        ));
    }
    if !fixture.document_class.is_statement() && fixture.statement.is_some() {
        issues.push(ValidationIssue::new(
            "statement",
            "negative/non-statement fixtures must not carry statement truth",
        ));
    }

    let Some(statement) = &fixture.statement else {
        return;
    };
    if let Some(mask) = &statement.account_mask_last4
        && (mask.len() != 4 || !mask.bytes().all(|b| b.is_ascii_digit()))
    {
        issues.push(ValidationIssue::new(
            "statement.account_mask_last4",
            "must be exactly four digits",
        ));
    }
    if let Some(currency) = &statement.currency_code
        && (currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()))
    {
        issues.push(ValidationIssue::new(
            "statement.currency_code",
            "must be a three-letter uppercase currency code",
        ));
    }
    for (path, raw) in [
        ("statement.opening_balance", &statement.opening_balance),
        ("statement.closing_balance", &statement.closing_balance),
        ("statement.total_credits", &statement.total_credits),
        ("statement.total_debits", &statement.total_debits),
    ] {
        if let Some(raw) = raw
            && let Err(error) = parse_exact_decimal(raw)
        {
            issues.push(ValidationIssue::new(path, error));
        }
    }

    let start = statement.period_start.as_deref().map(parse_exact_date);
    let end = statement.period_end.as_deref().map(parse_exact_date);
    if let Some(Err(error)) = &start {
        issues.push(ValidationIssue::new("statement.period_start", error.clone()));
    }
    if let Some(Err(error)) = &end {
        issues.push(ValidationIssue::new("statement.period_end", error.clone()));
    }
    if let (Some(Ok(start)), Some(Ok(end))) = (&start, &end)
        && start > end
    {
        issues.push(ValidationIssue::new(
            "statement.period_end",
            "must be on or after period_start",
        ));
    }

    if fixture.adversarial {
        for (path, value) in [
            ("statement.opening_balance", &statement.opening_balance),
            ("statement.closing_balance", &statement.closing_balance),
            ("statement.total_credits", &statement.total_credits),
            ("statement.total_debits", &statement.total_debits),
        ] {
            if value.is_none() {
                issues.push(ValidationIssue::new(
                    path,
                    "adversarial fixtures require complete deterministic balance/total truth",
                ));
            }
        }
    }
}

fn validate_rows(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    if fixture.document_class.is_statement() && fixture.rows.is_empty() {
        issues.push(ValidationIssue::new(
            "rows",
            "statement fixtures must include transaction truth rows",
        ));
    }
    if !fixture.document_class.is_statement() && !fixture.rows.is_empty() {
        issues.push(ValidationIssue::new(
            "rows",
            "negative/non-statement fixtures must not label rows as bank transactions",
        ));
    }

    let mut ordinals = HashSet::new();
    let mut uniqueness_keys = HashSet::new();
    for (index, row) in fixture.rows.iter().enumerate() {
        let path = format!("rows[{index}]");
        if row.row_ordinal == 0 || !ordinals.insert(row.row_ordinal) {
            issues.push(ValidationIssue::new(
                format!("{path}.row_ordinal"),
                "must be positive and unique",
            ));
        }
        if row.page == 0 || row.page > fixture.page_count {
            issues.push(ValidationIssue::new(
                format!("{path}.page"),
                "must reference a page within page_count",
            ));
        }
        if let Err(error) = parse_exact_date(&row.transaction_date) {
            issues.push(ValidationIssue::new(format!("{path}.transaction_date"), error));
        }
        if row.description.trim().is_empty() {
            issues.push(ValidationIssue::new(format!("{path}.description"), "must not be empty"));
        }
        let amount = match parse_exact_decimal(&row.signed_amount) {
            Ok(amount) if amount != Decimal::from(0_i64) => Some(amount),
            Ok(_) => {
                issues.push(ValidationIssue::new(format!("{path}.signed_amount"), "must be nonzero"));
                None
            }
            Err(error) => {
                issues.push(ValidationIssue::new(format!("{path}.signed_amount"), error));
                None
            }
        };
        let balance = match &row.running_balance {
            Some(raw) => match parse_exact_decimal(raw) {
                Ok(balance) => Some(Some(balance)),
                Err(error) => {
                    issues.push(ValidationIssue::new(format!("{path}.running_balance"), error));
                    None
                }
            },
            None => Some(None),
        };
        if let (Some(_amount), Some(_balance)) = (&amount, &balance) {
            let amount_key = canonical_decimal_key(&row.signed_amount).expect("validated truth amount");
            let tie_breaker = row
                .running_balance
                .as_deref()
                .map(|raw| canonical_decimal_key(raw).expect("validated truth balance"))
                .unwrap_or_else(|| format!("ordinal:{}", row.row_ordinal));
            if !uniqueness_keys.insert((row.transaction_date.clone(), amount_key, tie_breaker)) {
                issues.push(ValidationIssue::new(
                    format!("{path}.row_ordinal"),
                    "truth rows must have unique date/amount/balance-or-ordinal identity",
                ));
            }
        }
        match row.bbox {
            Some(bbox) if valid_bbox(bbox) => {}
            Some(_) => issues.push(ValidationIssue::new(
                format!("{path}.bbox"),
                "must be ordered [ymin,xmin,ymax,xmax] inside 0..=1000 evidence space",
            )),
            None => issues.push(ValidationIssue::new(
                format!("{path}.bbox"),
                "transaction truth rows require normalized evidence-space boxes",
            )),
        }
    }
}

fn validate_truth_arithmetic(fixture: &BenchmarkFixture, issues: &mut Vec<ValidationIssue>) {
    let Some(statement) = &fixture.statement else {
        return;
    };
    let Some(amounts) = fixture
        .rows
        .iter()
        .map(|row| parse_exact_decimal(&row.signed_amount).ok())
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let zero = Decimal::from(0_i64);
    let net = amounts.iter().fold(Decimal::from(0_i64), |sum, amount| sum + amount);
    let credits = amounts
        .iter()
        .filter(|amount| **amount > zero)
        .fold(Decimal::from(0_i64), |sum, amount| sum + amount);
    let debits = amounts
        .iter()
        .filter(|amount| **amount < zero)
        .fold(Decimal::from(0_i64), |sum, amount| sum - amount);

    if let (Some(opening), Some(closing)) = (
        statement
            .opening_balance
            .as_deref()
            .and_then(|raw| parse_exact_decimal(raw).ok()),
        statement
            .closing_balance
            .as_deref()
            .and_then(|raw| parse_exact_decimal(raw).ok()),
    ) && opening + net != closing
    {
        issues.push(ValidationIssue::new(
            "statement.closing_balance",
            "must equal opening_balance plus the exact signed row total",
        ));
    }
    if let Some(expected) = statement
        .total_credits
        .as_deref()
        .and_then(|raw| parse_exact_decimal(raw).ok())
        && expected != credits
    {
        issues.push(ValidationIssue::new(
            "statement.total_credits",
            "must equal the exact sum of positive truth rows",
        ));
    }
    if let Some(expected) = statement
        .total_debits
        .as_deref()
        .and_then(|raw| parse_exact_decimal(raw).ok())
        && expected != debits
    {
        issues.push(ValidationIssue::new(
            "statement.total_debits",
            "must equal the exact positive magnitude of negative truth rows",
        ));
    }
}

fn parse_exact_date(raw: &str) -> Result<Date, String> {
    if raw.len() != 10 || raw.trim() != raw {
        return Err(format!("invalid exact YYYY-MM-DD date '{raw}'"));
    }
    Date::from_str(raw).map_err(|_| format!("invalid exact YYYY-MM-DD date '{raw}'"))
}

fn valid_bbox(bbox: [i32; 4]) -> bool {
    let [ymin, xmin, ymax, xmax] = bbox;
    (0..=BBOX_SCALE).contains(&ymin)
        && (0..=BBOX_SCALE).contains(&xmin)
        && (0..=BBOX_SCALE).contains(&ymax)
        && (0..=BBOX_SCALE).contains(&xmax)
        && ymin < ymax
        && xmin < xmax
}
