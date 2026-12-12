use std::collections::{BTreeMap, BTreeSet};

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounting::bank_reference::{
    BankReferenceMatch, find_bank_reference_match, normalize_bank_reference, strong_bank_reference,
};
use crate::accounting::money::normalize_currency;
use crate::accounting::parse_import_decimal;
use crate::ingestion::manual_csv::normalize_manual_csv_text;
use crate::ingestion::{
    CommitState, EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDedupeHashInput,
    ItemDirection, NewEnvelope, NewItem, ReviewState, SourceChannel, item_dedupe_hash,
};
use crate::lock_order::lock_financial_account_scopes;
use crate::migration::dependency_input_sha256;
use crate::migration::file_import::parse_migration_date;
use crate::migration::mapping_review::{canonical_mapping_text, load_reference_target_snapshot};

pub(crate) const BANK_STAGING_VERSION: &str = "bank-transaction-staging-v1";
const STAGE_OPERATION_KEY: &str = "stage-bank-transactions";
const STAGE_ORDERING_INDEX: i32 = 30;
const LINK_ROLE_PRIMARY: &str = "primary";
const LINK_ROLE_FINANCIAL_SCOPE: &str = "financial-account-scope";
const NUMERIC_20_8_EXCLUSIVE_MAGNITUDE: i64 = 1_000_000_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct BankStagingResult {
    pub batch_id: Uuid,
    pub operation_id: Uuid,
    pub status: String,
    pub idempotent_replay: bool,
    pub envelope_count: i64,
    pub item_count: i64,
    pub target_link_count: i64,
    pub outcomes: Vec<BankStagingOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct BankStagingOutcome {
    pub object_identity_id: Uuid,
    pub migration_object_id: Uuid,
    pub object_version_number: i32,
    pub envelope_id: Uuid,
    pub item_id: Uuid,
    pub financial_account_id: Uuid,
    pub envelope_link_id: Uuid,
    pub item_link_id: Uuid,
    pub financial_account_link_id: Uuid,
    pub external_line_id: String,
    pub payload_sha256: String,
    pub object_dedupe_sha256: String,
    pub normalized_payload_sha256: String,
    pub dedupe_hash: String,
}

pub struct BankTransactionStagingService;

impl BankTransactionStagingService {
    /// Must run inside `with_workspace_context`: staging is one tenant transaction.
    pub async fn stage(workspace_id: Uuid, batch_id: Uuid, actor_user_id: i64) -> laravel::Result<BankStagingResult> {
        validate_actor(workspace_id, actor_user_id).await?;
        let staging_lock_key = format!("migration-bank-transaction-staging:{workspace_id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({staging_lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(workspace_id, batch_id).await?;
        let request_sha256 = dependency_input_sha256(&json!({
            "batch_id": batch_id,
            "operation_type": "stage_bank_transactions",
            "staging_version": BANK_STAGING_VERSION,
        }));
        if let Some(operation) = load_operation(workspace_id, batch_id).await? {
            if operation.request_sha256 != request_sha256 {
                return Err(conflict(
                    "bank-transaction staging operation request hash does not match the stored immutable operation",
                ));
            }
            if operation.status != "succeeded" {
                return Err(conflict(
                    "bank-transaction staging operation exists in a non-terminal state and cannot be replayed exactly",
                ));
            }
            return load_replay_result(workspace_id, batch_id, operation.id, operation.result_sha256).await;
        }
        if batch.status != "committing" {
            return Err(unprocessable(
                "bank-transaction staging requires the batch to be in committing status",
            ));
        }
        if batch.batch_kind != "initial_migration" {
            return Err(conflict(
                "bank-transaction staging is limited to initial migration batches; delta and remediation batch semantics are later lanes",
            ));
        }
        validate_precommit_report(workspace_id, batch_id).await?;
        load_succeeded_reference_operation(workspace_id, batch_id).await?;
        validate_journal_history_dependency(workspace_id, batch_id).await?;

        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, {STAGE_OPERATION_KEY}, 'stage_bank_transactions', {STAGE_ORDERING_INDEX},
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
        insert_operation_dependencies(workspace_id, batch_id, operation_id).await?;
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "pending",
            "running",
            0,
            1,
            None,
            None,
            actor_user_id,
        )
        .await?;

        let source_rows = load_bank_objects(workspace_id, batch_id).await?;
        let candidates = load_financial_account_candidates(workspace_id, batch.root_batch_id).await?;
        if !source_rows.is_empty() && candidates.is_empty() {
            return Err(unprocessable(
                "bank-transaction staging requires at least one applied financial-account ownership link",
            ));
        }
        let mut plans = Vec::new();
        for row in &source_rows {
            plans.push(materialize_row(workspace_id, batch_id, row, &candidates)?);
        }
        let financial_account_ids = plans
            .iter()
            .map(|plan| plan.financial_account_id)
            .collect::<BTreeSet<_>>();
        lock_financial_account_scopes(workspace_id, financial_account_ids).await?;
        revalidate_financial_accounts(workspace_id, &plans).await?;

        let mut duplicate_groups: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        // Strong references only identify duplicates within one financial-account scope;
        // amount, date, direction, and description differences still require human review there.
        let mut strong_reference_groups: BTreeMap<(Uuid, String), Vec<Uuid>> = BTreeMap::new();
        for plan in &plans {
            duplicate_groups
                .entry(plan.dedupe_hash.clone())
                .or_default()
                .push(plan.object_identity_id);
            if let Some(strong_reference) = &plan.strong_reference {
                strong_reference_groups
                    .entry((plan.financial_account_id, strong_reference.clone()))
                    .or_default()
                    .push(plan.object_identity_id);
            }
        }

        let actor = IngestionActor::user(actor_user_id, operation_correlation_id);
        let mut outcomes = Vec::new();
        for plan in plans {
            let duplicate_object_ids = duplicate_groups.get(&plan.dedupe_hash);
            let strong_reference_object_ids = plan
                .strong_reference
                .as_ref()
                .and_then(|reference| strong_reference_groups.get(&(plan.financial_account_id, reference.clone())));
            let outcome = stage_row(
                workspace_id,
                batch_id,
                operation_id,
                actor,
                plan,
                DuplicateEvidence {
                    dedupe_object_ids: duplicate_object_ids,
                    strong_reference_object_ids,
                    excluded_staging_item_id: None,
                },
                operation_correlation_id,
            )
            .await?;
            outcomes.push(outcome);
        }
        sort_outcomes(&mut outcomes);
        let envelope_count = outcomes.len() as i64;
        let item_count = outcomes.len() as i64;
        let target_link_count = (outcomes.len() * 3) as i64;
        let result_json = canonical_result_json(
            batch_id,
            operation_id,
            envelope_count,
            item_count,
            target_link_count,
            &outcomes,
        );
        let result_sha256 = dependency_input_sha256(&result_json);
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "running",
            "succeeded",
            1,
            1,
            Some(result_sha256.as_str()),
            None,
            actor_user_id,
        )
        .await?;

        Ok(BankStagingResult {
            batch_id,
            operation_id,
            status: "succeeded".to_string(),
            idempotent_replay: false,
            envelope_count,
            item_count,
            target_link_count,
            outcomes,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) struct BankRemediationOutcome {
    pub(crate) object_identity_id: Uuid,
    pub(crate) migration_object_id: Uuid,
    pub(crate) original_ingestion_item_id: Uuid,
    pub(crate) original_ingestion_envelope_id: Uuid,
    pub(crate) replacement_ingestion_item_id: Uuid,
    pub(crate) replacement_ingestion_envelope_id: Uuid,
    pub(crate) retracted_link_count: i64,
}

#[derive(db::FromRow)]
struct BankOriginalLinkRow {
    target_type: String,
    assertion_state: String,
    operation_id: Option<Uuid>,
    ingestion_envelope_id: Option<Uuid>,
    ingestion_item_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct BankOriginalEffectRow {
    id: Uuid,
    envelope_id: Uuid,
    commit_state: String,
    ingestion_state: String,
    amount: Decimal,
    currency_code: String,
    dedupe_hash: String,
    description: String,
    description_normalized: String,
    direction: String,
    external_line_id: Option<String>,
    payee_name: Option<String>,
    reference: Option<String>,
    row_index: i32,
    strong_reference: Option<String>,
    transaction_date: laravel::time::civil::Date,
}

#[derive(db::FromRow)]
struct BankOriginalEnvelopeRow {
    id: Uuid,
    external_object_id: Option<String>,
    financial_account_id: Option<Uuid>,
    ingestion_idempotency_key: String,
    normalization_version: Option<String>,
    normalized_payload_sha256: Option<String>,
    parser_version: Option<String>,
    payload_sha256: String,
    source_channel: String,
    source_key: String,
    target_kind: String,
}

/// Rejects an erroneous uncommitted migration staging row and restages the same immutable
/// oracle object as a new additive staging effect. Rejection uses the ordinary ingestion
/// lifecycle; generated-lineage correction is append-only retraction plus replacement links.
pub(crate) async fn remediate_objects(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    object_identity_ids: &[Uuid],
    actor_user_id: i64,
    operation_correlation_id: Uuid,
) -> laravel::Result<Vec<BankRemediationOutcome>> {
    if object_identity_ids.is_empty() {
        return Ok(Vec::new());
    }
    let batch = load_batch_for_update(workspace_id, batch_id).await?;
    if batch.batch_kind != "corrective_remediation" || batch.status != "committing" {
        return Err(conflict(
            "bank staging remediation requires a corrective-remediation batch in committing status",
        ));
    }
    let source_rows = load_bank_objects(workspace_id, batch_id).await?;
    let rows_by_object = source_rows
        .into_iter()
        .map(|row| (row.object_identity_id, row))
        .collect::<BTreeMap<_, _>>();
    let candidates = load_financial_account_candidates(workspace_id, batch.root_batch_id).await?;
    let actor = IngestionActor::user(actor_user_id, operation_correlation_id);
    let mut outcomes = Vec::new();
    for object_identity_id in object_identity_ids {
        let source = rows_by_object.get(object_identity_id).ok_or_else(|| {
            unprocessable(format!(
                "corrective remediation batch does not contain copied source evidence for bank object {object_identity_id}"
            ))
        })?;
        let (original_item_id, original_envelope_id) =
            find_original_bank_effect(workspace_id, batch.root_batch_id, *object_identity_id).await?;
        let original_item = load_original_bank_item(workspace_id, original_item_id).await?;
        if original_item.envelope_id != original_envelope_id {
            return Err(conflict(
                "corrective bank remediation original item is not owned by its original generated envelope",
            ));
        }
        if !matches!(original_item.commit_state.as_str(), "not_ready" | "ready_to_commit") {
            return Err(conflict(format!(
                "bank ingestion item {original_item_id} is already committed or otherwise outside the supported uncommitted remediation path"
            )));
        }
        if original_item.ingestion_state != "normalized" {
            return Err(conflict(format!(
                "bank ingestion item {original_item_id} is not a normalized staging row and requires manual remediation review"
            )));
        }

        let mut plan = materialize_row(workspace_id, batch_id, source, &candidates)?;
        plan.remediation_supersession = true;
        lock_financial_account_scopes(workspace_id, [plan.financial_account_id]).await?;

        IngestionService::transition_review_state(
            workspace_id,
            original_item_id,
            ReviewState::Rejected,
            actor,
            Some("corrective migration remediation rejects the erroneous staged effect".to_string()),
        )
        .await?;
        IngestionService::transition_commit_state(
            workspace_id,
            original_item_id,
            CommitState::CommitNotApplicable,
            actor,
            Some("corrective migration remediation makes the rejected staging effect non-committable".to_string()),
        )
        .await?;

        let retracted_link_count = retract_bank_operation_links(
            workspace_id,
            operation_id,
            *object_identity_id,
            source.migration_object_id,
            actor_user_id,
            operation_correlation_id,
        )
        .await?;
        let replacement = stage_row(
            workspace_id,
            batch_id,
            operation_id,
            actor,
            plan,
            DuplicateEvidence {
                dedupe_object_ids: None,
                strong_reference_object_ids: None,
                excluded_staging_item_id: Some(original_item_id),
            },
            operation_correlation_id,
        )
        .await?;

        let original_envelope = load_original_bank_envelope(workspace_id, original_envelope_id).await?;
        let item_hash = item_target_hash_evidence(&IngestionItemTargetEvidence {
            amount: original_item.amount.clone(),
            currency_code: original_item.currency_code.clone(),
            dedupe_hash: original_item.dedupe_hash.clone(),
            description: original_item.description.clone(),
            description_normalized: original_item.description_normalized.clone(),
            direction: original_item.direction.clone(),
            envelope_id: original_item.envelope_id,
            external_line_id: original_item.external_line_id.clone(),
            id: original_item.id,
            payee_name: original_item.payee_name.clone(),
            reference: original_item.reference.clone(),
            row_index: original_item.row_index,
            strong_reference: original_item.strong_reference.clone(),
            transaction_date: original_item.transaction_date,
        });
        let envelope_hash = envelope_target_hash_evidence(&IngestionEnvelopeTargetEvidence {
            external_object_id: original_envelope.external_object_id.clone(),
            financial_account_id: original_envelope.financial_account_id,
            id: original_envelope.id,
            ingestion_idempotency_key: original_envelope.ingestion_idempotency_key.clone(),
            normalization_version: original_envelope.normalization_version.clone(),
            normalized_payload_sha256: original_envelope.normalized_payload_sha256.clone(),
            parser_version: original_envelope.parser_version.clone(),
            payload_sha256: original_envelope.payload_sha256.clone(),
            source_channel: original_envelope.source_channel.clone(),
            source_key: original_envelope.source_key.clone(),
            target_kind: original_envelope.target_kind.clone(),
        });
        insert_bank_evidence_link(
            workspace_id,
            *object_identity_id,
            source.migration_object_id,
            "ingestion_item",
            "remediated_ingestion_item",
            original_item_id,
            &item_hash,
            operation_id,
            actor_user_id,
            operation_correlation_id,
        )
        .await?;
        insert_bank_evidence_link(
            workspace_id,
            *object_identity_id,
            source.migration_object_id,
            "ingestion_envelope",
            "remediated_ingestion_envelope",
            original_envelope_id,
            &envelope_hash,
            operation_id,
            actor_user_id,
            operation_correlation_id,
        )
        .await?;

        outcomes.push(BankRemediationOutcome {
            object_identity_id: *object_identity_id,
            migration_object_id: source.migration_object_id,
            original_ingestion_item_id: original_item_id,
            original_ingestion_envelope_id: original_envelope_id,
            replacement_ingestion_item_id: replacement.item_id,
            replacement_ingestion_envelope_id: replacement.envelope_id,
            retracted_link_count,
        });
    }
    Ok(outcomes)
}

async fn find_original_bank_effect(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    object_identity_id: Uuid,
) -> laravel::Result<(Uuid, Uuid)> {
    let rows: Vec<BankOriginalLinkRow> = db::query!(
        "SELECT links.target_type, links.assertion_state, links.operation_id,
                links.ingestion_envelope_id, links.ingestion_item_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.object_identity_id = {object_identity_id}
           AND links.link_kind = 'ownership'
           AND links.link_role = 'primary'
           AND links.target_type IN ('ingestion_envelope', 'ingestion_item')
         ORDER BY links.target_type ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest = BTreeMap::<String, BankOriginalLinkRow>::new();
    for row in rows {
        latest.entry(row.target_type.clone()).or_insert(row);
    }
    let Some(item) = latest.get("ingestion_item") else {
        return Err(conflict(
            "corrective bank remediation requires original ingestion-item ownership lineage",
        ));
    };
    let Some(envelope) = latest.get("ingestion_envelope") else {
        return Err(conflict(
            "corrective bank remediation requires original ingestion-envelope ownership lineage",
        ));
    };
    if item.assertion_state != "linked" || envelope.assertion_state != "linked" {
        return Err(conflict(
            "corrective bank remediation requires active original staging ownership lineage; already-retracted lineage requires manual review",
        ));
    }
    if item.operation_id != envelope.operation_id || item.operation_id.is_none() {
        return Err(conflict(
            "corrective bank remediation requires original item and envelope effects from one atomic staging operation",
        ));
    }
    let item_id = item
        .ingestion_item_id
        .ok_or_else(|| conflict("original bank item lineage is missing its typed target"))?;
    let envelope_id = envelope
        .ingestion_envelope_id
        .ok_or_else(|| conflict("original bank envelope lineage is missing its typed target"))?;
    Ok((item_id, envelope_id))
}

async fn load_original_bank_item(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<BankOriginalEffectRow> {
    db::query!(
        "SELECT id, envelope_id, commit_state, ingestion_state, amount, currency_code,
                dedupe_hash, description, description_normalized, direction, external_line_id,
                payee_name, reference, row_index, strong_reference, transaction_date
         FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| conflict("corrective remediation original ingestion item is missing"))
}

async fn load_original_bank_envelope(
    workspace_id: Uuid,
    envelope_id: Uuid,
) -> laravel::Result<BankOriginalEnvelopeRow> {
    db::query!(
        "SELECT id, external_object_id, financial_account_id, ingestion_idempotency_key, normalization_version,
                normalized_payload_sha256, parser_version, payload_sha256, source_channel, source_key, target_kind
         FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| conflict("corrective remediation original ingestion envelope is missing"))
}

async fn retract_bank_operation_links(
    workspace_id: Uuid,
    corrective_operation_id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<i64> {
    #[derive(db::FromRow)]
    struct HeadRow {
        id: Uuid,
        link_kind: String,
        target_type: String,
        link_role: String,
        assertion_state: String,
    }
    let rows: Vec<HeadRow> = db::query!(
        "SELECT id, link_kind, target_type, link_role, assertion_state
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
         ORDER BY link_kind ASC, target_type ASC, link_role ASC, link_version DESC, id ASC"
    )
    .select_as()
    .await?;
    let mut heads = BTreeMap::<(String, String, String), HeadRow>::new();
    for row in rows {
        heads
            .entry((row.link_kind.clone(), row.target_type.clone(), row.link_role.clone()))
            .or_insert(row);
    }
    let mut retracted = 0_i64;
    for ((_kind, target_type, _role), head) in heads {
        if head.assertion_state != "linked" {
            return Err(conflict(
                "corrective bank remediation cannot extend already-retracted staging lineage",
            ));
        }
        let is_remediation_artifact_evidence = head.link_kind == "evidence"
            && matches!(
                head.link_role.as_str(),
                "remediated_ingestion_item" | "remediated_ingestion_envelope"
            );
        if !is_remediation_artifact_evidence
            && matches!(
                target_type.as_str(),
                "ingestion_envelope" | "ingestion_item" | "financial_account"
            )
        {
            let new_id = str::uuid();
            let old_id = head.id;
            let reason = "corrective remediation retracts erroneous generated bank staging lineage";
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, account_id, party_id, tax_code_id, dimension_id,
                     financial_account_id, journal_header_id, journal_line_id, ingestion_envelope_id,
                     ingestion_item_id, reconciliation_id, statement_line_id, migration_exception_id,
                     target_hash_sha256, target_version, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 )
                 SELECT {new_id}, workspace_id, object_identity_id, {migration_object_id}, link_kind, target_type, link_role,
                     link_version + 1, id, account_id, party_id, tax_code_id, dimension_id,
                     financial_account_id, journal_header_id, journal_line_id, ingestion_envelope_id,
                     ingestion_item_id, reconciliation_id, statement_line_id, migration_exception_id,
                     target_hash_sha256, target_version, action, 'retracted_error', {reason},
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, {corrective_operation_id}, 'user', {actor_user_id}, {correlation_id}
                 FROM migration_target_links
                 WHERE workspace_id = {workspace_id} AND id = {old_id}"
            )
            .insert()
            .await?;
            retracted += 1;
        }
    }
    Ok(retracted)
}

#[allow(clippy::too_many_arguments)]
async fn insert_bank_evidence_link(
    workspace_id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    target_type: &str,
    link_role: &str,
    target_id: Uuid,
    target_hash: &str,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<Uuid> {
    #[derive(db::FromRow)]
    struct EvidenceHeadRow {
        id: Uuid,
        link_version: i32,
        assertion_state: String,
    }
    let head: Option<EvidenceHeadRow> = db::query!(
        "SELECT id, link_version, assertion_state
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
           AND link_kind = 'evidence'
           AND target_type = {target_type}
           AND link_role = {link_role}
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    if head.as_ref().is_some_and(|row| row.assertion_state != "linked") {
        return Err(conflict(
            "corrective bank remediation cannot extend retracted rejected-effect evidence lineage",
        ));
    }
    let link_version = head.as_ref().map_or(1, |row| row.link_version + 1);
    let supersedes_link_id = head.as_ref().map(|row| row.id);
    let id = str::uuid();
    let reason = "corrective remediation immutable rejected-effect evidence";
    match target_type {
        "ingestion_item" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, ingestion_item_id, target_hash_sha256, action, assertion_state, reason,
                     operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'evidence', 'ingestion_item', {link_role},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, 'evidenced', 'linked', {reason},
                     {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "ingestion_envelope" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, ingestion_envelope_id, target_hash_sha256, action, assertion_state, reason,
                     operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'evidence', 'ingestion_envelope', {link_role},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, 'evidenced', 'linked', {reason},
                     {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        _ => {
            return Err(laravel::Error::msg(
                "unsupported corrective ingestion evidence target type",
            ));
        }
    }
    Ok(id)
}

#[derive(db::FromRow)]
struct BatchRow {
    status: String,
    root_batch_id: Uuid,
    batch_kind: String,
}

async fn validate_actor(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    if !matches!(role.as_deref(), Some("owner" | "admin" | "accountant")) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only owner, admin, or accountant workspace members may stage migration bank transactions",
        ));
    }
    Ok(())
}

async fn load_batch_for_update(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT status, root_batch_id, batch_kind, functional_currency
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

#[derive(db::FromRow)]
struct OperationRow {
    id: Uuid,
    status: String,
    request_sha256: String,
    result_sha256: Option<String>,
}

async fn load_operation(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        "SELECT id, status, request_sha256, result_sha256
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {STAGE_OPERATION_KEY}"
    )
    .select_one_as()
    .await
}

async fn validate_precommit_report(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    let passed: bool = db::query!(
        "SELECT EXISTS(
             SELECT 1 FROM migration_verification_reports
             WHERE workspace_id = {workspace_id}
               AND batch_id = {batch_id}
               AND verification_type = 'pre_commit_validation'
               AND overall_result = 'passed'
         )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !passed {
        return Err(unprocessable(
            "bank-transaction staging requires a passed pre-commit validation report",
        ));
    }
    Ok(())
}

async fn load_succeeded_reference_operation(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Uuid> {
    let operation_id: Option<Uuid> = db::query!(
        "SELECT id FROM migration_operations
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND operation_type = 'apply_reference_data'
           AND status = 'succeeded'"
    )
    .scalar()
    .await?;
    operation_id.ok_or_else(|| {
        unprocessable(
            "bank-transaction staging requires completed reference-data application for financial-account mappings",
        )
    })
}

async fn validate_journal_history_dependency(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    let journal_object_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_objects
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND source_object_type IN ('journal_entry', 'opening_balance')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    // Initial snapshot membership is immutable. With no journal source objects, no
    // migration journal can appear later, so the journal-first dependency is trivially satisfied.
    if journal_object_count == 0 {
        return Ok(());
    }
    let committed: bool = db::query!(
        "SELECT EXISTS(
             SELECT 1 FROM migration_operations
             WHERE workspace_id = {workspace_id}
               AND batch_id = {batch_id}
               AND operation_type = 'commit_journal_history'
               AND status = 'succeeded'
         )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !committed {
        return Err(unprocessable(
            "bank-transaction staging requires successful journal-history commit before staging because the batch contains journal source objects",
        ));
    }
    Ok(())
}

async fn insert_operation_dependencies(workspace_id: Uuid, batch_id: Uuid, operation_id: Uuid) -> laravel::Result<()> {
    let dependencies: Vec<Uuid> = db::query!(
        "SELECT id FROM migration_operations
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND operation_type IN ('normalize', 'refresh_delta', 'validate_pre_commit', 'apply_reference_data', 'commit_journal_history')
           AND ordering_index < {STAGE_ORDERING_INDEX}
         ORDER BY ordering_index ASC, id ASC"
    )
    .select_as()
    .await?;
    for depends_on_operation_id in dependencies {
        let id = str::uuid();
        db::query!(
            "INSERT INTO migration_operation_dependencies (
                 id, workspace_id, batch_id, operation_id, depends_on_operation_id
             ) VALUES ({id}, {workspace_id}, {batch_id}, {operation_id}, {depends_on_operation_id})"
        )
        .insert()
        .await?;
    }
    Ok(())
}

#[derive(db::FromRow)]
pub(crate) struct BankObjectRow {
    pub(crate) object_identity_id: Uuid,
    pub(crate) migration_object_id: Uuid,
    pub(crate) object_version_number: i32,
    pub(crate) source_object_identity_key: String,
    pub(crate) identity_basis: String,
    pub(crate) payload_sha256: String,
    pub(crate) object_dedupe_sha256: String,
    pub(crate) canonical_payload_json: Value,
    pub(crate) raw_artifact_id: Option<Uuid>,
    pub(crate) presence_state: String,
    pub(crate) parse_status: String,
    pub(crate) normalization_status: String,
    pub(crate) disposition: String,
}

async fn load_bank_objects(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Vec<BankObjectRow>> {
    let rows: Vec<BankObjectRow> = db::query!(
        "SELECT states.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                identities.source_object_identity_key,
                identities.identity_basis,
                objects.payload_sha256,
                objects.object_dedupe_sha256,
                objects.canonical_payload_json,
                objects.raw_artifact_id,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition
         FROM migration_object_states states
         JOIN migration_object_identities identities
           ON identities.workspace_id = states.workspace_id
          AND identities.id = states.object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         WHERE states.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND objects.source_object_type = 'bank_transaction'
         ORDER BY states.object_identity_id ASC
         FOR UPDATE OF states"
    )
    .select_as()
    .await?;
    for row in &rows {
        if row.presence_state != "present"
            || row.parse_status != "parsed"
            || row.normalization_status != "normalized"
            || matches!(
                row.disposition.as_str(),
                "quarantined" | "skipped_non_goal" | "unresolved"
            )
        {
            return Err(unprocessable(
                "migration batch contains bank-transaction objects that are malformed, quarantined, absent, or unresolved",
            ));
        }
    }
    Ok(rows)
}

#[derive(db::FromRow)]
struct FinancialCandidateDbRow {
    object_identity_id: Uuid,
    financial_account_id: Option<Uuid>,
    canonical_payload_json: Value,
    target_hash_sha256: Option<String>,
    account_id: Uuid,
    ledger_account_key: String,
    name: String,
    account_mask: Option<String>,
    currency_code: String,
    is_active: bool,
    assertion_state: String,
}

#[derive(Debug)]
pub(crate) struct FinancialAccountCandidate {
    pub(crate) financial_account_id: Uuid,
    pub(crate) ledger_account_id: Uuid,
    pub(crate) currency_code: String,
    pub(crate) ownership_target_hash_sha256: String,
    pub(crate) keys: BTreeSet<String>,
}

pub(crate) async fn bank_object_versions_for_identities(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    object_identity_ids: &[Uuid],
) -> laravel::Result<Vec<(Uuid, Uuid)>> {
    let wanted = object_identity_ids.iter().copied().collect::<BTreeSet<_>>();
    let rows: Vec<BankObjectRow> = db::query!(
        "SELECT states.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                identities.source_object_identity_key,
                identities.identity_basis,
                objects.payload_sha256,
                objects.object_dedupe_sha256,
                objects.canonical_payload_json,
                objects.raw_artifact_id,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition
         FROM migration_object_states states
         JOIN migration_object_identities identities
           ON identities.workspace_id = states.workspace_id
          AND identities.id = states.object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         JOIN migration_batches object_batches
           ON object_batches.workspace_id = objects.workspace_id
          AND object_batches.id = objects.batch_id
         WHERE states.workspace_id = {workspace_id}
           AND object_batches.root_batch_id = {root_batch_id}
           AND objects.source_object_type = 'bank_transaction'
         ORDER BY states.object_identity_id ASC"
    )
    .select_as()
    .await?;
    let mut selected = Vec::new();
    for row in rows {
        if !wanted.contains(&row.object_identity_id) {
            continue;
        }
        if row.presence_state != "present"
            || row.parse_status != "parsed"
            || row.normalization_status != "normalized"
            || matches!(
                row.disposition.as_str(),
                "quarantined" | "skipped_non_goal" | "unresolved"
            )
        {
            return Err(unprocessable(
                "bank object requested for corrective remediation is malformed, quarantined, absent, or unresolved",
            ));
        }
        selected.push((row.object_identity_id, row.migration_object_id));
    }
    Ok(selected)
}

async fn load_financial_account_candidates(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<Vec<FinancialAccountCandidate>> {
    let rows: Vec<FinancialCandidateDbRow> = db::query!(
        "SELECT links.object_identity_id,
                links.financial_account_id,
                source_objects.canonical_payload_json,
                links.target_hash_sha256,
                financial.account_id,
                ledger.account_number AS ledger_account_key,
                financial.name,
                financial.account_mask,
                financial.currency_code,
                financial.is_active,
                links.assertion_state
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_object_states states
           ON states.workspace_id = links.workspace_id
          AND states.object_identity_id = links.object_identity_id
          AND states.current_migration_object_id = links.migration_object_id
         JOIN migration_objects source_objects
           ON source_objects.workspace_id = links.workspace_id
          AND source_objects.id = links.migration_object_id
         JOIN financial_accounts financial
           ON financial.workspace_id = links.workspace_id
          AND financial.id = links.financial_account_id
         JOIN accounts ledger
           ON ledger.workspace_id = financial.workspace_id
          AND ledger.id = financial.account_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type = 'financial_account'
           AND links.link_role = {LINK_ROLE_PRIMARY}
         ORDER BY links.object_identity_id ASC, links.link_version DESC"
    )
    .select_as()
    .await?;
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    for row in rows {
        if !seen.insert(row.object_identity_id) {
            continue;
        }
        if row.assertion_state != "linked" {
            continue;
        }
        let Some(financial_account_id) = row.financial_account_id else {
            return Err(laravel::Error::msg(
                "financial-account ownership link is missing its typed target id",
            ));
        };
        if !row.is_active {
            return Err(conflict(
                "applied financial-account target is inactive and cannot scope migration bank rows",
            ));
        }
        let Some(ownership_target_hash_sha256) = row.target_hash_sha256 else {
            return Err(laravel::Error::msg(
                "financial-account ownership link is missing immutable target hash evidence",
            ));
        };
        let mut keys = BTreeSet::new();
        for value in [
            row.ledger_account_key.clone(),
            row.name.clone(),
            row.account_mask.clone().unwrap_or_default(),
        ] {
            let canonical = canonical_mapping_text(&value);
            if !canonical.is_empty() {
                keys.insert(canonical);
            }
        }
        for value in payload_text_values(
            &row.canonical_payload_json,
            &[
                "name",
                "account",
                "account_name",
                "account_number",
                "account_no",
                "number",
                "num",
                "acctnum",
                "ledger_account_key",
                "ledger_account_number",
                "account_mask",
                "mask",
                "account_number_last4",
                "last4",
            ],
        ) {
            let canonical = canonical_mapping_text(&value);
            if !canonical.is_empty() {
                keys.insert(canonical);
            }
        }
        candidates.push(FinancialAccountCandidate {
            financial_account_id,
            ledger_account_id: row.account_id,
            currency_code: row.currency_code,
            ownership_target_hash_sha256,
            keys,
        });
    }
    Ok(candidates)
}

pub(crate) struct StagedRowPlan {
    pub(crate) object_identity_id: Uuid,
    pub(crate) migration_object_id: Uuid,
    pub(crate) object_version_number: i32,
    pub(crate) source_object_identity_key: String,
    pub(crate) identity_basis: String,
    pub(crate) payload_sha256: String,
    pub(crate) object_dedupe_sha256: String,
    pub(crate) canonical_payload_json: Value,
    pub(crate) raw_artifact_id: Option<Uuid>,
    pub(crate) financial_account_id: Uuid,
    pub(crate) ledger_account_id: Uuid,
    pub(crate) transaction_date: laravel::time::civil::Date,
    pub(crate) description: String,
    pub(crate) description_normalized: String,
    pub(crate) reference: Option<String>,
    pub(crate) reference_normalized: Option<String>,
    pub(crate) strong_reference: Option<String>,
    pub(crate) amount: Decimal,
    pub(crate) currency_code: String,
    pub(crate) direction: ItemDirection,
    pub(crate) payee_name: Option<String>,
    pub(crate) payee_normalized: Option<String>,
    pub(crate) external_line_id: String,
    pub(crate) normalized_payload_sha256: String,
    pub(crate) dedupe_hash: String,
    pub(crate) source_filename: Option<String>,
    pub(crate) ownership_target_hash_sha256: String,
    pub(crate) remediation_supersession: bool,
}

pub(crate) fn materialize_row(
    workspace_id: Uuid,
    batch_id: Uuid,
    row: &BankObjectRow,
    candidates: &[FinancialAccountCandidate],
) -> laravel::Result<StagedRowPlan> {
    let candidate = resolve_financial_account(row, candidates)?;
    let transaction_date = single_date_evidence(
        &row.canonical_payload_json,
        &[
            "date",
            "transaction_date",
            "txn_date",
            "posted_date",
            "posting_date",
            "value_date",
        ],
        "transaction date",
    )?;
    let description = first_text_evidence(
        &row.canonical_payload_json,
        &[
            "description",
            "memo",
            "details",
            "narration",
            "narrative",
            "transaction_description",
            "transaction_details",
            "particulars",
        ],
    )
    .ok_or_else(|| unprocessable("migration bank row is missing required description evidence"))?;
    let payee_name = first_text_evidence(
        &row.canonical_payload_json,
        &["payee", "payee_name", "vendor", "customer", "employee"],
    );
    let reference = reference_evidence(&row.canonical_payload_json)?;
    let external_line_id = external_identity_evidence(row)?;
    let currency_values = typed_text_values(&row.canonical_payload_json, &["currency", "currency_code"]);
    if currency_values.len() > 1 {
        return Err(unprocessable(
            "migration bank row contains conflicting currency evidence",
        ));
    }
    let currency_code = if let Some(raw) = currency_values.iter().next() {
        normalize_currency(raw).map_err(|_| unprocessable("migration bank row uses an invalid ISO-4217 currency"))?
    } else {
        candidate.currency_code.clone()
    };
    if currency_code != candidate.currency_code {
        return Err(unprocessable(format!(
            "migration bank row currency {currency_code} does not match its resolved financial-account currency {}",
            candidate.currency_code
        )));
    }
    let amount_raw = normalized_text(&row.canonical_payload_json, "amount")
        .ok_or_else(|| unprocessable("migration bank row is missing normalized amount evidence"))?;
    let amount = parse_import_decimal(&amount_raw)
        .map_err(|_| unprocessable("migration bank row amount is not exact scale-8 decimal evidence"))?;
    if amount.abs() >= Decimal::from(NUMERIC_20_8_EXCLUSIVE_MAGNITUDE) {
        return Err(unprocessable(
            "migration bank row amount exceeds exact NUMERIC(20,8) bounds",
        ));
    }
    let direction_raw = normalized_text(&row.canonical_payload_json, "direction")
        .ok_or_else(|| unprocessable("migration bank row is missing normalized direction evidence"))?;
    let direction = match direction_raw.as_str() {
        "inflow" if amount > Decimal::from(0) => ItemDirection::Inflow,
        "outflow" if amount < Decimal::from(0) => ItemDirection::Outflow,
        "inflow" | "outflow" => {
            return Err(unprocessable(
                "migration bank row amount sign contradicts its direction evidence",
            ));
        }
        _ => return Err(unprocessable("migration bank row has invalid direction evidence")),
    };
    let transaction_types = distinct_text_values(&row.canonical_payload_json, &["transaction_type", "txn_type"])
        .into_iter()
        .map(|value| canonical_mapping_text(&value))
        .collect::<BTreeSet<_>>();
    if transaction_types.len() > 1 {
        return Err(unprocessable(
            "migration bank row contains conflicting transaction-type evidence",
        ));
    }
    if let Some(transaction_type) = transaction_types.iter().next() {
        let type_direction = match transaction_type.as_str() {
            "debit" | "outflow" => Some(ItemDirection::Outflow),
            "credit" | "inflow" => Some(ItemDirection::Inflow),
            _ => None,
        };
        if type_direction.is_some_and(|candidate| candidate != direction) {
            return Err(unprocessable(
                "migration bank row direction contradicts its transaction-type evidence",
            ));
        }
    }
    let description_normalized = normalize_manual_csv_text(&description);
    if description_normalized.is_empty() {
        return Err(unprocessable("migration bank row description normalizes to empty text"));
    }
    let reference_normalized = reference.as_deref().map(normalize_manual_csv_text);
    let strong_reference = reference.as_deref().and_then(strong_bank_reference);
    let payee_normalized = payee_name.as_deref().map(normalize_manual_csv_text);
    let dedupe_hash = item_dedupe_hash(ItemDedupeHashInput {
        workspace_id,
        target_kind: IngestionTargetKind::LedgerTransactionCandidate.as_str(),
        financial_account_id: Some(candidate.financial_account_id),
        transaction_date,
        amount: amount.clone(),
        direction: direction.as_str(),
        description_normalized: &description_normalized,
        strong_reference: strong_reference.as_deref(),
    });
    let normalized_payload_sha256 = dependency_input_sha256(&json!({
        "amount": amount.normalized().to_string(),
        "currency_code": currency_code,
        "description_normalized": description_normalized,
        "direction": direction.as_str(),
        "external_line_id": external_line_id,
        "financial_account_id": candidate.financial_account_id,
        "migration_object_id": row.migration_object_id,
        "object_dedupe_sha256": row.object_dedupe_sha256,
        "object_identity_id": row.object_identity_id,
        "object_version_number": row.object_version_number,
        "payee_normalized": payee_normalized,
        "payload_sha256": row.payload_sha256,
        "reference_normalized": reference_normalized,
        "staging_version": BANK_STAGING_VERSION,
        "strong_reference": strong_reference,
        "transaction_date": transaction_date.to_string(),
    }));
    let source_filename = row.canonical_payload_json["source"]["member_name"]
        .as_str()
        .map(str::to_string);
    let _ = batch_id;
    Ok(StagedRowPlan {
        object_identity_id: row.object_identity_id,
        migration_object_id: row.migration_object_id,
        object_version_number: row.object_version_number,
        source_object_identity_key: row.source_object_identity_key.clone(),
        identity_basis: row.identity_basis.clone(),
        payload_sha256: row.payload_sha256.clone(),
        object_dedupe_sha256: row.object_dedupe_sha256.clone(),
        canonical_payload_json: row.canonical_payload_json.clone(),
        raw_artifact_id: row.raw_artifact_id,
        financial_account_id: candidate.financial_account_id,
        ledger_account_id: candidate.ledger_account_id,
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
        external_line_id,
        normalized_payload_sha256,
        dedupe_hash,
        source_filename,
        ownership_target_hash_sha256: candidate.ownership_target_hash_sha256.clone(),
        remediation_supersession: false,
    })
}

fn resolve_financial_account<'a>(
    row: &BankObjectRow,
    candidates: &'a [FinancialAccountCandidate],
) -> laravel::Result<&'a FinancialAccountCandidate> {
    let keyed_candidates = candidates
        .iter()
        .map(|candidate| (candidate.financial_account_id, &candidate.keys))
        .collect::<Vec<_>>();
    let financial_account_id = resolve_financial_account_id_from_keys(&row.canonical_payload_json, &keyed_candidates)?;
    candidates
        .iter()
        .find(|candidate| candidate.financial_account_id == financial_account_id)
        .ok_or_else(|| unprocessable("migration bank row resolved financial-account scope is not an applied mapping"))
}

pub(crate) fn resolve_financial_account_id_from_keys(
    canonical_payload_json: &Value,
    candidates: &[(Uuid, &BTreeSet<String>)],
) -> laravel::Result<Uuid> {
    let explicit_values = payload_text_values(
        canonical_payload_json,
        &[
            "financial_account",
            "financial_account_name",
            "bank_account",
            "bank_account_name",
            "register_account",
            "ledger_account",
            "ledger_account_name",
            "account",
            "account_name",
            "account_number",
            "account_no",
            "acctnum",
        ],
    )
    .into_iter()
    .map(|value| canonical_mapping_text(&value))
    .filter(|value| !value.is_empty())
    .collect::<BTreeSet<_>>();

    if !explicit_values.is_empty() {
        let mut matching_ids: Option<BTreeSet<Uuid>> = None;
        for value in explicit_values {
            let value_matches = candidates
                .iter()
                .filter(|(_, keys)| keys.contains(&value))
                .map(|(financial_account_id, _)| *financial_account_id)
                .collect::<BTreeSet<_>>();
            if value_matches.is_empty() {
                return Err(unprocessable(
                    "migration bank row financial-account scope evidence has no applied account match",
                ));
            }
            matching_ids = Some(match matching_ids {
                Some(existing) => existing.intersection(&value_matches).copied().collect(),
                None => value_matches,
            });
        }
        let matching_ids = matching_ids.expect("explicit scope evidence is nonempty");
        if matching_ids.len() != 1 {
            return Err(unprocessable(
                "migration bank row financial-account scope evidence does not identify one applied account",
            ));
        }
        return Ok(matching_ids.into_iter().next().expect("one scoped account"));
    }

    let mut structural_evidence = BTreeSet::new();
    for key in ["section_name", "sheet_name"] {
        if let Some(value) = canonical_payload_json["source"][key].as_str() {
            structural_evidence.insert(canonical_mapping_text(value));
        }
    }
    if let Some(member_name) = canonical_payload_json["source"]["member_name"].as_str() {
        let stem = member_name.rsplit_once('.').map_or(member_name, |(stem, _)| stem);
        structural_evidence.insert(canonical_mapping_text(stem));
    }
    structural_evidence.retain(|value| !value.is_empty());

    let matches = candidates
        .iter()
        .filter(|(_, keys)| !structural_evidence.is_disjoint(*keys))
        .collect::<Vec<_>>();
    match matches.len() {
        1 => Ok(matches[0].0),
        0 => Err(unprocessable(
            "migration bank row has no unique financial-account scope evidence among applied mappings",
        )),
        _ => Err(unprocessable(
            "migration bank row financial-account scope evidence matches multiple applied accounts",
        )),
    }
}

async fn revalidate_financial_accounts(workspace_id: Uuid, plans: &[StagedRowPlan]) -> laravel::Result<()> {
    let ids = plans
        .iter()
        .map(|plan| plan.financial_account_id)
        .collect::<BTreeSet<_>>();
    for financial_account_id in ids {
        let row: Option<(bool, String)> = db::query!(
            "SELECT is_active, currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}
             FOR SHARE"
        )
        .select_one_as()
        .await?;
        let Some((active, currency)) = row else {
            return Err(conflict("resolved financial-account target no longer exists"));
        };
        if !active {
            return Err(conflict("resolved financial-account target is inactive"));
        }
        let Some((snapshot, snapshot_active)) =
            load_reference_target_snapshot(workspace_id, "financial_account", financial_account_id).await?
        else {
            return Err(conflict("resolved financial-account target no longer exists"));
        };
        if !snapshot_active {
            return Err(conflict("resolved financial-account target is inactive"));
        }
        let snapshot_hash = dependency_input_sha256(&snapshot);
        for plan in plans
            .iter()
            .filter(|plan| plan.financial_account_id == financial_account_id)
        {
            if plan.currency_code != currency {
                return Err(conflict(
                    "resolved financial-account currency changed before migration bank staging",
                ));
            }
            if snapshot_hash != plan.ownership_target_hash_sha256 {
                return Err(conflict(
                    "resolved financial-account target no longer matches its immutable migration application evidence",
                ));
            }
        }
    }
    Ok(())
}

struct DuplicateEvidence<'a> {
    dedupe_object_ids: Option<&'a Vec<Uuid>>,
    strong_reference_object_ids: Option<&'a Vec<Uuid>>,
    excluded_staging_item_id: Option<Uuid>,
}

async fn stage_row(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    actor: IngestionActor,
    plan: StagedRowPlan,
    duplicate_evidence: DuplicateEvidence<'_>,
    operation_correlation_id: Uuid,
) -> laravel::Result<BankStagingOutcome> {
    let ingestion_key = format!(
        "migration-bank-staging:{batch_id}:{}:{}:{}",
        plan.source_object_identity_key, plan.object_version_number, plan.payload_sha256
    );
    let source_key = format!(
        "quickbooks-migration-bank:{batch_id}:{}:{}:{}",
        plan.source_object_identity_key, plan.object_version_number, plan.payload_sha256
    );
    let mut envelope_input = NewEnvelope::manual(
        workspace_id,
        SourceChannel::Connector,
        IngestionTargetKind::LedgerTransactionCandidate,
        source_key,
        ingestion_key,
        plan.payload_sha256.clone(),
        actor.user_id,
    );
    envelope_input.financial_account_id = Some(plan.financial_account_id);
    envelope_input.external_object_id = Some(plan.external_line_id.clone());
    envelope_input.normalized_payload_sha256 = Some(plan.normalized_payload_sha256.clone());
    envelope_input.filename = plan.source_filename.clone();
    envelope_input.parser_version = plan.canonical_payload_json["parser_version"]
        .as_str()
        .map(str::to_string);
    envelope_input.normalization_version = Some(BANK_STAGING_VERSION.to_string());
    let envelope = IngestionService::create_envelope(envelope_input, actor).await?;
    IngestionService::transition_envelope_ingestion_state_with_metadata(
        workspace_id,
        envelope.id,
        EnvelopeIngestionState::Normalizing,
        actor,
        Some("migration bank-transaction staging started".to_string()),
        json!({"migration_batch_id": batch_id, "migration_object_id": plan.migration_object_id}),
    )
    .await?;

    let raw_payload = json!({
        "identity_basis": plan.identity_basis,
        "migration": {
            "batch_id": batch_id,
            "migration_object_id": plan.migration_object_id,
            "object_identity_id": plan.object_identity_id,
            "object_dedupe_sha256": plan.object_dedupe_sha256,
            "object_version_number": plan.object_version_number,
            "payload_sha256": plan.payload_sha256,
            "raw_artifact_id": plan.raw_artifact_id,
            "source_object_identity_key": plan.source_object_identity_key,
        },
        "schema": BANK_STAGING_VERSION,
        "source": plan.canonical_payload_json["source"].clone(),
    });
    let root_batch_id: Uuid = db::query!(
        "SELECT root_batch_id FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
    )
    .scalar()
    .await?
    .ok_or_else(|| conflict("migration batch is missing during bank staging"))?;
    let duplicate_metadata = duplicate_metadata(
        workspace_id,
        root_batch_id,
        envelope.id,
        &plan,
        duplicate_evidence.dedupe_object_ids,
        duplicate_evidence.strong_reference_object_ids,
        duplicate_evidence.excluded_staging_item_id,
    )
    .await?;
    let needs_review = duplicate_metadata["duplicate_detected"].as_bool().unwrap_or(false);
    let item = IngestionService::create_item(
        NewItem {
            workspace_id,
            envelope_id: envelope.id,
            row_index: 0,
            external_line_id: Some(plan.external_line_id.clone()),
            transaction_date: plan.transaction_date,
            description: plan.description.clone(),
            description_normalized: plan.description_normalized.clone(),
            reference: plan.reference.clone(),
            reference_normalized: plan.reference_normalized.clone(),
            strong_reference: plan.strong_reference.clone(),
            amount: plan.amount.clone(),
            currency_code: plan.currency_code.clone(),
            direction: plan.direction,
            payee_name: plan.payee_name.clone(),
            payee_normalized: plan.payee_normalized.clone(),
            confidence: None,
            extraction_id: None,
            page: None,
            bbox: None,
            duplicate_metadata,
            raw_payload: Some(raw_payload),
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
    IngestionService::transition_envelope_ingestion_state_with_metadata(
        workspace_id,
        envelope.id,
        EnvelopeIngestionState::Normalized,
        actor,
        Some("migration bank transaction materialized as an uncommitted staging row".to_string()),
        json!({"migration_batch_id": batch_id, "migration_object_id": plan.migration_object_id}),
    )
    .await?;

    let envelope_hash = envelope_target_hash(&envelope);
    let item_hash = item_target_hash(&item);
    let financial_hash = financial_account_target_hash(workspace_id, plan.financial_account_id).await?;
    let envelope_link_id = insert_generated_ownership_link(
        workspace_id,
        &plan,
        "ingestion_envelope",
        envelope.id,
        &envelope_hash,
        operation_id,
        actor.user_id.expect("bank staging actor is a user"),
        operation_correlation_id,
    )
    .await?;
    let item_link_id = insert_generated_ownership_link(
        workspace_id,
        &plan,
        "ingestion_item",
        item.id,
        &item_hash,
        operation_id,
        actor.user_id.expect("bank staging actor is a user"),
        operation_correlation_id,
    )
    .await?;
    let financial_account_link_id = insert_financial_usage_link(
        workspace_id,
        &plan,
        financial_hash.as_deref(),
        operation_id,
        actor.user_id.expect("bank staging actor is a user"),
        operation_correlation_id,
    )
    .await?;

    let outcome = BankStagingOutcome {
        object_identity_id: plan.object_identity_id,
        migration_object_id: plan.migration_object_id,
        object_version_number: plan.object_version_number,
        envelope_id: envelope.id,
        item_id: item.id,
        financial_account_id: plan.financial_account_id,
        envelope_link_id,
        item_link_id,
        financial_account_link_id,
        external_line_id: plan.external_line_id.clone(),
        payload_sha256: plan.payload_sha256.clone(),
        object_dedupe_sha256: plan.object_dedupe_sha256.clone(),
        normalized_payload_sha256: plan.normalized_payload_sha256.clone(),
        dedupe_hash: plan.dedupe_hash.clone(),
    };
    write_object_outcome(
        workspace_id,
        batch_id,
        operation_id,
        &plan,
        &outcome,
        actor.user_id.expect("user"),
        operation_correlation_id,
    )
    .await?;
    Ok(outcome)
}

async fn duplicate_metadata(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    envelope_id: Uuid,
    plan: &StagedRowPlan,
    duplicate_object_ids: Option<&Vec<Uuid>>,
    strong_reference_object_ids: Option<&Vec<Uuid>>,
    excluded_staging_item_id: Option<Uuid>,
) -> laravel::Result<Value> {
    #[derive(db::FromRow)]
    struct ExistingStagingMatch {
        id: Uuid,
        envelope_id: Uuid,
    }
    let dedupe_hash = plan.dedupe_hash.as_str();
    let existing_staging: Vec<ExistingStagingMatch> = db::query!(
        "SELECT id, envelope_id FROM ingestion_items
         WHERE workspace_id = {workspace_id}
           AND envelope_id <> {envelope_id}
           AND dedupe_hash = {dedupe_hash}
           AND ({excluded_staging_item_id}::uuid IS NULL OR id <> {excluded_staging_item_id})
           AND NOT EXISTS (
               SELECT 1
               FROM migration_target_links artifact_links
               JOIN migration_object_identities artifact_identities
                 ON artifact_identities.workspace_id = artifact_links.workspace_id
                AND artifact_identities.id = artifact_links.object_identity_id
               WHERE artifact_links.workspace_id = ingestion_items.workspace_id
                 AND artifact_identities.root_batch_id = {root_batch_id}
                 AND artifact_links.link_kind = 'evidence'
                 AND artifact_links.target_type = 'ingestion_item'
                 AND artifact_links.link_role = 'remediated_ingestion_item'
                 AND artifact_links.assertion_state = 'linked'
                 AND artifact_links.ingestion_item_id = ingestion_items.id
           )
         ORDER BY created_at ASC, id ASC
         LIMIT 10"
    )
    .select_as()
    .await?;
    let existing_journal = if let Some(strong_reference) = plan.strong_reference.as_deref() {
        match find_bank_reference_match(
            workspace_id,
            plan.ledger_account_id,
            plan.transaction_date,
            plan.amount.abs(),
            plan.direction == ItemDirection::Inflow,
            strong_reference,
        )
        .await?
        {
            BankReferenceMatch::None => Value::Null,
            BankReferenceMatch::Duplicate(existing) => json!({
                "entry_number": existing.entry_number,
                "journal_id": existing.journal_id,
                "match_type": "duplicate",
                "status": existing.status,
            }),
            BankReferenceMatch::Conflict {
                existing,
                mismatched_fields,
            } => json!({
                "entry_number": existing.entry_number,
                "journal_id": existing.journal_id,
                "match_type": "conflict",
                "mismatched_fields": mismatched_fields,
                "status": existing.status,
            }),
        }
    } else {
        Value::Null
    };
    let within_batch = duplicate_object_ids.cloned().unwrap_or_default();
    let within_strong_reference = strong_reference_object_ids.cloned().unwrap_or_default();
    let duplicate_detected = !existing_staging.is_empty()
        || within_batch.len() > 1
        || within_strong_reference.len() > 1
        || !existing_journal.is_null();
    Ok(json!({
        "schema": "books.quickbooks-migration.bank-staging-duplicate-metadata.v1",
        "dedupe_hash": plan.dedupe_hash,
        "duplicate_detected": duplicate_detected,
        "existing_journal_match": existing_journal,
        "existing_staging_matches": existing_staging.into_iter().map(|row| json!({
            "envelope_id": row.envelope_id,
            "item_id": row.id,
            "match_type": "dedupe_hash",
        })).collect::<Vec<_>>(),
        "migration": {
            "batch_duplicate_object_identity_ids": within_batch,
            "batch_strong_reference_object_identity_ids": within_strong_reference,
            "financial_account_id": plan.financial_account_id,
            "object_identity_id": plan.object_identity_id,
            "payload_sha256": plan.payload_sha256,
        },
        "strong_reference_normalized": plan.strong_reference.as_deref().map(normalize_bank_reference),
    }))
}

pub(crate) struct IngestionEnvelopeTargetEvidence {
    pub(crate) external_object_id: Option<String>,
    pub(crate) financial_account_id: Option<Uuid>,
    pub(crate) id: Uuid,
    pub(crate) ingestion_idempotency_key: String,
    pub(crate) normalization_version: Option<String>,
    pub(crate) normalized_payload_sha256: Option<String>,
    pub(crate) parser_version: Option<String>,
    pub(crate) payload_sha256: String,
    pub(crate) source_channel: String,
    pub(crate) source_key: String,
    pub(crate) target_kind: String,
}

pub(crate) fn envelope_target_hash_evidence(evidence: &IngestionEnvelopeTargetEvidence) -> String {
    dependency_input_sha256(&json!({
        "external_object_id": evidence.external_object_id,
        "financial_account_id": evidence.financial_account_id,
        "id": evidence.id,
        "ingestion_idempotency_key": evidence.ingestion_idempotency_key,
        "normalization_version": evidence.normalization_version,
        "normalized_payload_sha256": evidence.normalized_payload_sha256,
        "parser_version": evidence.parser_version,
        "payload_sha256": evidence.payload_sha256,
        "source_channel": evidence.source_channel,
        "source_key": evidence.source_key,
        "target_kind": evidence.target_kind,
    }))
}

pub(crate) fn envelope_target_hash(envelope: &crate::models::IngestionEnvelope) -> String {
    envelope_target_hash_evidence(&IngestionEnvelopeTargetEvidence {
        external_object_id: envelope.external_object_id.clone(),
        financial_account_id: envelope.financial_account_id,
        id: envelope.id,
        ingestion_idempotency_key: envelope.ingestion_idempotency_key.clone(),
        normalization_version: envelope.normalization_version.clone(),
        normalized_payload_sha256: envelope.normalized_payload_sha256.clone(),
        parser_version: envelope.parser_version.clone(),
        payload_sha256: envelope.payload_sha256.clone(),
        source_channel: envelope.source_channel.clone(),
        source_key: envelope.source_key.clone(),
        target_kind: envelope.target_kind.clone(),
    })
}

pub(crate) struct IngestionItemTargetEvidence {
    pub(crate) amount: Decimal,
    pub(crate) currency_code: String,
    pub(crate) dedupe_hash: String,
    pub(crate) description: String,
    pub(crate) description_normalized: String,
    pub(crate) direction: String,
    pub(crate) envelope_id: Uuid,
    pub(crate) external_line_id: Option<String>,
    pub(crate) id: Uuid,
    pub(crate) payee_name: Option<String>,
    pub(crate) reference: Option<String>,
    pub(crate) row_index: i32,
    pub(crate) strong_reference: Option<String>,
    pub(crate) transaction_date: laravel::time::civil::Date,
}

pub(crate) fn item_target_hash_evidence(evidence: &IngestionItemTargetEvidence) -> String {
    dependency_input_sha256(&json!({
        "amount": evidence.amount.normalized().to_string(),
        "currency_code": evidence.currency_code,
        "dedupe_hash": evidence.dedupe_hash,
        "description": evidence.description,
        "description_normalized": evidence.description_normalized,
        "direction": evidence.direction,
        "envelope_id": evidence.envelope_id,
        "external_line_id": evidence.external_line_id,
        "id": evidence.id,
        "payee_name": evidence.payee_name,
        "reference": evidence.reference,
        "row_index": evidence.row_index,
        "strong_reference": evidence.strong_reference,
        "transaction_date": evidence.transaction_date.to_string(),
    }))
}

pub(crate) fn item_target_hash(item: &crate::models::IngestionItem) -> String {
    item_target_hash_evidence(&IngestionItemTargetEvidence {
        amount: item.amount.clone(),
        currency_code: item.currency_code.clone(),
        dedupe_hash: item.dedupe_hash.clone(),
        description: item.description.clone(),
        description_normalized: item.description_normalized.clone(),
        direction: item.direction.clone(),
        envelope_id: item.envelope_id,
        external_line_id: item.external_line_id.clone(),
        id: item.id,
        payee_name: item.payee_name.clone(),
        reference: item.reference.clone(),
        row_index: item.row_index,
        strong_reference: item.strong_reference.clone(),
        transaction_date: item.transaction_date,
    })
}

async fn financial_account_target_hash(
    workspace_id: Uuid,
    financial_account_id: Uuid,
) -> laravel::Result<Option<String>> {
    Ok(
        load_reference_target_snapshot(workspace_id, "financial_account", financial_account_id)
            .await?
            .map(|(snapshot, _)| dependency_input_sha256(&snapshot)),
    )
}

#[allow(clippy::too_many_arguments)]
async fn insert_generated_ownership_link(
    workspace_id: Uuid,
    plan: &StagedRowPlan,
    target_type: &str,
    target_id: Uuid,
    target_hash: &str,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<Uuid> {
    #[derive(db::FromRow)]
    struct LinkHead {
        id: Uuid,
        link_version: i32,
    }
    let head: Option<LinkHead> = db::query!(
        "SELECT id, link_version
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {plan.object_identity_id}
           AND link_kind = 'ownership'
           AND target_type = {target_type}
           AND link_role = {LINK_ROLE_PRIMARY}
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    if head.is_some() && !plan.remediation_supersession {
        return Err(conflict(format!(
            "migration bank source object already has {target_type} ownership lineage"
        )));
    }
    let link_version = head.as_ref().map(|row| row.link_version + 1).unwrap_or(1);
    let supersedes_link_id = head.as_ref().map(|row| row.id);
    let id = str::uuid();
    let object_identity_id = plan.object_identity_id;
    let migration_object_id = plan.migration_object_id;
    let reason = if plan.remediation_supersession {
        "corrective bank-transaction restaging"
    } else {
        "bank-transaction staging"
    };
    match target_type {
        "ingestion_envelope" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, ingestion_envelope_id, target_hash_sha256, action, assertion_state, reason,
                     operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'ingestion_envelope', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, 'created', 'linked', {reason},
                     {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "ingestion_item" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, ingestion_item_id, target_hash_sha256, action, assertion_state, reason,
                     operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'ingestion_item', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, 'created', 'linked', {reason},
                     {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        _ => {
            return Err(laravel::Error::msg(
                "unsupported generated ingestion ownership target type",
            ));
        }
    }
    Ok(id)
}

async fn insert_financial_usage_link(
    workspace_id: Uuid,
    plan: &StagedRowPlan,
    target_hash: Option<&str>,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<Uuid> {
    #[derive(db::FromRow)]
    struct LinkHead {
        id: Uuid,
        link_version: i32,
    }
    let head: Option<LinkHead> = db::query!(
        "SELECT id, link_version
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {plan.object_identity_id}
           AND link_kind = 'usage'
           AND target_type = 'financial_account'
           AND link_role = {LINK_ROLE_FINANCIAL_SCOPE}
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    if head.is_some() && !plan.remediation_supersession {
        return Err(conflict(
            "migration bank source object already has financial-account usage lineage",
        ));
    }
    let link_version = head.as_ref().map(|row| row.link_version + 1).unwrap_or(1);
    let supersedes_link_id = head.as_ref().map(|row| row.id);
    let id = str::uuid();
    let object_identity_id = plan.object_identity_id;
    let migration_object_id = plan.migration_object_id;
    let target_id = plan.financial_account_id;
    let reason = if plan.remediation_supersession {
        "corrective bank-transaction financial-account scope"
    } else {
        "bank-transaction staging financial-account scope"
    };
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, financial_account_id, target_hash_sha256, action, assertion_state, reason,
             operation_id, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'usage', 'financial_account', {LINK_ROLE_FINANCIAL_SCOPE},
             {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, 'referenced', 'linked', {reason},
             {operation_id}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn write_object_outcome(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    plan: &StagedRowPlan,
    outcome: &BankStagingOutcome,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<()> {
    let metadata = json!({
        "operation_id": operation_id,
        "outcome": outcome,
        "staging_only": true,
    });
    let outcome_event_id = str::uuid();
    let object_identity_id = plan.object_identity_id;
    let migration_object_id = plan.migration_object_id;
    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             reason, metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {outcome_event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'commit_outcome',
             'bank-transaction staging', {metadata}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let previous: Option<String> = db::query!(
        "SELECT disposition FROM migration_object_states
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
    )
    .scalar()
    .await?;
    if previous.as_deref() != Some("committed") {
        let event_id = str::uuid();
        let previous_disposition = previous.as_deref();
        db::query!(
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
                 previous_disposition, next_disposition, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'disposition_change',
                 {previous_disposition}, 'committed', 'bank-transaction staging created uncommitted ingestion rows', {metadata}, 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "UPDATE migration_object_states
             SET disposition = 'committed', version = version + 1, updated_at = now(), correlation_id = {correlation_id}
             WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
        )
        .statement()
        .await?;
    }
    Ok(())
}

fn canonical_result_json(
    batch_id: Uuid,
    operation_id: Uuid,
    envelope_count: i64,
    item_count: i64,
    target_link_count: i64,
    outcomes: &[BankStagingOutcome],
) -> Value {
    json!({
        "batch_id": batch_id,
        "envelope_count": envelope_count,
        "item_count": item_count,
        "operation_id": operation_id,
        "outcomes": outcomes,
        "staging_version": BANK_STAGING_VERSION,
        "target_link_count": target_link_count,
    })
}

fn sort_outcomes(outcomes: &mut [BankStagingOutcome]) {
    outcomes.sort_by_key(|outcome| outcome.object_identity_id);
}

async fn validate_replay_target_lineage(
    workspace_id: Uuid,
    operation_id: Uuid,
    outcome: &BankStagingOutcome,
) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct ReplayLinkRow {
        id: Uuid,
        link_kind: String,
        target_type: String,
        ingestion_envelope_id: Option<Uuid>,
        ingestion_item_id: Option<Uuid>,
        financial_account_id: Option<Uuid>,
        target_hash_sha256: Option<String>,
    }

    let links: Vec<ReplayLinkRow> = db::query!(
        "SELECT id, link_kind, target_type, ingestion_envelope_id, ingestion_item_id, financial_account_id,
                target_hash_sha256
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND operation_id = {operation_id}
           AND object_identity_id = {outcome.object_identity_id}
           AND migration_object_id = {outcome.migration_object_id}
           AND id IN ({outcome.envelope_link_id}, {outcome.item_link_id}, {outcome.financial_account_link_id})"
    )
    .select_as()
    .await?;
    if links.len() != 3 {
        return Err(conflict(
            "stored bank-transaction staging outcome no longer matches its ingestion rows or target lineage",
        ));
    }

    for link in links {
        let Some(target_hash) = link.target_hash_sha256.as_deref() else {
            return Err(conflict(
                "stored bank-transaction staging lineage is missing immutable target hash evidence",
            ));
        };
        match (link.link_kind.as_str(), link.target_type.as_str()) {
            ("ownership", "ingestion_envelope")
                if link.id == outcome.envelope_link_id && link.ingestion_envelope_id == Some(outcome.envelope_id) =>
            {
                let envelope: Option<crate::models::IngestionEnvelope> = db::query!(
                    "SELECT * FROM ingestion_envelopes
                     WHERE workspace_id = {workspace_id} AND id = {outcome.envelope_id}"
                )
                .select_one_as()
                .await?;
                let Some(envelope) = envelope else {
                    return Err(conflict(
                        "stored bank-transaction staging outcome no longer matches its ingestion rows or target lineage",
                    ));
                };
                if envelope.financial_account_id != Some(outcome.financial_account_id)
                    || envelope.target_kind != IngestionTargetKind::LedgerTransactionCandidate.as_str()
                    || envelope_target_hash(&envelope) != target_hash
                {
                    return Err(conflict(
                        "stored bank-transaction staging envelope no longer matches its immutable target hash evidence",
                    ));
                }
            }
            ("ownership", "ingestion_item")
                if link.id == outcome.item_link_id && link.ingestion_item_id == Some(outcome.item_id) =>
            {
                let item: Option<crate::models::IngestionItem> = db::query!(
                    "SELECT * FROM ingestion_items
                     WHERE workspace_id = {workspace_id} AND id = {outcome.item_id}"
                )
                .select_one_as()
                .await?;
                let Some(item) = item else {
                    return Err(conflict(
                        "stored bank-transaction staging outcome no longer matches its ingestion rows or target lineage",
                    ));
                };
                if item.envelope_id != outcome.envelope_id
                    || item.external_line_id.as_deref() != Some(outcome.external_line_id.as_str())
                    || item.dedupe_hash != outcome.dedupe_hash
                    || item_target_hash(&item) != target_hash
                {
                    return Err(conflict(
                        "stored bank-transaction staging item no longer matches its immutable target hash evidence",
                    ));
                }
            }
            ("usage", "financial_account")
                if link.id == outcome.financial_account_link_id
                    && link.financial_account_id == Some(outcome.financial_account_id) =>
            {
                let current_hash = financial_account_target_hash(workspace_id, outcome.financial_account_id).await?;
                if current_hash.as_deref() != Some(target_hash) {
                    return Err(conflict(
                        "stored bank-transaction staging financial-account scope no longer matches its immutable target hash evidence",
                    ));
                }
            }
            _ => {
                return Err(conflict(
                    "stored bank-transaction staging outcome no longer matches its ingestion rows or target lineage",
                ));
            }
        }
    }
    Ok(())
}

async fn load_replay_result(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    expected_result_sha256: Option<String>,
) -> laravel::Result<BankStagingResult> {
    let operation_id_text = operation_id.to_string();
    let rows: Vec<Value> = db::query!(
        "SELECT metadata FROM migration_object_events
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND event_type = 'commit_outcome'
           AND metadata ->> 'operation_id' = {operation_id_text}
         ORDER BY object_identity_id ASC"
    )
    .select_as()
    .await?;
    let mut outcomes = Vec::new();
    for metadata in rows {
        let outcome: BankStagingOutcome = serde_json::from_value(metadata["outcome"].clone())
            .map_err(|_| laravel::Error::msg("stored bank-staging replay outcome is malformed"))?;
        validate_replay_target_lineage(workspace_id, operation_id, &outcome).await?;
        outcomes.push(outcome);
    }
    sort_outcomes(&mut outcomes);
    let envelope_count = outcomes.len() as i64;
    let item_count = outcomes.len() as i64;
    let target_link_count = (outcomes.len() * 3) as i64;
    let result_json = canonical_result_json(
        batch_id,
        operation_id,
        envelope_count,
        item_count,
        target_link_count,
        &outcomes,
    );
    if Some(dependency_input_sha256(&result_json)) != expected_result_sha256 {
        return Err(conflict(
            "stored bank-transaction staging outcomes do not reproduce the immutable operation result hash",
        ));
    }
    Ok(BankStagingResult {
        batch_id,
        operation_id,
        status: "succeeded".to_string(),
        idempotent_replay: true,
        envelope_count,
        item_count,
        target_link_count,
        outcomes,
    })
}

#[allow(clippy::too_many_arguments)]
async fn transition_operation(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    previous_status: &str,
    next_status: &str,
    previous_attempt_count: i32,
    next_attempt_count: i32,
    result_sha256: Option<&str>,
    failure_reason: Option<&str>,
    actor_user_id: i64,
) -> laravel::Result<()> {
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type, previous_status, next_status,
             previous_attempt_count, next_attempt_count, result_sha256, failure_reason,
             operation_version, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {batch_id}, {operation_id}, 'status_transition', {previous_status}, {next_status},
             {previous_attempt_count}, {next_attempt_count}, {result_sha256}, {failure_reason},
             (SELECT version + 1 FROM migration_operations WHERE workspace_id = {workspace_id} AND id = {operation_id}),
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let transitioned: Option<Uuid> = db::query!(
        "UPDATE migration_operations
         SET status = {next_status}, attempt_count = {next_attempt_count}, result_sha256 = {result_sha256},
             failure_reason = {failure_reason}, version = version + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {operation_id} AND status = {previous_status}
         RETURNING id"
    )
    .scalar()
    .await?;
    if transitioned.is_none() {
        return Err(laravel::Error::msg(format!(
            "migration operation {operation_id} was not in expected status {previous_status}"
        )));
    }
    Ok(())
}

fn payload_text_values(payload: &Value, aliases: &[&str]) -> Vec<String> {
    let normalized = payload["normalized"].as_object();
    let fields = payload["fields"].as_object();
    let mut values = Vec::new();
    for alias in aliases {
        for container in [normalized, fields] {
            if let Some(value) = container
                .and_then(|object| object.get(*alias))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                values.push(value.to_string());
            }
        }
    }
    values
}

fn normalized_text(payload: &Value, key: &str) -> Option<String> {
    payload["normalized"]
        .as_object()
        .and_then(|object| object.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn typed_text_values(payload: &Value, aliases: &[&str]) -> BTreeSet<String> {
    let normalized = payload["normalized"].as_object();
    let normalized_values = aliases
        .iter()
        .filter_map(|alias| {
            normalized
                .and_then(|object| object.get(*alias))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .collect::<BTreeSet<_>>();
    if !normalized_values.is_empty() {
        return normalized_values;
    }
    distinct_text_values(payload, aliases)
}

fn distinct_text_values(payload: &Value, aliases: &[&str]) -> BTreeSet<String> {
    payload_text_values(payload, aliases).into_iter().collect()
}

fn first_text_evidence(payload: &Value, aliases: &[&str]) -> Option<String> {
    for alias in aliases {
        if let Some(value) = payload_text_values(payload, &[*alias]).into_iter().next() {
            return Some(value);
        }
    }
    None
}

fn single_date_evidence(payload: &Value, aliases: &[&str], field: &str) -> laravel::Result<laravel::time::civil::Date> {
    let values = typed_text_values(payload, aliases);
    if values.len() != 1 {
        return Err(unprocessable(format!(
            "migration bank row requires exactly one consistent {field} evidence value"
        )));
    }
    let raw = values.into_iter().next().expect("one date value");
    parse_migration_date(&raw).map_err(|_| unprocessable(format!("migration bank row {field} evidence is invalid")))
}

fn reference_evidence(payload: &Value) -> laravel::Result<Option<String>> {
    let values = distinct_text_values(
        payload,
        &[
            "reference",
            "ref",
            "bank_reference",
            "transaction_reference",
            "transaction_number",
            "txn_number",
            "check_number",
            "check_no",
            "cheque_number",
            "cheque_no",
            "num",
        ],
    );
    if values.len() > 1 {
        return Err(unprocessable(
            "migration bank row contains conflicting reference evidence",
        ));
    }
    Ok(values.into_iter().next())
}

fn external_identity_evidence(row: &BankObjectRow) -> laravel::Result<String> {
    let values = distinct_text_values(
        &row.canonical_payload_json,
        &[
            "transaction_id",
            "txn_id",
            "bank_transaction_id",
            "bank_txn_id",
            "quickbooks_id",
            "qbo_id",
            "line_id",
            "id",
        ],
    );
    if values.len() > 1 {
        return Err(unprocessable(
            "migration bank row contains conflicting external identity evidence",
        ));
    }
    Ok(values
        .into_iter()
        .next()
        .unwrap_or_else(|| row.source_object_identity_key.clone()))
}

fn conflict(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message)
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message)
}
