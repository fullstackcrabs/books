# QuickBooks migration and parallel-run implementation blueprint

Revised: 2026-12-11
Status: adjudicated implementation blueprint only; production implementation may proceed lane-by-lane under these decisions.
Repository baseline inspected: `fullstackcrabs/books` `main` at `ab709e4` after the ingestion/rules/approval lanes through PR19.

## 0. Positioning

QuickBooks migration is a **controlled GL/history migration and one-way shadow parallel run**, not full QuickBooks object parity and not bidirectional synchronization. The implementation must reuse the canonical ingestion/proposal/commit control plane wherever bank or ledger effects are involved. It must never write directly to production ledger rows before explicit batch approval, mapping signoff, validation, and idempotent commit.

The first wedge is:

1. import QuickBooks Online source data into isolated migration batches;
2. normalize and inventory source objects with immutable hashes/provenance;
3. review account/party/tax/dimension/currency mappings;
4. create or reuse reference data without ledger effects;
5. generate verified opening/history journals only after approval;
6. stage bank transactions through the existing ingestion/review machinery;
7. produce control-total and parallel-run comparison reports;
8. cut over only after explicit owner/accountant acknowledgment.

## 1. Adjudicated scope decisions

The user adjudicated Q1–Q10 on 2026-12-11 and accepted the recommended defaults except that Q9 is bindingly narrower than the blueprint recommendation. These outcomes are binding for v1 implementation. Rejected alternatives remain visible for posterity and future product discussion, but implementation must not treat them as open questions.

### Q1. Which QuickBooks objects are in v1? — DECIDED: A

**Options:**

A. **GL/history migration only — recommended.** v1 imports chart of accounts, tax codes, dimensions/classes/locations, customers/vendors/employees as parties, opening balances, journal entries, and bank transactions into staging/review. Invoices, bills, payment applications, items/products, payroll/time, attachments, recurring transactions, estimates, purchase orders, users/permissions, and QuickBooks audit history are quarantined/non-goals.
B. GL/history plus lossy operational documents. Invoice/bill/payment-like objects become reviewed journals with explicit loss of source-document semantics.
C. Full object parity. Requires new AR/AP/item/payment/attachment models before migration; not achievable as a safe v1 lane.

**Decision:** A is binding. GL/history migration only; invoices, bills, payments, items/products, payroll/time, attachments, recurring transactions, estimates, purchase orders, users/permissions, and QuickBooks audit history are quarantined non-goals in v1. Options B and C are rejected for v1. Payment applications and source-document states must be reported as unresolved source objects rather than flattened silently.

### Q2. Is the first import lane file-based, API-based, or both? — DECIDED: A

**Options:**

A. **File-based export import first; QBO API connection deferred — recommended.** Lower integration friction and no Intuit app approval dependency; acceptable for migration pilots and cutoff archives.
B. QBO API first. Better object identity, metadata, and incremental deltas, but requires Intuit OAuth/app approval/rate-limit/security review before implementation.
C. Both in v1. File import establishes history; API handles delta/parallel-run refresh.

**Decision:** A is binding. File-based export import is the first production lane and the QBO API connection is deferred. Options B and C are rejected for v1, while schema/connectors must still permit the API lane later without rework. Do not make API approval a blocker for the pilot.

**File-identity uncertainty tied to the Q2 decision:** file exports are not assumed to provide stable object IDs, versions/timestamps, tombstones, or complete repeatable extracts. PR20a is a mandatory evidence spike before file-based parallel-run/delta semantics are approved. If identity is absent or incomplete, implementation must surface that limitation and require renewed adjudication among degraded review-only file deltas, an API lane for those object families, or a narrower parallel-run promise.

### Q3. How much history must migrate? — DECIDED: A

**Options:**

A. **Hybrid — recommended.** Import complete journal history when the export is complete and internally consistent; otherwise use approved opening-balance journals at cutoff plus immutable archived detail for drilldown.
B. Full journal history always. Best drilldown but highest export inconsistency/period-lock/multicurrency risk.
C. Opening balances only. Fastest cutover but weak audit drilldown and weak parallel-run comparison.

**Decision:** A is binding. Hybrid history depth is required. Options B and C are rejected as universal v1 policy. The batch must declare which mode was used; verification reports must not pretend opening-balance-only migration preserves transaction-level history.

### Q4. How long and how strictly does parallel run operate? — DECIDED: A

**Options:**

A. **One full monthly close plus at least four weekly comparison cycles, whichever is longer — recommended.** QuickBooks remains authoritative until cutoff; Books is read-only/shadow for migrated operations.
B. Fixed 30 days. Simple but may miss month-close defects.
C. User-selected duration. Flexible but weakens cutover discipline.

**Decision:** A is binding. Parallel run lasts one full monthly close plus at least four weekly comparison cycles, whichever is longer, with QuickBooks authoritative until signoff. Options B and C are rejected. Cutover requires zero unresolved critical exceptions and explicit owner/accountant signoff, not merely elapsed time.

### Q5. What happens to historical reconciliation state? — DECIDED: A

**Options:**

A. **Report-only reconstruction — recommended.** Preserve source reconciliation evidence where available, compare closing balances and matched counts, but do not fabricate `reconciliation_matches` when source linkage cannot be proven.
B. Best-effort reconstruction. Create matches by amount/date/reference inference.
C. Ignore reconciliation history entirely.

**Decision:** A is binding. Historical reconciliation is report-only reconstruction and must never fabricate matches. Options B and C are rejected. Post-cutoff reconciliation can use the existing reconciliation machinery truthfully.

### Q6. Who approves tax/BIR and multicurrency mappings? — DECIDED: A

**Options:**

A. **Accountant or owner explicit signoff required — recommended.** Unknown QuickBooks tax treatments route to review; no silent US-sales-tax-to-BIR mapping.
B. Automatic mapping with post-import review.
C. Exclude tax/mapping data.

**Decision:** A is binding. Accountant or owner explicit signoff is required for tax/BIR and multicurrency mappings. Options B and C are rejected. Currency rates, source/home amounts, rounding policy, and BIR tax treatment must be explicit batch evidence.

### Q7. Are attachments in v1? — DECIDED: A

**Options:**

A. **Quarantined/non-goal — recommended.** Preserve source references/metadata when available, but do not claim document migration.
B. Migrate attachments into a new general document model.
C. Migrate only statement attachments into existing reconciliation documents.

**Decision:** A is binding. Attachments are quarantined/non-goals in v1. Options B and C are rejected. A general attachment model is a separate product lane.

### Q8. Is rollback after cutoff in scope? — DECIDED: A

**Options:**

A. **Archive-and-restore runbook, not automated reverse sync — recommended.** Pre-cutoff QuickBooks archive/final export is immutable evidence; rollback is a controlled operational migration back, not a sync feature.
B. Automated bidirectional rollback.
C. No rollback plan.

