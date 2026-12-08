use laravel::testing::prelude::*;

use std::str::FromStr;

use app::accounting::{CoaPreset, apply_coa_preset};
use app::ingestion::{
    ArtifactKind, CommitLinkage, CommitSource, CommitState, EnvelopeIngestionState, IngestionActor, IngestionService,
    IngestionTargetKind, ItemDedupeHashInput, ItemDirection, ItemIngestionState, JournalCommitStatus, NewArtifact,
    NewEnvelope, NewItem, RetentionState, ReviewState, SourceChannel, StorageBackend, item_dedupe_hash,
};
use app::models::WorkspaceRole;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::json;

async fn setup_workspace(slug: &str, currency: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Ingestion Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");

    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Ingestion Test Co', {slug}, {currency}, 'Asia/Manila', {user_id})"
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

async fn cash_account_id(workspace_id: Uuid) -> laravel::Result<Uuid> {
    db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = '10100'"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("missing cash account"))
}

async fn financial_account_id(workspace_id: Uuid, currency: &str) -> laravel::Result<Uuid> {
    let account_id = cash_account_id(workspace_id).await?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {account_id}, 'Operating Bank', 'bank', {currency})"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn draft_journal_id(workspace_id: Uuid, user_id: i64, entry_number: &str) -> laravel::Result<Uuid> {
    let cash_id = cash_account_id(workspace_id).await?;
    let revenue_id: Uuid = db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = '40100'"
    )
    .scalar()
    .await?
    .expect("revenue account");
    let header_id = str::uuid();
    db::query!(
        "INSERT INTO journal_headers (
             id, workspace_id, entry_number, entry_date, transaction_type, status, description,
             currency_code, created_by
         )
         VALUES ({header_id}, {workspace_id}, {entry_number}, DATE '2026-11-03', 'journal', 'draft',
                 'ingestion linkage test', 'PHP', {user_id})"
    )
    .insert()
    .await?;

    let line_one = str::uuid();
    let line_two = str::uuid();
    let amount = Decimal::from(100);
    let zero = Decimal::from(0);
    let one = Decimal::from(1);
    db::query!(
        "INSERT INTO journal_lines (
             id, workspace_id, journal_header_id, line_number, account_id,
             debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
         )
         VALUES
             ({line_one}, {workspace_id}, {header_id}, 1, {cash_id}, {amount}, {zero}, 'PHP', {one}, {amount}, {zero}),
             ({line_two}, {workspace_id}, {header_id}, 2, {revenue_id}, {zero}, {amount}, 'PHP', {one}, {zero}, {amount})"
    )
    .insert()
    .await?;
    Ok(header_id)
}

async fn statement_extraction_id(workspace_id: Uuid, user_id: i64) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let file_hash = sha(42);
    db::query!(
        "INSERT INTO statement_extractions (
             id, workspace_id, uploaded_by, file_sha256, filename, content_type, page_count, status, source
         )
         VALUES ({id}, {workspace_id}, {user_id}, {file_hash}, 'statement.pdf', 'application/pdf', 1, 'completed', 'vision')"
    )
    .insert()
    .await?;
    Ok(id)
}

fn sha(byte: u8) -> String {
    format!("{:064x}", byte)
}

fn envelope_input(workspace_id: Uuid, user_id: i64, key: &str) -> NewEnvelope {
    NewEnvelope::manual(
        workspace_id,
        SourceChannel::ManualCsv,
        IngestionTargetKind::LedgerTransactionCandidate,
        format!("manual://{key}"),
        format!("idem-{key}"),
        sha(1),
        Some(user_id),
    )
}

