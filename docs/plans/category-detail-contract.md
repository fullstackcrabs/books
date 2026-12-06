# Category Detail Page & Category Manager List Gaps Contract

Agreed backend–frontend contract for porting the Category Detail page, category comments store, auto-numbering on create, and list deep-linking in Books (aligned with `category-manager-plan.md`).

## Scope, Accounting Invariants & RBAC

- **Tenant isolation**: All queries and mutations run inside `with_workspace_context` under PostgreSQL `FORCE ROW LEVEL SECURITY`. The new `account_comments` table includes `workspace_id`, `GRANT ... TO app_runtime`, `ENABLE ROW LEVEL SECURITY`, `FORCE ROW LEVEL SECURITY`, and a strict `workspace_id = current_workspace_id()` policy.
- **Exact decimals**: All monetary totals, bucket values, transaction amounts, and child balances are summed in SQL as `NUMERIC` / computed with `laravel::numeric::Decimal` and serialized as exact decimal strings (no floating-point arithmetic).
- **Multi-currency**: Uses base functional-currency `journal_lines.debit` / `journal_lines.credit`, not foreign amounts.
- **Effective posted journals only**:
  - `jh.status = 'posted' AND jh.reversed_by_journal_id IS NULL AND jh.reverses_journal_id IS NULL`
  - Excludes drafts, voided journals, and amended-original / reversal pairs while including replacement journals (totals still equal the general ledger).
- **Normal-balance sign convention (DEA-LER)**:
  - Debit-normal (`debit - credit`): `asset`, `cost_of_revenue`, `expense`, `other_expense`.
  - Credit-normal (`credit - debit`): `liability`, `equity`, `revenue`, `other_income`.
- **Transaction grouping**:
  - One row per `(journal_header_id, account_id)` so multi-line entries within the same account net cleanly without cross-category zero-summing.
  - Rows whose net signed amount is `0` are omitted.
- **Period close & inactive accounts**:
  - Period close does not affect read endpoints.
  - Deactivated categories remain readable with full historical activity.
- **RBAC**:
  - Read routes (`GET /accounts`, `GET /accounts/category/{id}`, `GET /accounts/{id}/comments`): any workspace member (`WorkspacePolicy::view`).
  - Category comments create (`POST /accounts/{id}/comments`): anyone allowed to edit categories (`WorkspacePolicy::manage_coa` — `owner`, `admin`, `accountant`; `bookkeeper` and `viewer` get `403`).
  - Category comments delete (`DELETE /accounts/{id}/comments/{comment_id}`): comment author or `owner`/`admin`; others get `403`.
  - Account mutations (`POST /accounts`, `PUT /accounts/{id}`, `DELETE /accounts/{id}`): `owner`, `admin`, `accountant` (`WorkspacePolicy::manage_coa`).

---

## 1. Category Detail Page (`GET /w/{slug}/accounts/category/{id}`)

Handled by a dedicated sub-resource handler module `src/http/handlers/account_activity.rs` backed by `src/accounting/category_activity.rs` (`CategoryActivityService`).

### Date-Range Refresh Model (Inertia Partial Reload)

- Changing the date range triggers an Inertia visit / partial reload on `GET /w/{slug}/accounts/category/{id}?from=YYYY-MM-DD&to=YYYY-MM-DD` (no separate JSON sub-endpoints needed).
- `Accept: application/json` on `GET /w/{slug}/accounts/category/{id}` returns the same domain payload for API/test consumers.

### Query Parameters

- `from` (optional `YYYY-MM-DD`)
- `to` (optional `YYYY-MM-DD`)
- `include_children` (optional `true | false`):
  - Defaults to `true` for root categories (`parent_id == null`) so root categories roll up all descendants' activity via recursive CTE on `parent_id`.
  - Defaults to `false` for child categories (`parent_id != null`) so child categories show only their own activity.
