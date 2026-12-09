//! Pure deterministic business-rule AST validation, canonicalization, and evaluation.
//!
//! Version 1 intentionally has no database, lifecycle, proposal-generation, or SQL semantics.
//! Conditions are composed with explicit `all`/`any`/`not` nodes. Text equality/prefix/suffix
//! matching uses NFC + Unicode full case folding + whitespace normalization; `contains_token`
//! additionally treats non-alphanumeric punctuation as token separation. Amount predicates are
//! exact decimal strings and must declare the row currency. `MAX_EVALUATION_STEPS` is a
//! deterministic operation budget used instead of wall-clock time so evaluation remains pure.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use caseless::default_case_fold_str;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::accounting::normalize_currency;
use crate::proposals::canonical_json;

pub const RULE_SCHEMA_VERSION: u64 = 1;
pub const RULE_EVALUATOR_VERSION: u64 = 1;
pub const RULE_NORMALIZER_VERSION: u64 = 1;
pub const MAX_CONDITION_DEPTH: usize = 8;
pub const MAX_CONDITION_NODES: usize = 128;
pub const MAX_TEXT_CHARS: usize = 1024;
pub const MAX_INPUT_ROWS: usize = 1000;
pub const MAX_RULES: usize = 500;
pub const MAX_ACTIONS_PER_RULE: usize = 8;
pub const MAX_IN_LIST_VALUES: usize = 32;
pub const MAX_TAGS_PER_RULE: usize = 32;
pub const MAX_EVALUATION_STEPS: usize = 100_000;

const RULE_HASH_DOMAIN: &str = "books.rules.canonical.v1\0";
const MAX_AMOUNT_ABS: &str = "1000000000000";

