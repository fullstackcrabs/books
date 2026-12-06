# Ledger Parity Contract (Phases 1–3)

Shared frontend <-> backend contract for 1:1 `buwiz-books` Ledger parity in `books` (Laravel for Rust + Inertia React + Tailwind, no AI).

## Global Invariants (Non-Negotiable)
- **Exact decimal arithmetic**: All monetary values (`debit`, `credit`, `total_amount`, `balance`, `running_balance`, `opening_balance`) are serialized as exact decimal strings (never JS/JSON floats).
- **Posted immutability**: Posted journals are never mutated in place — inline/batch edits on posted journals must amend via reversing + replacement entry (`JournalService::amend_journal`), or for dimension-only edits may use `JournalService::update_posted_metadata` **only** if that path is audit-logged and period-lock checked (otherwise routed through `amend_journal` as well).
- **Period lock**: Any create, update, delete, match, or import targeting an `entry_date <= workspace.books_closed_through` MUST be rejected with HTTP `422` (`PeriodCloseService::assert_date_open`).
- **Tenancy & RBAC**: Every query and mutation runs inside `with_workspace_context(...)` under Postgres `FORCE ROW LEVEL SECURITY` and enforces `WorkspacePolicy` (`view`, `draft_journals`, `post_journals`, `void_journals`, `close_periods`).
- **Demo seed preservation**: Must not break the canonical Manila Trading Co. `demo@books.local` seed or its `17/22` November reconciliation state.

---

## Phase 1 — Read Model, 3-Panel Shell, Grouped/Flat List & Filters

### 1.1 `GET /w/{slug}/transactions` (Inertia `Transactions/Index` + JSON)

Query parameters (all optional, URL-synced by frontend, supported via Inertia partial reloads):
- `account_id`: UUID (single-account flat view with running balance; omitted = All Accounts grouped view)
- `date_from`: `YYYY-MM-DD` (default when neither `date_from` nor `date_to` is provided: current workspace month `YYYY-MM-01` .. end of month in the workspace timezone)
- `date_to`: `YYYY-MM-DD`
- `q`: string (case-insensitive search across `entry_number`, `description`, `reference`, `party_name`, line descriptions, account names/numbers)
- `types`: comma-separated `pay_in,pay_out,journal,transfer`
- `statuses`: comma-separated `draft,posted,void`
- `sources`: comma-separated `manual,import,reconciliation,system`
- `matched`: `matched` | `unmatched` | comma-separated
- `amount_min`, `amount_max`: exact decimal strings
- `party_ids`, `department_ids`, `location_ids`: comma-separated UUIDs
- `account_ids`: comma-separated UUIDs (multi-select checkboxes from `AccountSidebar`)
- `mode`: `view` | `edit`
- `selected`: UUID (highlighted row)

Inertia props (`Transactions/Index`):
```ts
{
  workspace: WorkspaceSummary;          // existing (includes books_closed_through, functional_currency, role)
  realtime: RealtimeConfig;             // existing
  can_draft: boolean;
  can_post: boolean;
  can_void: boolean;
  can_close_period: boolean;
  date_range: { from: string; to: string };
  accounts: AccountItem[];              // existing flat active accounts (frontend builds tree via parent_id)
  parties: PartyOption[];               // { id, name, party_type }
  departments: DimensionOption[];       // { id, name } (dimensions where dimension_type = 'department')
  locations: DimensionOption[];         // { id, name } (dimensions where dimension_type = 'location')
  account_balances: Record<string, { balance: string; count: number }>;
  // Per-account ending balance (as of date_to, signed by normal balance across posted entries)
  // & filtered tx count in [date_from, date_to]

  // Flat list when account_id is set (ordered entry_date DESC, created_at DESC, with running_balance computed ASC from opening_balance)
  rows: LedgerRowItem[];
  opening_balance: string | null;       // Exact decimal string prior to date_from when account_id is set

  // Grouped list when account_id is omitted (one group per account with >=1 matching line)
  groups: AccountGroupItem[];
}
```

