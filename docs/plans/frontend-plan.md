# Books — Frontend v1 UI/UX & Inertia React Port Plan

**Target Stack:** Laravel for Rust (`laravel-rust` 0.2.0) + Inertia React (`@inertiajs/react` 3.8 + React 19 + Vite Plus + Tailwind CSS 4)  
**Reference Repo:** `hexuria/buwiz-books` (audited at `/home/ubuntu/repos/buwiz-books`)  
**Role:** Agent 2 (Frontend Inertia/React Engineer)

---

## 1. Design System & Styling Foundation (Port Verbatim)

All design tokens, dark-mode overrides, responsive safe areas, horizontal scroll shadows, tabular numeric alignment, and touch-target accessibility utilities in `src/styles.css` (316 lines) should be ported **verbatim** into the new Tailwind 4 CSS entrypoint (`resources/css/app.css`):

- **Theme tokens (`@theme` + `.dark`):**
  - Brand primary green scale (`--color-primary: #22c55e`, `--color-primary-hover: #16a34a`, `50–900`).
  - App chrome gradients & accents: `--color-app-header-teal: #2a9d8f`, green gradient headers (`from-[#1a6b3c] to-[#27ae60] dark:from-[#145a30] dark:to-[#1e8c4c]`), `--color-app-card: #f5f6f9` / `#1e293b`, `--color-app-bg-start/end`.
  - Account type semantic colors: Asset `#14b8a6`, Liability `#fb923c`, Equity `#a855f7`, Revenue `#3b82f6`, Expense `#f87171`.
  - Accounting debit/credit colors: `--color-debit: #22c55e`, `--color-credit: #ef4444`.
  - Fonts: `--font-sans: "Inter", ...`, `--font-mono: "JetBrains Mono", ...`.
  - Important Tailwind 4 note (preserved from `src/styles.css`): keep custom spacing tokens prefixed `--app-spacing-*` (never `--spacing-*`) so `max-w-sm` etc. are not overridden.
- **Utility classes to preserve verbatim:**
  - `.tabular-figures` (`font-variant-numeric: tabular-nums`) on all monetary columns and totals.
  - `.scroll-x` / `.scroll-x-shadow` (CSS-only scroll fade affordance for wide accounting tables).
  - `.touch-target` (44px hit area) and `@media (hover: none)` hover-reveal overrides for touch devices.
  - `.pt-safe` / `.pb-safe` / `.pb-safe-3` (iOS safe areas), `.thin-scrollbar`, `.no-scrollbar`, `.app-page-bg`, `.app-spinner`.
- **Icons:** Port `@phosphor-icons/react` / `lucide-react` and custom SVG account icons (`src/components/accounts/icons.ts`, `src/components/ui/icons.tsx`).
- **Pre-hydration theme script:** Keep the inline `<script>` in the root Blade/HTML template reading `localStorage.getItem("books-theme")` to avoid dark-mode flash before React mounts.

---

## 2. v1 Scope: Screen & Component Inventory

### 2.1 In-Scope v1 Screens (Core Accounting & Multi-Workspace Tenancy)

