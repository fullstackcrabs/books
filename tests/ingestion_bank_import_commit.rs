use app::accounting::{
    BankImportRequest, BankImportRowInput, JournalService, LedgerTransferService, PeriodCloseService,
};
use app::ingestion::bank_import_commit::{StagedBankImportCommitInput, StagedBankImportCommitService};
use app::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use app::ingestion::manual_csv::{ManualCsvStagingService, ManualCsvUploadInput};
use app::ingestion::{CommitState, IngestionActor, ReviewState};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::json;
use std::str::FromStr;

async fn create_user(email: &str) -> User {
    let password = Password::from("Bridge!2026");
    create!(User {
        name: "Bridge Owner",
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

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

async fn enable_staging(workspace_id: Uuid, user_id: i64) -> laravel::Result<()> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        for mode in [CompatibilityMode::ShadowStaging, CompatibilityMode::StagingOptional] {
            CompatibilityService::set_mode(workspace_id, WorkspaceRole::Owner, mode, actor(user_id), None).await?;
        }
        Ok(())
    })
    .await
}

async fn financial_account(workspace_id: Uuid) -> laravel::Result<(Uuid, Uuid)> {
    let account_number = "10100".to_string();
    let ledger_account: Option<Uuid> =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}")
            .scalar()
            .await?;
    let ledger_account = ledger_account.ok_or_else(|| laravel::Error::msg("bank ledger account missing"))?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {ledger_account}, 'Bridge Bank', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok((id, ledger_account))
}

async fn account_number(workspace_id: Uuid, number: &str) -> laravel::Result<Uuid> {
    let number = number.to_string();
    db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {number}")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("ledger account missing"))
}

async fn stage_ready_rows(
    workspace_id: Uuid,
    user_id: i64,
    financial_account_id: Uuid,
    csv: &str,
) -> laravel::Result<(Uuid, Vec<Uuid>)> {
    let csv_bytes = csv.as_bytes().to_vec();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let actor = actor(user_id);
        let upload = ManualCsvStagingService::stage_upload(
            ManualCsvUploadInput {
                workspace_id,
                filename: Some("bridge.csv".into()),
                csv_bytes,
                ingestion_idempotency_key: format!("stage-{}", str::uuid()),
                financial_account_id: Some(financial_account_id),
                date_format: "YYYY-MM-DD".into(),
                positive_is_inflow: true,
            },
            actor,
        )
        .await?;
        let item_ids: Vec<Uuid> = db::query!(
            "SELECT id FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND envelope_id = {upload.envelope_id}
             ORDER BY row_index"
        )
        .select_as()
        .await?;
        for item_id in &item_ids {
            app::ingestion::IngestionService::transition_review_state(
                workspace_id,
                *item_id,
                ReviewState::Ready,
                actor,
                Some("approved for bridge test".into()),
            )
            .await?;
            app::ingestion::IngestionService::transition_commit_state(
                workspace_id,
                *item_id,
                CommitState::ReadyToCommit,
                actor,
                Some("validated for bridge test".into()),
            )
            .await?;
        }
        Ok((upload.envelope_id, item_ids))
    })
    .await
}

async fn commit_input(
    workspace_id: Uuid,
    envelope_id: Uuid,
    item_ids: Vec<Uuid>,
    default_category_id: Uuid,
    post: bool,
) -> StagedBankImportCommitInput {
    StagedBankImportCommitInput {
        workspace_id,
        envelope_id,
        item_ids,
        default_category_id,
        post,
    }
}

async fn journal_count(workspace_id: Uuid, user_id: i64) -> laravel::Result<i64> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("journal count missing"))
    })
    .await
}

