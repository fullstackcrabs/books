use std::collections::BTreeMap;
use std::str::FromStr;

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::accounting::accounts_service::{AccountService, CreateAccountInput};
use crate::accounting::reconciliation::{CreateFinancialAccountInput, FinancialAccountService};
use crate::migration::dependency_input_sha256;
use crate::migration::file_import::parse_migration_date;
use crate::migration::mapping_review::{load_reference_target_snapshot, mapping_dependency_input};

const REFERENCE_DATA_APPLICATION_VERSION: &str = "reference-data-application-v1";
const APPLY_OPERATION_KEY: &str = "apply-reference-data";
const LINK_ROLE_PRIMARY: &str = "primary";
const APPLY_ORDERING_INDEX: i32 = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReferenceDataApplicationResult {
    pub batch_id: Uuid,
    pub operation_id: Uuid,
    pub status: String,
    pub idempotent_replay: bool,
    pub created_count: i64,
    pub reused_existing_count: i64,
    pub target_link_count: i64,
    pub outcomes: Vec<ReferenceDataApplicationOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReferenceDataApplicationOutcome {
    pub object_identity_id: Uuid,
    pub migration_object_id: Uuid,
    pub subject_type: String,
    pub subject_key: String,
    pub mapping_id: Uuid,
    pub mapping_version: i32,
    pub decision_id: Uuid,
    pub decision_sha256: String,
    pub dependency_input_sha256: String,
    pub target_type: String,
    pub target_id: Uuid,
    pub action: String,
    pub target_link_id: Uuid,
    pub link_version: i32,
}

pub struct ReferenceDataApplicationService;

impl ReferenceDataApplicationService {
    /// Must run inside `with_workspace_context`: application is one tenant transaction.
    pub async fn apply(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<ReferenceDataApplicationResult> {
        revalidate_application_actor(workspace_id, actor_user_id).await?;
        let application_lock_key = format!("migration-reference-data-application:{workspace_id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({application_lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(workspace_id, batch_id).await?;
        let request_sha256 = dependency_input_sha256(&json!({
            "application_version": REFERENCE_DATA_APPLICATION_VERSION,
            "batch_id": batch_id,
            "operation_type": "apply_reference_data",
        }));
        if let Some(operation) = load_operation(workspace_id, batch_id).await? {
            if operation.request_sha256 != request_sha256 {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "reference-data application operation request hash does not match the stored immutable operation",
                ));
            }
            if operation.status != "succeeded" {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "reference-data application operation exists in a non-terminal state and cannot be replayed exactly",
                ));
            }
            return load_replay_result(workspace_id, batch_id, operation.id, operation.result_sha256).await;
        }
        if batch.status != "committing" {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "reference-data application requires the batch to be in committing status",
            ));
        }

        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, {APPLY_OPERATION_KEY}, 'apply_reference_data', {APPLY_ORDERING_INDEX},
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
        insert_prior_operation_dependencies(workspace_id, batch_id, operation_id).await?;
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

        let approved = load_approved_mappings(workspace_id, batch_id, batch.root_batch_id).await?;
        let mut resolved_accounts: BTreeMap<Uuid, Uuid> = BTreeMap::new();
        let mut outcomes = Vec::new();
        let mut object_actions: BTreeMap<Uuid, (Uuid, Vec<(String, Uuid)>)> = BTreeMap::new();

        for mapping in approved {
            let Some(current_dependency) = mapping_dependency_input(
                &mapping.subject_type,
                &mapping.source_object_type,
                &mapping.canonical_payload_json,
                &mapping.presence_state,
            ) else {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "approved {} mapping no longer corresponds to its current source object type",
                        mapping.subject_type
                    ),
                ));
            };
            let current_dependency_hash = dependency_input_sha256(&current_dependency);
            if current_dependency_hash != mapping.dependency_input_sha256
                || current_dependency_hash != mapping.decision_dependency_input_sha256
            {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    format!(
                        "approved {} mapping dependency evidence no longer matches the current object version",
                        mapping.subject_type
                    ),
                ));
            }

            if let Some(latest) =
                load_latest_ownership_link(workspace_id, mapping.object_identity_id, &mapping.subject_type).await?
                && latest.assertion_state == "linked"
                && latest.approved_mapping_decision_id == Some(mapping.decision_id)
            {
                let carried_target_id = ownership_link_target(&latest, &mapping.subject_type).ok_or_else(|| {
                    laravel::Error::msg("carried-forward ownership link is missing its typed target id")
                })?;
                let (snapshot, active) =
                    load_reference_target_snapshot(workspace_id, &mapping.subject_type, carried_target_id)
                        .await?
                        .ok_or_else(|| {
                            laravel::abort_with(
                                StatusCode::CONFLICT,
                                format!(
                                    "carried-forward {} ownership target no longer exists in this workspace",
                                    mapping.subject_type
                                ),
                            )
                        })?;
                if !active {
                    return Err(laravel::abort_with(
                        StatusCode::CONFLICT,
                        format!(
                            "carried-forward {} ownership target is inactive and cannot receive new migration effects",
                            mapping.subject_type
                        ),
                    ));
                }
                if latest.target_hash_sha256.as_deref() != Some(dependency_input_sha256(&snapshot).as_str()) {
                    return Err(laravel::abort_with(
                        StatusCode::CONFLICT,
                        format!(
                            "carried-forward {} ownership target no longer matches its immutable target hash evidence",
                            mapping.subject_type
                        ),
                    ));
                }
                if mapping.subject_type == "account" {
                    resolved_accounts.insert(mapping.object_identity_id, carried_target_id);
                }
                continue;
            }

            let attrs = mapping.target_diff_json["source_attributes"].clone();
            let (target_id, action) = match mapping.decision_type.as_str() {
                "create_new" => {
                    ensure_create_unique_key_available(workspace_id, &mapping, &attrs).await?;
                    let created = create_target(workspace_id, &batch, &mapping, &attrs, &resolved_accounts).await?;
                    if mapping.subject_type == "account" {
                        resolved_accounts.insert(mapping.object_identity_id, created);
                    }
                    (created, "created".to_string())
                }
                "reuse_existing" => {
                    let target_id = mapping
                        .decision_target_id
                        .ok_or_else(|| laravel::Error::msg("approved reuse decision is missing its exact target id"))?;
                    validate_reuse_target(workspace_id, &mapping, target_id).await?;
                    if mapping.subject_type == "account" {
                        resolved_accounts.insert(mapping.object_identity_id, target_id);
                    }
                    (target_id, "reused_existing".to_string())
                }
                decision => {
                    return Err(laravel::abort_with(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("reference-data application cannot apply decision type {decision}"),
                    ));
                }
            };

            let (snapshot, target_active) =
                load_reference_target_snapshot(workspace_id, &mapping.subject_type, target_id)
                    .await?
                    .ok_or_else(|| {
                        laravel::Error::msg("applied reference-data target disappeared inside its transaction")
                    })?;
            if !target_active {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    format!(
                        "approved {} target is inactive and cannot carry forward or receive new migration effects",
                        mapping.subject_type
                    ),
                ));
            }
            let target_hash = dependency_input_sha256(&snapshot);
            let Some(link) = insert_next_ownership_link(
                workspace_id,
                &mapping,
                target_id,
                &action,
                &target_hash,
                operation_id,
                actor_user_id,
                operation_correlation_id,
            )
            .await?
            else {
                continue;
            };
            object_actions
                .entry(mapping.object_identity_id)
                .or_insert_with(|| (mapping.migration_object_id, Vec::new()))
                .1
                .push((action.clone(), link.id));
            outcomes.push(ReferenceDataApplicationOutcome {
                object_identity_id: mapping.object_identity_id,
                migration_object_id: mapping.migration_object_id,
                subject_type: mapping.subject_type.clone(),
                subject_key: mapping.subject_key.clone(),
                mapping_id: mapping.mapping_id,
                mapping_version: mapping.mapping_version,
                decision_id: mapping.decision_id,
                decision_sha256: mapping.decision_sha256.clone(),
                dependency_input_sha256: mapping.decision_dependency_input_sha256.clone(),
                target_type: mapping.subject_type.clone(),
                target_id,
                action,
                target_link_id: link.id,
                link_version: link.link_version,
            });
        }

        update_object_dispositions(
            workspace_id,
            batch_id,
            operation_id,
            actor_user_id,
            operation_correlation_id,
            object_actions,
        )
        .await?;
        sort_outcomes_canonically(&mut outcomes);

        let created_count = outcomes.iter().filter(|outcome| outcome.action == "created").count() as i64;
        let reused_existing_count = outcomes
            .iter()
            .filter(|outcome| outcome.action == "reused_existing")
            .count() as i64;
        let target_link_count = outcomes.len() as i64;
        let result_json = canonical_result_json(
            batch_id,
            operation_id,
            created_count,
            reused_existing_count,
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

        Ok(ReferenceDataApplicationResult {
            batch_id,
            operation_id,
            status: "succeeded".to_string(),
            idempotent_replay: false,
            created_count,
            reused_existing_count,
            target_link_count,
            outcomes,
        })
    }
}