| v1 Screen / Route | Reference Route(s) in `buwiz-books` | Source Components to Port | Port Effort |
|---|---|---|---|
| **Auth & Onboarding**<br>`/login`, `/onboarding`, `/workspaces/create`, `/workspaces/join` | `src/routes/login.tsx`<br>`src/routes/onboarding.tsx`<br>`src/routes/create-organization.tsx`<br>`src/routes/organizations.join.tsx` | `src/components/auth/AuthStyles.css`, inline OTP/password form, workspace creation wizard, invite acceptance flow | **Adapt** (replace Better Auth client with Inertia `useForm` POST to Laravel Rust auth/invite controllers) |
| **App Shell & Workspace Switcher**<br>(Persistent Inertia Layout) | `src/routes/__root.tsx` | `src/components/AppSidebar.tsx` (trimmed to v1 nav), `src/components/OrganizationSwitcher.tsx`, `src/components/SidebarContext.tsx`, `src/components/ThemeContext.tsx`, `src/components/ui/Toast.tsx`, `src/components/error/AppErrorBoundary.tsx` | **Adapt** (`Link`/`usePage` from `@inertiajs/react`; switcher posts to `/workspaces/{id}/switch` with Inertia `router.post`) |
| **Overview Dashboard**<br>`/` | `src/routes/index.tsx` | KPI StatCards (Cash on hand, MTD Net Income, Rev/Exp, Unreconciled count — replacing AR/AP invoice/bill cards for v1) + Recent Transactions feed | **Adapt** (read directly from Inertia page props) |
| **Transaction Ledger & General Ledger**<br>`/transactions` | `src/routes/transactions.tsx` | `src/components/ledger/LedgerHeader.tsx` (View/Edit pill toggle, maximize, COA sidebar toggle)<br>`AccountSidebar.tsx` (collapsible COA tree + live balances + multi-check)<br>`AccountSummaryCard.tsx`, `DateRangeNavigator.tsx`, `LedgerSearchBar.tsx`, `LedgerFilters.tsx`<br>`LedgerRow.tsx` (11-column CSS grid `LEDGER_GRID_COLS` + mobile card mode + inline edit comboboxes)<br>`AccountGroupedList.tsx` (General Ledger grouped-by-account view)<br>`BalancesView.tsx`, `InlineEditBar.tsx`, `BatchActionBar.tsx`, `MatchConfirmModal.tsx`, `ManageCloseModal.tsx`<br>`src/components/transactions/ImportBankTransactionsModal.tsx`, `ImportJournalEntriesModal.tsx`<br>`src/components/smart-date-filter/*` | **UI Verbatim / Data Adapted** (URL query state via `router.get(..., { preserveState: true, replace: true })`; inline/batch mutations via Inertia `router.post`/`patch` or JSON endpoints) |
| **Create New Transaction / Journal Entry**<br>`/transactions/new` (sidebarless) | `src/routes/transactions_.new.tsx` | `src/components/transactions/forms/JournalForm.tsx` (multi-line debit/credit, desktop/tablet/mobile layouts, copy/add-after/remove line)<br>`PayForm.tsx` (Pay In / Pay Out with split expense/income lines)<br>`TransferForm.tsx` (From → To transfer)<br>`CategoryPartyCombobox.tsx`<br>`src/components/transactions/shared/{types,constants,helpers,MultiAvatar,formatPartyNames}.*`<br>`src/components/accounts/NewCategoryModal.tsx` (inline "+ Create category" without leaving entry)<br>`src/components/transactions/AttachmentsPanel.tsx` (optional v1 attachment staging) | **UI Verbatim / Data Adapted** (submit via Inertia `useForm` / JSON with `idempotencyKey`; Save & Close, Save, Save & New, Save as Draft) |
| **Transaction / Journal Detail & Edit**<br>`/transactions/:id` | `src/routes/transactions_.$transactionId.tsx` | Reuses `JournalForm`, `PayForm`, `TransferForm` in `readOnly` (View) or Edit mode; right sidebar (Activity Log, Comments via `CommentThread.tsx`, Party Insights); Void / Delete / Unmatch / Period-lock guardrails | **UI Verbatim / Data Adapted** |
| **Chart of Accounts & Categories**<br>`/accounts` | `src/routes/accounts.tsx` | `src/components/accounts/CategoryManagerLayout.tsx`<br>`CategoryTree.tsx`, `CategoryRow.tsx`, `CategoryDetail.tsx`, `CategoryForm.tsx`<br>`NewCategoryForm.tsx`, `NewCategoryModal.tsx`, `DeleteCategoryModal.tsx`<br>`FilterPanel.tsx`, `StatusFilterPopover.tsx`, `PresetPickerModal.tsx`, `ImportCategoriesModal.tsx`, `icons.ts` | **UI Verbatim / Data Adapted** (remove AI Customize modal in v1 unless requested; keep Preset Picker for empty-chart onboarding) |
| **Reconciliation Overview & Workspace**<br>`/reconciliations`<br>`/reconciliations/:id` (sidebarless) | `src/routes/reconciliations.tsx`<br>`src/routes/reconciliations_.$reconciliationId.tsx` | Overview: green gradient header, `SmartDateFilter`, 4 summary stat tiles (No Activity, Not Started, Drafts, Finalized), 12-month bank account matrix + Start Manually modal.<br>Detail (3-column): Left statement/CSV/PDF viewer (`ReconciliationDocumentViewer.tsx`), Center (`ReconSummary.tsx`, `ReconciliationSearchBar.tsx`, `StatementLinesList.tsx`, `LedgerTransactionsList.tsx` with bidirectional hover-linking & inline edit), Right (`ReconciliationSidebar.tsx`), `ReconfigureModal.tsx`, `RemoveStatementModal.tsx`, `ConfirmModal.tsx` | **UI Verbatim / Data Adapted** (v1 supports manual & CSV statement import + matching + finalize; AI OCR progress polling `OcrProgress.tsx` deferred/gated) |
| **Core Financial Reports**<br>`/financials` | `src/routes/financials.tsx` | Tabbed report shell with `SmartDateFilter`, Prev/Next period steppers, Comparison mode toggle (Previous Period / YoY), CSV & Print/PDF export:<br>- **Trial Balance** (`TrialBalanceView`)<br>- **Profit & Loss** (`ProfitLossView`)<br>- **Balance Sheet** (`BalanceSheetView`)<br>- **General Ledger** (new dedicated tab or deep-link to `/transactions` grouped-by-account printable/exportable report)<br>- *(Cash Flow tab optional/easy port since `CashFlowView` is already in `financials.tsx`)* | **UI Verbatim / Data Adapted** (remove Enterprise Business Groups portfolio mode and AP/AR Aging tabs tied to deferred Bills/Invoices) |
| **Workspace Settings, Team Invites & Roles**<br>`/workspaces/:id/settings` (sidebarless) | `src/routes/organization.$orgId.settings.tsx` | Linear-style settings layout:<br>- **General** (Workspace name, slug, base currency, fiscal year end, closed-through date)<br>- **Members & Invites** (`MembersSection`: list members, role dropdown `owner` / `admin` / `member`, invite by email + copyable invite link, revoke pending invite, remove member)<br>- **Category Mappings** (`src/components/shared/CategoryMappingSettings.tsx`, optional in settings) | **Adapt** (strip AI Credentials, Email/Resend, and PH Tax sections for v1) |
| **Core Supporting Entities (Lightweight v1)**<br>`/parties`, `/dimensions` (or inline create) | `src/components/parties/*`<br>`src/components/dimensions/DimensionListPage.tsx` | Minimal Parties directory (Vendors/Customers/Banks/Other) + Departments/Locations needed for transaction tagging and Bank Accounts linked to COA | **Trimmed Port** (needed so bookkeepers can manage counterparties & bank accounts) |

