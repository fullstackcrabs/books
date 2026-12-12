use std::io::{Cursor, Write};

use app::migration::dependency_input_sha256;
use app::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use app::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

const MAX_COLLISION_FANOUT: usize = 20;

async fn create_user(email: &str) -> User {
    let password = Password::from("MappingReview!2026");
    create!(User {
        name: "Mapping Review Tester",
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn workspace(app: &Application, slug: &str) -> (Uuid, User) {
    let user = create_user(&format!("{slug}@example.com")).await;
    let response = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": slug,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    let workspace_id = response.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    (workspace_id, user)
}

fn zip_files(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in files {
            writer.start_file(name, options).expect("start zip file");
            writer.write_all(&bytes).expect("write zip file");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn mapping_fixture_zip() -> Vec<u8> {
    zip_files(vec![
        (
            "Accounts.csv",
            concat!(
                "QuickBooks Accounts Export\n",
                "name,account_number,account_type,subtype,currency\n",
                "Cash on Hand,10100,asset,cash,php\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Customers.csv",
            concat!(
                "QuickBooks Customers Export\n",
                "name,customer,tax_id,email,phone\n",
                "Acme Corp,Acme Corp,123-456,acme@example.com,+63-2-555-0100\n",
                "Acme Corp,Acme Corp,123-456,acme@example.com,+63-2-555-0100\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Vendors.csv",
            concat!(
                "QuickBooks Vendors Export\n",
                "name,vendor,tax_id,email\n",
                "Supplier Co,Supplier Co,789-012,supplier@example.com\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "TaxCodes.csv",
            concat!(
                "QuickBooks Tax Codes Export\n",
                "name,code,tax_type,rate,vat_classification,bir_classification\n",
                "VAT 12%,VAT12,vat,12,vatable,atc-1\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Classes.csv",
            concat!("QuickBooks Classes Export\n", "name,code\n", "Operations,OPS\n")
                .as_bytes()
                .to_vec(),
        ),
        (
            "Locations.csv",
            concat!("QuickBooks Locations Export\n", "name,code\n", "Manila,MNL\n")
                .as_bytes()
                .to_vec(),
        ),
        (
            "Currency.csv",
            concat!(
                "QuickBooks Currencies Export\n",
                "name,currency\n",
                "Philippine Peso,PHP\n",
                "US Dollar,USD\n"
            )
            .as_bytes()
            .to_vec(),
        ),
    ])
}

async fn import_fixture(workspace_id: Uuid, user: &User, key: &str) -> laravel::Result<Uuid> {
    let actor_user_id = user.id as i64;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: "mapping-review.zip".to_string(),
        content_type: Some("application/zip".to_string()),
        bytes: mapping_fixture_zip(),
        idempotency_key: key.to_string(),
        migration_mode: "full_history".to_string(),
        cutoff_date: Date::new(2026, 11, 30).expect("date"),
        source_product_region: None,
    };
    let result = with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationSnapshotImportService::import(input).await,
    )
    .await?;
    Ok(result.batch_id)
}

async fn generate(
    workspace_id: Uuid,
    batch_id: Uuid,
    user_id: i64,
) -> laravel::Result<app::migration::mapping_review::MappingProposalGenerationResult> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        MigrationMappingReviewService::generate_proposals(workspace_id, batch_id, user_id).await
    })
    .await
}

async fn mapping_details(
    workspace_id: Uuid,
    mapping_id: Uuid,
) -> laravel::Result<(i32, String, String, Option<Uuid>, String)> {
    let version: i32 = db::query!(
        "SELECT mapping_version FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("mapping version");
    let hash: String = db::query!(
        "SELECT dependency_input_sha256 FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("mapping hash");
    let action: String = db::query!(
        "SELECT decision_action FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("mapping action");
    let target: Option<Uuid> = db::query!(
        "SELECT proposed_target_id FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .flatten();
    let status: String =
        db::query!("SELECT status FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}")
            .scalar()
            .await?
            .expect("mapping status");
    Ok((version, hash, action, target, status))
}

#[allow(clippy::too_many_arguments)]
async fn insert_account_object_version(
    workspace_id: Uuid,
    batch_id: Uuid,
    object_identity_id: Uuid,
    object_version_number: i32,
    supersedes_migration_object_id: Uuid,
    payload: Value,
    presence_state: &str,
    actor_user_id: i64,
) -> laravel::Result<Uuid> {
    let payload_sha256 = dependency_input_sha256(&payload);
    let object_dedupe_sha256 = dependency_input_sha256(&json!({
        "object_version_number": object_version_number,
        "payload_sha256": payload_sha256,
        "presence_state": presence_state,
    }));
    let new_object_id = str::uuid();
    let correlation_id = str::uuid();
    let transition_correlation_id = str::uuid();
    let event_id = str::uuid();
    let event_metadata = json!({"test_material_change": true});
    let source_deleted_state = if presence_state == "present" {
        "not_deleted"
    } else {
        "deleted"
    };
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_objects (
                 id, workspace_id, batch_id, object_identity_id, object_version_number,
                 supersedes_migration_object_id, presence_state, source_object_type,
                 source_deleted_state, canonical_payload_json, payload_sha256,
                 parse_status, normalization_status, object_dedupe_sha256,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {new_object_id}, {workspace_id}, {batch_id}, {object_identity_id}, {object_version_number},
                 {supersedes_migration_object_id}, {presence_state}, 'account',
                 {source_deleted_state}, {payload}, {payload_sha256},
                 'parsed', 'normalized', {object_dedupe_sha256},
                 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id,
                 event_type, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {object_identity_id}, {new_object_id}, {batch_id},
                 'supersession', 'test material dependency change', {event_metadata}, 'user', {actor_user_id},
                 {transition_correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE migration_object_states
             SET current_migration_object_id = {new_object_id}, correlation_id = {transition_correlation_id},
                 version = version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(new_object_id)
}

fn signoff_input(
    workspace_id: Uuid,
    actor_user_id: i64,
    mapping_id: Uuid,
    version: i32,
    hash: String,
    key: &str,
) -> MappingSignoffInput {
    MappingSignoffInput {
        workspace_id,
        actor_user_id,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "reuse_existing".to_string(),
        decision_target_type: Some("account".to_string()),
        decision_target_id: None,
        resolution_reason: Some("exact existing account collision reviewed".to_string()),
        accountant_note: Some("reviewed duplicate source account".to_string()),
        decision_evidence_json: None,
        idempotency_key: key.to_string(),
    }
}

async fn insert_child_delta_batch(
    workspace_id: Uuid,
    parent_batch_id: Uuid,
    actor_user_id: i64,
    key: &str,
) -> laravel::Result<Uuid> {
    let batch_id = str::uuid();
    let correlation_id = str::uuid();
    let batch_config = json!({"test_child_delta_batch": key});
    let batch_config_sha256 = dependency_input_sha256(&batch_config);
    let source_snapshot_sha256 = dependency_input_sha256(&json!({"test_child_delta_source": key}));
    let cutoff_date = Date::new(2026, 11, 30).expect("date");
    let window_start = Date::new(2026, 11, 1).expect("date");
    let window_end = Date::new(2026, 11, 30).expect("date");
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, source_system,
             source_product_region, import_lane, migration_mode, cutoff_date,
             operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, source_snapshot_sha256,
             batch_config_json, batch_config_sha256, idempotency_key,
             correlation_id, actor_type, actor_user_id
         ) VALUES (
             {batch_id}, {workspace_id}, 'delta_refresh', {parent_batch_id}, {parent_batch_id}, 'quickbooks_online',
             NULL, 'file_export', 'full_history', {cutoff_date},
             'parallel_comparison_period', 'parallel-2026-11', {window_start}, {window_end},
             'PHP', 'Asia/Manila', 'mapping_review', {source_snapshot_sha256},
             {batch_config}, {batch_config_sha256}, {key},
             {correlation_id}, 'user', {actor_user_id}
         )"
    )
    .insert()
    .await?;
    Ok(batch_id)
}

#[laravel::test]
async fn proposals_detect_collision_and_signoff_is_immutable_and_idempotent(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-review-basic").await;
    let batch_id = import_fixture(workspace_id, &user, "basic-import").await?;
    for _ in 0..(MAX_COLLISION_FANOUT + 1) {
        let party_id = str::uuid();
        db::query!(
            "INSERT INTO parties (id, workspace_id, name, party_type)
             VALUES ({party_id}, {workspace_id}, 'Acme Corp', 'customer')"
        )
        .insert()
        .await?;
    }
    let generation = generate(workspace_id, batch_id, user.id as i64).await?;
    assert!(
        generation.created_count >= 7,
        "expected reference-data mappings: {generation:?}"
    );
    assert_eq!(generation.root_batch_id, batch_id);

    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
           AND dependency_input_json->>'name' = 'cash on hand'
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("account mapping");
    let (version, hash, action, target, status) = mapping_details(workspace_id, mapping_id).await?;
    assert_eq!(
        (version, action.as_str(), status.as_str()),
        (1, "reuse_existing", "proposed")
    );
    let cash_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("seed cash account");
    assert_eq!(target, Some(cash_id));

    let mut wrong_hash_input = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        "0".repeat(64),
        "wrong-hash-signoff",
    );
    wrong_hash_input.decision_target_id = Some(cash_id);
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(wrong_hash_input).await,
    )
    .await
    .expect_err("wrong dependency hash must fail");
    assert_eq!(err.status(), laravel::http::StatusCode::CONFLICT);

    let mut wrong_version_input = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version + 1,
        hash.clone(),
        "wrong-version-signoff",
    );
    wrong_version_input.decision_target_id = Some(cash_id);
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(wrong_version_input).await,
    )
    .await
    .expect_err("wrong mapping version must fail");
    assert_eq!(err.status(), laravel::http::StatusCode::CONFLICT);

    let mut input = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        hash,
        "reuse-cash-signoff",
    );
    input.decision_target_id = Some(cash_id);
    let signed = with_workspace_context(workspace_id, Some(user.id as i64), WorkspaceRole::Owner, {
        let input = input.clone();
        async move |_ctx| MigrationMappingReviewService::signoff(input).await
    })
    .await?;
    assert!(!signed.idempotent_replay);
    assert_eq!(signed.mapping_version, 2);
    assert_eq!(signed.status, "approved");
    assert_eq!(signed.decision_sha256.len(), 64);

    let replay = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.decision_id, signed.decision_id);
    assert_eq!(replay.mapping_version, signed.mapping_version);

    let mut conflicting_replay = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        signed.dependency_input_sha256.clone(),
        "reuse-cash-signoff",
    );
    conflicting_replay.decision_target_id = Some(cash_id);
    conflicting_replay.resolution_reason = Some("different input with the same idempotency key".to_string());
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(conflicting_replay).await,
    )
    .await
    .expect_err("same idempotency key with different input must conflict");
    assert_eq!(err.status(), laravel::http::StatusCode::CONFLICT);

    let decisions: i64 =
        db::query!("SELECT count(*)::bigint FROM migration_mapping_decisions WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .expect("decision count");
    assert_eq!(decisions, 1);
    let current_status: String = db::query!(
        "SELECT status FROM migration_mapping_states WHERE workspace_id = {workspace_id} AND subject_type = 'account'"
    )
    .scalar()
    .await?
    .expect("mapping state status");
    assert_eq!(current_status, "approved");

    let duplicate_statuses: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_mapping_states
         WHERE workspace_id = {workspace_id} AND subject_type = 'party' AND status = 'needs_review'"
    )
    .scalar()
    .await?
    .expect("duplicate party mapping count");
    assert_eq!(duplicate_statuses, 2);
    let duplicate_count: i64 = db::query!(
        "SELECT (current.evidence_metadata->>'duplicate_source_subject_count')::bigint
         FROM migration_mappings current
         JOIN migration_mapping_states state ON state.workspace_id = current.workspace_id
          AND state.current_mapping_id = current.id
         WHERE current.workspace_id = {workspace_id} AND current.subject_type = 'party'
           AND current.dependency_input_json->>'name' = 'acme corp'
         ORDER BY current.subject_key ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("duplicate source count");
    assert_eq!(duplicate_count, 2);
    let collision_truncated: String = db::query!(
        "SELECT current.evidence_metadata->>'collision_candidates_truncated'
         FROM migration_mappings current
         JOIN migration_mapping_states state ON state.workspace_id = current.workspace_id
          AND state.current_mapping_id = current.id
         WHERE current.workspace_id = {workspace_id} AND current.subject_type = 'party'
           AND current.dependency_input_json->>'name' = 'acme corp'
         ORDER BY current.subject_key ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("collision truncation flag");
    assert_eq!(collision_truncated, "true");
    Ok(())
}

#[laravel::test]
async fn signoff_rejects_cross_tenant_reuse_targets_and_unauthorized_roles(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-review-security").await;
    let (other_workspace_id, _other_user) = workspace(&app, "map-review-other").await;
    let batch_id = import_fixture(workspace_id, &user, "security-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("account mapping");
    let (version, hash, .., proposed_target, _) = mapping_details(workspace_id, mapping_id).await?;
    let own_cash_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("own workspace cash account");
    let other_cash_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {other_workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("other workspace cash account");
    assert_eq!(proposed_target, Some(own_cash_id));
    assert_ne!(proposed_target, Some(other_cash_id));

    let mut cross_tenant = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        hash.clone(),
        "cross-tenant-reuse",
    );
    cross_tenant.decision_target_id = Some(other_cash_id);
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(cross_tenant).await,
    )
    .await
    .expect_err("cross-tenant reuse target must fail");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let bookkeeper = create_user("map-review-bookkeeper@example.com").await;
    let member_id = str::uuid();
    let bookkeeper_id = bookkeeper.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {bookkeeper_id}, 'bookkeeper')"
    )
    .insert()
    .await?;
    let mut unauthorized = signoff_input(
        workspace_id,
        bookkeeper_id,
        mapping_id,
        version,
        hash,
        "bookkeeper-signoff",
    );
    unauthorized.decision_type = "create_new".to_string();
    unauthorized.decision_target_type = None;
    unauthorized.decision_target_id = None;
    let err = with_workspace_context(
        workspace_id,
        Some(bookkeeper_id),
        WorkspaceRole::Bookkeeper,
        async move |_ctx| MigrationMappingReviewService::signoff(unauthorized).await,
    )
    .await
    .expect_err("bookkeeper signoff must fail");
    assert_eq!(err.status(), laravel::http::StatusCode::FORBIDDEN);

    let admin = create_user("map-review-admin@example.com").await;
    let admin_member_id = str::uuid();
    let admin_id = admin.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({admin_member_id}, {workspace_id}, {admin_id}, 'admin')"
    )
    .insert()
    .await?;
    let currency_mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'currency' AND subject_key = 'currency:USD'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("currency mapping");
    let (currency_version, currency_hash, ..) = mapping_details(workspace_id, currency_mapping_id).await?;
    let mut admin_currency = signoff_input(
        workspace_id,
        admin_id,
        currency_mapping_id,
        currency_version,
        currency_hash,
        "admin-currency-signoff",
    );
    admin_currency.decision_type = "create_new".to_string();
    admin_currency.decision_target_type = None;
    admin_currency.decision_target_id = None;
    admin_currency.decision_evidence_json = Some(json!({
        "rate_source": "QuickBooks source transaction rates with batch review",
        "source_amount_basis": "source currency amounts preserved exactly",
        "home_amount_basis": "home amounts use explicit batch rates",
        "rounding_policy": "scale-8 rounding; FX residual absorbs into the largest shorter-side line, with exact amount ties ordered ascending by account number, account UUID, foreign debit, foreign credit, party UUID, tax-code UUID, dimension UUID, and description (None before Some for optional values); migration canonicalizes source lines before posting by canonical location identity, source member, source sheet, and positional-independent row-content hash"
    }));
    let err = with_workspace_context(workspace_id, Some(admin_id), WorkspaceRole::Admin, async move |_ctx| {
        MigrationMappingReviewService::signoff(admin_currency).await
    })
    .await
    .expect_err("admin currency signoff must require owner or accountant");
    assert_eq!(err.status(), laravel::http::StatusCode::FORBIDDEN);

    let decisions: i64 =
        db::query!("SELECT count(*)::bigint FROM migration_mapping_decisions WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .expect("decision count");
    assert_eq!(decisions, 0);
    Ok(())
}

