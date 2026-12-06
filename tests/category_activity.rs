use app::accounting::{
    AccountCommentService, AccountService, AmendJournalInput, CategoryActivityService, CreateAccountInput,
    CreateJournalInput, JournalLineInput, JournalService, TimeGranularity, TransactionKind, resolve_granularity,
    signed_normal_amount,
};
use app::models::{User, WorkspaceRole};
use app::seeders::seed_demo_workspaces;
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
    let pw = Password::from("CategoryTest!2026");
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

#[laravel::test]
async fn test_granularity_thresholds_and_signed_normal_balance() {
    assert_eq!(
        resolve_granularity(dt("2026-11-01"), dt("2026-11-15")),
        TimeGranularity::Day
    );
    assert_eq!(
        resolve_granularity(dt("2026-11-01"), dt("2026-11-16")),
        TimeGranularity::Week
    );
    assert_eq!(
        resolve_granularity(dt("2026-01-01"), dt("2026-04-01")),
        TimeGranularity::Week
    );
    assert_eq!(
        resolve_granularity(dt("2026-01-01"), dt("2026-04-02")),
        TimeGranularity::Month
    );
    assert_eq!(
        resolve_granularity(dt("2025-01-01"), dt("2026-12-31")),
        TimeGranularity::Month
    );
    assert_eq!(
        resolve_granularity(dt("2024-01-01"), dt("2026-12-31")),
        TimeGranularity::Quarter
    );

    assert_eq!(signed_normal_amount("expense", d("100.00"), d("20.00")), d("80.00"));
    assert_eq!(signed_normal_amount("asset", d("500.00"), d("100.00")), d("400.00"));
    assert_eq!(signed_normal_amount("revenue", d("50.00"), d("250.00")), d("200.00"));
    assert_eq!(signed_normal_amount("liability", d("10.00"), d("90.00")), d("80.00"));
    assert_eq!(signed_normal_amount("equity", d("0"), d("1000.00")), d("1000.00"));
}