#[laravel::test]
async fn staged_bank_import_commit_creates_links_events_and_exactly_replays(app: Application) -> laravel::Result<()> {
    let slug = "bridge-happy";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-03,Client deposit,5000.00000001,BPI-REF-000123\n",
    )
    .await?;
    assert_eq!(item_ids.len(), 1);

    let response = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": false,
        }))
        .await;
    response.assert_status(200);
    assert_eq!(response.json()["commit"]["created"], json!(1));
    assert_eq!(response.json()["commit"]["results"][0]["outcome"], json!("created"));
    let journal_id = response.json()["commit"]["results"][0]["journal_id"]
        .as_str()
        .expect("journal id")
        .parse::<Uuid>()
        .unwrap();

    #[derive(db::FromRow)]
    struct LinkRow {
        commit_state: String,
        committed_journal_id: Option<Uuid>,
        committed_journal_status: Option<String>,
        committed_entry_number: Option<String>,
        commit_idempotency_key: Option<String>,
        commit_source: Option<String>,
    }
    let item_id = item_ids[0];
    let link: LinkRow = db::query!(
        "SELECT commit_state, committed_journal_id, committed_journal_status, committed_entry_number,
                commit_idempotency_key, commit_source
         FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .expect("commit linkage row");
    assert_eq!(link.commit_state, "journal_draft_committed");
    assert_eq!(link.committed_journal_id, Some(journal_id));
    assert_eq!(link.committed_journal_status.as_deref(), Some("draft"));
    assert!(link.committed_entry_number.is_some());
    assert_eq!(link.commit_idempotency_key.map(|key| key.len()), Some(64));
    assert_eq!(link.commit_source.as_deref(), Some("staged_bridge"));

    let exact_amount: Option<Decimal> = db::query!(
        "SELECT debit FROM journal_lines
         WHERE workspace_id = {ws} AND journal_header_id = {journal_id} AND line_number = 1"
    )
    .scalar()
    .await?;
    assert_eq!(exact_amount, Decimal::from_str("5000.00000001").ok());

    let outcome_events: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_events
         WHERE workspace_id = {ws} AND item_id = {item_id}
           AND event_type = 'item.bank_import_commit_outcome'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(outcome_events, 1);

    let replay = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": false,
        }))
        .await;
    replay.assert_status(200);
    assert_eq!(replay.json()["commit"]["already_imported"], json!(1));
    assert_eq!(replay.json()["commit"]["replayed"], json!(1));
    assert_eq!(journal_count(ws, user_id).await?, 1);

    Ok(())
}

#[laravel::test]
async fn staged_bank_import_commit_posts_and_later_posting_links_back(app: Application) -> laravel::Result<()> {
    let slug = "bridge-post";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-04,Client deposit,100.00,BPI-REF-000124\n",
    )
    .await?;
    let input = commit_input(ws, envelope_id, item_ids.clone(), category_id, false).await;
    let result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(result.created, 1);
    let journal_id = result.results[0].journal_id.expect("journal id");

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        JournalService::post_draft(ws, user_id, journal_id).await?;
        Ok(())
    })
    .await?;

    let item_id = item_ids[0];
    let state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(state.as_deref(), Some("journal_post_committed"));
    let status: Option<String> =
        db::query!("SELECT committed_journal_status FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(status.as_deref(), Some("posted"));
    Ok(())
}

