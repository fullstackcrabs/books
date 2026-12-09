use app::accounting::reconciliation::{ExtractedStatementLineInput, ReconciliationService};
use app::ingestion::IngestionActor;
use app::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use serde_json::json;

async fn create_user(email: &str) -> User {
    let password = Password::from("Compatibility!2026");
    create!(User {
        name: "Compatibility Owner",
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

async fn financial_account(workspace_id: Uuid, _user_id: i64) -> laravel::Result<Uuid> {
    let account_number = "10200".to_string();
    let ledger_account: Option<Uuid> =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}")
            .scalar()
            .await?;
    let ledger_account = ledger_account.ok_or_else(|| laravel::Error::msg("ledger account missing"))?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {ledger_account}, 'Compatibility Bank', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn reconciliation(workspace_id: Uuid, user_id: i64) -> laravel::Result<Uuid> {
    let financial_account_id = financial_account(workspace_id, user_id).await?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO reconciliations
         (id, workspace_id, financial_account_id, statement_start_date, statement_end_date, statement_ending_balance)
         VALUES ({id}, {workspace_id}, {financial_account_id}, DATE '2025-11-01', DATE '2025-11-30', 0)"
    )
    .insert()
    .await?;
    Ok(id)
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

#[laravel::test]
async fn compatibility_modes_are_default_deterministic_authorized_audited_and_write_free(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "compat-modes").await;
    let (other_ws, other_user) = workspace(&app, "compat-modes-other").await;
    let user_id = user.id as i64;

    let initial_counts: (i64, i64) =
        with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            let journals: i64 = db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {ws}")
                .scalar()
                .await?
                .unwrap_or(0);
            let lines: i64 = db::query!("SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws}")
                .scalar()
                .await?
                .unwrap_or(0);
            Ok((journals, lines))
        })
        .await?;
    assert_eq!(initial_counts, (0, 0));

    let default_mode = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::current_mode(ws).await
    })
    .await?;
    assert_eq!(default_mode, CompatibilityMode::LegacyOnly);
    assert!(CompatibilityService::capabilities(default_mode).legacy_direct_commit_permitted);
    assert!(!CompatibilityService::capabilities(default_mode).staging_commit_bridge_permitted);

    let invalid_skip = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::set_mode(
            ws,
            WorkspaceRole::Owner,
            CompatibilityMode::StagingDefault,
            actor(user_id),
            None,
        )
        .await
    })
    .await;
    assert!(invalid_skip.is_err(), "non-adjacent mode migration must fail closed");

    for next in [
        CompatibilityMode::ShadowStaging,
        CompatibilityMode::StagingOptional,
        CompatibilityMode::StagingDefault,
    ] {
        let mode = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            CompatibilityService::set_mode(
                ws,
                WorkspaceRole::Owner,
                next,
                actor(user_id),
                Some("matrix test".into()),
            )
            .await
        })
        .await?;
        assert_eq!(mode, next);
    }
    assert!(CompatibilityService::capabilities(CompatibilityMode::StagingDefault).staging_commit_bridge_permitted);

    let unauthorized = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::set_mode(
            ws,
            WorkspaceRole::Viewer,
            CompatibilityMode::StagingOptional,
            actor(user_id),
            None,
        )
        .await
    })
    .await;
    assert!(unauthorized.is_err(), "viewer role must not mutate compatibility mode");

    let mode: String = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT mode FROM ingestion_compatibility_modes WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing compatibility mode"))
    })
    .await?;
    assert_eq!(mode, "staging_default");

    let event_count: i64 = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_compatibility_mode_events WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing event count"))
    })
    .await?;
    assert_eq!(event_count, 3);
    #[derive(db::FromRow)]
    struct CompatibilityEventAudit {
        actor_type: String,
        actor_user_id: Option<i64>,
        previous_mode: Option<String>,
        next_mode: String,
        reason: Option<String>,
    }
    let audit: CompatibilityEventAudit =
        with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "SELECT actor_type, actor_user_id, previous_mode, next_mode, reason
             FROM ingestion_compatibility_mode_events
             WHERE workspace_id = {ws} AND next_mode = 'staging_default'
             LIMIT 1"
            )
            .select_one_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing compatibility audit event"))
        })
        .await?;
    assert_eq!(audit.actor_type, "user");
    assert_eq!(audit.actor_user_id, Some(user_id));
    assert_eq!(audit.previous_mode.as_deref(), Some("staging_optional"));
    assert_eq!(audit.next_mode, "staging_default");
    assert_eq!(audit.reason.as_deref(), Some("matrix test"));

    let immutable_event = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE ingestion_compatibility_mode_events SET reason = 'tampered' WHERE workspace_id = {ws}")
            .update()
            .await
    })
    .await;
    assert!(
        immutable_event.is_err(),
        "mode audit events must be direct-SQL immutable"
    );

    let immutable_preflight = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE ingestion_migration_preflight_reports SET status = 'enforced' WHERE workspace_id = {ws}")
            .update()
            .await
    })
    .await;
    assert!(
        immutable_preflight.is_err(),
        "migration preflight reports must be direct-SQL immutable"
    );

    let invalid_direct_transition =
        with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!("UPDATE ingestion_compatibility_modes SET mode = 'legacy_only' WHERE workspace_id = {ws}")
                .update()
                .await
        })
        .await;
    assert!(
        invalid_direct_transition.is_err(),
        "direct SQL must not bypass the deterministic compatibility transition matrix"
    );

    let other_user_id = other_user.id as i64;
    let cross_workspace_events: i64 =
        with_workspace_context(other_ws, Some(other_user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!("SELECT COUNT(*)::bigint FROM ingestion_compatibility_mode_events WHERE workspace_id = {ws}")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("missing cross-workspace event count"))
        })
        .await?;
    assert_eq!(
        cross_workspace_events, 0,
        "FORCE RLS must hide another workspace's audit events"
    );

    let final_counts: (i64, i64) = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let journals: i64 = db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .unwrap_or(0);
        let lines: i64 = db::query!("SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .unwrap_or(0);
        Ok((journals, lines))
    })
    .await?;
    assert_eq!(
        final_counts,
        (0, 0),
        "mode evaluation/transitions must not write journals or statement lines"
    );

    Ok(())
}