#[laravel::test]
async fn test_category_activity_rollup_amended_draft_zero_net_and_cross_year(app: Application) {
    let owner = create_user("cat-owner@example.com", "Maria Santos").await;
    let owner_id = owner.id as i64;
    let ws_id = create_workspace(&app, &owner, "Category Rollup Co", "cat-rollup-co").await;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, |_| async move {
        let accounts = AccountService::list(ws_id).await?;
        let cash_id = accounts
            .iter()
            .find(|a| a.account_number == "10200")
            .expect("bank account")
            .id;
        let parent_exp = accounts
            .iter()
            .find(|a| a.account_number == "60400")
            .expect("utilities parent")
            .id;

        let child_power = AccountService::create(
            ws_id,
            "PHP",
            CreateAccountInput {
                parent_id: Some(parent_exp),
                account_number: "60410".to_string(),
                name: "Power".to_string(),
                account_type: "expense".to_string(),
                subtype: Some("utilities".to_string()),
                currency_code: Some("PHP".to_string()),
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            },
        )
        .await?;

        let child_fiber = AccountService::create(
            ws_id,
            "PHP",
            CreateAccountInput {
                parent_id: Some(parent_exp),
                account_number: "60420".to_string(),
                name: "Fiber".to_string(),
                account_type: "expense".to_string(),
                subtype: Some("utilities".to_string()),
                currency_code: Some("PHP".to_string()),
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            },
        )
        .await?;

        let dept_id = str::uuid();
        db::query!(
            "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
             VALUES ({dept_id}, {ws_id}, 'department', 'OPS', 'Operations')"
        )
        .insert()
        .await?;

        // 1. Cross-year 2025 posted entry on child_power
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dt("2025-12-15"),
                transaction_type: TransactionKind::PayOut,
                description: "Dec 2025 Power".to_string(),
                reference: Some("PWR-2025-12".to_string()),
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: child_power.id,
                        description: None,
                        debit: d("1000.00"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                    JournalLineInput {
                        account_id: cash_id,
                        description: None,
                        debit: d("0"),
                        credit: d("1000.00"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                ],
            },
            true,
        )
        .await?;

        // 2. 2026 posted entry on child_fiber, then amended -> original & reversal must be hidden, replacement shown
        let orig = JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dt("2026-03-10"),
                transaction_type: TransactionKind::Journal,
                description: "Mar 2026 Fiber Original".to_string(),
                reference: Some("FBR-ORIG".to_string()),
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: child_fiber.id,
                        description: None,
                        debit: d("500.00"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                    JournalLineInput {
                        account_id: cash_id,
                        description: None,
                        debit: d("0"),
                        credit: d("500.00"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                ],
            },
            true,
        )
        .await?;

        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            orig.header.id,
            AmendJournalInput {
                amendment_date: dt("2026-03-10"),
                reason: "Updated invoice".to_string(),
                replacement: Some(CreateJournalInput {
                    entry_date: dt("2026-03-10"),
                    transaction_type: TransactionKind::Journal,
                    description: "Mar 2026 Fiber Revised".to_string(),
                    reference: Some("FBR-REV".to_string()),
                    currency_code: "PHP".to_string(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: child_fiber.id,
                            description: None,
                            debit: d("750.00"),
                            credit: d("0"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: Some(dept_id),
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("0"),
                            credit: d("750.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: Some(dept_id),
                        },
                    ],
                }),
            },
        )
        .await?;

        // 3. Draft entry -> must be excluded
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dt("2026-03-12"),
                transaction_type: TransactionKind::Journal,
                description: "Draft Power".to_string(),
                reference: None,
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: child_power.id,
                        description: None,
                        debit: d("999.00"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: cash_id,
                        description: None,
                        debit: d("0"),
                        credit: d("999.00"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            false,
        )
        .await?;

        // 4. Zero-net entry on child_power -> must be suppressed
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dt("2026-03-15"),
                transaction_type: TransactionKind::Journal,
                description: "Zero Net Reclass".to_string(),
                reference: None,
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: child_power.id,
                        description: None,
                        debit: d("300.00"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: child_power.id,
                        description: None,
                        debit: d("0"),
                        credit: d("300.00"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;

        // Cross-year summary on parent_exp (include_children=true)
        let summary =
            CategoryActivityService::summary(ws_id, parent_exp, dt("2025-12-01"), dt("2026-03-31"), true).await?;
        assert_eq!(summary.granularity, TimeGranularity::Month);
        assert_eq!(summary.buckets.len(), 4);
        assert_eq!(d(&summary.total_amount), d("1750.00"));
        assert_eq!(d(&summary.buckets[0].value), d("1000.00"));
        assert_eq!(d(&summary.buckets[3].value), d("750.00"));

        // Transactions on parent_exp (include_children=true)
        let txs =
            CategoryActivityService::transactions(ws_id, parent_exp, dt("2025-12-01"), dt("2026-03-31"), true).await?;
        assert_eq!(txs.len(), 2, "expected only 2 effective non-zero posted entries");
        assert_eq!(txs[0].description, "Mar 2026 Fiber Revised");
        assert_eq!(txs[0].department_name.as_deref(), Some("Operations"));
        assert_eq!(txs[0].source, "Journal");
        assert_eq!(txs[0].creator_name.as_deref(), Some("Maria Santos"));
        assert_eq!(txs[0].creator_initials.as_deref(), Some("MS"));
        assert_eq!(d(&txs[0].total_amount), d("750.00"));

        assert_eq!(txs[1].description, "Dec 2025 Power");
        assert_eq!(txs[1].source, "Pay out");
        assert_eq!(d(&txs[1].total_amount), d("1000.00"));

        // Child own-activity excludes sibling
        let child_txs =
            CategoryActivityService::transactions(ws_id, child_power.id, dt("2025-12-01"), dt("2026-03-31"), false)
                .await?;
        assert_eq!(child_txs.len(), 1);
        assert_eq!(child_txs[0].description, "Dec 2025 Power");

        // Child stats & monthly time series
        let stats = CategoryActivityService::child_stats(ws_id, parent_exp, dt("2025-12-01"), dt("2026-03-31")).await?;
        assert_eq!(stats[&child_power.id.to_string()].count, 1);
        assert_eq!(d(&stats[&child_power.id.to_string()].balance), d("1000.00"));
        assert_eq!(stats[&child_fiber.id.to_string()].count, 1);
        assert_eq!(d(&stats[&child_fiber.id.to_string()].balance), d("750.00"));

        let series =
            CategoryActivityService::child_time_series(ws_id, parent_exp, dt("2025-12-01"), dt("2026-03-31")).await?;
        assert_eq!(series[&child_power.id.to_string()].len(), 1);
        assert_eq!(series[&child_power.id.to_string()][0].year, 2025);
        assert_eq!(series[&child_power.id.to_string()][0].month, 12);
        assert_eq!(series[&child_fiber.id.to_string()][0].year, 2026);
        assert_eq!(series[&child_fiber.id.to_string()][0].month, 3);

        Ok(())
    })
    .await
    .expect("category activity rollup test");
}

#[laravel::test]
async fn test_category_detail_http_404_and_comments_rbac_and_force_rls(app: Application) {
    let owner = create_user("cat-rbac-owner@example.com", "Owner One").await;
    let accountant = create_user("cat-rbac-acct@example.com", "Accountant Two").await;
    let viewer = create_user("cat-rbac-viewer@example.com", "Viewer Three").await;
    let outsider = create_user("cat-rbac-other@example.com", "Other Owner").await;

    let slug_a = "cat-alpha-co";
    let slug_b = "cat-beta-co";
    let ws_a = create_workspace(&app, &owner, "Workspace Alpha", slug_a).await;
    let ws_b = create_workspace(&app, &outsider, "Workspace Beta", slug_b).await;

    add_member(ws_a, accountant.id as i64, WorkspaceRole::Accountant).await;
    add_member(ws_a, viewer.id as i64, WorkspaceRole::Viewer).await;

    // 1. Verify FORCE ROW LEVEL SECURITY on account_comments
    #[derive(db::FromRow)]
    struct RlsFlags {
        relrowsecurity: bool,
        relforcerowsecurity: bool,
    }
    let flags: RlsFlags = with_admin_context(async move || {
        db::query!(
            "SELECT relrowsecurity, relforcerowsecurity
             FROM pg_class
             WHERE relname = 'account_comments'"
        )
        .select_one_as()
        .await
    })
    .await
    .expect("pg_class check")
    .expect("account_comments table must exist");
    assert!(flags.relrowsecurity, "account_comments must have RLS enabled");
    assert!(flags.relforcerowsecurity, "account_comments must have FORCE RLS");

    let acct_a = with_workspace_context(ws_a, Some(owner.id as i64), WorkspaceRole::Owner, |_| async move {
        let accounts = AccountService::list(ws_a).await?;
        Ok(accounts.into_iter().find(|a| a.account_number == "60400").unwrap())
    })
    .await
    .unwrap();

    // 2. Category detail JSON 200 for viewer (can_comment = false)
    let res = app
        .get(format!(
            "/w/{slug_a}/accounts/category/{}?from=2026-01-01&to=2026-12-31",
            acct_a.id
        ))
        .acting_as(&viewer)
        .header("Accept", "application/json")
        .await;
    res.assert_status(200);
    let body: Value = res.json();
    assert_eq!(body["category"]["id"], acct_a.id.to_string());
    assert_eq!(body["can_manage_coa"], false);
    assert_eq!(body["can_comment"], false);

    // 3. Unknown category returns HTTP 404 (both JSON and Inertia with category: null)
    let missing_id = str::uuid();
    let res_404_json = app
        .get(format!("/w/{slug_a}/accounts/category/{missing_id}"))
        .acting_as(&owner)
        .header("Accept", "application/json")
        .await;
    res_404_json.assert_status(404);

    let res_404_inertia = app
        .get(format!("/w/{slug_a}/accounts/category/{missing_id}"))
        .acting_as(&owner)
        .header("Accept", "text/html")
        .await;
    res_404_inertia.assert_status(404);
    let html = res_404_inertia.text();
    assert!(
        (html.contains("Accounts/CategoryDetail") || html.contains(r"Accounts\/CategoryDetail"))
            && html.contains("\"category\":null"),
        "expected Inertia Accounts/CategoryDetail with category: null in 404 HTML"
    );

    // 4. Viewer cannot create comments (403)
    let viewer_post = app
        .post(format!("/w/{slug_a}/accounts/{}/comments", acct_a.id))
        .acting_as(&viewer)
        .header("Accept", "application/json")
        .json(json!({ "body": "Viewer note" }))
        .await;
    viewer_post.assert_status(403);

    // 5. Owner creates a comment (201)
    let owner_post = app
        .post(format!("/w/{slug_a}/accounts/{}/comments", acct_a.id))
        .acting_as(&owner)
        .header("Accept", "application/json")
        .json(json!({ "body": "Owner review note" }))
        .await;
    owner_post.assert_status(201);
    let owner_comment_id = owner_post.json()["comment"]["id"].as_str().unwrap().to_string();

    // 6. Accountant creates own comment (201), cannot delete owner's comment (403), can delete own (200)
    let acct_post = app
        .post(format!("/w/{slug_a}/accounts/{}/comments", acct_a.id))
        .acting_as(&accountant)
        .header("Accept", "application/json")
        .json(json!({ "body": "Accountant reconciliation note" }))
        .await;
    acct_post.assert_status(201);
    let acct_comment_id = acct_post.json()["comment"]["id"].as_str().unwrap().to_string();

    let forbidden_del = app
        .delete(format!(
            "/w/{slug_a}/accounts/{}/comments/{owner_comment_id}",
            acct_a.id
        ))
        .acting_as(&accountant)
        .header("Accept", "application/json")
        .await;
    forbidden_del.assert_status(403);

    let viewer_del = app
        .delete(format!(
            "/w/{slug_a}/accounts/{}/comments/{owner_comment_id}",
            acct_a.id
        ))
        .acting_as(&viewer)
        .header("Accept", "application/json")
        .await;
    viewer_del.assert_status(403);

    let own_del = app
        .delete(format!("/w/{slug_a}/accounts/{}/comments/{acct_comment_id}", acct_a.id))
        .acting_as(&accountant)
        .header("Accept", "application/json")
        .await;
    own_del.assert_status(200);

    // 7. Cross-workspace RLS isolation: Workspace B sees 0 rows in account_comments (FORCE RLS) and 404 via HTTP
    let (cross_service_err, cross_raw_count): (bool, i64) =
        with_workspace_context(ws_b, Some(outsider.id as i64), WorkspaceRole::Owner, |_| async move {
            let service_err = AccountCommentService::list(ws_b, acct_a.id).await.is_err();
            let raw_count: i64 = db::query!("SELECT COUNT(*)::BIGINT FROM account_comments")
                .scalar()
                .await?
                .unwrap_or(0);
            Ok((service_err, raw_count))
        })
        .await
        .unwrap();
    assert!(cross_service_err, "Workspace B must not access Workspace A account");
    assert_eq!(
        cross_raw_count, 0,
        "FORCE RLS must hide Workspace A comments from Workspace B"
    );

    let cross_http = app
        .get(format!("/w/{slug_b}/accounts/{}/comments", acct_a.id))
        .acting_as(&outsider)
        .header("Accept", "application/json")
        .await;
    cross_http.assert_status(404);
}

#[laravel::test]
async fn test_auto_numbering_on_account_create(app: Application) {
    let owner = create_user("cat-autonum@example.com", "Auto Num Owner").await;
    let slug = "cat-autonum-co";
    let ws_id = create_workspace(&app, &owner, "Auto Number Co", slug).await;

    let parent_id = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, |_| async move {
        let accounts = AccountService::list(ws_id).await?;
        Ok(accounts.into_iter().find(|a| a.account_number == "60400").unwrap().id)
    })
    .await
    .unwrap();

    // Omitted account_number -> auto-generated child number (60410 for 60400 parent)
    let res1 = app
        .post(format!("/w/{slug}/accounts"))
        .acting_as(&owner)
        .header("Accept", "application/json")
        .json(json!({
            "parent_id": parent_id,
            "name": "Water Utility",
            "account_type": "expense"
        }))
        .await;
    res1.assert_status(201);
    let num1 = res1.json()["account"]["account_number"].as_str().unwrap().to_string();
    assert_eq!(num1, "60410");

    // Blank account_number -> collision-free next number (60420)
    let res2 = app
        .post(format!("/w/{slug}/accounts"))
        .acting_as(&owner)
        .header("Accept", "application/json")
        .json(json!({
            "parent_id": parent_id,
            "account_number": "   ",
            "name": "Gas Utility",
            "account_type": "expense"
        }))
        .await;
    res2.assert_status(201);
    let num2 = res2.json()["account"]["account_number"].as_str().unwrap().to_string();
    assert_eq!(num2, "60420");
}

#[laravel::test]
async fn test_manila_trading_seed_populates_category_detail_demo_data(_app: Application) {
    seed_demo_workspaces().await.expect("first seed");
    seed_demo_workspaces().await.expect("idempotent second seed");

    #[derive(db::FromRow)]
    struct WsRow {
        id: Uuid,
    }
    let ws: WsRow = with_admin_context(async move || {
        db::query!("SELECT id FROM workspaces WHERE slug = 'manila-trading'")
            .select_one_as()
            .await
    })
    .await
    .expect("manila-trading workspace query")
    .expect("manila-trading workspace must exist");

    with_workspace_context(ws.id, None, WorkspaceRole::Owner, |_| async move {
        let accounts = AccountService::list(ws.id).await?;
        let utilities = accounts
            .iter()
            .find(|a| a.account_number == "60400")
            .expect("60400 Utilities");
        let children: Vec<_> = accounts.iter().filter(|a| a.parent_id == Some(utilities.id)).collect();
        assert_eq!(children.len(), 2, "expected 60410 and 60420 sub-categories");

        let summary =
            CategoryActivityService::summary(ws.id, utilities.id, dt("2025-11-01"), dt("2026-12-31"), true).await?;
        assert_eq!(summary.granularity, TimeGranularity::Month);
        assert!(d(&summary.total_amount) > d("100000.00"));

        let txs = CategoryActivityService::transactions(ws.id, utilities.id, dt("2025-11-01"), dt("2026-12-31"), true)
            .await?;
        assert!(
            txs.iter().any(|t| t.reference.as_deref() == Some("UTIL-2026-11B-REV")),
            "revised amended entry must appear"
        );
        assert!(
            !txs.iter().any(|t| t.reference.as_deref() == Some("UTIL-2026-11B")),
            "reversed original entry must be hidden"
        );
        assert!(
            txs.iter().any(|t| t.department_name.as_deref() == Some("Operations")),
            "department_name must be populated"
        );
        assert!(
            txs.iter()
                .all(|t| t.party_name.as_deref().is_some_and(|p| !p.trim().is_empty())),
            "every 60400 Utilities & Communications transaction must have a real vendor party"
        );
        let ws_id = ws.id;
        let null_party_count: i64 =
            db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id} AND party_id IS NULL")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        assert_eq!(
            null_party_count, 0,
            "every seeded Manila Trading journal must have a real party"
        );

        let comments = AccountCommentService::list(ws.id, utilities.id).await?;
        assert_eq!(comments.len(), 2, "expected 2 idempotent demo comments");

        Ok(())
    })
    .await
    .expect("manila trading category seed verification");
}
