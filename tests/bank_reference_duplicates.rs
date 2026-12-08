use app::accounting::{
    AmendJournalInput, CreateJournalInput, JournalLineInput, JournalService, SugarLine, TransactionKind,
};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use laravel::time::civil::Date;
use serde_json::{Value, json};

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("BankRef!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
    .expect("create user")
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

async fn seed_dimensions_and_parties(ws_id: Uuid, user_id: i64) {
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        for (id, code, name, kind) in [
            (str::uuid(), "OPS", "Operations", "department"),
            (str::uuid(), "SALES", "Sales", "department"),
            (str::uuid(), "MKT", "Makati HQ", "location"),
            (str::uuid(), "BGC", "Taguig HQ", "location"),
        ] {
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, code, name, dimension_type)
                 VALUES ({id}, {ws_id}, {code}, {name}, {kind})"
            )
            .statement()
            .await?;
        }
        for (id, name, kind) in [
            (str::uuid(), "Alpha Vendor", "vendor"),
            (str::uuid(), "Beta Customer", "customer"),
        ] {
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type)
                 VALUES ({id}, {ws_id}, {name}, {kind})"
            )
            .statement()
            .await?;
        }
        Ok(())
    })
    .await
    .expect("seed import dimensions and parties")
}

#[allow(clippy::too_many_arguments)]
fn bank_row(
    row: usize,
    amount: &str,
    description: &str,
    reference: Option<&str>,
    category_id: Option<Uuid>,
    party: Option<&str>,
    department: Option<&str>,
    location: Option<&str>,
) -> Value {
    json!({
        "row": row,
        "date": "2026-12-01",
        "amount": amount,
        "description": description,
        "party": party,
        "category_id": category_id,
        "department": department,
        "location": location,
        "reference": reference,
    })
}

async fn commit_bank(
    app: &Application,
    owner: &User,
    slug: &str,
    bank_id: Uuid,
    default_category_id: Uuid,
    rows: Value,
    post: bool,
) -> Value {
    let response = app
        .post(format!("/w/{slug}/transactions/import/bank/commit"))
        .acting_as(owner)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": default_category_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "post": post,
            "rows": rows,
        }))
        .await;
    assert_eq!(response.status(), 200, "commit failed: {}", response.text());
    response.json()
}

async fn journal_count(ws_id: Uuid, user_id: i64) -> i64 {
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let count: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
        Ok(count)
    })
    .await
    .expect("count journals")
}