#[laravel::test]
async fn compatibility_audit_trigger_ignores_temporary_shadow_tables(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "compat-audit-shadow").await;
    let user_id = user.id as i64;

    let public_events: i64 = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "CREATE TEMP TABLE ingestion_compatibility_mode_events ON COMMIT DROP AS
             SELECT * FROM public.ingestion_compatibility_mode_events WHERE false"
        )
        .statement()
        .await?;
        CompatibilityService::set_mode(
            ws,
            WorkspaceRole::Owner,
            CompatibilityMode::ShadowStaging,
            actor(user_id),
            Some("shadow audit probe".into()),
        )
        .await?;
        db::query!("SELECT COUNT(*)::bigint FROM public.ingestion_compatibility_mode_events WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing public compatibility audit count"))
    })
    .await?;

    assert_eq!(
        public_events, 1,
        "compatibility audit trigger must write the public append-only table despite a temporary shadow table"
    );
    Ok(())
}

#[laravel::test]
async fn compatibility_http_endpoints_expose_default_and_validate_mode_transitions(
    app: Application,
) -> laravel::Result<()> {
    let slug = "compat-http";
    let (_ws, user) = workspace(&app, slug).await;
    let show = app
        .get(format!("/w/{slug}/ingestion/compatibility"))
        .acting_as(&user)
        .await;
    show.assert_status(200);
    assert_eq!(show.json()["mode"], json!("legacy_only"));
    assert_eq!(
        show.json()["capabilities"]["legacy_direct_commit_permitted"],
        json!(true)
    );
    assert_eq!(
        show.json()["capabilities"]["staging_commit_bridge_permitted"],
        json!(false)
    );
    assert_eq!(
        show.json()["capabilities"]["staging_commit_bridge_available"],
        json!(false)
    );
    assert_eq!(show.json()["capabilities"]["shadow_comparison_active"], json!(false));

    let invalid = app
        .post(format!("/w/{slug}/ingestion/compatibility/mode"))
        .acting_as(&user)
        .json(json!({ "mode": "staging_default", "reason": "skip modes" }))
        .await;
    invalid.assert_status(422);
    assert_eq!(invalid.json()["code"], json!("ingestion_compatibility_mode_rejected"));

    let valid = app
        .post(format!("/w/{slug}/ingestion/compatibility/mode"))
        .acting_as(&user)
        .json(json!({ "mode": "shadow_staging", "reason": "start shadow validation" }))
        .await;
    valid.assert_status(200);
    assert_eq!(valid.json()["mode"], json!("shadow_staging"));
    assert_eq!(valid.json()["capabilities"]["shadow_comparison_expected"], json!(true));
    assert_eq!(
        valid.json()["capabilities"]["legacy_direct_commit_permitted"],
        json!(true)
    );
    Ok(())
}

