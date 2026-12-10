use laravel::testing::prelude::*;

use std::str::FromStr;

use app::accounting::{CoaPreset, apply_coa_preset};
use app::ingestion::{
    IngestionActor, IngestionService, IngestionTargetKind, ItemDirection, NewEnvelope, NewItem, ReviewState,
    SourceChannel,
};
use app::models::WorkspaceRole;
use app::proposals::{
    AgentProvenance, ApprovalRequestInput, NewProposalInput, ProposalActionFamily, ProposalEffectInput,
    ProposalService, ReviewRoute, ReviseProposalInput, SubmitProposalInput, approval_request_hash,
    canonical_approval_request_json, canonical_json, proposal_base_state_hash, proposal_payload_hash,
};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::json;

async fn setup_workspace(slug: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Proposal Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");
    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Proposal Test Co', {slug}, 'PHP', 'Asia/Manila', {user_id})"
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
    apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    Ok((ws_id, user_id))
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

async fn expense_account_id(workspace_id: Uuid) -> laravel::Result<Uuid> {
    db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_type = 'expense' LIMIT 1")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing expense account"))
}

async fn bank_financial_account(workspace_id: Uuid) -> laravel::Result<Uuid> {
    let account_number = "10100".to_string();
    let ledger_account: Option<Uuid> =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}")
            .scalar()
            .await?;
    let ledger_account = ledger_account.ok_or_else(|| laravel::Error::msg("missing bank ledger account"))?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {ledger_account}, 'Proposal Bank', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn party_id(workspace_id: Uuid, name: &str) -> laravel::Result<Uuid> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type)
         VALUES ({id}, {workspace_id}, {name}, 'vendor')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn create_item(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<(Uuid, Uuid)> {
    let source_key = format!("manual://{key}");
    let idempotency_key = format!("idem-{key}");
    let payload_hash = format!("{:064x}", key.len());
    let envelope = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(
            NewEnvelope::manual(
                workspace_id,
                SourceChannel::ManualCsv,
                IngestionTargetKind::LedgerTransactionCandidate,
                source_key,
                idempotency_key,
                payload_hash,
                Some(user_id),
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let envelope_id_for_item = envelope.id;
    let item = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(
            NewItem {
                workspace_id,
                envelope_id: envelope_id_for_item,
                row_index: 0,
                external_line_id: Some(key.into()),
                transaction_date: Date::from_str("2026-11-03").unwrap(),
                description: "HILLTOP FUEL".into(),
                description_normalized: "hilltop fuel".into(),
                reference: Some("REF-1".into()),
                reference_normalized: Some("ref1".into()),
                strong_reference: Some(format!("bank-{key}")),
                amount: Decimal::from_str("-54.20000000").unwrap(),
                currency_code: "PHP".into(),
                direction: ItemDirection::Outflow,
                payee_name: Some("Hilltop".into()),
                payee_normalized: Some("hilltop".into()),
                confidence: None,
                extraction_id: None,
                page: None,
                bbox: None,
                duplicate_metadata: json!({}),
                raw_payload: None,
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    Ok((envelope.id, item.id))
}

fn category_effect(item_id: Uuid, account_id: Uuid) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AssignCategory,
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: Vec::new(),
        review_route: None,
    }
}

fn tag_effect(item_id: Uuid, tag: &str) -> ProposalEffectInput {
    tag_set_effect(item_id, &[tag])
}

fn tag_set_effect(item_id: Uuid, tags: &[&str]) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AddTag,
        target_account_id: None,
        target_party_id: None,
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        review_route: None,
    }
}

fn proposal_input(workspace_id: Uuid, key: &str, effects: Vec<ProposalEffectInput>) -> NewProposalInput {
    NewProposalInput {
        workspace_id,
        proposal_type: "staged_row_effects".into(),
        idempotency_key: key.into(),
        effects,
        agent_provenance: None,
        rule_version_id: None,
        simulation_id: None,
    }
}

#[test]
fn canonical_proposal_json_and_hashes_are_sorted_exact_and_float_free() -> laravel::Result<()> {
    let canonical = canonical_json(&json!({
        "z": "é",
        "a": [2, true, null],
        "nested": {"b": "x", "a": "y"}
    }))?;
    assert_eq!(canonical, r#"{"a":[2,true,null],"nested":{"a":"y","b":"x"},"z":"é"}"#);
    assert!(canonical_json(&json!({"float": 1.25})).is_err());

    let payload_hash = proposal_payload_hash(&canonical);
    let base_hash = proposal_base_state_hash(&canonical);
    assert_eq!(payload_hash.len(), 64);
    assert_eq!(base_hash.len(), 64);
    assert_ne!(payload_hash, base_hash);

    let proposal_id = str::uuid();
    let version_id = str::uuid();
    let selected_id = str::uuid();
    let nonce = str::uuid();
    let request = ApprovalRequestInput {
        workspace_id: str::uuid(),
        proposal_id,
        payload_version_id: version_id,
        payload_sha256: payload_hash.clone(),
        base_state_sha256: base_hash.clone(),
        nonce,
        selected_proposal_item_ids: vec![selected_id],
        idempotency_key: "approval-key".into(),
    };
    let canonical_request = canonical_approval_request_json(&request)?;
    assert!(canonical_request.contains("books.proposal.approval_request.v1"));
    assert_ne!(approval_request_hash(&canonical_request), payload_hash);
    Ok(())
}

#[laravel::test]
async fn draft_revision_submission_freeze_nonce_expiry_and_idempotent_replay(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-lifecycle").await?;
    let (_, item_id) = create_item(ws_id, user_id, "lifecycle").await?;
    let account_id = expense_account_id(ws_id).await?;

    let created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_id, "create-lifecycle", vec![category_effect(item_id, account_id)]),
            actor(user_id),
        )
        .await
    })
    .await?;
    assert_eq!(created.status, "draft");
    assert_eq!(created.version_number, 1);
    assert!(!created.idempotent_replay);

    let replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_id, "create-lifecycle", vec![category_effect(item_id, account_id)]),
            actor(user_id),
        )
        .await
    })
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay, created.clone().tap_replayed());

    let conflicting = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_id, "create-lifecycle", vec![tag_effect(item_id, "vehicle")]),
            actor(user_id),
        )
        .await
    })
    .await;
    assert!(conflicting.is_err());
    assert!(
        conflicting
            .unwrap_err()
            .to_string()
            .contains("proposal_idempotency_conflict")
    );

    let revised = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(
            ReviseProposalInput {
                workspace_id: ws_id,
                proposal_id: created.proposal_id,
                idempotency_key: "revise-lifecycle".into(),
                effects: vec![tag_set_effect(
                    item_id,
                    &["  Vehicle   Expense ", "zulu", "Alpha", "alpha"],
                )],
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    assert_eq!(revised.version_number, 2);
    assert_eq!(revised.status, "draft");

    let revise_replay_input = ReviseProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        idempotency_key: "revise-lifecycle".into(),
        effects: vec![tag_set_effect(item_id, &["alpha", "zulu", "Vehicle Expense"])],
    };
    let revise_replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(revise_replay_input, actor(user_id)).await
    })
    .await?;
    assert!(revise_replay.idempotent_replay);
    assert_eq!(revise_replay.payload_version_id, revised.payload_version_id);

    let revise_conflict_input = ReviseProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        idempotency_key: "revise-lifecycle".into(),
        effects: vec![tag_effect(item_id, "different")],
    };
    let revise_conflict = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(revise_conflict_input, actor(user_id)).await
    })
    .await;
    assert!(revise_conflict.is_err());
    assert!(
        revise_conflict
            .unwrap_err()
            .to_string()
            .contains("proposal_idempotency_conflict")
    );

    let payload_versions: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_payload_versions
         WHERE workspace_id = {ws_id} AND proposal_id = {created.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(payload_versions, 2);
    let canonical_payload: String = db::query!(
        "SELECT canonical_payload_json FROM proposal_payload_versions
         WHERE workspace_id = {ws_id} AND id = {revised.payload_version_id}"
    )
    .scalar()
    .await?
    .expect("canonical payload");
    assert!(
        canonical_payload.contains(r#""tags":["alpha","vehicle expense","zulu"]"#),
        "add_tag effects canonicalize as a sorted unique set: {canonical_payload}"
    );

    let stale_draft_hash = created.payload_sha256.clone();
    let draft_hash_mismatch = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposals SET active_payload_sha256 = {stale_draft_hash}
             WHERE workspace_id = {ws_id} AND id = {created.proposal_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(
        draft_hash_mismatch.is_err(),
        "active hash copies must match the immutable active payload version even while draft"
    );

    let submit_input = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: revised.payload_sha256.clone(),
        expected_base_state_sha256: revised.base_state_sha256.clone(),
        idempotency_key: "submit-lifecycle".into(),
    };
    let submit_input_for_call = submit_input.clone();
    let submitted = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_input_for_call, actor(user_id)).await
    })
    .await?;
    assert_eq!(submitted.status, "pending_review");
    assert!(submitted.nonce.is_some());
    assert!(submitted.expires_at.is_some());

    let expiry_seconds: Option<i64> = db::query!(
        "SELECT CAST(EXTRACT(EPOCH FROM expires_at - submitted_at) AS bigint)
         FROM proposals WHERE workspace_id = {ws_id} AND id = {created.proposal_id}"
    )
    .scalar()
    .await?;
    assert_eq!(expiry_seconds, Some(1800));

    let submit_input_for_replay = submit_input.clone();
    let submit_replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_input_for_replay, actor(user_id)).await
    })
    .await?;
    assert!(submit_replay.idempotent_replay);
    assert_eq!(submit_replay.nonce, submitted.nonce);
    assert_eq!(submit_replay.expires_at, submitted.expires_at);

    let mut conflicting_submit = submit_input.clone();
    conflicting_submit.expected_payload_sha256 = created.payload_sha256.clone();
    let conflicting_submit_for_call = conflicting_submit.clone();
    let conflict = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(conflicting_submit_for_call, actor(user_id)).await
    })
    .await;
    assert!(conflict.is_err());
    assert!(
        conflict
            .unwrap_err()
            .to_string()
            .contains("proposal_idempotency_conflict")
    );

    let created_payload_for_frozen_update = created.payload_sha256.clone();
    let created_proposal_for_frozen_update = created.proposal_id;
    let frozen_update = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposals SET active_payload_sha256 = {created_payload_for_frozen_update}
             WHERE workspace_id = {ws_id} AND id = {created_proposal_for_frozen_update}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(frozen_update.is_err(), "submitted active payload must be frozen");

    let created_payload_for_version_update = created.payload_sha256.clone();
    let immutable_version = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposal_payload_versions SET payload_sha256 = {created_payload_for_version_update}
             WHERE workspace_id = {ws_id} AND id = {revised.payload_version_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(immutable_version.is_err(), "payload versions must be immutable");

    let extra_item_id = str::uuid();
    let extra_effect = json!({"tags": ["late"]});
    let extra_refs = json!({});
    let extra_payload_item = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO proposal_items (
                 id, workspace_id, proposal_id, payload_version_id, ingestion_item_id,
                 action_family, effect, base_entity_refs
             ) VALUES (
                 {extra_item_id}, {ws_id}, {created.proposal_id}, {revised.payload_version_id}, {item_id},
                 'add_tag', {extra_effect}, {extra_refs}
             )"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await;
    let extra_payload_item_error =
        extra_payload_item.expect_err("sealed payload versions must reject direct-SQL membership additions");
    assert!(
        extra_payload_item_error.to_string().contains("membership is sealed"),
        "unexpected sealed-membership error: {extra_payload_item_error}"
    );

    let unsealed_membership_commit =
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            let unsealed_proposal_id = str::uuid();
            let unsealed_payload_version_id = str::uuid();
            let hash = "0".repeat(64);
            let creation_key = "direct-unsealed-proposal";
            let canonical_payload = "{}";
            let correlation_id = str::uuid();
            db::query!(
                "INSERT INTO proposals (
                 id, workspace_id, proposal_type, status, active_payload_version_id,
                 active_payload_sha256, base_state_sha256, creation_idempotency_key,
                 actor_type, correlation_id
             ) VALUES (
                 {unsealed_proposal_id}, {ws_id}, 'staged_row_effects', 'draft', {unsealed_payload_version_id},
                 {hash}, {hash}, {creation_key}, 'system', {correlation_id}
             )"
            )
            .insert()
            .await?;
            db::query!(
                "INSERT INTO proposal_payload_versions (
                 id, workspace_id, proposal_id, version_number, schema_version,
                 canonical_payload_json, payload_sha256, canonical_base_state_json, base_state_sha256,
                 actor_type, correlation_id
             ) VALUES (
                 {unsealed_payload_version_id}, {ws_id}, {unsealed_proposal_id}, 1, 'books.proposal.payload.v1',
                 {canonical_payload}, {hash}, {canonical_payload}, {hash}, 'system', {correlation_id}
             )"
            )
            .insert()
            .await?;
            db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
            Ok(())
        })
        .await;
    let unsealed_membership_error = unsealed_membership_commit
        .expect_err("deferred commit-time validation must reject unsealed payload membership");
    assert!(
        unsealed_membership_error
            .to_string()
            .contains("must be sealed before commit"),
        "unexpected unsealed-commit error: {unsealed_membership_error}"
    );

    Ok(())
}

