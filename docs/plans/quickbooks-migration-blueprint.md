# QuickBooks migration and parallel-run implementation blueprint

Revised: 2026-12-11  
Status: decision-oriented implementation blueprint only; no production implementation approved by this document.  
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

## 1. Scope decisions requiring user adjudication

Each question must be answered before implementation starts. Recommendations are the default implementation posture if the user does not choose otherwise.

### Q1. Which QuickBooks objects are in v1?

**Options:**

A. **GL/history migration only — recommended.** v1 imports chart of accounts, tax codes, dimensions/classes/locations, customers/vendors/employees as parties, opening balances, journal entries, and bank transactions into staging/review. Invoices, bills, payment applications, items/products, payroll/time, attachments, recurring transactions, estimates, purchase orders, users/permissions, and QuickBooks audit history are quarantined/non-goals.  
B. GL/history plus lossy operational documents. Invoice/bill/payment-like objects become reviewed journals with explicit loss of source-document semantics.  
C. Full object parity. Requires new AR/AP/item/payment/attachment models before migration; not achievable as a safe v1 lane.

**Recommendation:** A. It can make trial balances tie without falsely claiming operational parity. Payment applications and source-document states must be reported as unresolved source objects rather than flattened silently.

### Q2. Is the first import lane file-based, API-based, or both?

**Options:**

A. **File-based export import first; QBO API connection deferred — recommended.** Lower integration friction and no Intuit app approval dependency; acceptable for migration pilots and cutoff archives.  
B. QBO API first. Better object identity, metadata, and incremental deltas, but requires Intuit OAuth/app approval/rate-limit/security review before implementation.  
C. Both in v1. File import establishes history; API handles delta/parallel-run refresh.

**Recommendation:** A for the first production lane, with schema and connectors designed so C can be added without rework. Do not make API approval a blocker for the pilot.

### Q3. How much history must migrate?

**Options:**

A. **Hybrid — recommended.** Import complete journal history when the export is complete and internally consistent; otherwise use approved opening-balance journals at cutoff plus immutable archived detail for drilldown.  
B. Full journal history always. Best drilldown but highest export inconsistency/period-lock/multicurrency risk.  
C. Opening balances only. Fastest cutover but weak audit drilldown and weak parallel-run comparison.

**Recommendation:** A. The batch must declare which mode was used; verification reports must not pretend opening-balance-only migration preserves transaction-level history.

### Q4. How long and how strictly does parallel run operate?

**Options:**

A. **One full monthly close plus at least four weekly comparison cycles, whichever is longer — recommended.** QuickBooks remains authoritative until cutoff; Books is read-only/shadow for migrated operations.  
B. Fixed 30 days. Simple but may miss month-close defects.  
C. User-selected duration. Flexible but weakens cutover discipline.

**Recommendation:** A. Cutover requires zero unresolved critical exceptions and explicit owner/accountant signoff, not merely elapsed time.

### Q5. What happens to historical reconciliation state?

**Options:**

A. **Report-only reconstruction — recommended.** Preserve source reconciliation evidence where available, compare closing balances and matched counts, but do not fabricate `reconciliation_matches` when source linkage cannot be proven.  
B. Best-effort reconstruction. Create matches by amount/date/reference inference.  
C. Ignore reconciliation history entirely.

**Recommendation:** A. Fabricated matches corrupt accounting evidence. Post-cutoff reconciliation can use the existing reconciliation machinery truthfully.

### Q6. Who approves tax/BIR and multicurrency mappings?

**Options:**

A. **Accountant or owner explicit signoff required — recommended.** Unknown QuickBooks tax treatments route to review; no silent US-sales-tax-to-BIR mapping.  
B. Automatic mapping with post-import review.  
C. Exclude tax/mapping data.

**Recommendation:** A. Currency rates, source/home amounts, rounding policy, and BIR tax treatment must be explicit batch evidence.

### Q7. Are attachments in v1?

**Options:**

A. **Quarantined/non-goal — recommended.** Preserve source references/metadata when available, but do not claim document migration.  
B. Migrate attachments into a new general document model.  
C. Migrate only statement attachments into existing reconciliation documents.

**Recommendation:** A. A general attachment model is a separate product lane.

### Q8. Is rollback after cutoff in scope?

**Options:**

A. **Archive-and-restore runbook, not automated reverse sync — recommended.** Pre-cutoff QuickBooks archive/final export is immutable evidence; rollback is a controlled operational migration back, not a sync feature.  
B. Automated bidirectional rollback.  
C. No rollback plan.