### 2.2 Shared UI Primitives (Port Nearly Verbatim)

Located in `src/components/ui/` and `src/hooks/`:
- **Port verbatim (zero router/TanStack dependency):**
  - `Combobox.tsx` (portalled to `document.body`, viewport collision flipping, keyboard Arrow/Enter/Escape nav, `+ Create new ...` inline action, suggestions section)
  - `MultiCheckboxCombobox.tsx`, `CustomSelect.tsx`, `DayPicker.tsx`, `Modal.tsx`, `ConfirmModal.tsx`, `DataTable.tsx`, `EmptyState.tsx`, `Actions.tsx`, `Toast.tsx`, `PullToRefresh.tsx`
  - `src/components/smart-date-filter/{SmartDateFilter.tsx,presets.ts,types.ts}`
  - `src/hooks/{useBreakpoint.ts,useMediaQuery.ts,useDebouncedValue.ts,useOverlayBehavior.ts}`
- **Replace / rewrite for Inertia:**
  - `useActiveOrganization.ts` → read `usePage<SharedProps>().props.workspace`
  - `useTransactionFilters.ts` → read from Inertia `props.filters` and update via `router.get('/transactions', params, { preserveState: true, preserveScroll: true, replace: true })`
  - `useTransactionQueries.ts` → initial data from Inertia page props + targeted `router.reload({ only: [...] })` or lightweight JSON fetch for infinite "Load More" pagination
  - `useInlineEditing.ts` & `useBatchActions.ts` → send batch PATCH/DELETE via Inertia `router.patch`/`router.delete` (or JSON `fetch` + `router.reload({ only: ['transactions', 'grouped', 'accountBalances'] })`)
  - `useReconciliationData.ts` & `useReconciliationMutations.ts` → read from Inertia props + JSON endpoints for fast line-by-line match/unmatch/clear without full-page jitter
  - `useTransactionAccounts.ts` → Inertia shared or page-level `accounts` prop (cached in Inertia partial reloads)

