use app::accounting::{
    CreateFinancialAccountInput, CreateReconciliationInput, FinancialAccountService, PeriodCloseService,
    ReconciliationService, StatementLineInput,
};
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

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("ReconTestPass!2026");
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

fn build_multipart_file(field: &str, filename: &str, content_type: &str, data: &[u8]) -> (String, Vec<u8>) {
    let boundary = "BOOKSBOUNDARY123456";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn setup_workspace_with_reconciliation(
    app: &Application,
    owner: &User,
    name: &str,
    slug: &str,
) -> (Uuid, Uuid, Uuid) {
    let resp = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": name,
            "slug": slug,
            "functional_currency": "USD",
            "timezone": "UTC",
        }))
        .await;
    resp.assert_status(201);
    let ws_id: Uuid = resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    let owner_id = owner.id as i64;

    let (fa_id, rec_id) = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let bank_acct_id: Uuid =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '10200' LIMIT 1")
                .scalar()
                .await?
                .expect("10200 bank account");

        let fa = FinancialAccountService::create(
            ws_id,
            "USD",
            CreateFinancialAccountInput {
                account_id: bank_acct_id,
                name: "Operating Checking".to_string(),
                institution_name: Some("Mercury".to_string()),
                account_mask: Some("4242".to_string()),
                account_kind: "bank".to_string(),
                currency_code: Some("USD".to_string()),
            },
        )
        .await?;

        let rec = ReconciliationService::create(
            ws_id,
            CreateReconciliationInput {
                financial_account_id: fa.id,
                statement_start_date: "2026-11-01".parse::<Date>().unwrap(),
                statement_end_date: "2026-11-30".parse::<Date>().unwrap(),
                beginning_balance: Some("1000.00".parse::<Decimal>().unwrap()),
                statement_ending_balance: "1500.00".parse::<Decimal>().unwrap(),
            },
        )
        .await?;

        ReconciliationService::add_statement_lines(
            ws_id,
            rec.id,
            vec![StatementLineInput {
                transaction_date: "2026-11-10".parse::<Date>().unwrap(),
                description: "Wire Deposit".to_string(),
                reference: Some("WIRE-1".to_string()),
                amount: "500.00".parse::<Decimal>().unwrap(),
                external_id: Some("ext-1".to_string()),
                bbox: None,
                page: None,
            }],
        )
        .await?;

        Ok((fa.id, rec.id))
    })
    .await
    .expect("setup reconciliation");

    (ws_id, fa_id, rec_id)
}

