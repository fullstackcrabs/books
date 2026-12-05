# Books — Backend v1 Architecture & Implementation Plan (`laravel-rust` 0.2.0)

**Role:** Agent 1 (Backend Rust Engineer)  
**Target Stack:** `laravel-rust` `0.2.0` (Rust 1.99+, Axum, SQLx, Inertia/React) + PostgreSQL 16+  
**Reference Audited:** `hexuria/buwiz-books` (schema, COA/mappings, money, RLS, period locks, reconciliation triggers `0041`–`0053`, permissions)

---

## 1. v1 Scope vs Deferred

v1 focuses strictly on **core day-to-day bookkeeping and accounting correctness**, multi-workspace tenancy, extensible category/tax plumbing, and real-time/webhook infrastructure.

| Area | In v1 (Build Now) | Deferred (Post-v1) |
| --- | --- | --- |
| **Tenancy & Auth** | 1 login -> N workspaces; workspace switcher; member invites; 5-role RBAC (`owner`, `admin`, `accountant`, `bookkeeper`, `viewer`); strict PostgreSQL RLS (`FORCE` + `app_runtime`, no `IS NULL` bypass) | Enterprise Business Groups / multi-entity consolidation, SSO/SAML, Stripe billing/subscriptions |
| **Chart of Accounts & Categories** | Hierarchical 5-digit COA, 8 canonical `account_type`s + legal `subtype`s, idempotent presets (incl. `philippines_smb`), extensible `category_mappings` & `posting_rules`, tax/service classification hooks | Custom COA builder wizard UI, multi-currency revaluation engine |
| **Core Double-Entry Ledger** | `journal_headers` + `journal_lines`, 4 UI paradigms (`pay_in`, `pay_out`, `transfer`, `journal`), inline-edit propagation rules, DB-enforced balance + non-empty lines + posted immutability + amend-by-reversal lineage, idempotency keys, atomic sequences | Automated duplicate-detection ML/AI engine, AI inbox / OCR / email ingestion, review-agent rule engine |
| **Bookkeeper Primitives** | Parties (vendors/customers/employees/banks/gov), Dimensions (departments/locations/projects), Financial Accounts (manual bank/card accounts), Bank Reconciliation (statement lines, 1:1 & split clearing with commit-state exclusivity triggers), Period Close / Lock (`closed_through`) | Live bank feeds (Plaid/Mercury), AI reconciliation suggestions, document OCR bounding boxes |
| **Financial Reporting** | Trial Balance, General Ledger, Account Activity, Income Statement (P&L), Balance Sheet, Tax Summary Export (BIR-ready read model for `buwiz-forms`), CSV streaming export | Consolidated multi-entity reporting projections, budgeting/forecasting |
| **Sub-ledgers & Workflows** | **Deferred** (only clean extension hooks & category scopes in v1) | Invoicing (AR), Bills (AP), Payment Links, Payroll compliance runs, BIR form PDF/DAT generation (handled by `buwiz-forms`) |
| **Real-time & Webhooks** | `laravel::broadcast` + Reverb private workspace channels, Inertia live props, signed outbound webhooks with queued retries, verified inbound webhook gateway | High-throughput Kafka/event-bus streaming |

---

## 2. Multi-Workspace Tenancy, RBAC & PostgreSQL RLS

### 2.1 Tenancy Schema (1 Login -> N Workspaces)

- **`users`**: `id UUIDv7 PK`, `name`, `email UNIQUE`, `password_hash`, `email_verified_at`, `remember_token`, `timestamps`. Uses `laravel::auth` session guard (`model::Users`).
- **`sessions`**: Framework `laravel::session::table!()` plus `active_workspace_id UUID NULL` (or stored in session state + validated on every request against `workspace_members`).
- **`workspaces`**: `id UUIDv7 PK`, `name`, `slug UNIQUE`, `functional_currency CHAR(3) DEFAULT 'PHP'`, `fiscal_year_start_month SMALLINT DEFAULT 1`, `closed_through DATE NULL`, `country_code CHAR(2) DEFAULT 'PH'`, `tin VARCHAR(32) NULL`, `settings JSONB DEFAULT '{}'`, `timestamps`.
- **`workspace_members`**: `id UUIDv7 PK`, `workspace_id UUID FK -> workspaces`, `user_id UUID FK -> users`, `role VARCHAR(32) NOT NULL`, `joined_at TIMESTAMPTZ`, `UNIQUE(workspace_id, user_id)`.
  - Guardrail: DB trigger or transactional check prevents removing/demoting the last `owner` of a workspace.