`LedgerRowItem`:
```ts
{
  id: string;                           // journal_header_id
  line_id: string | null;               // journal_line_id when scoped to an account/group
  entry_number: string;
  reference: string | null;
  entry_date: string;                   // YYYY-MM-DD
  transaction_type: 'journal' | 'pay_in' | 'pay_out' | 'transfer';
  description: string;
  status: 'draft' | 'posted' | 'void';
  source: 'manual' | 'import' | 'reconciliation' | 'system';
  is_matched: boolean;                  // true if linked to a bank reconciliation match
  line_count: number;
  party_id: string | null;
  party_name: string | null;
  category_account_id: string | null;   // counter-account or line account
  category_name: string | null;
  department_id: string | null;
  department_name: string | null;
  location_id: string | null;
  location_name: string | null;
  created_by_name: string | null;
  created_by_initials: string | null;
  debit: string;                        // exact decimal string in workspace functional currency (ties to running_balance)
  credit: string;                       // exact decimal string in workspace functional currency (ties to running_balance)
  foreign_debit?: string | null;        // exact decimal string in currency_code when currency_code != workspace functional currency
  foreign_credit?: string | null;       // exact decimal string in currency_code when currency_code != workspace functional currency
  running_balance: string | null;       // exact decimal string when account_id is set
  currency_code: string;
  functional_total_debit: string | null;
}
```

`AccountGroupItem`:
```ts
{
  account_id: string;
  account_name: string;
  account_number: string | null;
  account_type: AccountType;
  account_subtype: string | null;
  parent_path: string[];
  balance: string;                      // exact decimal string
  transaction_count: number;
  transactions: LedgerRowItem[];
  has_more: boolean;                    // true if truncated (initial 25 per group)
}
```

### 1.2 `GET /w/{slug}/transactions/grouped/{account_id}?offset=...&limit=...` (JSON)
- Supports per-account **"Load More"** pagination in `AccountGroupedList` using the same filter query params.
- Returns `{ transactions: LedgerRowItem[], has_more: boolean }`.

---

## Phase 2 — Edit Mode: Inline Editing, Batch Update/Delete & Journal Match

### 2.1 `PATCH /w/{slug}/transactions/batch` (JSON, RBAC: `draft_journals` for drafts; `post_journals` if amending posted)
Request:
```json
{
  "ids": ["uuid-1", "uuid-2"],
  "updates": {
    "party_id": "uuid | null (optional)",
    "account_id": "uuid (optional — reclassifies category line)",
    "department_id": "uuid | null (optional)",
    "location_id": "uuid | null (optional)"
  },
  "line_account_id": "uuid (optional — targets specific line when editing inside an account group)"
}
```
- **Posted-immutability & Period-lock rule**:
  - Rejects any journal with `entry_date <= books_closed_through` (`422`).
  - For `draft` journals: updates header `party_id` and/or matching line `account_id`/`dimension_id`/`location_dimension_id` in place.
  - For `posted` journals: amends via `JournalService::amend_journal` (reversal + replacement entry, requiring `post_journals`) for `party_id` or `account_id` changes; dimension-only edits use `JournalService::update_posted_metadata` only if audit-logged and period-lock checked, otherwise routed through `amend_journal` as well.
- Response (`200 OK`): `{ updated_count: number, skipped_ids: string[], errors: Array<{ id: string, message: string }> }`.

### 2.2 `DELETE /w/{slug}/transactions/batch` (JSON, RBAC: `draft_journals` / `void_journals`)
Request: `{ "ids": ["uuid-1", "uuid-2"] }`
- Deletes `draft` journals (rejects `posted` / `void` / closed-period journals with per-ID error — never deletes posted journals).
- Response (`200 OK`): `{ deleted_count: number, skipped_ids: string[], errors: Array<{ id: string, message: string }> }`.

### 2.3 Duplicate Journal Match (`POST /w/{slug}/transactions/match/preview` & `POST /w/{slug}/transactions/match`)
- Preview request: `{ canonical_transaction_id: UUID, duplicate_transaction_id: UUID }`
  - Returns `{ can_merge: boolean, warnings: string[], canonical: LedgerRowItem, duplicate: LedgerRowItem }`.
