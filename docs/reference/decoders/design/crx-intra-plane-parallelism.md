# Canon CRX intra-plane parallelism

This note records the no-go gate for speculative intra-plane row parallelism in Canon CRX lossless decoding.

## Gate summary

- Each accepted CRX file has one tile, four independently coded planes, one subband per plane, and zero transform levels (`crates/fornax-raw/src/decoder/canon/codec.rs`).
- Current 4-task 16T medians: R5 `340.99 ms` (2.61 CPUs), R6 `46.28 ms` (2.59 CPUs), R7 `304.38 ms` (2.28 CPUs). R5 1T profile: 43.9% Rice decoding, 47.5% line prediction/reconstruction, 5.9% fused placement.
- Decoding and MED reconstruction share Rice adaptation and context state per row, so they cannot be split safely across threads.
- **Checkpoint gate:** CRX streams have no restart markers, row-offset table, or stream checksum. Starting at a proportional byte offset can decode syntactically valid symbols with wrong state, so speculative starts have no verifiable checkpoint.

## Decision

- Stop before production speculation. Revisit only if a container checkpoint or a trusted row-to-bit-position map is available without repeating the hot Huffman/Rice walk.
- Row-parallel placement remains rejected (R6 regressed `-12.5%`).