### 2.3 Explicitly Deferred from v1 (Do Not Port Yet)

| Deferred Domain | Reference Files in `buwiz-books` | Reason |
|---|---|---|
| **Invoicing (AR)** | `src/routes/invoices*.tsx`, `src/components/invoices/*`, `src/routes/api/-invoices.ts`, `-public-invoice.ts` | Explicitly deferred by user |
| **Bills (AP)** | `src/routes/bills*.tsx`, `src/components/bills/*`, `src/routes/api/-bills.ts` | Explicitly deferred by user |
| **Payroll** | `src/routes/payroll*.tsx`, `src/components/payroll/*`, `src/routes/api/-payroll-*.ts` | Explicitly deferred by user |
| **PH Tax / BIR Compliance** | `src/routes/tax.*.tsx`, `src/components/PhTaxGate.tsx`, `src/components/tax/*` | Out of v1 core accounting scope |
| **AI Chat / OCR / Review Agents / Proposals** | `src/routes/inbox.tsx`, `src/routes/review-agents.tsx`, `src/routes/ai-proposals.tsx`, `src/components/ai/*`, `src/components/transactions/AIChatPanel.tsx` | Defer AI pipelines to post-v1 |
| **Enterprise Business Groups** | `src/routes/business-groups.tsx`, `src/components/business-groups/*` | Defer enterprise multi-entity consolidation |
| **Documents Vault & Payment Connections** | `src/routes/documents*.tsx`, `src/routes/organization.$orgId.connections.tsx` | Defer standalone vault & Stripe/Plaid connections |

---

## 3. Inertia Page & Prop Contracts (Contract with Agent 1 — Rust Backend)

### 3.1 Shared Props (Sent on Every Authenticated Inertia Response)

```ts
export interface SharedProps {
  auth: {
    user: { id: string; name: string; email: string } | null;
  };
  workspace: {
    id: string;
    name: string;
    slug: string;
    currency: string;           // e.g. "USD", "PHP"
    role: "owner" | "admin" | "member";
    closedThrough: string | null; // YYYY-MM-DD
    hasAccounts: boolean;       // triggers empty-COA nudge to /accounts
  } | null;
  workspaces: Array<{           // for OrganizationSwitcher (1 login, N workspaces)
    id: string;
    name: string;
    slug: string;
    role: "owner" | "admin" | "member";
  }>;
  flash: {
    success?: string;
    error?: string;
  };
  realtime: {
    channel: string;            // e.g. "private-workspace.{workspaceId}" or SSE URL "/workspaces/{id}/events"
    transport: "reverb" | "sse";
  };
}
```

### 3.2 Per-Page Inertia Components & Prop Contracts