trait ReplayTap {
    fn tap_replayed(self) -> Self;
}

impl ReplayTap for app::proposals::ProposalOperationOutcome {
    fn tap_replayed(mut self) -> Self {
        self.idempotent_replay = true;
        self
    }
}

#[laravel::test]
async fn open_overlap_is_rejected_and_compatible_families_can_coexist(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-overlap").await?;
    let (_, item_id) = create_item(ws_id, user_id, "overlap").await?;
    let account_id = expense_account_id(ws_id).await?;
    let party_id = party_id(ws_id, "Hilltop Fuel").await?;

    let first = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "overlap-first-create",
                vec![category_effect(item_id, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let second = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "overlap-second-create",
                vec![category_effect(item_id, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let compatible = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "overlap-compatible-create",
                vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::AssignParty,
                    target_account_id: None,
                    target_party_id: Some(party_id),
                    tags: Vec::new(),
                    review_route: None,
                }],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;

    let submit_first = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: first.proposal_id,
        expected_payload_sha256: first.payload_sha256.clone(),
        expected_base_state_sha256: first.base_state_sha256.clone(),
        idempotency_key: "overlap-first-submit".into(),
    };
    let submit_first_for_call = submit_first.clone();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_first_for_call, actor(user_id)).await
    })
    .await?;

    let submit_second = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: second.proposal_id,
        expected_payload_sha256: second.payload_sha256.clone(),
        expected_base_state_sha256: second.base_state_sha256.clone(),
        idempotency_key: "overlap-second-submit".into(),
    };
    let submit_second_for_call = submit_second.clone();
    let overlap = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_second_for_call, actor(user_id)).await
    })
    .await;
    assert!(overlap.is_err());
    assert!(overlap.unwrap_err().to_string().contains("proposal_overlap_conflict"));

    let submit_compatible = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: compatible.proposal_id,
        expected_payload_sha256: compatible.payload_sha256.clone(),
        expected_base_state_sha256: compatible.base_state_sha256.clone(),
        idempotency_key: "overlap-compatible-submit".into(),
    };
    let submit_compatible_for_call = submit_compatible.clone();
    let compatible_result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_compatible_for_call, actor(user_id)).await
    })
    .await?;
    assert_eq!(compatible_result.status, "pending_review");

    Ok(())
}

