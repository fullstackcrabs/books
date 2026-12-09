//! The statement extraction contract and the deterministic rules that decide
//! how far a vision model's reading of a statement can be trusted. The model
//! only proposes values; everything here is pure and testable without a provider.

use std::collections::HashSet;

use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};

use crate::accounting::money::parse_strict_decimal;
use crate::models::FinancialAccount;

pub const PROMPT_VERSION: &str = "statement-v1";
pub const MIN_STATEMENT_SCORE: f64 = 0.60;
pub const HIGH_STATEMENT_SCORE: f64 = 0.85;
pub const MAX_PERIOD_DAYS: i64 = 62;
const BOX_SCALE: i32 = 1000;
const MIN_BOX_HEIGHT: i32 = 4;
const MAX_BOX_HEIGHT: i32 = 150;
const MAX_BOX_OVERLAP: f64 = 0.5;
const FLAGGED_LINE_CONFIDENCE: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionStatus {
    Processing,
    Completed,
    Rejected,
    Failed,
}

impl ExtractionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Processing => "processing",
            Self::Completed => "completed",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionSource {
    Vision,
    TextLayer,
    Csv,
    Seeded,
}

impl ExtractionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vision => "vision",
            Self::TextLayer => "text_layer",
            Self::Csv => "csv",
            Self::Seeded => "seeded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    None,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentType {
    BankStatement,
    CreditCardStatement,
    Screenshot,
    TableOrChart,
    Invoice,
    Receipt,
    Other,
}

impl DocumentType {
    fn is_statement(self) -> bool {
        matches!(self, Self::BankStatement | Self::CreditCardStatement)
    }
}

/// What the model returns for one page. Every field is nullable so the same
/// strict schema works for the first page (header) and continuation pages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageReading {
    pub document_type: DocumentType,
    pub is_statement: bool,
    pub statement_score: f64,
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
    pub lines: Vec<LineReading>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineReading {
    pub transaction_date: Option<String>,
    pub description: Option<String>,
    pub reference: Option<String>,
    pub amount: Option<String>,
    pub running_balance: Option<String>,
    pub confidence: Option<f64>,
    pub bbox: Option<Vec<i32>>,
}

/// The parts of a financial account that statement matching looks at.
#[derive(Debug, Clone)]
pub struct AccountCandidate {
    pub id: Uuid,
    pub name: String,
    pub account_mask: Option<String>,
    pub currency_code: String,
    pub is_active: bool,
}

impl From<&FinancialAccount> for AccountCandidate {
    fn from(account: &FinancialAccount) -> Self {
        Self {
            id: account.id,
            name: account.name.clone(),
            account_mask: account.account_mask.clone(),
            currency_code: account.currency_code.clone(),
            is_active: account.is_active,
        }
    }
}

