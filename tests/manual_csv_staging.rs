use app::ingestion::{IngestionActor, IngestionService};
use app::models::{User, WorkspaceRole};
use app::tenancy::{with_admin_context, with_workspace_context};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

async fn create_user(email: &str, name: &str) -> User {
    let password = Password::from("ManualCsv!2026");
    create!(User {
        name,
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn create_workspace(app: &Application, owner: &User, name: &str, slug: &str) -> Uuid {
    let response = app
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
    response.assert_status(201);
    response.json()["workspace"]["id"]
        .as_str()
        .expect("workspace id")
        .parse()
        .expect("uuid")
}

async fn add_member(workspace_id: Uuid, user_id: i64, role: WorkspaceRole) {
    let id = str::uuid();
    let role = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({id}, {workspace_id}, {user_id}, {role})"
        )
        .insert()
        .await
    })
    .await
    .expect("add workspace member");
}

async fn account_id(workspace_id: Uuid, user_id: i64, account_number: &str) -> Uuid {
    let account_number = account_number.to_string();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT id FROM accounts
             WHERE workspace_id = {workspace_id} AND account_number = {account_number}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("account missing"))
    })
    .await
    .expect("find account")
}

async fn financial_account_id(workspace_id: Uuid, user_id: i64) -> Uuid {
    financial_account_id_named(workspace_id, user_id, "Operating Bank").await
}

async fn financial_account_id_named(workspace_id: Uuid, user_id: i64, name: &str) -> Uuid {
    financial_account_id_for_account(workspace_id, user_id, name, "10200").await
}

async fn financial_account_id_for_account(workspace_id: Uuid, user_id: i64, name: &str, account_number: &str) -> Uuid {
    let bank_account_id = account_id(workspace_id, user_id, account_number).await;
    let id = str::uuid();
    let name = name.to_string();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
             VALUES ({id}, {workspace_id}, {bank_account_id}, {name}, 'bank', 'PHP')"
        )
        .insert()
        .await
    })
    .await
    .expect("create financial account");
    id
}

fn upload_payload(key: &str, csv: &str) -> Value {
    json!({
        "ingestion_idempotency_key": key,
        "filename": "bank.csv",
        "csv_content": csv,
        "date_format": "YYYY-MM-DD",
    })
}

async fn post_upload(app: &Application, user: &User, slug: &str, payload: Value) -> laravel::testing::TestResponse {
    app.post(format!("/w/{slug}/ingestion/uploads"))
        .acting_as(user)
        .json(payload)
        .await
}

