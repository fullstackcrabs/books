# Verification and Granular CI Plan

This plan makes Books verification risk-driven without making every pull request pay for every check. It is intentionally local-first: agents run the full relevant suites on their Linux Devin machines before opening or updating a PR, while GitHub CI acts as a fast, targeted gate.

## Non-negotiables

1. Any user-visible UI/UX change must ship with visual proof: at least one screenshot at the shipped viewport and one screen recording of the primary interaction. Reviewer-agent must reject UI/UX PRs that lack both.
2. Any Rust-affecting change must pass `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` locally and in CI.
3. Before a Rust PR is opened or handed to reviewer-agent, backend-agent must run the full relevant Rust test suite locally, normally `cargo test`. CI may skip repeating the full suite only when the diff is low-risk and local evidence is reported.
4. Before a frontend PR is opened or handed to reviewer-agent, frontend-agent must run `npm run types:check`, `npm run check`, and `npm run build` locally.
5. `cargo test` must remain order-independent with frontend verification: it must pass even after `npm run build` has populated `public/build`. Tests pin a fixed empty Inertia asset version so build artifacts do not turn Inertia GETs into 409 asset-reload responses.
6. Claims must match the check that backs them. A bounded model check, fuzz run, or unit suite is not a proof.

## Skill ownership

| Lane | Skill | Required use |
|---|---|---|
| backend-agent | `/impeccable-rust` (`.agents/skills/impeccable-rust`) | Use for backend Rust implementation, verification architecture, high-risk invariants, and PR evidence reports. Run `.agents/skills/impeccable-rust/impeccable-rust doctor` before choosing advanced checks. |
| frontend-agent | `/impeccable` (`.agents/skills/impeccable`) | Use for UI/UX critique, accessibility/responsive audits, hardening, and polish through `.agents/skills/impeccable/scripts/impeccable`. Verify rendered output in a browser at the shipped sizes. |
| reviewer-agent | both, audit/read-only | Audit whether claims are backed by checks and visual evidence. Do not implement. After the user-approved three clean review rounds and green checks, reviewer-agent may merge. |
| orchestrator | both, coordination only | Assign verification expectations, resolve lane conflicts, and implement shared tooling only when implementation lanes are occupied. |

The skill names are deliberately distinct: `/impeccable-rust` is the Rust verification skill; `/impeccable` is the frontend design skill. Their executable names are not distinct, so Books never resolves either one from `PATH`. Use exact repo-local invocations only:

```sh
.agents/skills/impeccable-rust/impeccable-rust doctor
.agents/skills/impeccable/scripts/impeccable --version
```

The `/impeccable-rust` wrapper builds the vendored CLI inside `.agents/skills/impeccable-rust/bin` on first use. If a manual rebuild is needed, run:

```sh
cargo install --locked --offline --path .agents/skills/impeccable-rust/cli --root .agents/skills/impeccable-rust
```

## Books risk-to-verifier map

| Failure class in Books | Primary owner now | When to escalate |
|---|---|---|
| Exact decimal money, journal balancing, ledger/reconciliation invariants | Existing focused unit/integration tests; add property tests for parsers and arithmetic boundaries | Kani only for a small mathematical kernel with a named bounded property. |
| CSV, image, PDF, upload, AI payload parsing | Fixture tests, adversarial fixtures, and property/fuzz tests where input structure is recursive or attacker-controlled | Add cargo-fuzz/Bolero when a parser is complex enough to own that failure. |
| Queue jobs, webhook retries, statement extraction jobs, cancellation/recovery | Feature tests for observable behavior; trace/fixture tests for state transitions | TLA+ only when multi-actor interleaving, liveness, or recovery architecture changes. |
| In-process shared-state concurrency | No custom lock/atomic/unsafe concurrency owner currently | Loom if Books introduces a small concurrent implementation. |
| Statement extraction deterministic checks and confidence scoring | Existing unit/integration tests with checked fixtures and golden/differential cases | Add property tests for invariants such as confidence monotonicity, page ordering, no duplicate line IDs, and bounding-box ranges. |
| Memory/provenance safety | Rust type system and normal tests; no production `unsafe` currently | Miri/sanitizers if production `unsafe` or FFI is introduced. |
| Dependency/security drift | `cargo deny`/`cargo audit` locally when dependencies change | Add CI enforcement if dependency churn becomes frequent. |
| GitHub workflow compromise | Careful review plus zizmor when workflow semantics change | Add zizmor to CI if the workflow grows beyond the current small surface. |
| Frontend accessibility/responsive/edge-case failures | `/impeccable audit` and `/impeccable harden`, plus browser verification | Add component-level visual regression only after UI stabilizes. |