#[laravel::test]
async fn staged_and_legacy_imports_interoperate_through_exact_replay_and_strong_duplicate(
    app: Application,
) -> laravel::Result<()> {
    let slug = "bridge-interop";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;

    let exact_request = BankImportRequest {
        bank_account_id,
        default_category_id: category_id,
        date_format: "YYYY-MM-DD".into(),
        positive_is_inflow: true,
        post: false,
        rows: vec![BankImportRowInput {
            row: 0,
            date: "2026-11-05".into(),
            amount: "100.00".into(),
            description: "Same deposit".into(),
            party: None,
            category_id: Some(category_id),
            department: None,
            location: None,
            reference: Some("BPI-REF-000125".into()),
        }],
    };
    let staged_first_recheck = exact_request.clone();
    let legacy = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &exact_request).await
    })
    .await?;
    assert_eq!(legacy.created, 1);
    let legacy_journal_id = legacy.results[0].journal_id.expect("legacy journal");

    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-05,Same deposit,100.00,BPI-REF-000125\n",
    )
    .await?;
    let input = commit_input(ws, envelope_id, item_ids.clone(), category_id, false).await;
    let exact = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(exact.already_imported, 1, "exact outcome: {:?}", exact);
    assert_eq!(exact.results[0].journal_id, Some(legacy_journal_id));
    assert_eq!(journal_count(ws, user_id).await?, 1);

    let legacy_after_staged = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &staged_first_recheck).await
    })
    .await?;
    assert_eq!(legacy_after_staged.already_imported, 1);
    assert_eq!(legacy_after_staged.results[0].journal_id, Some(legacy_journal_id));
    assert_eq!(journal_count(ws, user_id).await?, 1);

    let duplicate_request = BankImportRequest {
        bank_account_id,
        default_category_id: category_id,
        date_format: "YYYY-MM-DD".into(),
        positive_is_inflow: true,
        post: false,
        rows: vec![BankImportRowInput {
            row: 0,
            date: "2026-11-06".into(),
            amount: "200.00".into(),
            description: "Legacy description".into(),
            party: None,
            category_id: Some(category_id),
            department: None,
            location: None,
            reference: Some("BPI-REF-000126".into()),
        }],
    };
    let duplicate_legacy = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &duplicate_request).await
    })
    .await?;
    let duplicate_journal_id = duplicate_legacy.results[0].journal_id.expect("duplicate journal");

    let (duplicate_envelope, duplicate_items) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-06,Staged description,200.00,BPI-REF-000126\n",
    )
    .await?;
    let input = commit_input(ws, duplicate_envelope, duplicate_items.clone(), category_id, false).await;
    let duplicate = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(duplicate.duplicates, 1);
    assert_eq!(duplicate.results[0].journal_id, Some(duplicate_journal_id));
    assert_eq!(journal_count(ws, user_id).await?, 2);

    let item_id = duplicate_items[0];
    let state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(state.as_deref(), Some("journal_draft_committed"));
    Ok(())
}

#[laravel::test]
async fn bridge_marks_conflicts_and_period_failures_without_journals(app: Application) -> laravel::Result<()> {
    let slug = "bridge-failures";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;

    let conflict_request = BankImportRequest {
        bank_account_id,
        default_category_id: category_id,
        date_format: "YYYY-MM-DD".into(),
        positive_is_inflow: true,
        post: false,
        rows: vec![BankImportRowInput {
            row: 0,
            date: "2026-11-07".into(),
            amount: "300.00".into(),
            description: "Existing conflicting amount".into(),
            party: None,
            category_id: Some(category_id),
            department: None,
            location: None,
            reference: Some("BPI-REF-000127".into()),
        }],
    };
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &conflict_request).await?;
        Ok(())
    })
    .await?;

    let (conflict_envelope, conflict_items) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-07,Staged conflicting amount,301.00,BPI-REF-000127\n",
    )
    .await?;
    let input = commit_input(ws, conflict_envelope, conflict_items.clone(), category_id, false).await;
    let conflict = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(conflict.conflicts, 1);
    let conflict_item = conflict_items[0];
    #[derive(db::FromRow)]
    struct FailureRow {
        commit_state: String,
        committed_journal_id: Option<Uuid>,
        commit_failure_reason: Option<String>,
        commit_idempotency_key: Option<String>,
        commit_source: Option<String>,
    }
    let failure: FailureRow = db::query!(
        "SELECT commit_state, committed_journal_id, commit_failure_reason, commit_idempotency_key, commit_source
         FROM ingestion_items WHERE workspace_id = {ws} AND id = {conflict_item}"
    )
    .select_one_as()
    .await?
    .expect("failure row");
    assert_eq!(failure.commit_state, "commit_failed");
    assert_eq!(failure.committed_journal_id, None);
    assert!(failure.commit_failure_reason.is_some());
    assert_eq!(failure.commit_idempotency_key.map(|key| key.len()), Some(64));
    assert_eq!(failure.commit_source.as_deref(), Some("staged_bridge"));

    let (period_envelope, period_items) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-10-07,Closed period deposit,10.00,BPI-REF-000128\n",
    )
    .await?;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        PeriodCloseService::close_period(ws, Date::from_str("2026-10-31").unwrap(), user_id).await?;
        Ok(())
    })
    .await?;
    let input = commit_input(ws, period_envelope, period_items, category_id, false).await;
    let period = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(period.failed, 1);
    assert!(period.results[0].error.is_some());

    let journals: i64 = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT COUNT(*)::bigint FROM journal_headers
             WHERE workspace_id = {ws} AND reference IN ('BPI-REF-000127', 'BPI-REF-000128')"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("journal count missing"))
    })
    .await?;
    assert_eq!(journals, 1, "only the pre-existing conflict journal may exist");
    Ok(())
}

