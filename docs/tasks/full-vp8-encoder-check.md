# Independent review of #232

| Reference | Check and scope |
| --- | --- |
| RFC 6386 §9 | Verified frame tags, partition sizes and 14-bit dimensions. IVF framing is an example contract. |
| §§10–19 | Compared complete reconstructed 8-bit 4:2:0 planes across quantizers, filters, edge extension, motion and rate modes. No independent proof of optimal motion search or bitrate convergence. |
| Raw input | The CLI silently discarded extra bytes, emitted a truncated IVF on early EOF and replaced existing reconstruction files before validation. Require a positive count and exact input length. |
| Resource use | Reserve the visible reconstruction once. Stage IVF and optional raw output in exclusive temporary files until EOF. Disk space scales with both outputs. A final destination I/O error can still leave partial data. |

The new CLI regression failed before repair and passed afterwards. It detected all 11 changes to validation, reads, chroma rounding, frame count, magic, publication order, rewinding and output handling. Nine isolated tests including math passed. Clippy passed for the example.

Python seed 232 generated 512 clips of 1–5 frames, including 1×1 and odd dimensions up to 131×99, random q0–127 or bitrate and auto or fixed loop filter. FFmpeg 9.1 native VP8 and libvpx each matched every reconstructed byte for all 512, zero wrong or rejected. All 512 IVF files were byte-identical to the original encoder output. All 2,048 truncated or overlong inputs rejected without output, panic or 10 s timeout. Combined 92.48 s, maximum child RSS 32,916 KiB.

Neutral 16383×1, 1×16383 and maximum-area 4096×4096 reconstructed exactly with unchanged IVF. The last case took 1.24 s after vs 1.42 s before in single runs, peak across both 145,572 KiB. No speedup claim. Other input formats unsupported. No official raw-to-VP8 encoder answer suite identified.