| Route | Inertia Component | Initial Page Props | Mutations / JSON Endpoints |
|---|---|---|---|
| `GET /` | `Dashboard/Index` | `summary: { cash, mtdRevenue, mtdExpenses, mtdNetIncome, unreconciledCount, recentTransactions[] }` | — |
| `GET /transactions` | `Transactions/Index` | `filters` (URL-synced), `accountTree[]`, `flatAccounts[]`, `accountBalances[]`, `transactions[]` (or `grouped[]` by account), `parties[]`, `departments[]`, `locations[]`, `closedThrough` | `PATCH /transactions/batch` (inline/batch edit), `DELETE /transactions/batch`, `POST /transactions/match`, `POST /transactions/close-period`, `POST /transactions/import-csv`, `GET /transactions/export.csv`, `GET /api/transactions/more` (JSON pagination) |
| `GET /transactions/new` | `Transactions/New` | `accounts[]`, `parties[]`, `departments[]`, `locations[]`, `defaults` (from query params e.g. `type`, `date`, `amount`, `reconId`) | `POST /transactions` (with `idempotencyKey`, supports `journal \| pay_in \| pay_out \| transfer`, status `posted \| draft`), `POST /api/accounts` (inline "+ Create category"), `POST /api/parties` (inline "+ Create party") |
| `GET /transactions/:id` | `Transactions/Show` | `transaction` (header + `lines[]` + `isLocked`), `accounts[]`, `parties[]`, `departments[]`, `locations[]`, `activityLogs[]`, `comments[]` | `PUT /transactions/:id`, `POST /transactions/:id/void`, `DELETE /transactions/:id`, `POST /transactions/:id/comments` |
| `GET /accounts` | `Accounts/Index` | `accounts[]` (tree), `filters`, `selectedAccount` (optional detail), `availableSubtypes[]`, `presets[]` | `POST /accounts`, `PUT /accounts/:id`, `DELETE /accounts/:id`, `POST /accounts/apply-preset`, `POST /accounts/import` |
| `GET /reconciliations` | `Reconciliations/Index` | `dateFrom`, `dateTo`, `summaryCounts`, `bankAccounts[]` (with 12-month status cells) | `POST /reconciliations` (start manually) |
| `GET /reconciliations/:id` | `Reconciliations/Show` | `reconciliation` (statement header, balances, status), `statementLines[]`, `ledgerTransactions[]`, `accounts[]`, `parties[]`, `activityLogs[]` | `POST /api/reconciliations/:id/match`, `POST /api/reconciliations/:id/unmatch`, `POST /api/reconciliations/:id/toggle-clear`, `POST /reconciliations/:id/import-statement`, `POST /reconciliations/:id/finalize`, `POST /reconciliations/:id/reopen` |
| `GET /financials` | `Financials/Index` | `tab` (`trial-balance \| profit-loss \| balance-sheet \| general-ledger \| cash-flow`), `dateFrom`, `dateTo`, `compare`, `reportData` (typed per active tab) | `GET /financials/export.csv?tab=...&dateFrom=...&dateTo=...` |
| `GET /workspaces/:id/settings` | `Workspaces/Settings` | `workspace`, `members[]`, `invitations[]`, `section` | `PUT /workspaces/:id`, `POST /workspaces/:id/invitations`, `DELETE /workspaces/:id/invitations/:invId`, `PATCH /workspaces/:id/members/:memberId`, `DELETE /workspaces/:id/members/:memberId` |
| `POST /workspaces/:id/switch` | *(redirect)* | Switches active workspace in session cookie/DB, redirects to `/` (or current path if valid) with fresh shared props | — |

> **Money invariant:** All monetary amounts serialized across Inertia props and JSON endpoints must be **decimal strings** (e.g., `"1250.50"`) or integer minor units (`cents: number`). Client-side arithmetic (debit/credit totals, running balances, reconciliation difference) uses an integer minor-unit helper (`moneyToCents` / `centsToMoney`, ported from `src/lib/money.ts`) — never floating-point addition.

---

## 4. Real-Time Updates Subscription UX

Accounting teams often have two bookkeepers or an accountant + reviewer working in the same workspace simultaneously.

### 4.1 Client Hook: `useWorkspaceRealtime()`
Mounted once in the authenticated `AppLayout` (wrapping `AppSidebar`):
- Connects to the workspace's live channel via **Reverb/WebSocket** (or **SSE `EventSource`** fallback if Agent 1 ships SSE first — abstracted behind one hook).
- Automatically disconnects and re-subscribes when `workspace.id` changes on workspace switch.
- **Events subscribed:**
  - `transaction.created`, `transaction.updated`, `transaction.deleted`, `transaction.voided`
  - `account.created`, `account.updated`, `account.deleted`
  - `reconciliation.updated`, `reconciliation.finalized`
  - `workspace.period_closed`, `workspace.member_updated`

### 4.2 Non-Disruptive UX Behavior
- **Read views (Ledger in View mode, Dashboard, Reports, COA tree, Reconciliation Overview):**
  - Debounced (`300ms`) partial Inertia reload: `router.reload({ only: [...] })` scoped to the current page's relevant props (e.g. `['transactions', 'accountBalances']` on `/transactions`), preserving scroll position and open filters.
  - Subtle animated green "Live" dot in the sidebar/header + brief row highlight flash (`bg-emerald-50 dark:bg-emerald-950/30 transition-colors`) on newly added/updated rows.