#[laravel::test]
async fn bridge_rejects_cross_workspace_unapproved_and_mode_disabled_rows(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-rls").await;
    let (other_ws, other_user) = workspace(&app, "bridge-rls-other").await;
    let user_id = user.id as i64;
    let other_user_id = other_user.id as i64;
    enable_staging(ws, user_id).await?;
    enable_staging(other_ws, other_user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount\n2026-11-08,Cross workspace probe,10.00\n",
    )
    .await?;

    let cross_input = commit_input(other_ws, envelope_id, item_ids.clone(), category_id, false).await;
    let cross = with_workspace_context(other_ws, Some(other_user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(cross_input, WorkspaceRole::Owner, actor(other_user_id)).await
    })
    .await;
    assert!(cross.is_err(), "FORCE RLS must hide another workspace's envelope");

    let rejected_item = item_ids[0];
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        app::ingestion::IngestionService::transition_commit_state(
            ws,
            rejected_item,
            CommitState::NotReady,
            actor(user_id),
            Some("reset approval".into()),
        )
        .await?;
        app::ingestion::IngestionService::transition_review_state(
            ws,
            rejected_item,
            ReviewState::Rejected,
            actor(user_id),
            Some("reject row".into()),
        )
        .await?;
        app::ingestion::IngestionService::transition_commit_state(
            ws,
            rejected_item,
            CommitState::CommitNotApplicable,
            actor(user_id),
            Some("rejected rows do not commit".into()),
        )
        .await
    })
    .await?;
    let input = commit_input(ws, envelope_id, item_ids, category_id, false).await;
    let rejected = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await;
    assert!(rejected.is_err(), "rejected commit_not_applicable rows cannot commit");
    Ok(())
}

#[laravel::test]
async fn bridge_replays_subset_while_committing_remaining_rows(app: Application) -> laravel::Result<()> {
    let slug = "bridge-mixed-replay";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-09,First deposit,10.00,BPI-REF-000129\n2026-11-10,Second deposit,20.00,BPI-REF-000130\n",
    )
    .await?;
    assert_eq!(item_ids.len(), 2);

    let first_input = commit_input(ws, envelope_id, vec![item_ids[0]], category_id, false).await;
    let first = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(first_input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(first.created, 1);

    let second_input = commit_input(ws, envelope_id, item_ids, category_id, false).await;
    let second = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(second_input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(second.total, 2);
    assert_eq!(second.already_imported, 1);
    assert_eq!(second.created, 1);
    assert_eq!(second.replayed, 1);
    assert_eq!(journal_count(ws, user_id).await?, 2);
    Ok(())
}

#[laravel::test]
async fn concurrent_identical_bridge_commits_replay_without_duplicate_journals(
    app: Application,
) -> laravel::Result<()> {
    let slug = "bridge-concurrent";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-11,Concurrent deposit,30.00,BPI-REF-000131\n",
    )
    .await?;

    let payload = |item_ids: Vec<Uuid>| {
        json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": false,
        })
    };
    let first_payload = payload(item_ids.clone());
    let second_payload = payload(item_ids);
    let first = async {
        app.post(format!("/w/{slug}/ingestion/bank-import-commits"))
            .acting_as(&user)
            .json(first_payload)
            .await
    };
    let second = async {
        app.post(format!("/w/{slug}/ingestion/bank-import-commits"))
            .acting_as(&user)
            .json(second_payload)
            .await
    };
    let (first_response, second_response) = tokio::join!(first, second);
    first_response.assert_status(200);
    second_response.assert_status(200);
    assert_eq!(journal_count(ws, user_id).await?, 1);
    let first_outcome = first_response.json()["commit"]["results"][0]["outcome"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let second_outcome = second_response.json()["commit"]["results"][0]["outcome"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let outcomes = [first_outcome, second_outcome];
    assert!(
        outcomes.iter().any(|outcome| outcome == "created"),
        "outcomes: {outcomes:?}"
    );
    assert!(
        outcomes.iter().any(|outcome| outcome == "already_imported"),
        "outcomes: {outcomes:?}"
    );
    Ok(())
}

#[laravel::test]
async fn bridge_is_forbidden_before_staging_optional_mode(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-shadow-disabled").await;
    let user_id = user.id as i64;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::set_mode(
            ws,
            WorkspaceRole::Owner,
            CompatibilityMode::ShadowStaging,
            actor(user_id),
            None,
        )
        .await?;
        Ok(())
    })
    .await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount\n2026-11-12,Shadow-only deposit,10.00\n",
    )
    .await?;
    let input = commit_input(ws, envelope_id, item_ids, category_id, false).await;
    let result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await;
    assert!(result.is_err(), "shadow staging must not permit bridge commits");
    assert_eq!(journal_count(ws, user_id).await?, 0);
    Ok(())
}