- **`workspace_invitations`**: `id UUIDv7 PK`, `workspace_id UUID FK`, `email VARCHAR(255)`, `role VARCHAR(32)`, `token_hash CHAR(64) UNIQUE` (SHA-256 of opaque token; raw token emailed once), `invited_by UUID FK -> users`, `status VARCHAR(16)` (`pending`, `accepted`, `revoked`, `expired`), `expires_at TIMESTAMPTZ`, `accepted_at TIMESTAMPTZ NULL`, `timestamps`.
  - Partial unique index on `(workspace_id, lower(email)) WHERE status = 'pending'`.
- **`workspace_secrets`**: Server-only table (`workspace_id PK`, encrypted `webhook_signing_secret`, future integration keys via `laravel::crypt`) — never serialized into Inertia shared props.

### 2.2 Invitation Flow

1. `owner` or `admin` creates invitation (`POST /workspaces/{workspace}/invitations`) -> generates 32-byte random token, stores `token_hash`, queues notification email (`laravel::mail` / `laravel::notification`).
2. Invitee opens `/invitations/{token}`:
   - If logged out -> registers or logs in (redirected back with token preserved).
   - Acceptance (`POST /invitations/{token}/accept`) runs in `db::connection("admin")?.transaction(...)`: verifies `status = 'pending'`, `expires_at > now()`, email match (case-insensitive), inserts `workspace_members`, marks invitation `accepted`, sets `active_workspace_id`, and dispatches `MemberJoined` event.

### 2.3 RBAC Permission Matrix (`laravel::auth::policy`)

5 workspace roles, evaluated via typed `#[laravel::auth::policy]` structs against `(User, WorkspaceMembership)` resolved fresh from `workspace_members` per request (never trusted from cookies):

| Capability | `owner` | `admin` | `accountant` | `bookkeeper` | `viewer` |
| --- | :---: | :---: | :---: | :---: | :---: |
| Delete workspace / transfer ownership | Yes | — | — | — | — |
| Manage members, invites, webhooks, settings | Yes | Yes | — | — | — |
| Manage COA, presets, category mappings | Yes | Yes | Yes | — | — |
| Close / reopen accounting periods | Yes | Yes | Yes | — | — |
| Draft journals (`pay_in`, `pay_out`, `transfer`, `journal`) | Yes | Yes | Yes | Yes | — |
| Post / void / amend-by-reversal journals | Yes | Yes | Yes | — | — |
| Reconcile: match/clear statement lines | Yes | Yes | Yes | Yes | — |
| Reconcile: finalize / reopen period | Yes | Yes | Yes | — | — |
| Manage parties, dimensions, financial accounts | Yes | Yes | Yes | Yes | — |
| View ledger & export financial reports | Yes | Yes | Yes | Yes | Yes |

### 2.4 Strict PostgreSQL RLS Design (No `IS NULL` Bypass)

Directly resolves the `buwiz-books` RLS hardening gap from day 1:

1. **Two Database Roles & Connections** in `src/config/database.rs`:
   - `default` (`DATABASE_URL`): connects as non-owner `app_runtime` (`LOGIN NOBYPASSRLS`, DML-only grants on `public` tables/sequences, `REVOKE CREATE ON SCHEMA public`). All normal app queries run here.
   - `admin` (`ADMIN_DATABASE_URL`): connects as migration/system role (`BYPASSRLS` or table owner). Used **only** by migrations, seeders, login/session resolution, invitation token lookup, and inbound webhook verification before workspace resolution.