**Decision:** A is binding. Rollback is an archive-and-restore operational runbook, not automated reverse synchronization. Options B and C are rejected. Bidirectional sync/rollback is explicitly out of scope.

### Q9. May migration target workspaces that already contain Books data? — DECIDED: A

**Options:**

A. Empty/new workspaces only.
B. **Existing setup/reference data allowed, but no posted journals or committed bank/reconciliation rows — recommended.** Seeded chart-of-accounts, party, tax, dimension, and financial-account rows may be reused only through explicit collision review; the workspace must not already contain production ledger history.
C. Populated workspaces with existing journals. Requires overlapping-history conflict semantics and is not safe for v1.

**Decision:** A is binding: v1 migration targets empty/new workspaces only. Options B and C are rejected for v1, including migration into workspaces that already have seeded reference data. Populated-ledger migration is a separate conflict-resolution product and requires future adjudication.

### Q10. Are migrated operations read-only in Books during parallel run? — DECIDED: A

**Options:**

A. **Hard read-only for migrated scope — recommended.** Books blocks migration-scope commits/edits/reconciliation mutations while QuickBooks is authoritative; exceptions are explicit operational incidents, not normal workflow.
B. Operational writes allowed and reported as drift.
C. Unrestricted writes with post-hoc comparison.

**Decision:** A is binding. Migrated operations are hard read-only in Books during parallel run; any drift is an operational incident, not ordinary workflow. Options B and C are rejected for v1. Drift reporting is only a safety net. The exact enforcement scope must be represented in workspace authority state and reviewed at cutover.

## 2. Binding invariants

1. Every new table is workspace-scoped, FORCE-RLS protected, and uses tenant-composite foreign keys wherever it references tenant rows.
2. Evidence, source snapshots, object hashes, events, verification reports, and approval/signoff records are immutable after insertion. Mutable state lives only in explicitly versioned control rows.
3. Money and rates use exact `NUMERIC(20,8)` semantics; no floats enter parsing, normalization, comparison, or reporting.
4. Every import, mapping application, journal generation, delta refresh, and cutover operation has deterministic idempotency: exact replay returns the recorded outcome; conflicting reuse of a key fails closed.
5. Migration does not bypass period locks, immutable posted journals, account/party activity rules, RLS, or existing journal balancing triggers.
6. Migration batches are isolated control-plane data until explicit approval. There is no direct-to-production write path for source rows.
7. Bank-like transactions use the canonical ingestion envelope/item/review/commit path. Migration may extend it but must not create a parallel bank-review model.
8. The parallel run is one-way shadow mode. No write-back to QuickBooks and no bidirectional conflict resolution in v1.
9. Source payloads, descriptions, attachments, and API payloads are untrusted input even when they come from QuickBooks.
10. The documented single-role database trust boundary remains explicit: database constraints reject incoherent state, but coherent metadata-complete forgery by `app_runtime` is an accepted control-plane availability boundary until control-plane role separation exists.

## 3. Schema design

Names are design targets, not final migration filenames. Every table includes `workspace_id`, `id`, `created_at`, and tenant-composite uniqueness `(workspace_id, id)` unless stated otherwise. Actor fields use the existing `actor_type`/`actor_user_id` pattern.

### 3.1 Migration batches

`migration_batches`

- `batch_kind` (`initial_migration`, `delta_refresh`, `corrective_remediation`, `final_archive`, `cutover`), nullable tenant-composite `parent_batch_id`, and non-null tenant-composite `root_batch_id`; initial batches are their own roots, repeated file/API deltas and corrective remediation are child batches in the same root chain, and a cutover batch references the final verified parent chain;
- `source_system` (`quickbooks_online` initially), `source_product_region`, `import_lane` (`file_export`, `qbo_api`), `migration_mode` (`full_history`, `opening_balance_plus_archive`, `opening_balance_only`);
- `source_company_id` or redacted company fingerprint when available;
- `cutoff_date`, `functional_currency`, `timezone` snapshot fields;
- `status` (`received`, `normalizing`, `mapping_review`, `validating`, `ready_for_commit`, `committing`, `committed`, `verifying`, `verified`, `remediation_required`, `remediating`, `parallel_running`, `cutover_ready`, `cutover_committed`, `failed`, `quarantined`, `cancelled`);
- immutable `source_snapshot_sha256`, canonical `batch_config_json`, `batch_config_sha256`;
- deterministic `idempotency_key`, `correlation_id`;
- nullable terminal chain effect (`blocking_unresolved`, `non_authoritative`, `superseded`) plus nullable `superseded_by_batch_id` for terminal child batches;
- versioned mutable control state with `version` and optimistic transition checks.

The batch status is truthful only for that batch. A batch never re-enters `normalizing` or `committing` after reaching `parallel_running`; a later delta is a child batch with its own linear lifecycle. `committing` means executing the operations belonging to that batch, and `committed` means all required operations for that batch kind completed. It does not mean the workspace has cut over.

`migration_operations` represents phase-level resumable work inside a batch: operation type (`normalize`, `apply_reference_data`, `validate_pre_commit`, `commit_journal_history`, `stage_bank_transactions`, `verify_post_commit`, `verify_final_cutover`, `refresh_delta`, `compare_parallel_period`, `reverse_committed_journal`, `remediate_committed_staging`, `apply_corrective_mapping`, `cutover`), status, ordering dependencies, attempt count, resume token/cursor, immutable request hash, result hash, failure reason, and version. Retry resumes a named operation rather than overloading the batch status with partial progress. Events record attempts and transitions.

`migration_batch_events` is append-only evidence for every transition, approval, exception-state change, verification run, retry, cancellation, and cutover acknowledgment. It stores previous/next state, reason, bounded metadata, actor, and correlation id.

`migration_source_artifacts` stores immutable source-file/API evidence metadata: artifact kind, filename/content type/byte size, storage reference or content hash, payload hash, parser/extractor version, encryption/redaction state, and retention class. ZIP/XLSX support is a required extension to current ingestion artifact handling, not reuse: existing ingestion caps cover CSV/text, PDF/images, and JSON-like payloads, while migration needs bounded archive/workbook member limits, expansion-ratio limits, per-member caps, and parser-specific quarantine. Secrets are never stored in artifact metadata.

### 3.2 Source objects and provenance

`migration_objects`

- `batch_id` tenant-composite FK;
- `object_identity_id` tenant-composite FK, monotonically increasing `object_version_number`, nullable `supersedes_migration_object_id`, and `presence_state` (`present`, `removed_or_deleted`, `absent_from_source_extract`, `unknown_absent_identity`);
- `source_object_type` (`account`, `tax_code`, `class`, `location`, `customer`, `vendor`, `employee`, `journal_entry`, `bank_transaction`, `invoice`, `bill`, `payment`, `item`, `attachment`, `unsupported`, etc.);
- `source_object_id`, `source_object_version`, `source_updated_at`, `source_deleted_state` when available;
- canonical normalized payload JSON, payload hash, raw-artifact reference, parse status, normalization status;
- deterministic object dedupe/hash key.