fn item_input(workspace_id: Uuid, envelope_id: Uuid) -> NewItem {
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
        currency_code: "PHP".into(),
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

#[derive(db::FromRow)]
struct ItemVersionRow {
    dedupe_hash: String,
    version: i32,
    envelope_version: i32,
}

#[derive(db::FromRow)]
struct ItemStateRow {
    review_state: String,
    commit_state: String,
}

#[test]
fn dedupe_hash_uses_domain_separated_components_and_canonical_amounts() {
    let workspace_id = str::uuid();
    let account_id = str::uuid();
    let date = Date::from_str("2026-11-03").unwrap();
    let amount = Decimal::from_str("5000.00000000").unwrap();
    let equivalent_amount = Decimal::from_str("5000.0").unwrap();

    let hash = |financial_account_id, amount: Decimal, strong_reference| {
        item_dedupe_hash(ItemDedupeHashInput {
            workspace_id,
            target_kind: "ledger_transaction_candidate",
            financial_account_id,
            transaction_date: date,
            amount,
            direction: "inflow",
            description_normalized: "client deposit",
            strong_reference,
        })
    };

    let base = hash(Some(account_id), amount.clone(), Some("bank-ref-1"));
    let equivalent_scale = hash(Some(account_id), equivalent_amount, Some("bank-ref-1"));
    assert_eq!(base, equivalent_scale);

    let null_reference = hash(Some(account_id), amount.clone(), None);
    let empty_reference = hash(Some(account_id), amount.clone(), Some(""));
    assert_ne!(null_reference, empty_reference);

    let null_account = hash(None, amount, Some("bank-ref-1"));
    assert_ne!(base, null_account);
    assert_ne!(base.len(), 0);
    assert_eq!(base.len(), 64);
}

#[laravel::test]
async fn ingestion_domain_enforces_lifecycle_validation_and_versioned_account_inheritance(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ingestion-domain", "PHP").await?;
    let fin_account_id = financial_account_id(ws_id, "PHP").await?;
    let journal_id = draft_journal_id(ws_id, user_id, "JE-ING-1").await?;

    let envelope = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "one"), actor(user_id)).await
    })
    .await?;
    assert_eq!(envelope.ingestion_state, "received");
    assert_eq!(envelope.envelope_version, 1);

    let item = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws_id, envelope.id), actor(user_id)).await
    })
    .await?;
    assert_eq!(item.ingestion_state, "normalized");
    assert_eq!(item.review_state, "unreviewed");
    assert_eq!(item.commit_state, "not_ready");
    assert_eq!(item.version, 1);
    let original_hash = item.dedupe_hash.clone();

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws_id, envelope.id, fin_account_id, actor(user_id)).await
    })
    .await?;

    let version_row: ItemVersionRow = db::query!(
        "SELECT i.dedupe_hash, i.version, e.envelope_version
         FROM ingestion_items i
         INNER JOIN ingestion_envelopes e ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
         WHERE i.workspace_id = {ws_id} AND i.id = {item.id}"
    )
    .select_one_as()
    .await?
    .expect("joined ingestion row");
    assert_ne!(original_hash, version_row.dedupe_hash);
    assert_eq!(version_row.version, 2);
    assert_eq!(version_row.envelope_version, 2);

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let actor = actor(user_id);
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            envelope.id,
            EnvelopeIngestionState::Normalizing,
            actor,
            None,
        )
        .await?;
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            envelope.id,
            EnvelopeIngestionState::Normalized,
            actor,
            None,
        )
        .await?;
        IngestionService::transition_item_ingestion_state(
            ws_id,
            item.id,
            ItemIngestionState::Quarantined,
            actor,
            Some("manual inspection".into()),
        )
        .await?;
        let quarantined_commit =
            IngestionService::transition_commit_state(ws_id, item.id, CommitState::ReadyToCommit, actor, None).await;
        assert!(quarantined_commit.is_err());

        IngestionService::transition_item_ingestion_state(ws_id, item.id, ItemIngestionState::Normalized, actor, None)
            .await?;

        IngestionService::transition_review_state(ws_id, item.id, ReviewState::NeedsReview, actor, None).await?;
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::Ready, actor, None).await?;
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::ProposalOpen, actor, None).await?;
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::StagingEffectApplied, actor, None)
            .await?;
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::ProposalOpen, actor, None).await?;

        IngestionService::transition_commit_state(ws_id, item.id, CommitState::ReadyToCommit, actor, None).await?;
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::CommitInProgress, actor, None).await?;
        IngestionService::record_commit_transition(
            ws_id,
            item.id,
            CommitState::JournalDraftCommitted,
            CommitLinkage::Journal {
                journal_id,
                status: JournalCommitStatus::Draft,
                entry_number: "JE-ING-1".into(),
                idempotency_key: Some("commit-ing-1".into()),
                source: CommitSource::StagedBridge,
            },
            actor,
            None,
        )
        .await?;
        db::query!(
            "UPDATE journal_headers
             SET status = 'posted', posted_at = now(), posted_by = {user_id}
             WHERE workspace_id = {ws_id} AND id = {journal_id}"
        )
        .update()
        .await?;
        IngestionService::record_commit_transition(
            ws_id,
            item.id,
            CommitState::JournalPostCommitted,
            CommitLinkage::Journal {
                journal_id,
                status: JournalCommitStatus::Posted,
                entry_number: "JE-ING-1".into(),
                idempotency_key: Some("commit-ing-1".into()),
                source: CommitSource::StagedBridge,
            },
            actor,
            None,
        )
        .await?;
        Ok(())
    })
    .await?;

    let states: ItemStateRow = db::query!(
        "SELECT review_state, commit_state FROM ingestion_items
         WHERE workspace_id = {ws_id} AND id = {item.id}"
    )
    .select_one_as()
    .await?
    .expect("item states");
    assert_eq!(states.review_state, "proposal_open");
    assert_eq!(states.commit_state, "journal_post_committed");

    let invalid_envelope = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            envelope.id,
            EnvelopeIngestionState::Normalizing,
            actor(user_id),
            None,
        )
        .await
    })
    .await;
    assert!(invalid_envelope.is_err());

    let invalid_commit = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::ReadyToCommit, actor(user_id), None)
            .await
    })
    .await;
    assert!(invalid_commit.is_err());

    let review_after_commit = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::NeedsReview, actor(user_id), None).await
    })
    .await;
    assert!(review_after_commit.is_err());

    let target_mutation = db::query!(
        "UPDATE ingestion_envelopes
         SET target_kind = 'reconciliation_statement_candidate'
         WHERE workspace_id = {ws_id} AND id = {envelope.id}"
    )
    .update()
    .await;
    assert!(
        target_mutation.is_err(),
        "target_kind must be immutable after envelope creation"
    );

    let committed_content_mutation = db::query!(
        "UPDATE ingestion_items
         SET description = 'mutated after commit'
         WHERE workspace_id = {ws_id} AND id = {item.id}"
    )
    .update()
    .await;
    assert!(
        committed_content_mutation.is_err(),
        "final committed row content must be immutable"
    );

    Ok(())
}