2. **Strict Policies on Every Tenant Table**:
   - `ALTER TABLE <t> ENABLE ROW LEVEL SECURITY; ALTER TABLE <t> FORCE ROW LEVEL SECURITY;`
   - Helper functions:
     ```sql
     CREATE OR REPLACE FUNCTION current_workspace_id() RETURNS uuid LANGUAGE sql STABLE AS $$
       SELECT NULLIF(current_setting('app.current_workspace_id', true), '')::uuid;
     $$;
     CREATE OR REPLACE FUNCTION current_user_id() RETURNS uuid LANGUAGE sql STABLE AS $$
       SELECT NULLIF(current_setting('app.current_user_id', true), '')::uuid;
     $$;
     CREATE OR REPLACE FUNCTION current_workspace_role() RETURNS text LANGUAGE sql STABLE AS $$
       SELECT NULLIF(current_setting('app.current_workspace_role', true), '');
     $$;
     ```
   - Policy on every tenant-scoped table (`accounts`, `journal_headers`, `journal_lines`, `category_mappings`, `parties`, `dimensions`, `financial_accounts`, `reconciliations`, `statement_lines`, `statement_line_matches`, `number_sequences`, `accounting_operation_idempotency`, `activity_logs`, `webhook_endpoints`, `webhook_deliveries`):
     ```sql
     USING (workspace_id = current_workspace_id())
     WITH CHECK (workspace_id = current_workspace_id())
     ```
   - **Improvement over `buwiz-books`**: include `workspace_id UUID NOT NULL` directly on `journal_lines`, `statement_lines`, `statement_line_matches`, and `number_sequences` (no `split_part` hack or `EXISTS` join in RLS predicates), plus composite FKs `(workspace_id, parent_id)` where appropriate so cross-tenant foreign-key references are impossible at the DB level.
3. **Transaction-Scoped Context Wrapper (`with_workspace_context`)**:
   - Leverages `laravel-rust` 0.2.0's ambient transaction propagation (`docs/database.md`: every `#[model]` query and `db::query!` inside `db::transaction` automatically joins the active transaction):
     ```rust
     pub async fn with_workspace_context<T, F, Fut>(
         ctx: &WorkspaceContext,
         f: F,
     ) -> laravel::Result<T>
     where
         F: FnOnce() -> Fut,
         Fut: Future<Output = laravel::Result<T>>,
     {
         db::transaction(async |tx| {
             db::query!(
                 tx,
                 "SELECT set_config('app.current_workspace_id', {ws}, true),
                         set_config('app.current_user_id', {uid}, true),
                         set_config('app.current_workspace_role', {role}, true)",
                 ws = ctx.workspace_id.to_string(),
                 uid = ctx.user_id.to_string(),
                 role = ctx.role.as_str(),
             ).select_one().await?;
             f().await
         }).await
     }
     ```
   - Because `is_local = true`, PostgreSQL clears the GUC variables automatically at `COMMIT`/`ROLLBACK` — zero risk of connection-pool tenant bleed. If any handler forgets `with_workspace_context`, `current_workspace_id()` returns `NULL` and PostgreSQL returns **0 rows / denies writes** instead of leaking cross-tenant data.

---

## 3. Core Accounting Engine & Extensible Category System

### 3.1 Exact Money Handling

- **Storage**: `NUMERIC(20, 8)` in PostgreSQL, mapped directly to `laravel::numeric::Decimal` in Rust models and queries. **Zero `f32`/`f64` anywhere in accounting code.**
- **Domain wrapper (`Money`)**: wraps `Decimal` + `currency: CurrencyCode` (ISO 4217), enforces scale validation (2 minor digits for PHP/USD; 0 for JPY), provides integer minor-unit (`i64` centavos/cents) conversion for display/rounding, and exact `NUMERIC(20, 8)` comparison for journal balance checks.
- **Line invariant**: `CHECK ((debit IS NOT NULL AND debit > 0 AND credit IS NULL) OR (credit IS NOT NULL AND credit > 0 AND debit IS NULL))` on `journal_lines` — a line cannot be both debit and credit, zero, or negative.

### 3.2 Chart of Accounts & Extensible Category System

Recalibrates `buwiz-books`'s COA + `category_mappings` so other services (`buwiz-forms` for BIR filing, future `bills`/`invoices`/`payments`/`payroll` modules) plug in cleanly without hardcoded subtype scans or fragile preset coupling.