`migration_objects` rows are immutable source-object versions, not mutable workflow state. `migration_object_states` is the mutable, optimistic-versioned processing state for the current object version: disposition (`pending`, `mapped`, `approved`, `committed`, `reused_existing`, `quarantined`, `skipped_non_goal`, `lossy_journal_only`, `unresolved`), bounded exception/reason code, current object version reference, actor, and correlation id. `migration_object_events` is append-only evidence for normalization, disposition changes, mapping links, quarantine, retry, supersession, and commit outcomes.

`migration_object_identities` is the stable cross-batch identity layer. Each row represents one logical QuickBooks object within one migration root chain and is unique on `(workspace_id, root_batch_id, source_object_type, source_object_identity_key)`. For object families proven to expose stable IDs, `source_object_identity_key` is that source ID. For degraded file-only families, the key and collision semantics must come from the PR20a evidence matrix and be explicitly labeled heuristic rather than stable. Identity rows are created before object versions and are locked in canonical order whenever a child delta inserts or supersedes versions.

Uniqueness on `(workspace_id, object_identity_id, object_version_number)` prevents duplicate versions; uniqueness on non-null `(workspace_id, supersedes_migration_object_id)` prevents two successors to the same parent. Insertion is serialized on the object-identity row and validates that a non-first version supersedes the immediately prior current head, so side branches and skipped-parent forks fail closed. The current object version is therefore the unique highest version in the linear chain. An object absent from a repeat extract is represented by an explicit absence/assertion version only when the export format is proven complete; otherwise absence remains `unknown_absent_identity` and cannot auto-remove anything.

`migration_target_links`

- links one logical object identity version to a target using typed nullable composite-FK column groups, not a polymorphic bare `(target_type,target_id)` pair: `account_id`, `party_id`, `tax_code_id`, `dimension_id`, `financial_account_id`, `journal_header_id`, `journal_line_id`, `ingestion_envelope_id`, `ingestion_item_id`, `reconciliation_id`, `statement_line_id`, `migration_exception_id` as applicable;
- exactly one typed target column group is non-null, enforced by a database check, and every non-null group uses a composite `(workspace_id, target_id)` foreign key against the target table's tenant-aware unique key;
- carries `object_identity_id` and `migration_object_id` composite FKs, so every link belongs both to the stable logical object and to the exact object version whose operation originally asserted or retracted it; the asserting version is provenance, not the end of the assertion's effective scope;
- stores explicit `link_kind` (`ownership`, `usage`, `evidence`), target type, and structured `link_role` (`primary`, `journal_header`, `journal_line:{line_number}`, `account_usage`, `party_usage`, `tax_usage`, `financial_account_usage`, `evidence:{role}`, etc.) so multi-target objects such as journal entries can have independent link chains, target hash/version at commit time, action (`created`, `reused_existing`, `linked_existing`, `referenced`, `evidenced`), immutable assertion state (`linked` or `retracted_error`), reason, actor, approved mapping id/version/hash/dependency hash when applicable, and idempotency operation identity. Database checks/triggers constrain valid action/kind combinations: ownership uses `created`/`reused_existing`/`linked_existing`, usage uses `referenced`, and evidence uses `evidenced`;
- is versioned rather than rewritten: `(workspace_id, object_identity_id, link_kind, target_type, link_role, link_version)` is unique, each row is immutable after insertion, correction creates a higher `link_version` row naming `supersedes_link_id`, and uniqueness on non-null `(workspace_id, supersedes_link_id)` prevents branching. The current assertion for a `(link_kind, target_type, link_role)` chain is the highest `link_version`; if that assertion is `retracted_error`, the logical object currently has no valid target for that role;
- target-link reuse scope is the workspace migration root chain, not an individual child batch. Successive versions of the same logical object identity may and normally do link the same target. Assertions carry forward automatically across object versions: a successor object version inherits the current assertion for each `(target_type, link_kind, link_role)` chain unless a higher `link_version` replacement or `retracted_error` assertion is inserted. New object versions therefore do not reassert unchanged targets, and verification input snapshots must record both the object-version chain head and the resolved effective target-link ids/versions inherited at that head. Carry-forward is lineage, not fresh approval: when the underlying mapping dependency hash changes materially, the inherited assertion remains provenance for already-committed effects but cannot authorize new commit/remediation effects until reapproval produces a replacement assertion or explicit retraction;
- exclusivity applies only to `ownership` links. Distinct logical object identities cannot each create/link the same target through ownership links for `created` or `linked_existing` actions; many-to-one ownership `reused_existing` collisions are allowed only when explicit approved mapping evidence says the source duplicates genuinely refer to the same Books target. `usage` links are ordinary accounting provenance—thousands of journals may use one account/party/tax/dimension, and many bank rows may use one financial account—so they are many-to-one by design and require no duplicate-mapping evidence. `evidence` links are likewise many-to-one/non-exclusive;
- insertion serializes conservatively within a migration chain: lock the root batch chain row with `FOR NO KEY UPDATE`, then the object-identity row, then validate current object/link heads and insert the next immutable link in the same transaction. This deliberately serializes target-link insertion per migration chain, making same-chain target reuse exactly-once while preserving immutable correction history and avoiding trigger-time cross-row race ambiguity.

This table is mandatory even when the target table has an idempotency key: `journal_headers.source='import'` and a journal idempotency key do not prove which QuickBooks object produced the row.

### 3.3 Mapping decisions

`migration_mappings`

- root-chain-scoped mapping subject type (`account`, `party`, `tax_code`, `dimension`, `currency`, `financial_account`, `rounding_policy`, `opening_balance_policy`), with both `root_batch_id` and `introduced_batch_id` tenant-composite references;
- stable mapping key `(workspace_id, root_batch_id, subject_type, subject_key)`. For object-backed subjects, `subject_key` is the `migration_object_identity_id`; for batch-policy subjects it is a bounded canonical policy key. Child batches therefore inherit mappings by reference rather than copying them;
- source key/object identity, source display metadata, canonical dependency-input JSON and `dependency_input_sha256` capturing exactly the source fields the decision relies on;
- proposed target type/id or explicit `create_new`/`reuse_existing`/`quarantine` decision;
- status (`proposed`, `needs_review`, `approved`, `rejected`, `superseded`, `stale_requires_reapproval`), confidence/evidence metadata, resolution reason;
- monotonically increasing mapping version, nullable `supersedes_mapping_id`, actor, correlation id.