#[laravel::test]
async fn strong_reference_duplicate_repro_preserves_exact_replay_and_existing_journal(app: Application) {
    let owner = create_user("bank-ref-owner@example.com", "Bank Ref Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Ref Co", "bank-ref-main").await;
    seed_dimensions_and_parties(ws_id, owner_id).await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;
    let revenue_id = find_account_id(ws_id, owner_id, "40100").await;

    let original_rows = json!([bank_row(
        1,
        "1,000.00",
        "Original deposit",
        Some("UI-BANK-001"),
        Some(revenue_id),
        Some("Alpha Vendor"),
        Some("Operations"),
        Some("Makati HQ"),
    )]);
    let first = commit_bank(
        &app,
        &owner,
        "bank-ref-main",
        bank_id,
        expense_id,
        original_rows.clone(),
        true,
    )
    .await;
    assert_eq!(first["created"], 1);
    assert_eq!(first["results"][0]["outcome"], "created");
    assert_eq!(first["results"][0]["mutated"], true);
    assert_eq!(first["results"][0]["journal_status"], "posted");
    let original_entry = first["results"][0]["entry_number"].as_str().unwrap().to_string();
    let original_journal_id = first["results"][0]["journal_id"].as_str().unwrap().to_string();
    assert!(original_entry.starts_with("PI-"));

    let replay = commit_bank(&app, &owner, "bank-ref-main", bank_id, expense_id, original_rows, true).await;
    assert_eq!(replay["created"], 0);
    assert_eq!(replay["already_imported"], 1);
    assert_eq!(replay["duplicates"], 0);
    assert_eq!(replay["results"][0]["outcome"], "already_imported");
    assert_eq!(replay["results"][0]["mutated"], false);
    assert_eq!(replay["results"][0]["journal_reversed"], false);
    assert_eq!(replay["results"][0]["entry_number"], original_entry);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        1,
        "exact replay must not create a journal"
    );

    let dirty_rows = json!([bank_row(
        1,
        "1,000.00",
        "Edited deposit description",
        Some("UI-BANK-001"),
        Some(expense_id),
        Some("Beta Customer"),
        Some("Sales"),
        Some("Taguig HQ"),
    )]);
    let dirty = commit_bank(&app, &owner, "bank-ref-main", bank_id, expense_id, dirty_rows, true).await;
    assert_eq!(dirty["created"], 0);
    assert_eq!(dirty["duplicates"], 1);
    assert_eq!(dirty["results"][0]["outcome"], "duplicate");
    assert_eq!(dirty["results"][0]["entry_number"], original_entry);
    assert_eq!(dirty["results"][0]["journal_id"], original_journal_id);
    assert_eq!(dirty["results"][0]["duplicate"]["code"], "strong_reference_duplicate");
    assert_eq!(
        dirty["results"][0]["duplicate"]["existing_entry_number"],
        original_entry
    );
    assert_eq!(dirty["results"][0]["journal_status"], "posted");
    assert_eq!(dirty["results"][0]["mutated"], false);
    assert_eq!(dirty["results"][0]["warnings"], json!([]));
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        1,
        "dirty edit repro must not create PI-000002"
    );

    let variant_rows = json!([bank_row(
        1,
        "1000.00",
        "Separator and case variant",
        Some(" ui bank/001 "),
        Some(expense_id),
        None,
        None,
        None,
    )]);
    let variant = commit_bank(&app, &owner, "bank-ref-main", bank_id, expense_id, variant_rows, true).await;
    assert_eq!(variant["results"][0]["outcome"], "duplicate");
    assert_eq!(variant["results"][0]["entry_number"], original_entry);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        1,
        "normalized variants must dedupe"
    );

    let (status, category_line_count): (String, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let jid: Uuid = original_journal_id.parse().unwrap();
            let status: String =
                db::query!("SELECT status FROM journal_headers WHERE workspace_id = {ws_id} AND id = {jid}")
                    .scalar()
                    .await?
                    .expect("journal status");
            let count: i64 = db::query!(
                "SELECT COUNT(*) FROM journal_lines
                 WHERE workspace_id = {ws_id} AND journal_header_id = {jid} AND account_id = {expense_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok((status, count))
        })
        .await
        .expect("inspect original journal");
    assert_eq!(status, "posted");
    assert_eq!(
        category_line_count, 0,
        "duplicate must never rewrite category/party/dimensions"
    );
}