#[laravel::test]
async fn base_state_freshness_nonce_and_expiry_validation_fail_closed(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-fencing").await?;
    let (_, item_id) = create_item(ws_id, user_id, "fencing").await?;
    let account_id = expense_account_id(ws_id).await?;

    let assignment_id = str::uuid();
    let tags = json!(["vehicle"]);
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, tags)
             VALUES ({assignment_id}, {ws_id}, {item_id}, {tags})"
        )
        .insert()
        .await
    })
    .await?;

    let created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_id, "fencing-create", vec![category_effect(item_id, account_id)]),
            actor(user_id),
        )
        .await
    })
    .await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::validate_base_state_fresh(ws_id, created.proposal_id).await
    })
    .await?;

    let base_json: String = db::query!(
        "SELECT canonical_base_state_json FROM proposal_payload_versions
         WHERE workspace_id = {ws_id} AND id = {created.payload_version_id}"
    )
    .scalar()
    .await?
    .expect("base state json");
    assert!(base_json.contains("\"assignment_version\":1"));
    assert!(base_json.contains("\"vehicle\""));
    assert!(base_json.contains("\"is_active\":true"));
    assert!(base_json.contains("\"target_kind\":\"ledger_transaction_candidate\""));

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let new_tags = json!(["vehicle", "fuel"]);
        db::query!(
            "UPDATE ingestion_item_staging_assignments
             SET tags = {new_tags}, assignment_version = assignment_version + 1, updated_at = now()
             WHERE workspace_id = {ws_id} AND item_id = {item_id}"
        )
        .update()
        .await
    })
    .await?;
    let stale = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::validate_base_state_fresh(ws_id, created.proposal_id).await
    })
    .await;
    assert!(stale.is_err());
    assert!(stale.unwrap_err().to_string().contains("proposal_stale_base_state"));

    let submit_input = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: created.payload_sha256.clone(),
        expected_base_state_sha256: created.base_state_sha256.clone(),
        idempotency_key: "fencing-submit".into(),
    };
    let submit_input_for_call = submit_input.clone();
    let submitted = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_input_for_call, actor(user_id)).await
    })
    .await?;
    let nonce = submitted.nonce.expect("nonce");

    let fencing_payload_hash = created.payload_sha256.clone();
    let fencing_base_hash = created.base_state_sha256.clone();
    let wrong_nonce_payload_hash = fencing_payload_hash.clone();
    let wrong_nonce_base_hash = fencing_base_hash.clone();
    let wrong_nonce = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::validate_pending_review_approval(
            ws_id,
            created.proposal_id,
            &wrong_nonce_payload_hash,
            &wrong_nonce_base_hash,
            str::uuid(),
        )
        .await
    })
    .await;
    assert!(wrong_nonce.is_err());
    assert!(wrong_nonce.unwrap_err().to_string().contains("proposal_nonce_mismatch"));

    db::query!(
        "UPDATE proposals SET expires_at = now() - INTERVAL '1 minute'
         WHERE workspace_id = {ws_id} AND id = {created.proposal_id}"
    )
    .update()
    .await?;
    let expired_payload_hash = fencing_payload_hash.clone();
    let expired_base_hash = fencing_base_hash.clone();
    let expired = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::validate_pending_review_approval(
            ws_id,
            created.proposal_id,
            &expired_payload_hash,
            &expired_base_hash,
            nonce,
        )
        .await
    })
    .await;
    assert!(expired.is_err());
    assert!(expired.unwrap_err().to_string().contains("proposal_expired"));

    Ok(())
}