Mapping inheritance is explicit: a child delta batch uses the current approved root-chain mapping by reference when the dependency-input hash still matches the current object version. A new object version requires reapproval only when the mapping-dependent canonical input changes materially. “Materially” means any change to fields participating in the mapping decision: account number/name/type/subtype/currency; party type/normalized legal-or-display name/tax id/contact identity; tax code/rate/type/VAT or BIR classification/effective dates; dimension type/code/name; financial-account institution/mask/currency/ledger-account key; opening-balance/cutoff policy inputs; or any field copied into the target row. Nonmaterial changes are export ordering/formatting, source timestamps alone, whitespace or case differences removed by canonical normalization, and unrelated memo/description fields not copied into the target. The precise dependency set is canonicalized into the mapping version rather than inferred from a whole-object hash.

When the dependency hash changes materially, the inherited approval is not valid for the new object version: the current mapping control row is marked `stale_requires_reapproval` for subsequent use, while prior immutable decisions and committed target links remain historical evidence. A new mapping version/decision must explicitly approve, reuse, or quarantine the changed object. When the dependency hash is unchanged, no re-signoff is required and delta automation may proceed under the inherited approval.

`migration_mapping_decisions` is immutable signoff evidence: mapping id/version, decision hash, dependency-input hash, decision type, exact target diff, actor capability, signed-off-by user id, signed-off-at, and optional accountant-note hash. Applying mappings requires the exact approved version/hash/dependency hash and fails closed if superseded or stale. Target-link provenance references that exact mapping decision rather than merely the mutable mapping row.

### 3.4 Verification, exceptions, and parallel run

`migration_control_totals`

- batch/report run scoped, period/currency/accounting-basis dimensions;
- source/report kind (`trial_balance`, `balance_sheet`, `profit_and_loss`, `journal_count`, `bank_transaction_count`, `tax_summary`, `reconciliation_summary`, custom control);
- exact scale-8 expected/actual/delta values, count values, canonical comparison hash, tolerance policy, result (`matched`, `documented_difference`, `unresolved`, `not_applicable`).

`migration_verification_input_snapshots` stores immutable canonical verification inputs, not merely their hashes: canonical source-object/control-total payloads or immutable artifact references, exact object identity/version chain heads, exact approved mapping decision versions/hashes/dependency hashes, resolved effective target-link ids/versions after carry-forward, relevant target identifiers/versions, period/currency scope, verifier/rule/schema versions, and a canonical snapshot hash. Large canonical payloads may live in artifact storage, but the row must enumerate the complete bounded input set and artifact hashes so a report can be reproduced without depending on mutable reference data, mappings, drafts, or current ledger state.

`migration_verification_reports`

- immutable verification run metadata linked to one or more verification input snapshots;
- explicit `verification_type` (`pre_commit_validation`, `post_commit_verification`, `final_cutover_verification`) because these are different truth claims;
- rules/verifier versions, started/finished timestamps, overall result (`passed`, `passed_with_remediation`, `documented_difference`, `failed`, `unresolved`), critical/blocking counts, bounded summary JSON;
- `migration_exceptions` stores unresolved rows with severity (`info`, `warning`, `critical`), reason code, subject object/control total, status, owner-facing explanation, resolution evidence link.

`migration_verification_acceptances` is the immutable signoff table for documented differences: tenant-composite verification report reference, exact report hash, control-total/exception scope, reason, corrective/fallback expectation, signer user/capability, and correlation id. Acceptance rows are insert-only evidence and never mutate the underlying report.

Pre-commit validation proves source completeness, mappings, deterministic journal materialization, period/currency policy, and simulated balance/control expectations before production effects. Post-commit verification proves actual committed target links, journal/bank counts, ledger control totals, and exception states after the commit operations. Final cutover verification is a separate final-archive comparison immediately before authority flip. `verified` batch status means the required post-commit verification reached an acceptable terminal result; it never means merely pre-commit validation passed.

Acceptable post-commit results are `passed`, `passed_with_remediation`, or `documented_difference` only when every difference has immutable owner/accountant acceptance evidence linked to the exact report/hash, scope, reason, and signer. A `documented_difference` report without that acceptance does not permit `verified`; it leaves the batch in remediation/exception handling. Unaccepted `failed` or `unresolved` results never count as verified. Acceptance evidence is immutable and cannot retroactively rewrite the report as `passed`.

`migration_parallel_run_comparisons`

- comparison period/currency/financial-account scope;
- `comparison_epoch`, exact `parallel_run_write_policy` in force, and tenant-composite reference to the immutable workspace authority transition event that opened that epoch;
- immutable QuickBooks input snapshot artifact/reference and immutable Books snapshot artifact/reference, plus their canonical hashes and compared-at timestamps;
- exact balance/count/tax/reconciliation deltas, drift classification, exception links;
- immutable once created. A new comparison period or policy epoch creates a new row rather than rewriting history, so epoch/policy provenance does not depend on reconstructing mutable workspace state.

### 3.5 Workspace authority and cutover state

`workspace_migration_states` is one row per workspace and stores:

- current authoritative system (`books`, `quickbooks_online`), migration interaction mode (`normal`, `migration_trial`, `quickbooks_authoritative_shadow`, `cutover_frozen`, `books_authoritative`), and nullable parallel-run write policy (`hard_read_only`, `drift_allowed`);
- nullable active cutover candidate root batch id using a tenant-composite FK;
- nullable current final archive/cutover batch id, last completed verification report id, and last parallel comparison id;
- monotonically increasing `comparison_epoch` identifying the active parallel-run policy epoch;
- versioned mutable state, deterministic operation identity, actor, correlation id, and timestamps.

Valid authority/mode combinations are constrained in the database/service transition validator:

| authoritative system | valid modes | Meaning |
|---|---|---|
| `books` | `normal` | default state for an existing non-migrating workspace |
| `quickbooks_online` | `migration_trial` | migration is being prepared/trial-verified, but shadow parallel enforcement has not started |
| `quickbooks_online` | `quickbooks_authoritative_shadow` | parallel run is active; behavior depends on the explicit write policy |
| `quickbooks_online` | `cutover_frozen` | final archive/cutover freeze is active; writes are always hard-blocked |
| `books` | `books_authoritative` | cutover completed; QuickBooks is archive/read-only |

All other combinations are invalid. Write policy is null outside parallel/cutover modes, must be non-null in `quickbooks_authoritative_shadow`, and must be `hard_read_only` in `cutover_frozen`. The user chooses `hard_read_only` or `drift_allowed` when activating shadow mode; changing it afterward is itself a versioned owner-visible authority transition, not an incidental edit, increments `comparison_epoch`, and starts a new comparison epoch so prior immutable comparisons are not reinterpreted under the new policy. Existing workspaces initialize as `books`/`normal` with no active candidate. Starting migration onboarding explicitly transitions an eligible empty-ledger workspace to `quickbooks_online`/`migration_trial`; this transition validates Q9's no-production-ledger precondition.

