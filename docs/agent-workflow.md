# Agent workflow

Read this when starting a branch, changing validation, or preparing a PR. Root
`AGENTS.md` remains authoritative.

## Choosing work

| Request | Branch | Worktree | Pull request |
| --- | --- | --- | --- |
| `TODO.md` bracketed ID | `task/<lowercase-id>-<slug>` | `.worktrees/<lowercase-id>-<slug>` | Reference ID; remove from `TODO.md` only when complete. |
| GitHub issue number | `fix/<number>-<slug>` | `.worktrees/fix-<number>-<slug>` | Read only that issue via `gh issue view <number>`; include `Fixes #<number>`. |
| Request not in `TODO.md` | `chore/<slug>` | `.worktrees/chore-<slug>` | Leave `TODO.md` untouched unless requested. |

```bash
git fetch origin
git worktree add -b "<branch>" ".worktrees/<worktree>" origin/main
```

## Plans and archive

- Keep single-PR plans in the session and PR description. Create
  `docs/plans/<slug>.md` (Goal, Scope, Checklist, Files, Validation, Decisions)
  only for multi-PR initiatives, and `git mv` it to `docs/archive/plans/` when
  done.
- `docs/archive/` is cold storage: `.rgignore` excludes it from agent search,
  `scripts/check-doc-links.py` skips checking it, and active files must never
  link into it.

## Worktree setup and validation

In linked worktrees, hard-link large fixtures and initialize `raw.pixls.us` as
a pointer-only submodule (never re-download RAW corpora):

```bash
mkdir -p external
rsync -a --link-dest="<main-checkout>/external/raw-images" \
  "<main-checkout>/external/raw-images/" external/raw-images/
GIT_LFS_SKIP_SMUDGE=1 git -c filter.lfs.required=false \
  submodule update --init external/raw.pixls.us
```

`scripts/agent-validation.sh` runs slim, offline, change-scoped validation by
default (`git diff --check`, `check-doc-links.py`, and `fmt`/`clippy`/`test --lib --bins --tests`
on changed crates, without network/submodule fetches or benchmark compilation).
Use `--fix` for rustfmt/clippy fixes, `--full` for workspace-wide checks
(adding `rustdoc`, doctests, `--no-default-features` checks, and local
`decoder-tracker` checks when the corpus pointer tree is present), and
`--docs-only` for docs-only changes. Benchmarks, LFS fixtures, and golden RAW
payload hashes run in CI (or on demand locally).

Wrap noisy benchmarks/probes (`--tail N` sets tail lines, `FORNAX_AGENT_LOG_DIR`
sets log dir):

```bash
scripts/agent-run.sh --label bench -- cargo bench -p fornax-raw --bench decoder
```

## Pull request handoff

```bash
git add <paths>
git commit -m "<type>: <summary>"
git push -u origin HEAD
gh pr create --base main --title "<type>: <summary>" --body "<body>"
```

Title must match `.github/semantic.yml`. Include task/issue ID, validation
commands, failures, and skipped checks in the body.

## Reference knowledge

- Store reusable algorithm/source notes in `docs/reference/<category>/<topic>.md`
  with pinned versions/commits, behavior, differences, and licence constraints.
- Restricted-licence sources (LGPL/GPL) are approach references only; write
  original Rust.

## Where to look

- Architecture and boundaries: [architecture/overview.md](architecture/overview.md)
- Decoder contracts: [architecture/decoder.md](architecture/decoder.md)
- Decoder index: [reference/decoders/README.md](reference/decoders/README.md)
- Benchmarks & corpus: [reference/decoders/operations/benchmark.md](reference/decoders/operations/benchmark.md), [reference/decoders/operations/corpus.md](reference/decoders/operations/corpus.md)
- Tracker guide: [crates/decoder-tracker/AGENTS.md](../crates/decoder-tracker/AGENTS.md)
- Demosaic index: [reference/demosaic/README.md](reference/demosaic/README.md)
- Book: [book/README.md](../book/README.md), [book/AGENTS.md](../book/AGENTS.md)
- Procedures: `.agents/skills/`

For the `Decoder corpus` workflow, keep `run_duckdb_tests` at default unless
requested, and set `filter` to the requested path glob.
