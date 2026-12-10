use laravel::db;
use laravel::str::Uuid;
use serde::Serialize;

use crate::ingestion::IngestionActor;
use crate::models::WorkspaceRole;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatibilityMode {
    LegacyOnly,
    ShadowStaging,
    StagingOptional,
    StagingDefault,
}

impl CompatibilityMode {
    pub const ALL: [Self; 4] = [
        Self::LegacyOnly,
        Self::ShadowStaging,
        Self::StagingOptional,
        Self::StagingDefault,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LegacyOnly => "legacy_only",
            Self::ShadowStaging => "shadow_staging",
            Self::StagingOptional => "staging_optional",
            Self::StagingDefault => "staging_default",
        }
    }

    pub fn parse(value: &str) -> laravel::Result<Self> {
        match value {
            "legacy_only" => Ok(Self::LegacyOnly),
            "shadow_staging" => Ok(Self::ShadowStaging),
            "staging_optional" => Ok(Self::StagingOptional),
            "staging_default" => Ok(Self::StagingDefault),
            other => Err(laravel::Error::msg(format!(
                "unknown ingestion compatibility mode: {other}"
            ))),
        }
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::LegacyOnly => next == Self::ShadowStaging,
            Self::ShadowStaging => matches!(next, Self::LegacyOnly | Self::StagingOptional),
            Self::StagingOptional => matches!(next, Self::ShadowStaging | Self::StagingDefault),
            Self::StagingDefault => next == Self::StagingOptional,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CompatibilityCapabilities {
    pub legacy_direct_commit_permitted: bool,
    pub staging_ingestion_permitted: bool,
    pub staging_commit_bridge_permitted: bool,
    pub staging_commit_bridge_available: bool,
    pub shadow_comparison_expected: bool,
    pub shadow_comparison_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatementLineExternalIdDuplicate {
    pub reconciliation_id: Uuid,
    pub external_id: String,
    pub external_id_length: i64,
    pub external_id_truncated: bool,
    pub row_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatementLineExternalIdPreflight {
    pub external_id_rows: i64,
    pub duplicate_groups: i64,
    pub duplicate_rows: i64,
    pub global_duplicate_groups: i64,
    pub global_duplicate_rows: i64,
    pub unique_index_enforced: bool,
    pub enforcement_possible: bool,
    pub duplicate_examples_truncated_at: i64,
    pub duplicate_external_ids_truncated_at_chars: i64,
    pub duplicate_examples: Vec<StatementLineExternalIdDuplicate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtractionBridgeBackfillPreflight {
    pub completed_supported: i64,
    pub already_bridged: i64,
    // Presence is diagnostic only; it is not a positive bridgeability claim.
    pub unbridged_provenance_present: i64,
    pub unbridged_detected_not_bridgeable: i64,
    pub unbridged_evidence_incomplete: i64,
    pub unbridged_legacy_unprovenanced: i64,
}

pub struct CompatibilityService;

impl CompatibilityService {
    pub async fn current_mode(workspace_id: Uuid) -> laravel::Result<CompatibilityMode> {
        let mode: Option<String> =
            db::query!("SELECT mode FROM ingestion_compatibility_modes WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?;
        mode.map_or(Ok(CompatibilityMode::LegacyOnly), |mode| {
            CompatibilityMode::parse(&mode)
        })
    }

    pub fn capabilities(mode: CompatibilityMode) -> CompatibilityCapabilities {
        CompatibilityCapabilities {
            legacy_direct_commit_permitted: true,
            staging_ingestion_permitted: true,
            staging_commit_bridge_permitted: matches!(
                mode,
                CompatibilityMode::StagingOptional | CompatibilityMode::StagingDefault
            ),
            staging_commit_bridge_available: false,
            shadow_comparison_expected: mode != CompatibilityMode::LegacyOnly,
            shadow_comparison_active: false,
        }
    }

    pub async fn set_mode(
        workspace_id: Uuid,
        role: WorkspaceRole,
        next: CompatibilityMode,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<CompatibilityMode> {
        if !role.can_manage_settings() {
            return Err(laravel::Error::msg(
                "only workspace owners and admins can change ingestion compatibility mode",
            ));
        }

        let workspace_exists: Option<Uuid> =
            db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR UPDATE")
                .scalar()
                .await?;
        if workspace_exists.is_none() {
            return Err(laravel::Error::msg("workspace not found"));
        }

        let stored: Option<String> =
            db::query!("SELECT mode FROM ingestion_compatibility_modes WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?;
        let current = stored
            .as_deref()
            .map(CompatibilityMode::parse)
            .transpose()?
            .unwrap_or(CompatibilityMode::LegacyOnly);
        if current == next {
            return Ok(current);
        }
        if !current.can_transition_to(next) {
            return Err(laravel::Error::msg(format!(
                "invalid compatibility mode transition:{}:{}",
                current.as_str(),
                next.as_str()
            )));
        }

        let next_str = next.as_str();
        let actor_user_id = actor.user_id;
        let actor_user_id_text = actor_user_id.map(|id| id.to_string()).unwrap_or_default();
        let actor_type = actor.actor_type.as_str();
        let correlation_id = actor.correlation_id;
        let reason_text = reason.unwrap_or_default();
        db::query!("SELECT set_config('app.ingestion_compatibility_mode_reason', {reason_text}, true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_compatibility_actor_user_id', {actor_user_id_text}, true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_compatibility_actor_type', {actor_type}, true)")
            .statement()
            .await?;
        if stored.is_some() {
            db::query!(
                "UPDATE ingestion_compatibility_modes
                 SET mode = {next_str}, version = version + 1, updated_by = {actor_user_id},
                     correlation_id = {correlation_id}, updated_at = now()
                 WHERE workspace_id = {workspace_id}"
            )
            .update()
            .await?;
        } else {
            let created_by = actor.user_id;
            db::query!(
                "INSERT INTO ingestion_compatibility_modes
                 (workspace_id, mode, created_by, updated_by, correlation_id)
                 VALUES ({workspace_id}, {next_str}, {created_by}, {actor_user_id}, {correlation_id})"
            )
            .insert()
            .await?;
        }
        db::query!("SELECT set_config('app.ingestion_compatibility_mode_reason', '', true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_compatibility_actor_user_id', '', true)")
            .statement()
            .await?;
        db::query!("SELECT set_config('app.ingestion_compatibility_actor_type', '', true)")
            .statement()
            .await?;

        Ok(next)
    }

    pub async fn statement_line_external_id_preflight(
        workspace_id: Uuid,
    ) -> laravel::Result<StatementLineExternalIdPreflight> {
        #[derive(db::FromRow)]
        struct DuplicateRow {
            reconciliation_id: Uuid,
            external_id: String,
            external_id_length: i64,
            row_count: i64,
        }
        #[derive(db::FromRow)]
        struct CountRow {
            external_id_rows: i64,
            duplicate_groups: i64,
            duplicate_rows: i64,
        }

        let counts: Option<CountRow> = db::query!(
            "WITH duplicate_groups AS (
                 SELECT workspace_id, reconciliation_id, external_id, COUNT(*)::bigint AS row_count
                 FROM statement_lines
                 WHERE workspace_id = {workspace_id} AND external_id IS NOT NULL
                 GROUP BY workspace_id, reconciliation_id, external_id
                 HAVING COUNT(*) > 1
             )
             SELECT
                 (SELECT COUNT(*)::bigint FROM statement_lines
                  WHERE workspace_id = {workspace_id} AND external_id IS NOT NULL) AS external_id_rows,
                 (SELECT COUNT(*)::bigint FROM duplicate_groups) AS duplicate_groups,
                 (SELECT COALESCE(SUM(row_count), 0)::bigint FROM duplicate_groups) AS duplicate_rows"
        )
        .select_one_as()
        .await?;
        let counts = counts.ok_or_else(|| laravel::Error::msg("statement-line uniqueness preflight count missing"))?;

        let duplicate_rows: Vec<DuplicateRow> = db::query!(
            "SELECT reconciliation_id, left(external_id, 256) AS external_id,
                    length(external_id)::bigint AS external_id_length, COUNT(*)::bigint AS row_count
             FROM statement_lines
             WHERE workspace_id = {workspace_id} AND external_id IS NOT NULL
             GROUP BY reconciliation_id, external_id
             HAVING COUNT(*) > 1
             ORDER BY reconciliation_id, external_id
             LIMIT 100"
        )
        .select_as()
        .await?;
        let unique_index_enforced: bool =
            db::query!("SELECT to_regclass('public.idx_statement_lines_external_id_unique') IS NOT NULL")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("statement-line unique index probe missing"))?;
        #[derive(db::FromRow)]
        struct GlobalCountRow {
            global_duplicate_groups: i64,
            global_duplicate_rows: i64,
        }
        let global_counts: Option<GlobalCountRow> = db::query!(
            "SELECT global_duplicate_groups, global_duplicate_rows
             FROM statement_line_external_id_global_duplicate_counts()"
        )
        .select_one_as()
        .await?;
        let global_counts =
            global_counts.ok_or_else(|| laravel::Error::msg("statement-line global uniqueness count missing"))?;

        Ok(StatementLineExternalIdPreflight {
            external_id_rows: counts.external_id_rows,
            duplicate_groups: counts.duplicate_groups,
            duplicate_rows: counts.duplicate_rows,
            global_duplicate_groups: global_counts.global_duplicate_groups,
            global_duplicate_rows: global_counts.global_duplicate_rows,
            unique_index_enforced,
            enforcement_possible: global_counts.global_duplicate_groups == 0,
            duplicate_examples_truncated_at: 100,
            duplicate_external_ids_truncated_at_chars: 256,
            duplicate_examples: duplicate_rows
                .into_iter()
                .map(|row| StatementLineExternalIdDuplicate {
                    reconciliation_id: row.reconciliation_id,
                    external_id_length: row.external_id_length,
                    external_id_truncated: row.external_id_length > 256,
                    external_id: row.external_id,
                    row_count: row.row_count,
                })
                .collect(),
        })
    }

    pub async fn extraction_bridge_backfill_preflight(
        workspace_id: Uuid,
    ) -> laravel::Result<ExtractionBridgeBackfillPreflight> {
        #[derive(db::FromRow)]
        struct CountRow {
            completed_supported: i64,
            already_bridged: i64,
            unbridged_provenance_present: i64,
            unbridged_detected_not_bridgeable: i64,
            unbridged_evidence_incomplete: i64,
            unbridged_legacy_unprovenanced: i64,
        }

        let counts: Option<CountRow> = db::query!(
            "WITH extraction_base AS (
                 SELECT e.id,
                        EXISTS(
                            SELECT 1 FROM ingestion_envelopes env
                            WHERE env.workspace_id = e.workspace_id AND env.source_extraction_id = e.id
                        ) AS bridged,
                        (
                            NULLIF(BTRIM(COALESCE(e.model, '')), '') IS NOT NULL
                            AND NULLIF(BTRIM(COALESCE(e.prompt_version, '')), '') IS NOT NULL
                            AND NULLIF(BTRIM(COALESCE(e.result->>'model', '')), '') IS NOT NULL
                            AND NULLIF(BTRIM(COALESCE(e.result->>'prompt_version', '')), '') IS NOT NULL
                            AND e.result->>'status' = 'completed'
                            AND e.result->>'source' = 'vision'
                            AND BTRIM(e.model) = BTRIM(e.result->>'model')
                            AND e.prompt_version = e.result->>'prompt_version'
                            AND e.page_count > 0
                            AND CASE
                                WHEN jsonb_typeof(e.result->'pages') = 'array'
                                THEN jsonb_array_length(e.result->'pages')
                                ELSE -1
                            END = e.page_count
                            AND (
                                SELECT COUNT(*) FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                            ) = e.page_count
                            AND NOT EXISTS(
                                SELECT 1 FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                                  AND (p.status <> 'completed' OR p.result IS NULL OR p.model IS NULL OR BTRIM(p.model) = '')
                            )
                            AND (
                                SELECT COUNT(DISTINCT BTRIM(p.model)) FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                            ) = 1
                            AND (
                                SELECT MIN(BTRIM(p.model)) FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                            ) = BTRIM(e.model)
                        ) AS provenance_complete,
                        (
                            e.file_data IS NULL
                            OR octet_length(e.file_data) = 0
                            OR COALESCE(encode(sha256(e.file_data), 'hex') <> e.file_sha256, true)
                            OR (
                                SELECT COUNT(*) FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                            ) <> e.page_count
                            OR EXISTS(
                                SELECT 1 FROM statement_extraction_pages p
                                WHERE p.workspace_id = e.workspace_id AND p.extraction_id = e.id
                                  AND (
                                      p.page_index < 0
                                      OR p.page_index >= e.page_count
                                      OR p.png IS NULL
                                      OR octet_length(p.png) = 0
                                      OR p.status <> 'completed'
                                      OR p.result IS NULL
                                      OR p.width <= 0
                                      OR p.height <= 0
                                  )
                            )
                        ) AS evidence_incomplete,
                        (
                            e.source <> 'vision'
                            OR COALESCE(e.result->'classification'->>'is_statement', '') <> 'true'
                            OR jsonb_typeof(e.result->'pages') IS DISTINCT FROM 'array'
                            OR jsonb_array_length(e.result->'pages') <> e.page_count
                            OR EXISTS(
                                SELECT 1
                                  FROM jsonb_array_elements(e.result->'pages') AS result_page(page)
                                 WHERE COALESCE(result_page.page->>'read', '') <> 'true'
                                    OR CASE
                                        WHEN COALESCE(result_page.page->>'index', '') ~ '^[0-9]+$'
                                        THEN (result_page.page->>'index')::integer
                                        ELSE -1
                                       END NOT BETWEEN 0 AND e.page_count - 1
                            )
                            OR EXISTS(
                                SELECT 1
                                  FROM (
                                    SELECT CASE
                                        WHEN COALESCE(result_page.page->>'index', '') ~ '^[0-9]+$'
                                        THEN (result_page.page->>'index')::integer
                                        ELSE -1
                                       END AS page_index
                                      FROM jsonb_array_elements(e.result->'pages') AS result_page(page)
                                  ) indexes
                                 GROUP BY page_index
                                HAVING COUNT(*) > 1
                            )
                            OR EXISTS(
                                SELECT 1
                                  FROM (
                                    SELECT CASE
                                        WHEN COALESCE(result_page.page->>'index', '') ~ '^[0-9]+$'
                                        THEN (result_page.page->>'index')::integer
                                        ELSE -1
                                       END AS page_index,
                                       CASE
                                        WHEN COALESCE(result_page.page->>'width', '') ~ '^[0-9]+$'
                                        THEN (result_page.page->>'width')::integer
                                        ELSE -1
                                       END AS width,
                                       CASE
                                        WHEN COALESCE(result_page.page->>'height', '') ~ '^[0-9]+$'
                                        THEN (result_page.page->>'height')::integer
                                        ELSE -1
                                       END AS height
                                      FROM jsonb_array_elements(e.result->'pages') AS result_page(page)
                                  ) result_pages
                                  INNER JOIN statement_extraction_pages stored_page
                                      ON stored_page.workspace_id = e.workspace_id
                                     AND stored_page.extraction_id = e.id
                                     AND stored_page.page_index = result_pages.page_index
                                 WHERE stored_page.width <> result_pages.width
                                    OR stored_page.height <> result_pages.height
                            )
                        ) AS validation_incomplete
                 FROM statement_extractions e
                 WHERE e.workspace_id = {workspace_id}
                   AND e.status = 'completed'
                   AND lower(e.content_type) IN ('application/pdf', 'image/png', 'image/jpeg')
             ), extraction_rows AS (
                 SELECT *, evidence_incomplete OR validation_incomplete AS detected_not_bridgeable
                 FROM extraction_base
             )
             SELECT
                 COUNT(*)::bigint AS completed_supported,
                 COUNT(*) FILTER (WHERE bridged) AS already_bridged,
                 COUNT(*) FILTER (WHERE NOT bridged AND provenance_complete) AS unbridged_provenance_present,
                 COUNT(*) FILTER (WHERE NOT bridged AND provenance_complete AND detected_not_bridgeable) AS unbridged_detected_not_bridgeable,
                 COUNT(*) FILTER (WHERE NOT bridged AND provenance_complete AND evidence_incomplete) AS unbridged_evidence_incomplete,
                 COUNT(*) FILTER (WHERE NOT bridged AND NOT provenance_complete) AS unbridged_legacy_unprovenanced
             FROM extraction_rows"
        )
        .select_one_as()
        .await?;
        let counts = counts.ok_or_else(|| laravel::Error::msg("extraction bridge backfill preflight count missing"))?;

        Ok(ExtractionBridgeBackfillPreflight {
            completed_supported: counts.completed_supported,
            already_bridged: counts.already_bridged,
            unbridged_provenance_present: counts.unbridged_provenance_present,
            unbridged_detected_not_bridgeable: counts.unbridged_detected_not_bridgeable,
            unbridged_evidence_incomplete: counts.unbridged_evidence_incomplete,
            unbridged_legacy_unprovenanced: counts.unbridged_legacy_unprovenanced,
        })
    }
}