- Confirm request: `{ canonical_transaction_id: UUID, duplicate_transaction_id: UUID, reason: string, idempotency_key: string }`
  - Voids/supersedes `duplicate_transaction_id` with audit note linking to `canonical_transaction_id` without deleting either journal (respects period lock & posted immutability; idempotent by `idempotency_key`).
  - Returns `{ merged: true, canonical_id: UUID, duplicate_id: UUID }`.

---

## Phase 3 — CSV Export, Financial Package ZIP & Bank / Journal CSV Import (No AI)

### 3.1 `GET /w/{slug}/transactions/export.csv` (RBAC: `view`)
- Accepts the same filter query params as `GET /w/{slug}/transactions`.
- Streams `Content-Type: text/csv; charset=utf-8` with `Content-Disposition: attachment; filename="ledger-YYYY-MM-DD-to-YYYY-MM-DD.csv"`.
- Columns: `Date, Entry #, Type, Status, Source, Party, Description, Reference, Category, Department, Location, Debit, Credit, Currency`.

### 3.2 `POST /w/{slug}/transactions/financial-package` (RBAC: `view`)
Request:
```json
{
  "date_from": "YYYY-MM-DD",
  "date_to": "YYYY-MM-DD",
  "include_transaction_list": true,
  "include_trial_balance": true,
  "include_profit_loss": true,
  "include_balance_sheet": true,
  "include_cash_flow": true
}
```
- Streams `application/zip` (`Content-Disposition: attachment; filename="financial-package-YYYY-MM-DD-to-YYYY-MM-DD.zip"`) containing **CSV** files (exact decimal strings) for each selected report generated from the existing report services: `transaction-list.csv`, `trial-balance.csv`, `profit-loss.csv`, `balance-sheet.csv`, `cash-flow.csv`. All boolean flags default to `true` when omitted; at least one must be `true` (else `422`).

### 3.3 Bank Transactions CSV Import (RBAC: `draft_journals` / `post_journals`)
- `POST /w/{slug}/transactions/import/bank/validate`:
  - Request: `{ bank_account_id: UUID, default_category_id: UUID, date_format: string, positive_is_inflow: boolean, rows: Array<{ row: number, date: string, amount: string, description: string, party?: string, category_id?: UUID, department?: string, location?: string, reference?: string }> }`
  - Validates dates (including period lock), decimal amounts, accounts, and dimensions without writing.
  - Returns `{ rows: Array<{ row: number, valid: boolean, normalized_date: string | null, normalized_amount: string | null, errors: string[] }>, valid_count: number, invalid_count: number }`.
- `POST /w/{slug}/transactions/import/bank/commit`:
  - Same payload + `post?: boolean` (default `false`, creates drafts unless `post: true` & user has `post_journals`).
  - Creates balanced `pay_in`/`pay_out` journals (`source: "import"`), returns `{ imported: number, failed: number, total: number, results: Array<{ row: number, success: boolean, entry_number?: string, error?: string }> }`.

### 3.4 Journal Entries CSV Import (RBAC: `draft_journals` / `post_journals`)
- `POST /w/{slug}/transactions/import/journals/validate`:
  - Request: `{ date_format: string, rows: Array<{ row: number, reference_number: string, date: string, category_name?: string, category_number?: string, party?: string, department?: string, location?: string, debit?: string, credit?: string, memo?: string, description?: string }> }`
  - Groups rows by `reference_number`, resolves accounts by number/name, checks exact `sum(debit) == sum(credit)` and open period.
  - Returns `{ groups: Array<{ reference_number: string, entry_date: string | null, valid: boolean, total_debit: string, total_credit: string, errors: string[], lines: Array<{ row: number, account_id: string | null, account_name: string | null, debit: string, credit: string, description: string | null }> }>, valid_count: number, invalid_count: number }`.
- `POST /w/{slug}/transactions/import/journals/commit`:
  - Same payload + `post?: boolean` (default `false`, creates drafts unless `post: true` & user has `post_journals`).
  - Commits valid balanced journal groups (`source: "import"`), returns `{ imported: number, failed: number, total: number, results: Array<{ reference_number: string, success: boolean, entry_number?: string, error?: string }> }`.
