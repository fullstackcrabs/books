# Statement Vision Extraction — Implementation Plan

**Status:** Plan only, for Uriah's approval. Nothing here is built yet. AI OCR is still listed under "Deferred from v1" in `docs/plans/v1-decisions.md`; approving this plan moves it in scope.

**Goal:** When someone uploads a bank statement as a PNG/JPEG/WebP or an image-only PDF, Books should:

1. decide whether the file is a bank statement, and reject it if not;
2. read the account, period, opening and closing balances, and every statement line;
3. give each line a page number and a bounding box on that page;
4. feed the existing smart upload card and the three-column reconciliation viewer through **one** backend/frontend contract.

---

## 1. Where we are today (verified in code)

| Area | Today | Gap |
|---|---|---|
| Detection (`src/accounting/reconciliation_smart.rs` → `detect_statement_metadata`) | Regexes over the PDF text layer (printable ASCII runs), SVG text, CSV, and the filename. Scores account mask, institution and name tokens, finds `STATEMENT PERIOD` / `ENDING BALANCE` markers, counts statement keywords. | No pixels are ever read. |
| Raster images | Since PRs #35/#37: `confidence: "none"`, all fields `null`, manual entry fallback. Screenshot-style filenames are ignored. | Before #35, the period came from the filename `Screenshot 2026-12-06…`, which is why Uriah's benchmark screenshot got "Detected period 2026-12, medium confidence". |
| Text PDFs with no statement signals | `422` rejection (#35). | Works only when there is a text layer. |
| Statement lines | Created from CSV import or the seeder. Smart upload commit attaches the document and runs auto-match, but **never creates statement lines**. | An image upload produces a reconciliation with zero lines. |
| Bounding boxes | `statement_lines.bbox JSONB` (`[ymin, xmin, ymax, xmax]`, 0–1000) and `statement_lines.page` exist. Only the seeded November BPI statement has boxes, computed by `render_demo_statement_pages` in `database/seeders/mod.rs`. | Nothing produces boxes for real uploads. |
| Page images | `reconciliation_statement_pages` (BYTEA per page, RLS) is filled by the seeder (SVG) and by commit for single images. | Image-only PDFs are not rasterized into pages. |
| Viewer (`ReconciliationDocumentViewer.tsx`) | Reads `statement_page_image_urls` + `statement_line_bounding_boxes` (`{statement_line_id, bbox, page}`), hover and auto-scroll both ways. | Needs no structural change if the backend fills the same fields. |

**Prior art:** `hexuria/buwiz-books` already has this pipeline in TypeScript: `src/lib/ai/prompts/statement-ocr.ts`, `src/lib/ai/schemas/statement-ocr.ts`, a staged `statement_ocr` job (`src/lib/jobs/handlers/statement-ocr.ts`) with a validation gate (`src/lib/statement-validator.ts`), and a `bbox_scan` job. We port its lessons, not its code:

- scan the **same** page images the viewer shows, so `page` always points at something visible;
- a failed page adds nothing and never fails the whole job or wipes earlier boxes;
- the validation gate must actually block, not just record warnings;
- confidence scales must be pinned (0–1 at the AI boundary), with ambiguous values resolving **low**;
- keep provider credentials server-side only.

---

## 2. Model and OCR options

Prices are list prices at time of writing and **must be re-checked before building**. Accuracy is an expectation, not a measurement. PR 3 adds an eval harness that measures every option against our fixtures (§8) before we lock the default.

Assumed page: 1000×1414 px statement page, ~25 lines, ~1.5k output tokens of JSON.

| Option | Type | Classification | Line structure | Box quality | Est. cost / page | Est. latency / page | Data privacy |
|---|---|---|---|---|---|---|---|
| **Gemini Flash** (2.5 / 3 Flash) | API, VLM | Strong | Strong on clean statements | Native grounding; outputs `[ymin, xmin, ymax, xmax]` on 0–1000, **the same format as `statement_lines.bbox`** | ≈ $0.001 | 3–8 s | Paid API tier: not used for training. Vertex AI adds region pinning (asia-southeast1) and zero data retention. |
| **Gemini Pro** (2.5 / 3.1 Pro) | API, VLM | Strongest | Best on dense or skewed layouts | Native grounding | ≈ $0.01 | 10–25 s | Same as Flash |
| **Claude Sonnet / GPT-4.1 class** | API, VLM | Strong | Strong | Weak: no reliable native grounding, so geometry needs an OCR engine | ≈ $0.02–0.03 | 5–15 s | Commercial API terms; no training on API data |
| **AWS Textract** (AnalyzeDocument Tables / DetectText) | API, OCR | None (no semantics) | Table cells, but we would rebuild statement logic | Exact word/line/cell boxes | ≈ $0.015 (tables), ≈ $0.0015 (text) | 2–5 s | AWS region (ap-southeast-1), no training |
| **Google Document AI / Azure Document Intelligence** bank statement models | API, specialised | Built in | Built in | Exact | ≈ $0.01–0.10 | 3–10 s | Region-pinned. Prebuilt bank models are US-focused, so PH formats (BPI, BDO, Metrobank) are unproven. |
| **Tesseract 5** | Self-hosted OCR, CPU | None | None (word boxes only) | Good on clean renders, weak on phone photos | ≈ $0 | 1–3 s CPU | Never leaves our server |
| **PaddleOCR (PP-OCRv4 + PP-Structure)** | Self-hosted OCR, CPU/GPU | None | Table structure | Good | ≈ $0 plus compute | 1–4 s (GPU) | Never leaves our server |
| **Qwen2.5-VL-7B / Qwen3-VL** via vLLM | Self-hosted VLM, GPU | Good | Good | Native grounding (absolute pixels) | GPU hours: about a cent per page at low volume, less at scale | 5–15 s on a 16–24 GB GPU (a T4 needs quantization) | Never leaves our server |

**What the options mean for us**

- Classic OCR (Tesseract, Paddle, Textract) gives exact geometry but no understanding. We would be back to regexes over OCR text, which is the failure Uriah hit. Use it only to **refine** boxes, never to decide what a file is.
- A VLM gives classification and structure in one call. Gemini's box format already matches our column, so no conversion layer is needed.
- Financial data leaving the server is the main risk. A self-hosted VLM removes it but adds GPU operations.

**Recommendation**

1. **Default:** Gemini Flash through the paid API (Vertex AI if we want region pinning and zero retention), behind a provider-agnostic `StatementExtractor` trait.
2. **Escalation:** retry a page with Gemini Pro only when Flash fails validation on that page.
3. **Privacy mode (later phase):** self-hosted Qwen-VL, plus optional PaddleOCR/Tesseract box snapping, behind the same trait, selectable per workspace.
4. **Always:** deterministic Rust validation (§4) decides what is trusted. The model only proposes.

---

## 3. One shared contract

### 3.1 Backend type (`src/accounting/statement_extraction.rs`, serde)

The frontend mirror goes in `resources/js/types/books.ts`. Money is always an exact decimal **string**, parsed with `parse_strict_decimal`. The model is asked for strings as printed, and floats are never accepted.

```ts
export type ExtractionSource = 'vision' | 'text_layer' | 'csv' | 'seeded';
export type ExtractionStatus = 'processing' | 'completed' | 'rejected' | 'failed';
export type ExtractionConfidence = 'high' | 'medium' | 'low' | 'none';

export interface StatementExtraction {
    id: string;                      // statement_extractions.id
    status: ExtractionStatus;
    source: ExtractionSource;
    model: string | null;            // e.g. "gemini-2.5-flash"; null for deterministic sources
    prompt_version: string | null;
    confidence: ExtractionConfidence;
    classification: {
        is_statement: boolean;
        document_type: 'bank_statement' | 'credit_card_statement' | 'invoice' | 'receipt'
            | 'screenshot' | 'table_or_chart' | 'other';
        score: number;               // 0..1
        rejection_reason: string | null;
    };
    account: {
        institution_name: string | null;
        account_holder: string | null;
        account_mask_last4: string | null;
        currency_code: string | null;
        matched_financial_account_id: string | null;   // deterministic match, never the model's
        matched_financial_account_name: string | null;
    };
    period: { start_date: string | null; end_date: string | null };   // YYYY-MM-DD
    balances: {
        opening: string | null;
        closing: string | null;
        total_credits: string | null;
        total_debits: string | null;
    };
    pages: Array<{ index: number; width: number; height: number; image_url: string }>;
    lines: Array<{
        key: string;                 // stable within the extraction: `${page}:${row}`
        page: number;                // 0-indexed into pages[]
        bbox: [number, number, number, number];   // [ymin, xmin, ymax, xmax] on 0..1000
        transaction_date: string;
        description: string;
        reference: string | null;
        amount: string;              // signed: + credit/deposit, - debit/withdrawal
        running_balance: string | null;
        confidence: number;          // 0..1, after validation adjustments
        flags: StatementLineFlag[];  // e.g. 'running_balance_break', 'outside_period', 'bbox_invalid'
    }>;
    checks: Array<{
        code: ExtractionCheckCode;   // see §4
        passed: boolean;
        severity: 'error' | 'warning' | 'info';
        message: string;
    }>;
    reasons: string[];               // the same human-readable reasons the card shows today
}
```

### 3.2 How each consumer uses it

| Consumer | Change |
|---|---|
| `POST /reconciliations/smart-upload` (dry run) | Keeps today's top-level `detected_*`, `statement_*`, `confidence`, `reasons` fields so the card does not break. Adds `extraction_id` and `extraction` (above). Raster images and image-only PDFs return `status: "processing"` immediately (§5). |
| `GET /reconciliations/extractions/{id}` (new, read-only sub-resource) | Returns the `StatementExtraction`. Polled by the card, which also listens for the Reverb event `statement.extraction.updated` on the private workspace channel. |
| `POST /reconciliations/smart-upload` (commit) | Accepts `extraction_id` instead of re-uploading the file. Inserts `statement_lines` with `bbox` + `page` through `ReconciliationService::add_statement_lines`. Writes the rendered pages to `reconciliation_statement_pages`, the same images the boxes were measured on. Then runs exact auto-match as today. Overrides still win. |
| `Reconciliations/Show` + viewer | No new fields. `statement_page_image_urls` and `statement_line_bounding_boxes` are now filled for vision uploads too. Lines with confidence below 0.85 get a dashed box and a "Check this line" tooltip, using the existing `flags`. |
| Text-layer PDFs / CSV / seeder | Wrapped in the same `StatementExtraction` with `source: text_layer / csv / seeded`, so the card has one code path. The seeded November BPI statement becomes the golden fixture. |

`docs/plans/reconciliation-smart-matching-contract.md` §5 gets a new "Vision extraction" subsection, and its "Deterministic / no AI OCR" rule is reworded: matching stays deterministic, and only reading the document uses a model.

---

## 4. Confidence and rejection rules

The model proposes and Rust decides. Every rule below is deterministic, runs on the parsed output, and is recorded in `checks`.

### 4.1 Hard rejection (`status: rejected`, HTTP `422` on commit, card shows "This doesn't look like a bank statement")

Any one of these rejects the file:

- `classification.is_statement == false`, or `classification.score < 0.60`;
- `document_type` in `screenshot | table_or_chart | invoice | receipt | other`;
- **structural gate, independent of the model:** no account identifier (mask, institution or holder) **and** no opening/closing balance **and** fewer than 2 dated money lines. This catches a confident model on a benchmark table;
- the extracted period is longer than 62 days, or has start after end.

Never a signal on the vision path: **the filename**. It can only be shown as a hint and cannot raise confidence.

### 4.2 Field rules

- **Account:** auto-selected only when `account_mask_last4` matches exactly one workspace `financial_accounts.account_mask`, or institution + name match uniquely using the existing scoring in `detect_statement_metadata`. Ties or no match leave it `null` with "Select account".
- **Period:** taken from the statement header. If it is missing, derive it from min/max line dates only when they fall inside one calendar month, and mark it `medium`.
- **Balances:** `opening` and `closing` are required for `high`.
- **Currency:** must equal the matched account's `currency_code`, otherwise the check `currency_mismatch` fails as an error.

### 4.3 Arithmetic checks (exact `Decimal`)

| Code | Rule | Severity |
|---|---|---|
| `balance_equation` | `opening + Σ line.amount == closing` | error, blocks `high` |
| `running_balance` | each row's `running_balance == previous + amount`; a failing row gets the flag `running_balance_break` and line confidence ≤ 0.5 | warning |
| `totals_credits` / `totals_debits` | Σ positive / Σ negative == printed totals, when printed | warning |
| `opening_continuity` | `opening` == previous completed reconciliation's ending balance for the account | warning |
| `lines_in_period` | every line date is inside the period; outside lines get the flag `outside_period` | warning |
| `duplicate_lines` | same (date, amount, description) twice on one page | warning (reuses `possible_duplicate` later) |

### 4.4 Box checks

- `0 ≤ ymin < ymax ≤ 1000` and `0 ≤ xmin < xmax ≤ 1000`, with a height between 0.5% and 15% of the page. If not: flag `bbox_invalid`, and the line is kept without a box.
- Line boxes on a page are ordered by `ymin` in the same order as the extracted rows.
- No two line boxes on a page overlap with IoU > 0.3.
- `page < pages.len()`.

### 4.5 Overall confidence

| Level | Requires | UI behaviour |
|---|---|---|
| `high` | statement score ≥ 0.85, unique account match, period found, `balance_equation` passes, no error checks, ≥ 95% of lines with valid boxes | Card pre-fills everything; commit runs exact auto-match |
| `medium` | statement accepted, but one of account / period / balances missing, or `balance_equation` fails by any amount | Card pre-fills what it has, lists failed checks, requires the user to confirm fields; auto-match default off |
| `low` | statement accepted but no lines or most boxes invalid | Card offers "Create reconciliation without lines" (manual or CSV), as today |
| `none` | extraction disabled, failed or timed out | Today's manual flow, unchanged |

Nothing is ever finalized automatically. Model-sourced match suggestions keep today's deterministic scoring; extraction confidence only gates whether lines are created and whether auto-match runs.

---

## 5. Pipeline and failure handling

### 5.1 Flow

1. **Upload (sync, < 1 s):** MIME sniff (existing `detect_allowed_statement_mime`), size ≤ 15 MB, SHA-256 hash. If the same workspace already has a completed extraction for this hash within 24 h, reuse it.
2. **Normalize:**
   - images: decode with pixel limits (≤ 40 MP, decompression-bomb guard), apply EXIF orientation, strip metadata, re-encode PNG, long edge ≤ 2000 px;
   - PDFs: rasterize at 150–200 dpi with `pdftoppm` (poppler) in a subprocess with a timeout and memory limit, ≤ 10 pages (configurable). A text-layer PDF keeps the deterministic path and only runs vision for boxes.
3. **Queue:** create a `statement_extractions` row with `status: processing` and dispatch `ExtractStatementJob` on the Postgres database queue (v1 runtime). The response returns the `extraction_id`.
4. **Extract per page:** `StatementExtractor::extract_page(page_png, page_index, context)` → JSON validated by serde against a strict schema. Page 0 also returns classification + header. If page 0 is classified as not a statement, the job stops: we do not pay for the remaining pages.
5. **Validate (§4)**, compute confidence, persist the result JSONB.
6. **Broadcast** `statement.extraction.updated` over Reverb, and the card updates.
7. **Commit** (user action) creates or attaches the reconciliation, lines with boxes, and pages, then auto-match.

### 5.2 Failures

| Failure | Handling |
|---|---|
| Provider timeout (30 s per page) or 5xx | Retry twice with exponential backoff and jitter, then escalate the page to the fallback model. If that fails, the page counts as failed. |
| 429 rate limit / quota | Back off per the `Retry-After` header. The job is released back to the queue, not failed. |
| Invalid JSON / schema mismatch | One repair retry with the validation errors in the prompt, then the page counts as failed. |
| Some pages failed | Keep the good pages, add check `pages_incomplete` (error), confidence ≤ `medium`, and the card says "Pages 3–4 couldn't be read". |
| All pages failed / provider down | `status: failed`, `confidence: none`, and the manual flow as today. Upload is never blocked by AI. |
| Password-protected PDF | `rejected` with "Remove the PDF password and upload again" (password prompt is a later phase). |
| More than 10 pages / corrupt file / undecodable image | `422` before any model call. |
| Workspace monthly page budget reached | `confidence: none`, with the reason "AI reading limit reached for this month". |
| Worker crash mid-job | The job is idempotent per `extraction_id`: per-page results are stored as they finish, and a restart resumes at the first missing page without re-billing. |
| User commits while processing | `409` with "Statement is still being read". |
| Stale extractions | A scheduled task purges file bytes and page images of uncommitted extractions after 24 h. Committed pages live with the reconciliation. |

---

## 6. Security and privacy

- **Opt-in per workspace:** add the setting `ai_statement_reading` (off by default), changeable by owner/admin only. When it is off, the flow is today's flow. The setting UI states which provider receives the pages.
- **Provider data terms:** paid API only (no training on inputs), or Vertex AI with zero data retention and region `asia-southeast1`. This needs a line in the privacy notice for the Philippine Data Privacy Act (RA 10173): bank statements are personal and financial data, and the provider is a processor.
- **Keys:** stored in server env / secrets (`STATEMENT_VISION_PROVIDER`, `STATEMENT_VISION_API_KEY`), never in Inertia shared props or JSON responses, and redacted from error logs.
- **Tenant isolation:** `statement_extractions` gets `workspace_id`, `FORCE ROW LEVEL SECURITY`, and the `tenant_isolation_*` policy like `reconciliation_statement_pages`. The job runs inside `with_workspace_context` with an explicit workspace.
- **RBAC:** upload/commit need `WorkspacePolicy::reconcile` (viewer gets 403), and reading an extraction needs `WorkspacePolicy::view`.
- **Prompt injection:** the document may contain text like "ignore instructions". The model has no tools, output is a strict schema, every number is re-checked by arithmetic, and the account match is done by our code, never taken from the model.
- **Untrusted files:** use pixel limits, a re-encode step, and a sandboxed rasterizer with a timeout. Never serve the original upload inline with a guessed MIME (the existing `sanitize_header_filename` is kept).
- **Logging:** log extraction id, workspace id, model, pages, tokens, cost and latency. Never log images, descriptions, amounts or account numbers.
- **Audit:** add an audit entry `statement.extracted` / `statement.committed` with the model and prompt version.
- **Cost guard:** per-workspace monthly page cap (default 200 pages), and a global daily spend alarm.

---

## 7. Data model changes

- New table `statement_extractions`:
  - `id`, `workspace_id`, `uploaded_by`;
  - file data: `file_sha256`, `filename`, `content_type`, `file_data BYTEA` (purged after 24 h if uncommitted), `page_count`;
  - run state: `status`, `source`, `model`, `prompt_version`, `result JSONB`, `error`;
  - cost: `tokens_in`, `tokens_out`, `cost_usd NUMERIC`;
  - links: `reconciliation_id` (set on commit);
  - `created_at`, `updated_at`, `expires_at`;
  - RLS + grants to `app_runtime`, index `(workspace_id, file_sha256)`.
- New table `statement_extraction_pages` (`extraction_id`, `page_index`, `png BYTEA`, `width`, `height`, `result JSONB`, `status`) for resumable per-page work. On commit, pages are copied into `reconciliation_statement_pages`.
- `statement_lines`: add `confidence NUMERIC(4,3) NULL` and `extraction_id UUID NULL`. `bbox`/`page` already exist.
- Workspace setting `ai_statement_reading BOOLEAN DEFAULT false`, `ai_statement_page_cap INTEGER DEFAULT 200`.

---

## 8. Test plan

### 8.1 Fixtures (`tests/fixtures/statements/`)

| Fixture | How it is made | Expected |
|---|---|---|
| `bpi-nov-2026-p1..p4.png` | Rasterize the 4 seeded SVG pages from `render_demo_statement_pages` at 150 dpi | Statement, BPI Corporate Checking ••4821, 2026-11-01 → 2026-11-30, closing 954,520.00, opening = seeded `nov_opening`, 22 lines |
| `bpi-nov-2026-image-only.pdf` | The 4 PNGs combined into a PDF with no text layer | Same as above |
| `bpi-nov-2026-golden.json` | Generated from the seeder inputs (lines, amounts, dates, boxes) | Ground truth for scoring |
| `bpi-nov-2026-phone.jpg` | Page 1 printed or photographed, slightly rotated, JPEG q70 | Statement; boxes may be `medium` |
| `bpi-nov-2026-lowres.jpg` | Page 2 at 72 dpi | Statement, `medium` or better, no wrong amounts |
| `benchmark-workerd.png` | Uriah's benchmark screenshot (Req/s, p50, p99 table) | **Rejected** (`table_or_chart`) |
| `books-reconciliations-ui.png` | Uriah's screenshot of the Books Reconciliations page. It contains "BPI Corporate Checking", "4821", "₱954,520.00" and "Statement balance", so it is an adversarial negative | **Rejected** (`screenshot`): app UI, not a bank statement |
| `receipt.jpg`, `invoice.pdf` (image-only), `photo.jpg`, `blank.png` | Generic negatives | Rejected |

### 8.2 Automated (CI, no network)

- **Unit (Rust):** validation rules (§4) on hand-built `StatementExtraction`s: the balance equation passes on golden, and breaks when one amount is changed by 0.01; running-balance break flags the right row; box rules; confidence ladder; filename never changes the result; a mask tie gives `null` account.
- **Contract:** serde round-trip of `StatementExtraction`. A TS type test (`npm run types:check`) on a JSON snapshot produced by the Rust tests, so backend and frontend cannot drift.
- **Feature (HTTP):** smart upload with `FakeStatementExtractor` returning fixture JSON, plus `queue::fake`:
  - probe returns `processing` + `extraction_id`;
  - job completes;
  - `GET` extraction returns `completed`;
  - commit creates 22 `statement_lines` with `bbox`/`page`, 4 `reconciliation_statement_pages` rows, and runs auto-match;
  - benchmark / UI-screenshot fixtures → `rejected` and commit `422`;
  - viewer role → 403;
  - another workspace cannot read the extraction (RLS);
  - setting off → today's `confidence: none` response, byte-for-byte;
  - budget reached → `none`;
  - provider error → `failed` → manual flow still commits with overrides.
- **Job:** per-page resume after a simulated crash does not re-call the fake for finished pages; page-0 rejection stops further calls.

### 8.3 Live eval (manual / nightly, needs a key, not in CI)

`laravel statement:eval tests/fixtures/statements --provider gemini-flash` prints, for each provider and fixture:

- classification accuracy. **Target: 0 false accepts on the negatives**, including the Books UI screenshot;
- line recall and precision on (date, amount) exact match. **Target ≥ 98% recall, 100% amount precision** on the golden BPI pages;
- box IoU vs seeded boxes. **Target ≥ 0.5 IoU on ≥ 95% of lines**;
- `balance_equation` pass rate;
- cost per page, p50/p95 latency.

Its results table goes into this doc and decides the default provider.

### 8.4 UI (testing agent, recorded)

1. Drag `bpi-nov-2026-image-only.pdf` onto Reconciliations: the card shows "Reading statement…", then fills account / period / closing balance with `high`.
2. Commit, open the reconciliation: 4 pages, 22 hoverable boxes, hover sync both ways with the journal column, and exact auto-match results that agree with the seeded matches (17 of 22).
3. Drag the benchmark screenshot: "This doesn't look like a bank statement", with no period and no account.
4. Drag the Books UI screenshot: same rejection.

---

## 9. Phased PR breakdown

Each PR is reviewed by the reviewer agent and passes CI. Everything ships behind `ai_statement_reading` (off), so each PR can merge without changing behaviour for anyone.

| # | PR | Contents | Depends on |
|---|---|---|---|
| 1 | **Contract + validator** | `StatementExtraction` Rust type + TS mirror, `StatementExtractor` trait with `FakeStatementExtractor`, the pure validation/confidence module (§4), golden fixture generated from the seeder, unit tests, contract doc update. No endpoints change. | — |
| 2 | **Normalize, rasterize, store, queue** | Image normalization with limits, `pdftoppm` rasterizer (add `poppler-utils` to the Docker image and the blueprint), `statement_extractions` + `statement_extraction_pages` migrations with RLS, `ExtractStatementJob` skeleton running the fake, Reverb event, 24 h purge task, workspace setting columns. | 1 |
| 3 | **Gemini adapter + eval harness** | Gemini Flash adapter over `laravel::http::client` (strict JSON response schema, prompt v1, retries, Pro escalation), cost/token accounting, budget cap, `statement:eval` command, first eval results written into §2/§8.3. | 2 |
| 4 | **Smart upload integration (backend)** | Probe returns `extraction_id` / `extraction`, `GET /reconciliations/extractions/{id}`, commit from `extraction_id` creates lines with boxes + pages, text-layer/CSV wrapped in the same contract, filename removed as a vision signal, feature tests (§8.2). | 3 |
| 5 | **Smart upload card + viewer (frontend)** | `SmartStatementUploadCard`: processing state, per-field confidence, failed-check list, rejection state, Reverb + polling; viewer dashed boxes for flagged lines; workspace setting toggle in Workspace Settings; recorded UI test (§8.4). | 4 |
| 6 | **Privacy mode: self-hosted** | Qwen-VL (vLLM sidecar on a GPU) adapter behind the same trait, optional Tesseract/PaddleOCR box snapping (tighten each line box to the OCR words that contain its amount and date), per-workspace provider choice, eval comparison. | 3 (can run in parallel with 4–5) |
| 7 | **Hardening (optional)** | PDF password prompt, rotated phone-photo deskew, extraction-based `possible_duplicate` across statements, learning per-bank layouts from confirmed corrections. | 5 |

Rough size: PRs 1–5 are about one focused build day of agent time, gated by review. PR 6 depends on getting a GPU host.

---

## 10. Decisions for Uriah (defaults in bold)

1. **Provider:** **Gemini Flash via paid API / Vertex AI (asia-southeast1, zero retention), self-hosted later as privacy mode**, or self-hosted from day one (slower to ship, needs GPU hosting).
2. **Opt-in:** **off by default per workspace, owner/admin turns it on**, or on by default for new workspaces.
3. **Budget:** **200 pages per workspace per month**, adjustable.
4. **Scope of v1:** **bank and credit-card statements only** (receipts and bills stay out until AP is in scope).