### Current formal-method posture

- **Kani:** justified only for small pure mathematical kernels. Candidate future kernels are strict decimal parsing/conversion, scale-8 arithmetic boundaries, and bounding-box normalization. Do not add Kani harnesses around database or HTTP behavior.
- **TLA+:** not yet required for the current deterministic accounting core. It becomes required if webhook/AI/queue retry ownership becomes a multi-actor recovery protocol whose correctness depends on interleavings.
- **Lean:** not justified now. Use it only if a small theorem-owned accounting or scheduling kernel emerges where tests cannot close a named theorem.

## CI behavior

CI keeps the existing required check names `Rust` and `Frontend`, but each job first classifies the diff with `scripts/ci/select-checks.sh`.

| Diff shape | Rust job | Frontend job |
|---|---|---|
| Docs, README, plans, or skill Markdown only | Skips Rust checks quickly and reports success | Skips frontend checks quickly and reports success |
| Rust-only low-risk change | `cargo fmt --check` + Clippy | Skips |
| Rust high-risk change (`database/`, `tests/`, accounting, models, jobs, webhooks, tenancy, statement extraction) | Format + Clippy + `cargo test` | Skips unless frontend files also changed |
| Vendored `/impeccable-rust` CLI change | Root Rust checks plus vendored CLI format + Clippy; vendored CLI tests when full tests are selected | Skips |
| Frontend-only change | Skips Rust checks | Typecheck + lint/format + build |
| Mixed backend/frontend change | Rust rules above | Full frontend checks |
| Push to `main` | Full Rust test suite when Rust-affected | Full frontend checks when frontend-affected |

### Labels

- `ci: rust-tests` — force the Rust job and `cargo test` for a PR even when the diff is classified low-risk or unclassified.
- `ci: full` — reserved as the broad force-verification label; currently forces the Rust test suite and should be used for risky cross-cutting PRs.

Labels are additive safety controls, not a substitute for local verification evidence.

### Vendored verification-tool updates

Updating either vendored skill is an exceptional dependency/provenance change, not a normal app diff. `.agents/skills/impeccable-rust/cli` and the `impeccable-rust` wrapper are classified automatically because the standalone Rust crate has meaningful fmt, Clippy, test, and smoke validation. The generated `/impeccable` distribution is intentionally outside the automatic path lanes because its upstream test harness is not vendored; any update to `.agents/skills/impeccable` must use `ci: full` and reviewer must manually verify upstream version, license, `NOTICE.md`, launcher provenance, checksum pinning, and a smoke invocation before merge.

## Pull-request evidence contract

Backend Rust PRs must include a short impeccable-rust style report:

```text
Verification impact
[ ] Pure Rust deterministic behavior
[ ] Concurrency / interleaving behavior
[ ] Distributed / system state model
[ ] Crash / recovery / replay behavior
[ ] Persistence semantics
[ ] TLA+ model
[ ] Mathematical proof kernel
[ ] Workflow / DSL semantics
[ ] Unsafe / memory behavior
[ ] Property-test / fuzz surface
[ ] CI / verification architecture
[ ] No verification architecture impact

Evidence:
Deferred:
Compat / deps:
```

UI/UX PRs must include:

```text
Visual proof:
- Screenshot(s):
- Screen recording:
- `/impeccable` command(s) run and findings resolved/deferred:
```

Reviewer-agent audits evidence and reruns targeted checks when needed. It does not implement missing evidence or fixes.

## Anti-drift rule

Any change to observable semantics names the verification boundary it affects.

- Concurrency, interleaving, scheduling, retry, cancellation, recovery, ownership handoff, or liveness updates the system model, or the change states why that model is unaffected.
- Executable Rust behavior updates the Rust verification layer. A theorem-owned kernel updates its proof. Workflow or DSL semantics update conformance or differential tests.
- Do not clone one state machine across Rust, TLA+, Lean, and a DSL for symmetry. Passing independent suites does not establish equivalence.
