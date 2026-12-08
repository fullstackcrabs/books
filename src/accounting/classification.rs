use std::collections::{HashMap, HashSet};

use laravel::str::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use typesafe_sdk::{Answer, Question};

use crate::ai::{Ai, AiError, AiRequest, AiTask, DecisionRequest};
use crate::models::{Account, AiCapability};

pub const BANK_IMPORT_CLASSIFICATION: AiTask = AiTask {
    name: "bank_import_classification",
    capability: AiCapability::Decision,
};
pub const BANK_IMPORT_CLASSIFICATION_STRUCTURED: AiTask = AiTask {
    name: "bank_import_classification_structured",
    capability: AiCapability::Text,
};
pub const MAX_ROWS_PER_DECISION: usize = 25;
pub const CONFIDENCE_THRESHOLD: f64 = 0.90;
pub const MINIMUM_TOP_TWO_MARGIN: f64 = 0.10;
pub const NO_CONFIDENT_MATCH: &str = "no_confident_match";

#[derive(Debug, Clone)]
pub struct BankImportClassificationRow {
    pub row: usize,
    pub entry_date: String,
    pub amount: String,
    pub is_inflow: bool,
    pub description: String,
    pub reference: Option<String>,
    pub party: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StructuredClassificationResponse {
    answers: Vec<StructuredRowAnswer>,
}

#[derive(Debug, Deserialize)]
struct StructuredRowAnswer {
    row: usize,
    choice: String,
    confidence: f64,
    choice_probability: f64,
    runner_up_probability: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BankImportCategorySuggestionStatus {
    Suggested,
    Abstained,
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct BankImportCategorySuggestion {
    pub status: BankImportCategorySuggestionStatus,
    /// Stable machine-readable policy/provider reason. `suggested` means the account metadata is present.
    pub reason: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invocation_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
}

impl BankImportCategorySuggestion {
    fn suggested(account: &Account, confidence: f64, invocation_id: Uuid, model_label: String) -> Self {
        Self {
            status: BankImportCategorySuggestionStatus::Suggested,
            reason: "suggested",
            message: format!("Suggested account {} · {}", account.account_number, account.name),
            account_id: Some(account.id),
            account_number: Some(account.account_number.clone()),
            account_name: Some(account.name.clone()),
            account_type: Some(account.account_type.clone()),
            confidence: Some(confidence),
            invocation_id: Some(invocation_id),
            model_label: Some(model_label),
        }
    }

    fn abstained(
        reason: &'static str,
        message: impl Into<String>,
        invocation_id: Option<Uuid>,
        model_label: Option<String>,
    ) -> Self {
        Self {
            status: BankImportCategorySuggestionStatus::Abstained,
            reason,
            message: message.into(),
            account_id: None,
            account_number: None,
            account_name: None,
            account_type: None,
            confidence: None,
            invocation_id,
            model_label,
        }
    }

    fn unavailable(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: BankImportCategorySuggestionStatus::Unavailable,
            reason,
            message: message.into(),
            account_id: None,
            account_number: None,
            account_name: None,
            account_type: None,
            confidence: None,
            invocation_id: None,
            model_label: None,
        }
    }
}

#[derive(Debug)]
struct Candidate {
    surrogate: String,
    account: Account,
}

/// Builds the deterministic candidate map. Account UUIDs never become model choices;
/// the surrogate is meaningful only inside one classification batch.
fn candidates(workspace_id: Uuid, bank_account_id: Uuid, accounts: &[Account]) -> Vec<Candidate> {
    let mut eligible: Vec<Account> = accounts
        .iter()
        .filter(|account| account.workspace_id == workspace_id && account.is_active && account.id != bank_account_id)
        .cloned()
        .collect();
    eligible.sort_by(|left, right| {
        left.account_number
            .cmp(&right.account_number)
            .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
    });
    eligible
        .into_iter()
        .enumerate()
        .map(|(index, account)| Candidate {
            surrogate: format!("acct_{:03}", index + 1),
            account,
        })
        .collect()
}

fn candidate_description(account: &Account) -> String {
    format!(
        "{} · {} — type {}, subtype {}, normal balance {}",
        account.account_number,
        account.name,
        account.account_type,
        account.subtype.as_deref().unwrap_or("none"),
        account.normal_balance
    )
}

fn criteria(candidates: &[Candidate]) -> Vec<(String, Option<typesafe_sdk::JsonContent>)> {
    let mut criteria: Vec<(String, Option<typesafe_sdk::JsonContent>)> = candidates
        .iter()
        .map(|candidate| {
            (
                candidate.surrogate.clone(),
                Some(candidate_description(&candidate.account).into()),
            )
        })
        .collect();
    criteria.push((
        NO_CONFIDENT_MATCH.to_string(),
        Some("No active account is a confident match; abstain rather than guessing.".into()),
    ));
    criteria
}

fn row_state(row: &BankImportClassificationRow) -> Value {
    json!({
        "row": row.row,
        "date": row.entry_date,
        "amount": row.amount,
        "direction": if row.is_inflow { "bank_inflow" } else { "bank_outflow" },
        "offset_side": if row.is_inflow { "credit" } else { "debit" },
        "description": row.description,
        "reference": row.reference,
        "party": row.party,
    })
}

fn question_name(row: usize) -> String {
    format!("row_{row}")
}

fn decision_request(
    rows: &[BankImportClassificationRow],
    criteria: &[(String, Option<typesafe_sdk::JsonContent>)],
) -> DecisionRequest {
    let state = rows.iter().map(row_state).collect::<Vec<_>>();
    let mut request = DecisionRequest::new(state);
    for row in rows {
        let (direction, side) = if row.is_inflow {
            ("bank inflow", "credit")
        } else {
            ("bank outflow", "debit")
        };
        request = request.question(
            question_name(row.row),
            Question::choice(
                format!(
                    "Choose the offset account for bank import row {}. This is a {direction}; the chosen account is the {side} counterpart. Use no_confident_match unless the evidence is clear.",
                    row.row
                ),
                criteria.iter().cloned(),
            ),
        );
    }
    request
}

fn structured_output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["answers"],
        "properties": {
            "answers": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["row", "choice", "confidence", "choice_probability", "runner_up_probability"],
                    "properties": {
                        "row": { "type": "integer", "minimum": 1 },
                        "choice": { "type": "string" },
                        "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
                        "choice_probability": { "type": "number", "minimum": 0, "maximum": 1 },
                        "runner_up_probability": { "type": "number", "minimum": 0, "maximum": 1 }
                    }
                }
            }
        }
    })
}

