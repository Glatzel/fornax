#!/usr/bin/env bash

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

docs_only=false
fix=false
full=false
for arg in "$@"; do
    case "$arg" in
        --docs-only)
            docs_only=true
            ;;
        --fix)
            fix=true
            ;;
        --full)
            full=true
            ;;
        *)
            printf 'usage: %s [--docs-only | --fix | --full]\n' "$0" >&2
            exit 2
            ;;
    esac
done

if [[ "$docs_only" == true && ( "$fix" == true || "$full" == true ) ]]; then
    printf 'usage: %s [--docs-only | --fix | --full]\n' "$0" >&2
    exit 2
fi

clippy_flags=(
    -A clippy::too_many_arguments
    -D warnings
)
stage_timeout="${FORNAX_VALIDATION_STAGE_TIMEOUT_SECS:-600}"

run_stage() {
    local name="$1"
    shift
    printf 'validation stage: %s\n' "$name" >&2
    if command -v timeout >/dev/null 2>&1; then
        timeout --foreground "${stage_timeout}s" "$@"
    else
        "$@"
    fi
}

if git_base="$(git merge-base HEAD origin/main 2>/dev/null)"; then
    base="$git_base"
else
    base=HEAD
fi

run_stage git-diff git diff --check "$base" --
run_stage documentation-links python3 scripts/check-doc-links.py

if [[ "$docs_only" == true ]]; then
    exit 0
fi

changed_files="$(
    git diff --name-only --diff-filter=ACMRTUXB "$base" --
    git ls-files --others --exclude-standard
)"

workspace_wide=false
tracker_changed=false
tracker_scripts_changed=false
book_changed=false
declare -A changed_crates=()

while IFS= read -r path; do
    [[ -z "$path" ]] && continue
    case "$path" in
        Cargo.toml|Cargo.lock)
            workspace_wide=true
            ;;
        crates/fornax-raw-py/*)
            ;;
        crates/*)
            pkg="${path#crates/}"
            pkg="${pkg%%/*}"
            if [[ -n "$pkg" ]]; then
                changed_crates["$pkg"]=1
            fi
            if [[ "$pkg" == "decoder-tracker" ]]; then
                tracker_changed=true
            fi
            if [[ "$path" == crates/decoder-tracker/scripts/* ]]; then
                tracker_scripts_changed=true
            fi
            ;;
        book/*)
            book_changed=true
            ;;
    esac
done <<< "$changed_files"

if [[ "$book_changed" == true && -f book/scripts/check_assets.py ]]; then
    run_stage book-assets python3 book/scripts/check_assets.py "$base"
fi

scope_args=()
if [[ "$full" == true || "$workspace_wide" == true ]]; then
    scope_args=(--workspace)
elif [[ ${#changed_crates[@]} -gt 0 ]]; then
    mapfile -t sorted_crates < <(printf '%s\n' "${!changed_crates[@]}" | LC_ALL=C sort)
    for pkg in "${sorted_crates[@]}"; do
        scope_args+=(-p "$pkg")
    done
fi

if [[ ${#scope_args[@]} -gt 0 ]]; then
    if [[ "$fix" == true ]]; then
        run_stage clippy-fix cargo -q clippy "${scope_args[@]}" --all-features --lib --bins --tests \
            --fix --allow-dirty --allow-staged -- "${clippy_flags[@]}"
        run_stage rustfmt cargo +nightly fmt -q
    fi

    run_stage rustfmt-check cargo +nightly fmt --check -q
    run_stage clippy cargo -q clippy "${scope_args[@]}" --all-features --lib --bins --tests \
        -- "${clippy_flags[@]}"

    test_skip_args=()
    if [[ ! -f external/libtiff-pics/caspian.tif ]] || [[ $(wc -c < external/libtiff-pics/caspian.tif) -lt 1024 ]]; then
        test_skip_args+=(--skip libtiff_pics_corpus_decode_oracle_and_roundtrip)
    fi
    if [[ ! -x .pixi/envs/tracker/bin/python && ! -x .pixi/envs/dev/bin/python ]]; then
        test_skip_args+=(
            --skip duckdb_aggregate_script_
            --skip select_emits_clerk_info_logs
            --skip select_writes_only_glob_matches_and_prints_the_count
        )
    fi
    crx_sample="external/raw.pixls.us/Canon/EOS R6/Canon_EOS_R6_RAW_ISO_100_crop_nodual.CR3"
    if [[ -f "$crx_sample" ]] && [[ $(wc -c < "$crx_sample") -lt 1024 ]]; then
        test_skip_args+=(--skip truncated_and_bit_flipped_crx_data_returns_errors_when_available)
    fi

    test_cmd=(cargo -q test "${scope_args[@]}" --all-features --lib --bins --tests)
    if [[ ${#test_skip_args[@]} -gt 0 ]]; then
        printf 'validation note: skipping fixture/env-dependent tests (%s)\n' "${test_skip_args[*]}" >&2
        test_cmd+=(-- "${test_skip_args[@]}")
    fi
    run_stage tests "${test_cmd[@]}"

    if [[ "$full" == true || "$workspace_wide" == true || -n "${changed_crates[fornax-codec]:-}" ]]; then
        run_stage codec-no-default-features cargo -q check -p fornax-codec --no-default-features
    fi

    if [[ "$full" == true ]]; then
        run_stage tiff-no-default-features cargo -q check -p fornax-tiff --no-default-features
        RUSTDOCFLAGS="-D warnings" \
            run_stage rustdoc cargo -q doc --workspace --all-features --no-deps
        run_stage doctests cargo -q test --workspace --all-features --doc
    fi
else
    printf 'validation stage: rust (skipped: no Rust/Cargo changes)\n' >&2
fi

if [[ "$tracker_changed" == true || "$full" == true ]]; then
    if [[ -f external/raw.pixls.us/filelist.sha256 ]]; then
        run_stage corpus-manifest cargo -q run -p decoder-tracker -- manifest --check
        run_stage golden-check cargo -q run -p decoder-tracker -- golden-check
    else
        printf 'validation stage: tracker-corpus (skipped: external/raw.pixls.us pointer tree not initialized)\n' >&2
    fi
fi

if [[ "$tracker_scripts_changed" == true || "$full" == true ]]; then
    if [[ -x .pixi/envs/tracker/bin/python ]]; then
        run_stage tracker-duckdb pixi run -e tracker python -m pytest \
            crates/decoder-tracker/scripts/test_tracker_data.py
    else
        printf 'validation stage: tracker-duckdb (skipped: .pixi/envs/tracker not installed)\n' >&2
    fi
fi
