# AI Inference Layer — Implementation Plan

**Status:** Plan only, for Uriah's approval. Nothing is built yet.

**Ask (Uriah, 2026-12-06):** build our own AI layer for the whole app, since Laravel for Rust has no AI SDK.

- It must support **Anthropic**, **OpenAI**, **any OpenAI-compatible API** (for example a free key from another provider) and **Gemini**.
- Users set up providers themselves, then pick the models they know can do each job:
  - **vision / OCR**;
  - **image generation**;
  - an optional, cheaper **decision model** for classification (e.g. transaction categories).
- Only models set up for a capability are offered for it.
- When a decision model is configured, the app uses it wherever classification happens.

This plan replaces "PR 3: Gemini adapter" in `docs/plans/statement-vision-extraction-plan.md`. Statement extraction becomes the first consumer of this layer.

---

## 1. Summary of current code

**Background.** Books is Laravel for Rust 0.2 + Inertia/React. "AI OCR/Chat/Review Agents" is listed under "Deferred from v1" in `docs/plans/v1-decisions.md`, and there is no AI code in the repo.

**What already exists that the layer reuses**

| Need | Existing piece |
|---|---|
| Outbound HTTP, retries, `Retry-After`, timeouts, SSE streaming, test fakes | `laravel::http::client` (docs `http-client.md`): `.token()`, `.retry(n, Backoff::exponential)`, `.total_timeout()`, `.stream().events()`, `client::fake().with(pattern, json)` |
| Encrypting stored keys | `laravel::crypt::encrypt_string` / `decrypt_string`, already used for webhook signing secrets (`src/webhooks/mod.rs:385`, `src/jobs/mod.rs:88`); key rotation via `APP_PREVIOUS_KEYS` |
| Blocking user-supplied URLs that point inside our network (SSRF) | `verify_delivery_target_ssrf` + `is_blocked_ip` in `src/webhooks/mod.rs` |
| Tenant isolation | Postgres RLS + `with_workspace_context` (`src/tenancy`) |
| Who may configure | `WorkspaceRole::can_manage_settings()` / `WorkspacePolicy::manage_settings` (owner, admin) |
| Settings UI | `Workspaces/Settings.tsx` tabs `general / members / mappings / webhooks / tokens`; webhooks and tokens are the pattern for a secret-bearing tab |
| Background work | Postgres queue (`#[job]`), Reverb broadcasts |

**Prior art.** `hexuria/buwiz-books` `src/lib/ai/` (≈4.6k lines of TypeScript) has the same idea:

- three adapter shapes (Gemini, Anthropic, OpenAI with a `baseURL` swap for compatible endpoints);
- per-org encrypted credentials (`organization_ai_credentials`, with `base_url` only for `openai_compatible`);
- per-task model chains with fallbacks (`chains.ts`, `router-policy.ts`);
- `ai_invocations` telemetry with cost (`pricing.ts`), provider health (`provider-health.ts`), and PII redaction for text tasks (`redact.ts`);
- strict JSON schemas per task (`schemas/`) and a task taxonomy (`types.ts`).

We port the design, not the code. One difference: buwiz hard-codes models (Gemini-first, "OCR is Gemini-only"), while Uriah wants **users to choose**.

---

## 2. Where Books would use AI (probe results)

