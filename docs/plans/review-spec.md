# Books (`laravel-rust`) — v1 Accounting Correctness, Tenancy & Review Gate Specification

**Owner:** Agent 3 (Reviewer & Accounting QA Lead)  
**Target Stack:** `laravel-rust` 0.2.0 + PostgreSQL + Inertia/React  
**Reference Audits:** `hexuria/buwiz-books` (`CLAUDE.md`, `CODE_REVIEW_findings.md`, `TECH_DEBT_AUDIT.md`, `TESTING.md`, `drizzle/0041–0053`, `drizzle/rls_policies.sql`, `drizzle/rls_hardening.sql`, `tests/integration/`) and `fullstackcrabs/buwiz-forms` (`crates/bir-core/src/integration/models.rs`)

---

## 1. v1 Scope Boundary

- **In scope (core bookkeeping & accounting):**
  - Multi-workspace tenancy (1 login → N workspaces), invitations, and Owner / Admin / Member RBAC.
  - Chart of Accounts (COA), recalibrated **Categories & Category Mappings**, presets (including Philippines SMB / BIR-ready), and tax-ready category metadata for `buwiz-forms`.
  - Core double-entry journal & ledger engine (`pay_in`, `pay_out`, `transfer`, `journal`), posting lifecycle, reversal-based amendments, period close/lock, CSV import.
  - Bank/financial account reconciliation (cleared/uncleared model, 1:1 & split matching, finalize/reopen).
  - Core financial statements: Trial Balance, General Ledger / Account Activity, Profit & Loss, Balance Sheet, Cash Flow.
  - Outbound webhooks (HMAC-signed, tenant-scoped) and real-time workspace updates.
- **Deferred from v1 (must NOT leak half-baked schema/routes into v1):** Invoicing, Bills/AP workflows, Payroll, AI/OCR Inbox & Review Agents. The category/mapping & journal source abstractions must be extensible so those modules plug in cleanly in v2+.

---

## 2. Non-Negotiable Accounting Invariants

Every invariant below must be enforced at **both** the Rust domain layer **and** the PostgreSQL schema/trigger layer (defense in depth). Application-only checks are rejected in review.

### A1. Double-Entry Balance to the Exact Minor Unit — No Lineless Posts
- **Rule:** For every `posted` journal header:
  1. `COUNT(journal_lines) >= 2` (or at minimum `>= 1` non-zero balanced pair; never 0 lines).
  2. `SUM(debit) = SUM(credit)` **exactly** at stored precision — zero epsilon tolerance (`|d - c| < 0.01` is forbidden).
  3. Every journal line must satisfy: `debit >= 0`, `credit >= 0`, and **mutually exclusive non-zero sides** (`NOT (debit > 0 AND credit > 0)` and `NOT (debit = 0 AND credit = 0)`). Negative line amounts are rejected at validation and DB `CHECK` constraint so offsetting negatives cannot understate trial-balance columns.
- **DB Enforcement:**
  - `CHECK` constraints on `journal_lines`: `debit >= 0`, `credit >= 0`, `(debit > 0) <> (credit > 0)`.
  - `DEFERRABLE INITIALLY DEFERRED` constraint triggers on `journal_lines` (`AFTER INSERT OR UPDATE OR DELETE`) and `journal_headers` (`AFTER INSERT OR UPDATE OF status`) verifying `line_count >= 2` and `SUM(debit) = SUM(credit)` at `COMMIT` whenever `status = 'posted'`.
  - Every posting path must insert header + lines inside a single SQL transaction and stamp `posted_at = NOW()`.

