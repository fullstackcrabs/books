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

async fn test_database_url() -> laravel::Result<String> {
    let database: String = db::query!("SELECT current_database() AS name")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("current database missing"))?;
    let base_url = std::env::var("DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .or_else(|| {
            std::fs::read_to_string(".env").ok().and_then(|env| {
                env.lines()
                    .find_map(|line| line.strip_prefix("DATABASE_URL=").map(str::to_string))
            })
        })
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL missing"))?;
    let prefix = base_url
        .rsplit_once('/')
        .map(|(prefix, _)| prefix)
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL must include a database path"))?;
    Ok(format!("{prefix}/{database}"))
}

async fn raw_test_connection() -> laravel::Result<laravel::db::sqlx::postgres::PgConnection> {
    use laravel::db::sqlx::{Connection as SqlxConnection, postgres::PgConnection};

    let url = test_database_url().await?;
    PgConnection::connect(&url)
        .await
        .map_err(|error| sqlx_failure("connect raw test database", error))
}

async fn setup_committed_lock_fixture(slug: &str) -> laravel::Result<(Uuid, i64, Uuid, Uuid, Uuid, Uuid)> {
    use laravel::db::sqlx::query;

    let mut connection = raw_test_connection().await?;
    let user_id: i64 = laravel::db::sqlx::query_scalar(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Currency Scope Tester', $1, 'password', now(), now())
         RETURNING id",
    )
    .bind(format!("{slug}@example.test"))
    .fetch_one(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert lock fixture user", error))?;

    let ws = str::uuid();
    query(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ($1, 'Currency Scope Test Co', $2, 'PHP', 'Asia/Manila', $3)",
    )
    .bind(ws)
    .bind(slug)
    .bind(user_id)
    .execute(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert lock fixture workspace", error))?;

    let mut ledger_accounts = Vec::new();
    for account_number in ["10100", "10200", "11000"] {
        let account_id = str::uuid();
        query(
            "INSERT INTO accounts (
                 id, workspace_id, account_number, name, account_type, normal_balance, currency_code
             ) VALUES ($1, $2, $3, 'Lock Fixture Account', 'asset', 'debit', 'PHP')",
        )
        .bind(account_id)
        .bind(ws)
        .bind(account_number)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert lock fixture ledger account", error))?;
        ledger_accounts.push(account_id);
    }

    let mut financial_accounts = Vec::new();
    for (index, currency) in ["PHP", "PHP", "USD"].into_iter().enumerate() {
        let financial_account_id = str::uuid();
        let name = format!("Lock Fixture Bank {index}");
        query(
            "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
             VALUES ($1, $2, $3, $4, 'bank', $5)",
        )
        .bind(financial_account_id)
        .bind(ws)
        .bind(ledger_accounts[index])
        .bind(name)
        .bind(currency)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert lock fixture financial account", error))?;
        financial_accounts.push(financial_account_id);
    }

    let envelope_id = str::uuid();
    let envelope_correlation_id = str::uuid();
    let source_key = format!("manual://{slug}");
    let idempotency_key = format!("idem-{slug}");
    query(
        "INSERT INTO ingestion_envelopes (
             id, workspace_id, source_channel, target_kind, financial_account_id, source_key,
             ingestion_idempotency_key, payload_sha256, ingestion_state, created_by, correlation_id
         ) VALUES (
             $1, $2, 'manual_csv', 'ledger_transaction_candidate', $3, $4,
             $5, '0000000000000000000000000000000000000000000000000000000000000029', 'received', $6, $7
         )",
    )
    .bind(envelope_id)
    .bind(ws)
    .bind(financial_accounts[0])
    .bind(source_key)
    .bind(idempotency_key)
    .bind(user_id)
    .bind(envelope_correlation_id)
    .execute(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert lock fixture envelope", error))?;
    query("UPDATE ingestion_envelopes SET ingestion_state = 'normalizing' WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(envelope_id)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("normalize lock fixture envelope", error))?;

    for row_index in 0..12 {
        let item_id = str::uuid();
        let item_correlation_id = str::uuid();
        let dedupe_hash = format!("{:064x}", row_index + 1);
        query(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, dedupe_hash, created_by, correlation_id
             ) VALUES (
                 $1, $2, $3, $4, '2026-11-03', 'Client deposit', 'client deposit',
                 5000.00000000, 'PHP', 'inflow', $5, $6, $7
             )",
        )
        .bind(item_id)
        .bind(ws)
        .bind(envelope_id)
        .bind(row_index)
        .bind(dedupe_hash)
        .bind(user_id)
        .bind(item_correlation_id)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert lock fixture item", error))?;
    }

    query("UPDATE ingestion_envelopes SET ingestion_state = 'normalized' WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(envelope_id)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("finish lock fixture envelope", error))?;
    let item_id: Uuid = laravel::db::sqlx::query_scalar(
        "SELECT id FROM ingestion_items WHERE workspace_id = $1 AND envelope_id = $2 ORDER BY id LIMIT 1",
    )
    .bind(ws)
    .bind(envelope_id)
    .fetch_one(&mut connection)
    .await
    .map_err(|error| sqlx_failure("read lock fixture item", error))?;

    Ok((
        ws,
        user_id,
        envelope_id,
        item_id,
        financial_accounts[1],
        financial_accounts[2],
    ))
}

fn sqlx_failure(context: &str, error: laravel::db::sqlx::Error) -> laravel::Error {
    laravel::Error::msg(format!("{context}: {error}"))
}

async fn lock_order_probe(
    ws: Uuid,
    user_id: i64,
    envelope_id: Uuid,
    item_id: Uuid,
    correction_account: Uuid,
    readiness_locks_first: bool,
    expect_currency_mismatch: bool,
) -> laravel::Result<()> {
    use laravel::db::sqlx::{Connection as SqlxConnection, PgConnection};
    use tokio::sync::oneshot;
    use tokio::time::{Duration, sleep};

    let url = test_database_url().await?;
    let mut correction_connection = PgConnection::connect(&url)
        .await
        .map_err(|error| sqlx_failure("connect correction", error))?;
    let mut readiness_connection = PgConnection::connect(&url)
        .await
        .map_err(|error| sqlx_failure("connect readiness", error))?;
    laravel::db::sqlx::query("SET application_name = 'correction_lock_probe'")
        .execute(&mut correction_connection)
        .await
        .map_err(|error| sqlx_failure("name correction connection", error))?;
    laravel::db::sqlx::query("SET application_name = 'readiness_lock_probe'")
        .execute(&mut readiness_connection)
        .await
        .map_err(|error| sqlx_failure("name readiness connection", error))?;
    let (envelope_locked_tx, envelope_locked_rx) = oneshot::channel::<()>();
    let (item_locked_tx, item_locked_rx) = oneshot::channel::<()>();
    let mut envelope_locked_rx = Some(envelope_locked_rx);
    let mut item_locked_rx = Some(item_locked_rx);

    let correction = async move {
        if readiness_locks_first {
            item_locked_rx
                .take()
                .expect("item lock receiver")
                .await
                .map_err(|_| laravel::Error::msg("readiness did not lock the item"))?;
        }
        laravel::db::sqlx::query("BEGIN")
            .execute(&mut correction_connection)
            .await
            .map_err(|error| sqlx_failure("begin correction", error))?;
        let envelope_lock = laravel::db::sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM ingestion_envelopes WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(envelope_id)
        .fetch_one(&mut correction_connection)
        .await;
        if let Err(error) = envelope_lock {
            let _ = laravel::db::sqlx::query("ROLLBACK")
                .execute(&mut correction_connection)
                .await;
            return Err(sqlx_failure("correction envelope lock", error));
        }
        let _ = envelope_locked_tx.send(());
        if !readiness_locks_first {
            item_locked_rx
                .take()
                .expect("item lock receiver")
                .await
                .map_err(|_| laravel::Error::msg("readiness did not lock the item"))?;
        }
        let account_lock = laravel::db::sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM financial_accounts WHERE workspace_id = $1 AND id = $2 FOR NO KEY UPDATE",
        )
        .bind(ws)
        .bind(correction_account)
        .fetch_one(&mut correction_connection)
        .await;
        if let Err(error) = account_lock {
            let _ = laravel::db::sqlx::query("ROLLBACK")
                .execute(&mut correction_connection)
                .await;
            return Err(sqlx_failure("correction account lock", error));
        }
        let item_lock = laravel::db::sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM ingestion_items WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(item_id)
        .fetch_one(&mut correction_connection)
        .await;
        let correction_result = match item_lock {
            Ok(_) => laravel::db::sqlx::query_scalar::<_, Uuid>(
                "UPDATE ingestion_envelopes
                     SET financial_account_id = $3
                     WHERE workspace_id = $1 AND id = $2
                     RETURNING id",
            )
            .bind(ws)
            .bind(envelope_id)
            .bind(correction_account)
            .fetch_one(&mut correction_connection)
            .await
            .map(|_| ())
            .map_err(|error| sqlx_failure("correction account update", error)),
            Err(error) => Err(sqlx_failure("correction item lock", error)),
        };
        match correction_result {
            Ok(()) => laravel::db::sqlx::query("COMMIT")
                .execute(&mut correction_connection)
                .await
                .map_err(|error| sqlx_failure("commit correction", error))?,
            Err(error) => {
                let _ = laravel::db::sqlx::query("ROLLBACK")
                    .execute(&mut correction_connection)
                    .await;
                return Err(error);
            }
        };
        Ok(())
    };

    let readiness = async move {
        if !readiness_locks_first {
            envelope_locked_rx
                .take()
                .expect("envelope lock receiver")
                .await
                .map_err(|_| laravel::Error::msg("correction did not lock the envelope"))?;
        }
        laravel::db::sqlx::query("BEGIN")
            .execute(&mut readiness_connection)
            .await
            .map_err(|error| sqlx_failure("begin readiness", error))?;
        let item_lock = laravel::db::sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM ingestion_items WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(item_id)
        .fetch_one(&mut readiness_connection)
        .await;
        if let Err(error) = item_lock {
            let _ = laravel::db::sqlx::query("ROLLBACK")
                .execute(&mut readiness_connection)
                .await;
            return Err(sqlx_failure("readiness item lock", error));
        }
        let _ = item_locked_tx.send(());
        if readiness_locks_first {
            envelope_locked_rx
                .take()
                .expect("envelope lock receiver")
                .await
                .map_err(|_| laravel::Error::msg("correction did not lock the envelope"))?;
        }
        let mut correction_is_waiting = false;
        for _ in 0..100 {
            correction_is_waiting = laravel::db::sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
                     SELECT 1
                       FROM pg_stat_activity
                      WHERE application_name = 'correction_lock_probe'
                        AND wait_event_type = 'Lock'
                 )",
            )
            .fetch_one(&mut readiness_connection)
            .await
            .map_err(|error| sqlx_failure("inspect correction lock wait", error))?;
            if correction_is_waiting {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        if !correction_is_waiting {
            let _ = laravel::db::sqlx::query("ROLLBACK")
                .execute(&mut readiness_connection)
                .await;
            return Err(laravel::Error::msg(
                "correction transaction did not reach the item lock wait required by the deadlock probe",
            ));
        }
        let readiness_update = laravel::db::sqlx::query_scalar::<_, Uuid>(
            "UPDATE ingestion_items
             SET commit_state = 'ready_to_commit'
             WHERE workspace_id = $1 AND id = $2
             RETURNING id",
        )
        .bind(ws)
        .bind(item_id)
        .fetch_one(&mut readiness_connection)
        .await;
        match readiness_update {
            Ok(_) => laravel::db::sqlx::query("COMMIT")
                .execute(&mut readiness_connection)
                .await
                .map_err(|error| sqlx_failure("commit readiness", error))?,
            Err(error) => {
                let _ = laravel::db::sqlx::query("ROLLBACK")
                    .execute(&mut readiness_connection)
                    .await;
                return Err(sqlx_failure("commit readiness update", error));
            }
        };
        Ok(())
    };

    let (correction, readiness) = tokio::join!(correction, readiness);
    if expect_currency_mismatch {
        let error = correction.expect_err("currency-mismatched correction must fail closed");
        assert!(
            error.to_string().contains("ingestion_item_currency_scope_mismatch"),
            "unexpected correction failure: {error}"
        );
    } else {
        correction?;
    }
    readiness?;
    let mut verification_connection = PgConnection::connect(&url)
        .await
        .map_err(|error| sqlx_failure("connect verification", error))?;
    let scoped_currency: String = laravel::db::sqlx::query_scalar(
        "SELECT account.currency_code
         FROM ingestion_envelopes envelope
         JOIN financial_accounts account
           ON account.workspace_id = envelope.workspace_id
          AND account.id = envelope.financial_account_id
         WHERE envelope.workspace_id = $1 AND envelope.id = $2",
    )
    .bind(ws)
    .bind(envelope_id)
    .fetch_one(&mut verification_connection)
    .await
    .map_err(|error| sqlx_failure("read final correction scope", error))?;
    assert_eq!(scoped_currency, "PHP");
    laravel::db::sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws)
        .execute(&mut verification_connection)
        .await
        .map_err(|error| sqlx_failure("clean up lock fixture workspace", error))?;
    laravel::db::sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&mut verification_connection)
        .await
        .map_err(|error| sqlx_failure("clean up lock fixture user", error))?;
    Ok(())
}

