#!/usr/bin/env bash

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
validation_script="$repo_root/scripts/agent-validation.sh"

if [[ ! -f "$validation_script" ]]; then
    printf 'missing validation script: %s\n' "$validation_script" >&2
    exit 1
fi

test_root="$(mktemp -d)"
trap 'rm -rf "$test_root"' EXIT

mkdir -p "$test_root/scripts" "$test_root/bin"
cp "$validation_script" "$test_root/scripts/agent-validation.sh"

log_file="$test_root/commands.log"
export VALIDATION_TEST_LOG="$log_file"
export VALIDATION_TEST_CHANGED_FILES

cat >"$test_root/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf 'cargo:%s\n' "$*" >>"$VALIDATION_TEST_LOG"
EOF

cat >"$test_root/bin/pixi" <<'EOF'
#!/usr/bin/env bash
printf 'pixi:%s\n' "$*" >>"$VALIDATION_TEST_LOG"
EOF

cat >"$test_root/bin/python3" <<'EOF'
#!/usr/bin/env bash
printf 'python3:%s\n' "$*" >>"$VALIDATION_TEST_LOG"
EOF

cat >"$test_root/bin/git" <<'EOF'
#!/usr/bin/env bash
printf 'git:%s\n' "$*" >>"$VALIDATION_TEST_LOG"

if [[ "$*" == "merge-base HEAD origin/main" ]]; then
    printf 'base\n'
elif [[ "$*" == "diff --name-only --diff-filter=ACMRTUXB base --" ]]; then
    printf '%b' "$VALIDATION_TEST_CHANGED_FILES"
fi
EOF

cat >"$test_root/scripts/setup.sh" <<'EOF'
#!/usr/bin/env bash
printf 'setup:root\n' >>"$VALIDATION_TEST_LOG"
EOF

chmod +x \
    "$test_root/bin/cargo" \
    "$test_root/bin/git" \
    "$test_root/bin/pixi" \
    "$test_root/bin/python3" \
    "$test_root/scripts/setup.sh" \
    "$test_root/scripts/agent-validation.sh"

run_validation() {
    changed_files="$1"
    shift
    VALIDATION_TEST_CHANGED_FILES="$changed_files" PATH="$test_root/bin:$PATH" \
        "$test_root/scripts/agent-validation.sh" "$@"
}

assert_logged() {
    if ! grep -Fxq "$1" "$log_file"; then
        printf 'expected command was not logged: %s\n' "$1" >&2
        printf 'commands:\n' >&2
        sed 's/^/  /' "$log_file" >&2
        exit 1
    fi
}

assert_logged_prefix() {
    if ! grep -Fq "$1" "$log_file"; then
        printf 'expected command was not logged: %s\n' "$1" >&2
        printf 'commands:\n' >&2
        sed 's/^/  /' "$log_file" >&2
        exit 1
    fi
}

assert_not_logged() {
    if grep -Fq -- "$1" "$log_file"; then
        printf 'unexpected command was logged: %s\n' "$1" >&2
        printf 'commands:\n' >&2
        sed 's/^/  /' "$log_file" >&2
        exit 1
    fi
}

# 1. Docs/script-only change automatically skips Rust, pixi, and setup stages.
: >"$log_file"
run_validation 'AGENTS.md\n'
assert_logged 'git:diff --check base --'
assert_logged 'python3:scripts/check-doc-links.py'
if grep -Eq '^(cargo|pixi|setup):' "$log_file"; then
    printf 'docs-only change ran Rust or setup commands\n' >&2
    exit 1
fi

# 2. Single-crate change runs scoped fmt/clippy/tests + codec no-default-features, no heavy stages.
: >"$log_file"
run_validation 'crates/fornax-codec/src/error.rs\n'
assert_logged 'cargo:+nightly fmt --check -q'
assert_logged_prefix 'cargo:-q clippy -p fornax-codec --all-features --lib --bins --tests -- '
assert_logged 'cargo:-q test -p fornax-codec --all-features --lib --bins --tests -- --skip libtiff_pics_corpus_decode_oracle_and_roundtrip --skip duckdb_aggregate_script_ --skip select_emits_clerk_info_logs --skip select_writes_only_glob_matches_and_prints_the_count'
assert_logged 'cargo:-q check -p fornax-codec --no-default-features'
assert_not_logged 'setup:root'
assert_not_logged 'submodule update'
assert_not_logged 'cargo:-q bench'
assert_not_logged '--all-targets'
assert_not_logged 'cargo:-q doc'
assert_not_logged 'decoder-tracker'
assert_not_logged 'pixi:'

# 3. Root Cargo.toml change expands to --workspace.
: >"$log_file"
run_validation 'Cargo.toml\n'
assert_logged_prefix 'cargo:-q clippy --workspace --all-features --lib --bins --tests -- '
assert_logged 'cargo:-q test --workspace --all-features --lib --bins --tests -- --skip libtiff_pics_corpus_decode_oracle_and_roundtrip --skip duckdb_aggregate_script_ --skip select_emits_clerk_info_logs --skip select_writes_only_glob_matches_and_prints_the_count'
assert_logged 'cargo:-q check -p fornax-codec --no-default-features'