The state row is unique per workspace, so the single nullable active-candidate reference itself enforces at most one active cutover candidate. The reference is valid only for a same-workspace root `initial_migration` batch whose status is `verified` or `parallel_running`, whose required post-commit verification report is present, and whose chain has no unresolved blocking failure or unremediated `remediation_required`/`remediating` batch. Terminal child failures default to `blocking_unresolved` for safety, but they do not permanently poison the root when explicitly classified with event evidence as `non_authoritative` (for example duplicate upload or deliberately cancelled obsolete attempt) or `superseded` by a later verified child covering the same operation scope/window. A malformed required delta remains blocking until such a verified replacement exists. Selecting/cancelling a candidate is a versioned transition with immutable event evidence.

Q10 enforcement is service/database enforced, not UI copy. When mode is `quickbooks_authoritative_shadow` with write policy `hard_read_only`, or whenever mode is `cutover_frozen`, non-migration actors are blocked from:

- creating, editing, posting, voiding, or reversing journals that touch mapped migration accounts or migration comparison periods;
- committing bank imports or ingestion items into mapped financial accounts;
- creating/editing/finalizing reconciliations or matches for mapped financial accounts;
- applying proposal effects that would commit through those paths;
- mutating/deactivating mapped target accounts, parties, tax codes, dimensions, or financial accounts in ways that would invalidate approved migration mappings;
- changing period-close state across migration comparison periods.

Migration batch operations may write only through their authorized operation identity and target links. Under `hard_read_only`, operational writes outside that concrete scope remain possible only if they cannot affect the comparison; if they do affect it, they are hard-block violations or explicit incident exceptions with owner-visible event evidence, never ordinary drift. Under `drift_allowed`, the same write paths are permitted but comparison reports must label their exact object/account/period effects as drift exceptions, and cutover remains blocked until critical drift is resolved or explicitly accepted. `workspace_migration_state_events` is append-only evidence for authority transitions, write-policy changes, candidate selection/cancellation, read-only enforcement changes, incident exceptions, cutover acknowledgment, and post-cutover archive completion.

### 3.6 Connector/connection identity

`provider_connections`

- provider (`quickbooks_online`, later Stripe/Shopify/etc.), provider environment, workspace binding;
- external company/realm/account/merchant/shop identifiers, redacted display metadata;
- credential reference/type, OAuth grant id/version or external secret reference, scopes, consent actor, consent evidence hash;
- status (`pending_authorization`, `active`, `paused`, `revoked`, `expired`, `quarantined`), versioned state;
- never stores plaintext secrets. Secret material belongs in the existing secret/encryption infrastructure or an external secret manager reference.

`provider_connection_events` is immutable setup/auth/refresh/revoke/quarantine evidence. `provider_connection_cursors` stores versioned sync cursors/watermarks per object family, last successful fetch, and retry state. `ingestion_envelopes.source_connection_id` should gain a tenant-composite FK to this table when the first connector lane lands; until then it remains an unbound placeholder and must not be trusted as identity.

### 3.7 Relational and security requirements

- Every target link to tenant data uses composite `(workspace_id, target_id)` foreign keys where the target supports them; otherwise the migration adds the missing target unique index first. Root-chain composite keys are necessary for tenant/chain consistency but are not sufficient for the recursive current-head, no-fork, carry-forward, and current-target-reuse invariants; those require serialized service writes plus database triggers/constraints that validate the locked chain state. That split is explicit rather than pretending declarative composite keys alone suffice.
- Events/artifacts/reports/comparisons/verification input snapshots/target links have insert-only application grants and database immutability triggers after insertion. Target-link correction creates a new versioned immutable link instead of updating or deleting the prior row.
- Batch/object/mapping/workspace-authority state transitions use optimistic versions and append-only events in the same transaction.
- All JSON payloads have type/size caps; raw source payloads are bounded and large files live in artifact storage with hashes.
- Idempotency records are immutable and non-expiring for migration commits, following the journal/business-rule precedent.
- No table stores OAuth access tokens, client secrets, or webhook secrets in plaintext.

## 4. Reuse mapping: existing machinery reused vs extended

| Existing machinery | Reuse | Required extension |
|---|---|---|
| `accounts`, `tax_codes`, `dimensions`, `parties`, `financial_accounts` | Direct target models for reference data | Source-object provenance through `migration_target_links`; collision/reuse review UI; possibly additional metadata only where accounting semantics require it |
| `journal_headers`/`journal_lines` and `JournalService` | Exact ledger representation, balance validation, period locks, reversal semantics, scale-8 arithmetic, `source='import'` | Batch-aware import path that preserves source lineage and idempotency without bypassing posting validation; no duplicated ledger logic |
| `workspaces.books_closed_through` and period-close service | Binding control for historical posting | Explicit migration mode/cutoff policy; close periods in order or controlled opening-balance policy |
| `ingestion_envelopes`/`ingestion_items` | Canonical bank-transaction staging, dedupe, review state, provenance, external IDs, payload hashes, commit linkage | Connector connection FK/identity; QBO parser/normalizer; migration batch linkage; object-version/superseded semantics for API/file deltas where identity is proven |
| `ingestion_item_staging_assignments` | Category/party/tag staging before commit | No structural change expected |
| Proposal payload/approval/application machinery | Human approval of sensitive effects where appropriate | Migration batch mapping approvals are control-plane decisions; do not force them through staged-row proposals unless they affect ingestion rows |
| Business rules, simulations, feedback | Post-import categorization/review of bank rows | No migration-specific rule semantics in v1 |
| Bank/reconciliation commit bridges | Commit reviewed bank rows into journals/statement lines using existing paths | Link commit outcomes back to migration objects/target links; do not duplicate commit logic |
| `reconciliations`, `statement_lines`, `reconciliation_matches` | Post-cutoff reconciliation and verified evidence | Report-only historical migration comparison; no fabricated matches |
| `operation_idempotency` and domain-specific immutable operation tables | Replay/conflict semantics | Migration operations use immutable non-expiring batch-scoped operation records or table-native idempotency identities |
| `activity_logs` | User-visible operational audit | Not a substitute for immutable migration events/provenance |
| `ingestion_migration_preflight_reports` | Pattern for preflight evidence | Generalize concept into migration verification reports; do not overload the current single-kind table |
| Inbound webhook prototype | Later QBO API event trigger research only | Provider-native verification, per-connection secrets, refetch-before-truth, and connection binding are required before use |
| Existing ingestion artifact storage/caps | Artifact hash/retention posture and bounded raw evidence pattern | ZIP/XLSX ingestion is a required extension: archive expansion limits, member/type allowlists, workbook parser caps, and quarantine semantics are not covered by current CSV/text/PDF/image/JSON caps |