#[laravel::test]
async fn same_strong_reference_with_mismatched_economics_conflicts_without_creating(app: Application) {
    let owner = create_user("bank-conflict-owner@example.com", "Conflict Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Conflict Co", "bank-ref-conflict").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let cash_id = find_account_id(ws_id, owner_id, "10100").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;

    let base_rows = json!([
        bank_row(1, "1000.00", "amount base", Some("AMTREF001"), None, None, None, None),
        bank_row(2, "1000.00", "date base", Some("DATEREF001"), None, None, None, None),
        bank_row(
            3,
            "1000.00",
            "direction base",
            Some("DIRREF001"),
            None,
            None,
            None,
            None
        ),
        bank_row(4, "1000.00", "account base", Some("ACCTREF001"), None, None, None, None),
    ]);
    let base = commit_bank(&app, &owner, "bank-ref-conflict", bank_id, expense_id, base_rows, true).await;
    assert_eq!(base["created"], 4, "distinct strong references may share amount/date");

    let mut amount_row = bank_row(
        1,
        "1001.00",
        "amount mismatch",
        Some("AMTREF001"),
        None,
        None,
        None,
        None,
    );
    let mut date_row = bank_row(
        2,
        "1000.00",
        "date mismatch",
        Some("DATEREF001"),
        None,
        None,
        None,
        None,
    );
    date_row["date"] = json!("2026-12-02");
    let direction_row = bank_row(
        3,
        "-1000.00",
        "direction mismatch",
        Some("DIRREF001"),
        None,
        None,
        None,
        None,
    );
    amount_row["date"] = json!("2026-12-01");
    let mismatches = commit_bank(
        &app,
        &owner,
        "bank-ref-conflict",
        bank_id,
        expense_id,
        json!([amount_row, date_row, direction_row]),
        true,
    )
    .await;
    assert_eq!(mismatches["created"], 0);
    assert_eq!(mismatches["conflicts"], 3);
    for (index, field) in ["amount", "date", "direction"].iter().enumerate() {
        assert_eq!(mismatches["results"][index]["success"], false);
        assert_eq!(mismatches["results"][index]["outcome"], "conflict");
        assert_eq!(
            mismatches["results"][index]["conflict"]["code"],
            "strong_reference_conflict"
        );
        assert_eq!(
            mismatches["results"][index]["conflict"]["mismatched_fields"],
            json!([field])
        );
        assert_eq!(
            mismatches["results"][index]["journal_id"],
            mismatches["results"][index]["conflict"]["existing_journal_id"]
        );
        assert_eq!(mismatches["results"][index]["journal_status"], "posted");
        assert_eq!(mismatches["results"][index]["mutated"], false);
    }

    let account_mismatch = commit_bank(
        &app,
        &owner,
        "bank-ref-conflict",
        cash_id,
        expense_id,
        json!([bank_row(
            1,
            "1000.00",
            "account mismatch",
            Some("ACCTREF001"),
            None,
            None,
            None,
            None
        )]),
        true,
    )
    .await;
    assert_eq!(account_mismatch["conflicts"], 1);
    assert_eq!(
        account_mismatch["results"][0]["conflict"]["mismatched_fields"],
        json!(["account"])
    );
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        4,
        "conflicts must not create unflagged rows"
    );
}