#[laravel::test]
async fn manual_csv_upload_stages_exact_unicode_rows_and_replays_idempotently(app: Application) {
    let owner = create_user("csv-owner@example.com", "CSV Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Staging Co", "csv-staging").await;
    let csv = concat!(
        "date,description,amount,reference,payee,currency,external_line_id\n",
        "2026-12-01,\"Cafe\u{301} René client payment\",\"1,234.56780000\",\"AB-123XY\",\"José\",PHP,line-1\n",
        "2026-12-01,\"Café René client payment\",\"1234.5678\",\"AB 123 XY\",\"JOSE\",PHP,line-2\n"
    );

    let response = post_upload(&app, &owner, "csv-staging", upload_payload("upload-happy", csv)).await;
    response.assert_status(201);
    let upload = response.json()["upload"].clone();
    assert_eq!(upload["ingestion_state"], "normalized");
    assert_eq!(upload["item_count"], 2);
    assert_eq!(upload["idempotent_replay"], false);
    assert_eq!(upload["payload_sha256"], hex::encode(Sha256::digest(csv.as_bytes())));
    assert_eq!(upload["parser_version"], "books.manual-csv-parser.v1");
    assert_eq!(upload["normalization_version"], "books.manual-csv-normalizer.v1");
    assert!(upload["normalized_payload_sha256"].as_str().is_some());
    let envelope_id: Uuid = upload["envelope_id"]
        .as_str()
        .expect("envelope id")
        .parse()
        .expect("uuid");
    let owner_id = owner.id as i64;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        #[derive(db::FromRow)]
        struct ArtifactAssertion {
            sha256: String,
            byte_size: i64,
            stored_byte_size: i64,
        }
        let artifact: ArtifactAssertion = db::query!(
            "SELECT sha256, byte_size, octet_length(data)::BIGINT AS stored_byte_size
             FROM ingestion_artifacts
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id} AND artifact_kind = 'original_upload'"
        )
        .select_one_as()
        .await?
        .expect("original upload artifact");
        assert_eq!(artifact.sha256, upload["payload_sha256"].as_str().expect("payload sha"));
        assert_eq!(artifact.byte_size, csv.len() as i64);
        assert_eq!(artifact.stored_byte_size, csv.len() as i64);

        #[derive(db::FromRow)]
        struct ItemAssertion {
            description_normalized: String,
            reference_normalized: Option<String>,
            strong_reference: Option<String>,
            amount: Decimal,
            direction: String,
            review_state: String,
            duplicate_metadata: Value,
        }
        let items: Vec<ItemAssertion> = db::query!(
            "SELECT description_normalized, reference_normalized, strong_reference, amount, direction, review_state, duplicate_metadata
             FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY row_index ASC"
        )
        .select_as()
        .await?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].description_normalized, "café rené client payment");
        assert_eq!(items[1].description_normalized, "café rené client payment");
        assert_eq!(items[0].reference_normalized.as_deref(), Some("ab-123xy"));
        assert_eq!(items[0].strong_reference.as_deref(), Some("ab123xy"));
        assert_eq!(items[0].amount, "1234.5678".parse::<Decimal>().expect("decimal"));
        assert_eq!(items[0].direction, "inflow");
        assert!(items.iter().all(|item| item.review_state == "needs_review"));
        assert!(items.iter().all(|item| {
            item.duplicate_metadata["duplicate_detected"] == true
                && item.duplicate_metadata["within_upload"]["strong_reference_row_indexes"]
                    .as_array()
                    .is_some_and(|indexes| indexes.len() == 2)
                && item.duplicate_metadata["within_upload"]["dedupe_row_indexes"]
                    .as_array()
                    .is_some_and(|indexes| indexes.len() == 2)
        }));

        let normalized_events: i64 = db::query!(
            "SELECT COUNT(*) FROM ingestion_events
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
               AND axis = 'envelope_ingestion' AND next_state = 'normalized'"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        assert_eq!(normalized_events, 1);
        Ok(())
    })
    .await
    .expect("assert staged rows");

    let replay = post_upload(&app, &owner, "csv-staging", upload_payload("upload-happy", csv)).await;
    replay.assert_status(200);
    let replay_upload = replay.json()["upload"].clone();
    assert_eq!(replay_upload["idempotent_replay"], true);
    assert_eq!(replay_upload["envelope_id"], envelope_id.to_string());
    assert_eq!(replay_upload["item_count"], 2);
    assert_eq!(
        replay_upload["payload_reuse_envelope_ids"]
            .as_array()
            .expect("reuse ids")
            .len(),
        0
    );

    let item_count: i64 = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT COUNT(*) FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing count"))
    })
    .await
    .expect("count replay items");
    assert_eq!(item_count, 2);

    let envelopes = app.get("/w/csv-staging/ingestion/envelopes").acting_as(&owner).await;
    envelopes.assert_status(200);
    assert_eq!(envelopes.json()["envelopes"].as_array().expect("envelopes").len(), 1);

    let envelope_detail = app
        .get(format!("/w/csv-staging/ingestion/envelopes/{envelope_id}"))
        .acting_as(&owner)
        .await;
    envelope_detail.assert_status(200);
    assert_eq!(envelope_detail.json()["item_count"], 2);
    assert_eq!(
        envelope_detail.json()["artifacts"].as_array().expect("artifacts").len(),
        1
    );
    assert!(envelope_detail.json()["events"].as_array().expect("events").len() >= 3);

    let items = app
        .get(format!("/w/csv-staging/ingestion/items?envelope_id={envelope_id}"))
        .acting_as(&owner)
        .await;
    items.assert_status(200);
    let item_values = items.json()["items"].as_array().expect("items").clone();
    assert_eq!(item_values.len(), 2);
    let item_id = item_values[0]["id"].as_str().expect("item id");
    let item_detail = app
        .get(format!("/w/csv-staging/ingestion/items/{item_id}"))
        .acting_as(&owner)
        .await;
    item_detail.assert_status(200);
    assert_eq!(item_detail.json()["item"]["id"], item_id);
    assert!(!item_detail.json()["events"].as_array().expect("item events").is_empty());

    let copy = post_upload(&app, &owner, "csv-staging", upload_payload("upload-copy", csv)).await;
    copy.assert_status(201);
    let copy_upload = copy.json()["upload"].clone();
    assert_eq!(
        copy_upload["payload_reuse_envelope_ids"]
            .as_array()
            .expect("copy reuse ids")
            .len(),
        1
    );
    assert_eq!(copy_upload["payload_reuse_envelope_ids"][0], envelope_id.to_string());
    assert_eq!(copy_upload["payload_reuse_truncated"], false);

    let replay_after_copy = post_upload(&app, &owner, "csv-staging", upload_payload("upload-happy", csv)).await;
    replay_after_copy.assert_status(200);
    assert_eq!(
        replay_after_copy.json()["upload"]["payload_reuse_envelope_ids"]
            .as_array()
            .expect("original reuse ids")
            .len(),
        0,
        "idempotent replay must preserve the original accepted payload-reuse disclosure"
    );

    let replacement_envelope_id: Uuid = copy_upload["envelope_id"]
        .as_str()
        .expect("copy envelope")
        .parse()
        .expect("uuid");
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let copy_metadata: Option<Value> = db::query!(
            "SELECT duplicate_metadata FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {replacement_envelope_id}
             ORDER BY row_index ASC
             LIMIT 1"
        )
        .scalar()
        .await?;
        assert!(
            copy_metadata
                .as_ref()
                .and_then(|metadata| metadata["existing_staging_matches"].as_array())
                .is_some_and(|matches| !matches.is_empty()),
            "byte-identical copy rows must disclose existing staging dedupe matches"
        );

        let correlation_id = str::uuid();
        IngestionService::supersede_envelope(
            ws_id,
            envelope_id,
            replacement_envelope_id,
            IngestionActor::user(owner_id, correlation_id),
            Some("test supersession after acceptance".to_string()),
        )
        .await
    })
    .await
    .expect("supersede original envelope");
    let replay_after_supersede = post_upload(&app, &owner, "csv-staging", upload_payload("upload-happy", csv)).await;
    replay_after_supersede.assert_status(200);
    assert_eq!(
        replay_after_supersede.json()["upload"]["ingestion_state"],
        "normalized",
        "idempotent replay must report the original accepted state, not later lifecycle mutation"
    );
}