1. **`accounts` table**:
   - `id UUIDv7 PK`, `workspace_id UUID NOT NULL`, `account_number VARCHAR(16)`, `name VARCHAR(255)`, `description TEXT`, `account_type VARCHAR(32)` (the 8 canonical roots: `asset`, `liability`, `equity`, `revenue`, `cost_of_revenue`, `expense`, `other_income`, `other_expense`), `subtype VARCHAR(64)` (validated against canonical `SUBTYPES_BY_TYPE` enum in Rust), `parent_id UUID NULL`, `normal_balance VARCHAR(6)` (`debit` | `credit`, derived from `account_type`), `system_code VARCHAR(64) NULL` (stable semantic anchor e.g. `ph.input_vat`, `ph.output_vat`, `ph.ewt_payable`, `core.retained_earnings`), `is_active BOOLEAN`, `is_system BOOLEAN`, `UNIQUE(workspace_id, account_number)`, `UNIQUE(workspace_id, system_code) WHERE system_code IS NOT NULL`.
   - Standard 5-digit ranges: `10000` Asset, `20000` Liability, `30000` Equity, `40000` Revenue, `50000` Cost of Revenue, `60000` Operating Expense, `80000` Other Income, `90000` Other Expense.
2. **Idempotent COA Presets**:
   - Shipped as Rust data modules (`general_small_business`, `saas_startup`, `freelancer`, `retail_ecommerce`, `philippines_smb`).
   - `CoaPresetApplier::apply(workspace_id, preset)` matches existing accounts by `system_code` -> `account_number` -> `name`, never deletes, and atomically populates `category_mappings` for all active scopes (failing the transaction if any required key is unresolvable).
3. **Extensible `category_mappings` & `posting_rules` Registry**:
   - **`category_mappings`**: `(id, workspace_id, scope VARCHAR(50), source_key VARCHAR(100), target_account_id UUID FK -> accounts, metadata JSONB, UNIQUE(workspace_id, scope, source_key))`.
   - **Open `scope` namespace** (instead of hardcoded `bank | bill | invoice`):
     - `core` (v1): `retained_earnings`, `opening_balance_equity`, `uncategorized_asset`, `uncategorized_income`, `uncategorized_expense`, `bank_fees`, `fx_gain_loss`.
     - `bank` (v1): `checking`, `savings`, `credit_card`, `money_market`, `investment`, `other`.
     - `tax_ph` (v1, optional pack enabled by `philippines_smb` preset): `input_vat`, `input_vat_unpaid`, `output_vat`, `output_vat_uncollected`, `vat_payable_net`, `ewt_payable`, `cwt_receivable`, `creditable_vat_withheld`, `percentage_tax_payable`, `percentage_tax_expense`.
     - Future scopes (`bills`, `invoices`, `payments`, `payroll`) register cleanly via a Rust `CategoryScopeSpec` trait/registry without altering `category_mappings` DDL.
   - **Single deterministic batch resolver (`CategoryResolver::resolve_batch`)**:
     - Tier 1: explicit `category_mappings` row, guarded by `target.is_active == true && target.account_type == spec.required_account_type`.
     - Tier 2: deterministic SQL `DISTINCT ON` match by `system_code` -> `(account_type, subtype, default_number, account_number ASC NULLS LAST, created_at ASC, id ASC)`.
     - Never falls back to "first account of type"; posting paths call `require_mapped_account(...)` and return an actionable `UnmappedCategoryError`.
