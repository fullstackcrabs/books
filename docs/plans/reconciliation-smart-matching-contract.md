# Reconciliation Smart Matching, Exceptions, Index Status & Smart Upload Contract

Agreed backend–frontend contract for the 6 reconciliation workflow enhancements in Books.

## Scope & RBAC

- **Tenant isolation**: All queries run inside `with_workspace_context` under PostgreSQL `FORCE ROW LEVEL SECURITY`.
- **Exact decimals**: All monetary comparisons and balances use `laravel::numeric::Decimal` (no floating-point arithmetic).
- **Deterministic / no AI OCR**: Suggestions, exception detection, and smart-upload account/month detection are 100% deterministic.
- **RBAC**:
  - Read routes (`GET /reconciliations`, `GET /reconciliations/{id}`): any workspace member (`WorkspacePolicy::view`).
  - Mutation routes (`POST /reconciliations/{id}/auto-match`, `POST /reconciliations/smart-upload`): `owner`, `admin`, `accountant`, `bookkeeper` (`WorkspacePolicy::reconcile`). `viewer` is read-only (`403`).
- **Guards**: Mutations refuse finalized (`completed`) or cancelled reconciliations and dates within closed accounting periods (`PeriodCloseService::assert_date_open`).

---

## 1. Match Suggestions with Reasons (`Reconciliations/Show` & `GET /w/{slug}/reconciliations/{id}`)

Exposed on both `reconciliation.match_suggestions` (Inertia `Reconciliations/Show` prop) and top-level `match_suggestions` (JSON response).

```ts
export type MatchSuggestionReasonCode =
  | 'exact_amount'
  | 'exact_date'
  | 'near_date'
  | 'window_date'
  | 'reference_match'
  | 'party_match'
  | 'description_match'
  | 'past_behavior';

export interface MatchSuggestionReason {
  code: MatchSuggestionReasonCode;
  label: string;
}

export interface MatchSuggestion {
  statement_line_id: string;
  journal_line_id: string;
  confidence: 'high' | 'medium' | 'low';
  score: number; // 0..100
  exact_match: boolean;
  reasons: MatchSuggestionReason[];
}
```

### Scoring & Assignment Rules

- Only unmatched, non-ignored `statement_lines` and unmatched posted `ledger_lines` with exact signed amount equality (`stmt.amount == ledger.signed_amount`) are paired as suggestions.
- Deterministic signals:
  - `exact_amount` (+45): exact `Decimal` match with matching sign.
  - Date proximity: `exact_date` (0 days, +25), `near_date` (1–3 days, +15), `window_date` (4–7 days, +5).
  - `reference_match` (+25): case-insensitive match between `statement_line.reference` / `external_id` and `journal_line.reference` / `entry_number`.
  - `party_match` (+15): normalized counterparty (`party_name`) tokens appear in `statement_line.description`.
  - `description_match` (+10): meaningful token overlap between `statement_line.description` and `journal_line.description`.
  - `past_behavior` (+15): same normalized counterparty/description prefix was matched in a prior `completed` reconciliation for this workspace.
- Score is clamped to `0..=100`.
- `confidence`:
  - `high`: `score >= 80`
  - `medium`: `score >= 60`
  - `low`: `score < 60`
- `exact_match`: `true` when `exact_amount` holds, `|date_diff_days| <= 3`, and at least one corroborating signal (`exact_date`, `reference_match`, `party_match`, or `past_behavior`) is present.
- Greedy 1-to-1 assignment (highest score first, deterministic tie-breaking by IDs) guarantees each statement line and each journal line appears at most once so bulk confirmation cannot violate clearing exclusivity.

---

## 2. Auto-Match & Bulk "Confirm All Suggested"

`POST /w/{slug}/reconciliations/{id}/auto-match`

### Request Body (all fields optional)

```json
{
  "pairs": [
    { "statement_line_id": "uuid", "journal_line_id": "uuid" }
  ],
  "min_confidence": "exact"
}
```

- `min_confidence`: `"exact"` (default — matches suggestions with `exact_match == true`) or `"high"` (matches suggestions with `confidence == "high"`).
- If `pairs` is provided and non-empty, only those explicit pairs are applied; otherwise server-side suggestions filtered by `min_confidence` are applied.
- All matches execute atomically via `ReconciliationService::match_statement_line` (preserving clearing exclusivity, sign guard, and period-close checks). Pairs whose lines are already matched/ignored or invalid in auto mode are counted in `skipped_count`.

### Response

- Standard JSON (`200 OK`):

```json
{
  "matched_count": 3,
  "skipped_count": 0,
  "matches": [
    { "id": "uuid", "statement_line_id": "uuid", "journal_line_id": "uuid", "matched_amount": "12320.00000000" }
  ]
}
```

- When `X-Inertia` header is present: `303 See Other` redirect to `/w/{slug}/reconciliations/{id}`.

---

## 3. Typed Exceptions List (`Reconciliations/Show` & `GET /w/{slug}/reconciliations/{id}`)