#[laravel::test]
async fn proposal_tables_enforce_workspace_isolation_and_append_only_grants(_app: Application) -> laravel::Result<()> {
    let (ws_a, user_a) = setup_workspace("proposal-rls-a").await?;
    let (ws_b, user_b) = setup_workspace("proposal-rls-b").await?;
    let (_, item_a) = create_item(ws_a, user_a, "rls-a").await?;
    let (_, item_b) = create_item(ws_b, user_b, "rls-b").await?;
    let account_a = expense_account_id(ws_a).await?;

    let created = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_a, "rls-create", vec![category_effect(item_a, account_a)]),
            actor(user_a),
        )
        .await
    })
    .await?;

    let cross_workspace_read = with_workspace_context(ws_b, Some(user_b), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::validate_base_state_fresh(ws_b, created.proposal_id).await
    })
    .await;
    assert!(cross_workspace_read.is_err());

    let visible_count: i64 =
        db::query!("SELECT COUNT(*) FROM proposals WHERE workspace_id = {ws_a} AND id = {created.proposal_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(visible_count, 1);

    let cross_item = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_a, "rls-cross-item", vec![category_effect(item_b, account_a)]),
            actor(user_a),
        )
        .await
    })
    .await;
    assert!(cross_item.is_err());

    let event_id: Uuid = db::query!(
        "SELECT id FROM proposal_events WHERE workspace_id = {ws_a} AND proposal_id = {created.proposal_id} LIMIT 1"
    )
    .scalar()
    .await?
    .expect("proposal event");
    let update_event = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE proposal_events SET reason = 'mutation' WHERE id = {event_id}")
            .update()
            .await?;
        Ok(())
    })
    .await;
    assert!(update_event.is_err());
    let delete_event = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("DELETE FROM proposal_events WHERE id = {event_id}")
            .delete()
            .await?;
        Ok(())
    })
    .await;
    assert!(delete_event.is_err());

    Ok(())
}