- **Active Edit / Form views (Ledger in Edit mode with unsaved `pendingEdits`, `/transactions/new`, `/transactions/:id` in Edit mode):**
  - **Never clobber unsaved form inputs.** Instead, show a compact, non-blocking top banner: *"Ledger updated by [User] — Refresh"* (or auto-refresh only reference lists like `accounts`/`parties` if a new category was added by a teammate).
- **Connection resilience:**
  - If connection drops, show a subtle amber "Reconnecting…" indicator and trigger one catch-up `router.reload()` upon reconnect.

---

## 5. Day-to-Day Bookkeeper & Accountant UX Polish

Preserving what `buwiz-books` already nails while sharpening the highest-frequency bookkeeping workflows:

1. **Fast Transaction & Journal Entry (`/transactions/new`):**
   - Preserve the 4-tab sidebar (`Journal`, `Pay Out`, `Pay In`, `Transfer`) + green gradient header + `MultiAvatar` + split Save button (`Save & Close` / `Save` / `Save & New` / `Save as Draft`).
   - **Real-time Debit = Credit Balance Indicator:** Upgrade the bottom totals bar to show exact `Difference: $X.XX` (in red with a quick **"Auto-balance last line"** button when out of balance, and green checkmark + **"Balanced"** when `debitCents === creditCents && debitCents > 0`).
   - **Split Lines & Duplicate Line:** Keep per-line `Add line after`, `Duplicate line`, and `Delete line` controls; auto-focus the new line's Account/Category combobox on add.
   - **Inline Category/Party Creation:** Keep `Combobox` `onCreate` + `NewCategoryModal` so bookkeepers never lose a half-typed journal entry when creating a missing account.
2. **Inline Categorization & Batch Triage (`/transactions`):**
   - Preserve the **View / Edit** pill toggle in `LedgerHeader`.
   - In **Edit** mode, Party, Category, Department, and Location cells turn into portalled `Combobox` dropdowns; pending changes stage in `InlineEditBar` (*"Editing N transactions… Cancel / Apply N"*) and checkboxes stage in `BatchActionBar` (bulk categorize, match duplicates, delete).
   - **Running Balance & Account-Grouped GL:** Clicking an account in `AccountSidebar` filters the ledger and shows running balance + `AccountSummaryCard`; "All Accounts" shows `AccountGroupedList` (collapsible General Ledger by account).