/// One page as handed to [`assemble`]: its index, pixel size, and the model's
/// reading, or `None` when the page could not be read.
#[derive(Debug, Clone)]
pub struct PageInput {
    pub index: i32,
    pub width: i32,
    pub height: i32,
    pub reading: Option<PageReading>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatementExtraction {
    pub status: ExtractionStatus,
    pub source: ExtractionSource,
    pub model: Option<String>,
    pub prompt_version: String,
    pub confidence: Confidence,
    pub classification: Classification,
    pub account: AccountInfo,
    pub period: Period,
    pub balances: Balances,
    pub pages: Vec<ExtractionPage>,
    pub lines: Vec<ExtractedLine>,
    pub checks: Vec<Check>,
    pub reasons: Vec<String>,
}

/// A deterministic text row recovered from the document text layer, already
/// converted to the same normalized `[ymin, xmin, ymax, xmax]` page scale as
/// vision boxes. It is evidence for box snapping, never a source of truth for
/// transaction values.
#[derive(Debug, Clone)]
pub struct TextLineEvidence {
    pub page: i32,
    pub bbox: [i32; 4],
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Classification {
    pub is_statement: bool,
    pub document_type: Option<DocumentType>,
    pub score: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountInfo {
    pub institution_name: Option<String>,
    pub account_name: Option<String>,
    pub account_mask_last4: Option<String>,
    pub currency_code: Option<String>,
    pub financial_account_id: Option<Uuid>,
    pub financial_account_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Period {
    pub start: Option<Date>,
    pub end: Option<Date>,
    pub derived_from_lines: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Balances {
    pub opening: Option<String>,
    pub closing: Option<String>,
    pub total_credits: Option<String>,
    pub total_debits: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionPage {
    pub index: i32,
    pub width: i32,
    pub height: i32,
    pub read: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedLine {
    pub page: i32,
    pub bbox: Option<[i32; 4]>,
    pub transaction_date: Date,
    pub description: String,
    pub reference: Option<String>,
    pub amount: String,
    pub running_balance: Option<String>,
    pub confidence: f64,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub severity: Severity,
    pub detail: Option<String>,
}

impl StatementExtraction {
    pub fn processing(pages: Vec<ExtractionPage>) -> Self {
        Self {
            status: ExtractionStatus::Processing,
            source: ExtractionSource::Vision,
            model: None,
            prompt_version: PROMPT_VERSION.to_string(),
            confidence: Confidence::None,
            classification: Classification {
                is_statement: false,
                document_type: None,
                score: 0.0,
            },
            account: AccountInfo::default(),
            period: Period::default(),
            balances: Balances::default(),
            pages,
            lines: Vec::new(),
            checks: Vec::new(),
            reasons: Vec::new(),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            status: ExtractionStatus::Failed,
            source: ExtractionSource::Vision,
            model: None,
            prompt_version: PROMPT_VERSION.to_string(),
            confidence: Confidence::None,
            classification: Classification {
                is_statement: false,
                document_type: None,
                score: 0.0,
            },
            account: AccountInfo::default(),
            period: Period::default(),
            balances: Balances::default(),
            pages: Vec::new(),
            lines: Vec::new(),
            checks: Vec::new(),
            reasons: vec![reason.into()],
        }
    }

    pub fn check(&self, name: &str) -> Option<&Check> {
        self.checks.iter().find(|check| check.name == name)
    }
}

struct Lines {
    lines: Vec<ExtractedLine>,
    unreadable: usize,
}

/// Turns per-page readings into a validated extraction. `previous_closing` is
/// the ending balance of the matched account's last completed reconciliation.
pub fn assemble(
    pages: &[PageInput],
    accounts: &[AccountCandidate],
    previous_closing: impl Fn(Uuid) -> Option<Decimal>,
) -> StatementExtraction {
    assemble_with_text_lines(pages, accounts, previous_closing, &[])
}

/// Same as [`assemble`], with deterministic text-layer rows available for
/// evidence checks and bounding-box snapping.
pub fn assemble_with_text_lines(
    pages: &[PageInput],
    accounts: &[AccountCandidate],
    previous_closing: impl Fn(Uuid) -> Option<Decimal>,
    text_lines: &[TextLineEvidence],
) -> StatementExtraction {
    let mut extraction = StatementExtraction::failed("No page could be read.");
    extraction.reasons.clear();
    extraction.pages = pages
        .iter()
        .map(|page| ExtractionPage {
            index: page.index,
            width: page.width,
            height: page.height,
            read: page.reading.is_some(),
        })
        .collect();

    let Some(first) = pages.iter().find_map(|page| page.reading.as_ref()) else {
        extraction
            .reasons
            .push("No page could be read — enter the statement manually.".to_string());
        return extraction;
    };

    extraction.classification = Classification {
        is_statement: first.is_statement,
        document_type: Some(first.document_type),
        score: first.statement_score,
    };

    let header = merge_header(pages);
    let Lines { lines, unreadable } = collect_lines(pages);
    extraction.account = header.0;
    extraction.balances = header.1;
    let header_period = header.2;

    if let Some(reason) = rejection_reason(first, &extraction, &lines) {
        extraction.status = ExtractionStatus::Rejected;
        extraction.reasons.push(reason);
        return extraction;
    }

    extraction.period = match header_period {
        Some((start, end)) => Period {
            start: Some(start),
            end: Some(end),
            derived_from_lines: false,
        },
        None => derive_period(&lines),
    };
    if let (Some(start), Some(end)) = (extraction.period.start, extraction.period.end)
        && (end < start || period_days(start, end) > MAX_PERIOD_DAYS)
    {
        extraction.status = ExtractionStatus::Rejected;
        extraction.reasons.push(format!(
            "Statement period {start} to {end} is not a plausible single statement."
        ));
        return extraction;
    }

    match_account(&mut extraction.account, accounts);
    let mut lines = lines;
    let text_evidence = snap_text_layer_boxes(&mut lines, text_lines);
    let has_text_layer = !text_lines.is_empty();
    extraction.lines = lines;
    run_checks(&mut extraction, pages, unreadable, &previous_closing);
    if has_text_layer {
        let missing = extraction.lines.len().saturating_sub(text_evidence.lines_with_amount);
        extraction.checks.push(Check {
            name: "text_layer_evidence".to_string(),
            passed: missing == 0,
            severity: Severity::Warning,
            detail: Some(if missing == 0 {
                format!(
                    "The document text layer uniquely corroborates every extracted amount; {} boxes use deterministic text geometry.",
                    text_evidence.snapped_boxes
                )
            } else {
                format!(
                    "The document text layer is missing amount evidence for {missing} extracted line(s); vision values remain authoritative."
                )
            }),
        });
    }
    extraction.confidence = score_confidence(&extraction);
    extraction.status = ExtractionStatus::Completed;
    explain(&mut extraction);
    extraction
}

fn merge_header(pages: &[PageInput]) -> (AccountInfo, Balances, Option<(Date, Date)>) {
    let readings: Vec<&PageReading> = pages.iter().filter_map(|p| p.reading.as_ref()).collect();
    let pick = |field: fn(&PageReading) -> &Option<String>| {
        readings.iter().find_map(|reading| clean(field(reading).as_deref()))
    };
    let account = AccountInfo {
        institution_name: pick(|r| &r.institution_name),
        account_name: pick(|r| &r.account_name),
        account_mask_last4: pick(|r| &r.account_mask_last4)
            .map(|mask| digits(&mask))
            .filter(|mask| mask.len() >= 4)
            .map(|mask| mask[mask.len() - 4..].to_string()),
        currency_code: pick(|r| &r.currency_code).map(|code| code.to_uppercase()),
        financial_account_id: None,
        financial_account_name: None,
    };
    let money = |field: fn(&PageReading) -> &Option<String>| {
        pick(field).and_then(|raw| parse_money(&raw)).map(|d| money_string(&d))
    };
    let balances = Balances {
        opening: money(|r| &r.opening_balance),
        closing: money(|r| &r.closing_balance),
        total_credits: money(|r| &r.total_credits),
        total_debits: money(|r| &r.total_debits),
    };
    let period = pick(|r| &r.period_start)
        .and_then(|raw| parse_date(&raw))
        .zip(pick(|r| &r.period_end).and_then(|raw| parse_date(&raw)));
    (account, balances, period)
}

fn collect_lines(pages: &[PageInput]) -> Lines {
    let mut lines = Vec::new();
    let mut unreadable = 0;
    for page in pages {
        let Some(reading) = &page.reading else {
            continue;
        };
        for line in &reading.lines {
            let date = line.transaction_date.as_deref().and_then(parse_date);
            let amount = line.amount.as_deref().and_then(parse_money);
            let description = clean(line.description.as_deref());
            let (Some(date), Some(amount), Some(description)) = (date, amount, description) else {
                unreadable += 1;
                continue;
            };
            let mut flags = Vec::new();
            let bbox = match line.bbox.as_deref().map(valid_bbox) {
                Some(Some(bbox)) => Some(bbox),
                _ => {
                    flags.push("bbox_invalid".to_string());
                    None
                }
            };
            lines.push(ExtractedLine {
                page: page.index,
                bbox,
                transaction_date: date,
                description,
                reference: clean(line.reference.as_deref()),
                amount: money_string(&amount),
                running_balance: line
                    .running_balance
                    .as_deref()
                    .and_then(parse_money)
                    .map(|d| money_string(&d)),
                confidence: line.confidence.unwrap_or(0.0).clamp(0.0, 1.0),
                flags,
            });
        }
    }
    Lines { lines, unreadable }
}

#[derive(Debug, Default)]
struct TextEvidenceStats {
    lines_with_amount: usize,
    snapped_boxes: usize,
}

fn snap_text_layer_boxes(lines: &mut [ExtractedLine], text_lines: &[TextLineEvidence]) -> TextEvidenceStats {
    let mut stats = TextEvidenceStats::default();
    for line in lines {
        let candidates: Vec<&TextLineEvidence> = text_lines
            .iter()
            .filter(|evidence| evidence.page == line.page && valid_bbox(&evidence.bbox).is_some())
            .collect();
        let mut scored: Vec<(f64, &TextLineEvidence)> = candidates
            .iter()
            .map(|evidence| (snap_score(line, evidence), *evidence))
            .filter(|(score, _)| *score >= 6.0)
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((best_score, best)) = scored.first().copied() else {
            continue;
        };
        let tied = scored
            .iter()
            .skip(1)
            .any(|(score, evidence)| (*score - best_score).abs() <= 0.25 && evidence.bbox != best.bbox);
        if tied {
            continue;
        }
        if amount_is_present(&line.amount, &best.text) {
            stats.lines_with_amount += 1;
        }
        line.bbox = Some(best.bbox);
        line.flags.retain(|flag| flag != "bbox_invalid");
        stats.snapped_boxes += 1;
    }
    stats
}

fn snap_score(line: &ExtractedLine, evidence: &TextLineEvidence) -> f64 {
    let has_amount = amount_is_present(&line.amount, &evidence.text);
    let description_overlap = overlap(&line.description, &evidence.text);
    let has_date = date_is_present(line.transaction_date, &evidence.text);
    let visual = line
        .bbox
        .filter(|bbox| valid_bbox(bbox).is_some())
        .map(|bbox| visual_affinity(bbox, evidence.bbox))
        .unwrap_or(0.0);

    if !has_amount && !(description_overlap >= 0.60 && has_date) {
        return 0.0;
    }
    let amount_score = if has_amount { 5.0 } else { 0.0 };
    amount_score + description_overlap * 3.0 + if has_date { 1.5 } else { 0.0 } + visual
}

fn amount_is_present(amount: &str, text: &str) -> bool {
    let Some(expected) = parse_money(amount).map(|decimal| decimal.abs()) else {
        return false;
    };
    text.split_whitespace().any(|token| {
        parse_money(token)
            .map(|actual| actual.abs() == expected)
            .unwrap_or(false)
    })
}

fn overlap(description: &str, text: &str) -> f64 {
    let wanted = meaningful_tokens(description);
    if wanted.is_empty() {
        return 0.0;
    }
    let present = meaningful_tokens(text);
    let found = wanted.intersection(&present).count() as f64;
    found / wanted.len() as f64
}

fn meaningful_tokens(text: &str) -> HashSet<String> {
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter_map(|token| {
            let token = token.trim().to_ascii_lowercase();
            (token.len() >= 3 && !token.chars().all(|character| character.is_ascii_digit())).then_some(token)
        })
        .collect()
}

fn date_is_present(date: Date, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let year = i64::from(date.year());
    let month = i64::from(date.month());
    let day = i64::from(date.day());
    let month_name = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ][usize::try_from(month.saturating_sub(1)).unwrap_or(0)];
    [
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{month}/{day}/{year}"),
        format!("{month:02}/{day:02}/{year}"),
        format!("{day} {month_name} {year}"),
        format!("{month_name} {day}, {year}"),
        format!("{month_name} {day} {year}"),
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn visual_affinity(vision: [i32; 4], evidence: [i32; 4]) -> f64 {
    let vision_center = f64::from(vision[0] + vision[2]) / 2.0;
    let evidence_center = f64::from(evidence[0] + evidence[2]) / 2.0;
    let vertical_distance = (vision_center - evidence_center).abs();
    let vertical = if vertical_distance <= 5.0 {
        2.0
    } else if vertical_distance <= 12.0 {
        1.0
    } else {
        0.0
    };
    let horizontal_overlap = (vision[3].min(evidence[3]) - vision[1].max(evidence[1])).max(0) as f64;
    let horizontal_width = (vision[3] - vision[1]).max(1) as f64;
    vertical
        + if horizontal_overlap / horizontal_width >= 0.2 {
            0.5
        } else {
            0.0
        }
}

fn rejection_reason(first: &PageReading, extraction: &StatementExtraction, lines: &[ExtractedLine]) -> Option<String> {
    if !first.is_statement || !first.document_type.is_statement() {
        return Some(format!(
            "This looks like a {} rather than a bank or card statement.",
            document_label(first.document_type)
        ));
    }
    if first.statement_score < MIN_STATEMENT_SCORE {
        return Some("This doesn't look enough like a bank or card statement to read.".to_string());
    }
    let has_identifier = extraction.account.account_mask_last4.is_some() || extraction.account.account_name.is_some();
    let has_balance = extraction.balances.opening.is_some() || extraction.balances.closing.is_some();
    if !has_identifier && !has_balance && lines.len() < 2 {
        return Some(
            "No account number, balances or dated transactions were found, so this isn't treated as a statement."
                .to_string(),
        );
    }
    None
}

fn document_label(kind: DocumentType) -> &'static str {
    match kind {
        DocumentType::BankStatement => "bank statement",
        DocumentType::CreditCardStatement => "card statement",
        DocumentType::Screenshot => "screenshot",
        DocumentType::TableOrChart => "table or chart",
        DocumentType::Invoice => "invoice",
        DocumentType::Receipt => "receipt",
        DocumentType::Other => "different kind of document",
    }
}

fn derive_period(lines: &[ExtractedLine]) -> Period {
    let start = lines.iter().map(|line| line.transaction_date).min();
    let end = lines.iter().map(|line| line.transaction_date).max();
    Period {
        start,
        end,
        derived_from_lines: start.is_some(),
    }
}

fn match_account(account: &mut AccountInfo, accounts: &[AccountCandidate]) {
    let currency = account.currency_code.as_deref();
    let active: Vec<&AccountCandidate> = accounts
        .iter()
        .filter(|a| a.is_active && currency.is_none_or(|code| a.currency_code.eq_ignore_ascii_case(code)))
        .collect();
    let by_mask: Vec<&AccountCandidate> = match &account.account_mask_last4 {
        Some(last4) => active
            .iter()
            .copied()
            .filter(|a| {
                a.account_mask
                    .as_deref()
                    .is_some_and(|mask| digits(mask).ends_with(last4.as_str()))
            })
            .collect(),
        None => Vec::new(),
    };
    let candidates = if by_mask.is_empty() && account.account_mask_last4.is_none() {
        match &account.account_name {
            Some(name) => {
                let name = name.to_lowercase();
                active
                    .iter()
                    .copied()
                    .filter(|a| a.name.to_lowercase() == name)
                    .collect()
            }
            None => Vec::new(),
        }
    } else {
        by_mask
    };
    if let [matched] = candidates.as_slice() {
        account.financial_account_id = Some(matched.id);
        account.financial_account_name = Some(matched.name.clone());
    }
}

fn run_checks(
    extraction: &mut StatementExtraction,
    pages: &[PageInput],
    unreadable: usize,
    previous_closing: &impl Fn(Uuid) -> Option<Decimal>,
) {
    let mut checks = Vec::new();
    let lines = &mut extraction.lines;
    let opening = extraction.balances.opening.as_deref().and_then(parse_money);
    let closing = extraction.balances.closing.as_deref().and_then(parse_money);
    // Card statements print the amount owed, so a charge (negative line) raises the balance.
    let owed = extraction.classification.document_type == Some(DocumentType::CreditCardStatement);
    let toward_balance = |amount: Decimal| if owed { -amount } else { amount };
    let net = total(lines.iter().filter_map(|l| parse_money(&l.amount)));

    let missing_pages: Vec<String> = pages
        .iter()
        .filter(|page| page.reading.is_none())
        .map(|page| (page.index + 1).to_string())
        .collect();
    checks.push(check(
        "pages_complete",
        missing_pages.is_empty(),
        Severity::Error,
        (!missing_pages.is_empty()).then(|| format!("Page(s) {} could not be read.", missing_pages.join(", "))),
    ));

    checks.push(match (opening.clone(), closing) {
        (Some(opening), Some(closing)) => {
            let expected = &opening + &toward_balance(net.clone());
            check(
                "balance_equation",
                expected == closing,
                Severity::Error,
                (expected != closing).then(|| {
                    format!(
                        "Opening {} plus lines {} is {}, but the closing balance is {}.",
                        money_string(&opening),
                        money_string(&toward_balance(net.clone())),
                        money_string(&expected),
                        money_string(&closing)
                    )
                }),
            )
        }
        _ => check(
            "balance_equation",
            false,
            Severity::Error,
            Some("Opening or closing balance is missing.".to_string()),
        ),
    });

    let mut running_breaks = 0;
    let mut balance = opening.clone();
    for line in lines.iter_mut() {
        let amount = toward_balance(parse_money(&line.amount).unwrap_or_default());
        let printed = line.running_balance.as_deref().and_then(parse_money);
        if let (Some(previous), Some(printed)) = (balance.clone(), printed.clone())
            && &previous + &amount != printed
        {
            running_breaks += 1;
            flag(line, "running_balance_mismatch");
        }
        balance = printed.or(balance.map(|b| b + amount));
    }
    checks.push(check(
        "running_balance",
        running_breaks == 0,
        Severity::Warning,
        (running_breaks > 0).then(|| format!("{running_breaks} line(s) don't follow the printed running balance.")),
    ));

    let zero = Decimal::from(0_i64);
    let credits = total(
        lines
            .iter()
            .filter_map(|l| parse_money(&l.amount))
            .filter(|a| *a > zero),
    );
    let debits = -total(
        lines
            .iter()
            .filter_map(|l| parse_money(&l.amount))
            .filter(|a| *a < zero),
    );
    let total_mismatch = [
        (extraction.balances.total_credits.as_deref(), credits, "credits"),
        (extraction.balances.total_debits.as_deref(), debits, "debits"),
    ]
    .into_iter()
    .filter_map(|(printed, actual, label)| {
        let printed = printed.and_then(parse_money)?;
        (printed.abs() != actual).then(|| {
            format!(
                "Printed total {label} {} differ from the lines ({}).",
                money_string(&printed),
                money_string(&actual)
            )
        })
    })
    .collect::<Vec<_>>();
    checks.push(check(
        "totals",
        total_mismatch.is_empty(),
        Severity::Warning,
        (!total_mismatch.is_empty()).then(|| total_mismatch.join(" ")),
    ));

    if let (Some(start), Some(end)) = (extraction.period.start, extraction.period.end) {
        let mut outside = 0;
        for line in lines.iter_mut() {
            if line.transaction_date < start || line.transaction_date > end {
                outside += 1;
                flag(line, "outside_period");
            }
        }
        checks.push(check(
            "lines_in_period",
            outside == 0,
            Severity::Warning,
            (outside > 0).then(|| format!("{outside} line(s) fall outside {start} to {end}.")),
        ));
    }

    let mut seen = HashSet::new();
    let mut duplicates = 0;
    for line in lines.iter_mut() {
        let key = (
            line.transaction_date,
            line.amount.clone(),
            line.description.to_lowercase(),
            line.reference.clone(),
        );
        if !seen.insert(key) {
            duplicates += 1;
            flag(line, "possible_duplicate");
        }
    }
    checks.push(check(
        "duplicate_lines",
        duplicates == 0,
        Severity::Warning,
        (duplicates > 0).then(|| format!("{duplicates} line(s) repeat an earlier line exactly.")),
    ));

    let overlaps = flag_overlaps(lines);
    let invalid = lines.iter().filter(|l| l.bbox.is_none()).count();
    checks.push(check(
        "bounding_boxes",
        invalid == 0 && overlaps == 0,
        Severity::Warning,
        (invalid + overlaps > 0)
            .then(|| format!("{invalid} line(s) have no usable box and {overlaps} overlap another line.")),
    ));

    checks.push(check(
        "lines_readable",
        unreadable == 0,
        Severity::Warning,
        (unreadable > 0)
            .then(|| format!("{unreadable} line(s) were missing a date, description or amount and were left out.")),
    ));

    let account = &extraction.account;
    if let Some(id) = account.financial_account_id
        && let (Some(opening), Some(previous)) = (opening, previous_closing(id))
    {
        checks.push(check(
            "opening_continuity",
            opening == previous,
            Severity::Warning,
            (opening != previous).then(|| {
                format!(
                    "Opening balance {} doesn't match the last reconciled closing balance {}.",
                    money_string(&opening),
                    money_string(&previous)
                )
            }),
        ));
    }

    for line in lines.iter_mut() {
        if line.confidence < FLAGGED_LINE_CONFIDENCE {
            flag(line, "low_confidence");
        }
    }

    extraction.checks = checks;
}

fn flag_overlaps(lines: &mut [ExtractedLine]) -> usize {
    let mut overlapping = HashSet::new();
    for i in 0..lines.len() {
        for j in (i + 1)..lines.len() {
            if lines[i].page != lines[j].page {
                continue;
            }
            if let (Some(a), Some(b)) = (lines[i].bbox, lines[j].bbox)
                && overlap_ratio(a, b) > MAX_BOX_OVERLAP
            {
                overlapping.insert(j);
            }
        }
    }
    for &index in &overlapping {
        flag(&mut lines[index], "bbox_overlap");
    }
    overlapping.len()
}

fn overlap_ratio(a: [i32; 4], b: [i32; 4]) -> f64 {
    let height = (a[2].min(b[2]) - a[0].max(b[0])).max(0) as f64;
    let width = (a[3].min(b[3]) - a[1].max(b[1])).max(0) as f64;
    let smaller = ((a[2] - a[0]) * (a[3] - a[1])).min((b[2] - b[0]) * (b[3] - b[1])) as f64;
    if smaller <= 0.0 {
        return 0.0;
    }
    height * width / smaller
}

fn score_confidence(extraction: &StatementExtraction) -> Confidence {
    let lines = &extraction.lines;
    if lines.is_empty() {
        return Confidence::Low;
    }
    let boxed = lines
        .iter()
        .filter(|l| l.bbox.is_some() && !l.flags.iter().any(|f| f == "bbox_overlap"))
        .count();
    if boxed * 2 < lines.len() {
        return Confidence::Low;
    }
    let errors = extraction
        .checks
        .iter()
        .any(|c| !c.passed && c.severity == Severity::Error);
    let high = extraction.classification.score >= HIGH_STATEMENT_SCORE
        && extraction.account.financial_account_id.is_some()
        && !extraction.period.derived_from_lines
        && extraction.period.start.is_some()
        && !errors
        && boxed * 100 >= lines.len() * 95;
    if high { Confidence::High } else { Confidence::Medium }
}

fn explain(extraction: &mut StatementExtraction) {
    let mut reasons = Vec::new();
    match &extraction.account.financial_account_name {
        Some(name) => reasons.push(format!("Matched account {name}.")),
        None => reasons.push("Couldn't match a single financial account — pick it manually.".to_string()),
    }
    if extraction.period.derived_from_lines {
        reasons.push("The statement period was taken from the transaction dates.".to_string());
    }
    reasons.extend(
        extraction
            .checks
            .iter()
            .filter(|c| !c.passed)
            .filter_map(|c| c.detail.clone()),
    );
    extraction.reasons = reasons;
}

fn check(name: &str, passed: bool, severity: Severity, detail: Option<String>) -> Check {
    Check {
        name: name.to_string(),
        passed,
        severity,
        detail,
    }
}

fn flag(line: &mut ExtractedLine, name: &str) {
    if !line.flags.iter().any(|f| f == name) {
        line.flags.push(name.to_string());
    }
    if name != "possible_duplicate" && name != "outside_period" {
        line.confidence = line.confidence.min(FLAGGED_LINE_CONFIDENCE);
    }
}

pub fn valid_bbox(raw: &[i32]) -> Option<[i32; 4]> {
    let [ymin, xmin, ymax, xmax] = <[i32; 4]>::try_from(raw).ok()?;
    let in_range = |v: i32| (0..=BOX_SCALE).contains(&v);
    if !raw.iter().all(|&v| in_range(v)) || ymin >= ymax || xmin >= xmax {
        return None;
    }
    let height = ymax - ymin;
    (MIN_BOX_HEIGHT..=MAX_BOX_HEIGHT)
        .contains(&height)
        .then_some([ymin, xmin, ymax, xmax])
}

/// Accepts the money formats statements print: separators, a leading currency
/// symbol or code, a minus before or after it, trailing CR/DR and parentheses for
/// negatives. Anything else (letters among the digits, `1e3`) is rejected rather
/// than guessed at. Never goes through a float.
pub fn parse_money(raw: &str) -> Option<Decimal> {
    let upper = raw.trim().to_uppercase();
    let (body, suffix_negative) = match upper.strip_suffix("DR").or_else(|| upper.strip_suffix("CR")) {
        Some(rest) => (rest.trim_end(), upper.ends_with("DR")),
        None => (upper.as_str(), false),
    };
    let (body, parenthesized) = match body.strip_prefix('(').and_then(|b| b.strip_suffix(')')) {
        Some(inner) => (inner.trim(), true),
        None => (body, false),
    };
    let mut minus = false;
    let mut core = String::new();
    for c in body.chars() {
        match c {
            '0'..='9' | '.' => core.push(c),
            ',' | ' ' if !core.is_empty() => {}
            '-' | '\u{2212}' | '\u{2013}' if core.is_empty() && !minus => minus = true,
            '+' | ' ' if core.is_empty() => {}
            c if core.is_empty() && (c.is_ascii_alphabetic() || c == '$' || !c.is_ascii()) => {}
            _ => return None,
        }
    }
    if core.is_empty() || core.matches('.').count() > 1 {
        return None;
    }
    let value = parse_strict_decimal(&core).ok()?;
    let negative = minus || parenthesized || suffix_negative;
    Some(if negative { -value } else { value })
}

/// Two decimal places unless the statement printed more.
fn money_string(amount: &Decimal) -> String {
    let cents = amount.round(2);
    if &cents == amount {
        cents.to_string()
    } else {
        amount.normalized().to_string()
    }
}

fn total(amounts: impl Iterator<Item = Decimal>) -> Decimal {
    amounts.fold(Decimal::from(0_i64), |sum, amount| sum + amount)
}

fn parse_date(raw: &str) -> Option<Date> {
    raw.trim().parse().ok()
}

fn period_days(start: Date, end: Date) -> i64 {
    start
        .until(end)
        .map(|span| i64::from(span.get_days()))
        .unwrap_or(i64::MAX)
}

fn clean(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim).filter(|value| !value.is_empty()).map(str::to_string)
}

fn digits(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_digit).collect()
}