#[laravel::test]
async fn concurrent_conflicting_submissions_admit_exactly_one_open_proposal(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-concurrency").await?;
    let (_, item_id) = create_item(ws_id, user_id, "concurrency").await?;
    let account_id = expense_account_id(ws_id).await?;

    let first = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "concurrent-first-create",
                vec![category_effect(item_id, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let second = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "concurrent-second-create",
                vec![category_effect(item_id, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;

    let first_submit = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: first.proposal_id,
        expected_payload_sha256: first.payload_sha256.clone(),
        expected_base_state_sha256: first.base_state_sha256.clone(),
        idempotency_key: "concurrent-first-submit".into(),
    };
    let second_submit = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: second.proposal_id,
        expected_payload_sha256: second.payload_sha256.clone(),
        expected_base_state_sha256: second.base_state_sha256.clone(),
        idempotency_key: "concurrent-second-submit".into(),
    };
    let first_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(first_submit, actor(user_id)).await
    });
    let second_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(second_submit, actor(user_id)).await
    });
    let (first_result, second_result) = tokio::join!(first_future, second_future);
    let successes = usize::from(first_result.is_ok()) + usize::from(second_result.is_ok());
    assert_eq!(successes, 1, "exactly one concurrent overlap may open");

    let open_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}
           AND action_family = 'assign_category' AND open_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_count, 1);
    Ok(())
}