#[derive(db::FromRow)]
struct BatchRow {
    status: String,
    root_batch_id: Uuid,
    functional_currency: String,
}

async fn revalidate_application_actor(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    if !matches!(role.as_deref(), Some("owner" | "admin" | "accountant")) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only owner, admin, or accountant workspace members may apply migration reference data",
        ));
    }
    Ok(())
}

async fn load_batch_for_update(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT status, root_batch_id, functional_currency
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
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {APPLY_OPERATION_KEY}"
    )
    .select_one_as()
    .await
}

async fn insert_prior_operation_dependencies(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
) -> laravel::Result<()> {
    let dependencies: Vec<Uuid> = db::query!(
        "SELECT id FROM migration_operations
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND operation_type IN ('normalize', 'refresh_delta', 'validate_pre_commit')
           AND ordering_index < {APPLY_ORDERING_INDEX}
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
struct ApprovedMappingRow {
    mapping_id: Uuid,
    mapping_version: i32,
    subject_type: String,
    subject_key: String,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    source_object_type: String,
    presence_state: String,
    canonical_payload_json: Value,
    dependency_input_sha256: String,
    decision_id: Uuid,
    decision_sha256: String,
    decision_dependency_input_sha256: String,
    decision_type: String,
    decision_target_id: Option<Uuid>,
    target_diff_json: Value,
}

async fn load_approved_mappings(
    workspace_id: Uuid,
    batch_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<Vec<ApprovedMappingRow>> {
    db::query!(
        "SELECT mapping.id AS mapping_id,
                mapping.mapping_version,
                mapping.subject_type,
                mapping.subject_key,
                mapping.subject_object_identity_id AS object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.presence_state,
                objects.canonical_payload_json,
                mapping.dependency_input_sha256,
                decision.id AS decision_id,
                decision.decision_sha256,
                decision.dependency_input_sha256 AS decision_dependency_input_sha256,
                decision.decision_type,
                decision.decision_target_id,
                decision.target_diff_json
         FROM migration_mapping_states state
         JOIN migration_mappings mapping
           ON mapping.workspace_id = state.workspace_id
          AND mapping.id = state.current_mapping_id
         JOIN migration_mapping_decisions decision
           ON decision.workspace_id = mapping.workspace_id
          AND decision.mapping_id = mapping.id
          AND decision.mapping_version = mapping.mapping_version
          AND decision.dependency_input_sha256 = mapping.dependency_input_sha256
         JOIN migration_object_states object_state
           ON object_state.workspace_id = mapping.workspace_id
          AND object_state.object_identity_id = mapping.subject_object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = object_state.workspace_id
          AND objects.id = object_state.current_migration_object_id
         WHERE state.workspace_id = {workspace_id}
           AND state.root_batch_id = {root_batch_id}
           AND state.status = 'approved'
           AND mapping.status = 'approved'
           AND state.current_dependency_input_sha256 = mapping.dependency_input_sha256
           AND mapping.subject_type IN ('account', 'party', 'tax_code', 'dimension', 'financial_account')
           AND decision.decision_type IN ('create_new', 'reuse_existing')
           AND objects.batch_id = {batch_id}
           AND objects.presence_state = 'present'
           AND objects.parse_status = 'parsed'
           AND objects.normalization_status = 'normalized'
           AND object_state.disposition NOT IN ('quarantined', 'skipped_non_goal')
           AND mapping.mapping_version = (
               SELECT max(head.mapping_version)
               FROM migration_mappings head
               WHERE head.workspace_id = mapping.workspace_id
                 AND head.root_batch_id = mapping.root_batch_id
                 AND head.subject_type = mapping.subject_type
                 AND head.subject_key = mapping.subject_key
           )
         ORDER BY CASE WHEN mapping.subject_type = 'financial_account' THEN 1 ELSE 0 END,
                  mapping.subject_type ASC,
                  mapping.subject_key ASC
         FOR UPDATE OF state, object_state"
    )
    .select_as()
    .await
}

async fn validate_reuse_target(
    workspace_id: Uuid,
    mapping: &ApprovedMappingRow,
    target_id: Uuid,
) -> laravel::Result<()> {
    let Some((snapshot, active)) =
        load_reference_target_snapshot(workspace_id, &mapping.subject_type, target_id).await?
    else {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "approved {} reuse target no longer exists in this workspace",
                mapping.subject_type
            ),
        ));
    };
    if !active {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("approved {} reuse target is no longer active", mapping.subject_type),
        ));
    }
    if snapshot != mapping.target_diff_json["target"] {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!(
                "approved {} reuse target no longer matches the immutable signoff target evidence",
                mapping.subject_type
            ),
        ));
    }
    Ok(())
}