4. **Tax & Service Extensibility Hooks (for `buwiz-forms` BIR Filing & Future Services)**:
   - **`tax_codes`** (workspace-scoped, seeded from global reference catalog): `id`, `workspace_id`, `code` (e.g. `VAT12`, `VAT0`, `VATEX`, `WC010`, `WI010`, `PT010`), `jurisdiction` (`PH`), `tax_type` (`vat_output`, `vat_input`, `ewt`, `cwt`, `percentage_tax`), `atc_code VARCHAR(16)` (matches `buwiz-forms` BIR Alphanumeric Tax Codes), `rate_bps INTEGER` (exact basis points, e.g. `1200` = 12%), `tax_account_id UUID FK -> accounts`, `effective_from DATE`, `effective_to DATE NULL`, `is_active BOOLEAN`.
   - **Journal Line Extension Columns**: `journal_lines` carries nullable `tax_code_id UUID FK -> tax_codes`, `tax_base_amount NUMERIC(20, 8)`, and `journal_headers` carries `source VARCHAR(32)` (`manual`, `import`, `reconciliation`, `system`, `external_service`), `source_service VARCHAR(64)` (e.g. `buwiz-forms`, `bills`, `payments`), `source_document_type VARCHAR(50)`, `source_document_id UUID`, `external_ref VARCHAR(128)`.
   - **BIR Export / Integration Contract**: A read-only service (`TaxExportService`) aggregates posted `journal_lines` grouped by `(tax_code.atc_code, tax_code.tax_type, party.tin, period)` so `buwiz-forms` can pull a deterministic summary payload (`Δ control account == Σ tax-tagged lines`) via API or webhook without Books owning BIR PDF/DAT rendering.

### 3.3 Core Double-Entry Ledger & Database Integrity Backstops

1. **Tables**:
   - `journal_headers`: `id UUIDv7 PK`, `workspace_id UUID NOT NULL`, `transaction_number VARCHAR(50)`, `reference_number VARCHAR(100)`, `idempotency_key VARCHAR(255)`, `transaction_date DATE NOT NULL`, `transaction_type` (`pay_in`, `pay_out`, `transfer`, `journal`), `source`, `source_service`, `source_document_type`, `source_document_id`, `memo TEXT`, `party_id UUID NULL`, `total_amount NUMERIC(20, 8)`, `functional_currency CHAR(3)`, `status` (`draft`, `posted`, `voided`), `created_by UUID`, `posted_at`, `voided_at`, `reverses_header_id UUID NULL`, `replaces_header_id UUID NULL`, `amendment_reason TEXT NULL`, `duplicate_of_header_id UUID NULL`, `timestamps`.
   - `journal_lines`: `id UUIDv7 PK`, `workspace_id UUID NOT NULL`, `journal_header_id UUID FK -> journal_headers ON DELETE CASCADE`, `account_id UUID FK -> accounts`, `debit NUMERIC(20, 8)`, `credit NUMERIC(20, 8)`, `line_description TEXT`, `party_id UUID NULL`, `department_id UUID NULL`, `location_id UUID NULL`, `tax_code_id UUID NULL`, `tax_base_amount NUMERIC(20, 8)`, `sort_order INT`, `created_at`.
   - `number_sequences`: `(workspace_id, scope)` PK, `current_value BIGINT NOT NULL` — atomic `INSERT ... ON CONFLICT DO UPDATE SET current_value = current_value + 1 RETURNING current_value`.
   - `accounting_operation_idempotency`: `(workspace_id, idempotency_key)` UNIQUE, `operation_type`, `payload_hash CHAR(64)`, `state` (`pending` | `completed`), `journal_header_id`, `result JSONB`, written in the same transaction as the posting.
   - `activity_logs`: immutable audit trail of every ledger/period/reconciliation/member mutation.
2. **Syntactic Sugar & Inline Edit Propagation** (preserved from `buwiz-books`):
   - `pay_in`: Line 0 = Debit Bank/Asset, Lines 1..N = Credit Revenue/Category.
   - `pay_out`: Line 0 = Credit Bank/Asset, Lines 1..N = Debit Expense/Category.
   - `transfer`: Strictly 2 lines between `asset`/`liability` accounts (Credit From, Debit To).
   - `journal`: Explicit multi-line debits/credits.
   - Inline edits on posted entries: **amounts & `account_id` are strictly blocked** (must amend-by-reversal); analytical tags (`department_id`, `location_id`, `line_description`) cascade across sibling lines for `pay_in`/`pay_out`/`transfer` and stay line-isolated for `journal`.