#[laravel::test]
async fn commit_not_applicable_reopen_requires_explicit_rejected_row_reopen(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ingestion-reopen", "PHP").await?;
    let envelope = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "reopen"), actor(user_id)).await
    })
    .await?;
    let item = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws_id, envelope.id), actor(user_id)).await
    })
    .await?;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let actor = actor(user_id);
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::ReadyToCommit, actor, None).await?;
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::CommitInProgress, actor, None).await?;
        let unlinked_outcome =
            IngestionService::transition_commit_state(ws_id, item.id, CommitState::JournalDraftCommitted, actor, None)
                .await;
        assert!(unlinked_outcome.is_err());
        IngestionService::record_commit_transition(
            ws_id,
            item.id,
            CommitState::CommitFailed,
            CommitLinkage::Failure {
                failure_reason: "period closed".into(),
            },
            actor,
            None,
        )
        .await?;
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::CommitInProgress, actor, None).await?;
        IngestionService::record_commit_transition(
            ws_id,
            item.id,
            CommitState::CommitFailed,
            CommitLinkage::Failure {
                failure_reason: "period still closed".into(),
            },
            actor,
            None,
        )
        .await?;
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::NotReady, actor, None).await?;
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::Rejected, actor, None).await?;
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::CommitNotApplicable, actor, None).await
    })
    .await?;

    let failure_reason: Option<String> = db::query!(
        "SELECT commit_failure_reason FROM ingestion_items
         WHERE workspace_id = {ws_id} AND id = {item.id}"
    )
    .scalar()
    .await?
    .expect("commit failure reason row");
    assert_eq!(failure_reason.as_deref(), Some("period still closed"));

    let direct_reopen = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(ws_id, item.id, CommitState::NotReady, actor(user_id), None).await
    })
    .await;
    assert!(direct_reopen.is_err());

    let direct_review_reopen = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_review_state(ws_id, item.id, ReviewState::Unreviewed, actor(user_id), None).await
    })
    .await;
    assert!(direct_review_reopen.is_err());

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::reopen_rejected_item(ws_id, item.id, actor(user_id), Some("user reopened row".into())).await
    })
    .await?;

    let states: ItemStateRow = db::query!(
        "SELECT review_state, commit_state FROM ingestion_items
         WHERE workspace_id = {ws_id} AND id = {item.id}"
    )
    .select_one_as()
    .await?
    .expect("item states");
    assert_eq!(states.review_state, "unreviewed");
    assert_eq!(states.commit_state, "not_ready");

    Ok(())
}