async fn create_target(
    workspace_id: Uuid,
    batch: &BatchRow,
    mapping: &ApprovedMappingRow,
    attrs: &Value,
    resolved_accounts: &BTreeMap<Uuid, Uuid>,
) -> laravel::Result<Uuid> {
    match mapping.subject_type.as_str() {
        "account" => {
            let input = CreateAccountInput {
                parent_id: None,
                account_number: required_attr(attrs, "account_number")?,
                name: required_attr(attrs, "name")?,
                account_type: required_attr(attrs, "account_type")?,
                subtype: optional_attr(attrs, "subtype"),
                currency_code: optional_attr(attrs, "currency_code"),
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            };
            AccountService::create(workspace_id, &batch.functional_currency, input)
                .await
                .map(|account| account.id)
                .map_err(|err| application_error("account", err))
        }
        "party" => {
            let id = str::uuid();
            let name = required_attr(attrs, "name")?;
            let party_type = required_attr(attrs, "party_type")?;
            let tax_id = optional_attr(attrs, "tax_id");
            let email = optional_attr(attrs, "email");
            let phone = optional_attr(attrs, "phone");
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email, phone, address)
                 VALUES ({id}, {workspace_id}, {name}, {party_type}, {tax_id}, {email}, {phone}, NULL)
                 RETURNING id"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("failed to create migration party target"))
        }
        "tax_code" => {
            let id = str::uuid();
            let code = required_attr(attrs, "code")?;
            let name = required_attr(attrs, "name")?;
            let tax_type = required_attr(attrs, "tax_type")?;
            let atc_code = optional_attr(attrs, "atc_code");
            let vat_classification = optional_attr(attrs, "vat_classification");
            let rate_text = required_attr(attrs, "rate")?;
            let rate = Decimal::from_str(&rate_text).map_err(|_| {
                laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "tax rate evidence is not exact decimal",
                )
            })?;
            let effective_from = parse_migration_date(&required_attr(attrs, "effective_from")?).map_err(|_| {
                laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "tax effective_from evidence is invalid",
                )
            })?;
            let effective_to = optional_attr(attrs, "effective_to")
                .map(|value| parse_migration_date(&value))
                .transpose()
                .map_err(|_| {
                    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, "tax effective_to evidence is invalid")
                })?;
            db::query!(
                "INSERT INTO tax_codes (
                     id, workspace_id, code, name, tax_type, atc_code, rate,
                     vat_classification, account_id, effective_from, effective_to, is_active
                 ) VALUES (
                     {id}, {workspace_id}, {code}, {name}, {tax_type}, {atc_code}, {rate},
                     {vat_classification}, NULL, {effective_from}, {effective_to}, TRUE
                 ) RETURNING id"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("failed to create migration tax-code target"))
        }
        "dimension" => {
            let id = str::uuid();
            let dimension_type = required_attr(attrs, "dimension_type")?;
            let code = required_attr(attrs, "code")?;
            let name = required_attr(attrs, "name")?;
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
                 VALUES ({id}, {workspace_id}, {dimension_type}, {code}, {name})
                 RETURNING id"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("failed to create migration dimension target"))
        }
        "financial_account" => {
            let ledger_account_id =
                resolve_financial_ledger_account(workspace_id, mapping, attrs, resolved_accounts).await?;
            let input = CreateFinancialAccountInput {
                account_id: ledger_account_id,
                name: required_attr(attrs, "name")?,
                institution_name: optional_attr(attrs, "institution_name"),
                account_mask: optional_attr(attrs, "account_mask"),
                account_kind: required_attr(attrs, "account_kind")?,
                currency_code: optional_attr(attrs, "currency_code"),
            };
            FinancialAccountService::create(workspace_id, &batch.functional_currency, input)
                .await
                .map(|account| account.id)
                .map_err(|err| application_error("financial account", err))
        }
        subject => Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("unsupported reference-data target type {subject}"),
        )),
    }
}