#[laravel::test]
async fn weak_or_missing_references_repeat_and_cross_workspace_refs_do_not_dedupe(app: Application) {
    let owner = create_user("bank-weak-owner@example.com", "Weak Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Weak Ref Co", "bank-ref-weak").await;
    let other_ws_id = create_workspace(&app, &owner, "Other Ref Co", "bank-ref-other").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let other_bank_id = find_account_id(other_ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;
    let other_expense_id = find_account_id(other_ws_id, owner_id, "60100").await;

    let mut rows = Vec::new();
    for (row_number, reference) in (1usize..).zip(
        [
            None,
            None,
            Some("payment"),
            Some("payment"),
            Some("chk1234"),
            Some("chk1234"),
            Some("123456"),
            Some("123456"),
        ]
        .into_iter(),
    ) {
        rows.push(bank_row(
            row_number,
            "250.00",
            "legitimate repeated same-day row",
            reference,
            None,
            None,
            None,
            None,
        ));
    }
    let weak = commit_bank(&app, &owner, "bank-ref-weak", bank_id, expense_id, json!(rows), true).await;
    assert_eq!(weak["created"], 8);
    assert_eq!(weak["duplicates"], 0);
    assert_eq!(weak["conflicts"], 0);

    let strong_row = json!([bank_row(
        1,
        "700.00",
        "cross workspace ref",
        Some("XWORKSP001"),
        None,
        None,
        None,
        None
    )]);
    let first = commit_bank(
        &app,
        &owner,
        "bank-ref-weak",
        bank_id,
        expense_id,
        strong_row.clone(),
        true,
    )
    .await;
    let second = commit_bank(
        &app,
        &owner,
        "bank-ref-other",
        other_bank_id,
        other_expense_id,
        strong_row,
        true,
    )
    .await;
    assert_eq!(first["results"][0]["outcome"], "created");
    assert_eq!(second["results"][0]["outcome"], "created");
    assert_eq!(
        journal_count(other_ws_id, owner_id).await,
        1,
        "cross-workspace reference must remain isolated"
    );
}

#[laravel::test]
async fn draft_and_reconciled_existing_journals_are_never_mutated(app: Application) {
    let owner = create_user("bank-safe-owner@example.com", "Safety Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Safety Co", "bank-ref-safety").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;

    let draft_rows = json!([bank_row(
        1,
        "300.00",
        "draft original",
        Some("DRAFTREF1"),
        None,
        None,
        None,
        None
    )]);
    let draft_first = commit_bank(
        &app,
        &owner,
        "bank-ref-safety",
        bank_id,
        expense_id,
        draft_rows.clone(),
        false,
    )
    .await;
    let draft_entry = draft_first["results"][0]["entry_number"].as_str().unwrap().to_string();
    let exact_draft_post_replay =
        commit_bank(&app, &owner, "bank-ref-safety", bank_id, expense_id, draft_rows, true).await;
    assert_eq!(exact_draft_post_replay["results"][0]["outcome"], "already_imported");
    assert_eq!(exact_draft_post_replay["results"][0]["journal_status"], "draft");
    assert_eq!(exact_draft_post_replay["results"][0]["mutated"], false);

    let draft_dirty = commit_bank(
        &app,
        &owner,
        "bank-ref-safety",
        bank_id,
        expense_id,
        json!([bank_row(
            1,
            "300.00",
            "draft dirty edit",
            Some("draft ref 1"),
            None,
            None,
            None,
            None
        )]),
        true,
    )
    .await;
    assert_eq!(draft_dirty["results"][0]["outcome"], "duplicate");
    assert_eq!(draft_dirty["results"][0]["entry_number"], draft_entry);

    let posted_rows = json!([bank_row(
        1,
        "500.00",
        "reconciled original",
        Some("RECONREF001"),
        None,
        None,
        None,
        None
    )]);
    let posted = commit_bank(&app, &owner, "bank-ref-safety", bank_id, expense_id, posted_rows, true).await;
    let posted_journal_id: Uuid = posted["results"][0]["journal_id"].as_str().unwrap().parse().unwrap();

    let (draft_status, match_count): (String, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let draft_status: String = db::query!(
                "SELECT status FROM journal_headers WHERE workspace_id = {ws_id} AND entry_number = {draft_entry}"
            )
            .scalar()
            .await?
            .expect("draft status");

            let fa_id = str::uuid();
            let rec_id = str::uuid();
            let stmt_id = str::uuid();
            let match_id = str::uuid();
            db::query!(
                "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind)
                 VALUES ({fa_id}, {ws_id}, {bank_id}, 'Operating Bank', 'bank')"
            )
            .statement()
            .await?;
            db::query!(
                "INSERT INTO reconciliations (id, workspace_id, financial_account_id, statement_start_date, statement_end_date, statement_ending_balance)
                 VALUES ({rec_id}, {ws_id}, {fa_id}, DATE '2026-12-01', DATE '2026-12-31', 500)"
            )
            .statement()
            .await?;
            db::query!(
                "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, reference, amount)
                 VALUES ({stmt_id}, {ws_id}, {rec_id}, DATE '2026-12-01', 'statement credit', 'RECONREF001', 500)"
            )
            .statement()
            .await?;
            let line_id: Uuid = db::query!(
                "SELECT id FROM journal_lines
                 WHERE workspace_id = {ws_id} AND journal_header_id = {posted_journal_id} AND account_id = {bank_id}"
            )
            .scalar()
            .await?
            .expect("bank journal line");
            db::query!(
                "INSERT INTO reconciliation_matches (id, workspace_id, reconciliation_id, statement_line_id, journal_line_id, matched_amount, matched_by)
                 VALUES ({match_id}, {ws_id}, {rec_id}, {stmt_id}, {line_id}, 500, {owner_id})"
            )
            .statement()
            .await?;
            Ok((draft_status, 0i64))
        })
        .await
        .expect("seed reconciliation and inspect draft");
    assert_eq!(
        draft_status, "draft",
        "semantic duplicate must not post or mutate an existing draft"
    );
    assert_eq!(match_count, 0);

    let duplicate = commit_bank(
        &app,
        &owner,
        "bank-ref-safety",
        bank_id,
        expense_id,
        json!([bank_row(
            1,
            "500.00",
            "reconciled dirty edit",
            Some("recon ref 001"),
            None,
            None,
            None,
            None
        )]),
        true,
    )
    .await;
    assert_eq!(duplicate["results"][0]["outcome"], "duplicate");

    let (journal_total, preserved_matches): (i64, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let journal_total: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
            let preserved_matches: i64 = db::query!(
                "SELECT COUNT(*) FROM reconciliation_matches rm
                 JOIN journal_lines jl ON jl.id = rm.journal_line_id
                 WHERE rm.workspace_id = {ws_id} AND jl.journal_header_id = {posted_journal_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok((journal_total, preserved_matches))
        })
        .await
        .expect("verify reconciled journal preservation");
    assert_eq!(journal_total, 2);
    assert_eq!(
        preserved_matches, 1,
        "duplicate detection must never re-point reconciled lines"
    );
}

#[laravel::test]
async fn manual_bank_journal_with_same_strong_reference_is_a_business_duplicate(app: Application) {
    let owner = create_user("bank-manual-owner@example.com", "Manual Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Manual Ref Co", "bank-ref-manual").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let revenue_id = find_account_id(ws_id, owner_id, "40100").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let zero = Decimal::from(0);
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: "2026-12-01".parse::<Date>().unwrap(),
                transaction_type: TransactionKind::Journal,
                description: "manual bank receipt".to_string(),
                reference: Some("MANUALREF001".to_string()),
                party_id: None,
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: bank_id,
                        debit: "800.00".parse().unwrap(),
                        credit: zero.clone(),
                        description: None,
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: revenue_id,
                        debit: zero,
                        credit: "800.00".parse().unwrap(),
                        description: None,
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;
        Ok(())
    })
    .await
    .expect("create manual bank journal");

    let imported = commit_bank(
        &app,
        &owner,
        "bank-ref-manual",
        bank_id,
        expense_id,
        json!([bank_row(
            1,
            "800.00",
            "bank import of manual receipt",
            Some("manual ref 001"),
            None,
            None,
            None,
            None
        )]),
        true,
    )
    .await;
    assert_eq!(imported["results"][0]["outcome"], "duplicate");
    assert_eq!(imported["results"][0]["mutated"], false);
    assert_eq!(journal_count(ws_id, owner_id).await, 1);
}

