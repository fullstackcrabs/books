#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
selector="$repo_root/scripts/ci/select-checks.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cd "$tmp"
git init -q
git config user.email ci-select@example.com
git config user.name 'CI Select Test'

echo base > README.md
git add README.md
git commit -qm base
base=$(git rev-parse HEAD)

echo docs > docs.md
git add docs.md
git commit -qm docs
docs=$(git rev-parse HEAD)

assert_selection() {
    local area=$1
    local from=$2
    local to=$3
    local labels=$4
    local expected_run=$5
    local expected_tests=$6
    local expected_cli=${7:-false}

    local out actual_run actual_tests actual_cli
    out=$(env -u GITHUB_OUTPUT "$selector" "$area" "$from" "$to" "$labels" pull_request test-branch 2>/dev/null)
    actual_run=$(printf '%s\n' "$out" | sed -n 's/^run=//p')
    actual_tests=$(printf '%s\n' "$out" | sed -n 's/^tests=//p')
    actual_cli=$(printf '%s\n' "$out" | sed -n 's/^cli=//p')

    if [[ "$actual_run" != "$expected_run" || "$actual_tests" != "$expected_tests" || "$actual_cli" != "$expected_cli" ]]; then
        echo "selection mismatch for $area labels='$labels': expected run=$expected_run tests=$expected_tests cli=$expected_cli, got run=$actual_run tests=$actual_tests cli=$actual_cli" >&2
        return 1
    fi
}

assert_selection rust "$base" "$docs" '' false false
assert_selection frontend "$base" "$docs" '' false false
assert_selection rust "$base" "$docs" 'ci: full' true true
assert_selection frontend "$base" "$docs" 'ci: full' true false
assert_selection rust "$base" "$docs" 'ci: rust-tests' true true
assert_selection frontend "$base" "$docs" 'ci: rust-tests' false false

echo 'max_width = 120' > rustfmt.toml
git add rustfmt.toml
git commit -qm rust-low-risk
rust_low=$(git rev-parse HEAD)

assert_selection rust "$docs" "$rust_low" '' true false
assert_selection frontend "$docs" "$rust_low" '' false false
assert_selection rust "$docs" "$rust_low" 'ci: rust-tests' true true

mkdir tests
echo '# test-only fixture' > tests/invariants.rs
git add tests/invariants.rs
git commit -qm rust-high-risk
rust_high=$(git rev-parse HEAD)

assert_selection rust "$rust_low" "$rust_high" '' true true

mkdir -p src/http src/routes src/ai
echo '// handler' > src/http/handlers.rs
echo '// routes' > src/routes/web.rs
echo '// ai' > src/ai/mod.rs
git add src/http/handlers.rs src/routes/web.rs src/ai/mod.rs
git commit -qm production-src
production_src=$(git rev-parse HEAD)

assert_selection rust "$rust_high" "$production_src" '' true true

mkdir -p resources/js
echo 'export const ui = true;' > resources/js/app.js
git add resources/js/app.js
git commit -qm frontend
frontend=$(git rev-parse HEAD)

assert_selection rust "$production_src" "$frontend" '' false false
assert_selection frontend "$production_src" "$frontend" '' true false

mkdir -p .agents/skills/impeccable-rust/cli/src
echo 'fn main() {}' > .agents/skills/impeccable-rust/cli/src/main.rs
git add .agents/skills/impeccable-rust/cli/src/main.rs
git commit -qm vendored-cli
vendored_cli=$(git rev-parse HEAD)

assert_selection rust "$frontend" "$vendored_cli" '' true false true
assert_selection frontend "$frontend" "$vendored_cli" '' false false

echo '#!/usr/bin/env bash' > .agents/skills/impeccable-rust/impeccable-rust
git add .agents/skills/impeccable-rust/impeccable-rust
git commit -qm vendored-cli-wrapper
vendored_wrapper=$(git rev-parse HEAD)

assert_selection rust "$vendored_cli" "$vendored_wrapper" '' true false true
assert_selection frontend "$vendored_cli" "$vendored_wrapper" '' false false

echo 'select-checks scenarios passed'