# 4. --fix on a single crate runs scoped clippy --fix and fmt.
: >"$log_file"
run_validation 'AGENTS.md\ncrates/compare-demosaic/src/lib.rs\n' --fix
assert_logged_prefix \
    'cargo:-q clippy -p compare-demosaic --all-features --lib --bins --tests --fix --allow-dirty --allow-staged -- '
assert_logged 'cargo:+nightly fmt -q'
assert_logged 'cargo:+nightly fmt --check -q'
assert_logged_prefix 'cargo:-q clippy -p compare-demosaic --all-features --lib --bins --tests -- '
assert_logged 'cargo:-q test -p compare-demosaic --all-features --lib --bins --tests -- --skip libtiff_pics_corpus_decode_oracle_and_roundtrip --skip duckdb_aggregate_script_ --skip select_emits_clerk_info_logs --skip select_writes_only_glob_matches_and_prints_the_count'

# 5. decoder-tracker change without pointer tree skips manifest/golden-check and submodule update.
: >"$log_file"
run_validation 'crates/decoder-tracker/src/model.rs\n'
assert_logged_prefix 'cargo:-q clippy -p decoder-tracker --all-features --lib --bins --tests -- '
assert_logged 'cargo:-q test -p decoder-tracker --all-features --lib --bins --tests -- --skip libtiff_pics_corpus_decode_oracle_and_roundtrip --skip duckdb_aggregate_script_ --skip select_emits_clerk_info_logs --skip select_writes_only_glob_matches_and_prints_the_count'
assert_not_logged 'manifest --check'
assert_not_logged 'golden-check'
assert_not_logged 'submodule update'

# 6. decoder-tracker + scripts change with pointer tree and local envs runs manifest/golden-check, pytest, and unskipped tests.
mkdir -p "$test_root/external/raw.pixls.us" "$test_root/external/libtiff-pics" "$test_root/.pixi/envs/tracker/bin"
touch "$test_root/external/raw.pixls.us/filelist.sha256"
printf '%02048d' 0 > "$test_root/external/libtiff-pics/caspian.tif"
printf '#!/usr/bin/env bash\n' > "$test_root/.pixi/envs/tracker/bin/python"
chmod +x "$test_root/.pixi/envs/tracker/bin/python"
: >"$log_file"
run_validation 'crates/decoder-tracker/src/model.rs\ncrates/decoder-tracker/scripts/test_tracker_data.py\n'
assert_logged 'cargo:-q test -p decoder-tracker --all-features --lib --bins --tests'
assert_not_logged '--skip'
assert_logged 'cargo:-q run -p decoder-tracker -- manifest --check'
assert_logged 'cargo:-q run -p decoder-tracker -- golden-check'
assert_logged 'pixi:run -e tracker python -m pytest crates/decoder-tracker/scripts/test_tracker_data.py'
assert_not_logged 'submodule update'

# 7. --full mode runs workspace checks, no-default-features, rustdoc, doctests, and local tracker checks.
: >"$log_file"
run_validation 'AGENTS.md\n' --full
assert_logged 'cargo:+nightly fmt --check -q'
assert_logged_prefix 'cargo:-q clippy --workspace --all-features --lib --bins --tests -- '
assert_logged 'cargo:-q test --workspace --all-features --lib --bins --tests'
assert_not_logged '--skip'
assert_logged 'cargo:-q check -p fornax-codec --no-default-features'
assert_logged 'cargo:-q check -p fornax-tiff --no-default-features'
assert_logged 'cargo:-q doc --workspace --all-features --no-deps'
assert_logged 'cargo:-q test --workspace --all-features --doc'
assert_logged 'cargo:-q run -p decoder-tracker -- manifest --check'
assert_logged 'cargo:-q run -p decoder-tracker -- golden-check'
assert_logged 'pixi:run -e tracker python -m pytest crates/decoder-tracker/scripts/test_tracker_data.py'
assert_not_logged 'setup:root'
assert_not_logged 'submodule update'
assert_not_logged 'cargo:-q bench'
assert_not_logged '--all-targets'
assert_not_logged '-- hash --check '

# 8. --docs-only skips all cargo/pixi/setup commands even when Rust files changed.
: >"$log_file"
run_validation 'crates/fornax-codec/src/error.rs\n' --docs-only
assert_logged 'git:diff --check base --'
assert_logged 'python3:scripts/check-doc-links.py'
if grep -Eq '^(cargo|pixi|setup):' "$log_file"; then
    printf 'docs-only validation ran Rust or setup commands\n' >&2
    exit 1
fi

printf 'agent validation test: ok\n'