fn structured_request(
    rows: &[BankImportClassificationRow],
    criteria: &[(String, Option<typesafe_sdk::JsonContent>)],
) -> AiRequest {
    let candidates = criteria
        .iter()
        .map(|(surrogate, description)| {
            json!({
                "choice": surrogate,
                "account": description.as_ref().map(|content| json!(content)).unwrap_or(Value::Null),
            })
        })
        .collect::<Vec<_>>();
    let rows = rows.iter().map(row_state).collect::<Vec<_>>();
    let facts = json!({
        "rows": rows,
        "candidate_accounts": candidates,
        "required_choice": "Choose exactly one candidate choice per row. Use no_confident_match unless the evidence is clear.",
        "direction_rule": "bank_inflow means the offset account is credit; bank_outflow means the offset account is debit.",
    });
    AiRequest::new(
        "You classify bank import rows into chart-of-account offset categories. Choose only the account surrogate. Never alter amount, date, sign, direction, reference, or party. Return confidence and probability estimates as numbers from 0 to 1.",
    )
    .text(facts.to_string())
    .schema("bank_import_classification", structured_output_schema())
    .max_tokens(4096)
}

fn valid_unit_interval(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn margin_meets_threshold(margin: f64) -> bool {
    // Provider probabilities are binary floats; treat representation noise around the
    // decimal policy boundary as the boundary, while genuinely smaller margins still fail closed.
    margin + 1e-12 >= MINIMUM_TOP_TWO_MARGIN
}

fn classify_choice_values(
    choice_label: &str,
    confidence: f64,
    margin: f64,
    candidates_by_surrogate: &HashMap<String, &Account>,
    invocation_id: Uuid,
    model_label: &str,
) -> BankImportCategorySuggestion {
    let invocation = Some(invocation_id);
    let model = Some(model_label.to_string());
    if choice_label == NO_CONFIDENT_MATCH {
        return BankImportCategorySuggestion::abstained(
            "no_confident_match",
            "The model found no confident account match.",
            invocation,
            model,
        );
    }
    let Some(account) = candidates_by_surrogate.get(choice_label).copied() else {
        return BankImportCategorySuggestion::abstained(
            "candidate_mismatch",
            "The provider returned a label outside the workspace candidate set; no category was suggested.",
            invocation,
            model,
        );
    };
    if confidence < CONFIDENCE_THRESHOLD {
        let mut suggestion = BankImportCategorySuggestion::abstained(
            "below_confidence_threshold",
            format!(
                "Confidence {:.3} is below the required {:.2}.",
                confidence, CONFIDENCE_THRESHOLD
            ),
            invocation,
            model,
        );
        suggestion.confidence = Some(confidence);
        return suggestion;
    }
    if !margin_meets_threshold(margin) {
        let mut suggestion = BankImportCategorySuggestion::abstained(
            "unclear_margin",
            format!(
                "Top-two probability margin {:.3} is below the required {:.2}.",
                margin, MINIMUM_TOP_TWO_MARGIN
            ),
            invocation,
            model,
        );
        suggestion.confidence = Some(confidence);
        return suggestion;
    }

    BankImportCategorySuggestion::suggested(account, confidence, invocation_id, model_label.to_string())
}

fn top_two_margin(answer: &typesafe_sdk::ChoiceAnswer) -> f64 {
    let mut probabilities: Vec<f64> = answer.probabilities.values().copied().collect();
    probabilities.sort_by(|left, right| right.partial_cmp(left).unwrap_or(std::cmp::Ordering::Equal));
    let top = probabilities.first().copied().unwrap_or(0.0);
    let second = probabilities.get(1).copied().unwrap_or(0.0);
    top - second
}

fn classify_answer(
    answer: Option<&Answer>,
    candidates_by_surrogate: &HashMap<String, &Account>,
    invocation_id: Uuid,
    model_label: &str,
) -> BankImportCategorySuggestion {
    let invocation = Some(invocation_id);
    let model = Some(model_label.to_string());
    let Some(answer) = answer else {
        return BankImportCategorySuggestion::abstained(
            "missing_answer",
            "The provider did not answer this row; no category was suggested.",
            invocation,
            model,
        );
    };
    if matches!(answer, Answer::Refusal(_)) {
        return BankImportCategorySuggestion::abstained(
            "provider_refusal",
            "The provider declined to classify this row; no category was suggested.",
            invocation,
            model,
        );
    }
    let Some(choice) = answer.as_choice() else {
        return BankImportCategorySuggestion::abstained(
            "malformed_answer",
            "The provider answer did not match the required fixed-choice shape; no category was suggested.",
            invocation,
            model,
        );
    };
    classify_choice_values(
        &choice.choice,
        choice.confidence,
        top_two_margin(choice),
        candidates_by_surrogate,
        invocation_id,
        model_label,
    )
}

fn classify_structured_response(
    rows: &[BankImportClassificationRow],
    response: &StructuredClassificationResponse,
    candidates_by_surrogate: &HashMap<String, &Account>,
    invocation_id: Uuid,
    model_label: &str,
) -> HashMap<usize, BankImportCategorySuggestion> {
    let mut answers_by_row = HashMap::new();
    let mut duplicate_rows = HashSet::new();
    for answer in &response.answers {
        if answers_by_row.insert(answer.row, answer).is_some() {
            duplicate_rows.insert(answer.row);
        }
    }
    rows.iter()
        .map(|row| {
            let suggestion = match answers_by_row.get(&row.row) {
                _ if duplicate_rows.contains(&row.row) => BankImportCategorySuggestion::abstained(
                    "malformed_answer",
                    "The structured provider returned duplicate answers for this row; no category was suggested.",
                    Some(invocation_id),
                    Some(model_label.to_string()),
                ),
                None => BankImportCategorySuggestion::abstained(
                    "missing_answer",
                    "The structured provider did not answer this row; no category was suggested.",
                    Some(invocation_id),
                    Some(model_label.to_string()),
                ),
                Some(answer)
                    if !valid_unit_interval(answer.confidence)
                        || !valid_unit_interval(answer.choice_probability)
                        || !valid_unit_interval(answer.runner_up_probability) =>
                {
                    BankImportCategorySuggestion::abstained(
                        "malformed_answer",
                        "The structured provider returned invalid confidence or probability values; no category was suggested.",
                        Some(invocation_id),
                        Some(model_label.to_string()),
                    )
                }
                Some(answer) => classify_choice_values(
                    &answer.choice,
                    answer.confidence,
                    answer.choice_probability - answer.runner_up_probability,
                    candidates_by_surrogate,
                    invocation_id,
                    model_label,
                ),
            };
            (row.row, suggestion)
        })
        .collect()
}

fn error_suggestion(error: &AiError) -> BankImportCategorySuggestion {
    if error == &AiError::SchemaInvalid {
        return BankImportCategorySuggestion::abstained(
            "schema_invalid",
            "The provider response did not match the required decision schema; no category was suggested.",
            None,
            None,
        );
    }
    let (reason, message) = unavailable_for_error(error);
    BankImportCategorySuggestion::unavailable(reason, message)
}

fn unavailable_for_error(error: &AiError) -> (&'static str, String) {
    (
        match error {
            AiError::Unconfigured(_) => "ai_unconfigured",
            AiError::Budget => "budget_exhausted",
            AiError::Auth => "provider_auth",
            AiError::RateLimited => "provider_rate_limited",
            AiError::Timeout => "provider_timeout",
            AiError::Unreachable => "provider_unreachable",
            AiError::BlockedUrl(_) => "provider_blocked_url",
            AiError::SchemaInvalid => "schema_invalid",
            AiError::Unsupported => "unsupported_provider",
            AiError::Provider(_) => "provider_error",
        },
        format!(
            "AI classification is unavailable ({}); validation remains unchanged.",
            error.class()
        ),
    )
}

/// Classifies bank-import rows as advisory metadata only. All provider and telemetry failures are
/// converted to per-row unavailable/abstained metadata so validation never depends on AI availability.
pub async fn classify_bank_import_rows(
    workspace_id: Uuid,
    user_id: Option<i64>,
    bank_account_id: Uuid,
    accounts: &[Account],
    rows: &[BankImportClassificationRow],
) -> HashMap<usize, BankImportCategorySuggestion> {
    let candidates = candidates(workspace_id, bank_account_id, accounts);
    if rows.is_empty() {
        return HashMap::new();
    }
    if candidates.is_empty() {
        return rows
            .iter()
            .map(|row| {
                (
                    row.row,
                    BankImportCategorySuggestion::abstained(
                        "no_eligible_accounts",
                        "No active workspace accounts other than the selected bank account are available; no category was suggested.",
                        None,
                        None,
                    ),
                )
            })
            .collect();
    }

    let candidates_by_surrogate: HashMap<String, &Account> = candidates
        .iter()
        .map(|candidate| (candidate.surrogate.clone(), &candidate.account))
        .collect();
    let criteria = criteria(&candidates);
    let ai = Ai::for_workspace(workspace_id, user_id);
    let mut suggestions = HashMap::new();

    for chunk in rows.chunks(MAX_ROWS_PER_DECISION) {
        let request = decision_request(chunk, &criteria);
        match ai.decide(BANK_IMPORT_CLASSIFICATION, &request).await {
            Ok(Ok(outcome)) => {
                for row in chunk {
                    let name = question_name(row.row);
                    suggestions.insert(
                        row.row,
                        classify_answer(
                            outcome.value.answers.get(&name),
                            &candidates_by_surrogate,
                            outcome.invocation_id,
                            &outcome.model_label,
                        ),
                    );
                }
            }
            Ok(Err(native_error)) => {
                if native_error == AiError::Budget {
                    for row in chunk {
                        suggestions.insert(row.row, error_suggestion(&native_error));
                    }
                    continue;
                }

                let structured = structured_request(chunk, &criteria);
                match ai
                    .json::<StructuredClassificationResponse>(BANK_IMPORT_CLASSIFICATION_STRUCTURED, &structured)
                    .await
                {
                    Ok(Ok(outcome)) => {
                        suggestions.extend(classify_structured_response(
                            chunk,
                            &outcome.value,
                            &candidates_by_surrogate,
                            outcome.invocation_id,
                            &outcome.model_label,
                        ));
                    }
                    Ok(Err(structured_error)) => {
                        let error = if matches!(native_error, AiError::Unconfigured(_) | AiError::Unsupported) {
                            structured_error
                        } else {
                            native_error.clone()
                        };
                        for row in chunk {
                            suggestions.insert(row.row, error_suggestion(&error));
                        }
                    }
                    Err(_) => {
                        for row in chunk {
                            suggestions.insert(
                                row.row,
                                BankImportCategorySuggestion::unavailable(
                                    "classification_infrastructure",
                                    "AI classification infrastructure failed; validation remains unchanged.",
                                ),
                            );
                        }
                    }
                }
            }
            Err(_) => {
                for row in chunk {
                    suggestions.insert(
                        row.row,
                        BankImportCategorySuggestion::unavailable(
                            "classification_infrastructure",
                            "AI classification infrastructure failed; validation remains unchanged.",
                        ),
                    );
                }
            }
        }
    }

    suggestions
}
