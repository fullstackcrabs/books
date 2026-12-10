use app::accounting::{CoaPreset, apply_coa_preset};
use app::ingestion::{
    IngestionActor, IngestionService, IngestionTargetKind, ItemDirection, NewEnvelope, NewItem, SourceChannel,
};
use app::models::WorkspaceRole;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::json;
use std::str::FromStr;

async fn setup_workspace(slug: &str, currency: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Currency Scope Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");

    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Currency Scope Test Co', {slug}, {currency}, 'Asia/Manila', {user_id})"
    )
    .insert()
    .await?;
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {user_id}, 'owner')"
    )
    .insert()
    .await?;
    apply_coa_preset(ws_id, currency, CoaPreset::PhilippinesSmb).await?;
    Ok((ws_id, user_id))
}

async fn financial_account(
    workspace_id: Uuid,
    user_id: i64,
    currency: &str,
    account_number: &str,
) -> laravel::Result<Uuid> {
    let account_number = account_number.to_string();
    let ledger_account: Uuid =
        with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("ledger account missing"))
        })
        .await?;
    let id = str::uuid();
    let currency = currency.to_string();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
             VALUES ({id}, {workspace_id}, {ledger_account}, 'Currency Scope Bank', 'bank', {currency})"
        )
        .insert()
        .await
    })
    .await?;
    Ok(id)
}

fn envelope_input(workspace_id: Uuid, user_id: i64, key: &str) -> NewEnvelope {
    NewEnvelope::manual(
        workspace_id,
        SourceChannel::ManualCsv,
        IngestionTargetKind::LedgerTransactionCandidate,
        format!("manual://{key}"),
        format!("idem-{key}"),
        format!("{:064x}", 41),
        Some(user_id),
    )
}

fn item_input(workspace_id: Uuid, envelope_id: Uuid, currency: &str) -> NewItem {
    NewItem {
        workspace_id,
        envelope_id,
        row_index: 0,
        external_line_id: Some("line-1".into()),
        transaction_date: Date::from_str("2026-11-03").unwrap(),
        description: "Client deposit".into(),
        description_normalized: "client deposit".into(),
        reference: Some("REF-1".into()),
        reference_normalized: Some("ref1".into()),
        strong_reference: Some("bank-ref-1".into()),
        amount: Decimal::from_str("5000.00000000").unwrap(),
        currency_code: currency.to_string(),
        direction: ItemDirection::Inflow,
        payee_name: Some("Client".into()),
        payee_normalized: Some("client".into()),
        confidence: Some(Decimal::from_str("0.95").unwrap()),
        extraction_id: None,
        page: Some(0),
        bbox: Some(json!([300, 40, 330, 960])),
        duplicate_metadata: json!({}),
        raw_payload: Some(json!({ "source": "csv" })),
    }
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

#[laravel::test]
async fn manual_envelope_and_item_currency_scope_are_database_enforced(_app: Application) -> laravel::Result<()> {
    let (ws, user_id) = setup_workspace("ingestion-currency-scope", "PHP").await?;
    let php_account = financial_account(ws, user_id, "PHP", "10200").await?;
    let usd_account = financial_account(ws, user_id, "USD", "10100").await?;
    let (other_ws, other_user_id) = setup_workspace("ingestion-currency-scope-other", "PHP").await?;
    let other_workspace_account = financial_account(other_ws, other_user_id, "USD", "10200").await?;

    let envelope = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws, user_id, "currency-scope"), actor(user_id)).await
    })
    .await?;
    let item = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws, envelope.id, "PHP"), actor(user_id)).await
    })
    .await?;

    let item_currency_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items
             SET currency_code = 'USD'
             WHERE workspace_id = {ws} AND id = {item.id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        item_currency_update
            .expect_err("mixed item currencies must fail against null-scope workspace currency")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    let mixed_item_id = str::uuid();
    let mixed_correlation_id = str::uuid();
    let mixed_item_insert = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, external_line_id, transaction_date,
                 description, description_normalized, reference, reference_normalized, strong_reference,
                 amount, currency_code, direction, payee_name, payee_normalized, confidence,
                 extraction_id, page, bbox, dedupe_hash, duplicate_metadata, raw_payload,
                 created_by, correlation_id
             )
             SELECT {mixed_item_id}, workspace_id, envelope_id, 1, external_line_id, transaction_date,
                 description, description_normalized, reference, reference_normalized, strong_reference,
                 amount, 'USD', direction, payee_name, payee_normalized, confidence,
                 extraction_id, page, bbox, dedupe_hash, duplicate_metadata, raw_payload,
                 created_by, {mixed_correlation_id}
             FROM ingestion_items
             WHERE workspace_id = {ws} AND id = {item.id}"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        mixed_item_insert
            .expect_err("mixed-currency item insertion must fail at the database layer")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    let workspace_currency_update =
        with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE workspaces
             SET functional_currency = 'USD'
             WHERE id = {ws}"
            )
            .update()
            .await
        })
        .await;
    assert!(
        workspace_currency_update
            .expect_err("workspace currency mutation must reject mismatched null-scope ingestion items")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws, envelope.id, php_account, actor(user_id)).await
    })
    .await?;

    let mismatched_account_update =
        with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE ingestion_envelopes
             SET financial_account_id = {usd_account}
             WHERE workspace_id = {ws} AND id = {envelope.id}"
            )
            .update()
            .await
        })
        .await;
    assert!(
        mismatched_account_update
            .expect_err("manual envelope account mutation must reject item currency mismatch")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET financial_account_id = NULL
             WHERE workspace_id = {ws} AND id = {envelope.id}"
        )
        .update()
        .await
    })
    .await?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws, envelope.id, php_account, actor(user_id)).await
    })
    .await?;

    let account_currency_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE financial_accounts
             SET currency_code = 'USD'
             WHERE workspace_id = {ws} AND id = {php_account}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        account_currency_update
            .expect_err("linked financial-account currency mutation must reject ingestion mismatch")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    let cross_workspace_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET financial_account_id = {other_workspace_account}
             WHERE workspace_id = {ws} AND id = {envelope.id}"
        )
        .update()
        .await
    })
    .await;
    let cross_workspace_error = cross_workspace_update.unwrap_err();
    assert!(
        db::is_foreign_key_violation(&cross_workspace_error),
        "cross-workspace financial-account scope must fail the composite foreign key: {cross_workspace_error}"
    );

    let target_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET target_kind = 'reconciliation_statement_candidate'
             WHERE workspace_id = {ws} AND id = {envelope.id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        target_update
            .expect_err("target kind must remain immutable")
            .to_string()
            .contains("ingestion envelope target_kind is immutable")
    );

    Ok(())
}

#[laravel::test]
async fn null_account_scope_uses_workspace_currency_for_mismatch_checks(_app: Application) -> laravel::Result<()> {
    let (ws, user_id) = setup_workspace("ingestion-null-currency-scope", "PHP").await?;
    let usd_account = financial_account(ws, user_id, "USD", "10200").await?;
    let envelope = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws, user_id, "null-currency-scope"), actor(user_id)).await
    })
    .await?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws, envelope.id, usd_account, actor(user_id)).await
    })
    .await?;
    let item = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws, envelope.id, "USD"), actor(user_id)).await
    })
    .await?;
    assert_eq!(item.currency_code, "USD");

    let null_transition = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET financial_account_id = NULL
             WHERE workspace_id = {ws} AND id = {envelope.id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        null_transition
            .expect_err(
                "null account scope must use workspace functional currency rather than becoming currency-agnostic"
            )
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );
    Ok(())
}