| # | Where in the app | Code today | Capability | Value |
|---|---|---|---|---|
| 1 | **Smart statement upload**: is it a statement, account, period, balances | `detect_statement_metadata` in `src/accounting/reconciliation_smart.rs` (regex/filename) | Vision | Fixes the benchmark-screenshot false positive |
| 2 | **Statement line boxes** on the 3-column viewer | Only the seeder has `statement_lines.bbox` | Vision | Real uploads get hoverable boxes |
| 3 | **Category for an unmatched statement line** → "Create transaction" | `SuggestedTransactionPrefill` (date, amount, description, reference, account) has **no category** | Decision | Biggest daily saving |
| 4 | **Category per split / line** on Transactions → New (Pay/Receive/Journal) | `PayForm.tsx`, `JournalForm.tsx`; user picks manually | Decision | Same |
| 5 | **Vendor / customer (party) from a description** | `party_id` picked manually; `/parties` | Decision (+ history) | Prefill party, propose new party |
| 6 | **Match assist** for ambiguous reconciliation candidates | `compute_match_suggestions` (deterministic, high/medium/low) | Decision (rerank only) | Better ordering of medium/low candidates; deterministic stays the authority |
| 7 | **BIR tax fields on a category** (`bir_income_category`, `vat_classification`, `default_atc_code`) | `CategoryForm.tsx`, manual | Decision | Fewer tax-mapping mistakes |
| 8 | **CSV column mapping** for statement CSV and category import | `ImportStatementCsvModal.tsx` expects fixed columns; `accounts::import` | Text | Accept any bank's CSV |
| 9 | **Chart of accounts draft** from a business description | `PresetPickerModal.tsx`, `coa.rs` presets | Text | Better first-run setup |
| 10 | **Natural-language transaction** ("Paid Meralco 12,450 from BPI") | — | Text | Later |
| 11 | **Receipts / bill attachments OCR** | Bills deferred from v1 | Vision | Later, with AP |
| 12 | **Image generation** | No feature needs it today. Candidates: workspace logo/avatar, report cover art | Image | Layer supports it; no consumer until one is chosen |

Rule for every consumer: **AI suggests, people post.** No journal is posted, matched or finalized by a model without a user action. Only the existing deterministic exact-match auto-match runs on its own.

---

## 3. Design

### 3.1 Concepts

- **Provider connection** (per workspace): kind + key (+ base URL). Kinds:
  - `openai` (base URL fixed `https://api.openai.com/v1`);
  - `openai_compatible` (any base URL: OpenRouter, Groq, Together, DeepSeek, Mistral, local vLLM/Ollama);
  - `anthropic`;
  - `gemini`;
  - `classifier` (decision-only HTTP endpoint, §3.4).
- **Model** (per connection): a model id the user enabled from the provider's model list, or typed by hand. The user declares its capabilities: `text`, `vision`, `image_generation`, `decision`, `embeddings`.
- **Capability defaults** (per workspace): which enabled model serves each capability, plus an ordered fallback list. Only models declared for that capability can be picked, which is Uriah's rule.
- **Task:** a named use in the app (`statement_extraction`, `statement_line_boxes`, `category_suggest`, `party_resolve`, `match_rerank`, `tax_fields_suggest`, `csv_column_map`, `coa_draft`, …). Each task declares the capability it needs, a versioned prompt, and an output schema. An advanced setting allows a per-task model override.

### 3.2 Setup flow (Settings → new **AI** tab, owner/admin)

1. **Add provider:** pick kind, paste key, and for compatible endpoints also the base URL. The key is encrypted on save and only a mask (`sk-…a9F2`) is ever shown again.
2. **Test connection:** list models.
   - OpenAI / compatible: `GET {base}/models`;
   - Anthropic: `GET /v1/models`;
   - Gemini: `GET /v1beta/models`.

   Failure shows the provider's error class (bad key, unreachable, blocked URL).