3. **Keyboard Navigation (Bookkeeper Speed):**
   - Global shortcuts (disabled when typing in inputs):
     - `N` → New Transaction (`/transactions/new`)
     - `/` → Focus Ledger/COA search bar
     - `E` → Toggle View/Edit mode on Ledger or Transaction Detail
     - `Escape` → Close active modal/drawer, cancel reconcile target mode, or exit Edit mode (with confirmation if dirty)
   - Form shortcuts inside `/transactions/new` & Edit mode:
     - `Ctrl/Cmd + Enter` → Save & Close
     - `Ctrl/Cmd + Shift + Enter` → Save & New
     - `Alt + Down` (or `Tab` from last line's Credit field) → Append a new journal line
     - Full `ArrowUp` / `ArrowDown` / `Enter` / `Escape` inside `Combobox` (already built in `Combobox.tsx`).
4. **Workspace Switching & Role-Aware UI:**
   - `OrganizationSwitcher` in `AppSidebar` shows all workspaces for the logged-in user with instant search filter, active check indicator, and `+ Create Workspace`.
   - Switching workspaces calls `POST /workspaces/{id}/switch`, clears any local component state, re-subscribes the real-time channel, and lands cleanly in the new workspace.
   - Role gating (`owner` / `admin` / `member`): hide/disable Period Close, Workspace Settings, Member Invites, and Destructive Deletes for `member` role (mirroring backend authorization).

---

## 6. Ordered Port Sequence & UI Verification Plan

Each milestone ends with `bun run check` / `tsc --noEmit` + **screenshot/video proof** captured from the running Vite + Laravel Rust app before advancing:

| Milestone | Scope | Verification Proof (Screenshot / Video) |
|---|---|---|
| **M1 — Foundation, Shell & Tenancy** | `app.css` tokens, `ThemeContext`, `SidebarContext`, `Toast`, `AppSidebar` (v1 nav), `OrganizationSwitcher`, `Auth/Login`, `Workspaces/Create`, `Workspaces/Join`, `Workspaces/Settings` (General + Members/Invites/Roles) | Screenshot: Light & Dark shell, Workspace Switcher dropdown switching between 2 workspaces, Members invite & role change UI |
| **M2 — Shared UI Primitives & Chart of Accounts** | `Combobox`, `MultiCheckboxCombobox`, `DayPicker`, `Modal`, `ConfirmModal`, `SmartDateFilter`; `Accounts/Index` (`CategoryManagerLayout`, `CategoryTree`, `CategoryDetail`, `CategoryForm`, `PresetPickerModal`, `FilterPanel`, `DeleteCategoryModal`) | Video/Screenshots: Empty-COA preset picker, hierarchical tree filter/search, create/edit/delete account |
| **M3 — Transaction Creator & Detail (4 Modes)** | `Transactions/New` & `Transactions/Show` with `JournalForm`, `PayForm`, `TransferForm`, `CategoryPartyCombobox`, `MultiAvatar`, live Debit=Credit bar + auto-balance, keyboard shortcuts (`Ctrl+Enter`, `Save & New`), inline New Category modal | Video: Creating a balanced multi-line Journal Entry, a split Pay Out, and a Transfer; viewing & editing a posted transaction |
| **M4 — Transaction Ledger, Inline Edit & Period Close** | `Transactions/Index` with `AccountSidebar`, `LedgerHeader` (View/Edit), `LedgerRow` (11-col grid + mobile cards), `AccountGroupedList`, `BalancesView`, `LedgerFilters`, `InlineEditBar`, `BatchActionBar`, `ManageCloseModal`, CSV import | Video: Filtering by account & date range, inline-categorizing 3 rows and applying via `InlineEditBar`, batch action, responsive mobile view |
| **M5 — Reconciliation Workspace** | `Reconciliations/Index` (12-month matrix + tiles) & `Reconciliations/Show` (3-column workspace, statement lines ↔ ledger bidirectional hover-link, manual match/unmatch, clear toggle, finalize) | Video: Starting a monthly reconciliation, matching statement lines to ledger transactions, reaching $0.00 difference, finalizing |
| **M6 — Core Financial Reports & Dashboard** | `Financials/Index` (Trial Balance, P&L, Balance Sheet, General Ledger, Cash Flow + comparison mode + CSV/print export) & `Dashboard/Index` | Screenshots: Trial Balance (balanced totals), P&L with period comparison, Balance Sheet, General Ledger, Overview Dashboard |
| **M7 — Real-Time Live Updates & E2E Polish** | `useWorkspaceRealtime()` hook (Reverb/SSE), live row flash, non-clobbering edit-mode banner, reconnect sync, cross-browser/mobile visual polish | Video: Two browser windows side-by-side in the same workspace — posting a journal entry in Window A updates Window B's Ledger & Trial Balance live |

---

## 7. Open Questions / Decisions Needed from User

1. **Auth method for v1:** `buwiz-books` uses **Email OTP + Google OAuth**. For the Rust rebuild v1, should `/login` use standard **Email + Password** (fastest to ship with Laravel Rust auth), **Email OTP**, or both?
2. **Real-time transport:** Does Agent 1 plan to use **Server-Sent Events (SSE)** or **WebSockets (Reverb-compatible)** for v1 live updates? (Our `useWorkspaceRealtime` hook can support either cleanly once confirmed.)
3. **General Ledger in Reports:** Should **General Ledger** be a 4th/5th tab inside `/financials` (printable/exportable per-account running ledger) in addition to the interactive `/transactions` grouped view, or should `/financials` link directly to `/transactions`?
4. **CSV Bank Statement Import in v1:** Should v1 Reconciliation include **CSV statement upload** (without AI PDF OCR) alongside manual statement balance entry?
