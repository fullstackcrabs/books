#!/usr/bin/env bash
set -euo pipefail

area=${1:?usage: select-checks.sh rust|frontend BASE_SHA HEAD_SHA [LABELS] [EVENT_NAME] [REF_NAME]}
base=${2:?missing base sha}
head=${3:?missing head sha}
labels=${4:-}
event_name=${5:-pull_request}
ref_name=${6:-}

if ! git cat-file -e "$base^{commit}" 2>/dev/null; then
    base=$(git merge-base origin/main "$head" 2>/dev/null || git rev-parse "$head^" 2>/dev/null || echo "$head")
fi

if [[ "$event_name" == pull_request ]]; then
    changed=$(git diff --name-only "$base...$head")
else
    changed=$(git diff --name-only "$base" "$head")
fi

matches_any() {
    printf '%s\n' "$changed" | grep -Eq "$1"
}

has_label() {
    printf ' %s ' "$labels" | grep -Fq " $1 "
}

run=false
tests=false
cli=false
reason="no relevant files changed"

case "$area" in
    rust)
        rust_impacted=false
        if matches_any '^(Cargo\.(toml|lock)|build\.rs|rustfmt\.toml|rust-toolchain(\.toml)?|\.cargo/|src/|database/|tests/|\.agents/skills/impeccable-rust/(cli/|impeccable-rust)|\.github/workflows/ci\.yml|scripts/ci/)'; then
            rust_impacted=true
        fi
        if matches_any '^\.agents/skills/impeccable-rust/(cli/|impeccable-rust)'; then
            cli=true
        fi
        if [[ "$rust_impacted" == true ]] || has_label "ci: full" || has_label "ci: rust-tests"; then
            run=true
            if [[ "$rust_impacted" == true ]]; then
                reason="rust-affecting files changed"
            elif has_label "ci: full"; then
                reason="ci: full label requested verification"
            else
                reason="ci: rust-tests label requested verification"
            fi
        fi

        high_risk=false
        if matches_any '^(database/|tests/|src/accounting/|src/models/|src/jobs/|src/webhooks/|src/statement_reading/|src/tenancy/)'; then
            high_risk=true
        fi

        if [[ "$run" == true ]]; then
            if [[ "$event_name" == push && "$ref_name" == main ]] || has_label "ci: full" || has_label "ci: rust-tests" || [[ "$high_risk" == true ]]; then
                tests=true
            fi
        fi
        ;;
    frontend)
        frontend_impacted=false
        if matches_any '^(package(-lock)?\.json|tsconfig.*\.json|vite\.config\.|vitest\.config\.|resources/|public/|\.github/workflows/ci\.yml|scripts/ci/)'; then
            frontend_impacted=true
        fi
        if [[ "$frontend_impacted" == true ]] || has_label "ci: full"; then
            run=true
            if [[ "$frontend_impacted" == true ]]; then
                reason="frontend-affecting files changed"
            else
                reason="ci: full label requested verification"
            fi
        fi
        ;;
    *)
        echo "unknown area: $area" >&2
        exit 2
        ;;
esac

{
    echo "run=$run"
    echo "tests=$tests"
    echo "cli=$cli"
    echo "reason=$reason"
} >> "${GITHUB_OUTPUT:-/dev/stdout}"

if [[ -z "${GITHUB_OUTPUT:-}" ]]; then
    printf 'changed files:\n%s\n' "$changed" >&2
fi