3. **Enable models and declare capabilities.**
   - The list is pre-ticked from hints only where the provider exposes them (OpenRouter's `architecture.input_modalities`, Gemini `supportedGenerationMethods`). The user confirms; hints are never trusted silently.
   - Free-text model id for endpoints whose `/models` is missing.
4. **Verify (optional, recommended):**
   - **Vision check:** sends a generated PNG with a random code (e.g. `BOOKS-7319`) and a 3-row table, and passes if the model reads it back.
   - **Decision check:** classifies 3 fixed examples.
   - **Image check:** generates a 64×64 image and confirms bytes come back.

   A verified capability gets a badge. An unverified one still works, since it is the user's call.
5. **Pick defaults per capability** (Vision, Text, Decision, Image generation) and an optional fallback order.
6. Optional **monthly budget** (USD, or a request count for free keys) and an optional price per model for cost tracking. Unknown price → cost shown as "—".

Nothing AI shows in the app until a capability has a default. Features check `ai.capabilities.vision` etc. and keep today's manual/deterministic behaviour otherwise.

### 3.3 Backend module layout (new domain `src/ai/`)

```
src/ai/mod.rs          Ai::for_workspace(ws_id) -> AiClient; run::<T: AiOutput>(task, input) -> AiOutcome<T>
src/ai/tasks.rs        Task registry: name, capability, prompt version, output type
src/ai/request.rs      AiRequest { system, parts: Vec<Part::Text|Part::Image{png}|Part::Pdf}, schema, limits }
src/ai/providers/openai.rs      chat/completions, images/generations, embeddings; also serves openai_compatible
src/ai/providers/anthropic.rs   messages; structured output via forced tool use (input_schema)
src/ai/providers/gemini.rs      generateContent; responseSchema (OpenAPI subset), image output, embedContent
src/ai/providers/classifier.rs  decision-only endpoint (§3.4)
src/ai/schema.rs       JSON Schema from Rust types (schemars), strict-mode post-pass, Gemini subset conversion
src/ai/errors.rs       AiError { Unconfigured, Auth, RateLimited{retry_after}, Timeout, Unreachable, BlockedUrl,
                                 SchemaInvalid, Unsupported, Budget, Provider{status} }
src/ai/usage.rs        ai_invocations writes, budget check
src/models/ai.rs       AiConnection, AiModel, AiCapabilityDefault, AiInvocation (+ policy, factories)
src/http/handlers/ai_connections.rs   index/store/update/destroy + test (sub-resource)
src/http/handlers/ai_models.rs        index/store/update/destroy + verify (sub-resource)
```

Raw HTTP over `laravel::http::client`, no vendor SDKs, because:

- there are no official Rust SDKs;
- one client keeps pooling and hooks shared;
- `client::fake()` gives deterministic tests for every adapter.

The only new crate is `schemars` (widely used) for JSON Schema.

**How each provider shape handles the hard parts**

| | OpenAI / compatible | Anthropic | Gemini |
|---|---|---|---|
| Auth | `Authorization: Bearer` | `x-api-key` + `anthropic-version` | `x-goog-api-key` |
| Images in | `image_url` data URI | `image` block, base64 source | `inline_data` |
| Structured out | `response_format: json_schema, strict`. Falls back to `json_object`, then prompt + parse + validate when a compatible server rejects it (detected at Test connection and stored on the connection) | forced `tool_choice` with `input_schema` | `responseMimeType: application/json` + `responseSchema` |
| Image generation | `POST /images/generations` | not supported (capability hidden) | image-output models via `generateContent` |
| Embeddings | `POST /embeddings` | not supported | `embedContent` |
| Usage | `usage.prompt_tokens/completion_tokens` | `usage.input_tokens/output_tokens` | `usageMetadata` |

Every output is deserialized with serde into the task's Rust type and validated (money as `Decimal` strings, dates, enums limited to known ids). Invalid output gets one repair retry, then falls to the next fallback model, then returns `AiError::SchemaInvalid`.

### 3.4 Decision models (classification)

A decision task returns **one label from a closed list we supply** (category ids, party ids, VAT classes) plus a confidence. Three ways to serve it, all behind the same `decision` capability:

1. **Chat model in decision mode** (works with any provider):
   - enum-constrained schema, `max_tokens` ≈ 20, temperature 0;
   - `logprobs` on the label where supported, used for confidence;
   - a cheap small model is enough.
2. **Dedicated classifier endpoint** (`classifier` kind):
   - `POST {base}` with `{ "inputs": text, "labels": [...] }` → `{ "label", "score" }` or `[{label, score}]`;
   - this is the zero-shot classification shape of Hugging Face Inference / TEI;
   - other request/response shapes are mapped with a small JSON-path config saved on the connection.
3. **History nearest-neighbour (no extra model call per item when cached):**
   - embed a description once (`embeddings` capability) and compare it with the workspace's own confirmed transactions (stored vectors);
   - when the top neighbours agree (≥ 3 of 5 with the same category, similarity ≥ 0.85) we answer without calling a model;
   - otherwise fall back to 1 or 2.

Order per call: **workspace rules / exact history match → nearest-neighbour → decision model → text model (only if no decision model) → no suggestion.**

Confidence shown in the UI:

- `high` ≥ 0.85, `medium` 0.6–0.85;
- below 0.6 no suggestion is shown;
- suggestions keep a one-line "why" (e.g. "Same as 6 earlier Meralco payments").

### 3.5 Shared contract (backend ↔ frontend)

```ts
// Inertia shared prop, from HandleInertiaRequests (no keys, no URLs)
export interface AiCapabilities {
    text: boolean; vision: boolean; decision: boolean; image_generation: boolean; embeddings: boolean;
}

export interface AiSuggestion<T> {
    value: T;                                   // e.g. { account_id }, { party_id }
    confidence: 'high' | 'medium';
    source: 'rule' | 'history' | 'decision_model' | 'text_model' | 'vision_model';
    reason: string;                             // shown under the field
    model_label: string | null;                 // "OpenRouter · qwen-2.5-7b" for transparency
    invocation_id: string | null;               // links feedback to the call
}
```

- `SuggestedTransactionPrefill` gains `category_suggestion?: AiSuggestion<{ account_id }>` and `party_suggestion?: AiSuggestion<{ party_id }>`.
- The Transactions form calls `POST /w/{slug}/ai/suggestions` with `{ task, input }`. This is a resource-style endpoint, rate-limited per workspace.
- Accepting or changing a suggestion records feedback (`ai_feedback`). That feeds the history index (§3.4 path 3) and a per-task accuracy figure on the AI tab.

### 3.6 Data model (all tables `workspace_id` + `FORCE ROW LEVEL SECURITY`, `tenant_isolation_*` policy)

| Table | Columns (main) |
|---|---|
| `ai_connections` | id, workspace_id, kind, label, base_url NULL, api_key_encrypted, key_mask, supports_json_schema, classifier_mapping JSONB NULL, status (`ok/invalid/unreachable`), last_tested_at, created_by, revoked_at |
| `ai_models` | id, workspace_id, connection_id, model_id, display_name, capabilities TEXT[], verified_capabilities TEXT[], input_price_per_mtok NULL, output_price_per_mtok NULL, image_price NULL, enabled |
| `ai_capability_defaults` | workspace_id, capability, model_ids UUID[] (ordered: primary then fallbacks), UNIQUE(workspace_id, capability) |
| `ai_task_overrides` | workspace_id, task, model_ids UUID[] |
| `ai_invocations` | id, workspace_id, user_id NULL, task, capability, connection_id, model_id, status, error_class, tokens_in, tokens_out, cost_usd NULL, latency_ms, created_at (no prompt or output stored) |
| `ai_feedback` | id, workspace_id, invocation_id NULL, task, subject_type, subject_id, suggested JSONB, accepted BOOL, final JSONB |
| `ai_history_vectors` | workspace_id, subject_type, subject_id, text_hash, embedding REAL[] (or pgvector if we add it later), label JSONB |
| `workspaces` | + `ai_monthly_budget_usd NUMERIC NULL`, `ai_monthly_request_cap INT NULL` |

---

## 4. Affected files

- **New:**
  - `src/ai/**`, `src/models/ai.rs`;
  - `src/http/handlers/ai_connections.rs`, `ai_models.rs`, `ai_suggestions.rs`;
  - migrations `database/migrations/2026_12_1x_*_ai_*.rs`;
  - `resources/js/components/settings/AiSettingsTab.tsx` (+ add/verify modals);
  - `resources/js/types/ai.ts`;
  - `tests/ai_*.rs`.
- **Changed:**
  - `Cargo.toml` (+`schemars`);
  - `src/routes/web.rs` (AI routes under `/w/{slug}`);
  - `src/http/middleware` `HandleInertiaRequests` (shared `ai` prop);
  - `src/http/handlers/workspaces.rs` (`settings` tab `ai`);
  - `resources/js/pages/Workspaces/Settings.tsx` (`SettingsTab` + `'ai'`);
  - `src/models/workspace.rs` (budget columns);
  - `src/webhooks/mod.rs` (move the SSRF check to a shared spot, e.g. `src/http/outbound.rs`, so AI and webhooks share it);
  - consumers: `src/accounting/reconciliation_smart.rs` (prefill suggestions), `src/http/handlers/reconciliations.rs` (vision extraction per the statement plan), `resources/js/components/transactions/PayForm.tsx` / `JournalForm.tsx`, `resources/js/components/reconciliations/*`, `resources/js/components/accounts/CategoryForm.tsx`;
  - `docs/plans/v1-decisions.md`: move AI from "Deferred" to "In scope (BYOK, opt-in)".
- **Seeder:** demo workspace gets **no** connection (no keys in seed). A fake provider is used in tests only.

---

## 5. Edge cases and hotspots

- **OpenAI-compatible differences:**
  - many servers ignore `json_schema` or reject `strict`;
  - some have no `/models`;
  - some return `usage` as null;
  - some put images behind different fields.

  Handled by capability detection at Test connection, the parse-and-validate fallback, and a manual model id.
- **Base URL safety:** user URLs must pass the SSRF check (no private, link-local or metadata IPs) on save **and** on every call (DNS rebinding). `http://localhost` is allowed only when `APP_ENV=local`, so Ollama works in dev.
- **Key handling:**
  - keys are encrypted at rest, decrypted only inside the adapter call;
  - they are scrubbed from error messages (replace the key with `***` as buwiz does) and never put in Inertia props, logs, or `ai_invocations`;
  - a key that fails auth marks the connection `invalid` and shows a banner on the AI tab.
- **Rate limits / free keys:**
  - honour `Retry-After` (client does this);
  - jobs release back to the queue instead of failing;
  - interactive suggestions time out at 8 s and simply show nothing.
- **Money correctness:** models return amounts as strings and we parse them with `Decimal`, never `f64`. A model can never create a category or account id: labels are validated against the workspace's ids.
- **Wrong capability claims:** if a user marks a text-only model as vision, the first vision call fails with `Unsupported`/garbage. The schema check catches it, the model gets a "vision failed" warning, and we fall back. The Verify step prevents most of this.
- **Prompt injection** from statement text or descriptions: no tools are given to models, outputs are closed schemas, and labels come only from our lists.
- **Data leaving the workspace:** the provider and model are chosen by the workspace owner. The AI tab states plainly that statement images and transaction descriptions are sent to that provider. For text tasks, account/card numbers are masked before sending (port `redact.ts`). Vision tasks cannot be redacted, which the UI says.
- **Budget race:** the budget check plus the invocation insert happen in one transaction with `SELECT … FOR UPDATE` on a per-workspace usage row, so parallel jobs can't overshoot by much.
- **Backwards compatibility:** with nothing configured, every endpoint and page behaves exactly as today. Feature tests assert this.
- **Deleting a model in use:** blocked with a 409 listing the capabilities and tasks using it, or the user picks a replacement.

---

## 6. Key considerations

- Follow Books patterns:
  - resource-style sub-resource handlers (`ai_connections`, `ai_models`, `ai_suggestions`);
  - model + policy + factory in one file;
  - `with_workspace_context` in jobs;
  - no repository/manager layers beyond the `AiClient` and adapter boundary.
- One shared outbound client: AI timeouts are set per call (`.timeout()`, `.total_timeout()`), and long vision calls run in queued jobs, not in the request.
- Determinism stays the authority for accounting: exact auto-match, period locks and balance checks never depend on a model.
- Performance:
  - decision suggestions for a reconciliation are computed in one batched job (≤ 50 lines per call, closed label list) when the reconciliation opens, cached by `(text_hash, labels_version)`, and pushed via Reverb;
  - a form field asks on blur, debounced.

---

## 7. Suggested approach — phased PRs

Each PR goes through the reviewer agent, with CI green. Everything is inert until a workspace configures a provider.

| # | PR | Contents | Tests |
|---|---|---|---|
| 1 | **AI data model + secrets** | Migrations for §3.6 with RLS, `src/models/ai.rs`, encrypt/mask, shared SSRF guard moved to `src/http/outbound.rs`, `ai` Inertia prop (all false) | RLS cross-workspace, key never serialized, SSRF rejects private IPs |
| 2 | **Core + adapters (text, vision, structured output)** | `src/ai/` request/response types, schema helper (`schemars`), OpenAI + compatible, Anthropic, Gemini adapters, model listing, error classes, fallback chain, `ai_invocations` + budget | `client::fake()` fixtures per provider: JSON schema path, compatible fallback path, 401/429/timeout, schema-invalid → repair → fallback |
| 3 | **Settings → AI tab** | Handlers for connections/models/defaults, Test connection, Verify vision/decision, capability defaults with "only declared models" rule, budget fields; React tab + modals | Feature tests (owner/admin only, bookkeeper 403); UI recorded by testing agent |
| 4 | **Decision capability + first consumer** | Decision mode for chat models, `classifier` adapter, history embeddings + nearest-neighbour, `POST /ai/suggestions`, category + party suggestion on unmatched statement lines and on Transactions → New, feedback capture | Fake classifier; labels outside the list rejected; no suggestion below 0.6; nothing configured = unchanged response |
| 5 | **Vision consumer: statement extraction** | `docs/plans/statement-vision-extraction-plan.md` PRs 2, 4 and 5, now using this layer's `vision` capability | As in that plan (BPI 4-page fixture, benchmark and UI screenshots rejected) |
| 6 | **Image generation** | OpenAI images + Gemini image output adapters, Verify image check; no app consumer until Uriah picks one | Fakes only |
| 7 | **More consumers** | Match rerank (medium/low only), BIR tax-field suggestions, CSV column mapping, COA draft | Per consumer |
| 8 | **Usage page** | Per task/model calls, cost, failures, suggestion acceptance rate on the AI tab | Feature test |

PRs 1–4 are the foundation and come first. PR 5 can start right after PR 2 (it only needs `vision`).

---

## 8. Open questions

1. **"jev" decision model:** I couldn't identify "jev". The plan supports any chat model in decision mode, a Hugging Face–style zero-shot classifier endpoint, and embeddings-based history matching. If "jev" has its own API shape, a link to its docs lets PR 4 add it as a named preset.
2. **Who configures:** per **workspace** (owner/admin) is assumed, which matches roles and budgets. Should there also be an optional app-wide default key (from env) for workspaces that haven't set one up? Default: **no**, users bring their own.
3. **Image generation use:** the layer will support it, but which feature should use it first? Workspace logo, report covers, or nothing for now? Default: **nothing until asked**.
4. **pgvector:** start with `REAL[]` and in-Rust cosine over the workspace's few thousand rows (fine at Books' scale), and add pgvector only if a workspace exceeds ~50k labelled rows. Default: **no pgvector yet**.

---

## 9. Confidence

- **Overall:** medium-high. The provider APIs, the existing Books pieces (HTTP client, crypt, SSRF guard, RLS, settings tabs) and the buwiz design are all verified.
- **Reviewed:**
  - Books: all AI touch points listed in §2, the reconciliation smart module, the settings and workspace policy, webhooks crypto/SSRF, and the framework HTTP client and encryption docs;
  - buwiz: the `src/lib/ai/` architecture.
- **Not verified:**
  - Exact quirks of each OpenAI-compatible host are discovered at Test connection rather than listed here.
- **My own choices:**
  - workspace-level config;
  - three decision paths;
  - `schemars`;
  - no vendor SDKs;
  - suggestion thresholds 0.85 / 0.6;
  - batching sizes.