fn application_error(target_type: &str, err: laravel::Error) -> laravel::Error {
    laravel::abort_with(
        StatusCode::UNPROCESSABLE_ENTITY,
        format!("migration {target_type} target cannot be created from approved immutable evidence: {err}"),
    )
}

fn required_attr(attrs: &Value, key: &str) -> laravel::Result<String> {
    attrs[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("approved target evidence is missing required attribute {key}"),
            )
        })
}

fn optional_attr(attrs: &Value, key: &str) -> Option<String> {
    attrs[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

async fn ensure_create_unique_key_available(
    workspace_id: Uuid,
    mapping: &ApprovedMappingRow,
    attrs: &Value,
) -> laravel::Result<()> {
    let exists = match mapping.subject_type.as_str() {
        "account" => {
            let account_number = required_attr(attrs, "account_number")?;
            db::query!(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number})"
            )
            .scalar::<bool>()
            .await?
            .unwrap_or(false)
        }
        "tax_code" => {
            let code = required_attr(attrs, "code")?;
            db::query!("SELECT EXISTS(SELECT 1 FROM tax_codes WHERE workspace_id = {workspace_id} AND code = {code})")
                .scalar::<bool>()
                .await?
                .unwrap_or(false)
        }
        "dimension" => {
            let dimension_type = required_attr(attrs, "dimension_type")?;
            let code = required_attr(attrs, "code")?;
            db::query!(
                "SELECT EXISTS(
                    SELECT 1 FROM dimensions
                    WHERE workspace_id = {workspace_id} AND dimension_type = {dimension_type} AND code = {code}
                )"
            )
            .scalar::<bool>()
            .await?
            .unwrap_or(false)
        }
        "party" => party_duplicate_exists(workspace_id, attrs).await?,
        "financial_account" => false,
        _ => false,
    };
    if exists {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!(
                "approved create_new {} target conflicts with existing active or unique Books reference data",
                mapping.subject_type
            ),
        ));
    }
    Ok(())
}