#[laravel::test]
async fn statement_line_external_id_preflight_enforces_clean_index_and_reports_duplicates_without_data_loss(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "compat-preflight").await;
    let user_id = user.id as i64;
    let reconciliation_id = reconciliation(ws, user_id).await?;
    let external_id = "extraction:00000000-0000-0000-0000-000000000001:line:0".to_string();
    let first_id = str::uuid();
    db::query!(
        "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount, external_id)
         VALUES ({first_id}, {ws}, {reconciliation_id}, DATE '2025-11-03', 'original', 100, {external_id})"
    )
    .insert()
    .await?;

    let report = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::statement_line_external_id_preflight(ws).await
    })
    .await?;
    assert_eq!(report.external_id_rows, 1);
    assert_eq!(report.duplicate_groups, 0);
    assert_eq!(report.duplicate_rows, 0);
    assert!(report.unique_index_enforced);
    assert!(report.enforcement_possible);

    let duplicate_id = str::uuid();
    let duplicate_insert = db::query!(
        "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount, external_id)
         VALUES ({duplicate_id}, {ws}, {reconciliation_id}, DATE '2025-11-03', 'duplicate', 100, {external_id})"
    )
    .insert()
    .await;
    assert!(
        duplicate_insert.is_err(),
        "clean databases must enforce exact external-ID uniqueness"
    );

    let probe = db::transaction(async move |_tx| {
        db::query!("DROP INDEX idx_statement_lines_external_id_unique")
            .statement()
            .await?;
        for description in ["historic-a", "historic-b"] {
            let historic_id = str::uuid();
            db::query!(
                "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount, external_id)
                 VALUES ({historic_id}, {ws}, {reconciliation_id}, DATE '2025-11-03', {description}, 100, {external_id})"
            )
            .insert()
            .await?;
        }
        let duplicate_report = CompatibilityService::statement_line_external_id_preflight(ws).await?;
        assert_eq!(duplicate_report.duplicate_groups, 1);
        assert_eq!(duplicate_report.duplicate_rows, 3);
        assert!(!duplicate_report.unique_index_enforced);
        assert!(!duplicate_report.enforcement_possible);
        assert_eq!(duplicate_report.duplicate_examples.len(), 1);
        assert_eq!(duplicate_report.duplicate_examples[0].external_id, external_id);
        let probe_extraction = str::uuid();
        let input = ExtractedStatementLineInput {
            transaction_date: "2025-11-03".parse().unwrap(),
            description: "original".to_string(),
            reference: None,
            amount: "100".parse::<Decimal>().unwrap(),
            external_id: Some(external_id),
            bbox: None,
            page: None,
            confidence: "0.9".parse::<Decimal>().unwrap(),
        };
        let conflict = ReconciliationService::add_extracted_statement_lines_with_outcomes(
            ws,
            reconciliation_id,
            probe_extraction,
            vec![input],
        )
        .await;
        assert!(
            conflict
                .unwrap_err()
                .to_string()
                .contains("statement_line_external_id_conflict"),
            "duplicate historical external IDs must fail closed instead of selecting one arbitrary row"
        );
        Err::<(), laravel::Error>(laravel::Error::msg("rollback_duplicate_preflight_probe"))
    })
    .await;
    assert!(
        probe
            .unwrap_err()
            .to_string()
            .contains("rollback_duplicate_preflight_probe"),
        "duplicate probe must roll back its schema/data fixture"
    );

    let restored = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::statement_line_external_id_preflight(ws).await
    })
    .await?;
    assert!(
        restored.unique_index_enforced,
        "duplicate probe rollback must restore the unique index"
    );
    assert_eq!(
        restored.external_id_rows, 1,
        "duplicate probe must not leave rewritten or deleted production data"
    );
    Ok(())
}