#[laravel::test]
async fn concurrent_strong_reference_imports_create_at_most_one_journal(app: Application) {
    let owner = create_user("bank-race-owner@example.com", "Race Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Race Co", "bank-ref-race").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;

    let make_request = |description: &'static str| {
        app.post("/w/bank-ref-race/transactions/import/bank/commit")
            .acting_as(&owner)
            .json(json!({
                "bank_account_id": bank_id,
                "default_category_id": expense_id,
                "date_format": "YYYY-MM-DD",
                "positive_is_inflow": true,
                "post": true,
                "rows": [bank_row(1, "900.00", description, Some("RACEREF001"), None, None, None, None)],
            }))
    };
    let (first, second) = tokio::join!(make_request("race one"), make_request("race two"));
    assert_eq!(first.status(), 200, "first: {}", first.text());
    assert_eq!(second.status(), 200, "second: {}", second.text());
    let first_body: Value = first.json();
    let second_body: Value = second.json();
    let outcomes = [
        first_body["results"][0]["outcome"].as_str().unwrap(),
        second_body["results"][0]["outcome"].as_str().unwrap(),
    ];
    assert!(outcomes.contains(&"created"), "outcomes: {outcomes:?}");
    assert!(outcomes.contains(&"duplicate"), "outcomes: {outcomes:?}");
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        1,
        "concurrent imports must serialize to one journal"
    );
}