## 5. Lane decomposition

Ownership is role-based. “Backend” means Laravel-for-Rust/domain/database; “Frontend” means Inertia React/UX; “Reviewer” means independent accounting/security correctness review. Numbers continue the ingestion blueprint lane sequence and are ordering labels, not GitHub numbers.

| Order | PR slice | Primary owner | Dependencies | Acceptance evidence |
|---|---|---|---|---|
| 20 | **Migration control-plane schema/domain** — batches/child batches/operations, workspace authority/write-policy state, source artifacts, object identities/version lineage, events, typed target links, inherited mapping records, verification input snapshots/typed reports/exceptions, FORCE RLS, immutable evidence, operation idempotency | Backend | adjudicated scope decisions | migration/RLS/composite-FK/immutability/idempotency transition tests; exactly-one current object/link lineage tests; authority uniqueness/combination/write-policy tests; no ledger writes proof |
| 20a | **File-export identity spike** — prove which QBO export formats/regions provide stable object IDs, versions/timestamps, tombstones, complete repeatable extracts, and bank-row identity; produce a written evidence matrix and degraded-semantics decision before file-based parallel run is approved | Backend + Reviewer | PR20 schema direction, Q2/Q4 adjudication | export fixture/API documentation evidence matrix, repeat-export identity comparison, explicit stable-identity vs hash-only degraded semantics decision, no production migration implementation |
| 21 | **QBO file-export intake and normalization** — ZIP/CSV/XLSX artifact ingestion, bounded parsers, initial object inventory, hashes, duplicates, quarantine, parser-versioned replay | Backend | PR20 | golden fixture tests, exact decimal/date/Unicode tests, malformed/zip-bomb/quarantine tests, archive/workbook cap tests, replay/idempotency tests; no dependence on PR20a for initial one-time import |
| 22 | **Mapping review backend** — account/party/tax/dimension/currency mapping proposals, collision/reuse detection, explicit signoff, immutable decisions | Backend | PR21 | mapping version/hash/signoff tests, cross-tenant collision tests, superseded approval failure tests |
| 23 | **Migration onboarding and mapping frontend** — batch creation, source inventory, mapping review, exception explanations, signoff UX | Frontend | PR22 read/write APIs | browser evidence at required widths, accessible diff/mapping tables, no hidden auto-approve copy |
| 24 | **Reference-data application backend** — create/reuse CoA, tax codes, dimensions, parties, financial accounts through existing services with target links | Backend | PR22 | exact replay/reuse tests, source lineage tests, no duplicate active reference rows, no journal writes proof |
| 25 | **Journal/history/opening-balance import backend** — controlled generation/posting of migration journals, exact scale-8 lines, period-lock policy, source links, batch commit/retry semantics | Backend | PR24 | balanced/unbalanced/reversal/voided-state tests, period-close tests, exact replay tests, immutable provenance tests |
| 26 | **Bank-transaction migration staging bridge** — QBO bank rows become canonical ingestion envelopes/items exactly once, with external IDs/version hashes and batch links | Backend | PR21, PR24 financial-account mapping/application completion | canonical ingestion lifecycle tests, dedupe/replay tests, financial-account scope tests, no auto-posting proof |
| 27 | **Verification/control-total backend** — distinct pre-commit validation, post-commit verification, and final-cutover verification reports for trial balance, balance sheet, P&L, journal/bank counts, tax and reconciliation comparisons | Backend | PR25, PR26 | exact scale-8 comparison fixtures, report-type/state truthfulness tests, documented-difference semantics, critical exception tests, immutable input snapshot/report tests |
| 27a | **Corrective remediation backend** — corrective child batches, journal reversal/remediation operations, corrected mapping versions, root-chain re-verification and remediation disclosure | Backend | PR27 | reversal-only journal correction tests, no direct mutation proof, staging/reconciliation remediation tests, corrective-child replay/idempotency tests, parent-state truthfulness tests |
| 28 | **Migration verification frontend** — control totals, exceptions, object lineage, quarantine resolution, corrective-remediation review/approval UX, reversal/remediation evidence, ready/not-ready truthfulness | Frontend | PR27 and PR27a APIs | browser evidence, exact delta rendering, corrective-remediation approval evidence, exception filtering/accessibility evidence |
| 29 | **Shadow parallel-run comparison loop** — repeated child-batch file delta imports/comparison periods using only identity semantics proven in PR20a, epoch/policy-stamped drift reports, no write-back | Backend | PR27a, PR20a | delta idempotency/watermark tests, missing/changed-object semantics tests, comparison epoch/write-policy provenance tests, drift classification tests, QuickBooks-authoritative copy review |
| 30 | **Parallel-run dashboard and exception workflow frontend** — comparison trends, unresolved exception aging, corrective-remediation review/approval entry points and outcome disclosure, cutoff checklist | Frontend | PR29 APIs | browser evidence, corrective-remediation workflow evidence, truthful QuickBooks-authoritative/Books-shadow labels |
| 31 | **Cutover/freeze/archive backend** — final export inventory, cutoff acknowledgment, final control verification, Books-authoritative flip record, archive completion proof | Backend | PR29, PR27a | one-time nonce/replay tests, critical-exception blocking tests, immutable acknowledgment tests, no write-back proof |
| 32 | **Cutover frontend** — owner/accountant checklist, explicit consequences, final signoff, post-cutover archive/verification links | Frontend | PR31 APIs | browser evidence, no ambiguous one-click cutover copy |
| 33 | **Optional QBO API connection lane** — Intuit OAuth, provider connection identity, object fetch/refetch, cursor/watermark, API source normalization into the same migration objects | Backend + security reviewer | Q2 approval, PR20, security design | OAuth/secret-hygiene tests, revoked/expired consent tests, cursor/replay/rate-limit tests, no plaintext secret proof |
| 34 | **Optional API parallel-run delta lane** — incremental QBO object deltas normalized into ingestion/migration batches | Backend | PR33 | mutable/deleted object transition tests, cursor regression tests, source refetch truthfulness tests |

Sequencing notes:

- PR20 is a mandatory implementation foundation; no import UI or ledger import may bypass it. PR20a may run in parallel as a time-boxed evidence spike, but its result gates file-based delta/parallel-run claims and PR29, not the initial one-time migration proof.
- PR23/24 may overlap once read APIs stabilize, but reference application still requires signed mapping decisions.
- PR26 intentionally creates staging rows only; journal/statement commit remains the existing ingestion commit path and explicit user review. PR26 cannot start until the financial-account mapping subset of PR24 is complete. Within `committing`, `commit_journal_history` must succeed before `stage_bank_transactions` whenever the immutable initial snapshot contains any `journal_entry` or `opening_balance` source object; this journal-first ordering lets bank staging truthfully evaluate strong-reference matches against committed migration journals. If the immutable initial snapshot contains no journal source objects, the dependency is trivially satisfied because no migration journal can appear later within that snapshot.
- PR29 uses child batches for repeated deltas; it does not mutate an already-parallel-running parent batch back into normalization/committing.
- PR33 is conditional. File-based migration must remain viable if the user defers or rejects QBO API integration, but file-based parallel-run granularity depends on the PR20a evidence.
- Frontend lanes may be re-sliced by the frontend orchestrator, but their backend dependencies and acceptance evidence remain binding.

