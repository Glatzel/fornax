# Demosaic algorithm references

This index collects demosaic source research, production readiness, and retained
provenance for conventional 2x2 RGB Bayer processing.

## Production readiness and contracts

All eight production selectors are linear-light compatible, support negative
finite inputs and positive scale equivariance, and accept generic `f32`/`f64`:

| Selector | Readiness & contract | Reference |
| --- | --- | --- |
| `Demosaic::Linear` | Bilinear baseline, parity-preserving borders. | [linear.md](linear.md) |
| `Demosaic::Ppg` | Modern LibRaw/darktable PPG; horizontal-first and diagonal-tie compatibility. | [ppg.md](ppg.md) |
| `Demosaic::Rcd` | RCD 2.3; symmetric `epssq` floors, parity-accurate diagonal HPF, sign-safe ratio / additive zero-crossing fallback, tile-normalized. | [rcd.md](rcd.md) |
| `Demosaic::Lmmse` | Zhang-Wu LMMSE; tile-normalized variance floor, parity-preserving reflected halos, `LmmseOptions`. | [lmmse.md](lmmse.md) |
| `Demosaic::Amaze` | AMaZE; tile normalization, out-of-place Jacobi stencils, 0.25 variance means, symmetric chroma taps, sign-safe ratio fallback, `AmazeOptions`. | [amaze.md](amaze.md) |
| `Demosaic::Dht` | Clean-room DHT; tile normalization, symmetric 7-tap HV costs, 3-pass Jacobi vote, sign-safe ratio / additive zero-crossing green, `DhtOptions`. | [dht.md](dht.md) |
| `Demosaic::Vng` | Linear-light 3-color streaming `VngLazy`, reflected borders, `minimum + 0.5 * maximum` threshold. | [vng.md](vng.md) |
| `Demosaic::Vng4` | Linear-light 4-color split-green sharing `VngLazy`. | [vng.md](vng.md) |

## Reference-only and removed provenance

- **Tier -1 (never implement):** [Malvar-He-Cutler](mhc.md) — kept as research
  only due to patent and source-license risk.
- **External reference notes:** [RawTherapee reference notes](rawtherapee.md).
- **Removed selectors (provenance only):** [AAHD](aahd.md), [DCB](dcb.md).