async fn party_duplicate_exists(workspace_id: Uuid, attrs: &Value) -> laravel::Result<bool> {
    let party_type = required_attr(attrs, "party_type")?;
    let name = canonical_reference_text(&required_attr(attrs, "name")?);
    let tax_id = optional_attr(attrs, "tax_id").map(|value| canonical_reference_text(&value));
    let rows: Vec<PartyDuplicateRow> = db::query!(
        "SELECT name, tax_id FROM parties
         WHERE workspace_id = {workspace_id} AND party_type = {party_type} AND is_active = TRUE"
    )
    .select_as()
    .await?;
    Ok(rows.into_iter().any(|row| {
        canonical_reference_text(&row.name) == name
            || tax_id.as_deref().is_some_and(|source| {
                !source.is_empty() && row.tax_id.as_deref().map(canonical_reference_text).as_deref() == Some(source)
            })
    }))
}

#[derive(db::FromRow)]
struct PartyDuplicateRow {
    name: String,
    tax_id: Option<String>,
}

fn canonical_reference_text(value: &str) -> String {
    value
        .to_lowercase()
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn resolve_financial_ledger_account(
    workspace_id: Uuid,
    mapping: &ApprovedMappingRow,
    attrs: &Value,
    resolved_accounts: &BTreeMap<Uuid, Uuid>,
) -> laravel::Result<Uuid> {
    let ledger_key = required_attr(attrs, "ledger_account_key")?;
    let Some(account_id) = resolved_accounts.get(&mapping.object_identity_id).copied() else {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "financial-account creation requires a current approved ledger-account mapping resolved in the same application",
        ));
    };
    let row: Option<(String, bool)> = db::query!(
        "SELECT account_number, is_active FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}"
    )
    .select_one_as()
    .await?;
    let Some((account_number, active)) = row else {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "financial-account ledger account does not exist in this workspace",
        ));
    };
    if !active || account_number != ledger_key {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "financial-account ledger account no longer matches the approved ledger-account key evidence",
        ));
    }
    let financial_exists: bool = db::query!(
        "SELECT EXISTS(SELECT 1 FROM financial_accounts WHERE workspace_id = {workspace_id} AND account_id = {account_id})"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if financial_exists {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "financial-account create_new conflicts with the existing financial account for its ledger account",
        ));
    }
    Ok(account_id)
}