#[laravel::test]
async fn malformed_csv_is_quarantined_closed_and_replayed_with_validation_metadata(app: Application) {
    let owner = create_user("csv-malformed-owner@example.com", "CSV Malformed Owner").await;
    let _ws_id = create_workspace(&app, &owner, "CSV Malformed Co", "csv-malformed").await;
    let csv = concat!(
        "date,description,amount,currency\n",
        "not-a-date,Bad date,10.00,PHP\n",
        "2026-12-02,,20.00,PHP\n",
        "2026-12-03,Wrong currency,30.00,USD\n",
        "2026-12-04,Valid row,40.00,PHP\n"
    );

    let response = post_upload(&app, &owner, "csv-malformed", upload_payload("upload-malformed", csv)).await;
    response.assert_status(201);
    let upload = response.json()["upload"].clone();
    assert_eq!(upload["ingestion_state"], "quarantined");
    assert_eq!(upload["item_count"], 0);
    assert!(upload["normalized_payload_sha256"].is_null());
    let errors = upload["validation_errors"].as_array().expect("validation errors");
    let codes: Vec<&str> = errors.iter().filter_map(|error| error["code"].as_str()).collect();
    assert!(codes.contains(&"invalid_date"), "{codes:?}");
    assert!(codes.contains(&"required"), "{codes:?}");
    assert!(codes.contains(&"currency_mismatch"), "{codes:?}");

    let envelope_id = upload["envelope_id"].as_str().expect("envelope id");
    let detail = app
        .get(format!("/w/csv-malformed/ingestion/envelopes/{envelope_id}"))
        .acting_as(&owner)
        .await;
    detail.assert_status(200);
    assert_eq!(detail.json()["envelope"]["ingestion_state"], "quarantined");
    let detail_json = detail.json();
    let quarantine_event = detail_json["events"]
        .as_array()
        .expect("events")
        .iter()
        .find(|event| event["next_state"] == "quarantined")
        .expect("quarantine event");
    assert_eq!(quarantine_event["metadata"]["partial_rows_materialized"], false);
    assert_eq!(quarantine_event["metadata"]["valid_row_count"], 1);

    let replay = post_upload(&app, &owner, "csv-malformed", upload_payload("upload-malformed", csv)).await;
    replay.assert_status(200);
    let replay_upload = replay.json()["upload"].clone();
    assert_eq!(replay_upload["idempotent_replay"], true);
    assert_eq!(replay_upload["ingestion_state"], "quarantined");
    assert_eq!(
        replay_upload["validation_errors"].as_array().expect("errors").len(),
        errors.len()
    );

    let mut invalid_utf8 = b"date,description,amount\n2026-12-01,Bad bytes,1.00\n".to_vec();
    invalid_utf8.push(0xff);
    let invalid_payload = json!({
        "ingestion_idempotency_key": "upload-invalid-utf8",
        "filename": "invalid.csv",
        "csv_content_base64": BASE64.encode(invalid_utf8),
    });
    let invalid_response = post_upload(&app, &owner, "csv-malformed", invalid_payload).await;
    invalid_response.assert_status(201);
    assert_eq!(invalid_response.json()["upload"]["ingestion_state"], "quarantined");
    assert_eq!(
        invalid_response.json()["upload"]["validation_errors"][0]["code"],
        "invalid_utf8"
    );
}

