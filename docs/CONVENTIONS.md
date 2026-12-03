# Documentation Conventions

This guide defines where Fornax documentation belongs and how files are named and linked.

## Structure

| Folder | Use for |
| --- | --- |
| `architecture/` | Current system boundaries, interfaces, and data flow. |
| `reference/` | Canonical source research, decoder operations, design gates, and perf snapshots. |
| `plans/` | Multi-PR active implementation plans (single-PR plans live in PR descriptions). |
| `archive/` | Unindexed cold storage for completed plans and superseded records. |

Prefer an existing folder over creating a new one. Archive moves preserve the
relative path below `archive/`.

## Naming and shape

- Use lowercase ASCII kebab-case (`dng-compression.md`), no dates/versions in
  ordinary filenames; `README.md`, `CONVENTIONS.md`, and `archive/` are exceptions.
- Start every document with one H1 followed by a one-sentence summary; place
  details under `##` sections.
- Use relative Markdown links and run `python3 scripts/check-doc-links.py` after
  moving or renaming files.

## Archive policy

- `git mv` completed multi-PR plans or superseded docs to `docs/archive/<subpath>`.
- Do **not** add entries to `archive/README.md` or prepend archive headers.
- Never link to `docs/archive/` from active docs or code; `scripts/check-doc-links.py`
  ignores files inside `docs/archive/` and rejects links pointing into it.
