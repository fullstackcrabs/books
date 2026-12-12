//! Cooperative lock-order tokens for cross-resource accounting writes.
//!
//! Canonical order for reconciliation, ingestion, migration reference-data/bank-staging, and ordinary
//! reference-data creation writers is:
//!
//! 0. the workspace migration authority state row when an operational journal-writing writer
//!    serializes with migration authority transitions,
//! 1. the statement-extraction row for extraction-scoped commit writers,
//! 2. financial-account scope advisory token (multiple tokens are acquired in key order),
//! 3. the financial-account row when the account itself is mutated,
//! 4. an existing reconciliation row,
//! 5. the workspace row used by period/currency guards or the rule-domain `FOR NO KEY UPDATE` mutex,
//! 6. business-rule rows, then proposal rows/control-plane payload rows,
//! 7. ingestion compatibility and envelope rows,
//! 8. staging-assignment advisory tokens for proposal application/feedback writers,
//! 9. the workspace-keyed party-reference creation advisory token (transaction-scoped),
//! 10. ingestion item, journal, statement-line, target account, or target party rows.
//!
//! Writers may skip levels they do not use, but must not acquire a higher-numbered row before
//! a lower-numbered one. Party creation has no database uniqueness invariant, so cooperative
//! writers that create parties acquire the level-9 workspace-keyed advisory token before the
//! insert. Migration reference-data application holds that transaction-scoped token across its
//! canonical duplicate-active check and party insert; ordinary party creation acquires it before
//! its insert. The token does not order reads of existing parties or target-party row locks
//! because those writers do not create reference rows. Within migration reference-data
//! application, the workspace-scoped application advisory token and migration batch/control rows
//! are acquired before this level-9 party token; ordinary party creation does not acquire those
//! migration tokens, so it cannot invert that order. Migration journal/history commit acquires
//! its distinct workspace-keyed journal-history advisory token first, then migration batch/control
//! rows, workspace guard rows, mapped reference-target rows in canonical target-type/target-id order,
//! and finally journal rows. That token serializes only journal-history commit operations
//! for the workspace; it is distinct from the reference-data application token because journal
//! commit has an explicit completed-operation dependency and never holds the reference-application
//! token while posting. Migration bank-transaction staging acquires its own distinct
//! workspace-keyed staging advisory token first, then migration batch/object control rows, then the
//! level-2 financial-account scope tokens in canonical key order before financial-account,
//! ingestion-envelope, and ingestion-item writes. That staging token serializes only bank-staging
//! operations for the workspace; it is distinct because staging has an explicit completed
//! reference-application dependency and never holds the reference-application token while writing
//! ingestion rows. Ordinary journal writers do not acquire migration control-plane tokens,
//! so they cannot invert that migration order. Rule-proposal generation, simulation
//! materialization, and all business-rule mutation writers that lock an existing rule
//! (lifecycle transitions and edits) use workspace-before-business-rule/proposal order, but the
//! workspace lock is always the mutex-strength
//! `FOR NO KEY UPDATE` form rather than full `FOR UPDATE`. Pure proposal mutation writers lock only
//! proposal/control-plane rows and do not explicitly lock the workspace; their transient foreign-key
//! `FOR KEY SHARE` workspace references are compatible with that mutex. That strength still serializes
//! cooperative cross-domain writers while allowing the workspace references emitted by
//! proposal/rule/event child-row writes. No rule, proposal, generation, or feedback writer
//! may hold a full workspace `FOR UPDATE` row lock across child-row writes. A new reconciliation
//! cannot be locked before it exists; creation serializes on the financial-account token first,
//! which is also the token acquired by writers that later lock an existing reconciliation for the
//! same account.
//!
//!
//! Migration onboarding transitions the workspace authority state while holding that level-0 row
//! lock and revalidates the empty-ledger precondition inside the serialization point. Later
//! write-policy and cutover-freeze authority transitions use the same row as their serialization
//! point. Ordinary journal creation, journal mutation, and journal-writing import commits acquire
//! a shared lock on the same row before their canonical write order, so operational writers do not
//! serialize against each other but do serialize against onboarding, parallel-run write-policy, and
//! cutover-freeze authority transitions. Batch ledger mutation entry points preflight that level-0
//! guard before any period-close workspace-row check. Journal mutation methods then acquire the
//! level-5 workspace row before the level-10 journal row; the shared journal fetch-for-update
//! helper owns that ordering, including migration-owned capability-token calls that skip level 0.
//! Migration-owned journal writes use a capability token and do not take the operational-write
//! guard. Once held, writers must not acquire the level-0 row again out of order; reacquisition
//! inside the same journal service, batch ledger mutation, or journal-writing import commit call
//! chain is reentrant because an outer public operational entry point already holds it.
//!
//! These tokens are advisory so validation paths do not take row locks on `financial_accounts`
//! in an order inverse to another bridge. Cooperative financial-account updates, reconciliation
//! creation, envelope scope correction, legacy extraction commit, bank-import commit, and staged
//! reconciliation commit all acquire it before touching dependent rows. Proposal application and
//! feedback writers that interpret or mutate staging assignments acquire item-scoped assignment
//! advisory tokens before ingestion item rows, so negative feedback cannot invert application
//! ordering. Proposal close/recompute paths use the same tokens before any review-state item
//! mutation; application paths already hold them reentrantly, while cancellation/rejection paths
//! acquire them before touching ingestion items. Feedback workspace serialization deliberately
//! uses the same FOR NO KEY UPDATE workspace mutex as generation and business-rule mutation writers:
//! it still serializes feedback writers, but does not conflict with the transient FOR KEY SHARE
//! workspace references acquired by proposal/event foreign-key writes after the assignment advisory
//! token. Extraction-scoped commit writers lock the extraction before that token because legacy
//! extraction commit already uses extraction-first order and statement-line foreign-key checks
//! otherwise acquire the extraction key-share lock too late. Database integrity triggers
//! additionally lock the reconciliation while validating terminal linkage so noncooperative
//! direct SQL serializes fail-closed; those writers do not participate in advisory-token ordering
//! and can be deadlock-aborted, but they cannot make the service paths themselves invert this order.

