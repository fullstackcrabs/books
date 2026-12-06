use app::accounting::{CreateJournalInput, JournalLineInput, JournalService, PeriodCloseService, TransactionKind};
use app::models::{User, WorkspaceRole};
use app::tenancy::{with_admin_context, with_workspace_context};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use laravel::time::civil::Date;
use serde_json::{Value, json};

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn dt(s: &str) -> Date {
    s.parse::<Date>().expect("valid ISO date")
}

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("LedgerP2!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
    .expect("create user")
}

async fn add_member(workspace_id: Uuid, user_id: i64, role: WorkspaceRole) {
    let id = str::uuid();
    let role_str = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({id}, {workspace_id}, {user_id}, {role_str})"
        )
        .insert()
        .await
    })
    .await
    .expect("add member");
}

async fn create_workspace(app: &Application, owner: &User, name: &str, slug: &str) -> Uuid {
    let resp = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": name,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    resp.assert_status(201);
    resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

async fn find_account_id(ws_id: Uuid, user_id: i64, account_number: &str) -> Uuid {
    let acct_num = account_number.to_string();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let id: Uuid =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = {acct_num} LIMIT 1")
                .scalar::<Uuid>()
                .await?
                .expect("account exists");
        Ok(id)
    })
    .await
    .expect("find account")
}