#[laravel::test]
async fn approved_staging_account_assignment_overrides_default_category(app: Application) -> laravel::Result<()> {
    let slug = "bridge-assignment";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let default_category_id = account_number(ws, "40100").await?;
    let assigned_account_id = account_number(ws, "50100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount\n2026-11-13,Assigned deposit,40.00\n",
    )
    .await?;
    let item_id = item_ids[0];
    let assignment_id = str::uuid();
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, assigned_account_id)
             VALUES ({assignment_id}, {ws}, {item_id}, {assigned_account_id})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let input = commit_input(ws, envelope_id, item_ids, default_category_id, false).await;
    let result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(result.created, 1);
    let journal_id = result.results[0].journal_id.expect("journal id");
    let credit_account: Option<Uuid> = db::query!(
        "SELECT account_id FROM journal_lines
         WHERE workspace_id = {ws} AND journal_header_id = {journal_id} AND credit > 0"
    )
    .scalar()
    .await?;
    assert_eq!(credit_account, Some(assigned_account_id));
    Ok(())
}

#[laravel::test]
async fn debit_credit_csv_rows_preserve_signed_amount_scale_for_exact_legacy_replay(
    app: Application,
) -> laravel::Result<()> {
    let slug = "bridge-debit-credit";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "50100").await?;
    let legacy_request = BankImportRequest {
        bank_account_id,
        default_category_id: category_id,
        date_format: "YYYY-MM-DD".into(),
        positive_is_inflow: true,
        post: false,
        rows: vec![BankImportRowInput {
            row: 0,
            date: "2026-11-14".into(),
            amount: "-25.50".into(),
            description: "Office payment".into(),
            party: None,
            category_id: Some(category_id),
            department: None,
            location: None,
            reference: Some("BPI-REF-000132".into()),
        }],
    };
    let legacy = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &legacy_request).await
    })
    .await?;
    assert_eq!(legacy.created, 1);
    let legacy_journal_id = legacy.results[0].journal_id.expect("legacy journal");

    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,debit,credit,reference\n2026-11-14,Office payment,25.50,,BPI-REF-000132\n",
    )
    .await?;
    let input = commit_input(ws, envelope_id, item_ids, category_id, false).await;
    let result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(result.already_imported, 1);
    assert_eq!(result.results[0].journal_id, Some(legacy_journal_id));
    assert_eq!(journal_count(ws, user_id).await?, 1);
    Ok(())
}