**Recommendation:** A. Bidirectional sync/rollback is explicitly out of scope.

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

- `source_system` (`quickbooks_online` initially), `source_product_region`, `import_lane` (`file_export`, `qbo_api`), `migration_mode` (`full_history`, `opening_balance_plus_archive`, `opening_balance_only`);
- `source_company_id` or redacted company fingerprint when available;
- `cutoff_date`, `functional_currency`, `timezone` snapshot fields;
- `status` (`received`, `normalizing`, `mapping_review`, `ready_for_verification`, `verified`, `committing`, `committed`, `parallel_running`, `cutover_ready`, `cutover_committed`, `failed`, `quarantined`, `cancelled`);
- immutable `source_snapshot_sha256`, canonical `batch_config_json`, `batch_config_sha256`;
- deterministic `idempotency_key`, `correlation_id`;
- versioned mutable control state with `version` and optimistic transition checks.

`migration_batch_events` is append-only evidence for every transition, approval, exception-state change, verification run, retry, cancellation, and cutover acknowledgment. It stores previous/next state, reason, bounded metadata, actor, and correlation id.

`migration_source_artifacts` stores immutable source-file/API evidence metadata: artifact kind, filename/content type/byte size, storage reference or content hash, payload hash, parser/extractor version, encryption/redaction state, and retention class. Raw artifacts follow the same caps and retention posture as ingestion artifacts; secrets are never stored in artifact metadata.

### 3.2 Source objects and provenance

`migration_objects`

- `batch_id` tenant-composite FK;
- `source_object_type` (`account`, `tax_code`, `class`, `location`, `customer`, `vendor`, `employee`, `journal_entry`, `bank_transaction`, `invoice`, `bill`, `payment`, `item`, `attachment`, `unsupported`, etc.);
- `source_object_id`, `source_object_version`, `source_updated_at`, `source_deleted_state` when available;
- canonical normalized payload JSON, payload hash, raw-artifact reference, parse status, normalization status;
- `disposition` (`pending`, `mapped`, `approved`, `committed`, `reused_existing`, `quarantined`, `skipped_non_goal`, `lossy_journal_only`, `unresolved`);
- bounded exception/reason code, deterministic object dedupe/hash key, row/version control.

`migration_object_events` is append-only evidence for normalization, disposition changes, mapping links, quarantine, retry, and commit outcomes. Object rows may be versioned for remapping, but the source payload/hash/event chain is immutable.

`migration_target_links`

- links one migration object to a target (`account`, `party`, `tax_code`, `dimension`, `financial_account`, `journal_header`, `journal_line`, `ingestion_envelope`, `ingestion_item`, `reconciliation`, `statement_line`, `migration_exception`);
- stores target id, target hash/version at commit time, action (`created`, `reused_existing`, `linked_existing`, `skipped`, `quarantined`), reason, actor, and idempotency operation identity;
- unique on `(workspace_id, batch_id, migration_object_id, target_type)` for the primary target and unique target-link identity where reuse must be exclusive.

This table is mandatory even when the target table has an idempotency key: `journal_headers.source='import'` and a journal idempotency key do not prove which QuickBooks object produced the row.

### 3.3 Mapping decisions

`migration_mappings`

- batch-scoped mapping subject type (`account`, `party`, `tax_code`, `dimension`, `currency`, `financial_account`, `rounding_policy`, `opening_balance_policy`);
- source key/object id, source display metadata, canonical source hash;
- proposed target type/id or explicit `create_new`/`reuse_existing`/`quarantine` decision;
- status (`proposed`, `needs_review`, `approved`, `rejected`, `superseded`), confidence/evidence metadata, resolution reason;
- version, actor, correlation id.

`migration_mapping_decisions` is immutable signoff evidence: mapping id/version, decision hash, decision type, exact target diff, actor capability, signed-off-by user id, signed-off-at, and optional accountant-note hash. Applying mappings requires the exact approved version/hash and fails closed if superseded.

### 3.4 Verification, exceptions, and parallel run

`migration_control_totals`

- batch/report run scoped, period/currency/accounting-basis dimensions;
- source/report kind (`trial_balance`, `balance_sheet`, `profit_and_loss`, `journal_count`, `bank_transaction_count`, `tax_summary`, `reconciliation_summary`, custom control);
- exact scale-8 expected/actual/delta values, count values, canonical comparison hash, tolerance policy, result (`matched`, `documented_difference`, `unresolved`, `not_applicable`).