#[laravel::test]
async fn manual_csv_authz_cross_workspace_and_caps_are_enforced(app: Application) {
    let owner = create_user("csv-auth-owner@example.com", "CSV Auth Owner").await;
    let viewer = create_user("csv-auth-viewer@example.com", "CSV Viewer").await;
    let bookkeeper = create_user("csv-auth-bookkeeper@example.com", "CSV Bookkeeper").await;
    let other_owner = create_user("csv-other-owner@example.com", "CSV Other Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Auth Co", "csv-auth").await;
    let other_ws_id = create_workspace(&app, &other_owner, "CSV Other Co", "csv-other").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    add_member(ws_id, bookkeeper.id as i64, WorkspaceRole::Bookkeeper).await;

    let unauthenticated_review_page = app.get("/w/csv-auth/review/transactions").await;
    unauthenticated_review_page.assert_status(401);

    let csv = "date,description,amount\n2026-12-01,Auth row,10.00\n";
    let viewer_post = post_upload(&app, &viewer, "csv-auth", upload_payload("viewer-denied", csv)).await;
    viewer_post.assert_status(403);

    let bookkeeper_post = post_upload(
        &app,
        &bookkeeper,
        "csv-auth",
        upload_payload("bookkeeper-accepted", csv),
    )
    .await;
    bookkeeper_post.assert_status(201);
    let envelope_id = bookkeeper_post.json()["upload"]["envelope_id"]
        .as_str()
        .expect("envelope")
        .to_string();

    let viewer_get = app
        .get(format!("/w/csv-auth/ingestion/envelopes/{envelope_id}"))
        .acting_as(&viewer)
        .await;
    viewer_get.assert_status(200);

    let viewer_review_page = app
        .get("/w/csv-auth/review/transactions")
        .acting_as(&viewer)
        .header("Accept", "text/html")
        .await;
    viewer_review_page
        .assert_inertia()
        .component("Review/Transactions")
        .equals("workspace.slug", "csv-auth")
        .equals("can_upload", false);

    let bookkeeper_review_page = app
        .get("/w/csv-auth/review/transactions")
        .acting_as(&bookkeeper)
        .header("Accept", "text/html")
        .await;
    bookkeeper_review_page
        .assert_inertia()
        .component("Review/Transactions")
        .equals("can_upload", true);

    let cross_get = app
        .get(format!("/w/csv-other/ingestion/envelopes/{envelope_id}"))
        .acting_as(&other_owner)
        .await;
    cross_get.assert_status(404);

    let parsed_envelope: Uuid = envelope_id.parse().expect("uuid");
    let other_owner_id = other_owner.id as i64;
    let visible_cross_rows: i64 = with_workspace_context(
        other_ws_id,
        Some(other_owner_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            db::query!(
                "SELECT COUNT(*) FROM ingestion_envelopes
             WHERE workspace_id = {other_ws_id} AND id = {parsed_envelope}"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing count"))
        },
    )
    .await
    .expect("cross workspace RLS count");
    assert_eq!(visible_cross_rows, 0);

    let oversized_row = "x".repeat(10 * 1024 * 1024);
    let oversized_csv = format!("date,description,amount\n2026-12-01,{oversized_row},1.00\n");
    let oversized = post_upload(&app, &owner, "csv-auth", upload_payload("oversized", &oversized_csv)).await;
    oversized.assert_status(422);
    let owner_id = owner.id as i64;
    let oversized_count: i64 = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let key = "oversized";
        db::query!(
            "SELECT COUNT(*) FROM ingestion_envelopes
             WHERE workspace_id = {ws_id} AND ingestion_idempotency_key = {key}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing count"))
    })
    .await
    .expect("oversize count");
    assert_eq!(oversized_count, 0);
}