3. **PostgreSQL Constraint & Immutability Triggers (Day-1 Migrations)**:
   - **`assert_journal_balanced`** (`DEFERRABLE INITIALLY DEFERRED` on `journal_lines` & `journal_headers`, mirroring `0041` + `0052`): on `COMMIT`, every `posted` header must have `COUNT(lines) >= 2` and `SUM(COALESCE(debit, 0)) = SUM(COALESCE(credit, 0))` at exact `NUMERIC(20, 8)` scale.
   - **`forbid_posted_journal_mutation`** & **`forbid_posted_journal_line_mutation`** (mirroring `0042` + `0051`): `BEFORE UPDATE`/`DELETE` triggers block any change to financial substance (`transaction_date`, `total_amount`, `functional_currency`, `transaction_type`, `party_id`, `account_id`, `debit`, `credit`), **even during a `posted -> voided` transition** (closing the `0051` void-rewrite hole). Only analytical tags (`department_id`, `location_id`, `line_description`) and header metadata (`memo`, `reference_number`, `status -> voided`, `voided_at`, `duplicate_of_header_id`) may change.
   - **Amend-by-Reversal Lineage**: `CHECK (reverses_header_id IS DISTINCT FROM id AND replaces_header_id IS DISTINCT FROM id)` + `UNIQUE INDEX ON journal_headers(reverses_header_id) WHERE reverses_header_id IS NOT NULL AND status <> 'voided'` (at most one active reversal per original).
   - **Period Lock Enforcement**: `PeriodCloseService` checks `transaction_date <= workspace.closed_through` in every posting, voiding, amendment, and reconciliation finalize transaction (selecting `workspaces FOR SHARE` so a concurrent period close cannot race a posting); amendments to closed-period entries require an `amendment_date` in an open period.
4. **Bank Reconciliation & Clearing Exclusivity**:
   - Tables: `financial_accounts`, `reconciliations`, `statement_lines` (1:1 `matched_journal_line_id`), `statement_line_matches` (1:N split clearing with `allocated_amount`).
   - **Commit-state clearing exclusivity triggers** (mirroring `0048` + `0053`): `DEFERRABLE INITIALLY DEFERRED` triggers on `statement_lines` and `statement_line_matches` that **re-read current row state at COMMIT** and reject any `journal_line_id` claimed by both 1:1 and split tables.
   - Finalization snapshots `cleared_balance` and `uncleared_total`, verifies `cleared_balance == statement_ending_balance`, and blocks amending/voiding any journal cleared by a finalized reconciliation until that reconciliation is reopened.

---

## 4. Real-Time Updates & Webhooks (`laravel-rust` 0.2.0)

### 4.1 Real-Time Updates (Broadcasting + Reverb + SSE)

- **Feature Flags**: enable `database-postgres`, `inertia`, `reverb` (and `redis` in production) on `laravel-rust = "0.2.0"`.
- **Transaction-Safe Domain Events**: Core accounting actions dispatch `#[derive(Event)]` structs inside `with_workspace_context` (`db::transaction`). Per `laravel-rust` 0.2.0 semantics, listeners and `#[event(broadcast(..))]` delivery jobs **automatically wait for `COMMIT`** and are discarded on rollback.
- **Broadcast Events** (carrying a monotonic `revision` / timestamp so clients ignore out-of-order delivery):
  - `JournalPosted`, `JournalVoided`, `JournalAmended`
  - `ReconciliationUpdated`, `ReconciliationFinalized`
  - `PeriodClosed`, `PeriodReopened`
  - `AccountUpdated`, `CategoryMappingUpdated`
  - `MemberJoined`, `MemberRoleUpdated`
- **Channel Authorization (`broadcast::Channels`)**:
  - Private workspace channel: `private-workspaces.{workspace_id}` — authorizes only if the authenticated user has a row in `workspace_members` for `workspace_id`.
  - User-scoped channel: `private-users.{user_id}` — for workspace invitation & role-change notifications.
  - Frontend subscribes via Laravel Echo or Inertia's **live props** (`broadcast_props`), refreshing ledger/reconciliation views automatically when a teammate posts or reconciles.
- **Streaming Exports (`laravel::http::Download::try_stream` / `Streamed`)**: Large General Ledger and Trial Balance CSV exports stream directly from SQLx cursors without buffering the entire dataset in memory.

### 4.2 Outbound Webhooks (Queued + Signed)

Enables `buwiz-forms` and future companion services (`bills`, `payments`) to subscribe to workspace accounting events:

- **Tables**:
  - `webhook_endpoints`: `id`, `workspace_id`, `url`, `description`, `secret_encrypted` (via `laravel::crypt`), `subscribed_events TEXT[]`, `is_active BOOLEAN`, `created_by`, `timestamps`.
  - `webhook_deliveries`: `id`, `workspace_id`, `webhook_endpoint_id`, `event_id UUID`, `event_type VARCHAR(64)`, `payload JSONB`, `attempt_count INT`, `status` (`pending`, `delivered`, `failed`), `last_http_status INT NULL`, `last_error TEXT NULL`, `delivered_at TIMESTAMPTZ NULL`, `timestamps`.
- **Delivery Pipeline**:
  1. A `#[listener]` on core domain events queries active matching `webhook_endpoints` and inserts `webhook_deliveries` rows + dispatches `DeliverWebhookJob` (`#[derive(Queueable)]`, `#[job(queue = "webhooks", tries = 5, backoff = [10.seconds(), 60.seconds(), 300.seconds(), 1800.seconds()], timeout = 30.seconds())]`).
  2. Worker signs payload with **HMAC-SHA256** (`X-Books-Event-Id`, `X-Books-Event`, `X-Books-Timestamp`, `X-Books-Signature: t=<unix>,v1=<hex>`), sends via `laravel::http` client with SSRF guard (blocks private/link-local IPs in production), and records status/response in `webhook_deliveries`.
  3. Non-retryable `4xx` (except `408`/`409`/`429`) fail fast; `5xx`/timeouts retry with backoff; failed deliveries are inspectable and replayable by workspace `owner`/`admin`.

### 4.3 Inbound Webhooks (Verified Gateway)

- Mounted under `route.prefix("/webhooks").without_middleware::<PreventRequestForgery>()` so external services (`buwiz-forms`, future payment/bank providers) bypass CSRF.
- **Verification**: constant-time HMAC signature check + 5-minute timestamp replay window + `inbound_webhook_events` unique `(provider, external_event_id)` deduplication table (written via `admin` connection before resolving workspace).
- **Processing**: immediately enqueues a `ProcessInboundWebhookJob` (fast `202 Accepted` response), which executes domain logic inside `with_workspace_context` with full RLS and idempotency guarantees.

---

## 5. Ordered Build Sequence

1. **Bootstrap & Config**
   - `laravel new --rust books` (enable `database-postgres`, `inertia`, `reverb` in `Cargo.toml`).
   - Configure dual PostgreSQL connections (`default` -> `app_runtime`, `admin` -> migration/bypass role) in `src/config/database.rs` and `src/testing.rs`.
   - Set up `build.rs` with `cargo::rerun-if-changed=database/migrations`.
2. **Migrations (`database/migrations/`, forward-only)**
   1. Framework tables: `laravel::cache::tables!()`, `laravel::queue::tables!()`, `laravel::session::table!()`.
   2. Auth & tenancy: `users`, `workspaces`, `workspace_members`, `workspace_invitations`, `workspace_secrets`.
   3. RLS role, helper functions (`current_workspace_id`, `current_user_id`, `current_workspace_role`), and `app_runtime` grants.
   4. COA & categories: `accounts`, `category_mappings`, `tax_codes`.
   5. Bookkeeping primitives: `parties`, `dimensions`, `financial_accounts`, `number_sequences`, `accounting_operation_idempotency`, `activity_logs`.
   6. Core ledger: `journal_headers`, `journal_lines` + all DB integrity triggers (`assert_journal_balanced`, `forbid_posted_journal_mutation`, `forbid_posted_journal_line_mutation`, reversal uniqueness).
   7. Bank reconciliation: `reconciliations`, `statement_lines`, `statement_line_matches` + commit-state clearing-exclusivity triggers.
   8. Webhooks: `webhook_endpoints`, `webhook_deliveries`, `inbound_webhook_events`.
   9. Final migration: `ENABLE` + `FORCE ROW LEVEL SECURITY` and strict policies (no `IS NULL` bypass) on all tenant tables.
3. **Seeders (`database/seeders/`, `#[db::seeder]`)**
   - `coa_presets` & `tax_codes` reference data (idempotent `ON CONFLICT DO NOTHING`).
   - `demo_workspace` seeder: 2 users, 2 workspaces (1 General SMB, 1 Philippines SMB with BIR control accounts), sample parties/dimensions, balanced posted journals, and a sample reconciliation period for local dev & E2E verification.