#[laravel::test]
async fn material_source_change_supersedes_approval_and_stale_signoff_fails_closed(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-review-material").await;
    let batch_id = import_fixture(workspace_id, &user, "material-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("account mapping");
    let (version, hash, .., target, _) = mapping_details(workspace_id, mapping_id).await?;
    let mut input = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        hash,
        "material-initial-signoff",
    );
    input.decision_target_id = target;
    let signed = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input.clone()).await,
    )
    .await?;
    assert_eq!(signed.status, "approved");

    let object_identity_id: Uuid = db::query!(
        "SELECT id FROM migration_object_identities
         WHERE workspace_id = {workspace_id} AND source_object_type = 'account'"
    )
    .scalar()
    .await?
    .expect("account identity");
    let old_object_id: Uuid = db::query!(
        "SELECT id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}
           AND object_version_number = 1"
    )
    .scalar()
    .await?
    .expect("old object version");
    let mut payload: Value = db::query!(
        "SELECT canonical_payload_json FROM migration_objects
         WHERE workspace_id = {workspace_id} AND id = {old_object_id}"
    )
    .scalar()
    .await?
    .expect("old object payload");
    payload["fields"]["name"] = json!("Cash Drawer");
    let actor_user_id = user.id as i64;
    let new_object_id = insert_account_object_version(
        workspace_id,
        batch_id,
        object_identity_id,
        2,
        old_object_id,
        payload.clone(),
        "present",
        actor_user_id,
    )
    .await?;

    let refreshed = generate(workspace_id, batch_id, user.id as i64).await?;
    assert!(refreshed.refreshed_count >= 1);
    let latest_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("latest mapping");
    assert_ne!(latest_id, mapping_id);
    let latest_status: String =
        db::query!("SELECT status FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {latest_id}")
            .scalar()
            .await?
            .expect("latest mapping status");
    assert_eq!(latest_status, "stale_requires_reapproval");

    let mut stale_attempt = signoff_input(
        workspace_id,
        user.id as i64,
        mapping_id,
        version,
        signed.dependency_input_sha256,
        "stale-approval-attempt",
    );
    stale_attempt.decision_target_id = target;
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(stale_attempt).await,
    )
    .await
    .expect_err("superseded mapping approval must fail");
    assert_eq!(err.status(), laravel::http::StatusCode::CONFLICT);

    insert_account_object_version(
        workspace_id,
        batch_id,
        object_identity_id,
        3,
        new_object_id,
        payload,
        "removed_or_deleted",
        actor_user_id,
    )
    .await?;
    let removed_refresh = generate(workspace_id, batch_id, user.id as i64).await?;
    assert!(removed_refresh.refreshed_count >= 1);
    let removed_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("removed mapping");
    assert_ne!(removed_id, latest_id);
    let removed_action: String = db::query!(
        "SELECT decision_action FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {removed_id}"
    )
    .scalar()
    .await?
    .expect("removed mapping action");
    let removed_status: String =
        db::query!("SELECT status FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {removed_id}")
            .scalar()
            .await?
            .expect("removed mapping status");
    assert_eq!(removed_action, "quarantine");
    assert_eq!(removed_status, "needs_review");
    let (removed_version, removed_hash, ..) = mapping_details(workspace_id, removed_id).await?;
    let mut removed_create = signoff_input(
        workspace_id,
        user.id as i64,
        removed_id,
        removed_version,
        removed_hash,
        "removed-create-signoff",
    );
    removed_create.decision_type = "create_new".to_string();
    removed_create.decision_target_type = None;
    removed_create.decision_target_id = None;
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(removed_create).await,
    )
    .await
    .expect_err("removed source object cannot approve create_new");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn child_delta_batches_inherit_root_mappings_and_refresh_child_object_versions(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-review-child").await;
    let root_batch_id = import_fixture(workspace_id, &user, "child-root-import").await?;
    let root_generation = generate(workspace_id, root_batch_id, user.id as i64).await?;
    assert!(root_generation.created_count >= 7);
    let child_batch_id =
        insert_child_delta_batch(workspace_id, root_batch_id, user.id as i64, "child-delta-inheritance").await?;

    let inherited = generate(workspace_id, child_batch_id, user.id as i64).await?;
    assert_eq!(inherited.root_batch_id, root_batch_id);
    assert_eq!(inherited.created_count, 0);
    assert_eq!(inherited.refreshed_count, 0);
    assert_eq!(inherited.unchanged_count, inherited.mapping_count);
    assert!(inherited.idempotent_replay);
    let child_introduced: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND introduced_batch_id = {child_batch_id}"
    )
    .scalar()
    .await?
    .expect("child-introduced mapping count");
    assert_eq!(child_introduced, 0);

    let object_identity_id: Uuid = db::query!(
        "SELECT id FROM migration_object_identities
         WHERE workspace_id = {workspace_id} AND source_object_type = 'account'"
    )
    .scalar()
    .await?
    .expect("account identity");
    let old_object_id: Uuid = db::query!(
        "SELECT id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}
           AND object_version_number = 1"
    )
    .scalar()
    .await?
    .expect("root object version");
    let mut payload: Value = db::query!(
        "SELECT canonical_payload_json FROM migration_objects
         WHERE workspace_id = {workspace_id} AND id = {old_object_id}"
    )
    .scalar()
    .await?
    .expect("root object payload");
    payload["fields"]["name"] = json!("  CASH   ON HAND  ");
    let nonmaterial_object_id = insert_account_object_version(
        workspace_id,
        child_batch_id,
        object_identity_id,
        2,
        old_object_id,
        payload.clone(),
        "present",
        user.id as i64,
    )
    .await?;
    let nonmaterial_refresh = generate(workspace_id, child_batch_id, user.id as i64).await?;
    assert_eq!(nonmaterial_refresh.refreshed_count, 0);
    assert!(nonmaterial_refresh.idempotent_replay);

    payload["fields"]["name"] = json!("Child Cash Account");
    insert_account_object_version(
        workspace_id,
        child_batch_id,
        object_identity_id,
        3,
        nonmaterial_object_id,
        payload,
        "present",
        user.id as i64,
    )
    .await?;

    let refreshed = generate(workspace_id, child_batch_id, user.id as i64).await?;
    assert!(refreshed.refreshed_count >= 1);
    let child_introduced_after_refresh: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND introduced_batch_id = {child_batch_id}"
    )
    .scalar()
    .await?
    .expect("child-introduced refreshed mapping count");
    assert_eq!(child_introduced_after_refresh, 2);
    Ok(())
}