#[laravel::test]
async fn strong_reference_journal_matches_are_metadata_not_commit_behavior(app: Application) {
    let owner = create_user("csv-strong-owner@example.com", "CSV Strong Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Strong Co", "csv-strong").await;
    let owner_id = owner.id as i64;
    let financial_account_id = financial_account_id(ws_id, owner_id).await;
    let bank_account_id = account_id(ws_id, owner_id, "10200").await;
    let revenue_account_id = account_id(ws_id, owner_id, "40100").await;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let journal_id = str::uuid();
        db::query!(
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status, description,
                 reference, currency_code, created_by
             ) VALUES (
                 {journal_id}, {ws_id}, 'PI-000001', DATE '2026-12-01', 'pay_in', 'draft', 'Existing bank receipt',
                 'AB-123XY', 'PHP', {owner_id}
             )"
        )
        .insert()
        .await?;
        let line_one = str::uuid();
        let line_two = str::uuid();
        let amount = "500.00".parse::<Decimal>().expect("decimal");
        let zero = Decimal::from(0);
        let one = Decimal::from(1);
        db::query!(
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             ) VALUES
             ({line_one}, {ws_id}, {journal_id}, 1, {bank_account_id}, {amount}, {zero}, 'PHP', {one}, {amount}, {zero}),
             ({line_two}, {ws_id}, {journal_id}, 2, {revenue_account_id}, {zero}, {amount}, 'PHP', {one}, {zero}, {amount})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
    .expect("create strong-reference journal");

    let csv = "date,description,amount,reference\n2026-12-01,Duplicate bank receipt,500.00,AB123XY\n";
    let mut payload = upload_payload("strong-reference-metadata", csv);
    payload["financial_account_id"] = json!(financial_account_id);
    let response = post_upload(&app, &owner, "csv-strong", payload).await;
    response.assert_status(201);
    let upload = response.json()["upload"].clone();
    assert_eq!(upload["ingestion_state"], "normalized");
    assert_eq!(upload["item_count"], 1);

    let envelope_id: Uuid = upload["envelope_id"].as_str().expect("envelope").parse().expect("uuid");
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        #[derive(db::FromRow)]
        struct Row {
            review_state: String,
            commit_state: String,
            committed_journal_id: Option<Uuid>,
            duplicate_metadata: Value,
        }
        let row: Row = db::query!(
            "SELECT review_state, commit_state, committed_journal_id, duplicate_metadata
             FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
        )
        .select_one_as()
        .await?
        .expect("staged item");
        assert_eq!(row.review_state, "needs_review");
        assert_eq!(row.commit_state, "not_ready");
        assert_eq!(row.committed_journal_id, None);
        assert_eq!(
            row.duplicate_metadata["existing_journal_match"]["match_type"],
            "duplicate"
        );
        assert_eq!(
            row.duplicate_metadata["existing_journal_match"]["entry_number"],
            "PI-000001"
        );

        let conflict_amount = "700.00".parse::<Decimal>().expect("decimal");
        db::query!(
            "UPDATE journal_lines
             SET debit = CASE WHEN line_number = 1 THEN {conflict_amount} ELSE debit END,
                 credit = CASE WHEN line_number = 2 THEN {conflict_amount} ELSE credit END,
                 foreign_debit = CASE WHEN line_number = 1 THEN {conflict_amount} ELSE foreign_debit END,
                 foreign_credit = CASE WHEN line_number = 2 THEN {conflict_amount} ELSE foreign_credit END
             WHERE workspace_id = {ws_id} AND journal_header_id IN (
                 SELECT id FROM journal_headers WHERE workspace_id = {ws_id} AND entry_number = 'PI-000001'
             )"
        )
        .update()
        .await?;
        Ok(())
    })
    .await
    .expect("assert strong-reference metadata");

    let mut conflict_payload = upload_payload("strong-reference-conflict", csv);
    conflict_payload["financial_account_id"] = json!(financial_account_id);
    let conflict_response = post_upload(&app, &owner, "csv-strong", conflict_payload).await;
    conflict_response.assert_status(201);
    let conflict_envelope_id: Uuid = conflict_response.json()["upload"]["envelope_id"]
        .as_str()
        .expect("conflict envelope")
        .parse()
        .expect("uuid");
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let metadata: Option<Value> = db::query!(
            "SELECT duplicate_metadata FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {conflict_envelope_id}"
        )
        .scalar()
        .await?;
        let metadata = metadata.expect("conflict item metadata");
        assert_eq!(metadata["existing_journal_match"]["match_type"], "conflict");
        assert!(
            metadata["existing_journal_match"]["mismatched_fields"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|field| field == "amount"))
        );
        Ok(())
    })
    .await
    .expect("assert strong-reference conflict metadata");
}

