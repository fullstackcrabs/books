use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::lock_order::lock_financial_account_scopes;
use crate::models::{IngestionArtifact, IngestionEnvelope, IngestionItem};

pub mod bank_import_commit;
pub mod compatibility;
pub mod manual_csv;
pub mod reconciliation_commit;

const MAX_BBOX_JSON_BYTES: usize = 16 * 1024;
const MAX_RAW_PAYLOAD_JSON_BYTES: usize = 64 * 1024;
const MAX_CSV_ARTIFACT_BYTES: i64 = 10 * 1024 * 1024;
const MAX_DOCUMENT_ARTIFACT_BYTES: i64 = 15 * 1024 * 1024;
const MAX_JSON_ARTIFACT_BYTES: i64 = 1024 * 1024;
const BBOX_SCALE: i64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceChannel {
    ManualCsv,
    PdfStatement,
    ImageStatement,
    Api,
    Email,
    Webhook,
    Connector,
}

impl SourceChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ManualCsv => "manual_csv",
            Self::PdfStatement => "pdf_statement",
            Self::ImageStatement => "image_statement",
            Self::Api => "api",
            Self::Email => "email",
            Self::Webhook => "webhook",
            Self::Connector => "connector",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestionTargetKind {
    LedgerTransactionCandidate,
    ReconciliationStatementCandidate,
}

impl IngestionTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LedgerTransactionCandidate => "ledger_transaction_candidate",
            Self::ReconciliationStatementCandidate => "reconciliation_statement_candidate",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopeIngestionState {
    Received,
    Normalizing,
    Normalized,
    Failed,
    Quarantined,
    Superseded,
    Removed,
}

impl EnvelopeIngestionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Normalizing => "normalizing",
            Self::Normalized => "normalized",
            Self::Failed => "failed",
            Self::Quarantined => "quarantined",
            Self::Superseded => "superseded",
            Self::Removed => "removed",
        }
    }

    fn parse(value: &str) -> laravel::Result<Self> {
        match value {
            "received" => Ok(Self::Received),
            "normalizing" => Ok(Self::Normalizing),
            "normalized" => Ok(Self::Normalized),
            "failed" => Ok(Self::Failed),
            "quarantined" => Ok(Self::Quarantined),
            "superseded" => Ok(Self::Superseded),
            "removed" => Ok(Self::Removed),
            other => Err(laravel::Error::msg(format!(
                "unknown envelope ingestion state: {other}"
            ))),
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Received => matches!(next, Self::Normalizing | Self::Quarantined),
            Self::Normalizing => matches!(next, Self::Normalized | Self::Failed | Self::Quarantined),
            Self::Normalized => matches!(next, Self::Superseded | Self::Removed),
            Self::Failed => matches!(next, Self::Normalizing | Self::Quarantined),
            Self::Quarantined => matches!(next, Self::Normalizing | Self::Removed),
            Self::Superseded | Self::Removed => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemIngestionState {
    Normalized,
    Quarantined,
    Superseded,
    Removed,
}

impl ItemIngestionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normalized => "normalized",
            Self::Quarantined => "quarantined",
            Self::Superseded => "superseded",
            Self::Removed => "removed",
        }
    }

    fn parse(value: &str) -> laravel::Result<Self> {
        match value {
            "normalized" => Ok(Self::Normalized),
            "quarantined" => Ok(Self::Quarantined),
            "superseded" => Ok(Self::Superseded),
            "removed" => Ok(Self::Removed),
            other => Err(laravel::Error::msg(format!("unknown item ingestion state: {other}"))),
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Normalized => matches!(next, Self::Quarantined | Self::Superseded | Self::Removed),
            Self::Quarantined => matches!(next, Self::Normalized | Self::Superseded | Self::Removed),
            Self::Superseded | Self::Removed => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Unreviewed,
    NeedsReview,
    Ready,
    ProposalOpen,
    StagingEffectApplied,
    Rejected,
}

impl ReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::NeedsReview => "needs_review",
            Self::Ready => "ready",
            Self::ProposalOpen => "proposal_open",
            Self::StagingEffectApplied => "staging_effect_applied",
            Self::Rejected => "rejected",
        }
    }

    pub(crate) fn parse(value: &str) -> laravel::Result<Self> {
        match value {
            "unreviewed" => Ok(Self::Unreviewed),
            "needs_review" => Ok(Self::NeedsReview),
            "ready" => Ok(Self::Ready),
            "proposal_open" => Ok(Self::ProposalOpen),
            "staging_effect_applied" => Ok(Self::StagingEffectApplied),
            "rejected" => Ok(Self::Rejected),
            other => Err(laravel::Error::msg(format!("unknown review state: {other}"))),
        }
    }

    pub(crate) fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Unreviewed => matches!(next, Self::NeedsReview | Self::Ready | Self::Rejected),
            Self::NeedsReview => matches!(next, Self::Ready | Self::Rejected),
            Self::Ready => matches!(next, Self::ProposalOpen | Self::NeedsReview | Self::Rejected),
            Self::ProposalOpen => matches!(
                next,
                Self::StagingEffectApplied | Self::Ready | Self::NeedsReview | Self::Rejected
            ),
            Self::StagingEffectApplied => matches!(next, Self::ProposalOpen | Self::NeedsReview),
            Self::Rejected => matches!(next, Self::Unreviewed | Self::NeedsReview),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitState {
    NotReady,
    ReadyToCommit,
    CommitInProgress,
    JournalDraftCommitted,
    JournalPostCommitted,
    StatementLineCommitted,
    CommitFailed,
    CommitNotApplicable,
}