#[laravel::test]
async fn ingestion_item_validation_rejects_bad_amount_currency_bbox_and_payload(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ingestion-validation", "PHP").await?;
    let envelope = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "validation"), actor(user_id)).await
    })
    .await?;

    let mut wrong_sign = item_input(ws_id, envelope.id);
    wrong_sign.direction = ItemDirection::Outflow;
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(wrong_sign, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    let mut excessive_scale = item_input(ws_id, envelope.id);
    excessive_scale.amount = Decimal::from_str("1.000000001").unwrap();
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(excessive_scale, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    let mut wrong_currency = item_input(ws_id, envelope.id);
    wrong_currency.currency_code = "USD".into();
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(wrong_currency, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    let mut bad_bbox = item_input(ws_id, envelope.id);
    bad_bbox.bbox = Some(json!([330, 40, 300, 960]));
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(bad_bbox, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    let mut oversized_raw = item_input(ws_id, envelope.id);
    oversized_raw.raw_payload = Some(json!({ "blob": "x".repeat(70 * 1024) }));
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(oversized_raw, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    Ok(())
}

#[laravel::test]
async fn ingestion_schema_enforces_uniqueness_composite_fks_and_append_only_events(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_a, user_a) = setup_workspace("ingestion-schema-a", "PHP").await?;
    let (ws_b, user_b) = setup_workspace("ingestion-schema-b", "PHP").await?;
    let fin_b = financial_account_id(ws_b, "PHP").await?;

    let envelope_a = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_a, user_a, "schema-a"), actor(user_a)).await
    })
    .await?;
    let envelope_b = with_workspace_context(ws_b, Some(user_b), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_b, user_b, "schema-b"), actor(user_b)).await
    })
    .await?;

    for (privilege, expected) in [("SELECT", true), ("INSERT", true), ("UPDATE", false), ("DELETE", false)] {
        let actual: bool =
            db::query!("SELECT has_table_privilege('app_runtime', 'public.ingestion_events', {privilege})")
                .scalar()
                .await?
                .expect("privilege result");
        assert_eq!(actual, expected, "unexpected ingestion_events {privilege} grant");
    }

    let duplicate_envelope_id = str::uuid();
    let duplicate_hash = sha(2);
    let duplicate_correlation = str::uuid();
    let duplicate_idempotency = db::query!(
        "INSERT INTO ingestion_envelopes (
             id, workspace_id, source_channel, target_kind, source_key, ingestion_idempotency_key, payload_sha256, correlation_id
         )
         VALUES (
             {duplicate_envelope_id}, {ws_a}, 'manual_csv', 'ledger_transaction_candidate', 'manual://dup', 'idem-schema-a', {duplicate_hash}, {duplicate_correlation}
         )"
    )
    .insert()
    .await;
    let duplicate_idempotency_error = duplicate_idempotency.unwrap_err();
    assert!(
        db::is_unique_violation(&duplicate_idempotency_error),
        "{duplicate_idempotency_error}"
    );

    let cross_account_envelope_id = str::uuid();
    let cross_account_hash = sha(3);
    let cross_account_correlation = str::uuid();
    let cross_tenant_account = db::query!(
        "INSERT INTO ingestion_envelopes (
             id, workspace_id, source_channel, target_kind, financial_account_id, source_key,
             ingestion_idempotency_key, payload_sha256, correlation_id
         )
         VALUES (
             {cross_account_envelope_id}, {ws_a}, 'manual_csv', 'ledger_transaction_candidate', {fin_b}, 'manual://cross-account',
             'idem-cross-account', {cross_account_hash}, {cross_account_correlation}
         )"
    )
    .insert()
    .await;
    let cross_tenant_account_error = cross_tenant_account.unwrap_err();
    assert!(
        db::is_foreign_key_violation(&cross_tenant_account_error),
        "{cross_tenant_account_error}"
    );

    let cross_item_id = str::uuid();
    let cross_item_hash = sha(4);
    let cross_item_correlation = str::uuid();
    let cross_tenant_item = db::query!(
        "INSERT INTO ingestion_items (
             id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
             amount, currency_code, direction, dedupe_hash, correlation_id
         )
         VALUES (
             {cross_item_id}, {ws_a}, {envelope_b.id}, 0, DATE '2026-11-03', 'x', 'x',
             1, 'PHP', 'inflow', {cross_item_hash}, {cross_item_correlation}
         )"
    )
    .insert()
    .await;
    let cross_tenant_item_error = cross_tenant_item.unwrap_err();
    assert!(
        db::is_foreign_key_violation(&cross_tenant_item_error),
        "{cross_tenant_item_error}"
    );

    let extraction_id = statement_extraction_id(ws_a, user_a).await?;
    let first_extraction_envelope = str::uuid();
    let first_extraction_key = "extract-a";
    let first_extraction_idem = "idem-extract-a";
    let extraction_hash = sha(5);
    let extraction_correlation = str::uuid();
    db::query!(
        "INSERT INTO ingestion_envelopes (
             id, workspace_id, source_channel, target_kind, source_extraction_id, source_key,
             ingestion_idempotency_key, payload_sha256, correlation_id
         )
         VALUES (
             {first_extraction_envelope}, {ws_a}, 'pdf_statement', 'reconciliation_statement_candidate', {extraction_id}, {first_extraction_key},
             {first_extraction_idem}, {extraction_hash}, {extraction_correlation}
         )"
    )
    .insert()
    .await?;

    let second_extraction_envelope = str::uuid();
    let second_extraction_key = "extract-b";
    let second_extraction_idem = "idem-extract-b";
    let duplicate_extraction = db::query!(
        "INSERT INTO ingestion_envelopes (
             id, workspace_id, source_channel, target_kind, source_extraction_id, source_key,
             ingestion_idempotency_key, payload_sha256, correlation_id
         )
         VALUES (
             {second_extraction_envelope}, {ws_a}, 'pdf_statement', 'reconciliation_statement_candidate', {extraction_id}, {second_extraction_key},
             {second_extraction_idem}, {extraction_hash}, {extraction_correlation}
         )"
    )
    .insert()
    .await;
    let duplicate_extraction_error = duplicate_extraction.unwrap_err();
    assert!(
        db::is_unique_violation(&duplicate_extraction_error),
        "{duplicate_extraction_error}"
    );
    let duplicate_extraction_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_envelopes
         WHERE workspace_id = {ws_a} AND source_extraction_id = {extraction_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(duplicate_extraction_count, 1);

    let cross_workspace_item = with_workspace_context(ws_b, Some(user_b), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws_b, envelope_a.id), actor(user_b)).await
    })
    .await;
    assert!(cross_workspace_item.is_err());

    let event_id: Uuid = db::query!(
        "SELECT id FROM ingestion_events
         WHERE workspace_id = {ws_a} AND envelope_id = {envelope_a.id}
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("ingestion event");

    let update_result = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE ingestion_events SET reason = 'mutation' WHERE id = {event_id}")
            .update()
            .await?;
        Ok(())
    })
    .await;
    assert!(
        update_result.is_err(),
        "ingestion_events must reject UPDATE for app_runtime"
    );

    let delete_result = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("DELETE FROM ingestion_events WHERE id = {event_id}")
            .delete()
            .await?;
        Ok(())
    })
    .await;
    assert!(
        delete_result.is_err(),
        "ingestion_events must reject DELETE for app_runtime"
    );

    Ok(())
}

