# `fornax-io`

Shared byte-order and zero-copy byte-source primitives for Fornax crates.

- `ByteOrder`: `Little` / `Big` endianness marker.
- `ByteSource`: owned `Arc<[u8]>` or read-only memory-mapped `Arc<Mmap>` (behind the default `mmap` feature).