#[laravel::test]
async fn bridge_revalidates_posting_authorization_without_bypassing_roles(app: Application) -> laravel::Result<()> {
    let slug = "bridge-post-authorization";
    let (ws, owner) = workspace(&app, slug).await;
    let owner_id = owner.id as i64;
    enable_staging(ws, owner_id).await?;
    let bookkeeper = create_user("bridge-bookkeeper@example.com").await;
    let member_id = str::uuid();
    let bookkeeper_id = bookkeeper.id as i64;
    let role = WorkspaceRole::Bookkeeper.as_str();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws}, {bookkeeper_id}, {role})"
    )
    .insert()
    .await?;

    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        owner_id,
        financial_account_id,
        "date,description,amount\n2026-11-15,Authorized deposit,50.00\n",
    )
    .await?;
    let payload = |post: bool| {
        json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": post,
        })
    };

    let forbidden = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&bookkeeper)
        .json(payload(true))
        .await;
    forbidden.assert_status(403);
    assert_eq!(journal_count(ws, owner_id).await?, 0);

    let draft = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&bookkeeper)
        .json(payload(false))
        .await;
    draft.assert_status(200);
    assert_eq!(draft.json()["commit"]["results"][0]["journal_status"], json!("draft"));
    Ok(())
}

#[laravel::test]
async fn changed_commit_input_for_linked_row_fails_closed_as_replay_conflict(app: Application) -> laravel::Result<()> {
    let slug = "bridge-replay-conflict";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount\n2026-11-16,Replay conflict deposit,60.00\n",
    )
    .await?;
    let payload = |post: bool| {
        json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": post,
        })
    };
    let first = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(payload(false))
        .await;
    first.assert_status(200);
    let conflict = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(payload(true))
        .await;
    conflict.assert_status(409);
    assert_eq!(journal_count(ws, user_id).await?, 1);
    let item_id = item_ids[0];
    let state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(state.as_deref(), Some("journal_draft_committed"));

    db::query!(
        "UPDATE financial_accounts
         SET account_id = {category_id}, updated_at = now()
         WHERE workspace_id = {ws} AND id = {financial_account_id}"
    )
    .update()
    .await?;
    let relinked_conflict = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(payload(false))
        .await;
    relinked_conflict.assert_status(409);
    assert_eq!(journal_count(ws, user_id).await?, 1);
    Ok(())
}

#[laravel::test]
async fn explicit_post_commit_creates_posted_journal_linkage(app: Application) -> laravel::Result<()> {
    let slug = "bridge-direct-post";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, _) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount\n2026-11-17,Immediately posted deposit,70.00\n",
    )
    .await?;
    let response = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": true,
        }))
        .await;
    response.assert_status(200);
    assert_eq!(
        response.json()["commit"]["results"][0]["journal_status"],
        json!("posted")
    );
    let item_id = item_ids[0];
    let state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(state.as_deref(), Some("journal_post_committed"));

    let journal_id = response.json()["commit"]["results"][0]["journal_id"]
        .as_str()
        .expect("journal id")
        .parse::<Uuid>()
        .unwrap();
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        JournalService::void_journal(ws, user_id, journal_id).await?;
        Ok(())
    })
    .await?;
    let replay = app
        .post(format!("/w/{slug}/ingestion/bank-import-commits"))
        .acting_as(&user)
        .json(json!({
            "envelope_id": envelope_id,
            "item_ids": item_ids,
            "default_category_id": category_id,
            "post": true,
        }))
        .await;
    replay.assert_status(200);
    assert_eq!(
        replay.json()["commit"]["results"][0]["outcome"],
        json!("already_imported")
    );
    assert_eq!(replay.json()["commit"]["results"][0]["journal_status"], json!("void"));
    Ok(())
}

