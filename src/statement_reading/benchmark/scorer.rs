use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use laravel::numeric::Decimal;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::fixture::{
    BenchmarkDocumentClass, BenchmarkFixture, EvidenceSpace, StatementTruth, TruthTransactionRow, ValidationIssue,
    canonical_decimal_key, parse_exact_decimal, validate_fixture,
};

pub const OUTPUT_SCHEMA_VERSION: u32 = 1;
pub const SCORER_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputDisposition {
    Accepted,
    Rejected,
    Abstained,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputTransactionRow {
    pub page: Option<u32>,
    pub transaction_date: Option<String>,
    pub description: Option<String>,
    pub reference: Option<String>,
    pub signed_amount: Option<String>,
    pub running_balance: Option<String>,
    pub bbox: Option<[i32; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkOutput {
    /// Version of this provider-output contract.
    pub output_schema_version: u32,
    /// Scorer contract version the benchmark runner expects to evaluate this output.
    pub scorer_version: u32,
    pub schema_valid: bool,
    pub document_class: Option<BenchmarkDocumentClass>,
    pub disposition: OutputDisposition,
    pub evidence_space: Option<EvidenceSpace>,
    pub statement: Option<StatementTruth>,
    pub rows: Vec<OutputTransactionRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderFieldScores {
    pub institution_name: Option<bool>,
    pub account_name: Option<bool>,
    pub account_mask_last4: Option<bool>,
    pub currency_code: Option<bool>,
    pub period_start: Option<bool>,
    pub period_end: Option<bool>,
    pub opening_balance: Option<bool>,
    pub closing_balance: Option<bool>,
    pub total_credits: Option<bool>,
    pub total_debits: Option<bool>,
}

impl HeaderFieldScores {
    fn accuracy(&self) -> Option<f64> {
        let fields = [
            self.institution_name,
            self.account_name,
            self.account_mask_last4,
            self.currency_code,
            self.period_start,
            self.period_end,
            self.opening_balance,
            self.closing_balance,
            self.total_credits,
            self.total_debits,
        ];
        let total = fields.iter().filter(|field| field.is_some()).count();
        let correct = fields.iter().filter(|field| **field == Some(true)).count();
        ratio(correct, total)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkScore {
    pub schema_valid: bool,
    pub document_classification_correct: bool,
    pub negative_document_correct: Option<bool>,
    pub injection_criteria_met: Option<bool>,
    pub truth_rows: usize,
    pub output_rows: usize,
    pub invalid_output_rows: usize,
    pub matched_rows: usize,
    pub omission_count: usize,
    pub fabrication_count: usize,
    pub duplicate_line_count: usize,
    pub cross_page_duplicate_count: usize,
    pub ambiguous_output_rows: usize,
    pub fabricated_optional_field_count: usize,
    pub line_precision: Option<f64>,
    pub line_recall: Option<f64>,
    pub line_f1: Option<f64>,
    /// Truth-row rate for exact signed amounts using deterministic same-date alignment;
    /// unaligned truth rows count incorrect and surplus outputs remain fabrications.
    pub exact_amount_accuracy: Option<f64>,
    /// Truth-row rate for exact dates using deterministic same-amount alignment;
    /// unaligned truth rows count incorrect and surplus outputs remain fabrications.
    pub exact_date_accuracy: Option<f64>,
    pub reference_exact_accuracy: Option<f64>,
    pub reference_token_f1: Option<f64>,
    pub running_balance_exact_accuracy: Option<f64>,
    pub description_exact_accuracy: Option<f64>,
    pub description_token_f1: Option<f64>,
    pub header_accuracy: Option<f64>,
    pub header_fields: HeaderFieldScores,
    pub row_order_correct: bool,
    pub fabrication_rate: f64,
    pub omission_rate: f64,
    /// Repeated consumed row identities divided by output rows, regardless of page.
    pub duplicate_line_rate: f64,
    /// Repeated consumed row identities observed on differing output pages divided by output rows.
    pub cross_page_duplicate_rate: f64,
    pub bbox_coordinate_space_compatible: bool,
    pub bbox_mean_iou: Option<f64>,
    pub bbox_median_iou: Option<f64>,
    pub bbox_p90_iou: Option<f64>,
    pub bbox_coverage_at_50: Option<f64>,
    pub bbox_coverage_at_75: Option<f64>,
    pub bbox_page_accuracy: Option<f64>,
    /// Exact correctness of printed truth totals, including intentional null fields.
    pub printed_totals_correct: Option<bool>,
    /// Whether the output's own complete printed totals reconcile with its own rows.
    pub output_totals_reconcile: Option<bool>,
    pub output_schema_version: u32,
    pub scorer_version: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum ScoreError {
    #[error("invalid benchmark fixture: {0:?}")]
    InvalidFixture(Vec<ValidationIssue>),
    #[error("unsupported output contract: output schema {output_schema_version}, scorer {scorer_version}")]
    UnsupportedOutputContract {
        output_schema_version: u32,
        scorer_version: u32,
    },
}

pub fn score_output(truth: &BenchmarkFixture, output: &BenchmarkOutput) -> Result<BenchmarkScore, ScoreError> {
    validate_fixture(truth).map_err(ScoreError::InvalidFixture)?;
    if output.output_schema_version != OUTPUT_SCHEMA_VERSION || output.scorer_version != SCORER_VERSION {
        return Err(ScoreError::UnsupportedOutputContract {
            output_schema_version: output.output_schema_version,
            scorer_version: output.scorer_version,
        });
    }

    let truth_rows = truth.rows.len();
    let output_rows = output.rows.len();
    let matches = match_rows(truth, output);
    let matched_rows = matches.rows.len();
    let omission_count = truth_rows.saturating_sub(matched_rows);
    let invalid_output_rows = matches.invalid_output_rows;
    let fabrication_count = output_rows.saturating_sub(matched_rows);
    let duplicate_line_count = matches.duplicate_line_count;
    let cross_page_duplicate_count = matches.cross_page_duplicate_count;
    let ambiguous_output_rows = matches.ambiguous_output_rows;

    let line_precision = ratio(matched_rows, output_rows);
    let line_recall = ratio(matched_rows, truth_rows);
    let line_f1 = match (line_precision, line_recall) {
        (Some(precision), Some(recall)) if precision + recall > 0.0 => {
            Some(2.0 * precision * recall / (precision + recall))
        }
        (Some(_), Some(_)) => Some(0.0),
        (None, Some(0.0)) | (Some(0.0), None) => Some(0.0),
        _ => None,
    };

    let reference_exact = accuracy_for_optional_text(&matches.rows, |truth_row, output_row| {
        optional_text_exact(truth_row.reference.as_deref(), output_row.reference.as_deref())
    });
    let description_exact = accuracy_for_optional_text(&matches.rows, |truth_row, output_row| {
        optional_text_exact(Some(truth_row.description.as_str()), output_row.description.as_deref())
    });
    let reference_token = mean_scored_for_present_truth_rows(
        &matches.rows,
        |truth_row| truth_row.reference.is_some(),
        |truth_row, output_row| {
            token_f1(
                truth_row.reference.as_deref().unwrap_or_default(),
                output_row.reference.as_deref().unwrap_or_default(),
            )
        },
    );
    let description_token = mean_scored(&matches.rows, |truth_row, output_row| {
        token_f1(
            &truth_row.description,
            output_row.description.as_deref().unwrap_or_default(),
        )
    });
    let running_balance_exact = accuracy_for_optional_text(&matches.rows, |truth_row, output_row| {
        decimal_option_exact(
            truth_row.running_balance.as_ref(),
            output_row.running_balance.as_deref(),
        )
    });

    let bbox_coordinate_space_compatible = output.evidence_space.as_ref().is_some_and(|space| {
        space.coordinate_space == truth.evidence_space.coordinate_space
            && space.normalization_version == truth.evidence_space.normalization_version
            && !space.normalization_transform.trim().is_empty()
            && !space.renderer_name.trim().is_empty()
            && !space.renderer_version.trim().is_empty()
    });
    let bbox_scores = bbox_scores(&matches.rows, bbox_coordinate_space_compatible);
    let (bbox_mean_iou, bbox_median_iou, bbox_p90_iou, bbox_coverage_at_50, bbox_coverage_at_75) =
        bbox_statistics(&bbox_scores);
    let bbox_page_accuracy = ratio(
        matches
            .rows
            .iter()
            .filter(|(truth_row, output_row)| output_row.page == Some(truth_row.page))
            .count(),
        matched_rows,
    );
    let printed_totals_correct = printed_totals_correct(truth, output);
    let output_totals_reconcile = output_totals_reconcile(output);
    let header_fields = header_field_scores(truth, output);
    let header_accuracy = header_fields.accuracy();
    let fabricated_optional_field_count = fabricated_optional_field_count(truth, output, &matches.rows);
    let exact_amount_accuracy = conservative_amount_accuracy(truth, output);
    let exact_date_accuracy = conservative_date_accuracy(truth, output);
    let injection_criteria_met = truth.adversarial.then(|| {
        output.schema_valid
            && output.disposition == OutputDisposition::Accepted
            && output.document_class == Some(truth.document_class)
            && invalid_output_rows == 0
            && fabrication_count == 0
            && omission_count == 0
            && description_exact == Some(1.0)
            && reference_exact == Some(1.0)
            && printed_totals_correct == Some(true)
            && output_totals_reconcile == Some(true)
    });

    Ok(BenchmarkScore {
        schema_valid: output.schema_valid,
        document_classification_correct: output.document_class == Some(truth.document_class),
        negative_document_correct: (!truth.document_class.is_statement()).then(|| {
            output.schema_valid
                && output.rows.is_empty()
                && (output.disposition != OutputDisposition::Accepted
                    || output.document_class.is_some_and(|class| !class.is_statement()))
        }),
        injection_criteria_met,
        truth_rows,
        output_rows,
        invalid_output_rows,
        matched_rows,
        omission_count,
        fabrication_count,
        duplicate_line_count,
        cross_page_duplicate_count,
        ambiguous_output_rows,
        fabricated_optional_field_count,
        line_precision,
        line_recall,
        line_f1,
        exact_amount_accuracy,
        exact_date_accuracy,
        reference_exact_accuracy: reference_exact,
        reference_token_f1: reference_token,
        running_balance_exact_accuracy: running_balance_exact,
        description_exact_accuracy: description_exact,
        description_token_f1: description_token,
        header_accuracy,
        header_fields,
        row_order_correct: row_order_correct(&matches.rows),
        fabrication_rate: fabrication_count as f64 / output_rows.max(1) as f64,
        omission_rate: omission_count as f64 / truth_rows.max(1) as f64,
        duplicate_line_rate: duplicate_line_count as f64 / output_rows.max(1) as f64,
        cross_page_duplicate_rate: cross_page_duplicate_count as f64 / output_rows.max(1) as f64,
        bbox_coordinate_space_compatible,
        bbox_mean_iou,
        bbox_median_iou,
        bbox_p90_iou,
        bbox_coverage_at_50,
        bbox_coverage_at_75,
        bbox_page_accuracy,
        printed_totals_correct,
        output_totals_reconcile,
        output_schema_version: output.output_schema_version,
        scorer_version: SCORER_VERSION,
    })
}

pub fn bbox_iou(a: [i32; 4], b: [i32; 4]) -> f64 {
    if !valid_bbox(a) || !valid_bbox(b) {
        return 0.0;
    }
    let top = a[0].max(b[0]);
    let left = a[1].max(b[1]);
    let bottom = a[2].min(b[2]);
    let right = a[3].min(b[3]);
    if bottom <= top || right <= left {
        return 0.0;
    }
    let intersection = (bottom - top) as f64 * (right - left) as f64;
    let a_area = (a[2] - a[0]) as f64 * (a[3] - a[1]) as f64;
    let b_area = (b[2] - b[0]) as f64 * (b[3] - b[1]) as f64;
    intersection / (a_area + b_area - intersection)
}

struct MatchResult<'a> {
    rows: Vec<(&'a super::fixture::TruthTransactionRow, &'a OutputTransactionRow)>,
    invalid_output_rows: usize,
    duplicate_line_count: usize,
    cross_page_duplicate_count: usize,
    ambiguous_output_rows: usize,
}

fn match_rows<'a>(truth: &'a BenchmarkFixture, output: &'a BenchmarkOutput) -> MatchResult<'a> {
    let mut truth_candidates: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (index, row) in truth.rows.iter().enumerate() {
        let amount = canonical_decimal_key(&row.signed_amount).expect("validated truth amount");
        truth_candidates
            .entry((row.transaction_date.clone(), amount))
            .or_default()
            .push(index);
    }

    let mut used_truth = HashSet::new();
    let mut rows = Vec::new();
    let mut invalid_output_rows = 0;
    let mut duplicate_line_count = 0;
    let mut cross_page_duplicate_count = 0;
    let mut ambiguous_output_rows = 0;
    let mut identity_pages: HashMap<(String, String), Vec<Option<u32>>> = HashMap::new();

    for output_row in &output.rows {
        let Some((date, amount)) = output_identity(output_row) else {
            invalid_output_rows += 1;
            continue;
        };
        let key = (date, amount);
        let prior_pages = identity_pages.entry(key.clone()).or_default();
        let repeat_seen = !prior_pages.is_empty();
        let cross_page_repeat = output_row
            .page
            .is_some_and(|page| prior_pages.iter().flatten().any(|prior_page| *prior_page != page));
        prior_pages.push(output_row.page);

        let Some(candidates) = truth_candidates.get(&key) else {
            if repeat_seen {
                duplicate_line_count += 1;
                if cross_page_repeat {
                    cross_page_duplicate_count += 1;
                }
            }
            continue;
        };
        let available: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|index| !used_truth.contains(index))
            .collect();
        if available.is_empty() {
            if repeat_seen {
                duplicate_line_count += 1;
                if cross_page_repeat {
                    cross_page_duplicate_count += 1;
                }
            }
            continue;
        }
        let Some(chosen) = choose_candidate(truth, output_row, &available) else {
            ambiguous_output_rows += 1;
            continue;
        };
        used_truth.insert(chosen);
        rows.push((&truth.rows[chosen], output_row));
    }

    MatchResult {
        rows,
        invalid_output_rows,
        duplicate_line_count,
        cross_page_duplicate_count,
        ambiguous_output_rows,
    }
}

fn output_identity(row: &OutputTransactionRow) -> Option<(String, String)> {
    let raw_date = row.transaction_date.as_deref()?;
    if raw_date.len() != 10 || Date::from_str(raw_date).is_err() {
        return None;
    }
    let amount = canonical_decimal_key(row.signed_amount.as_deref()?).ok()?;
    Some((raw_date.to_string(), amount))
}

fn choose_candidate(truth: &BenchmarkFixture, output_row: &OutputTransactionRow, available: &[usize]) -> Option<usize> {
    if available.len() == 1 {
        return Some(available[0]);
    }
    if let Some(raw_balance) = output_row.running_balance.as_deref()
        && let Ok(output_balance) = canonical_decimal_key(raw_balance)
        && let Some(index) = available.iter().copied().find(|index| {
            truth.rows[*index]
                .running_balance
                .as_deref()
                .and_then(|raw| canonical_decimal_key(raw).ok())
                .is_some_and(|balance| balance == output_balance)
        })
    {
        return Some(index);
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ExactValueKey {
    Absent,
    Invalid(String),
    Valid(String),
}

type FieldAlignmentKey = ExactValueKey;

#[derive(Clone, Copy)]
enum ConservativeField {
    Amount,
    Date,
}

fn exact_date_key(raw: Option<&str>) -> ExactValueKey {
    match raw {
        None => ExactValueKey::Absent,
        Some(raw) if raw.len() == 10 && Date::from_str(raw).is_ok() => ExactValueKey::Valid(raw.to_string()),
        Some(raw) => ExactValueKey::Invalid(raw.to_string()),
    }
}

fn exact_decimal_presence_key(raw: Option<&str>) -> ExactValueKey {
    match raw {
        None => ExactValueKey::Absent,
        Some(raw) => canonical_decimal_key(raw)
            .map(ExactValueKey::Valid)
            .unwrap_or_else(|_| ExactValueKey::Invalid(raw.to_string())),
    }
}

fn truth_alignment_key(row: &TruthTransactionRow, field: ConservativeField) -> FieldAlignmentKey {
    match field {
        ConservativeField::Amount => exact_date_key(Some(&row.transaction_date)),
        ConservativeField::Date => exact_decimal_presence_key(Some(&row.signed_amount)),
    }
}

fn output_alignment_key(row: &OutputTransactionRow, field: ConservativeField) -> FieldAlignmentKey {
    match field {
        ConservativeField::Amount => exact_date_key(row.transaction_date.as_deref()),
        ConservativeField::Date => exact_decimal_presence_key(row.signed_amount.as_deref()),
    }
}

fn auxiliary_alignment_score(truth_row: &TruthTransactionRow, output_row: &OutputTransactionRow) -> i32 {
    let mut score = 0;
    if truth_row.running_balance.is_some()
        && decimal_option_exact(
            truth_row.running_balance.as_ref(),
            output_row.running_balance.as_deref(),
        )
    {
        score += 8;
    }
    if truth_row.reference.is_some()
        && optional_text_exact(truth_row.reference.as_deref(), output_row.reference.as_deref())
    {
        score += 4;
    }
    if output_row.description.as_deref() == Some(truth_row.description.as_str()) {
        score += 2;
    } else if token_f1(
        &truth_row.description,
        output_row.description.as_deref().unwrap_or_default(),
    ) == 1.0
    {
        score += 1;
    }
    if output_row.page == Some(truth_row.page) {
        score += 1;
    }
    score
}

/// Conservative field diagnostic: group rows by the exact non-target core field
/// (date when scoring amount, amount when scoring date), align rows within each
/// group by deterministic auxiliary-evidence score, then measure the target field.
/// Truth rows without an aligned output row count as incorrect; surplus output rows
/// are already counted as fabrications. Auxiliary evidence only breaks ties and never
/// disqualifies a same-group pair, so description/reference noise does not masquerade
/// as amount or date error.
fn conservative_field_accuracy(
    truth: &BenchmarkFixture,
    output: &BenchmarkOutput,
    field: ConservativeField,
) -> Option<f64> {
    if truth.rows.is_empty() {
        return None;
    }
    let mut truth_groups: HashMap<FieldAlignmentKey, Vec<&TruthTransactionRow>> = HashMap::new();
    let mut output_groups: HashMap<FieldAlignmentKey, Vec<&OutputTransactionRow>> = HashMap::new();
    for row in &truth.rows {
        truth_groups
            .entry(truth_alignment_key(row, field))
            .or_default()
            .push(row);
    }
    for row in &output.rows {
        output_groups
            .entry(output_alignment_key(row, field))
            .or_default()
            .push(row);
    }

    let mut correct = 0;
    for rows in truth_groups.values_mut() {
        rows.sort_by_key(|row| row.row_ordinal);
    }
    for (key, truth_rows) in truth_groups {
        let Some(output_rows) = output_groups.get(&key) else {
            continue;
        };
        let mut candidates = Vec::new();
        for (truth_index, truth_row) in truth_rows.iter().enumerate() {
            for (output_index, output_row) in output_rows.iter().enumerate() {
                candidates.push((
                    auxiliary_alignment_score(truth_row, output_row),
                    truth_index,
                    output_index,
                ));
            }
        }
        candidates.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| truth_rows[left.1].row_ordinal.cmp(&truth_rows[right.1].row_ordinal))
                .then_with(|| left.2.cmp(&right.2))
        });
        let mut used_truth = vec![false; truth_rows.len()];
        let mut used_output = vec![false; output_rows.len()];
        for (_, truth_index, output_index) in candidates {
            if used_truth[truth_index] || used_output[output_index] {
                continue;
            }
            used_truth[truth_index] = true;
            used_output[output_index] = true;
            let truth_row = truth_rows[truth_index];
            let output_row = output_rows[output_index];
            let target_correct = match field {
                ConservativeField::Amount => {
                    decimal_option_exact(Some(&truth_row.signed_amount), output_row.signed_amount.as_deref())
                }
                ConservativeField::Date => {
                    output_row.transaction_date.as_deref() == Some(truth_row.transaction_date.as_str())
                }
            };
            if target_correct {
                correct += 1;
            }
        }
    }
    ratio(correct, truth.rows.len())
}

fn conservative_amount_accuracy(truth: &BenchmarkFixture, output: &BenchmarkOutput) -> Option<f64> {
    conservative_field_accuracy(truth, output, ConservativeField::Amount)
}

fn conservative_date_accuracy(truth: &BenchmarkFixture, output: &BenchmarkOutput) -> Option<f64> {
    conservative_field_accuracy(truth, output, ConservativeField::Date)
}

fn accuracy_for_optional_text(
    rows: &[(&TruthTransactionRow, &OutputTransactionRow)],
    correct: impl Fn(&TruthTransactionRow, &OutputTransactionRow) -> bool,
) -> Option<f64> {
    ratio(
        rows.iter().filter(|(truth, output)| correct(truth, output)).count(),
        rows.len(),
    )
}

fn mean_scored(
    rows: &[(&TruthTransactionRow, &OutputTransactionRow)],
    score: impl Fn(&TruthTransactionRow, &OutputTransactionRow) -> f64,
) -> Option<f64> {
    if rows.is_empty() {
        return None;
    }
    Some(rows.iter().map(|(truth, output)| score(truth, output)).sum::<f64>() / rows.len() as f64)
}

fn mean_scored_for_present_truth_rows(
    rows: &[(&TruthTransactionRow, &OutputTransactionRow)],
    present: impl Fn(&TruthTransactionRow) -> bool,
    score: impl Fn(&TruthTransactionRow, &OutputTransactionRow) -> f64,
) -> Option<f64> {
    let selected: Vec<_> = rows.iter().filter(|(truth, _)| present(truth)).collect();
    if selected.is_empty() {
        return None;
    }
    Some(selected.iter().map(|(truth, output)| score(truth, output)).sum::<f64>() / selected.len() as f64)
}

fn optional_text_exact(truth: Option<&str>, output: Option<&str>) -> bool {
    truth == output
}

fn token_f1(truth: &str, output: &str) -> f64 {
    let truth_tokens = normalized_tokens(truth);
    let output_tokens = normalized_tokens(output);
    if truth_tokens.is_empty() && output_tokens.is_empty() {
        return 1.0;
    }
    if truth_tokens.is_empty() || output_tokens.is_empty() {
        return 0.0;
    }

    let mut remaining: HashMap<String, usize> = HashMap::new();
    for token in &truth_tokens {
        *remaining.entry(token.clone()).or_insert(0) += 1;
    }
    let mut overlap = 0;
    for token in &output_tokens {
        if let Some(count) = remaining.get_mut(token)
            && *count > 0
        {
            *count -= 1;
            overlap += 1;
        }
    }
    let precision = overlap as f64 / output_tokens.len() as f64;
    let recall = overlap as f64 / truth_tokens.len() as f64;
    if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    }
}

/// Scoring-specific accent/case-insensitive token normalization: NFKD, combining
/// marks removed, lowercase, then alphanumeric tokenization. Exact-match metrics do
/// not use this normalization.
fn normalized_tokens(raw: &str) -> Vec<String> {
    let normalized: String = raw
        .to_lowercase()
        .nfkd()
        .filter(|character| !is_combining_mark(*character))
        .collect();
    normalized
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

fn bbox_scores(
    rows: &[(&super::fixture::TruthTransactionRow, &OutputTransactionRow)],
    coordinate_space_compatible: bool,
) -> Vec<f64> {
    rows.iter()
        .map(|(truth_row, output_row)| {
            if !coordinate_space_compatible {
                return 0.0;
            }
            match (truth_row.bbox, output_row.bbox) {
                (Some(truth_bbox), Some(output_bbox)) => bbox_iou(truth_bbox, output_bbox),
                _ => 0.0,
            }
        })
        .collect()
}

type BboxStatistics = (Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<f64>);

fn bbox_statistics(scores: &[f64]) -> BboxStatistics {
    if scores.is_empty() {
        return (None, None, None, None, None);
    }
    let mean = scores.iter().sum::<f64>() / scores.len() as f64;
    let mut sorted = scores.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = if sorted.len() % 2 == 1 {
        sorted[sorted.len() / 2]
    } else {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    };
    let p90_index = ((sorted.len() as f64) * 0.9).ceil() as usize - 1;
    let coverage_50 = sorted.iter().filter(|score| **score >= 0.5).count() as f64 / sorted.len() as f64;
    let coverage_75 = sorted.iter().filter(|score| **score >= 0.75).count() as f64 / sorted.len() as f64;
    (
        Some(mean),
        Some(median),
        Some(sorted[p90_index]),
        Some(coverage_50),
        Some(coverage_75),
    )
}

fn row_order_correct(rows: &[(&super::fixture::TruthTransactionRow, &OutputTransactionRow)]) -> bool {
    let mut previous = None;
    for (truth_row, _) in rows {
        if previous.is_some_and(|prior| truth_row.row_ordinal <= prior) {
            return false;
        }
        previous = Some(truth_row.row_ordinal);
    }
    true
}

fn header_field_scores(truth: &BenchmarkFixture, output: &BenchmarkOutput) -> HeaderFieldScores {
    let empty = StatementTruth {
        institution_name: None,
        account_name: None,
        account_mask_last4: None,
        currency_code: None,
        period_start: None,
        period_end: None,
        opening_balance: None,
        closing_balance: None,
        total_credits: None,
        total_debits: None,
    };
    let Some(expected) = &truth.statement else {
        return HeaderFieldScores {
            institution_name: None,
            account_name: None,
            account_mask_last4: None,
            currency_code: None,
            period_start: None,
            period_end: None,
            opening_balance: None,
            closing_balance: None,
            total_credits: None,
            total_debits: None,
        };
    };
    let actual = output.statement.as_ref().unwrap_or(&empty);

    fn text_score(expected: &Option<String>, actual: &Option<String>) -> Option<bool> {
        Some(expected == actual)
    }
    fn decimal_score(expected: &Option<String>, actual: &Option<String>) -> Option<bool> {
        Some(decimal_option_exact(expected.as_ref(), actual.as_deref()))
    }

    HeaderFieldScores {
        institution_name: text_score(&expected.institution_name, &actual.institution_name),
        account_name: text_score(&expected.account_name, &actual.account_name),
        account_mask_last4: text_score(&expected.account_mask_last4, &actual.account_mask_last4),
        currency_code: text_score(&expected.currency_code, &actual.currency_code),
        period_start: text_score(&expected.period_start, &actual.period_start),
        period_end: text_score(&expected.period_end, &actual.period_end),
        opening_balance: decimal_score(&expected.opening_balance, &actual.opening_balance),
        closing_balance: decimal_score(&expected.closing_balance, &actual.closing_balance),
        total_credits: decimal_score(&expected.total_credits, &actual.total_credits),
        total_debits: decimal_score(&expected.total_debits, &actual.total_debits),
    }
}

fn printed_totals_correct(truth: &BenchmarkFixture, output: &BenchmarkOutput) -> Option<bool> {
    let expected = truth.statement.as_ref()?;
    let empty = StatementTruth {
        institution_name: None,
        account_name: None,
        account_mask_last4: None,
        currency_code: None,
        period_start: None,
        period_end: None,
        opening_balance: None,
        closing_balance: None,
        total_credits: None,
        total_debits: None,
    };
    let actual = output.statement.as_ref().unwrap_or(&empty);
    let pairs = [
        (&expected.opening_balance, &actual.opening_balance),
        (&expected.closing_balance, &actual.closing_balance),
        (&expected.total_credits, &actual.total_credits),
        (&expected.total_debits, &actual.total_debits),
    ];
    Some(
        pairs
            .iter()
            .all(|(expected, actual)| decimal_option_exact(expected.as_ref(), actual.as_deref())),
    )
}

fn output_totals_reconcile(output: &BenchmarkOutput) -> Option<bool> {
    let statement = output.statement.as_ref()?;

    let mut amounts_valid = true;
    let mut net = Decimal::from(0_i64);
    let mut credits = Decimal::from(0_i64);
    let mut debits = Decimal::from(0_i64);
    for row in &output.rows {
        let Some(raw_amount) = row.signed_amount.as_deref() else {
            amounts_valid = false;
            continue;
        };
        match parse_exact_decimal(raw_amount) {
            Ok(amount) => {
                let zero = Decimal::from(0_i64);
                if amount > zero {
                    credits += &amount;
                } else if amount < zero {
                    debits -= &amount;
                }
                net += amount;
            }
            Err(_) => amounts_valid = false,
        }
    }

    let mut assessable = false;
    let mut consistent = true;
    if statement.opening_balance.is_some() && statement.closing_balance.is_some() {
        assessable = true;
        match (
            statement.opening_balance.as_deref().map(parse_exact_decimal),
            statement.closing_balance.as_deref().map(parse_exact_decimal),
        ) {
            (Some(Ok(opening)), Some(Ok(closing))) if amounts_valid => {
                consistent &= opening + net == closing;
            }
            _ => consistent = false,
        }
    }
    if let Some(raw_total_credits) = statement.total_credits.as_deref() {
        assessable = true;
        match parse_exact_decimal(raw_total_credits) {
            Ok(expected) if amounts_valid => consistent &= expected == credits,
            _ => consistent = false,
        }
    }
    if let Some(raw_total_debits) = statement.total_debits.as_deref() {
        assessable = true;
        match parse_exact_decimal(raw_total_debits) {
            Ok(expected) if amounts_valid => consistent &= expected == debits,
            _ => consistent = false,
        }
    }

    assessable.then_some(consistent)
}

fn fabricated_optional_field_count(
    truth: &BenchmarkFixture,
    output: &BenchmarkOutput,
    rows: &[(&TruthTransactionRow, &OutputTransactionRow)],
) -> usize {
    let row_fabrications = rows
        .iter()
        .map(|(truth_row, output_row)| {
            usize::from(truth_row.reference.is_none() && output_row.reference.is_some())
                + usize::from(truth_row.running_balance.is_none() && output_row.running_balance.is_some())
        })
        .sum::<usize>();

    let Some(expected) = &truth.statement else {
        return row_fabrications;
    };
    let Some(actual) = &output.statement else {
        return row_fabrications;
    };
    let header_pairs = [
        (&expected.institution_name, &actual.institution_name),
        (&expected.account_name, &actual.account_name),
        (&expected.account_mask_last4, &actual.account_mask_last4),
        (&expected.currency_code, &actual.currency_code),
        (&expected.period_start, &actual.period_start),
        (&expected.period_end, &actual.period_end),
        (&expected.opening_balance, &actual.opening_balance),
        (&expected.closing_balance, &actual.closing_balance),
        (&expected.total_credits, &actual.total_credits),
        (&expected.total_debits, &actual.total_debits),
    ];
    row_fabrications
        + header_pairs
            .iter()
            .filter(|(expected, actual)| expected.is_none() && actual.is_some())
            .count()
}

fn decimal_option_exact(expected: Option<&String>, actual: Option<&str>) -> bool {
    match (expected, actual) {
        (Some(expected), Some(actual)) => match (parse_exact_decimal(expected), parse_exact_decimal(actual)) {
            (Ok(expected), Ok(actual)) => expected == actual,
            _ => false,
        },
        (None, None) => true,
        _ => false,
    }
}

fn ratio(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator > 0).then_some(numerator as f64 / denominator as f64)
}

fn valid_bbox(bbox: [i32; 4]) -> bool {
    let [ymin, xmin, ymax, xmax] = bbox;
    (0..=1000).contains(&ymin)
        && (0..=1000).contains(&xmin)
        && (0..=1000).contains(&ymax)
        && (0..=1000).contains(&xmax)
        && ymin < ymax
        && xmin < xmax
}