Exposed on both `reconciliation.exceptions` (Inertia) and top-level `exceptions` (JSON).

```ts
export type ReconciliationExceptionKind =
  | 'missing_in_books'
  | 'possible_duplicate'
  | 'date_mismatch';

export interface SuggestedTransactionPrefill {
  entry_date: string; // YYYY-MM-DD
  amount: string; // exact decimal string (signed)
  description: string;
  reference: string | null;
  financial_account_id: string;
}

export interface ReconciliationException {
  id: string; // `${kind}:${statement_line_id}`
  kind: ReconciliationExceptionKind;
  severity: 'warning' | 'error';
  statement_line_id: string;
  journal_line_id: string | null;
  title: string;
  detail: string;
  date_diff_days: number | null;
  suggested_transaction: SuggestedTransactionPrefill | null;
}
```

### Detection Rules (unmatched, non-ignored `statement_lines` only)

- `possible_duplicate` (`error`): another statement line in the same reconciliation shares the same `(transaction_date, amount)` or non-empty `external_id`, OR an already-matched ledger line in this reconciliation shares the same `(entry_date, signed_amount)`.
- `date_mismatch` (`warning`): an unmatched ledger line matches the exact signed `amount`, but `|stmt.transaction_date - ledger.entry_date| > 3` days. Includes `journal_line_id` and `date_diff_days`.
- `missing_in_books` (`warning`): no unmatched ledger line matches the exact signed `amount`. Includes `suggested_transaction` prefill for creating the missing journal entry.
- **Dismiss**: uses existing `POST /w/{slug}/reconciliations/{id}/statement-lines/{line_id}/ignore` with `{ "ignored": true }`.
- **Create**: uses existing `POST /w/{slug}/transactions` (prefilled from `suggested_transaction`).

---

## 4. Month-by-Month Reconciliation Index (`GET /w/{slug}/reconciliations?year=YYYY`)

- Accepts optional `?year=YYYY` query parameter (defaults to current year in workspace timezone; invalid years fall back to default).
- Enriches each `ReconciliationSummary` item with:
  - `statement_line_count: number`
  - `matched_line_count: number`
  - `unmatched_line_count: number`
  - `has_statement_document: boolean`

---

## 5. Drag-Drop Statement Smart Upload

`POST /w/{slug}/reconciliations/smart-upload` (`LimitBody::megabytes(22)`)

Accepts `multipart/form-data` (`file` plus optional form fields) or `application/json`:
- `file` (multipart) or `{ filename, content_type, data_base64 }` (JSON, up to 15 MB decoded)
- `commit?: boolean` (default `false` — dry-run probe)
- Optional overrides when `commit=true`: `financial_account_id`, `statement_start_date`, `statement_end_date`, `statement_ending_balance`, `auto_match?: boolean` (default `true` when committing)
- **Unreadable images & non-statement rejection**:
  - Raster images (`image/png`, `image/jpeg`, `image/webp`) and image-only PDFs/SVGs with no readable text layer return `200 OK` with `confidence: "none"`, all `detected_*` / `statement_*` fields `null` (generic screenshot capture timestamps like `Screenshot YYYY-MM-DD...` are ignored), and an explanatory reason so the UI falls back to manual account/period/balance selection (`commit=true` succeeds with explicit overrides). Direct image upload/replace on `POST /w/{slug}/reconciliations/{id}/statement-document` remains unchanged.
  - Files with **readable text** that lacks bank-statement signals (no matched workspace account in content, no balance summary, and fewer than 2 statement keywords — e.g. benchmark tables or non-statement PDFs/SVGs) are rejected with HTTP `422`.

### Dry-Run Probe Response (`commit=false`, `200 OK`)

```json
{
  "detected_financial_account_id": "uuid-or-null",
  "detected_financial_account_name": "BPI Corporate Checking",
  "detected_year": 2026,
  "detected_month": 11,
  "statement_start_date": "2026-11-01",
  "statement_end_date": "2026-11-30",
  "statement_ending_balance": "954520.00",
  "existing_reconciliation_id": "uuid-or-null",
  "existing_reconciliation_status": "in_progress",
  "confidence": "high",
  "reasons": ["Matched account mask 8821", "Detected period 2026-11-01 to 2026-11-30"]
}
```

### Commit Response (`commit=true`, `200 OK` JSON or `303 See Other` for `X-Inertia`)

- Attaches the uploaded statement document to the existing `in_progress` reconciliation for `(financial_account_id, statement_start_date..statement_end_date)` — or creates a new `in_progress` reconciliation if none exists (refuses `422` if a `completed` reconciliation already exists for that window or if the period is closed).
- Runs exact auto-match when `auto_match` is not `false` and returns:

```json
{
  "reconciliation_id": "uuid",
  "created": false,
  "redirect_url": "/w/manila-trading/reconciliations/uuid",
  "matched_count": 0,
  "skipped_count": 0,
  "matches": []
}
```