#[laravel::test]
async fn test_ledger_phase2_batch_update_delete_and_period_lock(app: Application) {
    let owner = create_user("p2-owner@example.com", "Owner P2").await;
    let bookkeeper = create_user("p2-bk@example.com", "Bookkeeper P2").await;
    let viewer = create_user("p2-viewer@example.com", "Viewer P2").await;
    let ws_id = create_workspace(&app, &owner, "Ledger P2 Co", "ledger-p2-co").await;
    let owner_id = owner.id as i64;
    add_member(ws_id, bookkeeper.id as i64, WorkspaceRole::Bookkeeper).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    let cash_id = find_account_id(ws_id, owner_id, "10100").await;
    let exp_util_id = find_account_id(ws_id, owner_id, "60400").await;
    let exp_rent_id = find_account_id(ws_id, owner_id, "60300").await;

    let (party_id, dept_id, loc_id, draft_id, posted_id, closed_id) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let party_id = str::uuid();
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type, is_active)
                 VALUES ({party_id}, {ws_id}, 'Meralco Corp', 'vendor', TRUE)"
            )
            .insert()
            .await?;

            let dept_id = str::uuid();
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name, is_active)
                 VALUES ({dept_id}, {ws_id}, 'department', 'OPS', 'Operations', TRUE)"
            )
            .insert()
            .await?;

            let loc_id = str::uuid();
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name, is_active)
                 VALUES ({loc_id}, {ws_id}, 'location', 'BGC', 'BGC Office', TRUE)"
            )
            .insert()
            .await?;

            // Closed-period posted journal (Oct 2026)
            let closed = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-10-15"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Oct closed utility".into(),
                    reference: Some("OCT-1".into()),
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_util_id,
                            description: None,
                            debit: d("500.00"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0.00"),
                            credit: d("500.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;

            // Close period through 2026-10-31
            PeriodCloseService::close_period(ws_id, dt("2026-10-31"), owner_id).await?;

            // Open-period draft journal (Nov 2026)
            let draft = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-05"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Nov draft utility".into(),
                    reference: Some("NOV-D1".into()),
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_util_id,
                            description: None,
                            debit: d("300.00"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0.00"),
                            credit: d("300.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                false,
            )
            .await?;

            // Open-period posted journal (Nov 2026)
            let posted = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-10"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Nov posted utility".into(),
                    reference: Some("NOV-P1".into()),
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_util_id,
                            description: None,
                            debit: d("750.00"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0.00"),
                            credit: d("750.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;

            Ok((
                party_id,
                dept_id,
                loc_id,
                draft.header.id,
                posted.header.id,
                closed.header.id,
            ))
        })
        .await
        .expect("seed phase 2 fixtures");

    // 1. Viewer blocked (403) on batch update & delete
    let v_resp = app
        .patch("/w/ledger-p2-co/transactions/batch")
        .acting_as(&viewer)
        .json(json!({
            "ids": [draft_id],
            "updates": { "department_id": dept_id }
        }))
        .await;
    v_resp.assert_status(403);

    // 2. Bookkeeper cannot retag posted journals (dimension-only edit skipped)
    let bk_dim_resp = app
        .patch("/w/ledger-p2-co/transactions/batch")
        .acting_as(&bookkeeper)
        .json(json!({
            "ids": [posted_id],
            "updates": { "department_id": dept_id, "location_id": loc_id }
        }))
        .await;
    bk_dim_resp.assert_status(200);
    assert_eq!(bk_dim_resp.json()["updated_count"], 0);
    assert_eq!(bk_dim_resp.json()["skipped_ids"][0], posted_id.to_string());

    // 2b. Dimension-only batch edit on posted + closed:
    //    - posted uses update_posted_metadata (audit-logged & period-lock checked, NO reversal)
    //    - closed is skipped with period-lock error
    let dim_resp = app
        .patch("/w/ledger-p2-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({
            "ids": [posted_id, closed_id],
            "updates": { "department_id": dept_id, "location_id": loc_id }
        }))
        .await;
    dim_resp.assert_status(200);
    let dim_body: Value = dim_resp.json();
    assert_eq!(dim_body["updated_count"], 1);
    assert_eq!(dim_body["skipped_ids"].as_array().unwrap().len(), 1);
    assert_eq!(dim_body["skipped_ids"][0], closed_id.to_string());

    // Confirm posted_id still has reversed_by_journal_id IS NULL and has audit log 'journal.metadata_updated'
    let (reversed_by, audit_count): (Option<Uuid>, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let rev: Option<Uuid> =
                db::query!("SELECT reversed_by_journal_id FROM journal_headers WHERE id = {posted_id}")
                    .scalar()
                    .await?
                    .flatten();
            let logs: i64 = db::query!(
                "SELECT COUNT(*) FROM activity_logs
                 WHERE workspace_id = {ws_id} AND action = 'journal.metadata_updated' AND entity_id = {posted_id}"
            )
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
            Ok((rev, logs))
        })
        .await
        .expect("verify metadata audit");
    assert!(reversed_by.is_none());
    assert_eq!(audit_count, 1);

    // 3. Bookkeeper cannot amend posted journal party/account (skipped with error)
    let bk_resp = app
        .patch("/w/ledger-p2-co/transactions/batch")
        .acting_as(&bookkeeper)
        .json(json!({
            "ids": [posted_id],
            "updates": { "party_id": party_id, "account_id": exp_rent_id },
            "line_account_id": cash_id
        }))
        .await;
    bk_resp.assert_status(200);
    let bk_body: Value = bk_resp.json();
    assert_eq!(bk_body["updated_count"], 0);
    assert_eq!(bk_body["skipped_ids"][0], posted_id.to_string());

    // 4. Owner reclassifies posted journal + updates draft journal in one batch:
    //    - posted_id amended via reversal + replacement (preserving location_id)
    //    - draft_id updated in place
    let amend_resp = app
        .patch("/w/ledger-p2-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({
            "ids": [posted_id, draft_id],
            "updates": { "party_id": party_id, "account_id": exp_rent_id },
            "line_account_id": cash_id,
            "reason": "Reclassify to Rent Expense"
        }))
        .await;
    amend_resp.assert_status(200);
    let amend_body: Value = amend_resp.json();
    assert_eq!(amend_body["updated_count"], 2);
    assert!(amend_body["errors"].as_array().unwrap().is_empty());

    let (amended_rev, rev_loc_count): (Option<Uuid>, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let rev: Option<Uuid> =
                db::query!("SELECT reversed_by_journal_id FROM journal_headers WHERE id = {posted_id}")
                    .scalar()
                    .await?
                    .flatten();
            let rev_locs: i64 = if let Some(rid) = rev {
                db::query!(
                    "SELECT COUNT(*) FROM journal_lines
                     WHERE journal_header_id = {rid} AND location_dimension_id = {loc_id}"
                )
                .scalar::<i64>()
                .await?
                .unwrap_or(0)
            } else {
                0
            };
            Ok((rev, rev_locs))
        })
        .await
        .expect("check reversal");
    assert!(
        amended_rev.is_some(),
        "posted financial/party batch edit must amend via reversal"
    );
    assert!(
        rev_loc_count > 0,
        "amendment reversal lines must preserve location_dimension_id"
    );

    // 5. Batch delete deletes draft_id, rejects posted_id & closed_id without ever deleting posted entries
    let del_resp = app
        .delete("/w/ledger-p2-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({ "ids": [draft_id, posted_id, closed_id] }))
        .await;
    del_resp.assert_status(200);
    let del_body: Value = del_resp.json();
    assert_eq!(del_body["deleted_count"], 1);
    assert_eq!(del_body["skipped_ids"].as_array().unwrap().len(), 2);
}

