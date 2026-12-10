//! Cooperative lock-order tokens for cross-resource accounting writes.
//!
//! Canonical order for reconciliation/ingestion writers is:
//!
//! 1. the statement-extraction row for extraction-scoped commit writers,
//! 2. financial-account scope advisory token (multiple tokens are acquired in key order),
//! 3. the financial-account row when the account itself is mutated,
//! 4. an existing reconciliation row,
//! 5. the workspace row used by period/currency guards,
//! 6. ingestion compatibility and envelope rows,
//! 7. staging-assignment advisory tokens for proposal application/feedback writers,
//! 8. ingestion item, journal, or statement-line rows.
//!
//! Writers may skip levels they do not use, but must not acquire a higher-numbered row before
//! a lower-numbered one. A new reconciliation cannot be locked before it exists; creation
//! serializes on the financial-account token first, which is also the token acquired by writers
//! that later lock an existing reconciliation for the same account.
//!
//! The token is advisory so validation paths do not take row locks on `financial_accounts`
//! in an order inverse to another bridge. Cooperative financial-account updates, reconciliation
//! creation, envelope scope correction, legacy extraction commit, bank-import commit, and staged
//! reconciliation commit all acquire it before touching dependent rows. Proposal application and
//! feedback writers that interpret or mutate staging assignments acquire item-scoped assignment
//! advisory tokens before ingestion item rows, so negative feedback cannot invert application
//! ordering. Proposal close/recompute paths use the same tokens before any review-state item
//! mutation; application paths already hold them reentrantly, while cancellation/rejection paths
//! acquire them before touching ingestion items. Feedback workspace serialization deliberately
//! uses FOR NO KEY UPDATE rather than FOR UPDATE: it still serializes feedback writers, but does
//! not conflict with the transient FOR KEY SHARE workspace references acquired by proposal/event
//! foreign-key writes after the assignment advisory token. Extraction-scoped commit writers lock
//! the extraction before that token because legacy extraction commit already uses
//! extraction-first order and statement-line foreign-key checks otherwise acquire the extraction
//! key-share lock too late. Database integrity triggers additionally lock the reconciliation
//! while validating terminal linkage so noncooperative direct SQL serializes fail-closed; those
//! writers do not participate in advisory-token ordering and can be deadlock-aborted, but they
//! cannot make the service paths themselves invert this order.

use laravel::db;
use laravel::str::Uuid;
use sha2::{Digest, Sha256};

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