#[laravel::test]
async fn mapping_review_http_requires_manage_permission_and_supports_list_generate_signoff(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-review-http").await;
    let batch_id = import_fixture(workspace_id, &user, "http-import").await?;

    let unauthenticated = app
        .post(format!(
            "/w/map-review-http/migration/batches/{batch_id}/mapping-proposals"
        ))
        .json(json!({}))
        .await;
    unauthenticated.assert_status(401);

    let viewer = create_user("map-review-viewer@example.com").await;
    let member_id = str::uuid();
    let viewer_id = viewer.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {viewer_id}, 'viewer')"
    )
    .insert()
    .await?;
    let forbidden = app
        .post(format!(
            "/w/map-review-http/migration/batches/{batch_id}/mapping-proposals"
        ))
        .acting_as(&viewer)
        .json(json!({}))
        .await;
    forbidden.assert_status(403);

    let created = app
        .post(format!(
            "/w/map-review-http/migration/batches/{batch_id}/mapping-proposals"
        ))
        .acting_as(&user)
        .json(json!({}))
        .await;
    created.assert_status(201);
    assert!(created.json()["generation"]["created_count"].as_i64().unwrap() >= 7);

    let replay = app
        .post(format!(
            "/w/map-review-http/migration/batches/{batch_id}/mapping-proposals"
        ))
        .acting_as(&user)
        .json(json!({}))
        .await;
    replay.assert_status(200);
    assert_eq!(replay.json()["generation"]["idempotent_replay"].as_bool(), Some(true));

    let list = app
        .get(format!("/w/map-review-http/migration/batches/{batch_id}/mappings"))
        .acting_as(&user)
        .await;
    list.assert_status(200);
    let list_json = list.json();
    let mappings = list_json["mappings"].as_array().expect("mappings array");
    assert!(mappings.len() >= 7);
    let php_status = mappings
        .iter()
        .find(|row| row["subject_key"].as_str() == Some("currency:PHP"))
        .and_then(|row| row["status"].as_str());
    let usd_status = mappings
        .iter()
        .find(|row| row["subject_key"].as_str() == Some("currency:USD"))
        .and_then(|row| row["status"].as_str());
    assert_eq!(php_status, Some("proposed"));
    assert_eq!(usd_status, Some("needs_review"));

    let currency_mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'currency'
           AND subject_key = 'currency:USD'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("currency mapping");
    let (version, hash, ..) = mapping_details(workspace_id, currency_mapping_id).await?;
    let missing_evidence = app
        .post(format!(
            "/w/map-review-http/migration/mappings/{currency_mapping_id}/signoff"
        ))
        .acting_as(&user)
        .json(json!({
            "expected_mapping_version": version,
            "expected_dependency_input_sha256": hash,
            "decision_type": "create_new",
            "resolution_reason": "USD requires explicit multicurrency enablement",
            "idempotency_key": "http-usd-signoff-missing-evidence"
        }))
        .await;
    missing_evidence.assert_status(422);

    let signoff_path = format!("/w/map-review-http/migration/mappings/{currency_mapping_id}/signoff");
    let signoff_payload = json!({
        "expected_mapping_version": version,
        "expected_dependency_input_sha256": hash,
        "decision_type": "create_new",
        "resolution_reason": "USD requires explicit multicurrency enablement",
        "accountant_note": "Owner reviewed currency policy",
        "decision_evidence_json": {
            "rate_source": "QuickBooks source transaction rates with batch review",
            "source_amount_basis": "source currency amounts preserved exactly",
            "home_amount_basis": "home amounts use explicit batch rates",
            "rounding_policy": "scale-8 rounding; FX residual absorbs into the largest shorter-side line, with exact amount ties ordered ascending by account number, account UUID, foreign debit, foreign credit, party UUID, tax-code UUID, dimension UUID, and description (None before Some for optional values); migration canonicalizes source lines before posting by canonical location identity, source member, source sheet, and positional-independent row-content hash"
        },
        "idempotency_key": "http-usd-signoff"
    });
    let first_payload = signoff_payload.clone();
    let second_payload = signoff_payload;
    let first_path = signoff_path.clone();
    let second_path = signoff_path;
    let first = async { app.post(&first_path).acting_as(&user).json(first_payload).await };
    let second = async { app.post(&second_path).acting_as(&user).json(second_payload).await };
    let (first, second) = tokio::join!(first, second);
    let mut statuses = [first.status(), second.status()];
    statuses.sort();
    assert_eq!(statuses, [200, 201], "concurrent signoff statuses: {statuses:?}");
    assert_eq!(
        first.json()["signoff"]["decision_id"],
        second.json()["signoff"]["decision_id"]
    );
    assert_eq!(first.json()["signoff"]["status"].as_str(), Some("approved"));

    let tax_mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("tax mapping");
    let (tax_version, tax_hash, ..) = mapping_details(workspace_id, tax_mapping_id).await?;
    let tax_path = format!("/w/map-review-http/migration/mappings/{tax_mapping_id}/signoff");
    let missing_tax_evidence = app
        .post(&tax_path)
        .acting_as(&user)
        .json(json!({
            "expected_mapping_version": tax_version,
            "expected_dependency_input_sha256": tax_hash,
            "decision_type": "create_new",
            "resolution_reason": "VAT treatment reviewed without recording evidence",
            "idempotency_key": "http-tax-signoff-missing-evidence"
        }))
        .await;
    missing_tax_evidence.assert_status(422);
    let tax_signoff = app
        .post(&tax_path)
        .acting_as(&user)
        .json(json!({
            "expected_mapping_version": tax_version,
            "expected_dependency_input_sha256": tax_hash,
            "decision_type": "create_new",
            "resolution_reason": "VAT treatment reviewed",
            "decision_evidence_json": {
                "bir_tax_treatment": "Map source VAT12 as Philippine VAT-able output/input tax according to transaction usage; no US sales-tax inference"
            },
            "idempotency_key": "http-tax-signoff"
        }))
        .await;
    tax_signoff.assert_status(201);
    assert_eq!(tax_signoff.json()["signoff"]["status"].as_str(), Some("approved"));
    Ok(())
}

