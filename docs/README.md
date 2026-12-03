# Documentation

Index of current Fornax architecture, decoder, reference, and workflow documentation.

## Entry points

| Document | Purpose |
| --- | --- |
| [Architecture Overview](architecture/overview.md) | Crate map, stage contracts, codec boundary, and pipeline flow. |
| [Decoder Architecture](architecture/decoder.md) | `Decoder` dispatch, per-format support, metadata, and writer behavior. |
| [Agent Workflow](agent-workflow.md) | Branching, worktrees, validation, and PR handoff. |
| [Documentation Conventions](CONVENTIONS.md) | Folder layout, naming, document shape, and archive policy. |

## Reference indexes

| Area | Index / Guide |
| --- | --- |
| Decoders (design, perf, formats) | [Decoder References](reference/decoders/README.md) |
| Decoder benchmarks | [Decoder Benchmarks](reference/decoders/operations/benchmark.md) |
| RAW corpus & tracker | [RAW Corpus and Regression Tracking](reference/decoders/operations/corpus.md) |
| FlashRaw vs Fornax perf | [FlashRaw versus Fornax raw decode](reference/decoders/perf/flashraw-vs-fornax.md) |
| Demosaic algorithms | [Demosaic Algorithm References](reference/demosaic/README.md) |
| TIFF-family compression IDs | [TIFF-Family Compression ID Ownership](reference/codecs/compression-ids.md) |
| Corpus losslessness | [Corpus Losslessness Classification](reference/codecs/lossless-classification.md) |