#[laravel::test]
async fn reversed_original_and_reversal_entry_do_not_suppress_real_bank_transaction(app: Application) {
    let owner = create_user("bank-reversal-owner@example.com", "Reversal Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Reversal Co", "bank-ref-reversal").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;
    let revenue_id = find_account_id(ws_id, owner_id, "40100").await;

    let original_rows = json!([bank_row(
        1,
        "1,000.00",
        "Original reversed deposit",
        Some("REVREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let first = commit_bank(
        &app,
        &owner,
        "bank-ref-reversal",
        bank_id,
        expense_id,
        original_rows.clone(),
        true,
    )
    .await;
    assert_eq!(first["results"][0]["outcome"], "created");
    let original_journal_id: Uuid = first["results"][0]["journal_id"].as_str().unwrap().parse().unwrap();

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            original_journal_id,
            AmendJournalInput {
                amendment_date: Date::new(2026, 12, 1).expect("valid date"),
                reason: "Imported in error".to_string(),
                replacement: None,
            },
        )
        .await
    })
    .await
    .expect("reverse original");
    assert_eq!(journal_count(ws_id, owner_id).await, 2);

    let replay = commit_bank(
        &app,
        &owner,
        "bank-ref-reversal",
        bank_id,
        expense_id,
        original_rows,
        true,
    )
    .await;
    assert_eq!(replay["results"][0]["outcome"], "already_imported");
    assert_eq!(replay["results"][0]["journal_reversed"], true);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        2,
        "exact replay may return the reversed original without mutating it"
    );

    let dirty_rows = json!([bank_row(
        1,
        "1,000.00",
        "Corrected deposit narrative",
        Some("REVREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let dirty = commit_bank(&app, &owner, "bank-ref-reversal", bank_id, expense_id, dirty_rows, true).await;
    assert_eq!(dirty["results"][0]["outcome"], "created");
    assert_eq!(dirty["results"][0]["mutated"], true);
    assert_eq!(dirty["results"][0]["journal_reversed"], false);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        3,
        "neither reversed original nor its reversal entry may suppress the real transaction"
    );
}

#[laravel::test]
async fn active_replacement_is_semantic_duplicate_but_reversal_entry_is_not(app: Application) {
    let owner = create_user("bank-replacement-owner@example.com", "Replacement Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Replacement Co", "bank-ref-replacement").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;
    let revenue_id = find_account_id(ws_id, owner_id, "40100").await;

    let original_rows = json!([bank_row(
        1,
        "1,000.00",
        "Original deposit before amendment",
        Some("REPLREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let first = commit_bank(
        &app,
        &owner,
        "bank-ref-replacement",
        bank_id,
        expense_id,
        original_rows,
        true,
    )
    .await;
    assert_eq!(first["results"][0]["outcome"], "created");
    let original_journal_id: Uuid = first["results"][0]["journal_id"].as_str().unwrap().parse().unwrap();

    let replacement_journal_id =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let replacement_lines = JournalService::build_pay_in_lines(
                bank_id,
                vec![SugarLine {
                    account_id: revenue_id,
                    amount: Decimal::from(1000_i64),
                    description: Some("Corrected deposit".to_string()),
                    tax_code_id: None,
                    dimension_id: None,
                }],
                None,
            )?;
            let amended = JournalService::amend_journal(
                ws_id,
                "PHP",
                owner_id,
                original_journal_id,
                AmendJournalInput {
                    amendment_date: Date::new(2026, 12, 1).expect("valid date"),
                    reason: "Correct narration".to_string(),
                    replacement: Some(CreateJournalInput {
                        entry_date: Date::new(2026, 12, 1).expect("valid date"),
                        transaction_type: TransactionKind::PayIn,
                        description: "Corrected deposit".to_string(),
                        reference: Some("REPLREF001".to_string()),
                        currency_code: "PHP".to_string(),
                        exchange_rate: None,
                        party_id: None,
                        idempotency_key: None,
                        lines: replacement_lines,
                    }),
                },
            )
            .await?;
            Ok(amended.replacement.expect("replacement").header.id)
        })
        .await
        .expect("amend with replacement");
    assert_eq!(journal_count(ws_id, owner_id).await, 3);

    let dirty_rows = json!([bank_row(
        1,
        "1,000.00",
        "Edited deposit description after correction",
        Some("REPLREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let dirty = commit_bank(
        &app,
        &owner,
        "bank-ref-replacement",
        bank_id,
        expense_id,
        dirty_rows,
        true,
    )
    .await;
    assert_eq!(dirty["results"][0]["outcome"], "duplicate");
    assert_eq!(dirty["results"][0]["journal_id"], replacement_journal_id.to_string());
    assert_eq!(dirty["results"][0]["journal_reversed"], false);
    assert_eq!(
        dirty["results"][0]["duplicate"]["existing_journal_id"],
        replacement_journal_id.to_string()
    );
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        3,
        "active replacement may represent the transaction; reversal entry must not conflict or duplicate it"
    );
}

#[laravel::test]
async fn voided_exact_replay_is_explicit_and_semantic_reimport_can_create_fresh(app: Application) {
    let owner = create_user("bank-void-owner@example.com", "Void Owner").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Bank Void Co", "bank-ref-void").await;
    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let expense_id = find_account_id(ws_id, owner_id, "60100").await;
    let revenue_id = find_account_id(ws_id, owner_id, "40100").await;

    let original_rows = json!([bank_row(
        1,
        "1,000.00",
        "Original voided deposit",
        Some("VOIDREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let first = commit_bank(
        &app,
        &owner,
        "bank-ref-void",
        bank_id,
        expense_id,
        original_rows.clone(),
        true,
    )
    .await;
    assert_eq!(first["results"][0]["outcome"], "created");
    let original_journal_id: Uuid = first["results"][0]["journal_id"].as_str().unwrap().parse().unwrap();

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        JournalService::void_journal(ws_id, owner_id, original_journal_id).await
    })
    .await
    .expect("void original");
    assert_eq!(journal_count(ws_id, owner_id).await, 1);

    let replay = commit_bank(&app, &owner, "bank-ref-void", bank_id, expense_id, original_rows, true).await;
    assert_eq!(replay["results"][0]["outcome"], "already_imported");
    assert_eq!(replay["results"][0]["journal_status"], "void");
    assert_eq!(replay["results"][0]["journal_reversed"], false);
    assert_eq!(replay["results"][0]["mutated"], false);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        1,
        "durable exact replay returns the voided journal without mutating or recreating it"
    );

    let dirty_rows = json!([bank_row(
        1,
        "1,000.00",
        "Corrected deposit after void",
        Some("VOIDREF001"),
        Some(revenue_id),
        None,
        None,
        None,
    )]);
    let dirty = commit_bank(&app, &owner, "bank-ref-void", bank_id, expense_id, dirty_rows, true).await;
    assert_eq!(dirty["results"][0]["outcome"], "created");
    assert_eq!(dirty["results"][0]["mutated"], true);
    assert_eq!(
        journal_count(ws_id, owner_id).await,
        2,
        "voided journals are not active semantic representations"
    );
}
