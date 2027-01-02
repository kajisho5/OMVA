# Independent review of #169

RFC 9924 (https://www.rfc-editor.org/rfc/rfc9924.html), Appendix A and sections 5–6.

| Item | Result and gaps |
|---|---|
| AU, PBU and primary frame | Checked signature, length boundaries and reserved fields. Only one primary 422-10 picture. |
| Frame header and tile (figures 15, 19–21) | A valid repeated tile length from liboapv caused a refusal. Read the unaligned copy and require equality before slicing. Preserve the original writer. Tile dummy bytes are unrestricted. |
| Components and reconstruction | Neutral output verified. No nonzero pixel claim given the block indexing in 6.3.1. Multiple tiles, matrices, color description and rate conformance remain outside this test. |

* Seed 169, pinned FFmpeg 9.1 liboapv, QP 1–61, widths 32–256 and heights 32–128 in steps of 16. 512/512 neutral frames exact, 0 wrong, 0 refused. Re-encoded each and read back every sample with the native FFmpeg decoder. An independent Python reader checked AU/PBU, dimensions, tile header and component lengths on all 512, not pixels. A separate 320×192 multi-tile probe was refused.
* 2,048 damaged inputs (signature, copied length, reserved/alignment and tile header) all refused, no false success, panic or 10 s timeout. Whole comparison including subprocesses took 32.26 s, maximum child RSS 31,996 KiB. No second tile allocation.
* Regression failed before the fix. Isolated Rust tests cover 1×1 refusal, 2×1, 18×17 and 256×128. Detected 12/12 injected changes to length handling, reserved bits, profile, format, header, dimensions and neutral output.

No separate official corpus verified, maximum resource case, full suite and cross-platform runs outstanding.