fn ownership_link_target(row: &LatestLinkRow, subject_type: &str) -> Option<Uuid> {
    match subject_type {
        "account" => row.account_id,
        "party" => row.party_id,
        "tax_code" => row.tax_code_id,
        "dimension" => row.dimension_id,
        "financial_account" => row.financial_account_id,
        _ => None,
    }
}

async fn load_latest_ownership_link(
    workspace_id: Uuid,
    object_identity_id: Uuid,
    subject_type: &str,
) -> laravel::Result<Option<LatestLinkRow>> {
    db::query!(
        "SELECT id, link_version, assertion_state, target_hash_sha256, approved_mapping_decision_id,
                account_id, party_id, tax_code_id, dimension_id, financial_account_id
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
           AND link_kind = 'ownership'
           AND target_type = {subject_type}
           AND link_role = {LINK_ROLE_PRIMARY}
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .select_one_as()
    .await
}

struct InsertedLink {
    id: Uuid,
    link_version: i32,
}

#[allow(clippy::too_many_arguments)]
async fn insert_next_ownership_link(
    workspace_id: Uuid,
    mapping: &ApprovedMappingRow,
    target_id: Uuid,
    action: &str,
    target_hash: &str,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<Option<InsertedLink>> {
    let object_identity_id = mapping.object_identity_id;
    let subject_type = mapping.subject_type.as_str();
    let latest = load_latest_ownership_link(workspace_id, object_identity_id, subject_type).await?;
    if let Some(row) = latest.as_ref().filter(|row| {
        row.assertion_state == "linked"
            && row.approved_mapping_decision_id == Some(mapping.decision_id)
            && match subject_type {
                "account" => row.account_id,
                "party" => row.party_id,
                "tax_code" => row.tax_code_id,
                "dimension" => row.dimension_id,
                "financial_account" => row.financial_account_id,
                _ => None,
            } == Some(target_id)
    }) {
        if row.target_hash_sha256.as_deref() != Some(target_hash) {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                format!(
                    "carried-forward {subject_type} ownership target no longer matches its immutable target hash evidence"
                ),
            ));
        }
        return Ok(None);
    }
    let link_version = latest.as_ref().map(|row| row.link_version + 1).unwrap_or(1);
    let supersedes_link_id = latest.as_ref().map(|row| row.id);
    let id = str::uuid();
    let reason = "reference-data application";
    let approved_mapping_decision_id = mapping.decision_id;
    let approved_mapping_version = mapping.mapping_version;
    let approved_mapping_sha256 = mapping.decision_sha256.as_str();
    let approved_mapping_dependency_sha256 = mapping.decision_dependency_input_sha256.as_str();
    let migration_object_id = mapping.migration_object_id;

    match subject_type {
        "account" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, account_id, target_hash_sha256, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'account', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, {action}, 'linked', {reason},
                     {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                     {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "party" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, party_id, target_hash_sha256, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'party', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, {action}, 'linked', {reason},
                     {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                     {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "tax_code" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, tax_code_id, target_hash_sha256, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'tax_code', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, {action}, 'linked', {reason},
                     {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                     {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "dimension" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, dimension_id, target_hash_sha256, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'dimension', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, {action}, 'linked', {reason},
                     {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                     {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        "financial_account" => {
            db::query!(
                "INSERT INTO migration_target_links (
                     id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                     link_version, supersedes_link_id, financial_account_id, target_hash_sha256, action, assertion_state, reason,
                     approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                     approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', 'financial_account', {LINK_ROLE_PRIMARY},
                     {link_version}, {supersedes_link_id}, {target_id}, {target_hash}, {action}, 'linked', {reason},
                     {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                     {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        subject => {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unsupported ownership target type {subject}"),
            ));
        }
    }
    Ok(Some(InsertedLink { id, link_version }))
}

#[derive(db::FromRow)]
struct LatestLinkRow {
    id: Uuid,
    link_version: i32,
    assertion_state: String,
    target_hash_sha256: Option<String>,
    approved_mapping_decision_id: Option<Uuid>,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    financial_account_id: Option<Uuid>,
}

async fn update_object_dispositions(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
    object_actions: BTreeMap<Uuid, (Uuid, Vec<(String, Uuid)>)>,
) -> laravel::Result<()> {
    for (object_identity_id, (migration_object_id, actions)) in object_actions {
        let next_disposition = if actions.iter().all(|(action, _)| action == "reused_existing") {
            "reused_existing"
        } else {
            "committed"
        };
        let previous: Option<String> = db::query!(
            "SELECT disposition FROM migration_object_states
             WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
        )
        .scalar()
        .await?;
        let Some(previous_disposition) = previous else {
            continue;
        };
        let metadata = json!({
            "actions": actions.iter().map(|(action, _)| action).collect::<Vec<_>>(),
            "operation_id": operation_id,
            "target_link_ids": actions.iter().map(|(_, link_id)| link_id).collect::<Vec<_>>(),
        });
        let outcome_event_id = str::uuid();
        db::query!(
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
                 reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {outcome_event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'commit_outcome',
                 'reference-data application', {metadata}, 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        if previous_disposition == next_disposition {
            continue;
        }
        let event_id = str::uuid();
        db::query!(
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
                 previous_disposition, next_disposition, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'disposition_change',
                 {previous_disposition}, {next_disposition}, 'reference-data application', {metadata}, 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "UPDATE migration_object_states
             SET disposition = {next_disposition}, version = version + 1, updated_at = now(), correlation_id = {correlation_id}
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
    created_count: i64,
    reused_existing_count: i64,
    target_link_count: i64,
    outcomes: &[ReferenceDataApplicationOutcome],
) -> Value {
    json!({
        "application_version": REFERENCE_DATA_APPLICATION_VERSION,
        "batch_id": batch_id,
        "created_count": created_count,
        "operation_id": operation_id,
        "outcomes": outcomes.iter().map(|outcome| json!({
            "action": outcome.action,
            "decision_id": outcome.decision_id,
            "decision_sha256": outcome.decision_sha256,
            "dependency_input_sha256": outcome.dependency_input_sha256,
            "link_version": outcome.link_version,
            "mapping_id": outcome.mapping_id,
            "mapping_version": outcome.mapping_version,
            "migration_object_id": outcome.migration_object_id,
            "object_identity_id": outcome.object_identity_id,
            "subject_key": outcome.subject_key,
            "subject_type": outcome.subject_type,
            "target_id": outcome.target_id,
            "target_link_id": outcome.target_link_id,
            "target_type": outcome.target_type,
        })).collect::<Vec<_>>(),
        "reused_existing_count": reused_existing_count,
        "target_link_count": target_link_count,
    })
}

fn sort_outcomes_canonically(outcomes: &mut [ReferenceDataApplicationOutcome]) {
    outcomes.sort_by(|left, right| {
        (left.subject_type == "financial_account")
            .cmp(&(right.subject_type == "financial_account"))
            .then_with(|| left.subject_type.cmp(&right.subject_type))
            .then_with(|| left.subject_key.cmp(&right.subject_key))
    });
}

async fn load_replay_result(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    expected_result_sha256: Option<String>,
) -> laravel::Result<ReferenceDataApplicationResult> {
    let rows: Vec<ReplayOutcomeRow> = db::query!(
        "SELECT object_identity_id, migration_object_id, target_type, link_version,
                account_id, party_id, tax_code_id, dimension_id, financial_account_id,
                action, id AS target_link_id, approved_mapping_decision_id, approved_mapping_version
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND operation_id = {operation_id}
           AND link_kind = 'ownership'
           AND link_role = {LINK_ROLE_PRIMARY}
         ORDER BY target_type ASC, object_identity_id ASC, link_version ASC"
    )
    .select_as()
    .await?;
    let mut outcomes = Vec::new();
    for row in rows {
        let target_id = match row.target_type.as_str() {
            "account" => row.account_id,
            "party" => row.party_id,
            "tax_code" => row.tax_code_id,
            "dimension" => row.dimension_id,
            "financial_account" => row.financial_account_id,
            _ => None,
        }
        .ok_or_else(|| laravel::Error::msg("stored reference-data replay link has no typed target id"))?;
        let evidence: Option<ReplayDecisionRow> = db::query!(
            "SELECT mapping_id, decision_sha256, dependency_input_sha256
             FROM migration_mapping_decisions
             WHERE workspace_id = {workspace_id} AND id = {row.approved_mapping_decision_id}"
        )
        .select_one_as()
        .await?;
        let Some(evidence) = evidence else {
            return Err(laravel::Error::msg(
                "stored reference-data replay decision evidence is missing",
            ));
        };
        let mapping: Option<(String, String)> = db::query!(
            "SELECT subject_type, subject_key FROM migration_mappings
             WHERE workspace_id = {workspace_id} AND id = {evidence.mapping_id}"
        )
        .select_one_as()
        .await?;
        let Some((subject_type, subject_key)) = mapping else {
            return Err(laravel::Error::msg(
                "stored reference-data replay mapping evidence is missing",
            ));
        };
        outcomes.push(ReferenceDataApplicationOutcome {
            object_identity_id: row.object_identity_id,
            migration_object_id: row.migration_object_id,
            subject_type: subject_type.clone(),
            subject_key,
            mapping_id: evidence.mapping_id,
            mapping_version: row.approved_mapping_version,
            decision_id: row.approved_mapping_decision_id,
            decision_sha256: evidence.decision_sha256,
            dependency_input_sha256: evidence.dependency_input_sha256,
            target_type: row.target_type,
            target_id,
            action: row.action,
            target_link_id: row.target_link_id,
            link_version: row.link_version,
        });
    }
    sort_outcomes_canonically(&mut outcomes);
    let created_count = outcomes.iter().filter(|outcome| outcome.action == "created").count() as i64;
    let reused_existing_count = outcomes
        .iter()
        .filter(|outcome| outcome.action == "reused_existing")
        .count() as i64;
    let target_link_count = outcomes.len() as i64;
    let result_json = canonical_result_json(
        batch_id,
        operation_id,
        created_count,
        reused_existing_count,
        target_link_count,
        &outcomes,
    );
    if Some(dependency_input_sha256(&result_json)) != expected_result_sha256 {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "stored reference-data application outcomes do not reproduce the immutable operation result hash",
        ));
    }
    Ok(ReferenceDataApplicationResult {
        batch_id,
        operation_id,
        status: "succeeded".to_string(),
        idempotent_replay: true,
        created_count,
        reused_existing_count,
        target_link_count,
        outcomes,
    })
}

#[derive(db::FromRow)]
struct ReplayOutcomeRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    target_type: String,
    link_version: i32,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    financial_account_id: Option<Uuid>,
    action: String,
    target_link_id: Uuid,
    approved_mapping_decision_id: Uuid,
    approved_mapping_version: i32,
}

#[derive(db::FromRow)]
struct ReplayDecisionRow {
    mapping_id: Uuid,
    decision_sha256: String,
    dependency_input_sha256: String,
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