#[laravel::test]
async fn statement_line_external_id_preflight_reports_global_index_enforceability_across_workspaces(
    app: Application,
) -> laravel::Result<()> {
    let (ws_a, user_a) = workspace(&app, "compat-global-a").await;
    let (ws_b, user_b) = workspace(&app, "compat-global-b").await;
    let user_a_id = user_a.id as i64;
    let user_b_id = user_b.id as i64;
    let reconciliation_a = reconciliation(ws_a, user_a_id).await?;
    let external_id = "extraction:00000000-0000-0000-0000-000000000099:line:0".to_string();

    let probe = db::transaction(async move |_tx| {
        db::query!("DROP INDEX idx_statement_lines_external_id_unique")
            .statement()
            .await?;
        for description in ["workspace-a-a", "workspace-a-b"] {
            let line_id = str::uuid();
            db::query!(
                "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount, external_id)
                 VALUES ({line_id}, {ws_a}, {reconciliation_a}, DATE '2025-11-03', {description}, 100, {external_id})"
            )
            .insert()
            .await?;
        }

        let clean_workspace_report =
            with_workspace_context(ws_b, Some(user_b_id), WorkspaceRole::Owner, async move |_ctx| {
                CompatibilityService::statement_line_external_id_preflight(ws_b).await
            })
            .await?;
        assert_eq!(clean_workspace_report.external_id_rows, 0);
        assert_eq!(clean_workspace_report.duplicate_groups, 0);
        assert_eq!(clean_workspace_report.duplicate_rows, 0);
        assert_eq!(clean_workspace_report.global_duplicate_groups, 1);
        assert_eq!(clean_workspace_report.global_duplicate_rows, 2);
        assert!(
            !clean_workspace_report.enforcement_possible,
            "duplicates in another workspace must block truthful global index enforceability"
        );

        Err::<(), laravel::Error>(laravel::Error::msg("rollback_cross_workspace_preflight_probe"))
    })
    .await;
    assert!(
        probe
            .unwrap_err()
            .to_string()
            .contains("rollback_cross_workspace_preflight_probe"),
        "cross-workspace duplicate probe must roll back its schema/data fixture"
    );

    let restored = with_workspace_context(ws_b, Some(user_b_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::statement_line_external_id_preflight(ws_b).await
    })
    .await?;
    assert!(restored.unique_index_enforced);
    assert_eq!(restored.global_duplicate_groups, 0);
    assert_eq!(restored.global_duplicate_rows, 0);
    assert!(restored.enforcement_possible);

    let direct_shadow_read = with_workspace_context(ws_b, Some(user_b_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_statement_line_external_id_rows")
            .scalar::<i64>()
            .await
    })
    .await;
    assert!(
        direct_shadow_read.is_err(),
        "internal cross-workspace external-ID shadow rows must not be directly readable by app_runtime"
    );
    Ok(())
}