#[laravel::test]
async fn concurrent_same_key_uploads_replay_one_accepted_envelope(app: Application) {
    let owner = create_user("csv-concurrent-owner@example.com", "CSV Concurrent Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Concurrent Co", "csv-concurrent").await;
    let csv = "date,description,amount\n2026-12-01,Concurrent row,10.00\n";

    let (first, second) = tokio::join!(
        post_upload(&app, &owner, "csv-concurrent", upload_payload("upload-concurrent", csv)),
        post_upload(&app, &owner, "csv-concurrent", upload_payload("upload-concurrent", csv)),
    );
    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 201], "one create and one idempotent replay expected");
    let created = if first.status().as_u16() == 201 { first } else { second };
    let envelope_id: Uuid = created.json()["upload"]["envelope_id"]
        .as_str()
        .expect("envelope id")
        .parse()
        .expect("uuid");

    let owner_id = owner.id as i64;
    let (envelope_count, item_count): (i64, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let envelopes: i64 = db::query!(
                "SELECT COUNT(*) FROM ingestion_envelopes
                 WHERE workspace_id = {ws_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let items: i64 = db::query!(
                "SELECT COUNT(*) FROM ingestion_items
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok((envelopes, items))
        })
        .await
        .expect("count concurrent outcome");
    assert_eq!(envelope_count, 1);
    assert_eq!(item_count, 1);
}

#[laravel::test]
async fn same_key_conflicts_for_different_semantic_upload_input(app: Application) {
    let owner = create_user("csv-conflict-owner@example.com", "CSV Conflict Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Conflict Co", "csv-conflict").await;
    let owner_id = owner.id as i64;
    let csv = "date,description,amount\n2026-12-01,Idempotent row,10.00\n";

    let accepted = post_upload(&app, &owner, "csv-conflict", upload_payload("same-key", csv)).await;
    accepted.assert_status(201);
    let accepted_envelope_id = accepted.json()["upload"]["envelope_id"]
        .as_str()
        .expect("envelope id")
        .to_string();

    let mut different_bytes = upload_payload("same-key", "date,description,amount\n2026-12-01,Different row,10.00\n");
    different_bytes["filename"] = json!("bank.csv");
    let response = post_upload(&app, &owner, "csv-conflict", different_bytes).await;
    response.assert_status(409);
    assert_eq!(response.json()["code"], "manual_csv_idempotency_conflict");
    assert!(
        response.json()["message"]
            .as_str()
            .expect("message")
            .contains("csv_bytes")
    );

    let bank_financial_account_id = financial_account_id(ws_id, owner_id).await;
    let mut different_account = upload_payload("same-key", csv);
    different_account["financial_account_id"] = json!(bank_financial_account_id);
    let response = post_upload(&app, &owner, "csv-conflict", different_account).await;
    response.assert_status(409);
    assert!(
        response.json()["message"]
            .as_str()
            .expect("message")
            .contains("financial_account_id")
    );

    let mut different_date_format = upload_payload("same-key", csv);
    different_date_format["date_format"] = json!("MM/DD/YYYY");
    let response = post_upload(&app, &owner, "csv-conflict", different_date_format).await;
    response.assert_status(409);
    assert!(
        response.json()["message"]
            .as_str()
            .expect("message")
            .contains("date_format")
    );

    let mut different_sign = upload_payload("same-key", csv);
    different_sign["positive_is_inflow"] = json!(false);
    let response = post_upload(&app, &owner, "csv-conflict", different_sign).await;
    response.assert_status(409);
    assert!(
        response.json()["message"]
            .as_str()
            .expect("message")
            .contains("positive_is_inflow")
    );

    let exact_replay = post_upload(&app, &owner, "csv-conflict", upload_payload("same-key", csv)).await;
    exact_replay.assert_status(200);
    assert_eq!(exact_replay.json()["upload"]["envelope_id"], accepted_envelope_id);
    assert_eq!(exact_replay.json()["upload"]["idempotent_replay"], true);

    let mut no_filename = upload_payload("no-filename", csv);
    no_filename.as_object_mut().expect("payload object").remove("filename");
    let no_filename_accepted = post_upload(&app, &owner, "csv-conflict", no_filename.clone()).await;
    no_filename_accepted.assert_status(201);
    let no_filename_replay = post_upload(&app, &owner, "csv-conflict", no_filename).await;
    no_filename_replay.assert_status(200);
    let mut added_filename = upload_payload("no-filename", csv);
    added_filename["filename"] = json!("added-later.csv");
    let filename_mismatch = post_upload(&app, &owner, "csv-conflict", added_filename).await;
    filename_mismatch.assert_status(409);
    assert!(
        filename_mismatch.json()["message"]
            .as_str()
            .expect("message")
            .contains("filename")
    );

    let mut unsupported_format = upload_payload("unsupported-format", csv);
    unsupported_format["date_format"] = json!("NOT-A-FORMAT");
    let response = post_upload(&app, &owner, "csv-conflict", unsupported_format).await;
    response.assert_status(422);
    assert!(
        response.json()["message"]
            .as_str()
            .expect("message")
            .contains("unsupported")
    );

    let (envelope_count, item_count, artifact_count): (i64, i64, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let envelopes: i64 = db::query!("SELECT COUNT(*) FROM ingestion_envelopes WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
            let items: i64 = db::query!("SELECT COUNT(*) FROM ingestion_items WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
            let artifacts: i64 = db::query!("SELECT COUNT(*) FROM ingestion_artifacts WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
            Ok((envelopes, items, artifacts))
        })
        .await
        .expect("count conflict outcomes");
    assert_eq!((envelope_count, item_count, artifact_count), (2, 2, 2));
}

#[laravel::test]
async fn out_of_range_amount_quarantines_with_durable_evidence(app: Application) {
    let owner = create_user("csv-overflow-owner@example.com", "CSV Overflow Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Overflow Co", "csv-overflow").await;
    let owner_id = owner.id as i64;
    let csv = concat!(
        "date,description,amount\n",
        "2026-12-01,Overflow amount,1000000000000\n",
        "2026-12-02,Boundary amount,999999999999.99999999\n"
    );

    let response = post_upload(&app, &owner, "csv-overflow", upload_payload("overflow", csv)).await;
    response.assert_status(201);
    let upload = response.json()["upload"].clone();
    assert_eq!(upload["ingestion_state"], "quarantined");
    assert_eq!(upload["item_count"], 0);
    assert_eq!(upload["validation_errors"][0]["code"], "amount_out_of_range");
    assert!(
        upload["validation_errors"][0]["message"]
            .as_str()
            .expect("message")
            .contains("NUMERIC(20,8)")
    );
    let envelope_id: Uuid = upload["envelope_id"]
        .as_str()
        .expect("envelope id")
        .parse()
        .expect("uuid");

    let (item_count, artifact_count, quarantine_events): (i64, i64, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let items: i64 = db::query!(
                "SELECT COUNT(*) FROM ingestion_items
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let artifacts: i64 = db::query!(
                "SELECT COUNT(*) FROM ingestion_artifacts
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
                   AND artifact_kind = 'original_upload' AND data IS NOT NULL"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let events: i64 = db::query!(
                "SELECT COUNT(*) FROM ingestion_events
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
                   AND axis = 'envelope_ingestion' AND next_state = 'quarantined'
                   AND metadata->>'partial_rows_materialized' = 'false'"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok((items, artifacts, events))
        })
        .await
        .expect("verify durable overflow quarantine");
    assert_eq!((item_count, artifact_count, quarantine_events), (0, 1, 1));
}

#[laravel::test]
async fn exact_replay_survives_account_assignment_and_correction(app: Application) {
    let owner = create_user("csv-account-replay-owner@example.com", "CSV Account Replay Owner").await;
    let ws_id = create_workspace(&app, &owner, "CSV Account Replay Co", "csv-account-replay").await;
    let owner_id = owner.id as i64;
    let first_account = financial_account_id_named(ws_id, owner_id, "Operating Bank One").await;
    let second_account = financial_account_id_for_account(ws_id, owner_id, "Operating Bank Two", "10100").await;
    let csv = "date,description,amount\n2026-12-01,Account replay row,10.00\n";

    let accepted = post_upload(
        &app,
        &owner,
        "csv-account-replay",
        upload_payload("account-replay", csv),
    )
    .await;
    accepted.assert_status(201);
    let envelope_id: Uuid = accepted.json()["upload"]["envelope_id"]
        .as_str()
        .expect("envelope id")
        .parse()
        .expect("uuid");

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(
            ws_id,
            envelope_id,
            first_account,
            IngestionActor::user(owner_id, str::uuid()),
        )
        .await
    })
    .await
    .expect("assign initial financial account");

    let replay_after_assignment = post_upload(
        &app,
        &owner,
        "csv-account-replay",
        upload_payload("account-replay", csv),
    )
    .await;
    replay_after_assignment.assert_status(200);
    assert_eq!(
        replay_after_assignment.json()["upload"]["envelope_id"],
        envelope_id.to_string()
    );
    assert_eq!(replay_after_assignment.json()["upload"]["idempotent_replay"], true);

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(
            ws_id,
            envelope_id,
            second_account,
            IngestionActor::user(owner_id, str::uuid()),
        )
        .await
    })
    .await
    .expect("correct financial account");

    let replay_after_correction = post_upload(
        &app,
        &owner,
        "csv-account-replay",
        upload_payload("account-replay", csv),
    )
    .await;
    replay_after_correction.assert_status(200);
    assert_eq!(
        replay_after_correction.json()["upload"]["envelope_id"],
        envelope_id.to_string()
    );

    let mut mismatched_account = upload_payload("account-replay", csv);
    mismatched_account["financial_account_id"] = json!(first_account);
    let mismatch = post_upload(&app, &owner, "csv-account-replay", mismatched_account).await;
    mismatch.assert_status(409);
    assert_eq!(mismatch.json()["code"], "manual_csv_idempotency_conflict");

    let mut originally_accounted_payload = upload_payload("originally-accounted", csv);
    originally_accounted_payload["financial_account_id"] = json!(first_account);
    let originally_accounted =
        post_upload(&app, &owner, "csv-account-replay", originally_accounted_payload.clone()).await;
    originally_accounted.assert_status(201);
    let accounted_envelope_id: Uuid = originally_accounted.json()["upload"]["envelope_id"]
        .as_str()
        .expect("accounted envelope id")
        .parse()
        .expect("uuid");

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(
            ws_id,
            accounted_envelope_id,
            second_account,
            IngestionActor::user(owner_id, str::uuid()),
        )
        .await
    })
    .await
    .expect("correct originally accounted envelope");

    let replay_original_account = post_upload(&app, &owner, "csv-account-replay", originally_accounted_payload).await;
    replay_original_account.assert_status(200);
    assert_eq!(
        replay_original_account.json()["upload"]["envelope_id"],
        accounted_envelope_id.to_string()
    );

    let mut missing_original_account = upload_payload("originally-accounted", csv);
    missing_original_account["financial_account_id"] = Value::Null;
    let mismatch = post_upload(&app, &owner, "csv-account-replay", missing_original_account).await;
    mismatch.assert_status(409);
    assert!(
        mismatch.json()["message"]
            .as_str()
            .expect("message")
            .contains("financial_account_id")
    );
}