### A2. Zero Float Math on Money Paths
- **Rule:** `f32` and `f64` are **strictly forbidden** anywhere in accounting, reporting, reconciliation, import, or tax calculations.
- **Representation:**
  - Store amounts in PostgreSQL as `BIGINT` minor units (centavos/cents) or exact `NUMERIC(20, 4)` / `NUMERIC(20, 8)` (see Open Question #1). In Rust, use `i64` minor units or `rust_decimal::Decimal` (never `f64`), serialized over JSON/Inertia as exact decimal strings (e.g., `"1234.56"`) or `{ minor_units: i64, currency: "PHP" }`.
  - FX conversion of a balanced multi-line entry must use **deterministic residual allocation** so per-line rounding never drifts `SUM(debit)` and `SUM(credit)` apart. The residual absorbs into the largest line on the shorter side; exact amount ties are ordered ascending by account number, account UUID, foreign debit, foreign credit, party UUID, tax-code UUID, dimension UUID, and description, never input position (`None` sorts before `Some` for optional values). Migration callers that attach out-of-band line identity after posting (currently location dimensions) must canonicalize source-line order from immutable evidence before invoking the journal engine.
  - CSV/user money parsing must reject `NaN`, exponential notation (`1e5`), and garbage strings loudly (never coerce to `0`).
- **Static Ratchet:** CI check / clippy lint or unit test scanning accounting crates for `f32`/`f64`/`as f64` usage on monetary types.

### A3. Immutable Posted Journals & Reversal-Only Amendments
- **Rule:** Once `journal_headers.status = 'posted'`:
  - **Frozen header fields:** `transaction_date`, `total_amount`, `functional_currency`, `transaction_currency`, `transaction_type`, `party_id`, `workspace_id`.
  - **Frozen line fields:** `account_id`, `category_id`, `debit`, `credit`, `journal_header_id`. Deleting lines of a posted journal is forbidden.
  - **Permitted non-financial edits:** `memo`, `reference_number`, analytical tags (`department_id`, `location_id`, `line_description`).
  - **Voiding cannot smuggle a rewrite:** A `posted -> voided` transition may ONLY update `status`, `voided_at`, `voided_by`, and `memo` — all frozen financial fields remain guarded by the trigger (fixes `buwiz-books` migration `0051`).
  - **No double-reversal:** Never both void an original journal AND post a reversing journal. Pick one per workflow:
    - *Void* (draft or unfiled error): mark `status = 'voided'`, `voided_at = NOW()`.
    - *Amend-by-reversal* (posted entry): keep original `posted`, post a reversing journal (`reverses_header_id = original.id`) + optional replacement journal (`replaces_header_id = original.id`) atomically.
  - **DB Enforcement:**
    - `BEFORE UPDATE` trigger on `journal_headers` and `BEFORE UPDATE OR DELETE` trigger on `journal_lines` rejecting mutations to frozen fields when `OLD.status = 'posted'`.
    - `CHECK (reverses_header_id IS DISTINCT FROM id AND replaces_header_id IS DISTINCT FROM id)`.
    - Partial unique index on `(reverses_header_id) WHERE reverses_header_id IS NOT NULL AND status <> 'voided'` (at most one active reversal per original; a voided reversal does not permanently lock the original).
    - Refuse amending a journal cleared in a **finalized** reconciliation (must reopen reconciliation first).

### A4. Centralized Period-Lock Enforcement
- **Rule:** Each workspace has a `closed_through: Option<NaiveDate>` (and/or `accounting_periods` table with `status = 'closed'`).
- **Scope:** Every ledger-mutating path — single create/post/update/void/reverse, batch update/delete, CSV import, and reconciliation adjustments — must pass through **one** centralized `assert_date_open(workspace, date)` guard.
- **Both dates checked on edits/moves:** Moving a draft's `transaction_date` checks **both** `old_date` AND `new_date` so entries cannot be moved *out of* or *into* a closed period.
- **Timezone honesty:** "Today" for default posting/reversal/overdue dates uses the workspace's configured IANA timezone, not UTC, preventing month-end period drift.
- **Reopen permission:** Moving `closed_through` backward requires `owner` (or explicit `period:reopen` admin permission) and writes an immutable audit log entry.

### A5. Reconciliation Clearing Exclusivity & Cleared-Balance Truth
- **Rule:**
  1. A `journal_line` may be cleared by **at most one** statement match across the entire workspace (never double-cleared across reconciliations, and never cleared by both a 1:1 link and a split match simultaneously).
  2. **Preferred v1 schema simplification:** Use a **single** normalized `reconciliation_matches` join table (supporting both 1:1 and 1:N splits) with `UNIQUE (journal_line_id)` instead of dual 1:1 + split tables. If dual tables are kept, enforce exclusivity via `DEFERRABLE INITIALLY DEFERRED` triggers that **re-read commit-time row state** (per `buwiz-books` `0053`, not stale `NEW` tuples).
  3. **Cleared vs. Uncleared math:** Finalize calculates `beginning_balance + SUM(cleared_ledger_lines) == statement_ending_balance` (exact minor units). Uncleared/unmatched/ignored lines do **not** enter cleared balance.
  4. **Sign integrity in splits:** Mixed-sign split allocations (e.g., `+500` and `-200` "summing" to `+300`) are rejected — offsetting entries are not a split of one statement line.
  5. **Bank link immutability while finalized:** A financial account's linked ledger account must be an active, workspace-owned `asset` (`bank_accounts`) or `liability` (`credit_cards`) account, and cannot be repointed/cleared while finalized reconciliations reference it.
  6. **Ignoring a statement line** must release any existing clearing claim in the same transaction.

### A6. Strict COA, Category & Mapping System (Zero Silent Fallbacks)
- **Rule:** The Chart of Accounts, Categories, and Category Mappings are **one coherent system**:
  1. **Canonical types & subtypes:** Single source of truth in Rust enums + DB `CHECK` constraints for the 8 root account types (`asset`, `liability`, `equity`, `revenue`, `cost_of_revenue`, `expense`, `other_income`, `other_expense`) and their legal subtypes.
     - **Normal balances:** Debit-normal = `{asset, cost_of_revenue, expense, other_expense}`. Credit-normal = `{liability, equity, revenue, other_income}`. (`cost_of_revenue` must NEVER be omitted from debit-normal!)
  2. **Hierarchy integrity:** Parent account must belong to the **same workspace**, share the **same root `account_type`**, and cannot create a cycle (depth cap enforced).
  3. **Write-time AND read-time mapping guards:**
     - Assigning `(mapping_scope, source_key) -> account_id` validates that the key exists in the registry, the target account is workspace-owned, `is_active = true`, and `account.account_type == expected_ledger_type`.
     - Deactivating or deleting an account that is a live target of any category mapping is **blocked** with an actionable error naming the mapping keys to repoint first.
  4. **Zero silent fallbacks:** Posting paths call `require_mapped_account(tx, workspace_id, scope, key)` which fails loudly with `UnmappedAccountError` if unconfigured or stale. Never fall back to `accounts[0]` or a blind subtype scan that could post an expense to A/R.
  5. **Extensible Category Layer:** Categories carry structured classification metadata (mapping scope, default account, cash-flow section, tax metadata) so v2 modules (bills, invoicing, payments, tax) plug into the same registry without breaking preset completeness.

### A7. Tax-Ready Category Metadata for `buwiz-forms` (Philippine BIR)
- **Alignment with `buwiz-forms` (`crates/bir-core/src/integration/models.rs`):**
  - `UniversalTaxPayload` expects: `tin`, `target_form` (e.g., `2551Q`, `1701Q`, `2550Q`, `1601-EQ`), `period_start`, `period_end`, `is_amended`, `income_sources: Vec<IncomeSource>` (`category: IncomeCategory`, `gross_amount`, `is_vat_exempt`, `atc_code_override`, `tax_rate_override`), `creditable_withholdings`, `previous_tax_paid`, `metadata`.
- **v1 Requirements in `books`:**
  1. **Category/Account Tax Metadata:** Categories (and accounts) support optional, structured tax metadata:
     - `bir_income_category` matching `buwiz-forms::IncomeCategory` (`Compensation`, `ProfessionalServices`, `BusinessNonVat`, `BusinessVat`, `PassiveIncome`, `CapitalGains`, `Other(String)`).
     - `vat_classification` (`vatable`, `vat_exempt`, `zero_rated`, `non_vat`, `out_of_scope`).
     - `default_atc_code` (nullable string, e.g., `PT010`, `WC100`, `WI010`).
     - `is_withholding_creditable` / `tax_control_role` (e.g., `cwt_receivable`, `ewt_payable`, `input_vat`, `output_vat`, `percentage_tax_payable`).
  2. **Philippines SMB COA Preset & Reserved Number Bands:** Preserve the frozen PH BIR control-account number bands from `buwiz-books/src/lib/tax/ph-chart.ts` (`12600–12699`, `12700–12899`, `13800–13899`, `21600–21999`, `25110–25199`, `61900–61999`, `68400–68499`, `94100–94199`) and resolve PH control accounts by stable **key**, never hardcoded numbers in business logic.
  3. **Reconciliation invariant for tax readiness:** `Δ tax control account == Σ posted lines tagged with that tax category` over any period — guaranteed by A1–A3.

### A8. Financial Statement & Ledger Consistency
- **Single source of truth:** Account balances, Trial Balance, P&L, Balance Sheet, and Cash Flow must all aggregate `status = 'posted'` journals only (unless a list view explicitly shows status badges).
- **Point-in-time Balance Sheet:** A journal voided *after* the Balance Sheet `as_of` date still counted on `as_of` (consistent with point-in-time subledger tie-out); period reports (P&L, Trial Balance, Cash Flow) exclude voided journals. Document this explicitly.
- **Self-checking reports:**
  - Trial Balance `is_balanced` is exact minor-unit equality (`total_debits == total_credits`).
  - Balance Sheet computes Retained Earnings + current-period Net Income properly and asserts `Assets == Liabilities + Equity` (failing loudly or surfacing an explicit out-of-balance banner if violated).
  - Cash Flow maps **every** canonical subtype to an Operating/Investing/Financing/Cash section (unit-tested for 100% subtype coverage) and derives Beginning Cash from prior-day bank balances (never hardcoded `0`).
  - Net Other Income nets `other_income - other_expense` in minor units.

---

## 3. Multi-Workspace Tenancy & Security Invariants

### T1. 1 Login → N Workspaces & Membership Integrity
- A single `users` record authenticates once and belongs to `0..N` workspaces via `workspace_members (workspace_id, user_id, role, created_at, updated_at)` with `UNIQUE (workspace_id, user_id)` and an index on `(user_id, workspace_id)`.
- Every workspace must always have **at least one `owner`** (enforced transactionally when demoting or removing members).
- Active workspace selection is explicit (URL/route parameter `/w/:workspace_slug/...` or verified header/session binding) — **never** mutate `active_workspace_id` on a `GET` read path (prevents multi-tab race conditions).

### T2. Role-Based Access Control (Owner / Admin / Member) & Immediate Revocation
- **Roles:**
  - `owner`: Full workspace control, billing/workspace deletion, ownership transfer, period reopen, member/role management, webhooks, all accounting operations.
  - `admin`: Member invites/removal (cannot demote/remove `owner`), COA/category/mapping config, period close, webhook management, all accounting operations.
  - `member` (bookkeeper/accountant): Create/edit drafts, post/reverse journals (configurable or allowed per policy), reconcile, view reports; **cannot** manage workspace settings, secrets, webhooks, or members.
- **No stale cookie/JWT role claims:** Every request resolves `(user_id, workspace_id) -> live role` from `workspace_members` in Postgres. Session cookies carry identity only, never trusted role/membership claims.
- **Instant revocation:** Removing a member or demoting their role immediately invalidates access on the very next HTTP request and terminates/re-authorizes any active real-time WebSocket/SSE subscriptions for that workspace.

### T3. Invitation Security
- Invite tokens are generated with >= 256 bits of CSPRNG entropy; store only the **SHA-256 hash** in `workspace_invitations` (never plaintext token at rest).
- Invitations are **single-use**, **time-limited** (e.g., 7 days), bound to `(workspace_id, invited_email, role)`, and revocable by Owner/Admin.
- Acceptance runs inside a transaction with row lock (`FOR UPDATE`), verifies email match (case-insensitive normalized), checks expiration & unused status, inserts `workspace_members`, and marks `accepted_at`.
- Inviting an existing member or creating duplicate pending invites for `(workspace_id, lower(email))` is prevented via partial unique index.

### T4. Real PostgreSQL RLS — Non-Owner Role, `FORCE RLS`, Zero `IS NULL` Bypass
- **Two DB roles from Day 1:**
  1. `books_migrator` (table owner, `BYPASSRLS`): used **only** by migration runner and explicitly audited admin/bootstrap jobs.
  2. `books_app` (non-owner, `NOBYPASSRLS`, DML-only `SELECT, INSERT, UPDATE, DELETE` on tables, `USAGE/SELECT` on sequences, `REVOKE CREATE ON SCHEMA public`): used by the `laravel-rust` web & worker runtime.
- **Strict fail-closed policies:**
  - Every tenant-scoped table has `workspace_id UUID NOT NULL` (or derives it via FK join like `journal_lines -> journal_headers`), `ENABLE ROW LEVEL SECURITY`, and `FORCE ROW LEVEL SECURITY`.
  - Policies use strict equality:
    ```sql
    USING (workspace_id = NULLIF(current_setting('app.current_workspace_id', true), '')::uuid)
    WITH CHECK (workspace_id = NULLIF(current_setting('app.current_workspace_id', true), '')::uuid)
    ```
  - **NO `IS NULL` escape clause.** Any query that forgets to enter `with_workspace_tx(workspace_id, user_id, ...)` returns 0 rows on read and fails on write — never leaks across workspaces.
  - Child tables (`journal_lines`, `reconciliation_matches`, etc.) also carry `workspace_id NOT NULL` with composite FK `(workspace_id, parent_id)` or verified parent-org join so batch deletes by raw UUID cannot touch another workspace's rows (closes `CODE_REVIEW_findings.md` #2).
  - Per-user tables (`sessions`, `user_preferences`, `workspace_members` self-list) use `user_id = current_user_id()` policies.
  - **Every** table in `public` must be classified in a schema-audit test as either `workspace_rls`, `user_rls`, or `explicit_global_catalog` — no unpoliced tables (fixes `buwiz-books` commit `82aa426`).

### T5. Secrets Hygiene
- Workspace secrets (webhook signing secrets, future integration credentials) live in a dedicated server-only table with RLS, encrypted at rest (AEAD / envelope encryption), and are **never** serialized into Inertia shared props, workspace metadata blobs, or API responses (return `secret_set: bool` + last-4 preview only, visible to Owner/Admin only).

### T6. Outbound Webhooks Security & Reliability
- **Tenant scoping:** Webhook endpoints and delivery logs belong to `workspace_id` (RLS-enforced). Events only fire for the originating workspace.
- **Signing & replay protection:** Every delivery is signed with `HMAC-SHA256(secret, "{timestamp}.{raw_body}")` sent via headers (`X-Books-Signature: t=<unix>,v1=<hex>`, `X-Books-Event`, `X-Books-Delivery-Id`).
- **SSRF protection:** Endpoint URLs must be `https://` (except explicit local dev), resolved DNS must block private/loopback/link-local/metadata IP ranges (`127.0.0.0/8`, `10.0.0.0/8`, `169.254.169.254`, `::1`, etc.) at connection time.
- **Transactional outbox:** Webhook events are written to `webhook_outbox` inside the **same DB transaction** as the accounting mutation (e.g., `journal.posted`, `journal.reversed`, `reconciliation.finalized`, `period.closed`) and dispatched asynchronously with exponential backoff, bounded retries, and delivery log visibility. Rolled-back transactions never emit webhooks.

### T7. Real-Time Updates Security
- Channels are strictly workspace-scoped (e.g., `private-workspace.{workspace_id}`).
- Channel subscription authentication verifies active session + live `workspace_members` row in Postgres.
- Broadcast payloads are emitted **after transaction commit** (outbox/LISTEN-NOTIFY or post-commit hook) so clients never receive uncommitted/rolled-back events.
- Member removal/revocation terminates or denies subsequent events for that user on that workspace channel.
- Payloads omit sensitive secrets and carry minimal invalidation/entity data (or typed event deltas) so Inertia/React updates cleanly without leaking cross-workspace data.

---

## 4. Historical Pitfalls from `buwiz-books` to Avoid From Day One

| # | Historical Defect in `buwiz-books` | Source | Mandatory Prevention in `books` (`laravel-rust`) |
|---|---|---|---|
| 1 | Draft→posted lifecycle severed; manual/imported txns stayed `draft` forever while reports only read `posted` | `TECH_DEBT_AUDIT.md` #1 | Explicit Post action in UI + clear draft/posted workflow from v1; ledger & reports share status semantics |
| 2 | RLS decorative (connected as table owner + `IS NULL` bypass); 5 identity/secret tables had no RLS | `TECH_DEBT_AUDIT.md` #13, commit `82aa426` | Separate `books_app` non-owner role + `FORCE RLS` + no `IS NULL` + schema RLS coverage test |
| 3 | Cross-org IDOR in batch delete (`journal_lines` deleted by raw `ids` without org filter) | `CODE_REVIEW_findings.md` #2 | `workspace_id` on child tables + `FORCE RLS` + derive validated IDs from workspace-scoped select |
| 4 | Voiding a posted journal smuggled edits to `total_amount`/`transaction_date`; lineless posted headers passed `0 = 0` | Commits `8fc4d2f`, `0051`, `0052` | Freeze-check applies on ALL updates including `voided`; balance trigger requires `line_count >= 2` |
| 5 | Double-reversal on void (marking original `voided` AND posting reversal) | `TECH_DEBT_AUDIT.md` #4 | Strict state machine: either void OR reverse+replace, never both |
| 6 | Float arithmetic & epsilon balance checks (`diff < 0.01`, `parseFloat`, `NaN` CSV imports) | Commit `7dff2dd`, `6250e9a` | Zero `f32`/`f64` on money; exact minor-unit/`Decimal` math; strict parser |
| 7 | Period lock bypassed by batch ops, imports, backfill, and move-into-closed-period edits | `TECH_DEBT_AUDIT.md` #10, `CODE_REVIEW_findings.md` #6 | Single `assert_date_open` guard on every mutating path checking both old and new dates |
| 8 | Reconciliation double-clearing across 1:1 and split tables; finalize ignoring match status; mixed-sign splits | Commits `b7fa229`, `8629abf`, `0048`/`0053` | Single `reconciliation_matches` table with `UNIQUE (journal_line_id)` (or commit-time triggers); cleared-only finalize; same-sign split validation |
| 9 | Write-only `category_mappings` + silent fallback posting to A/R; deactivating mapped accounts; cross-org parent cycle | Commit `732304f`, `CLAUDE.md` | Write-time + read-time mapping guards, block deactivate/delete of mapped accounts, zero silent fallback |
| 10 | `cost_of_revenue` omitted from debit-normal list (flipped sign); subtype string typos dropping accounts from Cash Flow | `TECH_DEBT_AUDIT.md` #6, #12 | Single Rust enum for account types/subtypes + 100% subtype-to-cashflow exhaustiveness test |
| 11 | Stale 24h cookie role cache kept removed/demoted members authorized | Commit `8331a74` | Live DB `workspace_members` lookup on every request; instant session/WS revocation |
| 12 | Check-then-act idempotency race & lost update on concurrent writes | `CODE_REVIEW_findings.md` #3, #4 | DB unique constraints (`(workspace_id, transaction_number)`, idempotency keys) + `SELECT ... FOR UPDATE` |
| 13 | Plaintext secrets leaked in `organization.metadata` / GET settings | `CODE_REVIEW_findings.md` #5, `TECH_DEBT_AUDIT.md` #11 | Encrypted server-only secrets table; never serialize raw secrets to Inertia/API |
| 14 | Silent `describe.skip` in CI when DB env unset; unguarded schema push | `TECH_DEBT_AUDIT.md` #5, #15 | CI runs real Postgres with `books_app` role; missing DB env fails loudly; versioned migrations only |

---

## 5. Concrete Test Vectors & Review Gates

Agent 1 (Backend Rust) and Agent 2 (Frontend Inertia/React) plans and PRs will be reviewed and gated against the following concrete test vectors.

### Gate 1 — Backend Unit Tests (Agent 1)
1. **Money & FX Precision:**
   - Exact addition/subtraction/multiplication without float drift (e.g., `0.10 + 0.20 == 0.30`; `100.00` split 3 ways = `33.34 + 33.33 + 33.33`).
   - FX conversion of 3 × `1.00` debits vs 1 × `3.00` credit at rate `1/3` balances exactly via largest-remainder allocation; unbalanced input stays unbalanced and is rejected.
   - Parser rejects `""`, `"NaN"`, `"1e5"`, `"-10.00"` (on unsigned fields), `"abc"`.
2. **Journal Validation:**
   - Rejects `< 2` lines, negative debit/credit, both debit and credit non-zero on one line, `0/0` line, 1-cent imbalance (`100.00` vs `99.99`).
   - Syntactic sugar transforms (`pay_in`, `pay_out`, `transfer`, `journal`) produce exact expected debit/credit sides; `transfer` rejects non-asset/liability accounts.
3. **Normal Balance & Report Math:**
   - All 8 root types normalize correctly (specifically verifying `cost_of_revenue` is debit-normal).
   - 100% of canonical subtypes map to a Cash Flow section (exhaustive `match` in Rust).
   - Trial Balance `is_balanced` is `false` on a 1-cent discrepancy.
   - Balance Sheet asserts `Assets == Liabilities + Equity` including current-period Net Income + Retained Earnings.
   - Net Other Income computes `other_income - other_expense`.
4. **COA, Category & Tax Metadata:**
   - PH reserved bands test: no non-PH preset uses a reserved PH control account number.
   - Every preset passes completeness: all required mapping keys resolve to active, type-compatible accounts.
   - Tax export/mapper test: tagged workspace categories serialize to valid `UniversalTaxPayload` JSON matching `buwiz-forms`.
5. **Webhook Signing & SSRF:**
   - HMAC-SHA256 signature verification test vector (fixed timestamp + body + secret → exact hex digest).
   - SSRF validator rejects `http://`, `127.0.0.1`, `10.0.0.1`, `169.254.169.254`, `[::1]`.

### Gate 2 — PostgreSQL Integration Tests (Agent 1, run under `books_app` non-owner role)
1. **Strict RLS & Tenancy Isolation:**
   - Query without `app.current_workspace_id` set returns **0 rows** on read and **errors** on insert/update/delete (proving no `IS NULL` bypass and `FORCE RLS` active).
   - Workspace A cannot read, update, or batch-delete Workspace B's accounts, journals, `journal_lines`, reconciliations, categories, or webhooks — even when supplying Workspace B's exact UUIDs.
   - Schema audit test: every table in `public` is accounted for (RLS enabled + forced + policy exists, or explicitly listed in global catalog allowlist).
2. **Posting Lifecycle & DB Triggers:**
   - Inserting a `posted` header with 0 lines fails at `COMMIT`.
   - Inserting unbalanced lines (`100.00` DR / `99.99` CR) for a `posted` header fails at `COMMIT`.
   - Updating a `posted` header's `total_amount` or `transaction_date` (including in the same `UPDATE` that sets `status = 'voided'`) fails.
   - Plain void (`status = 'voided'`, `voided_at`, `memo`) succeeds.
   - Updating `account_id`/`debit`/`credit` or deleting a line of a `posted` journal fails; updating `line_description`/dimension succeeds.
   - Amend-by-reversal creates original + reversal + replacement; second concurrent reversal of same original fails unique index; voiding a reversal allows a new amendment.
3. **Period Lock:**
   - Creating, posting, voiding, reversing, batch-editing, importing, or moving a transaction date *into* or *out of* a date `<= closed_through` is rejected across every endpoint.
4. **Reconciliation Clearing Exclusivity:**
   - Matching a `journal_line` already cleared in another reconciliation (or via split) fails both at app layer (actionable conflict message naming the holding reconciliation) and DB constraint level.
   - Finalize rejects when `beginning_balance + cleared_delta != statement_ending_balance` by 1 cent; ignores uncleared/ignored lines.
   - Mixed-sign split match (`+500` / `-200` for `+300`) is rejected.
   - Ignoring a previously matched statement line releases its `journal_line` claim.
   - Repointing a bank account's ledger link fails while a finalized reconciliation exists.
5. **Category/COA Guards:**
   - Assigning a mapping to an inactive, foreign-workspace, or wrong-`account_type` account fails.
   - Deactivating or deleting an account targeted by a mapping fails with key names.
   - Parent reassignment to foreign workspace, different `account_type`, self, or cycle fails.
6. **Auth, RBAC, Invites & Revocation:**
   - 1 user belongs to Workspace A (`owner`) and Workspace B (`member`); Workspace B rejects admin actions (`403`), Workspace A allows them.
   - Invite token: hashed at rest, wrong email rejected, expired rejected, second acceptance rejected.
   - Removing a member or demoting `admin -> member` takes effect on the **very next request** (no cookie grace window).
   - Cannot demote or remove the last `owner` of a workspace.
7. **Concurrency, Sequences & Webhooks/Real-Time:**
   - Two concurrent journal creates allocate distinct `(workspace_id, transaction_number)` values without collision.
   - Rolled-back journal transaction writes **zero** rows to `webhook_outbox` and emits **zero** real-time events; committed post writes outbox row atomically.
   - Real-time channel auth rejects non-members and removed members.

### Gate 3 — Frontend Inertia/React & E2E Proof (Agent 2)
- Every PR touching UI must pass TypeScript typecheck, linter, production build, and include **Playwright / browser proof (screenshots + video recording)** verifying:
  1. **Workspace switcher & isolation:** 1 user switches between Workspace A and Workspace B; ledger, COA, and reports reflect only the active workspace with zero stale cache bleed.
  2. **Invite & RBAC enforcement:** Owner invites a member, member accepts, member sees appropriate read/bookkeeping controls and cannot access/mutate Owner/Admin settings (and direct URL navigation is blocked server-side).
  3. **Core bookkeeping flow:** Create `pay_out` / `journal` entry → live balance indicator prevents unbalanced submit → post → verify exact centavos on Trial Balance, P&L, and Balance Sheet → amend-by-reversal (never silent in-place edit) → verify ledger & reports still tie out.
  4. **Period lock UX:** Close period → attempt to post or edit into closed period → clear error shown, state unchanged.
  5. **Reconciliation flow:** Match 1:1 & split lines → difference reaches `0.00` → finalize → verify cleared badges and locked state.
  6. **Category/COA & Tax metadata:** Configure category mapping & BIR tax metadata; attempting to deactivate a mapped account surfaces the blocking message.
  7. **Real-time updates:** Two browser sessions in the same workspace: posting a journal in Session 1 updates Session 2's ledger/balances live without manual refresh; Session 3 in a different workspace receives nothing.

### Gate 4 — PR & CI Hygiene (Both Agents)
- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -D warnings`, `cargo test` (unit + real Postgres integration, zero silent skips).
- Frontend: `tsc --noEmit`, lint, build, E2E against live Postgres + `books_app` role.
- Static/wiring ratchets: no `f32`/`f64` in accounting money modules; no raw/unscoped DB queries outside `with_workspace_tx` or explicitly allowlisted admin/auth paths; no secrets in Inertia props.

---

## 6. Open Questions & Decisions Needed from the User

1. **Monetary Storage Precision:** Should v1 store amounts as `BIGINT` minor units (2 decimal places, e.g., PHP centavos / USD cents — simplest, fastest, zero rounding ambiguity) or `NUMERIC(20, 4)` / `NUMERIC(20, 8)` (needed if multi-currency FX rates or sub-cent unit prices are in v1)?
2. **Draft vs. Auto-Post Default for Manual Entries:** Should manual `pay_in` / `pay_out` / `transfer` / `journal` forms support saving as `draft` with an explicit **Post** button, or default to **Post immediately** (with optional "Save as Draft")?
3. **`buwiz-forms` Integration Depth in v1:** Is v1 scoped to storing BIR-ready category metadata + a JSON export endpoint emitting `UniversalTaxPayload` (so `buwiz-forms` can import it), or do we also need a live push/webhook integration to `buwiz-forms` in v1?
4. **Real-Time Transport:** Do you prefer **SSE (Server-Sent Events)** or **WebSockets** backed by PostgreSQL `LISTEN/NOTIFY` (zero extra infra beyond Postgres) vs. Redis pub/sub for multi-replica deployments?
5. **Reconciliation Schema:** Confirm approval to replace `buwiz-books`'s dual 1:1 + split clearing tables with a single unified `reconciliation_matches` table (`UNIQUE (journal_line_id)`), eliminating the dual-representation bug class by construction.