#[laravel::test]
async fn statement_upload_replace_remove_and_rbac_work(app: Application) {
    let owner = create_user("doc-owner@example.com", "Doc Owner").await;
    let accountant = create_user("doc-acct@example.com", "Doc Accountant").await;
    let viewer = create_user("doc-viewer@example.com", "Doc Viewer").await;

    let slug = "doc-co";
    let (ws_id, _fa_id, rec_id) = setup_workspace_with_reconciliation(&app, &owner, "Doc Co", slug).await;
    add_member(ws_id, accountant.id as i64, WorkspaceRole::Accountant).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // Viewer cannot upload (403)
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&viewer)
        .json(json!({
            "filename": "nov-statement.png",
            "content_type": "image/png",
            "data_base64": png_b64,
        }))
        .await;
    assert_eq!(resp.status(), 403);

    // Accountant can upload PNG via JSON base64 (and page 0 is immediately generated)
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&accountant)
        .json(json!({
            "filename": "nov-statement.png",
            "content_type": "image/png",
            "data_base64": png_b64,
        }))
        .await;
    assert_eq!(resp.status(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["statement_page_count"], 1);
    let first_preview_url = body["statement_preview_image_url"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        first_preview_url.starts_with(&format!("/w/{slug}/reconciliations/{rec_id}/statement-pages/0?v=")),
        "expected versioned preview URL, got: {first_preview_url}"
    );
    let first_doc_url = body["statement_document_url"].as_str().unwrap_or_default().to_string();
    assert!(
        first_doc_url.starts_with(&format!("/w/{slug}/reconciliations/{rec_id}/statement-document?v=")),
        "expected versioned document URL, got: {first_doc_url}"
    );

    // Replacing with another image produces a new cache-busting version URL
    let replace_resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&accountant)
        .json(json!({
            "filename": "nov-statement-v2.png",
            "content_type": "image/png",
            "data_base64": png_b64,
        }))
        .await;
    assert_eq!(replace_resp.status(), 200, "body: {}", replace_resp.text());
    let replace_body: Value = replace_resp.json();
    let second_preview_url = replace_body["statement_preview_image_url"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        second_preview_url.starts_with(&format!("/w/{slug}/reconciliations/{rec_id}/statement-pages/0?v=")),
        "expected versioned replacement preview URL, got: {second_preview_url}"
    );
    assert_ne!(
        first_preview_url, second_preview_url,
        "replacing statement document must bust browser image cache with a new version query param"
    );

    // Page 0 serves with strict security headers
    let page_resp = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/statement-pages/0"))
        .acting_as(&viewer)
        .await;
    assert_eq!(page_resp.status(), 200);
    assert_eq!(page_resp.header("content-type"), Some("image/png"));
    assert_eq!(page_resp.header("cache-control"), Some("private, no-store"));
    assert_eq!(page_resp.header("x-content-type-options"), Some("nosniff"));

    // Replace with PDF via multipart/form-data
    let pdf_bytes = b"%PDF-1.4\n1 0 obj <<>> endobj\ntrailer <<>>\n%%EOF\n";
    let (ct, mp_body) = build_multipart_file("file", "nov-statement.pdf", "application/pdf", pdf_bytes);
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&owner)
        .header("content-type", ct)
        .body(mp_body)
        .await;
    assert_eq!(resp.status(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["document"]["content_type"], "application/pdf");
    assert_eq!(body["statement_page_count"], 0);

    // Raw document serves inline PDF with security headers; stale PNG page 0 is gone
    let doc_resp = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&viewer)
        .await;
    assert_eq!(doc_resp.status(), 200);
    assert_eq!(doc_resp.header("content-type"), Some("application/pdf"));
    assert_eq!(doc_resp.header("cache-control"), Some("private, no-store"));
    assert_eq!(doc_resp.header("x-content-type-options"), Some("nosniff"));
    assert!(
        doc_resp
            .header("content-disposition")
            .unwrap_or_default()
            .contains("inline")
    );

    let stale_page = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/statement-pages/0"))
        .acting_as(&viewer)
        .await;
    assert_eq!(stale_page.status(), 404);

    // Reject disallowed MIME (HTML)
    let (ct, html_body) = build_multipart_file(
        "file",
        "evil.html",
        "text/html",
        b"<html><script>alert(1)</script></html>",
    );
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&owner)
        .header("content-type", ct)
        .body(html_body)
        .await;
    assert_eq!(resp.status(), 422);

    // Remove with ?clear_lines=true clears document + unmatched statement lines
    let del_resp = app
        .delete(format!(
            "/w/{slug}/reconciliations/{rec_id}/statement-document?clear_lines=true"
        ))
        .acting_as(&accountant)
        .await;
    assert_eq!(del_resp.status(), 200, "body: {}", del_resp.text());
    let del_body: Value = del_resp.json();
    assert_eq!(del_body["removed"], true);
    assert_eq!(del_body["cleared_lines"], 1);

    let after_del = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&owner)
        .await;
    assert_eq!(after_del.status(), 404);
}

#[laravel::test]
async fn patch_reconfigure_enforces_dates_closed_periods_finalized_and_rbac(app: Application) {
    let owner = create_user("recfg-owner@example.com", "Recfg Owner").await;
    let accountant = create_user("recfg-acct@example.com", "Recfg Accountant").await;
    let viewer = create_user("recfg-viewer@example.com", "Recfg Viewer").await;

    let slug = "recfg-co";
    let (ws_id, _fa_id, rec_id) = setup_workspace_with_reconciliation(&app, &owner, "Recfg Co", slug).await;
    add_member(ws_id, accountant.id as i64, WorkspaceRole::Accountant).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    // Close through 2026-10-31
    let owner_id = owner.id as i64;
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        PeriodCloseService::close_period(ws_id, "2026-10-31".parse::<Date>().unwrap(), owner_id).await
    })
    .await
    .expect("close period");

    // Viewer gets 403
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&viewer)
        .json(json!({ "statement_ending_balance": "1600.00" }))
        .await;
    assert_eq!(resp.status(), 403);

    // Closed period date gets 422
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&accountant)
        .json(json!({ "statement_start_date": "2026-10-15" }))
        .await;
    assert_eq!(resp.status(), 422);

    // Inverted date range gets 422
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&accountant)
        .json(json!({
            "statement_start_date": "2026-11-20",
            "statement_end_date": "2026-11-10",
        }))
        .await;
    assert_eq!(resp.status(), 422);

    // Accountant can reconfigure dates and balances
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&accountant)
        .json(json!({
            "statement_start_date": "2026-11-02",
            "statement_end_date": "2026-11-29",
            "beginning_balance": "1000.00",
            "statement_ending_balance": "1000.00",
        }))
        .await;
    assert_eq!(resp.status(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["reconciliation"]["statement_start_date"], "2026-11-02");
    assert_eq!(body["reconciliation"]["statement_end_date"], "2026-11-29");
    assert_eq!(body["reconciliation"]["statement_ending_balance"], "1000.00000000");

    // Inertia header gets 303 See Other redirect
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&owner)
        .header("x-inertia", "true")
        .header("x-requested-with", "XMLHttpRequest")
        .json(json!({ "statement_ending_balance": "1000.00" }))
        .await;
    assert_eq!(resp.status(), 303);
    assert_eq!(
        resp.header("location"),
        Some(format!("/w/{slug}/reconciliations/{rec_id}").as_str())
    );

    // Finalize (beginning == ending == 1000.00 with 0 cleared lines -> difference 0)
    let fin = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/finalize"))
        .acting_as(&owner)
        .json(json!({}))
        .await;
    assert_eq!(fin.status(), 200, "body: {}", fin.text());

    // Finalized reconciliation refuses PATCH and document upload (422)
    let resp = app
        .patch(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&owner)
        .json(json!({ "statement_ending_balance": "2000.00" }))
        .await;
    assert_eq!(resp.status(), 422);

    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/statement-document"))
        .acting_as(&owner)
        .json(json!({
            "filename": "after-close.png",
            "content_type": "image/png",
            "data_base64": png_b64,
        }))
        .await;
    assert_eq!(resp.status(), 422);
}

