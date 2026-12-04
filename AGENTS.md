# Fornax agent rules

User request wins, then the closest `AGENTS.md`, then this file. Fornax is a
Rust RAW pipeline; keep decode, preprocess, demosaic, and postprocess separate.
Support conventional 2x2 RGB Bayer only; do not claim X-Trans or other CFAs.

- Crates: `fornax-core` (image aliases), `fornax-bmff` (ISO-BMFF),
  `fornax-codec` (format-neutral codecs), `fornax-tiff` (generic TIFF),
  `fornax-large-alloc` (Linux THP hints), `fornax-raw` (contracts, DNG + 7
  unconditional vendor decoders, preprocess, demosaic, postprocess, public
  facade), `fornax-raw-cli` (`fornax-raw` CLI), `decoder-tracker`,
  `fornax-devtool`, `compare-demosaic`. Vendor streams stay in `fornax-raw`
  and never move behind codec features.
- `fornax_raw::Decoder` is the default pure-Rust facade (DNG + Canon, Sony,
  Nikon, Fujifilm, Hasselblad, Panasonic, Phase One). Read
  `docs/architecture/overview.md` before changing crate boundaries or codec
  contracts.
- LibRaw, darktable, and RawTherapee are development-only research references,
  never production decoder dependencies.

## Work

- `TODO.md` is human-owned. Read it only before selecting a bracketed ID; never
  add items—propose them in the report/PR. Remove a selected item only when its
  task is complete.
- Start from `origin/main`, one request per branch/worktree/PR:
  `task/<id>-<slug>`, `fix/<issue>-<slug>`, or `chore/<slug>`.
- Read `docs/agent-workflow.md` before branching, changing validation, or
  preparing a PR. Keep single-PR plans in the PR description; use `docs/plans/`
  only for multi-PR initiatives.
- Implement only the request and its required tests/docs. Inspect the diff;
  report failed or skipped checks exactly.

## Validate and hand off

```bash
scripts/agent-validation.sh
scripts/agent-validation.sh --fix
scripts/agent-validation.sh --full
scripts/agent-validation.sh --docs-only
```

- Default runs slim, offline, change-scoped checks (`git diff --check`,
  `check-doc-links.py`, `fmt`, `clippy`, and unit/integration tests on changed
  crates). Use `--full` for workspace-wide checks including rustdoc and
  doctests; use `--docs-only` for docs/context-only changes. Never run Markdown
  lint locally. Also run task-specific checks and record commands and outcomes.
- Wrap noisy probes with `scripts/agent-run.sh -- <command>` (`target/agent-logs/`).
- In linked worktrees, hard-link reusable `external/` fixtures with
  `rsync --link-dest` (read-only) and init `external/raw.pixls.us` pointer-only.
- Commit, push, and open one semantic PR (`<type>: <summary>`). Only the user
  merges, watches, closes, or abandons it.

## Hard boundaries

- **Ignore `docs/archive/`**: do not read, search, index, or link to it unless
  the user explicitly asks for historical records.
- Commit no binary files (`book/scripts/check_assets.py` enforces `book/`).
- Procedures live in `.agents/skills/`. Do not add `CLAUDE.md` or extra root
  agent files (only `AGENTS.md` and `TODO.md`). Never hand-edit pixi skills.
- Keep reusable algorithm/source research in `docs/reference/` with pinned
  provenance and licence constraints.
- Use XERJ only for unfamiliar external reference code; verify every hit at
  `file:line`.