#[laravel::test]
async fn test_ledger_phase2_duplicate_match_preview_and_idempotent_confirm(app: Application) {
    let owner = create_user("p2-match-owner@example.com", "Match Owner").await;
    let bookkeeper = create_user("p2-match-bk@example.com", "Match BK").await;
    let ws_id = create_workspace(&app, &owner, "Ledger Match Co", "ledger-match-co").await;
    let owner_id = owner.id as i64;
    add_member(ws_id, bookkeeper.id as i64, WorkspaceRole::Bookkeeper).await;

    let cash_id = find_account_id(ws_id, owner_id, "10100").await;
    let exp_id = find_account_id(ws_id, owner_id, "60400").await;

    let (canonical_id, duplicate_id) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let j1 = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-12"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Internet bill (original)".into(),
                    reference: Some("ISP-1".into()),
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_id,
                            description: None,
                            debit: d("2500.00"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0.00"),
                            credit: d("2500.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;

            let j2 = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-12"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Internet bill (duplicate import)".into(),
                    reference: Some("ISP-1-DUP".into()),
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_id,
                            description: None,
                            debit: d("2500.00"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0.00"),
                            credit: d("2500.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;

            Ok((j1.header.id, j2.header.id))
        })
        .await
        .expect("seed duplicate pair");

    // 1. Preview valid pair -> can_merge: true
    let prev = app
        .post("/w/ledger-match-co/transactions/match/preview")
        .acting_as(&owner)
        .json(json!({
            "canonical_transaction_id": canonical_id,
            "duplicate_transaction_id": duplicate_id
        }))
        .await;
    prev.assert_status(200);
    let prev_body: Value = prev.json();
    assert_eq!(prev_body["can_merge"], true);
    assert_eq!(prev_body["canonical"]["id"], canonical_id.to_string());
    assert_eq!(prev_body["duplicate"]["id"], duplicate_id.to_string());

    // 2. Bookkeeper cannot supersede a posted duplicate (403)
    let bk_deny = app
        .post("/w/ledger-match-co/transactions/match")
        .acting_as(&bookkeeper)
        .json(json!({
            "canonical_transaction_id": canonical_id,
            "duplicate_transaction_id": duplicate_id,
            "reason": "Duplicate bank import",
            "idempotency_key": "idem-match-1"
        }))
        .await;
    bk_deny.assert_status(403);

    // 3. Owner confirms duplicate match -> duplicate is voided (not deleted) & audit logged
    let confirm = app
        .post("/w/ledger-match-co/transactions/match")
        .acting_as(&owner)
        .json(json!({
            "canonical_transaction_id": canonical_id,
            "duplicate_transaction_id": duplicate_id,
            "reason": "Duplicate bank import",
            "idempotency_key": "idem-match-1"
        }))
        .await;
    confirm.assert_status(200);
    let confirm_body: Value = confirm.json();
    assert_eq!(confirm_body["merged"], true);
    assert_eq!(confirm_body["canonical_id"], canonical_id.to_string());
    assert_eq!(confirm_body["duplicate_id"], duplicate_id.to_string());

    // 4. Replay with same idempotency_key succeeds idempotently
    let replay = app
        .post("/w/ledger-match-co/transactions/match")
        .acting_as(&owner)
        .json(json!({
            "canonical_transaction_id": canonical_id,
            "duplicate_transaction_id": duplicate_id,
            "reason": "Duplicate bank import",
            "idempotency_key": "idem-match-1"
        }))
        .await;
    replay.assert_status(200);
    assert_eq!(replay.json()["merged"], true);

    // 4b. Reusing same idempotency_key for a different pair is rejected (422)
    let replay_mismatch = app
        .post("/w/ledger-match-co/transactions/match")
        .acting_as(&owner)
        .json(json!({
            "canonical_transaction_id": duplicate_id,
            "duplicate_transaction_id": canonical_id,
            "reason": "Wrong pair replay",
            "idempotency_key": "idem-match-1"
        }))
        .await;
    replay_mismatch.assert_status(422);

    // 5. Verify duplicate is status='void' (still present, not deleted)
    let dup_status: String = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let status: String = db::query!("SELECT status FROM journal_headers WHERE id = {duplicate_id}")
            .scalar::<String>()
            .await?
            .expect("duplicate still exists");
        Ok(status)
    })
    .await
    .expect("check dup status");
    assert_eq!(dup_status, "void");
}