## 6. Import and commit semantics

### 6.1 Batch lifecycle

Each batch has one normal-path lifecycle, plus the explicit remediation branch defined below:

`received → normalizing → mapping_review → validating → ready_for_commit → committing → committed → verifying → verified`

Only an initial migration batch that is selected for shadow operation continues to `parallel_running`; only a dedicated cutover batch continues to `cutover_ready → cutover_committed`. Failure branches are `failed`, `quarantined`, and `cancelled`. Every transition is version-checked, permission-checked, idempotent, and evented.

`validating` executes the `validate_pre_commit` operation and produces a `pre_commit_validation` report. `ready_for_commit` means that report passed; it does not claim production control totals. `committing` applies reference/journal/bank-staging operations. `committed` means those operations finished, not that their results are verified. `verifying` executes `verify_post_commit`; `verified` means the required `post_commit_verification` report is `passed`, `passed_with_remediation`, or an explicitly accepted `documented_difference` under the signoff rule in §3.4. `final_cutover_verification` is a separate report type used by the dedicated final archive/cutover batch and never collapses into either earlier claim.

Phase progress inside `committing` is represented by `migration_operations`, never by overloading status text. Retry/resume inspects the incomplete operation and its immutable request hash. Reference-data application, journal/history commit, bank staging, verification, delta normalization, and comparison are separate operations with explicit dependencies and result links.

Repeated parallel-run refreshes are child `delta_refresh` batches linked to the root batch. Each child has its own source artifacts, objects, operations, verification, and lifecycle, while approved root-chain mappings are inherited by reference as defined in §3.3. The parent remains `parallel_running`; it does not re-enter normalization/committing. A dedicated final archive/cutover batch performs the last inventory and authority transition so cutover evidence does not depend on mutable parent state.

### 6.1.1 Post-commit verification failure and corrective remediation

A failed `post_commit_verification` is not terminal by default because production effects may already exist, but it is never hidden or overwritten. The batch transitions `verifying → remediation_required`, and the failed verification report remains immutable evidence. The original batch does not re-enter `committing` and does not mutate/delete already-committed rows.

Recovery uses a child `corrective_remediation` batch linked to the failed batch and root chain:

1. The corrective batch inventories the failed report/exceptions and proposes explicit corrective operations.
2. Committed journal effects are corrected only through the existing journal reversal machinery, creating reversing journals and provenance links; original posted journals are never edited or deleted.
3. Uncommitted staging effects use existing reject/quarantine lifecycle transitions. Committed statement-line/reconciliation effects use the existing truthful cancellation/correction path; if no such path exists for the effect, remediation remains a critical exception rather than direct SQL mutation.
4. Corrected mappings are new mapping versions/decisions, never edits to immutable signoff evidence.
5. The corrective batch follows its own validate/commit/post-commit-verify lifecycle. While it is active, the parent is `remediating`.
6. When the corrective child is verified, a new root-chain-scoped post-commit verification including the original and corrective batches determines whether the parent can transition back through `verifying` to `verified`. That passing report must disclose `passed_with_remediation` provenance and link the original failure plus corrective child; plain `passed` is reserved for chains with no corrective remediation.
7. If remediation is impossible or rejected, the parent transitions to `failed`/`quarantined`/`cancelled` as appropriate and cannot become a cutover candidate.

A verifier-only defect that requires no data remediation may rerun `verify_post_commit` while the batch remains in `verifying`; any production-effect correction requires the corrective child batch path.

### 6.2 Reference-data application

1. Load approved immutable mapping decisions by exact version/hash/dependency hash, including inherited root-chain approvals valid for the current object version.
2. Lock the batch and mapping rows in canonical order.
3. Validate target existence/activity inside the tenant transaction.
4. Create or reuse targets through existing services wherever services exist.
5. Insert target links and operation outcomes in the same transaction.
6. Exact replay returns stored outcomes; semantic conflicts fail closed.

### 6.3 Journal/history generation

1. Validate batch status, cutoff policy, period state, currency/tax mappings, and source object completeness.
2. Materialize deterministic journal commands from canonical source payloads.
3. Validate scale-8 debit/credit equality per journal and per control group before any posting.
4. Use existing journal creation/posting logic rather than duplicating accounting rules.
5. Preserve reversal/void relationships only when source state is explicit; otherwise quarantine as unresolved rather than inventing state.
6. Link every header/line back to source objects. Line-level links are required when account/tax/party/dimension provenance must be reconstructed.
7. Historical posting into closed periods is forbidden unless the adjudicated migration mode explicitly initializes periods in order or uses controlled opening journals. There is no silent owner override.

### 6.4 Bank transaction staging

QBO bank rows normalize into the existing ledger-transaction candidate shape. Required canonical fields are transaction date, description, reference, amount, direction, currency, financial-account scope, external line/object ID, source object version/hash, raw payload reference, and dedupe hash. They enter review as uncommitted rows. Existing rules/proposals/feedback may categorize them, but migration itself does not auto-apply categories or post journals.

### 6.5 Delta and mutable objects

File-delta identity is not assumed. PR20a must prove whether the relevant QuickBooks export formats provide stable object IDs, object versions/timestamps, tombstones/deletion evidence, complete repeatable extracts, and stable bank-row identity. If stable identity exists, child delta batches resolve the stable `migration_object_identities` row, insert the next `migration_objects` version, and set `supersedes_migration_object_id` to the prior current version; deletion/tombstone or proven-complete absence becomes an explicit lineage version rather than silent disappearance. If stable identity does not exist, degraded semantics are explicit: row hashes are duplicate-detection evidence only, edits appear as missing-plus-new candidates, missing rows are never auto-removed, and bank rows route to review rather than silently superseding. API deltas use object IDs, versions, update timestamps, cursors, and provider deletions/tombstones where exposed. Mutable provider states supersede prior migration object versions truthfully; they never rewrite immutable evidence or committed financial history. If a provider mutates an object already committed to Books, the result is an exception requiring human resolution.

## 7. Verification strategy

### 7.1 Lane-level tests