#[laravel::test]
async fn expiry_consumes_nonce_releases_overlap_and_cancellation_is_audited(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-expiry").await?;
    let (_, item_id) = create_item(ws_id, user_id, "expiry").await?;
    let account_id = expense_account_id(ws_id).await?;

    let first = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(ws_id, "expiry-first-create", vec![category_effect(item_id, account_id)]),
            actor(user_id),
        )
        .await
    })
    .await?;
    let first_submit = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: first.proposal_id,
        expected_payload_sha256: first.payload_sha256.clone(),
        expected_base_state_sha256: first.base_state_sha256.clone(),
        idempotency_key: "expiry-first-submit".into(),
    };
    let first_submit_for_call = first_submit.clone();
    let submitted = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(first_submit_for_call, actor(user_id)).await
    })
    .await?;
    assert!(submitted.nonce.is_some());

    let premature = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::expire_pending_review(ws_id, first.proposal_id, actor(user_id)).await
    })
    .await;
    assert!(premature.is_err());

    let direct_clear = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposal_items SET open_status = NULL
             WHERE workspace_id = {ws_id} AND proposal_id = {first.proposal_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(
        direct_clear.is_err(),
        "open overlap fencing cannot be bypassed by direct SQL"
    );

    let regression = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposals SET status = 'draft'
             WHERE workspace_id = {ws_id} AND id = {first.proposal_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(regression.is_err(), "pending proposals cannot regress to draft");

    db::query!(
        "UPDATE proposals SET expires_at = now() - INTERVAL '1 minute'
         WHERE workspace_id = {ws_id} AND id = {first.proposal_id}"
    )
    .update()
    .await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::expire_pending_review(ws_id, first.proposal_id, actor(user_id)).await
    })
    .await?;

    #[derive(db::FromRow)]
    struct ExpiredRow {
        status: String,
        nonce_consumed_at: Option<laravel::time::Timestamp>,
    }
    let expired: ExpiredRow = db::query!(
        "SELECT status, nonce_consumed_at FROM proposals
         WHERE workspace_id = {ws_id} AND id = {first.proposal_id}"
    )
    .select_one_as()
    .await?
    .expect("expired proposal");
    assert_eq!(expired.status, "expired");
    assert!(expired.nonce_consumed_at.is_some());
    let open_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {first.proposal_id} AND open_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_count, 0);
    let expired_outcome: Option<String> = db::query!(
        "SELECT outcome_status || ':' || outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {first.proposal_id}
           AND payload_version_id = {first.payload_version_id}"
    )
    .scalar()
    .await?;
    assert_eq!(expired_outcome.as_deref(), Some("expired:proposal_expired"));

    let second = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "expiry-second-create",
                vec![category_effect(item_id, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let second_submit = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: second.proposal_id,
        expected_payload_sha256: second.payload_sha256.clone(),
        expected_base_state_sha256: second.base_state_sha256.clone(),
        idempotency_key: "expiry-second-submit".into(),
    };
    let second_submit_for_call = second_submit.clone();
    let second_result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(second_submit_for_call, actor(user_id)).await
    })
    .await?;
    assert_eq!(second_result.status, "pending_review");

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(
            ws_id,
            second.proposal_id,
            actor(user_id),
            Some("user cancelled".into()),
        )
        .await
    })
    .await?;
    let cancellation_events: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_events
         WHERE workspace_id = {ws_id} AND proposal_id = {second.proposal_id} AND event_type = 'proposal.cancelled'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(cancellation_events, 1);
    let cancelled_outcome: Option<String> = db::query!(
        "SELECT outcome_status || ':' || outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {second.proposal_id}
           AND payload_version_id = {second.payload_version_id}"
    )
    .scalar()
    .await?;
    assert_eq!(cancelled_outcome.as_deref(), Some("cancelled:proposal_cancelled"));
    Ok(())
}