impl CommitState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotReady => "not_ready",
            Self::ReadyToCommit => "ready_to_commit",
            Self::CommitInProgress => "commit_in_progress",
            Self::JournalDraftCommitted => "journal_draft_committed",
            Self::JournalPostCommitted => "journal_post_committed",
            Self::StatementLineCommitted => "statement_line_committed",
            Self::CommitFailed => "commit_failed",
            Self::CommitNotApplicable => "commit_not_applicable",
        }
    }

    pub(crate) fn parse(value: &str) -> laravel::Result<Self> {
        match value {
            "not_ready" => Ok(Self::NotReady),
            "ready_to_commit" => Ok(Self::ReadyToCommit),
            "commit_in_progress" => Ok(Self::CommitInProgress),
            "journal_draft_committed" => Ok(Self::JournalDraftCommitted),
            "journal_post_committed" => Ok(Self::JournalPostCommitted),
            "statement_line_committed" => Ok(Self::StatementLineCommitted),
            "commit_failed" => Ok(Self::CommitFailed),
            "commit_not_applicable" => Ok(Self::CommitNotApplicable),
            other => Err(laravel::Error::msg(format!("unknown commit state: {other}"))),
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::NotReady => matches!(next, Self::ReadyToCommit | Self::CommitNotApplicable),
            Self::ReadyToCommit => matches!(
                next,
                Self::CommitInProgress | Self::NotReady | Self::CommitNotApplicable
            ),
            Self::CommitInProgress => matches!(
                next,
                Self::JournalDraftCommitted
                    | Self::JournalPostCommitted
                    | Self::StatementLineCommitted
                    | Self::CommitFailed
            ),
            Self::CommitFailed => matches!(next, Self::CommitInProgress | Self::NotReady),
            Self::CommitNotApplicable => matches!(next, Self::NotReady),
            Self::JournalDraftCommitted => matches!(next, Self::JournalPostCommitted),
            Self::JournalPostCommitted | Self::StatementLineCommitted => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorType {
    User,
    System,
    Agent,
    Job,
}

impl ActorType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::System => "system",
            Self::Agent => "agent",
            Self::Job => "job",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IngestionActor {
    pub actor_type: ActorType,
    pub user_id: Option<i64>,
    pub correlation_id: Uuid,
}

impl IngestionActor {
    pub fn user(user_id: i64, correlation_id: Uuid) -> Self {
        Self {
            actor_type: ActorType::User,
            user_id: Some(user_id),
            correlation_id,
        }
    }

    pub fn system(correlation_id: Uuid) -> Self {
        Self {
            actor_type: ActorType::System,
            user_id: None,
            correlation_id,
        }
    }

    pub fn job(correlation_id: Uuid) -> Self {
        Self {
            actor_type: ActorType::Job,
            user_id: None,
            correlation_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventAxis {
    EnvelopeIngestion,
    ItemIngestion,
    Review,
    Commit,
    Artifact,
    EnvelopeAccount,
}

impl EventAxis {
    fn as_str(self) -> &'static str {
        match self {
            Self::EnvelopeIngestion => "envelope_ingestion",
            Self::ItemIngestion => "item_ingestion",
            Self::Review => "review",
            Self::Commit => "commit",
            Self::Artifact => "artifact",
            Self::EnvelopeAccount => "envelope_account",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    OriginalUpload,
    RenderedPage,
    ExtractionEvidence,
    NormalizedSnapshot,
}

impl ArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OriginalUpload => "original_upload",
            Self::RenderedPage => "rendered_page",
            Self::ExtractionEvidence => "extraction_evidence",
            Self::NormalizedSnapshot => "normalized_snapshot",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBackend {
    PostgresBytea,
    ExternalKey,
}

impl StorageBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PostgresBytea => "postgres_bytea",
            Self::ExternalKey => "external_key",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionState {
    Transient,
    Retained,
    Durable,
    PurgeScheduled,
    Purged,
}

impl RetentionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::Retained => "retained",
            Self::Durable => "durable",
            Self::PurgeScheduled => "purge_scheduled",
            Self::Purged => "purged",
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewEnvelope {
    pub workspace_id: Uuid,
    pub source_channel: SourceChannel,
    pub target_kind: IngestionTargetKind,
    pub financial_account_id: Option<Uuid>,
    pub source_connection_id: Option<Uuid>,
    pub source_key: String,
    pub source_extraction_id: Option<Uuid>,
    pub external_event_id: Option<String>,
    pub external_object_id: Option<String>,
    pub ingestion_idempotency_key: String,
    pub payload_sha256: String,
    pub normalized_payload_sha256: Option<String>,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub byte_size: Option<i64>,
    pub parser_version: Option<String>,
    pub extraction_version: Option<String>,
    pub model_version: Option<String>,
    pub normalization_version: Option<String>,
    pub semantic_input_mode: Option<String>,
    pub prompt_version: Option<String>,
    pub created_by: Option<i64>,
}

impl NewEnvelope {
    pub fn manual(
        workspace_id: Uuid,
        source_channel: SourceChannel,
        target_kind: IngestionTargetKind,
        source_key: String,
        ingestion_idempotency_key: String,
        payload_sha256: String,
        created_by: Option<i64>,
    ) -> Self {
        Self {
            workspace_id,
            source_channel,
            target_kind,
            financial_account_id: None,
            source_connection_id: None,
            source_key,
            source_extraction_id: None,
            external_event_id: None,
            external_object_id: None,
            ingestion_idempotency_key,
            payload_sha256,
            normalized_payload_sha256: None,
            filename: None,
            content_type: None,
            byte_size: None,
            parser_version: None,
            extraction_version: None,
            model_version: None,
            normalization_version: None,
            semantic_input_mode: None,
            prompt_version: None,
            created_by,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewItem {
    pub workspace_id: Uuid,
    pub envelope_id: Uuid,
    pub row_index: i32,
    pub external_line_id: Option<String>,
    pub transaction_date: Date,
    pub description: String,
    pub description_normalized: String,
    pub reference: Option<String>,
    pub reference_normalized: Option<String>,
    pub strong_reference: Option<String>,
    pub amount: Decimal,
    pub currency_code: String,
    pub direction: ItemDirection,
    pub payee_name: Option<String>,
    pub payee_normalized: Option<String>,
    pub confidence: Option<Decimal>,
    pub extraction_id: Option<Uuid>,
    pub page: Option<i32>,
    pub bbox: Option<Value>,
    pub duplicate_metadata: Value,
    pub raw_payload: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemDirection {
    Inflow,
    Outflow,
}

impl ItemDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inflow => "inflow",
            Self::Outflow => "outflow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalCommitStatus {
    Draft,
    Posted,
    Void,
}

impl JournalCommitStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Posted => "posted",
            Self::Void => "void",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitSource {
    StagedBridge,
    LegacyDirectImport,
    LegacySmartUpload,
    Connector,
}

impl CommitSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StagedBridge => "staged_bridge",
            Self::LegacyDirectImport => "legacy_direct_import",
            Self::LegacySmartUpload => "legacy_smart_upload",
            Self::Connector => "connector",
        }
    }
}

#[derive(Debug, Clone)]
pub enum CommitLinkage {
    Journal {
        journal_id: Uuid,
        status: JournalCommitStatus,
        entry_number: String,
        idempotency_key: Option<String>,
        source: CommitSource,
    },
    StatementLine {
        statement_line_id: Uuid,
        reconciliation_id: Uuid,
        idempotency_key: Option<String>,
        source: CommitSource,
    },
    Failure {
        failure_reason: String,
        idempotency_key: Option<String>,
        source: Option<CommitSource>,
    },
}

#[derive(Debug, Clone)]
pub struct NewArtifact {
    pub workspace_id: Uuid,
    pub envelope_id: Uuid,
    pub artifact_kind: ArtifactKind,
    pub storage_backend: StorageBackend,
    pub storage_key: Option<String>,
    pub data: Option<Vec<u8>>,
    pub sha256: String,
    pub content_type: String,
    pub byte_size: i64,
    pub page_index: Option<i32>,
    pub renderer_name: Option<String>,
    pub renderer_version: Option<String>,
    pub normalized_transform: Option<Value>,
    pub retention_state: RetentionState,
    pub expires_at: Option<laravel::time::Timestamp>,
}

// Multi-item mutations share this UUID ordering; row-index order is user-controlled
// batch ordering and can invert lock acquisition relative to proposal application.
pub(crate) async fn lock_items_in_canonical_order(
    workspace_id: Uuid,
    item_ids: impl IntoIterator<Item = Uuid>,
) -> laravel::Result<()> {
    let item_ids = item_ids.into_iter().collect::<std::collections::BTreeSet<_>>();
    for item_id in item_ids {
        db::query!(
            "SELECT id FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    Ok(())
}

pub struct IngestionService;

impl IngestionService {
    pub async fn create_envelope(input: NewEnvelope, actor: IngestionActor) -> laravel::Result<IngestionEnvelope> {
        validate_required_text(&input.source_key, "source_key")?;
        validate_required_text(&input.ingestion_idempotency_key, "ingestion_idempotency_key")?;
        validate_sha256(&input.payload_sha256, "payload_sha256")?;
        if let Some(hash) = input.normalized_payload_sha256.as_deref() {
            validate_sha256(hash, "normalized_payload_sha256")?;
        }
        if input.byte_size.is_some_and(|size| size < 0) {
            return Err(laravel::Error::msg("byte_size must be non-negative"));
        }
        if input
            .semantic_input_mode
            .as_deref()
            .is_some_and(|mode| mode != "rendered_png")
        {
            return Err(laravel::Error::msg("unsupported semantic_input_mode"));
        }
        if let (Some(content_type), Some(byte_size)) = (input.content_type.as_deref(), input.byte_size) {
            validate_upload_size_cap(content_type, byte_size)?;
        }

        let id = str::uuid();
        let workspace_id = input.workspace_id;
        let source_channel = input.source_channel.as_str();
        let target_kind = input.target_kind.as_str();
        let financial_account_id = input.financial_account_id;
        let source_connection_id = input.source_connection_id;
        let source_key = input.source_key;
        let source_extraction_id = input.source_extraction_id;
        let external_event_id = input.external_event_id;
        let external_object_id = input.external_object_id;
        let ingestion_idempotency_key = input.ingestion_idempotency_key;
        let payload_sha256 = input.payload_sha256;
        let normalized_payload_sha256 = input.normalized_payload_sha256;
        let filename = input.filename;
        let content_type = input.content_type.map(|value| value.to_ascii_lowercase());
        let byte_size = input.byte_size;
        let parser_version = input.parser_version;
        let extraction_version = input.extraction_version;
        let model_version = input.model_version;
        let normalization_version = input.normalization_version;
        let semantic_input_mode = input.semantic_input_mode;
        let prompt_version = input.prompt_version;
        let created_by = input.created_by;
        let correlation_id = actor.correlation_id;

        let envelope: IngestionEnvelope = db::query!(
            "INSERT INTO ingestion_envelopes (
                 id, workspace_id, source_channel, target_kind, financial_account_id, source_connection_id,
                 source_key, source_extraction_id, external_event_id, external_object_id,
                 ingestion_idempotency_key, payload_sha256, normalized_payload_sha256, filename, content_type,
                 byte_size, parser_version, extraction_version, model_version, normalization_version,
                 semantic_input_mode, prompt_version, created_by, correlation_id
             )
             VALUES (
                 {id}, {workspace_id}, {source_channel}, {target_kind}, {financial_account_id}, {source_connection_id},
                 {source_key}, {source_extraction_id}, {external_event_id}, {external_object_id},
                 {ingestion_idempotency_key}, {payload_sha256}, {normalized_payload_sha256}, {filename}, {content_type},
                 {byte_size}, {parser_version}, {extraction_version}, {model_version}, {normalization_version},
                 {semantic_input_mode}, {prompt_version}, {created_by}, {correlation_id}
             )
             RETURNING *"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create ingestion envelope"))?;

        insert_event(EventInput {
            workspace_id,
            envelope_id: envelope.id,
            item_id: None,
            artifact_id: None,
            actor,
            axis: EventAxis::EnvelopeIngestion,
            event_type: "envelope.received",
            previous_state: None,
            next_state: Some(EnvelopeIngestionState::Received.as_str()),
            reason: None,
            metadata: json!({ "source_channel": source_channel, "target_kind": target_kind }),
        })
        .await?;

        Ok(envelope)
    }

    pub async fn create_item(input: NewItem, actor: IngestionActor) -> laravel::Result<IngestionItem> {
        validate_item_input(&input)?;

        #[derive(db::FromRow)]
        struct EnvelopeShape {
            target_kind: String,
            financial_account_id: Option<Uuid>,
            ingestion_state: String,
            source_extraction_id: Option<Uuid>,
        }

        let workspace_id = input.workspace_id;
        let envelope_id = input.envelope_id;
        let envelope: Option<EnvelopeShape> = db::query!(
            "SELECT target_kind, financial_account_id, ingestion_state, source_extraction_id
             FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        let envelope_state = EnvelopeIngestionState::parse(&envelope.ingestion_state)?;
        if matches!(
            envelope_state,
            EnvelopeIngestionState::Failed
                | EnvelopeIngestionState::Quarantined
                | EnvelopeIngestionState::Superseded
                | EnvelopeIngestionState::Removed
        ) {
            return Err(laravel::Error::msg(
                "cannot materialize items for failed, quarantined, superseded, or removed envelopes",
            ));
        }

        if envelope.source_extraction_id.is_some() && input.extraction_id != envelope.source_extraction_id {
            return Err(laravel::Error::msg(
                "item extraction_id must exactly match the extraction-origin envelope source_extraction_id",
            ));
        }
        if envelope.source_extraction_id.is_none() && input.extraction_id.is_some() {
            return Err(laravel::Error::msg(
                "item extraction provenance is unsupported for non-extraction envelopes in v1",
            ));
        }

        let expected_currency: Option<String> = if let Some(account_id) = envelope.financial_account_id {
            db::query!(
                "SELECT currency_code FROM financial_accounts
                 WHERE workspace_id = {workspace_id} AND id = {account_id}"
            )
            .scalar()
            .await?
        } else {
            db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id}")
                .scalar()
                .await?
        };
        let Some(expected_currency) = expected_currency else {
            return Err(laravel::Error::msg("Workspace or financial account currency not found"));
        };
        if input.currency_code != expected_currency {
            return Err(laravel::Error::msg(format!(
                "Currency mismatch: row currency {} does not match account/workspace currency {expected_currency}; implicit FX conversion is not supported",
                input.currency_code
            )));
        }

        let dedupe_hash = item_dedupe_hash(ItemDedupeHashInput {
            workspace_id,
            target_kind: &envelope.target_kind,
            financial_account_id: envelope.financial_account_id,
            transaction_date: input.transaction_date,
            amount: input.amount.clone(),
            direction: input.direction.as_str(),
            description_normalized: &input.description_normalized,
            strong_reference: input.strong_reference.as_deref(),
        });

        let id = str::uuid();
        let row_index = input.row_index;
        let external_line_id = input.external_line_id;
        let transaction_date = input.transaction_date;
        let description = input.description;
        let description_normalized = input.description_normalized;
        let reference = input.reference;
        let reference_normalized = input.reference_normalized;
        let strong_reference = input.strong_reference;
        let amount = input.amount;
        let currency_code = input.currency_code;
        let direction = input.direction.as_str();
        let payee_name = input.payee_name;
        let payee_normalized = input.payee_normalized;
        let confidence = input.confidence;
        let extraction_id = input.extraction_id;
        let page = input.page;
        let bbox = input.bbox;
        let duplicate_metadata = input.duplicate_metadata;
        let raw_payload = input.raw_payload;
        let created_by = actor.user_id;
        let correlation_id = actor.correlation_id;

        let item: IngestionItem = db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, external_line_id, transaction_date,
                 description, description_normalized, reference, reference_normalized, strong_reference,
                 amount, currency_code, direction, payee_name, payee_normalized, confidence,
                 extraction_id, page, bbox, dedupe_hash, duplicate_metadata, raw_payload,
                 created_by, correlation_id
             )
             VALUES (
                 {id}, {workspace_id}, {envelope_id}, {row_index}, {external_line_id}, {transaction_date},
                 {description}, {description_normalized}, {reference}, {reference_normalized}, {strong_reference},
                 {amount}, {currency_code}, {direction}, {payee_name}, {payee_normalized}, {confidence},
                 {extraction_id}, {page}, {bbox}, {dedupe_hash}, {duplicate_metadata}, {raw_payload},
                 {created_by}, {correlation_id}
             )
             RETURNING *"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create ingestion item"))?;

        insert_event(EventInput {
            workspace_id,
            envelope_id,
            item_id: Some(item.id),
            artifact_id: None,
            actor,
            axis: EventAxis::ItemIngestion,
            event_type: "item.normalized",
            previous_state: None,
            next_state: Some(ItemIngestionState::Normalized.as_str()),
            reason: None,
            metadata: json!({ "row_index": row_index, "correlation_id": correlation_id }),
        })
        .await?;

        Ok(item)
    }

    pub async fn create_artifact(input: NewArtifact, actor: IngestionActor) -> laravel::Result<IngestionArtifact> {
        validate_sha256(&input.sha256, "artifact sha256")?;
        validate_required_text(&input.content_type, "content_type")?;
        if let Some(renderer_name) = input.renderer_name.as_deref() {
            validate_required_text(renderer_name, "renderer_name")?;
        }
        if let Some(renderer_version) = input.renderer_version.as_deref() {
            validate_required_text(renderer_version, "renderer_version")?;
        }
        if input.byte_size < 0 {
            return Err(laravel::Error::msg("artifact byte_size must be non-negative"));
        }
        validate_artifact_size_cap(&input)?;
        if input.retention_state == RetentionState::Purged {
            return Err(laravel::Error::msg("artifacts cannot be created already purged"));
        }
        if input.storage_backend == StorageBackend::ExternalKey {
            return Err(laravel::Error::msg(
                "external_key artifacts are not supported in v1; use hash-verified postgres_bytea storage",
            ));
        }
        match input.storage_backend {
            StorageBackend::PostgresBytea => {
                let Some(data) = input.data.as_ref() else {
                    return Err(laravel::Error::msg("postgres_bytea artifacts require data"));
                };
                if data.len() as i64 != input.byte_size {
                    return Err(laravel::Error::msg("artifact byte_size must match data length"));
                }
                let actual_sha256 = hex::encode(Sha256::digest(data));
                if actual_sha256 != input.sha256 {
                    return Err(laravel::Error::msg("artifact sha256 does not match inline data"));
                }
            }
            StorageBackend::ExternalKey => {
                if input.storage_key.as_deref().is_none_or(str::is_empty) {
                    return Err(laravel::Error::msg("external_key artifacts require storage_key"));
                }
                if input.data.is_some() {
                    return Err(laravel::Error::msg("external_key artifacts cannot inline data"));
                }
            }
        }

        let workspace_id = input.workspace_id;
        let envelope_id = input.envelope_id;
        let envelope_exists: Option<Uuid> = db::query!(
            "SELECT id FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .scalar()
        .await?;
        if envelope_exists.is_none() {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        }

        let id = str::uuid();
        let artifact_kind = input.artifact_kind.as_str();
        let storage_backend = input.storage_backend.as_str();
        let storage_key = input.storage_key;
        let data = input.data;
        let sha256 = input.sha256;
        let content_type = input.content_type.to_ascii_lowercase();
        let byte_size = input.byte_size;
        let page_index = input.page_index;
        let renderer_name = input.renderer_name;
        let renderer_version = input.renderer_version;
        let normalized_transform = input.normalized_transform;
        let retention_state = input.retention_state.as_str();
        let expires_at = input.expires_at;

        let artifact: IngestionArtifact = db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, storage_key, data,
                 sha256, content_type, byte_size, page_index, renderer_name, renderer_version,
                 normalized_transform, retention_state, expires_at
             )
             VALUES (
                 {id}, {workspace_id}, {envelope_id}, {artifact_kind}, {storage_backend}, {storage_key}, {data},
                 {sha256}, {content_type}, {byte_size}, {page_index}, {renderer_name}, {renderer_version},
                 {normalized_transform}, {retention_state}, {expires_at}
             )
             RETURNING *"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create ingestion artifact"))?;

        insert_event(EventInput {
            workspace_id,
            envelope_id,
            item_id: None,
            artifact_id: Some(artifact.id),
            actor,
            axis: EventAxis::Artifact,
            event_type: "artifact.registered",
            previous_state: None,
            next_state: Some(retention_state),
            reason: None,
            metadata: json!({ "artifact_kind": artifact_kind, "sha256": sha256 }),
        })
        .await?;

        Ok(artifact)
    }

    pub async fn purge_artifact(
        workspace_id: Uuid,
        artifact_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        #[derive(db::FromRow)]
        struct ArtifactRetentionRow {
            envelope_id: Uuid,
            retention_state: String,
            envelope_ingestion_state: String,
            envelope_source_extraction_id: Option<Uuid>,
        }

        let row: Option<ArtifactRetentionRow> = db::query!(
            "SELECT a.envelope_id, a.retention_state, e.ingestion_state AS envelope_ingestion_state,
                    e.source_extraction_id AS envelope_source_extraction_id
             FROM ingestion_artifacts a
             INNER JOIN ingestion_envelopes e
                 ON e.workspace_id = a.workspace_id AND e.id = a.envelope_id
             WHERE a.workspace_id = {workspace_id} AND a.id = {artifact_id}
             FOR UPDATE OF a, e"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(laravel::Error::msg("Ingestion artifact not found"));
        };
        if row.retention_state == RetentionState::Purged.as_str() {
            return Err(laravel::Error::msg("ingestion artifact is already purged"));
        }
        if row.envelope_source_extraction_id.is_some()
            && matches!(row.retention_state.as_str(), "retained" | "durable")
            && !matches!(row.envelope_ingestion_state.as_str(), "superseded" | "removed")
        {
            return Err(laravel::Error::msg(
                "retained extraction evidence cannot be purged while its envelope is nonterminal",
            ));
        }

        let previous_state = row.retention_state.as_str();
        db::query!(
            "UPDATE ingestion_artifacts
             SET retention_state = 'purged', data = NULL, purged_at = now(), updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {artifact_id} AND retention_state = {previous_state}"
        )
        .update()
        .await?;

        insert_event(EventInput {
            workspace_id,
            envelope_id: row.envelope_id,
            item_id: None,
            artifact_id: Some(artifact_id),
            actor,
            axis: EventAxis::Artifact,
            event_type: "artifact.purged",
            previous_state: Some(previous_state),
            next_state: Some(RetentionState::Purged.as_str()),
            reason,
            metadata: json!({}),
        })
        .await?;

        Ok(())
    }

    pub async fn transition_envelope_ingestion_state(
        workspace_id: Uuid,
        envelope_id: Uuid,
        next: EnvelopeIngestionState,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        Self::transition_envelope_ingestion_state_with_metadata(
            workspace_id,
            envelope_id,
            next,
            actor,
            reason,
            json!({}),
        )
        .await
    }

    pub async fn transition_envelope_ingestion_state_with_metadata(
        workspace_id: Uuid,
        envelope_id: Uuid,
        next: EnvelopeIngestionState,
        actor: IngestionActor,
        reason: Option<String>,
        metadata: Value,
    ) -> laravel::Result<()> {
        if !metadata.is_object() {
            return Err(laravel::Error::msg("ingestion transition metadata must be an object"));
        }
        #[derive(db::FromRow)]
        struct StateRow {
            ingestion_state: String,
        }

        let row: Option<StateRow> = db::query!(
            "SELECT ingestion_state FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        let current = EnvelopeIngestionState::parse(&row.ingestion_state)?;
        if !current.can_transition_to(next) {
            return Err(invalid_transition(
                "envelope ingestion",
                current.as_str(),
                next.as_str(),
            ));
        }

        let current_str = current.as_str();
        let next_str = next.as_str();
        let quarantine_reason = if next == EnvelopeIngestionState::Quarantined {
            reason.clone()
        } else {
            None
        };
        let removed_reason = if next == EnvelopeIngestionState::Removed {
            reason.clone()
        } else {
            None
        };
        db::query!(
            "UPDATE ingestion_envelopes
             SET ingestion_state = {next_str},
                 quarantine_reason = COALESCE({quarantine_reason}, quarantine_reason),
                 removed_reason = COALESCE({removed_reason}, removed_reason),
                 envelope_version = envelope_version + 1,
                 updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {envelope_id} AND ingestion_state = {current_str}"
        )
        .update()
        .await?;

        insert_event(EventInput {
            workspace_id,
            envelope_id,
            item_id: None,
            artifact_id: None,
            actor,
            axis: EventAxis::EnvelopeIngestion,
            event_type: "envelope.ingestion_state_changed",
            previous_state: Some(current_str),
            next_state: Some(next_str),
            reason: reason.clone(),
            metadata,
        })
        .await?;

        if matches!(
            next,
            EnvelopeIngestionState::Superseded | EnvelopeIngestionState::Removed
        ) {
            propagate_envelope_terminal_to_items(workspace_id, envelope_id, next, actor, reason).await?;
        }
        Ok(())
    }

    pub async fn supersede_envelope(
        workspace_id: Uuid,
        envelope_id: Uuid,
        replacement_envelope_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        if envelope_id == replacement_envelope_id {
            return Err(laravel::Error::msg("an envelope cannot supersede itself"));
        }
        let replacement_exists: Option<Uuid> = db::query!(
            "SELECT id FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {replacement_envelope_id}"
        )
        .scalar()
        .await?;
        if replacement_exists.is_none() {
            return Err(laravel::Error::msg("replacement ingestion envelope not found"));
        }
        db::query!(
            "UPDATE ingestion_envelopes
             SET superseded_by = {replacement_envelope_id}, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .update()
        .await?;
        Self::transition_envelope_ingestion_state(
            workspace_id,
            envelope_id,
            EnvelopeIngestionState::Superseded,
            actor,
            reason,
        )
        .await
    }

    pub async fn transition_item_ingestion_state(
        workspace_id: Uuid,
        item_id: Uuid,
        next: ItemIngestionState,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        transition_item_state(
            workspace_id,
            item_id,
            StateAxis::ItemIngestion,
            next.as_str(),
            actor,
            reason,
        )
        .await
    }

    pub async fn transition_review_state(
        workspace_id: Uuid,
        item_id: Uuid,
        next: ReviewState,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        transition_item_state(workspace_id, item_id, StateAxis::Review, next.as_str(), actor, reason).await
    }

    pub async fn transition_commit_state(
        workspace_id: Uuid,
        item_id: Uuid,
        next: CommitState,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        if matches!(
            next,
            CommitState::JournalDraftCommitted
                | CommitState::JournalPostCommitted
                | CommitState::StatementLineCommitted
                | CommitState::CommitFailed
        ) {
            return Err(laravel::Error::msg(
                "commit outcome transitions require record_commit_transition with linkage or failure metadata",
            ));
        }
        transition_item_state(workspace_id, item_id, StateAxis::Commit, next.as_str(), actor, reason).await
    }

    pub async fn record_commit_transition(
        workspace_id: Uuid,
        item_id: Uuid,
        next: CommitState,
        linkage: CommitLinkage,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        #[derive(db::FromRow)]
        struct ItemCommitRow {
            commit_state: String,
            target_kind: String,
            envelope_id: Uuid,
        }

        let row: Option<ItemCommitRow> = db::query!(
            "SELECT i.commit_state, e.target_kind, i.envelope_id
             FROM ingestion_items i
             INNER JOIN ingestion_envelopes e
                 ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
             WHERE i.workspace_id = {workspace_id} AND i.id = {item_id}
             FOR UPDATE OF i"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(laravel::Error::msg("Ingestion item not found"));
        };
        let current = CommitState::parse(&row.commit_state)?;
        if !current.can_transition_to(next) {
            return Err(invalid_transition("commit", current.as_str(), next.as_str()));
        }
        let next_str = next.as_str();

        match linkage {
            CommitLinkage::Journal {
                journal_id,
                status,
                entry_number,
                idempotency_key,
                source,
            } => {
                let expected_state = match status {
                    JournalCommitStatus::Draft => CommitState::JournalDraftCommitted,
                    JournalCommitStatus::Posted | JournalCommitStatus::Void => CommitState::JournalPostCommitted,
                };
                if next != expected_state {
                    return Err(laravel::Error::msg(
                        "journal linkage does not match the requested commit state",
                    ));
                }
                if row.target_kind != IngestionTargetKind::LedgerTransactionCandidate.as_str() {
                    return Err(laravel::Error::msg(
                        "journal commit linkage requires a ledger transaction candidate envelope",
                    ));
                }
                validate_required_text(&entry_number, "committed_entry_number")?;
                let status_str = status.as_str();
                #[derive(db::FromRow)]
                struct JournalLinkageRow {
                    status: String,
                    entry_number: String,
                }
                let actual: Option<JournalLinkageRow> = db::query!(
                    "SELECT status, entry_number FROM journal_headers
                     WHERE workspace_id = {workspace_id} AND id = {journal_id}"
                )
                .select_one_as()
                .await?;
                if actual.as_ref().map(|row| row.status.as_str()) != Some(status_str)
                    || actual.as_ref().map(|row| row.entry_number.as_str()) != Some(entry_number.as_str())
                {
                    return Err(laravel::Error::msg(
                        "committed journal linkage does not match the journal status and entry number in this workspace",
                    ));
                }
                let source_str = source.as_str();
                db::query!(
                    "UPDATE ingestion_items
                     SET commit_state = {next_str},
                         committed_journal_id = {journal_id},
                         committed_journal_status = {status_str},
                         committed_entry_number = {entry_number},
                         committed_statement_line_id = NULL,
                         committed_reconciliation_id = NULL,
                         commit_idempotency_key = {idempotency_key},
                         commit_applied_at = now(),
                         commit_failure_reason = NULL,
                         commit_source = {source_str},
                         version = version + 1,
                         updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {item_id}"
                )
                .update()
                .await?;
            }
            CommitLinkage::StatementLine {
                statement_line_id,
                reconciliation_id,
                idempotency_key,
                source,
            } => {
                if next != CommitState::StatementLineCommitted {
                    return Err(laravel::Error::msg(
                        "statement-line linkage does not match the requested commit state",
                    ));
                }
                if row.target_kind != IngestionTargetKind::ReconciliationStatementCandidate.as_str() {
                    return Err(laravel::Error::msg(
                        "statement-line commit linkage requires a reconciliation statement candidate envelope",
                    ));
                }
                let actual_reconciliation_id: Option<Uuid> = db::query!(
                    "SELECT reconciliation_id FROM statement_lines
                     WHERE workspace_id = {workspace_id} AND id = {statement_line_id}"
                )
                .scalar()
                .await?;
                if actual_reconciliation_id != Some(reconciliation_id) {
                    return Err(laravel::Error::msg(
                        "committed statement-line linkage does not belong to the linked reconciliation in this workspace",
                    ));
                }
                let source_str = source.as_str();
                db::query!(
                    "UPDATE ingestion_items
                     SET commit_state = {next_str},
                         committed_journal_id = NULL,
                         committed_journal_status = NULL,
                         committed_entry_number = NULL,
                         committed_statement_line_id = {statement_line_id},
                         committed_reconciliation_id = {reconciliation_id},
                         commit_idempotency_key = {idempotency_key},
                         commit_applied_at = now(),
                         commit_failure_reason = NULL,
                         commit_source = {source_str},
                         version = version + 1,
                         updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {item_id}"
                )
                .update()
                .await?;
            }
            CommitLinkage::Failure {
                failure_reason,
                idempotency_key,
                source,
            } => {
                if next != CommitState::CommitFailed {
                    return Err(laravel::Error::msg("failure linkage requires the commit_failed state"));
                }
                validate_required_text(&failure_reason, "commit_failure_reason")?;
                let source_str = source.map(|source| source.as_str());
                db::query!(
                    "UPDATE ingestion_items
                     SET commit_state = {next_str},
                         committed_journal_id = NULL,
                         committed_journal_status = NULL,
                         committed_entry_number = NULL,
                         committed_statement_line_id = NULL,
                         committed_reconciliation_id = NULL,
                         commit_failure_reason = {failure_reason},
                         commit_idempotency_key = {idempotency_key},
                         commit_applied_at = NULL,
                         commit_source = {source_str},
                         version = version + 1,
                         updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {item_id}"
                )
                .update()
                .await?;
            }
        }

        let current_str = current.as_str();
        insert_event(EventInput {
            workspace_id,
            envelope_id: row.envelope_id,
            item_id: Some(item_id),
            artifact_id: None,
            actor,
            axis: EventAxis::Commit,
            event_type: "item.commit_state_changed",
            previous_state: Some(current_str),
            next_state: Some(next_str),
            reason,
            metadata: json!({}),
        })
        .await
    }

    pub async fn sync_voided_journal_commits(
        workspace_id: Uuid,
        journal_id: Uuid,
        entry_number: &str,
        actor: IngestionActor,
    ) -> laravel::Result<Vec<Uuid>> {
        #[derive(db::FromRow)]
        struct LinkedRow {
            id: Uuid,
            envelope_id: Uuid,
        }
        let rows: Vec<LinkedRow> = db::query!(
            "SELECT id, envelope_id
             FROM ingestion_items
             WHERE workspace_id = {workspace_id}
               AND committed_journal_id = {journal_id}
               AND commit_state = 'journal_post_committed'
               AND committed_journal_status = 'posted'
             ORDER BY id
             FOR UPDATE"
        )
        .select_as()
        .await?;
        let mut item_ids = Vec::with_capacity(rows.len());
        for row in rows {
            let void_status = "void";
            db::query!(
                "UPDATE ingestion_items
                 SET committed_journal_status = {void_status},
                     version = version + 1,
                     updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {row.id}"
            )
            .update()
            .await?;
            insert_event(EventInput {
                workspace_id,
                envelope_id: row.envelope_id,
                item_id: Some(row.id),
                artifact_id: None,
                actor,
                axis: EventAxis::Commit,
                event_type: "item.committed_journal_status_synced",
                previous_state: Some("posted"),
                next_state: Some("void"),
                reason: Some("linked posted journal was voided; terminal commit state is preserved".into()),
                metadata: json!({ "journal_id": journal_id, "entry_number": entry_number }),
            })
            .await?;
            item_ids.push(row.id);
        }
        Ok(item_ids)
    }

    /// Unlinks rows whose nonterminal committed draft is being deleted. The deletion
    /// retires active journal linkage, while this event preserves the provenance needed
    /// to explain why the row returned to pre-commit evaluation.
    pub async fn reset_deleted_journal_commits(
        workspace_id: Uuid,
        journal_id: Uuid,
        actor: IngestionActor,
    ) -> laravel::Result<Vec<Uuid>> {
        #[derive(db::FromRow)]
        struct LinkedCommitRow {
            id: Uuid,
            envelope_id: Uuid,
            commit_state: String,
            committed_entry_number: Option<String>,
        }

        let rows: Vec<LinkedCommitRow> = db::query!(
            "SELECT id, envelope_id, commit_state, committed_entry_number
             FROM ingestion_items
             WHERE workspace_id = {workspace_id}
               AND committed_journal_id = {journal_id}
               AND commit_state = 'journal_draft_committed'
             ORDER BY id
             FOR UPDATE"
        )
        .select_as()
        .await?;

        let mut item_ids = Vec::with_capacity(rows.len());
        for row in rows {
            let not_ready = CommitState::NotReady.as_str();
            db::query!(
                "UPDATE ingestion_items
                 SET commit_state = {not_ready},
                     committed_journal_id = NULL,
                     committed_journal_status = NULL,
                     committed_entry_number = NULL,
                     committed_statement_line_id = NULL,
                     committed_reconciliation_id = NULL,
                     commit_idempotency_key = NULL,
                     commit_applied_at = NULL,
                     commit_failure_reason = NULL,
                     commit_source = NULL,
                     version = version + 1,
                     updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {row.id}"
            )
            .update()
            .await?;
            insert_event(EventInput {
                workspace_id,
                envelope_id: row.envelope_id,
                item_id: Some(row.id),
                artifact_id: None,
                actor,
                axis: EventAxis::Commit,
                event_type: "item.commit_state_changed",
                previous_state: Some(row.commit_state.as_str()),
                next_state: Some(not_ready),
                reason: Some(
                    "committed draft journal was deleted before posting; row returned for recommit authorization"
                        .into(),
                ),
                metadata: json!({
                    "deleted_journal_id": journal_id,
                    "deleted_entry_number": row.committed_entry_number,
                }),
            })
            .await?;
            item_ids.push(row.id);
        }
        Ok(item_ids)
    }

    pub async fn reopen_rejected_item(
        workspace_id: Uuid,
        item_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        #[derive(db::FromRow)]
        struct Row {
            ingestion_state: String,
            review_state: String,
            commit_state: String,
        }

        if actor.actor_type != ActorType::User {
            return Err(laravel::Error::msg(
                "rejected rows can reopen only through explicit user action",
            ));
        }

        let row: Option<Row> = db::query!(
            "SELECT ingestion_state, review_state, commit_state FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(laravel::Error::msg("Ingestion item not found"));
        };
        if row.review_state != ReviewState::Rejected.as_str()
            || row.commit_state != CommitState::CommitNotApplicable.as_str()
        {
            return Err(laravel::Error::msg(
                "Only rejected items with no applicable commit can be reopened through this transition",
            ));
        }
        if matches!(row.ingestion_state.as_str(), "superseded" | "removed") {
            return Err(laravel::Error::msg(
                "commit_not_applicable is terminal for superseded or removed ingestion rows",
            ));
        }

        transition_review_state_inner(
            workspace_id,
            item_id,
            ReviewState::Unreviewed,
            actor,
            reason.clone(),
            true,
        )
        .await?;
        transition_commit_state_inner(workspace_id, item_id, CommitState::NotReady, actor, reason, true).await
    }

    pub async fn set_financial_account(
        workspace_id: Uuid,
        envelope_id: Uuid,
        financial_account_id: Uuid,
        actor: IngestionActor,
    ) -> laravel::Result<()> {
        #[derive(db::FromRow, PartialEq, Eq)]
        struct EnvelopeRow {
            target_kind: String,
            financial_account_id: Option<Uuid>,
            ingestion_state: String,
        }

        // Discover the current and target scopes first, then acquire cooperative account
        // tokens in deterministic order before locking the envelope. This composes with the
        // commit bridges' financial-account -> workspace/envelope order. A concurrent scope
        // change during discovery fails closed and can be retried.
        let envelope_shape: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, financial_account_id, ingestion_state FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let Some(envelope_shape) = envelope_shape else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        let mut scope_ids = vec![financial_account_id];
        if let Some(current_account_id) = envelope_shape.financial_account_id {
            scope_ids.push(current_account_id);
        }
        lock_financial_account_scopes(workspace_id, scope_ids).await?;
        if envelope_shape.financial_account_id.is_none() {
            db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR SHARE")
                .statement()
                .await?;
        }

        let envelope: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, financial_account_id, ingestion_state FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        if envelope != envelope_shape {
            return Err(laravel::Error::msg(
                "ingestion envelope scope changed while acquiring canonical locks; retry the correction",
            ));
        }
        if matches!(envelope.ingestion_state.as_str(), "superseded" | "removed") {
            return Err(laravel::Error::msg(
                "financial_account_id cannot change on superseded or removed envelopes",
            ));
        }

        let account_currency: Option<String> = db::query!(
            "SELECT currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}"
        )
        .scalar()
        .await?;
        let Some(account_currency) = account_currency else {
            return Err(laravel::Error::msg("Financial account not found in workspace"));
        };

        #[derive(db::FromRow)]
        struct ItemHashRow {
            id: Uuid,
            transaction_date: Date,
            amount: Decimal,
            currency_code: String,
            direction: String,
            description_normalized: String,
            strong_reference: Option<String>,
            review_state: String,
            commit_state: String,
            has_open_proposal: bool,
        }

        let item_ids: Vec<Uuid> = db::query!(
            "SELECT id FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND envelope_id = {envelope_id}
             ORDER BY id"
        )
        .select_as()
        .await?;
        lock_items_in_canonical_order(workspace_id, item_ids).await?;
        let rows: Vec<ItemHashRow> = db::query!(
            "SELECT item.id, item.transaction_date, item.amount, item.currency_code, item.direction,
                    item.description_normalized, item.strong_reference, item.review_state, item.commit_state,
                    EXISTS(
                        SELECT 1 FROM proposal_items proposal
                        WHERE proposal.workspace_id = item.workspace_id
                          AND proposal.ingestion_item_id = item.id
                          AND proposal.open_status IS NOT NULL
                    ) AS has_open_proposal
             FROM ingestion_items item
             WHERE item.workspace_id = {workspace_id} AND item.envelope_id = {envelope_id}
             ORDER BY item.id"
        )
        .select_as()
        .await?;

        if rows.iter().any(|row| {
            row.review_state == ReviewState::ProposalOpen.as_str()
                || row.has_open_proposal
                || matches!(
                    row.commit_state.as_str(),
                    "commit_in_progress"
                        | "journal_draft_committed"
                        | "journal_post_committed"
                        | "statement_line_committed"
                )
        }) {
            return Err(laravel::Error::msg(
                "financial_account_id cannot change while proposals are open or rows are committed/in progress",
            ));
        }
        if rows.iter().any(|row| row.currency_code != account_currency) {
            return Err(laravel::Error::msg(
                "financial account currency differs from staged row currency; implicit FX conversion is not supported",
            ));
        }

        let scope_changed = envelope.financial_account_id != Some(financial_account_id);
        let actor_type = actor.actor_type.as_str();
        let actor_user_id_text = actor.user_id.map(|id| id.to_string()).unwrap_or_default();
        let actor_correlation_id_text = actor.correlation_id.to_string();
        db::query!("SELECT set_config('app.ingestion_scope_correction_actor_type', {actor_type}, true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_scope_correction_actor_user_id', {actor_user_id_text}, true)")
            .statement()
            .await?;
        db::query!(
            "SELECT set_config('app.ingestion_scope_correction_correlation_id', {actor_correlation_id_text}, true)"
        )
        .statement()
        .await?;
        db::query!(
            "UPDATE ingestion_envelopes
             SET financial_account_id = {financial_account_id}, envelope_version = envelope_version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .update()
        .await?;
        db::query!("SELECT set_config('app.ingestion_scope_correction_actor_type', '', true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_scope_correction_actor_user_id', '', true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_scope_correction_correlation_id', '', true)")
            .statement()
            .await?;

        for row in rows {
            let hash = item_dedupe_hash(ItemDedupeHashInput {
                workspace_id,
                target_kind: &envelope.target_kind,
                financial_account_id: Some(financial_account_id),
                transaction_date: row.transaction_date,
                amount: row.amount,
                direction: &row.direction,
                description_normalized: &row.description_normalized,
                strong_reference: row.strong_reference.as_deref(),
            });
            let item_id = row.id;
            db::query!(
                "UPDATE ingestion_items
                 SET dedupe_hash = {hash}, version = version + 1, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {item_id} AND dedupe_hash <> {hash}"
            )
            .update()
            .await?;
            if row.commit_state == CommitState::ReadyToCommit.as_str() {
                let current_commit_state: Option<String> = db::query!(
                    "SELECT commit_state FROM ingestion_items
                     WHERE workspace_id = {workspace_id} AND id = {item_id}"
                )
                .scalar()
                .await?;
                if scope_changed {
                    if current_commit_state.as_deref() != Some(CommitState::NotReady.as_str()) {
                        return Err(laravel::Error::msg(format!(
                            "financial account correction left unexpected commit state for item {item_id}: {current_commit_state:?}"
                        )));
                    }
                } else if current_commit_state.as_deref() == Some(CommitState::ReadyToCommit.as_str()) {
                    transition_commit_state_inner(
                        workspace_id,
                        item_id,
                        CommitState::NotReady,
                        actor,
                        Some("financial account change invalidated commit readiness".to_string()),
                        false,
                    )
                    .await?;
                } else {
                    return Err(laravel::Error::msg(format!(
                        "financial account correction left unexpected commit state for item {item_id}: {current_commit_state:?}"
                    )));
                }
            }
        }

        insert_event(EventInput {
            workspace_id,
            envelope_id,
            item_id: None,
            artifact_id: None,
            actor,
            axis: EventAxis::EnvelopeAccount,
            event_type: "envelope.financial_account_changed",
            previous_state: None,
            next_state: None,
            reason: None,
            metadata: json!({
                "previous_financial_account_id": envelope.financial_account_id,
                "next_financial_account_id": financial_account_id,
                "dedupe_recomputed": true,
                "simulations_invalidated": true,
                "proposals_invalidated": true
            }),
        })
        .await
    }
}

#[derive(Debug, Clone, Copy)]
enum StateAxis {
    ItemIngestion,
    Review,
    Commit,
}

async fn transition_item_state(
    workspace_id: Uuid,
    item_id: Uuid,
    axis: StateAxis,
    next: &str,
    actor: IngestionActor,
    reason: Option<String>,
) -> laravel::Result<()> {
    match axis {
        StateAxis::ItemIngestion => {
            let next = ItemIngestionState::parse(next)?;
            transition_item_ingestion_state_inner(workspace_id, item_id, next, actor, reason).await
        }
        StateAxis::Review => {
            let next = ReviewState::parse(next)?;
            transition_review_state_inner(workspace_id, item_id, next, actor, reason, false).await
        }
        StateAxis::Commit => {
            let next = CommitState::parse(next)?;
            transition_commit_state_inner(workspace_id, item_id, next, actor, reason, false).await
        }
    }
}

async fn transition_item_ingestion_state_inner(
    workspace_id: Uuid,
    item_id: Uuid,
    next: ItemIngestionState,
    actor: IngestionActor,
    reason: Option<String>,
) -> laravel::Result<()> {
    let (envelope_id, current) = lock_item_state(workspace_id, item_id, "ingestion_state").await?;
    let current = ItemIngestionState::parse(&current)?;
    if !current.can_transition_to(next) {
        return Err(invalid_transition("item ingestion", current.as_str(), next.as_str()));
    }
    let current_str = current.as_str();
    let next_str = next.as_str();
    db::query!(
        "UPDATE ingestion_items
         SET ingestion_state = {next_str}, version = version + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {item_id} AND ingestion_state = {current_str}"
    )
    .update()
    .await?;
    insert_event(EventInput {
        workspace_id,
        envelope_id,
        item_id: Some(item_id),
        artifact_id: None,
        actor,
        axis: EventAxis::ItemIngestion,
        event_type: "item.ingestion_state_changed",
        previous_state: Some(current_str),
        next_state: Some(next_str),
        reason,
        metadata: json!({}),
    })
    .await
}

async fn transition_review_state_inner(
    workspace_id: Uuid,
    item_id: Uuid,
    next: ReviewState,
    actor: IngestionActor,
    reason: Option<String>,
    allow_rejected_reopen: bool,
) -> laravel::Result<()> {
    let (envelope_id, current) = lock_item_state(workspace_id, item_id, "review_state").await?;
    let current = ReviewState::parse(&current)?;
    if current == ReviewState::Rejected
        && matches!(next, ReviewState::Unreviewed | ReviewState::NeedsReview)
        && !allow_rejected_reopen
    {
        return Err(laravel::Error::msg(
            "rejected rows can reopen only through the explicit rejected-item reopen transition",
        ));
    }
    if !current.can_transition_to(next) {
        return Err(invalid_transition("review", current.as_str(), next.as_str()));
    }
    let commit_state: Option<String> = db::query!(
        "SELECT commit_state FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}"
    )
    .scalar()
    .await?;
    if let Some(commit_state) = commit_state {
        let commit_state = CommitState::parse(&commit_state)?;
        if matches!(
            commit_state,
            CommitState::CommitInProgress
                | CommitState::JournalDraftCommitted
                | CommitState::JournalPostCommitted
                | CommitState::StatementLineCommitted
        ) {
            return Err(laravel::Error::msg(
                "review/proposal state cannot change after commit begins or commit linkage exists",
            ));
        }
    }
    let current_str = current.as_str();
    let next_str = next.as_str();
    db::query!(
        "UPDATE ingestion_items
         SET review_state = {next_str}, version = version + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {item_id} AND review_state = {current_str}"
    )
    .update()
    .await?;
    insert_event(EventInput {
        workspace_id,
        envelope_id,
        item_id: Some(item_id),
        artifact_id: None,
        actor,
        axis: EventAxis::Review,
        event_type: "item.review_state_changed",
        previous_state: Some(current_str),
        next_state: Some(next_str),
        reason,
        metadata: json!({}),
    })
    .await
}

async fn ensure_statement_evidence_complete(workspace_id: Uuid, envelope_id: Uuid) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct EnvelopeEvidenceShape {
        source_channel: String,
        source_extraction_id: Option<Uuid>,
    }

    let envelope: Option<EnvelopeEvidenceShape> = db::query!(
        "SELECT source_channel, source_extraction_id
         FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
    )
    .select_one_as()
    .await?;
    let Some(envelope) = envelope else {
        return Err(laravel::Error::msg("Ingestion envelope not found"));
    };
    let statement_source = matches!(
        envelope.source_channel.as_str(),
        x if x == SourceChannel::PdfStatement.as_str() || x == SourceChannel::ImageStatement.as_str()
    );
    if !statement_source && envelope.source_extraction_id.is_none() {
        return Ok(());
    }

    if envelope.source_extraction_id.is_none() {
        return Err(laravel::Error::msg("missing_extraction_evidence_provenance"));
    }
    db::query!("SELECT assert_ingestion_statement_evidence_complete({workspace_id}, {envelope_id})")
        .statement()
        .await?;
    Ok(())
}

async fn transition_commit_state_inner(
    workspace_id: Uuid,
    item_id: Uuid,
    next: CommitState,
    actor: IngestionActor,
    reason: Option<String>,
    allow_rejected_reopen: bool,
) -> laravel::Result<()> {
    let (envelope_id, current) = lock_item_state(workspace_id, item_id, "commit_state").await?;
    let current = CommitState::parse(&current)?;
    if current == CommitState::CommitNotApplicable && next == CommitState::NotReady && !allow_rejected_reopen {
        return Err(laravel::Error::msg(
            "commit_not_applicable can reopen only through the explicit rejected-item reopen transition",
        ));
    }
    if !current.can_transition_to(next) {
        return Err(invalid_transition("commit", current.as_str(), next.as_str()));
    }
    if matches!(next, CommitState::ReadyToCommit | CommitState::CommitInProgress) {
        let ingestion_state: Option<String> = db::query!(
            "SELECT ingestion_state FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .scalar()
        .await?;
        if ingestion_state.as_deref() != Some(ItemIngestionState::Normalized.as_str()) {
            return Err(laravel::Error::msg(
                "only normalized ingestion rows can become ready to commit or enter commit",
            ));
        }
        ensure_statement_evidence_complete(workspace_id, envelope_id).await?;
    }
    let current_str = current.as_str();
    let next_str = next.as_str();
    db::query!(
        "UPDATE ingestion_items
         SET commit_state = {next_str},
             committed_journal_id = NULL,
             committed_journal_status = NULL,
             committed_entry_number = NULL,
             committed_statement_line_id = NULL,
             committed_reconciliation_id = NULL,
             commit_applied_at = NULL,
             version = version + 1,
             updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {item_id} AND commit_state = {current_str}"
    )
    .update()
    .await?;
    insert_event(EventInput {
        workspace_id,
        envelope_id,
        item_id: Some(item_id),
        artifact_id: None,
        actor,
        axis: EventAxis::Commit,
        event_type: "item.commit_state_changed",
        previous_state: Some(current_str),
        next_state: Some(next_str),
        reason,
        metadata: json!({}),
    })
    .await
}

async fn propagate_envelope_terminal_to_items(
    workspace_id: Uuid,
    envelope_id: Uuid,
    terminal_state: EnvelopeIngestionState,
    actor: IngestionActor,
    reason: Option<String>,
) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct ItemIdRow {
        id: Uuid,
    }

    let item_state = match terminal_state {
        EnvelopeIngestionState::Superseded => ItemIngestionState::Superseded,
        EnvelopeIngestionState::Removed => ItemIngestionState::Removed,
        _ => return Err(laravel::Error::msg("not an envelope terminal propagation state")),
    };
    let rows: Vec<ItemIdRow> = db::query!(
        "SELECT id FROM ingestion_items
         WHERE workspace_id = {workspace_id}
           AND envelope_id = {envelope_id}
           AND ingestion_state IN ('normalized', 'quarantined')
         ORDER BY id"
    )
    .select_as()
    .await?;
    for row in rows {
        transition_item_ingestion_state_inner(workspace_id, row.id, item_state, actor, reason.clone()).await?;
    }
    Ok(())
}

async fn lock_item_state(workspace_id: Uuid, item_id: Uuid, column: &str) -> laravel::Result<(Uuid, String)> {
    #[derive(db::FromRow)]
    struct Row {
        envelope_id: Uuid,
        ingestion_state: String,
        review_state: String,
        commit_state: String,
    }

    let row: Option<Row> = db::query!(
        "SELECT envelope_id, ingestion_state, review_state, commit_state
         FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?;
    let Some(row) = row else {
        return Err(laravel::Error::msg("Ingestion item not found"));
    };

    let state = match column {
        "ingestion_state" => row.ingestion_state,
        "review_state" => row.review_state,
        "commit_state" => row.commit_state,
        _ => return Err(laravel::Error::msg("unknown item state axis")),
    };
    Ok((row.envelope_id, state))
}

struct EventInput<'a> {
    workspace_id: Uuid,
    envelope_id: Uuid,
    item_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    actor: IngestionActor,
    axis: EventAxis,
    event_type: &'a str,
    previous_state: Option<&'a str>,
    next_state: Option<&'a str>,
    reason: Option<String>,
    metadata: Value,
}

async fn insert_event(input: EventInput<'_>) -> laravel::Result<()> {
    let EventInput {
        workspace_id,
        envelope_id,
        item_id,
        artifact_id,
        actor,
        axis,
        event_type,
        previous_state,
        next_state,
        reason,
        metadata,
    } = input;
    if actor.actor_type == ActorType::User && actor.user_id.is_none() {
        return Err(laravel::Error::msg("user ingestion events require actor_user_id"));
    }
    let id = str::uuid();
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    let axis_str = axis.as_str();
    db::query!(
        "INSERT INTO ingestion_events (
             id, workspace_id, envelope_id, item_id, artifact_id, actor_type, actor_user_id,
             axis, event_type, previous_state, next_state, reason, metadata, correlation_id
         )
         VALUES (
             {id}, {workspace_id}, {envelope_id}, {item_id}, {artifact_id}, {actor_type}, {actor_user_id},
             {axis_str}, {event_type}, {previous_state}, {next_state}, {reason}, {metadata}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

fn validate_item_input(input: &NewItem) -> laravel::Result<()> {
    if input.row_index < 0 {
        return Err(laravel::Error::msg("row_index must be non-negative"));
    }
    validate_required_text(&input.description, "description")?;
    validate_required_text(&input.description_normalized, "description_normalized")?;
    if input.currency_code.len() != 3 || !input.currency_code.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(laravel::Error::msg(
            "currency_code must be a three-letter uppercase code",
        ));
    }
    if input.amount.fractional_digit_count() > 8 {
        return Err(laravel::Error::msg("amount cannot exceed scale 8"));
    }
    if input.amount == Decimal::from(0) {
        return Err(laravel::Error::msg("amount must be non-zero"));
    }
    if input
        .confidence
        .as_ref()
        .is_some_and(|confidence| confidence.fractional_digit_count() > 3)
    {
        return Err(laravel::Error::msg("confidence cannot exceed scale 3"));
    }
    match input.direction {
        ItemDirection::Inflow if input.amount <= Decimal::from(0) => {
            return Err(laravel::Error::msg("inflow amount must be positive"));
        }
        ItemDirection::Outflow if input.amount >= Decimal::from(0) => {
            return Err(laravel::Error::msg("outflow amount must be negative"));
        }
        _ => {}
    }
    if let Some(confidence) = input.confidence.clone()
        && (confidence < Decimal::from(0) || confidence > Decimal::from(1))
    {
        return Err(laravel::Error::msg("confidence must be between 0 and 1"));
    }
    if let Some(page) = input.page
        && page < 0
    {
        return Err(laravel::Error::msg("page must be non-negative"));
    }
    if let Some(bbox) = input.bbox.as_ref() {
        validate_bbox(bbox)?;
    }
    if let Some(raw_payload) = input.raw_payload.as_ref()
        && serde_json::to_vec(raw_payload)?.len() > MAX_RAW_PAYLOAD_JSON_BYTES
    {
        return Err(laravel::Error::msg("raw_payload exceeds 64 KiB"));
    }
    if !input.duplicate_metadata.is_object() {
        return Err(laravel::Error::msg("duplicate_metadata must be a JSON object"));
    }
    Ok(())
}

fn validate_artifact_size_cap(input: &NewArtifact) -> laravel::Result<()> {
    validate_upload_size_cap(&input.content_type, input.byte_size)
}

fn validate_upload_size_cap(content_type: &str, byte_size: i64) -> laravel::Result<()> {
    let content_type = content_type.to_ascii_lowercase();
    let is_csv = content_type == "text/csv" || content_type == "application/csv" || content_type == "text/plain";
    let is_document = matches!(
        content_type.as_str(),
        "application/pdf" | "image/png" | "image/jpeg" | "image/webp"
    );
    let is_json = content_type == "application/json";
    if !is_csv && !is_document && !is_json {
        return Err(laravel::Error::msg(format!(
            "unsupported ingestion artifact content type {content_type}; supported types are CSV text/csv/application/csv/text/plain, application/pdf, image/png, image/jpeg, image/webp, and application/json"
        )));
    }
    if is_csv && byte_size > MAX_CSV_ARTIFACT_BYTES {
        return Err(laravel::Error::msg("CSV artifacts cannot exceed 10 MiB"));
    }
    if is_document && byte_size > MAX_DOCUMENT_ARTIFACT_BYTES {
        return Err(laravel::Error::msg("PDF/image artifacts cannot exceed 15 MiB"));
    }
    if is_json && byte_size > MAX_JSON_ARTIFACT_BYTES {
        return Err(laravel::Error::msg("JSON artifacts cannot exceed 1 MiB"));
    }
    Ok(())
}

fn validate_bbox(value: &Value) -> laravel::Result<()> {
    if serde_json::to_vec(value)?.len() > MAX_BBOX_JSON_BYTES {
        return Err(laravel::Error::msg("bbox exceeds 16 KiB"));
    }
    let values = value
        .as_array()
        .filter(|values| values.len() == 4)
        .ok_or_else(|| laravel::Error::msg("bbox must be a four-element array"))?;
    let mut coordinates = [0_i64; 4];
    for (index, value) in values.iter().enumerate() {
        let Some(number) = value.as_i64() else {
            return Err(laravel::Error::msg("bbox coordinates must be integers"));
        };
        if !(0..=BBOX_SCALE).contains(&number) {
            return Err(laravel::Error::msg(
                "bbox coordinates must be in the 0..=1000 page scale",
            ));
        }
        coordinates[index] = number;
    }
    let [ymin, xmin, ymax, xmax] = coordinates;
    if ymin >= ymax || xmin >= xmax {
        return Err(laravel::Error::msg(
            "bbox minimum coordinates must be less than maximum coordinates",
        ));
    }
    Ok(())
}

fn validate_required_text(value: &str, field: &str) -> laravel::Result<()> {
    if value.trim().is_empty() {
        return Err(laravel::Error::msg(format!("{field} is required")));
    }
    Ok(())
}

fn validate_sha256(value: &str, field: &str) -> laravel::Result<()> {
    let valid = value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(laravel::Error::msg(format!(
            "{field} must be a lowercase SHA-256 hex digest"
        )));
    }
    Ok(())
}

fn invalid_transition(axis: &str, current: &str, next: &str) -> laravel::Error {
    laravel::Error::msg(format!("Invalid {axis} transition: {current} -> {next}"))
}

#[derive(Debug, Clone)]
pub struct ItemDedupeHashInput<'a> {
    pub workspace_id: Uuid,
    pub target_kind: &'a str,
    pub financial_account_id: Option<Uuid>,
    pub transaction_date: Date,
    pub amount: Decimal,
    pub direction: &'a str,
    pub description_normalized: &'a str,
    pub strong_reference: Option<&'a str>,
}

pub fn item_dedupe_hash(input: ItemDedupeHashInput<'_>) -> String {
    let mut bytes = b"books.ingestion_item_dedupe.v1\0".to_vec();
    push_hash_component(&mut bytes, Some(input.workspace_id.to_string().as_bytes()));
    push_hash_component(&mut bytes, Some(input.target_kind.as_bytes()));
    push_hash_component(
        &mut bytes,
        input
            .financial_account_id
            .map(|id| id.to_string())
            .as_deref()
            .map(str::as_bytes),
    );
    push_hash_component(&mut bytes, Some(input.transaction_date.to_string().as_bytes()));
    push_hash_component(&mut bytes, Some(input.amount.normalized().to_string().as_bytes()));
    push_hash_component(&mut bytes, Some(input.direction.as_bytes()));
    push_hash_component(&mut bytes, Some(input.description_normalized.as_bytes()));
    push_hash_component(&mut bytes, input.strong_reference.map(str::as_bytes));
    hex::encode(Sha256::digest(bytes))
}

fn push_hash_component(bytes: &mut Vec<u8>, value: Option<&[u8]>) {
    match value {
        Some(value) => {
            bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
            bytes.extend_from_slice(value);
        }
        None => bytes.extend_from_slice(&u32::MAX.to_be_bytes()),
    }
}