#[laravel::test]
async fn account_correction_and_commit_readiness_lock_order_cannot_deadlock(_app: Application) -> laravel::Result<()> {
    for iteration in 0..3 {
        let (ws, user_id, envelope_id, item_id, correction_account, _mismatched_account) =
            setup_committed_lock_fixture(&format!("lock-readiness-first-{iteration}-{}", str::uuid())).await?;
        lock_order_probe(ws, user_id, envelope_id, item_id, correction_account, true, false).await?;
        if iteration == 0 {
            let (ws, user_id, envelope_id, item_id, _correction_account, mismatched_account) =
                setup_committed_lock_fixture(&format!("lock-mismatch-first-{iteration}-{}", str::uuid())).await?;
            lock_order_probe(ws, user_id, envelope_id, item_id, mismatched_account, true, true).await?;
        }
    }
    for iteration in 0..3 {
        let (ws, user_id, envelope_id, item_id, correction_account, _mismatched_account) =
            setup_committed_lock_fixture(&format!("lock-correction-first-{iteration}-{}", str::uuid())).await?;
        lock_order_probe(ws, user_id, envelope_id, item_id, correction_account, false, false).await?;
        if iteration == 0 {
            let (ws, user_id, envelope_id, item_id, _correction_account, mismatched_account) =
                setup_committed_lock_fixture(&format!("lock-mismatch-second-{iteration}-{}", str::uuid())).await?;
            lock_order_probe(ws, user_id, envelope_id, item_id, mismatched_account, false, true).await?;
        }
    }
    Ok(())
}