#[laravel::test]
async fn ingestion_artifacts_validate_storage_shape_and_record_provenance(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ingestion-artifacts", "PHP").await?;
    let envelope = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "artifact"), actor(user_id)).await
    })
    .await?;

    let data = b"pdf bytes".to_vec();
    let artifact_input = NewArtifact {
        workspace_id: ws_id,
        envelope_id: envelope.id,
        artifact_kind: ArtifactKind::OriginalUpload,
        storage_backend: StorageBackend::PostgresBytea,
        storage_key: None,
        data: Some(data.clone()),
        sha256: "d1cb546b102fab8362de413fdacc187b05be10df72b72db3b3e50b4953f6a555".into(),
        content_type: "application/pdf".into(),
        byte_size: data.len() as i64,
        page_index: None,
        renderer_name: Some("poppler".into()),
        renderer_version: Some("24.x".into()),
        normalized_transform: Some(json!({ "dpi": 144 })),
        retention_state: RetentionState::Transient,
        expires_at: None,
    };

    let artifact = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_artifact(artifact_input, actor(user_id)).await
    })
    .await?;
    assert_eq!(artifact.artifact_kind, "original_upload");
    assert_eq!(artifact.retention_state, "transient");
    assert_eq!(artifact.byte_size, data.len() as i64);

    let mut invalid = NewArtifact {
        workspace_id: ws_id,
        envelope_id: envelope.id,
        artifact_kind: ArtifactKind::RenderedPage,
        storage_backend: StorageBackend::PostgresBytea,
        storage_key: None,
        data: Some(data),
        sha256: sha(10),
        content_type: "image/png".into(),
        byte_size: 999,
        page_index: Some(0),
        renderer_name: None,
        renderer_version: None,
        normalized_transform: None,
        retention_state: RetentionState::Retained,
        expires_at: None,
    };
    let invalid_attempt = invalid.clone();
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_artifact(invalid_attempt, actor(user_id)).await
    })
    .await;
    assert!(result.is_err());

    invalid.storage_backend = StorageBackend::ExternalKey;
    invalid.data = None;
    invalid.byte_size = 0;
    invalid.storage_key = Some("r2/rendered/page.png".into());
    let external = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_artifact(invalid, actor(user_id)).await
    })
    .await?;
    assert_eq!(external.storage_backend, "external_key");
    assert_eq!(external.storage_key.as_deref(), Some("r2/rendered/page.png"));

    let event_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND envelope_id = {envelope.id} AND axis = 'artifact'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(event_count, 2);

    Ok(())
}