#[laravel::test]
async fn creation_replay_identity_includes_agent_provenance(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-provenance").await?;
    let (_, item_id) = create_item(ws_id, user_id, "provenance").await?;
    let account_id = expense_account_id(ws_id).await?;
    let mut input = proposal_input(ws_id, "agent-key", vec![category_effect(item_id, account_id)]);
    input.agent_provenance = Some(AgentProvenance {
        agent_name: "rules-agent".into(),
        agent_version: "v1".into(),
        model_version: Some("model-a".into()),
        invocation_id: Some(str::uuid()),
    });

    let created_input = input.clone();
    let created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(created_input, actor(user_id)).await
    })
    .await?;
    let mut conflicting_input = input.clone();
    conflicting_input.agent_provenance = Some(AgentProvenance {
        agent_name: "rules-agent".into(),
        agent_version: "v1".into(),
        model_version: Some("model-b".into()),
        invocation_id: input.agent_provenance.as_ref().and_then(|agent| agent.invocation_id),
    });
    let conflict = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(conflicting_input, actor(user_id)).await
    })
    .await;
    assert!(conflict.is_err());
    assert!(
        conflict
            .unwrap_err()
            .to_string()
            .contains("proposal_idempotency_conflict")
    );

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items SET version = version + 1, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await?;

    let replay_input = input.clone();
    let replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(replay_input, actor(user_id)).await
    })
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.proposal_id, created.proposal_id);
    assert_eq!(replay.base_state_sha256, created.base_state_sha256);
    Ok(())
}

#[laravel::test]
async fn evaluable_payload_validation_rejects_reserved_malformed_and_duplicate_effects(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-validation").await?;
    let (_, item_id) = create_item(ws_id, user_id, "validation").await?;
    let account_id = expense_account_id(ws_id).await?;

    let duplicate = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "duplicate-effect",
                vec![
                    category_effect(item_id, account_id),
                    category_effect(item_id, account_id),
                ],
            ),
            actor(user_id),
        )
        .await
    })
    .await;
    assert!(duplicate.is_err());

    let reserved = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "reserved-effect",
                vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::JournalCommit,
                    target_account_id: None,
                    target_party_id: None,
                    tags: Vec::new(),
                    review_route: None,
                }],
            ),
            actor(user_id),
        )
        .await
    })
    .await;
    assert!(reserved.is_err());
    assert!(reserved.unwrap_err().to_string().contains("schema-reserved"));

    let malformed = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "malformed-effect",
                vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::RouteReview,
                    target_account_id: Some(account_id),
                    target_party_id: None,
                    tags: Vec::new(),
                    review_route: Some(ReviewRoute::Ready),
                }],
            ),
            actor(user_id),
        )
        .await
    })
    .await;
    assert!(malformed.is_err());

    let invalid_tags = json!([1]);
    let invalid_tag_row = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let id = str::uuid();
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, tags)
             VALUES ({id}, {ws_id}, {item_id}, {invalid_tags})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await;
    assert!(invalid_tag_row.is_err(), "staging assignment tags must be strings");

    let duplicate_tags = json!(["fuel", "fuel"]);
    let duplicate_tag_row = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let id = str::uuid();
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, tags)
             VALUES ({id}, {ws_id}, {item_id}, {duplicate_tags})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await;
    assert!(duplicate_tag_row.is_err(), "staging assignment tags must be unique");

    Ok(())
}

