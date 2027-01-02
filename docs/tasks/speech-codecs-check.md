# Independent review of #186

| Specification | Result and gaps |
|---|---|
| RFC 4867 §§5.3, 4.4.3 | Reading previously rejected nonzero padding. Ignore the three header P bits and unused speech tail bits as required, while enforcing FT, Q and exact length. Emit zero padding. Unsupported frame types including NO_DATA remain out of scope. |
| RFC 3551, RFC 3952 | Inspected G.723 Z, G.729 layout and iLBC sizes. Wire fields only. No synthesis, concealment or comprehensive parameter checks. LC3 is still opaque. |
| [A2DP appendix B](https://www.bluetooth.org/docman/handlers/downloaddoc.ashx?doc_id=457083) | Checked four-band prototype table 12.23 and matrix synthesis. Cache both cosine matrices per call. Mono 16 kHz, SNR, bitpool 64 only. |

* Seed 186, 512 BlueZ sbcenc files with 1–16 frames of silence or random PCM at varied amplitudes. Independent matrix synthesis using PDF coefficients and nearest rounding matched all 512 inputs and 512 OMVA outputs exactly. No refusal. BlueZ sbcdec and native FFmpeg 9.1 each decoded every output. Each had 27 exact and 485 numerically different reconstructions, peak difference 8 PCM units. Agreement with the equation does not certify Bluetooth conformance.
* All 2,048 last-frame sync, pool, CRC and scale corruptions refused without panic, false success or 10 s timeout. Overall 23.38 s, peak child RSS 28,572 KiB. On 2,048 consecutive frames decode/encode/decode took 0.195 → 0.033 s with identical encoded and reconstructed bytes.
* AMR regression failed before. Five isolated tests, the original example and 12/12 mutations passed including empty, one sample, silence and impulse checks.

No official corpus verified, random external runs only for SBC. No full workspace or platform matrix.