`migration_verification_reports`

- immutable verification run metadata: input snapshot hash, rules/version, verifier version, started/finished timestamps, overall result, critical/blocking counts, bounded summary JSON;
- `migration_exceptions` stores unresolved rows with severity (`info`, `warning`, `critical`), reason code, subject object/control total, status, owner-facing explanation, resolution evidence link.

`migration_parallel_run_comparisons`

- comparison period/currency/financial-account scope;
- source-control snapshot hash, Books snapshot hash, compared-at timestamps;
- exact balance/count/tax/reconciliation deltas, drift classification, exception links;
- immutable once created. A new comparison period creates a new row rather than rewriting history.

### 3.5 Connector/connection identity

`provider_connections`

- provider (`quickbooks_online`, later Stripe/Shopify/etc.), provider environment, workspace binding;
- external company/realm/account/merchant/shop identifiers, redacted display metadata;
- credential reference/type, OAuth grant id/version or external secret reference, scopes, consent actor, consent evidence hash;
- status (`pending_authorization`, `active`, `paused`, `revoked`, `expired`, `quarantined`), versioned state;
- never stores plaintext secrets. Secret material belongs in the existing secret/encryption infrastructure or an external secret manager reference.

`provider_connection_events` is immutable setup/auth/refresh/revoke/quarantine evidence. `provider_connection_cursors` stores versioned sync cursors/watermarks per object family, last successful fetch, and retry state. `ingestion_envelopes.source_connection_id` should gain a tenant-composite FK to this table when the first connector lane lands; until then it remains an unbound placeholder and must not be trusted as identity.

### 3.6 Relational and security requirements

- Every target link to tenant data uses composite `(workspace_id, target_id)` foreign keys where the target supports them; otherwise the migration adds the missing target unique index first.
- Events/artifacts/reports/comparisons/target links have insert-only application grants and database immutability triggers after insertion.
- Batch/object/mapping state transitions use optimistic versions and append-only events in the same transaction.
- All JSON payloads have type/size caps; raw source payloads are bounded and large files live in artifact storage with hashes.
- Idempotency records are immutable and non-expiring for migration commits, following the journal/business-rule precedent.
- No table stores OAuth access tokens, client secrets, or webhook secrets in plaintext.

## 4. Reuse mapping: existing machinery reused vs extended

| Existing machinery | Reuse | Required extension |
|---|---|---|
| `accounts`, `tax_codes`, `dimensions`, `parties`, `financial_accounts` | Direct target models for reference data | Source-object provenance through `migration_target_links`; collision/reuse review UI; possibly additional metadata only where accounting semantics require it |
| `journal_headers`/`journal_lines` and `JournalService` | Exact ledger representation, balance validation, period locks, reversal semantics, scale-8 arithmetic, `source='import'` | Batch-aware import path that preserves source lineage and idempotency without bypassing posting validation; no duplicated ledger logic |
| `workspaces.books_closed_through` and period-close service | Binding control for historical posting | Explicit migration mode/cutoff policy; close periods in order or controlled opening-balance policy |
| `ingestion_envelopes`/`ingestion_items` | Canonical bank-transaction staging, dedupe, review state, provenance, external IDs, payload hashes, commit linkage | Connector connection FK/identity; QBO parser/normalizer; migration batch linkage; object-version/superseded semantics for API deltas |
| `ingestion_item_staging_assignments` | Category/party/tag staging before commit | No structural change expected |
| Proposal payload/approval/application machinery | Human approval of sensitive effects where appropriate | Migration batch mapping approvals are control-plane decisions; do not force them through staged-row proposals unless they affect ingestion rows |
| Business rules, simulations, feedback | Post-import categorization/review of bank rows | No migration-specific rule semantics in v1 |
| Bank/reconciliation commit bridges | Commit reviewed bank rows into journals/statement lines using existing paths | Link commit outcomes back to migration objects/target links; do not duplicate commit logic |
| `reconciliations`, `statement_lines`, `reconciliation_matches` | Post-cutoff reconciliation and verified evidence | Report-only historical migration comparison; no fabricated matches |
| `operation_idempotency` and domain-specific immutable operation tables | Replay/conflict semantics | Migration operations use immutable non-expiring batch-scoped operation records or table-native idempotency identities |
| `activity_logs` | User-visible operational audit | Not a substitute for immutable migration events/provenance |
| `ingestion_migration_preflight_reports` | Pattern for preflight evidence | Generalize concept into migration verification reports; do not overload the current single-kind table |
| Inbound webhook prototype | Later QBO API event trigger research only | Provider-native verification, per-connection secrets, refetch-before-truth, and connection binding are required before use |