#[laravel::test]
async fn superseding_an_envelope_propagates_terminal_ingestion_state_to_items(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ingestion-supersede", "PHP").await?;
    let original = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "supersede-original"), actor(user_id)).await
    })
    .await?;
    let replacement = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(envelope_input(ws_id, user_id, "supersede-replacement"), actor(user_id)).await
    })
    .await?;
    let item = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(item_input(ws_id, original.id), actor(user_id)).await
    })
    .await?;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let actor = actor(user_id);
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            original.id,
            EnvelopeIngestionState::Normalizing,
            actor,
            None,
        )
        .await?;
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            original.id,
            EnvelopeIngestionState::Normalized,
            actor,
            None,
        )
        .await?;
        IngestionService::supersede_envelope(
            ws_id,
            original.id,
            replacement.id,
            actor,
            Some("replaced upload".into()),
        )
        .await
    })
    .await?;

    let item_state: String = db::query!(
        "SELECT ingestion_state FROM ingestion_items
         WHERE workspace_id = {ws_id} AND id = {item.id}"
    )
    .scalar()
    .await?
    .expect("item ingestion state");
    let superseded_by: Option<Uuid> = db::query!(
        "SELECT superseded_by FROM ingestion_envelopes
         WHERE workspace_id = {ws_id} AND id = {original.id}"
    )
    .scalar()
    .await?
    .expect("envelope supersession row");
    assert_eq!(item_state, "superseded");
    assert_eq!(superseded_by, Some(replacement.id));

    let item_events: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id}
           AND item_id = {item.id}
           AND axis = 'item_ingestion'
           AND next_state = 'superseded'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(item_events, 1);

    Ok(())
}