#[laravel::test]
async fn reconciliation_comments_crud_rbac_and_tenant_isolation_work(app: Application) {
    let owner = create_user("cmt-owner@example.com", "Cmt Owner").await;
    let accountant = create_user("cmt-acct@example.com", "Cmt Accountant").await;
    let bookkeeper = create_user("cmt-bk@example.com", "Cmt Bookkeeper").await;
    let viewer = create_user("cmt-viewer@example.com", "Cmt Viewer").await;
    let outsider = create_user("cmt-outsider@example.com", "Outsider").await;

    let slug = "comments-co";
    let (ws_id, _fa_id, rec_id) = setup_workspace_with_reconciliation(&app, &owner, "Comments Co", slug).await;
    let (_other_ws, _other_fa, _other_rec) =
        setup_workspace_with_reconciliation(&app, &outsider, "Other Co", "other-co").await;
    add_member(ws_id, accountant.id as i64, WorkspaceRole::Accountant).await;
    add_member(ws_id, bookkeeper.id as i64, WorkspaceRole::Bookkeeper).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    // Viewer cannot post a comment (403)
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/comments"))
        .acting_as(&viewer)
        .json(json!({ "body": "Viewer note" }))
        .await;
    assert_eq!(resp.status(), 403);

    // Accountant can post a comment (201)
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/comments"))
        .acting_as(&accountant)
        .json(json!({ "body": "Waiting on client wire confirmation." }))
        .await;
    assert_eq!(resp.status(), 201, "body: {}", resp.text());
    let c1: Value = resp.json();
    let c1_id = c1["comment"]["id"].as_str().expect("comment id").to_string();
    assert_eq!(c1["comment"]["user_name"], "Cmt Accountant");
    assert_eq!(c1["comment"]["body"], "Waiting on client wire confirmation.");

    // Owner posts a second comment
    let resp = app
        .post(format!("/w/{slug}/reconciliations/{rec_id}/comments"))
        .acting_as(&owner)
        .json(json!({ "body": "Confirmed with bank." }))
        .await;
    assert_eq!(resp.status(), 201);
    let c2: Value = resp.json();
    let c2_id = c2["comment"]["id"].as_str().expect("comment id").to_string();

    // Viewer can list comments and sees them on Reconciliations/Show
    let list_resp = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/comments"))
        .acting_as(&viewer)
        .await;
    assert_eq!(list_resp.status(), 200);
    let list_body: Value = list_resp.json();
    assert_eq!(list_body["comments"].as_array().map(Vec::len), Some(2));

    let show_resp = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}"))
        .acting_as(&viewer)
        .await;
    assert_eq!(show_resp.status(), 200);
    let show_body: Value = show_resp.json();
    assert_eq!(show_body["comments"].as_array().map(Vec::len), Some(2));

    // Bookkeeper cannot delete Accountant's comment (403)
    let resp = app
        .delete(format!("/w/{slug}/reconciliations/{rec_id}/comments/{c1_id}"))
        .acting_as(&bookkeeper)
        .await;
    assert_eq!(resp.status(), 403);

    // Accountant can delete their own comment (200)
    let resp = app
        .delete(format!("/w/{slug}/reconciliations/{rec_id}/comments/{c1_id}"))
        .acting_as(&accountant)
        .await;
    assert_eq!(resp.status(), 200);

    // Owner can delete any remaining comment
    let resp = app
        .delete(format!("/w/{slug}/reconciliations/{rec_id}/comments/{c2_id}"))
        .acting_as(&owner)
        .await;
    assert_eq!(resp.status(), 200);

    // Outsider cannot read comments across workspace boundary (403/404)
    let resp = app
        .get(format!("/w/{slug}/reconciliations/{rec_id}/comments"))
        .acting_as(&outsider)
        .await;
    assert!(resp.status() == 403 || resp.status() == 404);
}