4. **Models & Policies (`src/models/`, `src/policies/`)**
   - `#[model]` structs with `Uuid` (v7), `Decimal`, `#[derive(laravel::Enum)]`, relations (`belongs_to`, `has_many`), and `#[auth::policy]` structs enforcing the 5-role RBAC matrix.
5. **Core Accounting Domain Services (`src/domain/`)**
   - `WorkspaceContext` + `with_workspace_context` middleware/helper.
   - `Money` utilities (`Decimal` validation, minor-unit conversion, zero-float guard).
   - `CoaPresetApplier` + `CategoryResolver` (registry + batch resolver).
   - `JournalService` (draft, validate, sugar expansion, atomic sequence allocation, idempotent post, void, inline analytical edit propagation).
   - `AmendmentService` (atomic reversal + replacement with period-lock & finalized-reconciliation checks).
   - `PeriodCloseService` (close/reopen with `FOR SHARE` concurrency guard).
   - `ReconciliationService` (create period, import/add statement lines, 1:1 & split matching, finalize/reopen).
   - `ReportService` (Trial Balance, General Ledger, Income Statement, Balance Sheet, `TaxExportService` for `buwiz-forms`).
   - `WebhookService` (outbound signing/queuing + inbound verification).
6. **HTTP / Inertia Controllers, Routes, Broadcast Channels & Jobs (`src/http/`, `src/events/`, `src/jobs/`)**
   - Auth & workspace switching/invitation controllers.
   - COA, category mappings, tax codes, parties, dimensions, financial accounts CRUD.
   - Journal/ledger, amendment, period-close, reconciliation, reports/CSV export, webhook management controllers.
   - `broadcast::Channels` authorization + `DeliverWebhookJob` + `ProcessInboundWebhookJob`.
7. **Correctness Test Suite (`tests/`, `#[laravel::test]` + `refresh_database`)**
   - **Accounting invariants**: unbalanced post rejected by service AND by DB trigger; 0-line post rejected; posted mutation/void-rewrite rejected by DB trigger; amend-by-reversal nets to 0 in Trial Balance/P&L/Balance Sheet; double-reversal rejected; idempotency key replay returns identical result; `Decimal` 8dp precision preserved.
   - **Period locks & reconciliation**: posting/amending into closed period rejected; 1:1 + split double-clearing rejected at COMMIT; swap-in-same-tx succeeds (`0053` commit-state test); finalized reconciliation blocks underlying journal amendment until reopened.
   - **Multi-tenant RLS & RBAC**: running as `app_runtime` without `with_workspace_context` returns 0 rows and rejects inserts; Workspace A cannot read/write/FK-link Workspace B; all 5 roles verified against every policy action; last-owner protection verified.
   - **Real-time & webhooks**: `event::fake()`, `broadcast::fake()`, `queue::fake()` assert events/broadcasts/webhook jobs fire only after DB commit and never on rollback; HMAC signature & replay-window unit/integration tests.

---

## 6. Open Questions / Decisions Needed

1. **Repo & Git Setup**: Should Agent 1 initialize a fresh local repo at `/home/ubuntu/repos/books` (or will a GitHub remote already be provisioned)?
2. **Default Currency & Locale**: Should new workspaces default to `PHP` (Philippines / BIR-ready) or `USD` with currency selectable at workspace creation?
3. **Auth Scope for v1**: Email + password session auth with email verification/password reset via `laravel::auth`, or also OAuth/passkeys (`laravel-keyring` / social login) in v1?
4. **Queue & Broadcast Runtime in Production**: Confirm whether v1 targets `database` queue driver + local/managed Reverb (simplest single-Postgres deployment) or requires `redis` from day 1.
5. **BIR Tax Contract (`buwiz-forms`)**: Do you want a dedicated versioned JSON API endpoint (e.g., `GET /api/v1/workspaces/{workspace}/tax-summary?from=...&to=...` using API tokens via `RequestGuard`) in v1 so `buwiz-forms` can pull directly, or outbound webhooks + CSV/JSON export only?