use laravel::db;
use laravel::str::Uuid;
use sha2::{Digest, Sha256};

/// Serializes cooperative rule/proposal/feedback workspace writers without blocking the
/// foreign-key `FOR KEY SHARE` references emitted by child-row writes.
pub(crate) async fn lock_workspace_no_key_update(workspace_id: Uuid) -> laravel::Result<()> {
    db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR NO KEY UPDATE")
        .statement()
        .await?;
    Ok(())
}

fn scope_lock_key(workspace_id: Uuid, financial_account_id: Uuid) -> i64 {
    let mut bytes = b"books.financial-account-scope.v1\0".to_vec();
    bytes.extend_from_slice(workspace_id.as_bytes());
    bytes.extend_from_slice(financial_account_id.as_bytes());
    let digest = Sha256::digest(bytes);
    i64::from_be_bytes(digest[..8].try_into().expect("sha256 digest has eight bytes"))
}

pub(crate) async fn lock_financial_account_scope(
    workspace_id: Uuid,
    financial_account_id: Uuid,
) -> laravel::Result<()> {
    let key = scope_lock_key(workspace_id, financial_account_id);
    db::query!("SELECT pg_advisory_xact_lock({key})").statement().await?;
    Ok(())
}

pub(crate) async fn lock_financial_account_scopes(
    workspace_id: Uuid,
    financial_account_ids: impl IntoIterator<Item = Uuid>,
) -> laravel::Result<()> {
    let ids = financial_account_ids
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    let mut keyed = ids
        .into_iter()
        .map(|id| (scope_lock_key(workspace_id, id), id))
        .collect::<Vec<_>>();
    keyed.sort();
    for (_, id) in keyed {
        lock_financial_account_scope(workspace_id, id).await?;
    }
    Ok(())
}

fn party_reference_creation_lock_key(workspace_id: Uuid) -> i64 {
    let mut bytes = b"books.party-reference-creation.v1\0".to_vec();
    bytes.extend_from_slice(workspace_id.as_bytes());
    let digest = Sha256::digest(bytes);
    i64::from_be_bytes(digest[..8].try_into().expect("sha256 digest has eight bytes"))
}

pub(crate) async fn lock_party_reference_creation(workspace_id: Uuid) -> laravel::Result<()> {
    let key = party_reference_creation_lock_key(workspace_id);
    db::query!("SELECT pg_advisory_xact_lock({key})").statement().await?;
    Ok(())
}
