# Books v1 — Approved Architecture Decisions & Cross-Review Resolutions

This document is the canonical v1 contract shared by Agent 1 (Backend Rust), Agent 2 (Frontend Inertia/React), and Agent 3 (Reviewer & Accounting QA).

## 1. User-Approved Product Decisions

1. **Workspace Roles (5 roles):** `owner`, `admin`, `accountant`, `bookkeeper`, `viewer`
   - Shared identically across Rust `#[auth::policy]`, PostgreSQL `workspace_members.role`, and Inertia `SharedProps`.
   - Last-owner protection enforced transactionally.
2. **v1 Authentication:**
   - **Email + Password** (`laravel::auth` session guard) **AND** **Email OTP** (6-digit hashed, single-use, expiring code).
   - Mail transport: **AWS SES** (`ses` feature) or **Resend** HTTP API in production; Laravel `log` mail driver locally for zero-config dev/testing.
3. **Multi-Currency + Selectable Functional Currency:**
   - Each workspace selects its **functional (base) currency** at creation (e.g., `PHP`, `USD`).
   - Full multi-currency accounting support:
     - `exchange_rates` table (workspace-scoped + effective date, exact `NUMERIC(20, 8)` rate, source `manual | api`).
     - Transactions and `journal_lines` store both **transaction currency** (`currency_code CHAR(3)`, `exchange_rate NUMERIC(20, 8)`, `foreign_debit`, `foreign_credit`) and **functional/base currency** (`debit`, `credit` in workspace functional currency).
     - Double-entry balance trigger enforces `SUM(debit) = SUM(credit)` in **functional currency** at `NUMERIC(20, 8)` exactness.
     - Realized/unrealized FX gain/loss posts through `category_mappings` (`core.fx_gain_loss`) — never hardcoded subtypes.
4. **Queue & Real-Time Runtime:**
   - Single-Postgres setup: PostgreSQL **`database` queue driver** + **Laravel Reverb** (`reverb` feature) for private workspace channels.
5. **Repository & Reference:**
   - Canonical repo: `https://github.com/fullstackcrabs/books` (public).
   - Reference repo (UI/UX & accounting domain): `https://github.com/hexuria/buwiz-books`.

## 2. Cross-Review Contract Resolutions (Enforced by Agent 3)

| Area | Canonical Contract |
|---|---|
| **Workspace scoping** | URL-scoped `/w/{slug}/...` (prevents multi-tab session workspace bleed; never mutate session workspace on `GET`). |
| **Invitation routes** | `GET /invitations/{token}` (view) and `POST /invitations/{token}/accept`. |
| **Posted entry immutability** | Drafts: `PUT`/`DELETE /w/{slug}/transactions/{id}` + `POST /w/{slug}/transactions/{id}/post`. Posted entries: `POST /w/{slug}/transactions/{id}/amend` (atomic reversal + replacement) & `POST /w/{slug}/transactions/{id}/void`. Inline edit on posted rows is strictly limited to `memo`, `department_id`, `location_id`, `line_description`. |
| **Reconciliation clearing** | Single unified `reconciliation_matches` table with `UNIQUE (journal_line_id)` (eliminates dual-table clearing bugs), rejecting mixed-sign splits and releasing claims when a statement line is ignored. |
| **Strict PostgreSQL RLS** | Non-owner `app_runtime` role (`NOBYPASSRLS`) + `FORCE ROW LEVEL SECURITY` with **zero `IS NULL` bypass** across ALL tenant tables AND `workspace_secrets`, `workspace_members`, `workspace_invitations`. Separate `admin` connection only for migrations/seeders/auth/invite lookup/inbound webhook verification. Schema-audit test asserts zero unpoliced tables. |
| **Period lock** | `workspaces.timezone VARCHAR(64) NOT NULL DEFAULT 'Asia/Manila'` to prevent UTC month-end drift; check both `old_date` and `new_date` on draft date moves; enforce `assert_date_open` on batch ops and CSV import. |
| **Real-time channel & events** | Private Reverb channel `private-workspaces.{workspace_id}` with post-commit dot-case events: `journal.posted`, `journal.voided`, `journal.amended`, `reconciliation.updated`, `reconciliation.finalized`, `period.closed`, `period.reopened`, `account.updated`, `category_mapping.updated`, `member.updated`. |
| **Settings & `buwiz-forms` readiness** | Settings (`/w/{slug}/settings`) includes General, Members & Invites, Category Mappings, and Webhooks tabs. Categories/tax codes carry `bir_income_category`, `vat_classification`, `is_vat_exempt`, `default_atc_code` aligned to `buwiz-forms::UniversalTaxPayload`, exposed via `GET /api/v1/workspaces/{workspace}/tax-summary` + JSON export + webhooks. |
| **Core reports (5 tabs)** | Trial Balance, Profit & Loss, Balance Sheet, General Ledger, and Cash Flow (exhaustive Rust `match` over all canonical subtypes). |
| **Money invariant** | `NUMERIC(20, 8)` in Postgres, `laravel::numeric::Decimal` in Rust, exact decimal strings over Inertia/JSON, integer-cent helper on client. Zero `f32`/`f64` anywhere in accounting logic. |
| **Deferred from v1** | Invoicing (AR), Bills (AP), Payroll, AI OCR/Chat/Review Agents, Enterprise Business Groups. |