#[laravel::test]
async fn concurrent_staged_and_legacy_imports_resolve_to_one_exact_journal(app: Application) -> laravel::Result<()> {
    let slug = "bridge-legacy-concurrent";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-18,Concurrent interop deposit,80.00,BPI-REF-000133\n",
    )
    .await?;

    let legacy_payload = json!({
        "bank_account_id": bank_account_id,
        "default_category_id": category_id,
        "date_format": "YYYY-MM-DD",
        "positive_is_inflow": true,
        "post": false,
        "rows": [{
            "row": 0,
            "date": "2026-11-18",
            "amount": "80.00",
            "description": "Concurrent interop deposit",
            "category_id": category_id,
            "reference": "BPI-REF-000133"
        }]
    });
    let bridge_payload = json!({
        "envelope_id": envelope_id,
        "item_ids": item_ids,
        "default_category_id": category_id,
        "post": false,
    });
    let legacy = async {
        app.post(format!("/w/{slug}/transactions/import/bank/commit"))
            .acting_as(&user)
            .json(legacy_payload)
            .await
    };
    let bridge = async {
        app.post(format!("/w/{slug}/ingestion/bank-import-commits"))
            .acting_as(&user)
            .json(bridge_payload)
            .await
    };
    let (legacy_response, bridge_response) = tokio::join!(legacy, bridge);
    legacy_response.assert_status(200);
    bridge_response.assert_status(200);
    assert_eq!(journal_count(ws, user_id).await?, 1);
    let legacy_outcome = legacy_response.json()["results"][0]["outcome"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let bridge_outcome = bridge_response.json()["commit"]["results"][0]["outcome"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        [legacy_outcome.as_str(), bridge_outcome.as_str()]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        ["already_imported", "created"]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
    );
    Ok(())
}

#[laravel::test]
async fn exact_replay_of_voided_legacy_journal_links_as_terminal_post_commit(app: Application) -> laravel::Result<()> {
    let slug = "bridge-void-replay";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    enable_staging(ws, user_id).await?;
    let (financial_account_id, bank_account_id) = financial_account(ws).await?;
    let category_id = account_number(ws, "40100").await?;
    let legacy_request = BankImportRequest {
        bank_account_id,
        default_category_id: category_id,
        date_format: "YYYY-MM-DD".into(),
        positive_is_inflow: true,
        post: true,
        rows: vec![BankImportRowInput {
            row: 0,
            date: "2026-11-19".into(),
            amount: "90.00".into(),
            description: "Voided legacy deposit".into(),
            party: None,
            category_id: Some(category_id),
            department: None,
            location: None,
            reference: Some("BPI-REF-000134".into()),
        }],
    };
    let legacy_journal_id = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let legacy =
            LedgerTransferService::commit_bank_import(ws, "PHP", user_id, WorkspaceRole::Owner, &legacy_request)
                .await?;
        let journal_id = legacy.results[0].journal_id.expect("legacy journal");
        JournalService::void_journal(ws, user_id, journal_id).await?;
        Ok(journal_id)
    })
    .await?;

    let (envelope_id, item_ids) = stage_ready_rows(
        ws,
        user_id,
        financial_account_id,
        "date,description,amount,reference\n2026-11-19,Voided legacy deposit,90.00,BPI-REF-000134\n",
    )
    .await?;
    let input = commit_input(ws, envelope_id, item_ids.clone(), category_id, false).await;
    let result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        StagedBankImportCommitService::commit(input, WorkspaceRole::Owner, actor(user_id)).await
    })
    .await?;
    assert_eq!(result.already_imported, 1);
    assert_eq!(result.results[0].journal_id, Some(legacy_journal_id));
    assert_eq!(result.results[0].journal_status.as_deref(), Some("void"));
    let item_id = item_ids[0];
    #[derive(db::FromRow)]
    struct VoidLinkRow {
        commit_state: String,
        committed_journal_status: Option<String>,
    }
    let link: VoidLinkRow = db::query!(
        "SELECT commit_state, committed_journal_status FROM ingestion_items
         WHERE workspace_id = {ws} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .expect("void linkage row");
    assert_eq!(link.commit_state, "journal_post_committed");
    assert_eq!(link.committed_journal_status.as_deref(), Some("void"));
    assert_eq!(journal_count(ws, user_id).await?, 1);
    Ok(())
}