pub type RuleResult<T> = Result<T, RuleError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError {
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

impl RuleError {
    fn new(code: &'static str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}: {}", self.code, self.path, self.message)
    }
}

impl std::error::Error for RuleError {}

fn error<T>(code: &'static str, path: impl Into<String>, message: impl Into<String>) -> RuleResult<T> {
    Err(RuleError::new(code, path, message))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleOrigin {
    Imported,
    Template,
    Workspace,
}

impl RuleOrigin {
    pub fn parse(raw: &str) -> RuleResult<Self> {
        match raw {
            "workspace" => Ok(Self::Workspace),
            "template" => Ok(Self::Template),
            "imported" => Ok(Self::Imported),
            _ => error(
                "schema.invalid_rule_origin",
                "origin",
                "expected workspace, template, or imported",
            ),
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Imported | Self::Template => 1,
            Self::Workspace => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleDirection {
    Inflow,
    Outflow,
}

impl RuleDirection {
    fn parse(raw: &str) -> RuleResult<Self> {
        match raw {
            "inflow" => Ok(Self::Inflow),
            "outflow" => Ok(Self::Outflow),
            _ => error("schema.invalid_direction", "direction", "expected inflow or outflow"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Inflow => "inflow",
            Self::Outflow => "outflow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TargetKind {
    LedgerTransactionCandidate,
    ReconciliationStatementCandidate,
}

impl TargetKind {
    fn parse(raw: &str) -> RuleResult<Self> {
        match raw {
            "ledger_transaction_candidate" => Ok(Self::LedgerTransactionCandidate),
            "reconciliation_statement_candidate" => Ok(Self::ReconciliationStatementCandidate),
            _ => error(
                "schema.invalid_target_kind",
                "target_kind",
                "unknown ingestion target kind",
            ),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::LedgerTransactionCandidate => "ledger_transaction_candidate",
            Self::ReconciliationStatementCandidate => "reconciliation_statement_candidate",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SourceChannel {
    ManualCsv,
    PdfStatement,
    ImageStatement,
    Api,
    Email,
    Webhook,
    Connector,
}

impl SourceChannel {
    fn parse(raw: &str) -> RuleResult<Self> {
        match raw {
            "manual_csv" => Ok(Self::ManualCsv),
            "pdf_statement" => Ok(Self::PdfStatement),
            "image_statement" => Ok(Self::ImageStatement),
            "api" => Ok(Self::Api),
            "email" => Ok(Self::Email),
            "webhook" => Ok(Self::Webhook),
            "connector" => Ok(Self::Connector),
            _ => error(
                "schema.invalid_source_channel",
                "source_channel",
                "unknown ingestion source channel",
            ),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ManualCsv => "manual_csv",
            Self::PdfStatement => "pdf_statement",
            Self::ImageStatement => "image_statement",
            Self::Api => "api",
            Self::Email => "email",
            Self::Webhook => "webhook",
            Self::Connector => "connector",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReviewRoute {
    Unreviewed,
    NeedsReview,
    Ready,
}

impl ReviewRoute {
    fn parse(raw: &str) -> RuleResult<Self> {
        match raw {
            "unreviewed" => Ok(Self::Unreviewed),
            "needs_review" => Ok(Self::NeedsReview),
            "ready" => Ok(Self::Ready),
            _ => error(
                "schema.invalid_review_route",
                "target_review_state",
                "expected unreviewed, needs_review, or ready",
            ),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::NeedsReview => "needs_review",
            Self::Ready => "ready",
        }
    }

    fn severity(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::Unreviewed => 1,
            Self::NeedsReview => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RuleField {
    Direction,
    Amount,
    CurrencyCode,
    TransactionDate,
    DescriptionNormalized,
    ReferenceNormalized,
    StrongReference,
    SourceChannel,
    TargetKind,
    FinancialAccountId,
}

impl RuleField {
    fn parse(raw: &str, path: &str) -> RuleResult<Self> {
        match raw {
            "direction" => Ok(Self::Direction),
            "amount" => Ok(Self::Amount),
            "currency_code" => Ok(Self::CurrencyCode),
            "transaction_date" => Ok(Self::TransactionDate),
            "description_normalized" => Ok(Self::DescriptionNormalized),
            "reference_normalized" => Ok(Self::ReferenceNormalized),
            "strong_reference" => Ok(Self::StrongReference),
            "source_channel" => Ok(Self::SourceChannel),
            "target_kind" => Ok(Self::TargetKind),
            "financial_account_id" => Ok(Self::FinancialAccountId),
            _ => error("schema.unknown_field", path, format!("unknown rule field '{raw}'")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Direction => "direction",
            Self::Amount => "amount",
            Self::CurrencyCode => "currency_code",
            Self::TransactionDate => "transaction_date",
            Self::DescriptionNormalized => "description_normalized",
            Self::ReferenceNormalized => "reference_normalized",
            Self::StrongReference => "strong_reference",
            Self::SourceChannel => "source_channel",
            Self::TargetKind => "target_kind",
            Self::FinancialAccountId => "financial_account_id",
        }
    }

    fn nullable(self) -> bool {
        matches!(
            self,
            Self::ReferenceNormalized | Self::StrongReference | Self::FinancialAccountId
        )
    }

    fn text_like(self) -> bool {
        matches!(
            self,
            Self::DescriptionNormalized | Self::ReferenceNormalized | Self::StrongReference
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RuleOperator {
    Eq,
    Ne,
    In,
    Lt,
    Lte,
    Gt,
    Gte,
    DateBetween,
    ContainsToken,
    StartsWith,
    EndsWith,
    IsNull,
    IsNotNull,
}

impl RuleOperator {
    fn parse(raw: &str, path: &str) -> RuleResult<Self> {
        match raw {
            "eq" => Ok(Self::Eq),
            "ne" => Ok(Self::Ne),
            "in" => Ok(Self::In),
            "lt" => Ok(Self::Lt),
            "lte" => Ok(Self::Lte),
            "gt" => Ok(Self::Gt),
            "gte" => Ok(Self::Gte),
            "date_between" => Ok(Self::DateBetween),
            "contains_token" => Ok(Self::ContainsToken),
            "starts_with" => Ok(Self::StartsWith),
            "ends_with" => Ok(Self::EndsWith),
            "is_null" => Ok(Self::IsNull),
            "is_not_null" => Ok(Self::IsNotNull),
            _ => error(
                "schema.unknown_operator",
                path,
                format!("unknown rule operator '{raw}'"),
            ),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::In => "in",
            Self::Lt => "lt",
            Self::Lte => "lte",
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::DateBetween => "date_between",
            Self::ContainsToken => "contains_token",
            Self::StartsWith => "starts_with",
            Self::EndsWith => "ends_with",
            Self::IsNull => "is_null",
            Self::IsNotNull => "is_not_null",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ScalarValue {
    Direction(RuleDirection),
    Decimal(Decimal),
    Currency(String),
    Date(Date),
    Text(String),
    SourceChannel(SourceChannel),
    TargetKind(TargetKind),
    Uuid(Uuid),
}

impl ScalarValue {
    fn canonical_json(&self) -> Value {
        match self {
            Self::Direction(value) => json!(value.as_str()),
            Self::Decimal(value) => json!(canonical_decimal_string(value.clone())),
            Self::Currency(value) => json!(value),
            Self::Date(value) => json!(value.to_string()),
            Self::Text(value) => json!(value),
            Self::SourceChannel(value) => json!(value.as_str()),
            Self::TargetKind(value) => json!(value.as_str()),
            Self::Uuid(value) => json!(value.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PredicateValue {
    Scalar(ScalarValue),
    List(Vec<ScalarValue>),
    DateRange { start: Date, end: Date },
}

#[derive(Debug, Clone, PartialEq)]
struct Predicate {
    field: RuleField,
    op: RuleOperator,
    value: Option<PredicateValue>,
    currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
    Predicate(Predicate),
}

impl Condition {
    fn node_count(&self) -> usize {
        match self {
            Self::All(children) | Self::Any(children) => 1 + children.iter().map(Self::node_count).sum::<usize>(),
            Self::Not(child) => 1 + child.node_count(),
            Self::Predicate(_) => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleActionFamily {
    AddTag,
    AssignCategory,
    AssignParty,
    RouteReview,
}

impl RuleActionFamily {
    fn parse(raw: &str, path: &str) -> RuleResult<Self> {
        match raw {
            "assign_category" => Ok(Self::AssignCategory),
            "assign_party" => Ok(Self::AssignParty),
            "add_tag" => Ok(Self::AddTag),
            "route_review" => Ok(Self::RouteReview),
            _ => error("schema.unknown_action", path, format!("unknown rule action '{raw}'")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AddTag => "add_tag",
            Self::AssignCategory => "assign_category",
            Self::AssignParty => "assign_party",
            Self::RouteReview => "route_review",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuleAction {
    AssignCategory { target_account_id: Uuid },
    AssignParty { target_party_id: Uuid },
    AddTag { tags: Vec<String> },
    RouteReview { target_review_state: ReviewRoute },
}

impl RuleAction {
    fn canonical_json(&self) -> Value {
        match self {
            Self::AssignCategory { target_account_id } => json!({
                "family": "assign_category",
                "target_account_id": target_account_id.to_string(),
            }),
            Self::AssignParty { target_party_id } => json!({
                "family": "assign_party",
                "target_party_id": target_party_id.to_string(),
            }),
            Self::AddTag { tags } => json!({
                "family": "add_tag",
                "tags": tags,
            }),
            Self::RouteReview { target_review_state } => json!({
                "family": "route_review",
                "target_review_state": target_review_state.as_str(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleVersion {
    canonical_ast_json: String,
    canonical_sha256: String,
    origin: RuleOrigin,
    priority: i64,
    condition: Condition,
    actions: Vec<RuleAction>,
    specificity: Specificity,
}

impl RuleVersion {
    pub fn canonical_ast_json(&self) -> &str {
        &self.canonical_ast_json
    }

    pub fn canonical_sha256(&self) -> &str {
        &self.canonical_sha256
    }

    pub fn origin(&self) -> RuleOrigin {
        self.origin
    }

    pub fn priority(&self) -> i64 {
        self.priority
    }

    pub fn from_json(ast: &Value, origin: RuleOrigin, priority: i64) -> RuleResult<Self> {
        let object = as_object(ast, "$")?;
        require_keys(
            object,
            &[
                "actions",
                "condition",
                "evaluator_version",
                "normalizer_version",
                "schema_version",
            ],
            "$",
        )?;
        validate_version(object.get("schema_version"), RULE_SCHEMA_VERSION, "$.schema_version")?;
        validate_version(
            object.get("evaluator_version"),
            RULE_EVALUATOR_VERSION,
            "$.evaluator_version",
        )?;
        validate_version(
            object.get("normalizer_version"),
            RULE_NORMALIZER_VERSION,
            "$.normalizer_version",
        )?;

        let mut nodes = 0usize;
        let (condition, condition_json) = parse_condition(&object["condition"], "$.condition", 1, &mut nodes)?;
        if nodes > MAX_CONDITION_NODES {
            return error(
                "limit.max_condition_nodes",
                "$.condition",
                format!("condition uses {nodes} nodes; maximum is {MAX_CONDITION_NODES}"),
            );
        }
        let actions_value = object
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| RuleError::new("schema.invalid_shape", "$.actions", "actions must be an array"))?;
        if actions_value.is_empty() {
            return error("schema.invalid_shape", "$.actions", "at least one action is required");
        }
        if actions_value.len() > MAX_ACTIONS_PER_RULE {
            return error(
                "limit.max_actions",
                "$.actions",
                format!(
                    "rule uses {} actions; maximum is {MAX_ACTIONS_PER_RULE}",
                    actions_value.len()
                ),
            );
        }
        let actions = parse_actions(actions_value)?;
        let mut action_json = actions.iter().map(RuleAction::canonical_json).collect::<Vec<_>>();
        action_json.sort_by_key(canonical_value_key);
        action_json.dedup_by_key(|value| canonical_value_key(value));

        let canonical_ast = json!({
            "actions": action_json,
            "condition": condition_json,
            "evaluator_version": RULE_EVALUATOR_VERSION,
            "normalizer_version": RULE_NORMALIZER_VERSION,
            "schema_version": RULE_SCHEMA_VERSION,
        });
        let canonical_ast_json = canonical_json(&canonical_ast)
            .map_err(|err| RuleError::new("schema.non_canonical_json", "$", err.to_string()))?;
        let canonical_sha256 = canonical_rule_hash(&canonical_ast_json);
        let specificity = Specificity::extract(&condition, origin);
        Ok(Self {
            canonical_ast_json,
            canonical_sha256,
            origin,
            priority,
            condition,
            actions,
            specificity,
        })
    }
}

pub fn canonical_rule_hash(canonical_ast_json: &str) -> String {
    let mut bytes = RULE_HASH_DOMAIN.as_bytes().to_vec();
    bytes.extend_from_slice(canonical_ast_json.as_bytes());
    hex::encode(Sha256::digest(bytes))
}

fn canonical_value_key(value: &Value) -> String {
    canonical_json(value).expect("validated canonical AST values are canonical JSON")
}

fn validate_version(value: Option<&Value>, expected: u64, path: &str) -> RuleResult<()> {
    match value.and_then(Value::as_u64) {
        Some(actual) if actual == expected => Ok(()),
        _ => error(
            "schema.unsupported_version",
            path,
            format!("expected version {expected}"),
        ),
    }
}

fn parse_condition(value: &Value, path: &str, depth: usize, nodes: &mut usize) -> RuleResult<(Condition, Value)> {
    if depth > MAX_CONDITION_DEPTH {
        return error(
            "limit.max_depth",
            path,
            format!("condition depth exceeds maximum {MAX_CONDITION_DEPTH}"),
        );
    }
    *nodes += 1;
    if *nodes > MAX_CONDITION_NODES {
        return error(
            "limit.max_condition_nodes",
            path,
            format!("condition nodes exceed maximum {MAX_CONDITION_NODES}"),
        );
    }
    let object = as_object(value, path)?;
    let logic_key_count = ["all", "any", "not"]
        .iter()
        .filter(|key| object.contains_key(**key))
        .count();
    if logic_key_count > 1 {
        return error(
            "schema.invalid_shape",
            path,
            "a condition node cannot contain multiple logic operators",
        );
    }
    if logic_key_count == 1 && object.len() != 1 {
        return error(
            "schema.invalid_shape",
            path,
            "a logic condition node must contain exactly one logic operator",
        );
    }
    if let Some(children) = object.get("all") {
        let children = children
            .as_array()
            .ok_or_else(|| RuleError::new("schema.invalid_shape", format!("{path}.all"), "all must be an array"))?;
        if children.is_empty() {
            return error("schema.invalid_shape", format!("{path}.all"), "all cannot be empty");
        }
        let mut parsed = Vec::new();
        for (index, child) in children.iter().enumerate() {
            parsed.push(parse_condition(
                child,
                &format!("{path}.all[{index}]"),
                depth + 1,
                nodes,
            )?);
        }
        parsed.sort_by_key(|(_, child_json)| canonical_value_key(child_json));
        parsed.dedup_by_key(|(_, child_json)| canonical_value_key(child_json));
        return Ok((
            Condition::All(parsed.iter().map(|(condition, _)| condition.clone()).collect()),
            json!({"all": parsed.into_iter().map(|(_, child_json)| child_json).collect::<Vec<_>>()}),
        ));
    }
    if let Some(children) = object.get("any") {
        let children = children
            .as_array()
            .ok_or_else(|| RuleError::new("schema.invalid_shape", format!("{path}.any"), "any must be an array"))?;
        if children.is_empty() {
            return error("schema.invalid_shape", format!("{path}.any"), "any cannot be empty");
        }
        let mut parsed = Vec::new();
        for (index, child) in children.iter().enumerate() {
            parsed.push(parse_condition(
                child,
                &format!("{path}.any[{index}]"),
                depth + 1,
                nodes,
            )?);
        }
        parsed.sort_by_key(|(_, child_json)| canonical_value_key(child_json));
        parsed.dedup_by_key(|(_, child_json)| canonical_value_key(child_json));
        return Ok((
            Condition::Any(parsed.iter().map(|(condition, _)| condition.clone()).collect()),
            json!({"any": parsed.into_iter().map(|(_, child_json)| child_json).collect::<Vec<_>>()}),
        ));
    }
    if let Some(child) = object.get("not") {
        let (child, child_json) = parse_condition(child, &format!("{path}.not"), depth + 1, nodes)?;
        return Ok((Condition::Not(Box::new(child)), json!({"not": child_json})));
    }

    let (predicate, predicate_json) = parse_predicate(object, path)?;
    Ok((Condition::Predicate(predicate), predicate_json))
}

fn parse_predicate(object: &Map<String, Value>, path: &str) -> RuleResult<(Predicate, Value)> {
    for key in object.keys() {
        if !matches!(key.as_str(), "field" | "op" | "value" | "currency") {
            return error(
                "schema.unknown_field",
                format!("{path}.{key}"),
                format!("unknown predicate key '{key}'"),
            );
        }
    }
    let field_raw = required_str(object, "field", path)?;
    let field = RuleField::parse(field_raw, &format!("{path}.field"))?;
    let op_raw = required_str(object, "op", path)?;
    let op = RuleOperator::parse(op_raw, &format!("{path}.op"))?;

    if matches!(op, RuleOperator::IsNull | RuleOperator::IsNotNull) {
        if object.contains_key("value") || object.contains_key("currency") {
            return error(
                "schema.invalid_shape",
                path,
                "null checks must not include value or currency",
            );
        }
        if !field.nullable() {
            return error(
                "schema.invalid_operator_type",
                format!("{path}.op"),
                format!("{} is never null in canonical ingestion rows", field.as_str()),
            );
        }
        let predicate = Predicate {
            field,
            op,
            value: None,
            currency: None,
        };
        return Ok((predicate, json!({"field": field.as_str(), "op": op.as_str()})));
    }

    if !object.contains_key("value") {
        return error(
            "schema.invalid_shape",
            path,
            format!("operator {} requires value", op.as_str()),
        );
    }
    let value = &object["value"];
    let currency = if field == RuleField::Amount {
        let raw = required_str(object, "currency", path)?;
        Some(parse_currency(raw, &format!("{path}.currency"))?)
    } else {
        if object.contains_key("currency") {
            return error(
                "schema.invalid_shape",
                format!("{path}.currency"),
                "currency is only valid on amount predicates",
            );
        }
        None
    };

    validate_operator_type(field, op, path)?;
    let parsed_value = if op == RuleOperator::DateBetween {
        let range = as_object(value, &format!("{path}.value"))?;
        require_keys(range, &["end", "start"], &format!("{path}.value"))?;
        let start = parse_date_value(&range["start"], &format!("{path}.value.start"))?;
        let end = parse_date_value(&range["end"], &format!("{path}.value.end"))?;
        if start > end {
            return error(
                "schema.invalid_date_range",
                format!("{path}.value"),
                "date_between start must be on or before end",
            );
        }
        PredicateValue::DateRange { start, end }
    } else if op == RuleOperator::In {
        let values = value
            .as_array()
            .ok_or_else(|| RuleError::new("schema.invalid_shape", format!("{path}.value"), "in requires an array"))?;
        if values.is_empty() {
            return error("schema.invalid_shape", format!("{path}.value"), "in cannot be empty");
        }
        if values.len() > MAX_IN_LIST_VALUES {
            return error(
                "limit.max_in_list_values",
                format!("{path}.value"),
                format!("in-list uses {} values; maximum is {MAX_IN_LIST_VALUES}", values.len()),
            );
        }
        let mut scalars = Vec::new();
        for (index, item) in values.iter().enumerate() {
            scalars.push(parse_scalar(field, item, &format!("{path}.value[{index}]"), op)?);
        }
        scalars.sort_by_key(|scalar| canonical_value_key(&scalar.canonical_json()));
        scalars.dedup_by_key(|scalar| canonical_value_key(&scalar.canonical_json()));
        PredicateValue::List(scalars)
    } else {
        PredicateValue::Scalar(parse_scalar(field, value, &format!("{path}.value"), op)?)
    };

    let predicate = Predicate {
        field,
        op,
        value: Some(parsed_value.clone()),
        currency: currency.clone(),
    };
    let mut canonical = Map::new();
    canonical.insert("field".to_string(), json!(field.as_str()));
    canonical.insert("op".to_string(), json!(op.as_str()));
    if let Some(currency) = currency {
        canonical.insert("currency".to_string(), json!(currency));
    }
    canonical.insert(
        "value".to_string(),
        match parsed_value {
            PredicateValue::Scalar(scalar) => scalar.canonical_json(),
            PredicateValue::List(scalars) => json!(scalars.iter().map(ScalarValue::canonical_json).collect::<Vec<_>>()),
            PredicateValue::DateRange { start, end } => json!({
                "end": end.to_string(),
                "start": start.to_string(),
            }),
        },
    );
    Ok((predicate, Value::Object(canonical)))
}

fn validate_operator_type(field: RuleField, op: RuleOperator, path: &str) -> RuleResult<()> {
    match op {
        RuleOperator::Lt | RuleOperator::Lte | RuleOperator::Gt | RuleOperator::Gte => {
            if !matches!(field, RuleField::Amount | RuleField::TransactionDate) {
                return error(
                    "schema.invalid_operator_type",
                    format!("{path}.op"),
                    format!("{} is only valid for amount or transaction_date", op.as_str()),
                );
            }
        }
        RuleOperator::DateBetween => {
            if field != RuleField::TransactionDate {
                return error(
                    "schema.invalid_operator_type",
                    format!("{path}.op"),
                    "date_between is only valid for transaction_date",
                );
            }
        }
        RuleOperator::ContainsToken | RuleOperator::StartsWith | RuleOperator::EndsWith => {
            if !field.text_like() {
                return error(
                    "schema.invalid_operator_type",
                    format!("{path}.op"),
                    format!("{} is only valid for normalized text/reference fields", op.as_str()),
                );
            }
        }
        RuleOperator::Eq | RuleOperator::Ne | RuleOperator::In => {}
        RuleOperator::IsNull | RuleOperator::IsNotNull => unreachable!(),
    }
    Ok(())
}

fn parse_actions(values: &[Value]) -> RuleResult<Vec<RuleAction>> {
    let mut category = None;
    let mut party = None;
    let mut route = None;
    let mut tags = BTreeSet::new();
    let mut saw_tags = false;

    for (index, value) in values.iter().enumerate() {
        let path = format!("$.actions[{index}]");
        let object = as_object(value, &path)?;
        let family_raw = required_str(object, "family", &path)?;
        let family = RuleActionFamily::parse(family_raw, &format!("{path}.family"))?;
        match family {
            RuleActionFamily::AssignCategory => {
                require_keys(object, &["family", "target_account_id"], &path)?;
                if category.is_some() {
                    return error(
                        "schema.conflicting_actions",
                        &path,
                        "only one assign_category action is valid per rule",
                    );
                }
                category = Some(parse_uuid_value(
                    &object["target_account_id"],
                    &format!("{path}.target_account_id"),
                )?);
            }
            RuleActionFamily::AssignParty => {
                require_keys(object, &["family", "target_party_id"], &path)?;
                if party.is_some() {
                    return error(
                        "schema.conflicting_actions",
                        &path,
                        "only one assign_party action is valid per rule",
                    );
                }
                party = Some(parse_uuid_value(
                    &object["target_party_id"],
                    &format!("{path}.target_party_id"),
                )?);
            }
            RuleActionFamily::AddTag => {
                require_keys(object, &["family", "tags"], &path)?;
                saw_tags = true;
                let raw_tags = object["tags"].as_array().ok_or_else(|| {
                    RuleError::new("schema.invalid_shape", format!("{path}.tags"), "tags must be an array")
                })?;
                if raw_tags.is_empty() {
                    return error(
                        "schema.invalid_shape",
                        format!("{path}.tags"),
                        "add_tag requires a non-empty tag set",
                    );
                }
                for (tag_index, raw) in raw_tags.iter().enumerate() {
                    let tag_path = format!("{path}.tags[{tag_index}]");
                    let raw = raw.as_str().ok_or_else(|| {
                        RuleError::new("schema.invalid_shape", tag_path.clone(), "tag must be a string")
                    })?;
                    validate_text_length(raw, &tag_path)?;
                    let tag = normalize_rule_text(raw);
                    if tag.is_empty() || tag.chars().count() > 128 {
                        return error(
                            "schema.invalid_tag",
                            tag_path,
                            "add_tag tags must normalize to 1 to 128 characters",
                        );
                    }
                    tags.insert(tag);
                    if tags.len() > MAX_TAGS_PER_RULE {
                        return error(
                            "limit.max_tags",
                            format!("{path}.tags"),
                            format!("add_tag tags exceed maximum {MAX_TAGS_PER_RULE}"),
                        );
                    }
                }
            }
            RuleActionFamily::RouteReview => {
                require_keys(object, &["family", "target_review_state"], &path)?;
                if route.is_some() {
                    return error(
                        "schema.conflicting_actions",
                        &path,
                        "only one route_review action is valid per rule",
                    );
                }
                let raw = object["target_review_state"].as_str().ok_or_else(|| {
                    RuleError::new(
                        "schema.invalid_shape",
                        format!("{path}.target_review_state"),
                        "target review state must be a string",
                    )
                })?;
                route = Some(ReviewRoute::parse(raw)?);
            }
        }
    }

    let mut actions = Vec::new();
    if saw_tags {
        actions.push(RuleAction::AddTag {
            tags: tags.into_iter().collect(),
        });
    }
    if let Some(target_account_id) = category {
        actions.push(RuleAction::AssignCategory { target_account_id });
    }
    if let Some(target_party_id) = party {
        actions.push(RuleAction::AssignParty { target_party_id });
    }
    if let Some(target_review_state) = route {
        actions.push(RuleAction::RouteReview { target_review_state });
    }
    actions.sort_by_key(|action| canonical_value_key(&action.canonical_json()));
    Ok(actions)
}

fn parse_scalar(field: RuleField, value: &Value, path: &str, op: RuleOperator) -> RuleResult<ScalarValue> {
    match field {
        RuleField::Direction => {
            let raw = scalar_string(value, path)?;
            Ok(ScalarValue::Direction(RuleDirection::parse(raw)?))
        }
        RuleField::Amount => Ok(ScalarValue::Decimal(parse_decimal_value(value, path)?)),
        RuleField::CurrencyCode => {
            let raw = scalar_string(value, path)?;
            Ok(ScalarValue::Currency(parse_currency(raw, path)?))
        }
        RuleField::TransactionDate => Ok(ScalarValue::Date(parse_date_value(value, path)?)),
        RuleField::DescriptionNormalized | RuleField::ReferenceNormalized | RuleField::StrongReference => {
            let raw = scalar_string(value, path)?;
            validate_text_length(raw, path)?;
            let normalized = if op == RuleOperator::ContainsToken {
                normalize_rule_token(raw)
            } else {
                normalize_rule_text(raw)
            };
            validate_normalized_text_length(&normalized, path)?;
            if normalized.is_empty() {
                return error(
                    "schema.invalid_text",
                    path,
                    "text value must normalize to a non-empty string",
                );
            }
            if op == RuleOperator::ContainsToken && normalized.contains(' ') {
                return error(
                    "schema.invalid_token",
                    path,
                    "contains_token requires exactly one normalized token",
                );
            }
            Ok(ScalarValue::Text(normalized))
        }
        RuleField::SourceChannel => {
            let raw = scalar_string(value, path)?;
            Ok(ScalarValue::SourceChannel(SourceChannel::parse(raw)?))
        }
        RuleField::TargetKind => {
            let raw = scalar_string(value, path)?;
            Ok(ScalarValue::TargetKind(TargetKind::parse(raw)?))
        }
        RuleField::FinancialAccountId => Ok(ScalarValue::Uuid(parse_uuid_value(value, path)?)),
    }
}

fn scalar_string<'a>(value: &'a Value, path: &str) -> RuleResult<&'a str> {
    value
        .as_str()
        .ok_or_else(|| RuleError::new("schema.invalid_shape", path, "expected a string scalar"))
}

fn parse_decimal_value(value: &Value, path: &str) -> RuleResult<Decimal> {
    let raw = scalar_string(value, path)?;
    parse_exact_decimal(raw, path)
}

fn parse_exact_decimal(raw: &str, path: &str) -> RuleResult<Decimal> {
    if raw.is_empty() || raw.len() > 64 || raw.trim() != raw {
        return error(
            "schema.invalid_decimal",
            path,
            format!("invalid exact decimal string '{raw}'"),
        );
    }
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    if unsigned.is_empty() || unsigned.starts_with('+') || unsigned.contains(['e', 'E', ',']) {
        return error(
            "schema.invalid_decimal",
            path,
            format!("invalid exact decimal string '{raw}'"),
        );
    }
    let mut parts = unsigned.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some()
        || integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.is_some_and(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return error(
            "schema.invalid_decimal",
            path,
            format!("invalid exact decimal string '{raw}'"),
        );
    }
    if fraction.is_some_and(|part| part.len() > 8) {
        return error(
            "schema.invalid_decimal_scale",
            path,
            format!("decimal '{raw}' exceeds maximum scale 8"),
        );
    }
    let parsed = Decimal::from_str(raw).map_err(|_| {
        RuleError::new(
            "schema.invalid_decimal",
            path,
            format!("invalid exact decimal string '{raw}'"),
        )
    })?;
    let max = Decimal::from_str(MAX_AMOUNT_ABS).expect("constant decimal");
    if parsed.abs() >= max {
        return error(
            "schema.invalid_decimal_magnitude",
            path,
            "exact decimal magnitude must be less than 1000000000000 for NUMERIC(20,8) rows",
        );
    }
    Ok(if parsed == decimal_zero() {
        decimal_zero()
    } else {
        parsed
    })
}

fn canonical_decimal_string(value: Decimal) -> String {
    if value == decimal_zero() {
        "0".to_string()
    } else {
        value.normalized().to_string()
    }
}

fn parse_date_value(value: &Value, path: &str) -> RuleResult<Date> {
    let raw = scalar_string(value, path)?;
    parse_iso_date(raw, path)
}

fn parse_iso_date(raw: &str, path: &str) -> RuleResult<Date> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return error(
            "schema.invalid_date",
            path,
            format!("invalid ISO calendar date '{raw}'"),
        );
    }
    let year = raw[0..4].parse::<i16>().map_err(|_| {
        RuleError::new(
            "schema.invalid_date",
            path,
            format!("invalid ISO calendar date '{raw}'"),
        )
    })?;
    let month = raw[5..7].parse::<i8>().map_err(|_| {
        RuleError::new(
            "schema.invalid_date",
            path,
            format!("invalid ISO calendar date '{raw}'"),
        )
    })?;
    let day = raw[8..10].parse::<i8>().map_err(|_| {
        RuleError::new(
            "schema.invalid_date",
            path,
            format!("invalid ISO calendar date '{raw}'"),
        )
    })?;
    Date::new(year, month, day).map_err(|_| {
        RuleError::new(
            "schema.invalid_date",
            path,
            format!("invalid ISO calendar date '{raw}'"),
        )
    })
}

fn parse_uuid_value(value: &Value, path: &str) -> RuleResult<Uuid> {
    let raw = scalar_string(value, path)?;
    Uuid::parse_str(raw).map_err(|_| RuleError::new("schema.invalid_uuid", path, format!("invalid UUID '{raw}'")))
}

fn parse_currency(raw: &str, path: &str) -> RuleResult<String> {
    normalize_currency(raw).map_err(|_| {
        RuleError::new(
            "schema.invalid_currency",
            path,
            format!("invalid ISO-4217 currency '{raw}'"),
        )
    })
}

fn validate_text_length(raw: &str, path: &str) -> RuleResult<()> {
    if raw.chars().count() > MAX_TEXT_CHARS {
        return error(
            "limit.max_text_length",
            path,
            format!("text exceeds maximum {MAX_TEXT_CHARS} characters"),
        );
    }
    Ok(())
}

fn validate_normalized_text_length(normalized: &str, path: &str) -> RuleResult<()> {
    if normalized.chars().count() > MAX_TEXT_CHARS {
        return error(
            "limit.max_text_length",
            path,
            format!("normalized text exceeds maximum {MAX_TEXT_CHARS} characters"),
        );
    }
    Ok(())
}

fn decimal_zero() -> Decimal {
    Decimal::from_str("0").expect("zero decimal")
}

pub fn normalize_rule_text(raw: &str) -> String {
    let nfc: String = raw.nfc().collect();
    let folded = default_case_fold_str(&nfc);
    let controls_as_space: String = folded
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    controls_as_space
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect()
}

fn normalize_rule_token(raw: &str) -> String {
    normalize_rule_text(raw)
        .chars()
        .map(|character| if character.is_alphanumeric() { character } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn tokenize_rule_text(normalized: &str) -> impl Iterator<Item = &str> {
    normalized
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
}

fn as_object<'a>(value: &'a Value, path: &str) -> RuleResult<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| RuleError::new("schema.invalid_shape", path, "expected an object"))
}

fn require_keys(object: &Map<String, Value>, expected: &[&str], path: &str) -> RuleResult<()> {
    for key in expected {
        if !object.contains_key(*key) {
            return error("schema.invalid_shape", path, format!("missing required key '{key}'"));
        }
    }
    for key in object.keys() {
        if !expected.contains(&key.as_str()) {
            return error(
                "schema.unknown_field",
                format!("{path}.{key}"),
                format!("unknown key '{key}'"),
            );
        }
    }
    Ok(())
}

fn required_str<'a>(object: &'a Map<String, Value>, key: &str, path: &str) -> RuleResult<&'a str> {
    object.get(key).and_then(Value::as_str).ok_or_else(|| {
        RuleError::new(
            "schema.invalid_shape",
            format!("{path}.{key}"),
            format!("'{key}' must be a string"),
        )
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationContext {
    workspace_timezone: String,
}

impl EvaluationContext {
    pub fn new(workspace_timezone: impl Into<String>) -> RuleResult<Self> {
        let workspace_timezone = workspace_timezone.into();
        if TimeZone::get(&workspace_timezone).is_err() {
            return error(
                "input.invalid_timezone",
                "context.workspace_timezone",
                format!("invalid IANA timezone '{workspace_timezone}'"),
            );
        }
        Ok(Self { workspace_timezone })
    }

    pub fn workspace_timezone(&self) -> &str {
        &self.workspace_timezone
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleRowInput {
    direction: RuleDirection,
    amount: Decimal,
    currency_code: String,
    transaction_date: Date,
    description_normalized: String,
    reference_normalized: Option<String>,
    strong_reference: Option<String>,
    source_channel: String,
    target_kind: String,
    financial_account_id: Option<Uuid>,
}

impl RuleRowInput {
    pub fn from_json(value: &Value) -> RuleResult<Self> {
        let object = as_object(value, "row")?;
        require_keys(
            object,
            &[
                "amount",
                "currency_code",
                "description_normalized",
                "direction",
                "financial_account_id",
                "reference_normalized",
                "source_channel",
                "strong_reference",
                "target_kind",
                "transaction_date",
            ],
            "row",
        )?;
        let direction_raw = required_str(object, "direction", "row")?;
        let direction = RuleDirection::parse(direction_raw)?;
        let amount = parse_decimal_value(&object["amount"], "row.amount")?;
        if amount == decimal_zero() {
            return error(
                "input.zero_amount",
                "row.amount",
                "zero amounts are invalid for canonical commit-candidate rows",
            );
        }
        match direction {
            RuleDirection::Inflow if amount <= decimal_zero() => {
                return error("input.direction_sign", "row.amount", "inflow amount must be positive");
            }
            RuleDirection::Outflow if amount >= decimal_zero() => {
                return error("input.direction_sign", "row.amount", "outflow amount must be negative");
            }
            _ => {}
        }
        let currency_raw = required_str(object, "currency_code", "row")?;
        let currency_code = parse_currency(currency_raw, "row.currency_code")?;
        let transaction_date = parse_date_value(&object["transaction_date"], "row.transaction_date")?;
        let description_raw = required_str(object, "description_normalized", "row")?;
        validate_text_length(description_raw, "row.description_normalized")?;
        let description_normalized = normalize_rule_text(description_raw);
        validate_normalized_text_length(&description_normalized, "row.description_normalized")?;
        if description_normalized.is_empty() {
            return error(
                "input.invalid_text",
                "row.description_normalized",
                "description must normalize non-empty",
            );
        }
        let reference_normalized = nullable_text(object.get("reference_normalized"), "row.reference_normalized")?;
        let strong_reference = nullable_text(object.get("strong_reference"), "row.strong_reference")?;
        let source_raw = required_str(object, "source_channel", "row")?;
        SourceChannel::parse(source_raw)?;
        let target_raw = required_str(object, "target_kind", "row")?;
        TargetKind::parse(target_raw)?;
        let financial_account_id = match object.get("financial_account_id") {
            Some(Value::Null) => None,
            Some(value) => Some(parse_uuid_value(value, "row.financial_account_id")?),
            None => None,
        };
        Ok(Self {
            direction,
            amount,
            currency_code,
            transaction_date,
            description_normalized,
            reference_normalized,
            strong_reference,
            source_channel: source_raw.to_string(),
            target_kind: target_raw.to_string(),
            financial_account_id,
        })
    }
}

fn nullable_text(value: Option<&Value>, path: &str) -> RuleResult<Option<String>> {
    match value {
        Some(Value::Null) | None => Ok(None),
        Some(Value::String(raw)) => {
            validate_text_length(raw, path)?;
            let normalized = normalize_rule_text(raw);
            validate_normalized_text_length(&normalized, path)?;
            if normalized.is_empty() {
                Ok(None)
            } else {
                Ok(Some(normalized))
            }
        }
        Some(_) => error("schema.invalid_shape", path, "expected string or null"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionCandidate {
    pub action_family: RuleActionFamily,
    pub rule_version_hash: String,
    pub canonical_target_key: String,
    pub target_account_id: Option<Uuid>,
    pub target_party_id: Option<Uuid>,
    pub tags: Vec<String>,
    pub target_review_state: Option<ReviewRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputEffect {
    pub action_family: RuleActionFamily,
    pub rule_version_hashes: Vec<String>,
    pub canonical_target_key: String,
    pub target_account_id: Option<Uuid>,
    pub target_party_id: Option<Uuid>,
    pub tags: Vec<String>,
    pub target_review_state: Option<ReviewRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignmentConflict {
    pub action_family: RuleActionFamily,
    pub competing_targets: Vec<String>,
    pub competing_rule_version_hashes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowEvaluation {
    pub row_index: usize,
    pub matched_rule_version_hashes: Vec<String>,
    pub action_candidates: Vec<ActionCandidate>,
    pub effects: Vec<OutputEffect>,
    pub conflicts: Vec<AssignmentConflict>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluationBatch {
    pub rows: Vec<RowEvaluation>,
}

pub fn evaluate_rules(
    rules: &[RuleVersion],
    rows: &[RuleRowInput],
    context: &EvaluationContext,
) -> RuleResult<EvaluationBatch> {
    let _ = &context.workspace_timezone;
    if rows.len() > MAX_INPUT_ROWS {
        return error(
            "limit.max_input_rows",
            "rows",
            format!("{} input rows exceed maximum {MAX_INPUT_ROWS}", rows.len()),
        );
    }
    if rules.len() > MAX_RULES {
        return error(
            "limit.max_rules",
            "rules",
            format!("{} rules exceed maximum {MAX_RULES}", rules.len()),
        );
    }
    let worst_steps = rows.len().saturating_mul(
        rules
            .iter()
            .map(|rule| rule.condition.node_count().saturating_add(rule.actions.len()))
            .sum::<usize>(),
    );
    if worst_steps > MAX_EVALUATION_STEPS {
        return error(
            "limit.max_evaluation_steps",
            "evaluation",
            format!("evaluation requires at most {worst_steps} deterministic steps; maximum is {MAX_EVALUATION_STEPS}"),
        );
    }

    let mut canonical_rules = BTreeMap::<String, RuleVersion>::new();
    for rule in rules {
        canonical_rules
            .entry(rule.canonical_sha256.clone())
            .and_modify(|canonical| {
                if (rule.specificity.origin_rank, rule.priority)
                    > (canonical.specificity.origin_rank, canonical.priority)
                {
                    *canonical = rule.clone();
                }
            })
            .or_insert_with(|| rule.clone());
    }
    let ordered_rules = canonical_rules.into_values().collect::<Vec<_>>();

    let rules_by_hash = ordered_rules
        .iter()
        .map(|rule| (rule.canonical_sha256.as_str(), rule))
        .collect::<BTreeMap<_, _>>();
    let mut evaluations = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        let mut candidates = Vec::new();
        let mut matched_hashes = BTreeSet::new();
        for rule in &ordered_rules {
            let mut steps = 0usize;
            if evaluate_condition(&rule.condition, row, &mut steps)? {
                matched_hashes.insert(rule.canonical_sha256.clone());
                for action in &rule.actions {
                    candidates.push(action_candidate(action, &rule.canonical_sha256));
                }
            }
        }
        candidates.sort_by_key(candidate_key);
        let (effects, conflicts) = compose_candidates(&candidates, &rules_by_hash);
        evaluations.push(RowEvaluation {
            row_index,
            matched_rule_version_hashes: matched_hashes.into_iter().collect(),
            action_candidates: candidates,
            effects,
            conflicts,
        });
    }
    Ok(EvaluationBatch { rows: evaluations })
}

fn action_candidate(action: &RuleAction, hash: &str) -> ActionCandidate {
    match action {
        RuleAction::AssignCategory { target_account_id } => ActionCandidate {
            action_family: RuleActionFamily::AssignCategory,
            rule_version_hash: hash.to_string(),
            canonical_target_key: target_account_id.to_string(),
            target_account_id: Some(*target_account_id),
            target_party_id: None,
            tags: Vec::new(),
            target_review_state: None,
        },
        RuleAction::AssignParty { target_party_id } => ActionCandidate {
            action_family: RuleActionFamily::AssignParty,
            rule_version_hash: hash.to_string(),
            canonical_target_key: target_party_id.to_string(),
            target_account_id: None,
            target_party_id: Some(*target_party_id),
            tags: Vec::new(),
            target_review_state: None,
        },
        RuleAction::AddTag { tags } => ActionCandidate {
            action_family: RuleActionFamily::AddTag,
            rule_version_hash: hash.to_string(),
            canonical_target_key: tags.join("\u{1f}"),
            target_account_id: None,
            target_party_id: None,
            tags: tags.clone(),
            target_review_state: None,
        },
        RuleAction::RouteReview { target_review_state } => ActionCandidate {
            action_family: RuleActionFamily::RouteReview,
            rule_version_hash: hash.to_string(),
            canonical_target_key: target_review_state.as_str().to_string(),
            target_account_id: None,
            target_party_id: None,
            tags: Vec::new(),
            target_review_state: Some(*target_review_state),
        },
    }
}

fn candidate_key(candidate: &ActionCandidate) -> (String, String, String) {
    (
        candidate.action_family.as_str().to_string(),
        candidate.rule_version_hash.clone(),
        candidate.canonical_target_key.clone(),
    )
}

fn effect_key(effect: &OutputEffect) -> (String, String, String) {
    (
        effect.action_family.as_str().to_string(),
        effect.rule_version_hashes.first().cloned().unwrap_or_default(),
        effect.canonical_target_key.clone(),
    )
}

fn compose_candidates(
    candidates: &[ActionCandidate],
    rules_by_hash: &BTreeMap<&str, &RuleVersion>,
) -> (Vec<OutputEffect>, Vec<AssignmentConflict>) {
    let mut effects = Vec::new();
    let mut conflicts = Vec::new();

    for family in [RuleActionFamily::AssignCategory, RuleActionFamily::AssignParty] {
        let family_candidates = candidates
            .iter()
            .filter(|candidate| candidate.action_family == family)
            .collect::<Vec<_>>();
        if family_candidates.is_empty() {
            continue;
        }
        let targets = family_candidates
            .iter()
            .map(|candidate| candidate.canonical_target_key.clone())
            .collect::<BTreeSet<_>>();
        if targets.len() == 1 {
            effects.push(composed_assignment(family, &family_candidates));
            continue;
        }
        if let Some(winner) = strict_assignment_winner(&family_candidates, rules_by_hash) {
            let winner_candidates = family_candidates
                .iter()
                .filter(|candidate| candidate.canonical_target_key == winner.canonical_target_key)
                .copied()
                .collect::<Vec<_>>();
            effects.push(composed_assignment(family, &winner_candidates));
        } else {
            conflicts.push(AssignmentConflict {
                action_family: family,
                competing_targets: targets.into_iter().collect(),
                competing_rule_version_hashes: family_candidates
                    .iter()
                    .map(|candidate| candidate.rule_version_hash.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            });
        }
    }

    let tag_candidates = candidates
        .iter()
        .filter(|candidate| candidate.action_family == RuleActionFamily::AddTag)
        .collect::<Vec<_>>();
    if !tag_candidates.is_empty() {
        let mut tags = BTreeSet::new();
        let mut hashes = BTreeSet::new();
        for candidate in &tag_candidates {
            tags.extend(candidate.tags.iter().cloned());
            hashes.insert(candidate.rule_version_hash.clone());
        }
        let tags = tags.into_iter().collect::<Vec<_>>();
        effects.push(OutputEffect {
            action_family: RuleActionFamily::AddTag,
            rule_version_hashes: hashes.into_iter().collect(),
            canonical_target_key: tags.join("\u{1f}"),
            target_account_id: None,
            target_party_id: None,
            tags,
            target_review_state: None,
        });
    }

    let mut explicit_routes = candidates
        .iter()
        .filter(|candidate| candidate.action_family == RuleActionFamily::RouteReview)
        .collect::<Vec<_>>();
    explicit_routes.sort_by_key(|candidate| {
        (
            candidate
                .target_review_state
                .map(ReviewRoute::severity)
                .unwrap_or_default(),
            candidate.rule_version_hash.clone(),
        )
    });
    if !conflicts.is_empty() {
        let mut hashes = explicit_routes
            .iter()
            .map(|candidate| candidate.rule_version_hash.clone())
            .collect::<BTreeSet<_>>();
        for conflict in &conflicts {
            hashes.extend(conflict.competing_rule_version_hashes.iter().cloned());
        }
        effects.push(OutputEffect {
            action_family: RuleActionFamily::RouteReview,
            rule_version_hashes: hashes.into_iter().collect(),
            canonical_target_key: "needs_review".to_string(),
            target_account_id: None,
            target_party_id: None,
            tags: Vec::new(),
            target_review_state: Some(ReviewRoute::NeedsReview),
        });
    } else if !explicit_routes.is_empty() {
        let selected = explicit_routes
            .iter()
            .max_by_key(|candidate| {
                candidate
                    .target_review_state
                    .map(ReviewRoute::severity)
                    .unwrap_or_default()
            })
            .expect("non-empty routes");
        let state = selected.target_review_state.expect("route candidate state");
        let matching = explicit_routes
            .iter()
            .filter(|candidate| candidate.target_review_state == Some(state))
            .collect::<Vec<_>>();
        let hashes = matching
            .iter()
            .map(|candidate| candidate.rule_version_hash.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        effects.push(OutputEffect {
            action_family: RuleActionFamily::RouteReview,
            rule_version_hashes: hashes,
            canonical_target_key: state.as_str().to_string(),
            target_account_id: None,
            target_party_id: None,
            tags: Vec::new(),
            target_review_state: Some(state),
        });
    }

    effects.sort_by_key(effect_key);
    (effects, conflicts)
}

fn composed_assignment(family: RuleActionFamily, candidates: &[&ActionCandidate]) -> OutputEffect {
    let first = candidates.first().expect("assignment candidates");
    let hashes = candidates
        .iter()
        .map(|candidate| candidate.rule_version_hash.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    OutputEffect {
        action_family: family,
        rule_version_hashes: hashes,
        canonical_target_key: first.canonical_target_key.clone(),
        target_account_id: first.target_account_id,
        target_party_id: first.target_party_id,
        tags: Vec::new(),
        target_review_state: None,
    }
}

fn strict_assignment_winner<'a>(
    candidates: &[&'a ActionCandidate],
    rules_by_hash: &BTreeMap<&str, &RuleVersion>,
) -> Option<&'a ActionCandidate> {
    candidates.iter().copied().find(|possible| {
        candidates.iter().copied().all(|other| {
            possible.canonical_target_key == other.canonical_target_key
                || compare_rule_specificity(
                    rules_by_hash.get(possible.rule_version_hash.as_str()).copied(),
                    rules_by_hash.get(other.rule_version_hash.as_str()).copied(),
                ) == Some(Ordering::Greater)
        })
    })
}

fn compare_rule_specificity(left: Option<&RuleVersion>, right: Option<&RuleVersion>) -> Option<Ordering> {
    let (Some(left), Some(right)) = (left, right) else {
        return None;
    };
    match left.specificity.partial_compare(&right.specificity) {
        Some(Ordering::Equal) => Some(left.priority.cmp(&right.priority)),
        ordering => ordering,
    }
}

fn evaluate_condition(condition: &Condition, row: &RuleRowInput, steps: &mut usize) -> RuleResult<bool> {
    *steps += 1;
    if *steps > MAX_EVALUATION_STEPS {
        return error(
            "limit.max_evaluation_steps",
            "evaluation",
            format!("evaluation exceeds maximum {MAX_EVALUATION_STEPS} deterministic steps"),
        );
    }
    Ok(match condition {
        Condition::All(children) => {
            let mut result = true;
            for child in children {
                if !evaluate_condition(child, row, steps)? {
                    result = false;
                    break;
                }
            }
            result
        }
        Condition::Any(children) => {
            let mut result = false;
            for child in children {
                if evaluate_condition(child, row, steps)? {
                    result = true;
                    break;
                }
            }
            result
        }
        Condition::Not(child) => !evaluate_condition(child, row, steps)?,
        Condition::Predicate(predicate) => evaluate_predicate(predicate, row),
    })
}

fn evaluate_predicate(predicate: &Predicate, row: &RuleRowInput) -> bool {
    if matches!(predicate.op, RuleOperator::IsNull | RuleOperator::IsNotNull) {
        let present = row_value(predicate.field, row).is_some();
        return if predicate.op == RuleOperator::IsNull {
            !present
        } else {
            present
        };
    }
    let Some(actual) = row_value(predicate.field, row) else {
        return false;
    };
    if predicate.field == RuleField::Amount {
        let Some(predicate_currency) = &predicate.currency else {
            return false;
        };
        if row.currency_code != *predicate_currency {
            return false;
        }
    }
    let Some(expected) = &predicate.value else {
        return false;
    };
    match (predicate.op, expected) {
        (RuleOperator::Eq, PredicateValue::Scalar(expected)) => actual == *expected,
        (RuleOperator::Ne, PredicateValue::Scalar(expected)) => actual != *expected,
        (RuleOperator::In, PredicateValue::List(values)) => values.contains(&actual),
        (RuleOperator::Lt, PredicateValue::Scalar(expected)) => scalar_cmp(&actual, expected) == Some(Ordering::Less),
        (RuleOperator::Lte, PredicateValue::Scalar(expected)) => {
            matches!(scalar_cmp(&actual, expected), Some(Ordering::Less | Ordering::Equal))
        }
        (RuleOperator::Gt, PredicateValue::Scalar(expected)) => {
            scalar_cmp(&actual, expected) == Some(Ordering::Greater)
        }
        (RuleOperator::Gte, PredicateValue::Scalar(expected)) => {
            matches!(scalar_cmp(&actual, expected), Some(Ordering::Greater | Ordering::Equal))
        }
        (RuleOperator::DateBetween, PredicateValue::DateRange { start, end }) => {
            let ScalarValue::Date(actual_date) = actual else {
                return false;
            };
            actual_date >= *start && actual_date <= *end
        }
        (RuleOperator::ContainsToken, PredicateValue::Scalar(ScalarValue::Text(token))) => {
            let ScalarValue::Text(text) = actual else {
                return false;
            };
            tokenize_rule_text(&text).any(|candidate| candidate == token)
        }
        (RuleOperator::StartsWith, PredicateValue::Scalar(ScalarValue::Text(prefix))) => {
            let ScalarValue::Text(text) = actual else {
                return false;
            };
            text.starts_with(prefix.as_str())
        }
        (RuleOperator::EndsWith, PredicateValue::Scalar(ScalarValue::Text(suffix))) => {
            let ScalarValue::Text(text) = actual else {
                return false;
            };
            text.ends_with(suffix.as_str())
        }
        _ => false,
    }
}

fn row_value(field: RuleField, row: &RuleRowInput) -> Option<ScalarValue> {
    match field {
        RuleField::Direction => Some(ScalarValue::Direction(row.direction)),
        RuleField::Amount => Some(ScalarValue::Decimal(row.amount.clone())),
        RuleField::CurrencyCode => Some(ScalarValue::Currency(row.currency_code.clone())),
        RuleField::TransactionDate => Some(ScalarValue::Date(row.transaction_date)),
        RuleField::DescriptionNormalized => Some(ScalarValue::Text(row.description_normalized.clone())),
        RuleField::ReferenceNormalized => row.reference_normalized.clone().map(ScalarValue::Text),
        RuleField::StrongReference => row.strong_reference.clone().map(ScalarValue::Text),
        RuleField::SourceChannel => SourceChannel::parse(&row.source_channel)
            .ok()
            .map(ScalarValue::SourceChannel),
        RuleField::TargetKind => TargetKind::parse(&row.target_kind).ok().map(ScalarValue::TargetKind),
        RuleField::FinancialAccountId => row.financial_account_id.map(ScalarValue::Uuid),
    }
}

fn scalar_cmp(left: &ScalarValue, right: &ScalarValue) -> Option<Ordering> {
    match (left, right) {
        (ScalarValue::Decimal(left), ScalarValue::Decimal(right)) => Some(left.cmp(right)),
        (ScalarValue::Date(left), ScalarValue::Date(right)) => Some(left.cmp(right)),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Specificity {
    origin_rank: u8,
    account: bool,
    source: bool,
    direction: bool,
    reference_rank: u8,
    amount_range: Interval<Decimal>,
    date_range: Interval<Date>,
}

impl Specificity {
    fn extract(condition: &Condition, origin: RuleOrigin) -> Self {
        let mut predicates = Vec::new();
        collect_required_predicates(condition, &mut predicates);
        let mut specificity = Self {
            origin_rank: origin.rank(),
            account: false,
            source: false,
            direction: false,
            reference_rank: 0,
            amount_range: Interval::unbounded(),
            date_range: Interval::unbounded(),
        };
        for predicate in predicates {
            match predicate.field {
                RuleField::FinancialAccountId if matches!(predicate.op, RuleOperator::Eq | RuleOperator::In) => {
                    specificity.account = true;
                }
                RuleField::SourceChannel if matches!(predicate.op, RuleOperator::Eq | RuleOperator::In) => {
                    specificity.source = true;
                }
                RuleField::Direction if matches!(predicate.op, RuleOperator::Eq | RuleOperator::In) => {
                    specificity.direction = true;
                }
                RuleField::ReferenceNormalized => {
                    let rank = match predicate.op {
                        RuleOperator::Eq | RuleOperator::In => 2,
                        RuleOperator::ContainsToken | RuleOperator::StartsWith | RuleOperator::EndsWith => 1,
                        _ => 0,
                    };
                    specificity.reference_rank = specificity.reference_rank.max(rank);
                }
                RuleField::Amount => {
                    if let Some(interval) = amount_interval(predicate) {
                        specificity.amount_range = specificity.amount_range.intersect(interval);
                    }
                }
                RuleField::TransactionDate => {
                    if let Some(interval) = date_interval(predicate) {
                        specificity.date_range = specificity.date_range.intersect(interval);
                    }
                }
                _ => {}
            }
        }
        specificity
    }

    fn partial_compare(&self, other: &Self) -> Option<Ordering> {
        let dimensions = [
            Some(self.origin_rank.cmp(&other.origin_rank)),
            Some(self.account.cmp(&other.account)),
            Some(self.source.cmp(&other.source)),
            Some(self.direction.cmp(&other.direction)),
            Some(self.reference_rank.cmp(&other.reference_rank)),
            interval_partial_compare(&self.amount_range, &other.amount_range),
            interval_partial_compare(&self.date_range, &other.date_range),
        ];
        if dimensions.iter().all(|ordering| *ordering == Some(Ordering::Equal)) {
            return Some(Ordering::Equal);
        }
        if dimensions
            .iter()
            .all(|ordering| matches!(ordering, Some(Ordering::Greater | Ordering::Equal)))
            && dimensions.contains(&Some(Ordering::Greater))
        {
            return Some(Ordering::Greater);
        }
        if dimensions
            .iter()
            .all(|ordering| matches!(ordering, Some(Ordering::Less | Ordering::Equal)))
            && dimensions.contains(&Some(Ordering::Less))
        {
            return Some(Ordering::Less);
        }
        None
    }
}

fn interval_partial_compare<T: Ord + Clone>(left: &Interval<T>, right: &Interval<T>) -> Option<Ordering> {
    if left == right {
        Some(Ordering::Equal)
    } else if left.contained_in(right) {
        Some(Ordering::Greater)
    } else if right.contained_in(left) {
        Some(Ordering::Less)
    } else {
        None
    }
}

fn collect_required_predicates<'a>(condition: &'a Condition, predicates: &mut Vec<&'a Predicate>) {
    match condition {
        Condition::All(children) => {
            for child in children {
                collect_required_predicates(child, predicates);
            }
        }
        Condition::Predicate(predicate) => predicates.push(predicate),
        Condition::Any(_) | Condition::Not(_) => {}
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Interval<T> {
    lower: Bound<T>,
    upper: Bound<T>,
}

impl<T: Ord + Clone> Interval<T> {
    fn unbounded() -> Self {
        Self {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            lower: tighter_lower(self.lower, other.lower),
            upper: tighter_upper(self.upper, other.upper),
        }
    }

    fn contained_in(&self, outer: &Self) -> bool {
        lower_within(&self.lower, &outer.lower) && upper_within(&self.upper, &outer.upper)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Bound<T> {
    Unbounded,
    Inclusive(T),
    Exclusive(T),
}

fn tighter_lower<T: Ord + Clone>(left: Bound<T>, right: Bound<T>) -> Bound<T> {
    match (left, right) {
        (Bound::Unbounded, bound) | (bound, Bound::Unbounded) => bound,
        (Bound::Inclusive(left), Bound::Inclusive(right)) => Bound::Inclusive(left.max(right)),
        (Bound::Exclusive(left), Bound::Exclusive(right)) => Bound::Exclusive(left.max(right)),
        (Bound::Inclusive(left), Bound::Exclusive(right)) => match left.cmp(&right) {
            Ordering::Greater => Bound::Inclusive(left),
            _ => Bound::Exclusive(right),
        },
        (Bound::Exclusive(left), Bound::Inclusive(right)) => match left.cmp(&right) {
            Ordering::Greater | Ordering::Equal => Bound::Exclusive(left),
            Ordering::Less => Bound::Inclusive(right),
        },
    }
}

fn tighter_upper<T: Ord + Clone>(left: Bound<T>, right: Bound<T>) -> Bound<T> {
    match (left, right) {
        (Bound::Unbounded, bound) | (bound, Bound::Unbounded) => bound,
        (Bound::Inclusive(left), Bound::Inclusive(right)) => Bound::Inclusive(left.min(right)),
        (Bound::Exclusive(left), Bound::Exclusive(right)) => Bound::Exclusive(left.min(right)),
        (Bound::Inclusive(left), Bound::Exclusive(right)) => match left.cmp(&right) {
            Ordering::Less => Bound::Inclusive(left),
            _ => Bound::Exclusive(right),
        },
        (Bound::Exclusive(left), Bound::Inclusive(right)) => match left.cmp(&right) {
            Ordering::Less | Ordering::Equal => Bound::Exclusive(left),
            Ordering::Greater => Bound::Inclusive(right),
        },
    }
}

fn lower_within<T: Ord>(inner: &Bound<T>, outer: &Bound<T>) -> bool {
    match (inner, outer) {
        (_, Bound::Unbounded) => true,
        (Bound::Unbounded, _) => false,
        (inner_bound, outer_bound) => {
            let (inner_value, inner_inclusive) = bound_parts(inner_bound);
            let (outer_value, outer_inclusive) = bound_parts(outer_bound);
            match inner_value.cmp(outer_value) {
                Ordering::Greater => true,
                Ordering::Less => false,
                Ordering::Equal => outer_inclusive || !inner_inclusive,
            }
        }
    }
}

fn upper_within<T: Ord>(inner: &Bound<T>, outer: &Bound<T>) -> bool {
    match (inner, outer) {
        (_, Bound::Unbounded) => true,
        (Bound::Unbounded, _) => false,
        (inner_bound, outer_bound) => {
            let (inner_value, inner_inclusive) = bound_parts(inner_bound);
            let (outer_value, outer_inclusive) = bound_parts(outer_bound);
            match inner_value.cmp(outer_value) {
                Ordering::Less => true,
                Ordering::Greater => false,
                Ordering::Equal => outer_inclusive || !inner_inclusive,
            }
        }
    }
}

fn bound_parts<T>(bound: &Bound<T>) -> (&T, bool) {
    match bound {
        Bound::Inclusive(value) => (value, true),
        Bound::Exclusive(value) => (value, false),
        Bound::Unbounded => unreachable!("unbounded bounds are handled before comparison"),
    }
}

fn amount_interval(predicate: &Predicate) -> Option<Interval<Decimal>> {
    let scalar = match &predicate.value {
        Some(PredicateValue::Scalar(ScalarValue::Decimal(value))) => value.clone(),
        _ => return None,
    };
    match predicate.op {
        RuleOperator::Eq => Some(Interval {
            lower: Bound::Inclusive(scalar.clone()),
            upper: Bound::Inclusive(scalar),
        }),
        RuleOperator::Lt => Some(Interval {
            lower: Bound::Unbounded,
            upper: Bound::Exclusive(scalar),
        }),
        RuleOperator::Lte => Some(Interval {
            lower: Bound::Unbounded,
            upper: Bound::Inclusive(scalar),
        }),
        RuleOperator::Gt => Some(Interval {
            lower: Bound::Exclusive(scalar),
            upper: Bound::Unbounded,
        }),
        RuleOperator::Gte => Some(Interval {
            lower: Bound::Inclusive(scalar),
            upper: Bound::Unbounded,
        }),
        _ => None,
    }
}

fn date_interval(predicate: &Predicate) -> Option<Interval<Date>> {
    match (&predicate.value, predicate.op) {
        (Some(PredicateValue::Scalar(ScalarValue::Date(value))), RuleOperator::Eq) => Some(Interval {
            lower: Bound::Inclusive(*value),
            upper: Bound::Inclusive(*value),
        }),
        (Some(PredicateValue::Scalar(ScalarValue::Date(value))), RuleOperator::Lt) => Some(Interval {
            lower: Bound::Unbounded,
            upper: Bound::Exclusive(*value),
        }),
        (Some(PredicateValue::Scalar(ScalarValue::Date(value))), RuleOperator::Lte) => Some(Interval {
            lower: Bound::Unbounded,
            upper: Bound::Inclusive(*value),
        }),
        (Some(PredicateValue::Scalar(ScalarValue::Date(value))), RuleOperator::Gt) => Some(Interval {
            lower: Bound::Exclusive(*value),
            upper: Bound::Unbounded,
        }),
        (Some(PredicateValue::Scalar(ScalarValue::Date(value))), RuleOperator::Gte) => Some(Interval {
            lower: Bound::Inclusive(*value),
            upper: Bound::Unbounded,
        }),
        (Some(PredicateValue::DateRange { start, end }), RuleOperator::DateBetween) => Some(Interval {
            lower: Bound::Inclusive(*start),
            upper: Bound::Inclusive(*end),
        }),
        _ => None,
    }
}