#[laravel::test]
async fn envelope_scope_freeze_uses_authoritative_open_proposal_items(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("proposal-envelope-freeze").await?;
    let financial_account_id = bank_financial_account(ws_id).await?;

    let (unreviewed_envelope, unreviewed_item) = create_item(ws_id, user_id, "freeze-unreviewed").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "freeze-unreviewed-create",
                vec![category_effect(unreviewed_item, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let submit_input = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: created.payload_sha256.clone(),
        expected_base_state_sha256: created.base_state_sha256.clone(),
        idempotency_key: "freeze-unreviewed-submit".into(),
    };
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_input, actor(user_id)).await
    })
    .await?;

    #[derive(db::FromRow)]
    struct OpenProbeRow {
        review_state: String,
        open_status: Option<String>,
    }
    let open_probe: OpenProbeRow = db::query!(
        "SELECT item.review_state, proposal.open_status
         FROM ingestion_items item
         JOIN proposal_items proposal
           ON proposal.workspace_id = item.workspace_id AND proposal.ingestion_item_id = item.id
         WHERE item.workspace_id = {ws_id} AND item.id = {unreviewed_item}"
    )
    .select_one_as()
    .await?
    .expect("open proposal probe");
    assert_eq!(open_probe.review_state, "unreviewed");
    assert_eq!(open_probe.open_status.as_deref(), Some("pending_review"));

    let legitimate_open_relink =
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE ingestion_envelopes SET financial_account_id = {financial_account_id}
             WHERE workspace_id = {ws_id} AND id = {unreviewed_envelope}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await;
    assert!(
        legitimate_open_relink
            .expect_err("unreviewed row with authoritative open proposal must freeze envelope scope")
            .to_string()
            .contains("ingestion_envelope_account_scope_committed_frozen")
    );

    let (washed_envelope, washed_item) = create_item(ws_id, user_id, "freeze-state-wash").await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_review_state(ws_id, washed_item, ReviewState::NeedsReview, actor(user_id), None)
            .await?;
        IngestionService::transition_review_state(ws_id, washed_item, ReviewState::Ready, actor(user_id), None).await?;
        Ok(())
    })
    .await?;
    let washed_created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(
                ws_id,
                "freeze-washed-create",
                vec![category_effect(washed_item, account_id)],
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let washed_submit_input = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: washed_created.proposal_id,
        expected_payload_sha256: washed_created.payload_sha256.clone(),
        expected_base_state_sha256: washed_created.base_state_sha256.clone(),
        idempotency_key: "freeze-washed-submit".into(),
    };
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(washed_submit_input, actor(user_id)).await
    })
    .await?;
    let proposal_state: Option<String> =
        db::query!("SELECT review_state FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {washed_item}")
            .scalar()
            .await?;
    assert_eq!(proposal_state.as_deref(), Some("proposal_open"));

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items SET review_state = 'ready'
             WHERE workspace_id = {ws_id} AND id = {washed_item}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    let washed_probe: OpenProbeRow = db::query!(
        "SELECT item.review_state, proposal.open_status
         FROM ingestion_items item
         JOIN proposal_items proposal
           ON proposal.workspace_id = item.workspace_id AND proposal.ingestion_item_id = item.id
         WHERE item.workspace_id = {ws_id} AND item.id = {washed_item}"
    )
    .select_one_as()
    .await?
    .expect("state-washed open proposal probe");
    assert_eq!(washed_probe.review_state, "ready");
    assert_eq!(washed_probe.open_status.as_deref(), Some("pending_review"));

    let state_washed_relink = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes SET financial_account_id = {financial_account_id}
             WHERE workspace_id = {ws_id} AND id = {washed_envelope}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await;
    assert!(
        state_washed_relink
            .expect_err("washed denormalized review state must not bypass authoritative proposal freeze")
            .to_string()
            .contains("ingestion_envelope_account_scope_committed_frozen")
    );
    Ok(())
}