- schema/RLS/composite-FK/immutability tests for every new table;
- exact replay/conflict idempotency tests for batch intake, mapping application, journal generation, bank staging, verification, delta import, and cutover;
- golden QBO export fixtures with exact scale-8 totals, Unicode names, malformed rows, duplicate object IDs, missing fields, timezone/date-boundary cases, and multicurrency cases;
- adversarial ZIP/XLSX/CSV tests for archive bombs, expansion-ratio/member-count violations, oversized cells, formula-injection text, invalid dates, negative/zero amounts, inconsistent debit/credit totals, and encoding ambiguity;
- cross-workspace isolation tests under `app_runtime` FORCE RLS;
- exactly-one typed target-link, ownership-vs-usage/evidence exclusivity, immutable superseding-link, chain-scoped ownership uniqueness, many-to-one usage allowance, and retraction/correction tests;
- workspace authority transition/write-policy/comparison-epoch/read-only enforcement and at-most-one active cutover candidate tests;
- accepted versus unaccepted documented-difference verification and candidate eligibility tests;
- blocking versus non-authoritative/superseded terminal child-batch chain-validity tests;
- target-link carry-forward across superseded object versions and verification snapshots that resolve inherited assertions;
- mapping inheritance by reference, nonmaterial-change reuse, and material-change reapproval staleness tests;
- corrective child-batch remediation, reversal-only journal correction, parent remediation state, and `passed_with_remediation` disclosure tests;
- no-direct-ledger proof before mapping signoff and batch verification;
- genuine two-connection serialization tests for concurrent batch commit, mapping amendment, child-batch delta refresh, authority transition, and cutover;
- frontend browser evidence for all user-visible lanes.

### 7.2 Control totals

Verification compares, at minimum:

- trial balance by period/currency/account;
- balance sheet and P&L totals by period/currency;
- journal count and exact debit/credit sums;
- bank transaction counts and exact inflow/outflow sums by financial account;
- opening/closing cash/bank balances by financial account;
- tax-code totals where source data supports them;
- reconciliation statement counts/ending balances where source evidence exists;
- unmigrated/quarantined object counts by type and reason.

Results are `matched`, `documented_difference`, or `unresolved`. A documented difference requires a human-readable reason and signoff; it is not silently treated as matched.

### 7.3 Parallel-run comparison reports

Each comparison period reports QuickBooks-authoritative versus Books-shadow balances/counts, exact deltas, drift since prior period, unresolved exception aging, and missing/extra object lists. Reports are immutable and reproducible because they link immutable canonical input snapshot artifacts/rows, exact mapping versions, verifier versions, and the complete bounded input set—not merely mutable rows plus hashes. The UI must label the authoritative system truthfully before and after cutoff.

### 7.4 Cutover criteria

Cutover is blocked until:

- zero unresolved critical exceptions;
- all required control totals are exact matches or explicitly accepted documented differences;
- final QuickBooks archive/export inventory is complete and hash-verified;
- bank/reconciliation evidence is reviewed;
- tax/BIR mappings are signed off;
- owner/accountant cutoff acknowledgment is recorded with exact batch/report hashes;
- fallback/archive runbook is present;
- no unresolved blocking terminal failure or unremediated `remediation_required`/`remediating` batch exists in the root chain;
- no background commit/delta/remediation job for the batch or any linked child batch is still running.

## 8. Rollout strategy

1. **Internal pilot workspace:** synthetic plus redacted customer-like QBO exports; no customer data until parser/control totals pass.
2. **Customer trial batch:** isolated migration batch in the real workspace, no production reference/ledger effects.
3. **Mapping/signoff pilot:** accountant reviews mappings and exceptions in the UI.
4. **Shadow parallel run:** repeated comparisons while QuickBooks remains authoritative.
5. **Cutover:** final archive, verification, acknowledgment, Books-authoritative flip.
6. **Post-cutover:** QuickBooks read-only/archive only; monitor exceptions; no write-back sync.

Feature rollout uses `workspace_migration_states` rather than a global flag. A workspace can have multiple trial batches and multiple child delta batches, but at most one active cutover candidate. Q10 write-policy enforcement is part of that state transition, not UI copy alone.

## 9. Trust boundaries and threat model

### 9.1 Untrusted source data

QuickBooks files/API responses are untrusted input. Parsers must enforce archive/file/cell/payload caps, avoid evaluating formulas/macros, canonicalize Unicode/dates/decimals deterministically, and quarantine malformed or internally inconsistent data. Descriptions and memos are data, never executable rule logic or trusted instructions.

### 9.2 OAuth/provider credentials

QBO API work is conditional. Tokens and client secrets are never plaintext rows, logs, telemetry, artifacts, or report payloads. Consent evidence is stored as hashes/metadata, revocation is represented explicitly, and provider object truth is refetched where possible rather than trusting webhook payloads.

### 9.3 Authorization

Only owner/admin/accountant roles may create migration batches or approve mappings/cutover; bookkeeper may review/prepare only if explicitly granted by the final authorization matrix; viewers read only permitted verification/provenance surfaces. Every commit/cutover revalidates role and workspace membership inside the transaction.

### 9.4 Database trust boundary

As documented in the ingestion/rules lanes, database constraints can reject incoherent provenance and invalid financial state, but they cannot distinguish a fully coherent metadata-complete forgery created directly by `app_runtime` from legitimate service writes while one role owns both control-plane and application writes. Residual impact for migration includes denial or falsification of control-plane availability/evidence; financial correctness remains defended by ledger invariants, period locks, exact totals, verification reports, and human signoff. The documented follow-up is control-plane role separation for system-only migration/provenance writes.

### 9.5 Parallel-run integrity

The design assumes QuickBooks is authoritative before cutoff and Books is shadow. Under recommended Q10=A, migration-scope operational writes in Books are hard-blocked rather than treated as ordinary drift. A blocked write attempt is evidence of enforcement; an actual bypass is an incident/exception requiring owner-visible resolution. If the user instead adjudicates Q10=B, only then are operational writes allowed and reported as drift. There is no conflict resolution because Books never writes back.

## 10. Explicit non-goals for v1

- bidirectional QuickBooks synchronization or write-back;
- automatic rollback/reverse migration;
- full invoice/bill/payment/item/payroll/attachment parity;
- fabrication of historical reconciliation matches;
- automatic tax/BIR inference;
- auto-posting bank transactions;
- live bank aggregator feeds;
- treating QuickBooks audit history as if it were native Books audit history;
- weakening period locks, immutable journals, RLS, exact decimal behavior, or the human approval lifecycle.

## 11. Implementation gates

Before PR20 implementation starts, the user must answer Q1-Q10. The implementation orchestrator should record the answers in this document or a linked decision record. PR20a is a required evidence spike before claiming file-based delta/parallel-run semantics; if stable file identity is absent, the implementation must use the documented degraded review semantics or require the API lane for that object family. If Q2 selects API-first or both, PR33 requires a separate OAuth/security design review before any provider credential flow is implemented.