- Default date range when `from` or `to` is omitted, invalid, or `from > to`:
  - `from`: `YYYY-01-01` (Jan 1 of the current year in the workspace's `timezone`).
  - `to`: last day of the current month in the workspace's `timezone`.

### 404 Handling

- When `{id}` does not exist in the current workspace (or is not a valid UUID):
  - For Inertia / HTML requests: renders `Accounts/CategoryDetail` with HTTP **`404 Not Found`** and `category: null` (plus empty defaults for `parent`, `children`, `summary`, `transactions`, `child_stats`, `child_time_series`, `comments`) so the UI shows the in-page `"Category not found"` state with proper HTTP semantics.
  - For `Accept: application/json` requests: returns HTTP **`404 Not Found`** with `{ "message": "Category not found" }`.

### Inertia Props (`Accounts/CategoryDetail`) & JSON Payload

```ts
export type TimeGranularity = 'day' | 'week' | 'month' | 'quarter';

export interface CategorySummaryBucket {
  label: string;            // e.g. "Mon", "Week 1", "Nov" / "Nov 2026", "Q1 2026"
  start: string;            // YYYY-MM-DD
  end: string;              // YYYY-MM-DD
  value: string;            // exact decimal string (signed normal balance)
  transaction_count: number;
}

export interface CategorySummary {
  granularity: TimeGranularity;
  buckets: CategorySummaryBucket[];
  total_amount: string;     // exact decimal string (sum of signed buckets)
}

export interface CategoryTransactionRow {
  id: string;               // journal_header.id (links to /w/{slug}/transactions/{id})
  line_group_id: string;    // "{journal_header_id}_{account_id}"
  entry_date: string;       // YYYY-MM-DD
  entry_number: string;
  description: string;
  reference: string | null;
  party_name: string | null;
  category_id: string;
  category_name: string;
  department_name: string | null; // real dimensions.name (dimension_type = 'department')
  source: string;                 // real transaction source label: "Pay in" | "Pay out" | "Transfer" | "Journal"
  creator_name: string | null;    // real users.name from journal_headers.created_by
  creator_initials: string | null;
  total_amount: string;     // exact decimal string (signed by normal balance)
}

export interface ChildCategoryStat {
  count: number;
  balance: string;          // exact decimal string (signed by normal balance)
}

export interface ChildCategoryMonthPoint {
  year: number;
  month: number;            // 1..12
  value: string;            // exact decimal string (abs(signed_value) for sparkline magnitude)
  signed_value: string;     // exact decimal string (signed monthly normal balance)
  count: number;
}

export interface AccountComment {
  id: string;
  account_id: string;
  user_id: number;
  author_name: string;
  author_email: string;
  body: string;
  created_at: string;       // RFC3339
  updated_at: string;       // RFC3339
}

export interface AccountTreeNode extends Account {
  children: AccountTreeNode[];
}

export interface CategoryDetailProps {
  workspace: WorkspaceSummary;
  realtime: RealtimeConfig;
  can_manage_coa: boolean;
  can_comment: boolean;
  category: Account | null;
  parent: Account | null;
  children: AccountTreeNode[];
  date_range: { from: string; to: string };
  include_children: boolean;
  summary: CategorySummary | null;
  transactions: CategoryTransactionRow[];
  child_stats: Record<string, ChildCategoryStat>;
  child_time_series: Record<string, ChildCategoryMonthPoint[]>;
  comments: AccountComment[];
}
```

### Auto-Scaled Bucket Granularity Rules (matching `buwiz-books` `src/lib/time-series.ts`)

Let `span_days = (to - from).days`:

| Condition | `granularity` | Bucket Label Format |
|---|---|---|
| `span_days <= 14` | `'day'` | Short weekday (`Mon`, `Tue`, …) |
| `15 <= span_days <= 90` | `'week'` | `Week 1`, `Week 2`, … (7-day windows from `from`) |
| `91 <= span_days <= 730` | `'month'` | `Jan`, `Feb`, … (or `Jan 2025` when `from.year != to.year`) |
| `span_days > 730` | `'quarter'` | `Q1 2025`, `Q2 2025`, … |

Ranges that cross a calendar year always emit server buckets across the full span (fixing the old-app bug where `yearlyData` was hard-coded empty).

---

## 2. Category Comments (`account_comments`)

### Schema (Forward-Only Migration)

```sql
CREATE TABLE account_comments (
    id UUID PRIMARY KEY,
    workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body TEXT NOT NULL CHECK (char_length(trim(body)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
```

- Indexed on `(workspace_id, account_id, created_at)`.
- `GRANT SELECT, INSERT, UPDATE, DELETE ON account_comments TO app_runtime`.
- `ENABLE ROW LEVEL SECURITY` + `FORCE ROW LEVEL SECURITY` + `tenant_isolation_account_comments` policy.

### Endpoints

- `GET /w/{slug}/accounts/{id}/comments`
  - Returns `{ comments: AccountComment[] }` ordered by `created_at ASC`.
- `POST /w/{slug}/accounts/{id}/comments`
  - Body: `{ "body": "string" }` (trimmed, non-empty, max 4000 chars).
  - Returns `201 Created` with `{ comment: AccountComment }` (or `303 See Other` for Inertia).
  - Requires `WorkspacePolicy::manage_coa`; `bookkeeper` and `viewer` return `403`.
- `DELETE /w/{slug}/accounts/{id}/comments/{comment_id}`
  - Allowed for comment author or workspace `owner`/`admin`; returns `200 OK` with `{ deleted: true }` (or `303 See Other` for Inertia).

---

## 3. Auto-Numbering on Category Create (`POST /w/{slug}/accounts`)

- **Dropped**: `POST /w/{slug}/accounts/backfill-numbers` (not needed because `accounts.account_number` is `NOT NULL` and create/import already enforce non-empty numbers).
- **Added**: `account_number` is optional on `POST /w/{slug}/accounts`. When omitted or blank, the server deterministically generates the next collision-free number:
  - If `parent_id` is set and the parent has a numeric `account_number`: derive from parent with `+10` / `+100` increments, falling back to `+1` on collision.
  - Otherwise derive from the account type's base range (`asset: 1000`, `liability: 2000`, `equity: 3000`, `revenue: 4000`, `cost_of_revenue: 5000`, `expense: 6000`, `other_income: 7000`, `other_expense: 8000`) with `+100` / `+10` / `+1` collision avoidance.
  - Explicit `account_number` values continue to be validated and enforced unique per workspace.

---

## 4. Category Manager List (`GET /w/{slug}/accounts`) & Demo Seed

- `GET /w/{slug}/accounts` preserves all existing Inertia props (`workspace`, `realtime`, `accounts`, `presetCatalog`) and JSON response (`{ accounts }`) while cleanly accepting URL deep-link query params (`status`, `types`, `subtypes`, `q`, `selected`, `mode`, `parentId`).
- Demo seed (`database/seeders`) enriches Manila Trading with sub-categories carrying activity across multiple months and two calendar years, departments on lines, one amended entry, and sample category comments so the detail page can be exercised end-to-end.