async fn import_bytes(workspace_id: Uuid, user: &User, key: &str, bytes: Vec<u8>) -> laravel::Result<Uuid> {
    let actor_user_id = user.id as i64;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: "mapping-review.zip".to_string(),
        content_type: Some("application/zip".to_string()),
        bytes,
        idempotency_key: key.to_string(),
        migration_mode: "full_history".to_string(),
        cutoff_date: Date::new(2026, 11, 30).expect("date"),
        source_product_region: None,
    };
    let result = with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationSnapshotImportService::import(input).await,
    )
    .await?;
    Ok(result.batch_id)
}

#[allow(clippy::too_many_arguments)]
async fn insert_object_version(
    workspace_id: Uuid,
    batch_id: Uuid,
    object_identity_id: Uuid,
    object_version_number: i32,
    supersedes_migration_object_id: Uuid,
    payload: Value,
    source_object_type: &str,
    actor_user_id: i64,
) -> laravel::Result<Uuid> {
    let payload_sha256 = dependency_input_sha256(&payload);
    let object_dedupe_sha256 = dependency_input_sha256(&json!({
        "object_version_number": object_version_number,
        "payload_sha256": payload_sha256,
        "presence_state": "present",
    }));
    let new_object_id = str::uuid();
    let correlation_id = str::uuid();
    let transition_correlation_id = str::uuid();
    let event_id = str::uuid();
    let event_metadata = json!({"reviewer_probe": "tax-atc-materiality"});
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_objects (
                 id, workspace_id, batch_id, object_identity_id, object_version_number,
                 supersedes_migration_object_id, presence_state, source_object_type,
                 source_deleted_state, canonical_payload_json, payload_sha256,
                 parse_status, normalization_status, object_dedupe_sha256,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {new_object_id}, {workspace_id}, {batch_id}, {object_identity_id}, {object_version_number},
                 {supersedes_migration_object_id}, 'present', {source_object_type},
                 'not_deleted', {payload}, {payload_sha256},
                 'parsed', 'normalized', {object_dedupe_sha256},
                 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id,
                 event_type, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {object_identity_id}, {new_object_id}, {batch_id},
                 'supersession', 'reviewer material dependency change', {event_metadata}, 'user', {actor_user_id},
                 {transition_correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE migration_object_states
             SET current_migration_object_id = {new_object_id}, correlation_id = {transition_correlation_id},
                 version = version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(new_object_id)
}

#[laravel::test]
async fn reviewer_probe_atc_code_copied_to_target_is_material(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-atc").await;
    let zip = zip_files(vec![(
        "TaxCodes.csv",
        concat!(
            "QuickBooks Tax Codes Export\n",
            "name,code,tax_type,rate,vat_classification,bir_classification,atc_code\n",
            "VAT 12%,VAT12,vat,12,vatable,bir-one,atc-one\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "atc-materiality-import", zip).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("tax mapping");
    let dependency: Value = db::query!(
        "SELECT dependency_input_json FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("dependency input");
    let attrs: Value = db::query!(
        "SELECT source_display_metadata->'proposed_target_attributes' FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("target attrs");

    assert_eq!(dependency["bir_classification"], json!("bir-one"));
    assert_eq!(
        dependency["atc_code"],
        json!("atc-one"),
        "atc_code is copied into the target and must participate in the canonical dependency hash"
    );
    assert_eq!(attrs["atc_code"], json!("atc-one"));

    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("initial tax mapping approval".to_string()),
        accountant_note: None,
        decision_evidence_json: Some(json!({"bir_tax_treatment": "Philippine VAT treatment reviewed"})),
        idempotency_key: "atc-initial-signoff".to_string(),
    };
    let signed = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await?;
    assert_eq!(signed.status, "approved");

    let object_identity_id: Uuid = db::query!(
        "SELECT id FROM migration_object_identities
         WHERE workspace_id = {workspace_id} AND source_object_type = 'tax_code'"
    )
    .scalar()
    .await?
    .expect("tax object identity");
    let old_object_id: Uuid = db::query!(
        "SELECT id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}
           AND object_version_number = 1"
    )
    .scalar()
    .await?
    .expect("old tax object");
    let mut payload: Value = db::query!(
        "SELECT canonical_payload_json FROM migration_objects WHERE workspace_id = {workspace_id} AND id = {old_object_id}"
    )
    .scalar()
    .await?
    .expect("old tax payload");
    payload["fields"]["atc_code"] = json!("atc-two");
    insert_object_version(
        workspace_id,
        batch_id,
        object_identity_id,
        2,
        old_object_id,
        payload,
        "tax_code",
        user.id as i64,
    )
    .await?;

    let refreshed = generate(workspace_id, batch_id, user.id as i64).await?;
    assert!(
        refreshed.refreshed_count >= 1,
        "changing atc_code must materially supersede the approved mapping; generation result: {refreshed:?}"
    );
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_invalid_tax_rate_cannot_be_approved_for_create(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-rate").await;
    let zip = zip_files(vec![(
        "TaxCodes.csv",
        concat!(
            "QuickBooks Tax Codes Export\n",
            "name,code,tax_type,tax_rate,vat_classification,bir_classification\n",
            "Broken VAT,VATX,vat,not-a-rate,vatable,atc-one\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "invalid-rate-import", zip).await?;
    let generation = generate(workspace_id, batch_id, user.id as i64).await?;
    assert!(generation.created_count >= 1);
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("tax mapping");
    let dependency: Value = db::query!(
        "SELECT dependency_input_json FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("dependency input");
    assert_eq!(dependency["rate"], json!("not-a-rate"));
    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("attempt invalid tax approval".to_string()),
        accountant_note: None,
        decision_evidence_json: Some(json!({"bir_tax_treatment": "reviewed"})),
        idempotency_key: "invalid-rate-signoff".to_string(),
    };
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await
    .expect_err("a non-decimal source tax rate must not be approvable for create_new");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn bir_classification_populates_target_atc_when_explicit_atc_is_absent(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-bir-fallback").await;
    let zip = zip_files(vec![(
        "TaxCodes.csv",
        concat!(
            "QuickBooks Tax Codes Export\n",
            "name,code,tax_type,rate,vat_classification,bir_classification\n",
            "VAT 12%,VATB,vat,12,vatable,ATC-BIR\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "bir-fallback-import", zip).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let dependency: Value = db::query!(
        "SELECT dependency_input_json FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("dependency input");
    let attrs: Value = db::query!(
        "SELECT source_display_metadata->'proposed_target_attributes' FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("target attrs");

    assert_eq!(dependency["bir_classification"], json!("atc-bir"));
    assert_eq!(dependency["atc_code"], json!("atc-bir"));
    assert_eq!(attrs["atc_code"], json!("ATC-BIR"));
    Ok(())
}

async fn invalid_tax_rate_signoff_rejected(app: &Application, slug: &str, rate: &str) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(app, slug).await;
    let csv = format!(
        "QuickBooks Tax Codes Export\nname,code,tax_type,tax_rate,vat_classification,bir_classification\nBroken VAT,VAT{slug},vat,{rate},vatable,atc-one\n"
    );
    let zip = zip_files(vec![("TaxCodes.csv", csv.into_bytes())]);
    let batch_id = import_bytes(workspace_id, &user, &format!("{slug}-import"), zip).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("tax mapping");
    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("attempt invalid tax approval".to_string()),
        accountant_note: None,
        decision_evidence_json: Some(json!({"bir_tax_treatment": "reviewed"})),
        idempotency_key: format!("{slug}-signoff"),
    };
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await
    .expect_err("invalid exact tax rate evidence must not be approvable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn create_new_rejects_noncanonical_or_out_of_range_tax_rates(app: Application) -> laravel::Result<()> {
    invalid_tax_rate_signoff_rejected(&app, "rate-exp", "1e2").await?;
    invalid_tax_rate_signoff_rejected(&app, "rate-negative", "-1").await?;
    invalid_tax_rate_signoff_rejected(&app, "rate-scale", "0.0000001").await?;
    invalid_tax_rate_signoff_rejected(&app, "rate-range", "10000").await?;
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_invalid_tax_effective_date_cannot_be_approved_for_create(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-date").await;
    let zip = zip_files(vec![(
        "TaxCodes.csv",
        concat!(
            "QuickBooks Tax Codes Export\n",
            "name,code,tax_type,rate,vat_classification,bir_classification,effective_from\n",
            "VAT 12%,VATD,vat,12,vatable,atc-one,not-a-date\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "invalid-date-import", zip).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'tax_code'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("tax mapping");
    let dependency: Value = db::query!(
        "SELECT dependency_input_json FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("dependency input");
    assert_eq!(dependency["effective_from"], json!("not-a-date"));
    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("attempt invalid date approval".to_string()),
        accountant_note: None,
        decision_evidence_json: Some(json!({"bir_tax_treatment": "reviewed"})),
        idempotency_key: "invalid-date-signoff".to_string(),
    };
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await
    .expect_err("a non-date source tax effective_from must not be approvable for create_new");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_create_new_rejects_unique_key_collision(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-unique").await;
    let batch_id = import_fixture(workspace_id, &user, "unique-collision-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("account mapping");
    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("attempt duplicate account creation".to_string()),
        accountant_note: None,
        decision_evidence_json: None,
        idempotency_key: "unique-collision-signoff".to_string(),
    };
    let err = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await
    .expect_err("create_new must fail closed when the copied target unique key collides with an existing row");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn collision_evidence_distinguishes_exact_raw_unique_keys_from_canonical_similarity(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-exact-unique-evidence").await;
    let zip = zip_files(vec![(
        "Accounts.csv",
        concat!(
            "QuickBooks Accounts Export\n",
            "name,account_number,account_type,subtype,currency\n",
            "Case Sensitive Source,x100,asset,cash,php\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "exact-unique-evidence-import", zip).await?;
    for (number, name, active) in [
        ("X100", "Canonical Similarity Target", true),
        ("x100", "Exact Raw Target", false),
    ] {
        let account_id = str::uuid();
        db::query!(
            "INSERT INTO accounts (id, workspace_id, account_number, name, account_type, normal_balance, currency_code, is_active)
             VALUES ({account_id}, {workspace_id}, {number}, {name}, 'asset', 'debit', 'PHP', {active})"
        )
        .insert()
        .await?;
    }
    generate(workspace_id, batch_id, user.id as i64).await?;

    let candidates: Value = db::query!(
        "SELECT current.evidence_metadata->'collision_candidates'
         FROM migration_mappings current
         JOIN migration_mapping_states state ON state.workspace_id = current.workspace_id
          AND state.current_mapping_id = current.id
         WHERE current.workspace_id = {workspace_id}
           AND current.subject_type = 'account'
           AND current.dependency_input_json->>'account_number' = 'x100'
         ORDER BY current.mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("collision candidates evidence");
    let rows = candidates.as_array().expect("collision candidates array");
    let uppercase = rows
        .iter()
        .find(|row| {
            row["summary"]
                .as_str()
                .is_some_and(|summary| summary.starts_with("X100 · "))
        })
        .expect("canonical uppercase collision");
    assert_eq!(uppercase["strong_key"].as_bool(), Some(true));
    assert_eq!(uppercase["exact_unique_key_conflict"].as_bool(), Some(false));
    let lowercase = rows
        .iter()
        .find(|row| {
            row["summary"]
                .as_str()
                .is_some_and(|summary| summary.starts_with("x100 · "))
        })
        .expect("exact lowercase collision");
    assert_eq!(lowercase["strong_key"].as_bool(), Some(true));
    assert_eq!(lowercase["exact_unique_key_conflict"].as_bool(), Some(true));
    assert_eq!(lowercase["active"].as_bool(), Some(false));
    Ok(())
}

#[laravel::test]
async fn create_new_rejects_tax_and_dimension_unique_key_collisions(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-unique-tax-dimension").await;
    let zip = zip_files(vec![
        (
            "TaxCodes.csv",
            concat!(
                "QuickBooks Tax Codes Export\n",
                "name,code,tax_type,rate,vat_classification\n",
                "Standard VAT,VAT-12,vat,0.12,vatable\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Classes.csv",
            concat!("QuickBooks Classes Export\n", "name,code\n", "Operations,OPS\n")
                .as_bytes()
                .to_vec(),
        ),
        (
            "Locations.csv",
            concat!(
                "QuickBooks Locations Export\n",
                "name,code\n",
                "Operations Location,OPS\n"
            )
            .as_bytes()
            .to_vec(),
        ),
    ]);
    let batch_id = import_bytes(workspace_id, &user, "unique-tax-dimension-import", zip).await?;
    let dimension_id = str::uuid();
    db::query!(
        "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name, is_active)
         VALUES ({dimension_id}, {workspace_id}, 'class', 'OPS', 'Operations', false)"
    )
    .insert()
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let tax_mapping = mapping_id_for_dependency(workspace_id, "tax_code", "code", "vat-12").await?;
    let err = attempt_create_signoff(
        workspace_id,
        &user,
        tax_mapping,
        Some(json!({"bir_tax_treatment": "reviewed"})),
    )
    .await
    .expect_err("create_new must reject an existing tax code unique key");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let dimension_mapping: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = 'dimension'
           AND dependency_input_json ->> 'dimension_type' = 'class'
           AND dependency_input_json ->> 'code' = 'ops'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("class dimension mapping");
    let err = attempt_create_signoff(workspace_id, &user, dimension_mapping, None)
        .await
        .expect_err("create_new must reject even an inactive existing dimension unique key");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let location_mapping: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = 'dimension'
           AND dependency_input_json ->> 'dimension_type' = 'location'
           AND dependency_input_json ->> 'code' = 'ops'
         ORDER BY mapping_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("location dimension mapping");
    attempt_create_signoff(workspace_id, &user, location_mapping, None)
        .await
        .expect("same dimension code in a different dimension_type should remain appliable");
    Ok(())
}

async fn mapping_id_for_dependency(
    workspace_id: Uuid,
    subject_type: &str,
    dependency_key: &str,
    dependency_value: &str,
) -> laravel::Result<Uuid> {
    db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND dependency_input_json ->> {dependency_key} = {dependency_value}
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("expected mapping for dependency evidence"))
}

async fn attempt_create_signoff(
    workspace_id: Uuid,
    user: &User,
    mapping_id: Uuid,
    decision_evidence_json: Option<Value>,
) -> laravel::Result<app::migration::mapping_review::MappingSignoffResult> {
    let (version, hash, ..) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: "create_new".to_string(),
        decision_target_type: None,
        decision_target_id: None,
        resolution_reason: Some("typed target attribute probe".to_string()),
        accountant_note: None,
        decision_evidence_json,
        idempotency_key: format!("typed-create-{mapping_id}"),
    };
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await
}

async fn invalid_target_attributes(workspace_id: Uuid, mapping_id: Uuid) -> Vec<String> {
    let value: Value = db::query!(
        "SELECT evidence_metadata->'invalid_target_attributes' FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await
    .expect("read invalid target attributes")
    .expect("invalid target attribute evidence");
    value
        .as_array()
        .expect("invalid target attributes array")
        .iter()
        .map(|value| value.as_str().expect("attribute name").to_string())
        .collect()
}

#[laravel::test]
async fn typed_target_attributes_are_canonicalized_or_fail_closed_for_create(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-typed-targets").await;
    let long_account_number = "1".repeat(21);
    let long_dimension_code = "D".repeat(33);
    let account_csv = format!(
        "QuickBooks Accounts Export\nname,account_number,account_type,subtype,currency\nValid Asset,99999,ASSET,cash,php\nBad Asset,{long_account_number},not-an-account-type,cash,PHP\nBad Currency,99998,asset,cash,PHP\n"
    );
    let tax_csv = concat!(
        "QuickBooks Tax Codes Export\n",
        "name,code,tax_type,rate,vat_classification,bir_classification,effective_from,effective_to,effective_date\n",
        "Valid Tax,VALIDTAX,VAT,12.000000,VATABLE,atc-one,11/30/2026,12/31/2026,\n",
        "Bad Tax,BADTAX,not-a-tax-type,12,not-a-vat-classification,atc-one,2026-11-30,,\n",
        "Bad End Date,BADEND,vat,12,vatable,atc-one,2026-11-30,not-a-date,\n",
        "Alias Conflict,ALIASDATE,vat,12,vatable,atc-one,not-a-date,,2026-01-01\n"
    );
    let zip = zip_files(vec![
        ("Accounts.csv", account_csv.into_bytes()),
        ("TaxCodes.csv", tax_csv.as_bytes().to_vec()),
        (
            "Customers.csv",
            concat!(
                "QuickBooks Customers Export\n",
                "name,customer,tax_id,email,phone\n",
                "Typed Customer,Typed Customer,123,typed@example.com,555\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Classes.csv",
            format!(
                "QuickBooks Classes Export\nname,code\nValid Dimension,VALIDDIM\nBad Dimension,{long_dimension_code}\n"
            )
            .into_bytes(),
        ),
    ]);
    let batch_id = import_bytes(workspace_id, &user, "typed-targets-import", zip).await?;
    let bad_currency_object_id: Uuid = db::query!(
        "SELECT id FROM migration_objects
         WHERE workspace_id = {workspace_id}
           AND canonical_payload_json -> 'fields' ->> 'account_number' = '99998'
         ORDER BY object_version_number DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("bad currency object version");
    let bad_currency_identity: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects WHERE workspace_id = {workspace_id} AND id = {bad_currency_object_id}"
    )
    .scalar()
    .await?
    .expect("bad currency object identity");
    let mut bad_currency_payload: Value = db::query!(
        "SELECT canonical_payload_json FROM migration_objects WHERE workspace_id = {workspace_id} AND id = {bad_currency_object_id}"
    )
    .scalar()
    .await?
    .expect("bad currency payload");
    bad_currency_payload["fields"]["currency"] = json!("P1P");
    bad_currency_payload["normalized"]["currency"] = json!("P1P");
    insert_account_object_version(
        workspace_id,
        batch_id,
        bad_currency_identity,
        2,
        bad_currency_object_id,
        bad_currency_payload,
        "present",
        user.id as i64,
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let bad_account =
        mapping_id_for_dependency(workspace_id, "account", "account_number", &long_account_number).await?;
    let invalid = invalid_target_attributes(workspace_id, bad_account).await;
    assert!(invalid.contains(&"account_number".to_string()), "{invalid:?}");
    assert!(invalid.contains(&"account_type".to_string()), "{invalid:?}");
    let err = attempt_create_signoff(workspace_id, &user, bad_account, None)
        .await
        .expect_err("invalid typed account target attributes must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let bad_tax = mapping_id_for_dependency(workspace_id, "tax_code", "code", "badtax").await?;
    let invalid = invalid_target_attributes(workspace_id, bad_tax).await;
    assert!(invalid.contains(&"tax_type".to_string()), "{invalid:?}");
    assert!(invalid.contains(&"vat_classification".to_string()), "{invalid:?}");
    let err = attempt_create_signoff(
        workspace_id,
        &user,
        bad_tax,
        Some(json!({"bir_tax_treatment": "reviewed"})),
    )
    .await
    .expect_err("invalid typed tax target attributes must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let bad_currency = mapping_id_for_dependency(workspace_id, "account", "account_number", "99998").await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, bad_currency).await,
        vec!["currency_code".to_string()]
    );
    let err = attempt_create_signoff(workspace_id, &user, bad_currency, None)
        .await
        .expect_err("invalid currency target attribute must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let bad_end_date = mapping_id_for_dependency(workspace_id, "tax_code", "code", "badend").await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, bad_end_date).await,
        vec!["effective_to".to_string()]
    );
    let err = attempt_create_signoff(
        workspace_id,
        &user,
        bad_end_date,
        Some(json!({"bir_tax_treatment": "reviewed"})),
    )
    .await
    .expect_err("invalid effective_to target attribute must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let alias_conflict = mapping_id_for_dependency(workspace_id, "tax_code", "code", "aliasdate").await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, alias_conflict).await,
        vec!["effective_from".to_string()]
    );
    let err = attempt_create_signoff(
        workspace_id,
        &user,
        alias_conflict,
        Some(json!({"bir_tax_treatment": "reviewed"})),
    )
    .await
    .expect_err("higher-precedence invalid effective_from must not be hidden by effective_date");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let bad_dimension =
        mapping_id_for_dependency(workspace_id, "dimension", "code", &long_dimension_code.to_lowercase()).await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, bad_dimension).await,
        vec!["code".to_string()]
    );
    let err = attempt_create_signoff(workspace_id, &user, bad_dimension, None)
        .await
        .expect_err("oversized dimension code must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let valid_account = mapping_id_for_dependency(workspace_id, "account", "account_number", "99999").await?;
    attempt_create_signoff(workspace_id, &user, valid_account, None)
        .await
        .expect("canonical typed account attributes should be appliable");
    let account_attrs: Value = db::query!(
        "SELECT source_display_metadata->'proposed_target_attributes' FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND id = {valid_account}"
    )
    .scalar()
    .await?
    .expect("account attrs");
    assert_eq!(account_attrs["account_type"], json!("asset"));
    assert_eq!(account_attrs["currency_code"], json!("PHP"));

    let valid_party = mapping_id_for_dependency(workspace_id, "party", "name", "typed customer").await?;
    attempt_create_signoff(workspace_id, &user, valid_party, None)
        .await
        .expect("valid party target attributes should be appliable");

    let valid_tax = mapping_id_for_dependency(workspace_id, "tax_code", "code", "validtax").await?;
    attempt_create_signoff(
        workspace_id,
        &user,
        valid_tax,
        Some(json!({"bir_tax_treatment": "reviewed"})),
    )
    .await
    .expect("canonical typed tax attributes should be appliable");
    let tax_attrs: Value = db::query!(
        "SELECT source_display_metadata->'proposed_target_attributes' FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND id = {valid_tax}"
    )
    .scalar()
    .await?
    .expect("tax attrs");
    assert_eq!(tax_attrs["tax_type"], json!("vat"));
    assert_eq!(tax_attrs["vat_classification"], json!("vatable"));
    assert_eq!(tax_attrs["rate"], json!("12"));
    assert_eq!(tax_attrs["effective_from"], json!("2026-11-30"));
    assert_eq!(tax_attrs["effective_to"], json!("2026-12-31"));

    let valid_dimension = mapping_id_for_dependency(workspace_id, "dimension", "code", "validdim").await?;
    attempt_create_signoff(workspace_id, &user, valid_dimension, None)
        .await
        .expect("valid dimension target attributes should be appliable");

    let php_currency = mapping_id_for_dependency(workspace_id, "currency", "currency_code", "PHP").await?;
    attempt_create_signoff(workspace_id, &user, php_currency, None)
        .await
        .expect("valid currency policy attributes should be appliable");
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_non_iso_currency_cannot_be_approved_for_create(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "map-probe-iso").await;
    let zip = zip_files(vec![(
        "Accounts.csv",
        concat!(
            "QuickBooks Accounts Export\n",
            "name,account_number,account_type,subtype,currency\n",
            "Invalid Currency Cash,77777,asset,cash,ABC\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "non-iso-import", zip).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "77777").await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, account_mapping).await,
        vec!["currency_code".to_string()]
    );
    let err = attempt_create_signoff(workspace_id, &user, account_mapping, None)
        .await
        .expect_err("a three-letter non-ISO account currency must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);

    let currency_mapping = mapping_id_for_dependency(workspace_id, "currency", "currency_code", "ABC").await?;
    assert_eq!(
        invalid_target_attributes(workspace_id, currency_mapping).await,
        vec!["currency_code".to_string()]
    );
    let err = attempt_create_signoff(workspace_id, &user, currency_mapping, None)
        .await
        .expect_err("a synthesized non-ISO currency policy must not be appliable");
    assert_eq!(err.status(), laravel::http::StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[laravel::test]
async fn migration_batch_inventory_http_exposes_readonly_batch_source_inventory(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "migration-inventory-http").await;
    let batch_id = import_fixture(workspace_id, &user, "inventory-http-import").await?;

    let unauthenticated = app
        .get(format!("/w/migration-inventory-http/migration/batches/{batch_id}"))
        .await;
    unauthenticated.assert_status(401);

    let response = app
        .get(format!("/w/migration-inventory-http/migration/batches/{batch_id}"))
        .acting_as(&user)
        .await;
    response.assert_status(200);
    let body = response.json();
    assert_eq!(body["batch"]["id"].as_str(), Some(batch_id.to_string().as_str()));
    assert_eq!(body["batch"]["status"].as_str(), Some("mapping_review"));
    assert_eq!(body["artifact"]["filename"].as_str(), Some("mapping-review.zip"));
    assert_eq!(
        body["workspace_authority"]["current_authoritative_system"].as_str(),
        Some("quickbooks_online")
    );
    assert_eq!(
        body["workspace_authority"]["migration_interaction_mode"].as_str(),
        Some("migration_trial")
    );
    assert!(body["inventory"]["object_count"].as_i64().unwrap() >= 7);
    assert!(
        body["inventory"]["by_type"]
            .as_array()
            .expect("inventory by type")
            .iter()
            .any(|row| row["source_object_type"].as_str() == Some("account"))
    );
    assert!(
        body["inventory"]["objects"]
            .as_array()
            .expect("inventory objects")
            .iter()
            .any(|row| row["source_object_type"].as_str() == Some("account"))
    );

    let list = app
        .get("/w/migration-inventory-http/migration/batches")
        .acting_as(&user)
        .await;
    list.assert_status(200);
    assert!(
        list.json()["batches"]
            .as_array()
            .expect("batch list")
            .iter()
            .any(|row| row["id"].as_str() == Some(batch_id.to_string().as_str()))
    );

    let account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("seeded collision account");
    let target_unauthenticated = app
        .get(format!(
            "/w/migration-inventory-http/migration/target-snapshots/account/{account_id}"
        ))
        .await;
    target_unauthenticated.assert_status(401);
    let target = app
        .get(format!(
            "/w/migration-inventory-http/migration/target-snapshots/account/{account_id}"
        ))
        .acting_as(&user)
        .await;
    target.assert_status(200);
    let target_body = target.json();
    assert_eq!(target_body["active"].as_bool(), Some(true));
    assert_eq!(
        target_body["snapshot"]["id"].as_str(),
        Some(account_id.to_string().as_str())
    );
    assert_eq!(target_body["snapshot"]["account_number"].as_str(), Some("10100"));
    assert_eq!(target_body["snapshot"]["name"].as_str(), Some("Cash on Hand"));
    Ok(())
}