## 5. Lane decomposition

Ownership is role-based. “Backend” means Laravel-for-Rust/domain/database; “Frontend” means Inertia React/UX; “Reviewer” means independent accounting/security correctness review. Numbers continue the ingestion blueprint lane sequence and are ordering labels, not GitHub numbers.

| Order | PR slice | Primary owner | Dependencies | Acceptance evidence |
|---|---|---|---|---|
| 20 | **Migration control-plane schema/domain** — batches, source artifacts, objects, events, target links, mapping records, verification/exception tables, FORCE RLS, immutable evidence, operation idempotency | Backend | adjudicated scope decisions | migration/RLS/composite-FK/immutability/idempotency transition tests; no ledger writes proof |
| 21 | **QBO file-export intake and normalization** — ZIP/CSV/XLSX artifact ingestion, bounded parsers, object inventory, hashes, duplicates, quarantine, parser-versioned replay | Backend | PR20 | golden fixture tests, exact decimal/date/Unicode tests, malformed/zip-bomb/quarantine tests, replay/idempotency tests |
| 22 | **Mapping review backend** — account/party/tax/dimension/currency mapping proposals, collision/reuse detection, explicit signoff, immutable decisions | Backend | PR21 | mapping version/hash/signoff tests, cross-tenant collision tests, superseded approval failure tests |
| 23 | **Migration onboarding and mapping frontend** — batch creation, source inventory, mapping review, exception explanations, signoff UX | Frontend | PR22 read/write APIs | browser evidence at required widths, accessible diff/mapping tables, no hidden auto-approve copy |
| 24 | **Reference-data application backend** — create/reuse CoA, tax codes, dimensions, parties, financial accounts through existing services with target links | Backend | PR22 | exact replay/reuse tests, source lineage tests, no duplicate active reference rows, no journal writes proof |
| 25 | **Journal/history/opening-balance import backend** — controlled generation/posting of migration journals, exact scale-8 lines, period-lock policy, source links, batch commit/retry semantics | Backend | PR24 | balanced/unbalanced/reversal/voided-state tests, period-close tests, exact replay tests, immutable provenance tests |
| 26 | **Bank-transaction migration staging bridge** — QBO bank rows become canonical ingestion envelopes/items exactly once, with external IDs/version hashes and batch links | Backend | PR20, PR21 | canonical ingestion lifecycle tests, dedupe/replay tests, financial-account scope tests, no auto-posting proof |
| 27 | **Verification/control-total backend** — trial balance, balance sheet, P&L, journal/bank counts, tax and reconciliation comparison run generation | Backend | PR25, PR26 | exact scale-8 comparison fixtures, documented-difference semantics, critical exception tests, immutable report tests |
| 28 | **Migration verification frontend** — control totals, exceptions, object lineage, quarantine resolution, ready/not-ready truthfulness | Frontend | PR27 APIs | browser evidence, exact delta rendering, exception filtering/accessibility evidence |
| 29 | **Shadow parallel-run comparison loop** — repeated file-based delta imports/comparison periods, drift reports, no write-back | Backend | PR27 | delta idempotency/watermark tests, drift classification tests, QuickBooks-authoritative copy review |
| 30 | **Parallel-run dashboard and exception workflow frontend** — comparison trends, unresolved exception aging, cutoff checklist | Frontend | PR29 APIs | browser evidence, truthful QuickBooks-authoritative/Books-shadow labels |
| 31 | **Cutover/freeze/archive backend** — final export inventory, cutoff acknowledgment, final control verification, Books-authoritative flip record, archive completion proof | Backend | PR29 | one-time nonce/replay tests, critical-exception blocking tests, immutable acknowledgment tests, no write-back proof |
| 32 | **Cutover frontend** — owner/accountant checklist, explicit consequences, final signoff, post-cutover archive/verification links | Frontend | PR31 APIs | browser evidence, no ambiguous one-click cutover copy |
| 33 | **Optional QBO API connection lane** — Intuit OAuth, provider connection identity, object fetch/refetch, cursor/watermark, API source normalization into the same migration objects | Backend + security reviewer | Q2 approval, PR20, security design | OAuth/secret-hygiene tests, revoked/expired consent tests, cursor/replay/rate-limit tests, no plaintext secret proof |
| 34 | **Optional API parallel-run delta lane** — incremental QBO object deltas normalized into ingestion/migration batches | Backend | PR33 | mutable/deleted object transition tests, cursor regression tests, source refetch truthfulness tests |

Sequencing notes:

- PR20 through PR22 are mandatory foundations; no import UI or ledger import may bypass them.
- PR23/24 may overlap once read APIs stabilize, but reference application still requires signed mapping decisions.
- PR26 intentionally creates staging rows only; journal/statement commit remains the existing ingestion commit path and explicit user review.
- PR33 is conditional. File-based migration must remain viable if the user defers or rejects QBO API integration.
- Frontend lanes may be re-sliced by the frontend orchestrator, but their backend dependencies and acceptance evidence remain binding.

## 6. Import and commit semantics

### 6.1 Batch lifecycle

`received → normalizing → mapping_review → ready_for_verification → verified → committing → committed → parallel_running → cutover_ready → cutover_committed`

Failure branches: `failed`, `quarantined`, `cancelled`. Every transition is version-checked, permission-checked, idempotent, and evented. `verified` is truthful only when all critical exceptions are either absent or explicitly documented as accepted differences.

### 6.2 Reference-data application

1. Load approved immutable mapping decisions by exact version/hash.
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

File deltas use explicit date windows plus object/row hashes. API deltas use object IDs, versions, update timestamps, cursors, and provider deletions/tombstones where exposed. Mutable provider states supersede prior migration object versions truthfully; they never rewrite immutable evidence or committed financial history. If a provider mutates an object already committed to Books, the result is an exception requiring human resolution.

## 7. Verification strategy

### 7.1 Lane-level tests

- schema/RLS/composite-FK/immutability tests for every new table;
- exact replay/conflict idempotency tests for batch intake, mapping application, journal generation, bank staging, verification, delta import, and cutover;
- golden QBO export fixtures with exact scale-8 totals, Unicode names, malformed rows, duplicate object IDs, missing fields, timezone/date-boundary cases, and multicurrency cases;
- adversarial ZIP/XLSX/CSV tests for archive bombs, oversized cells, formula-injection text, invalid dates, negative/zero amounts, inconsistent debit/credit totals, and encoding ambiguity;
- cross-workspace isolation tests under `app_runtime` FORCE RLS;
- no-direct-ledger proof before mapping signoff and batch verification;
- genuine two-connection serialization tests for concurrent batch commit, mapping amendment, delta refresh, and cutover;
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

Each comparison period reports QuickBooks-authoritative versus Books-shadow balances/counts, exact deltas, drift since prior period, unresolved exception aging, and missing/extra object lists. Reports are immutable and reproducible from stored input hashes. The UI must label the authoritative system truthfully before and after cutoff.

### 7.4 Cutover criteria

Cutover is blocked until:

- zero unresolved critical exceptions;
- all required control totals are exact matches or explicitly accepted documented differences;
- final QuickBooks archive/export inventory is complete and hash-verified;
- bank/reconciliation evidence is reviewed;
- tax/BIR mappings are signed off;
- owner/accountant cutoff acknowledgment is recorded with exact batch/report hashes;
- fallback/archive runbook is present;
- no background commit/delta job for the batch is still running.

## 8. Rollout strategy

1. **Internal pilot workspace:** synthetic plus redacted customer-like QBO exports; no customer data until parser/control totals pass.
2. **Customer trial batch:** isolated migration batch in the real workspace, no production reference/ledger effects.
3. **Mapping/signoff pilot:** accountant reviews mappings and exceptions in the UI.
4. **Shadow parallel run:** repeated comparisons while QuickBooks remains authoritative.
5. **Cutover:** final archive, verification, acknowledgment, Books-authoritative flip.
6. **Post-cutover:** QuickBooks read-only/archive only; monitor exceptions; no write-back sync.

Feature rollout should use explicit workspace migration state rather than a global flag. A workspace can have multiple trial batches but at most one active cutover candidate.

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

The design assumes QuickBooks is authoritative before cutoff and Books is shadow. There is no conflict resolution because Books never writes back. If both systems are changed operationally during parallel run, drift is reported as an exception rather than reconciled automatically.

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

Before PR20 implementation starts, the user must answer Q1-Q8. The implementation orchestrator should record the answers in this document or a linked decision record. If Q2 selects API-first or both, PR33 requires a separate OAuth/security design review before any provider credential flow is implemented.
