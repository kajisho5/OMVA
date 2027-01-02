# Independent review of #176

[RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html) key frames only.

| Item | Result / gap |
|---|---|
| §9 frame tag | Checked 14-bit dimensions and 19-bit partition bound. 16 Mi pixel implementation limit. |
| §§11–13 prediction and tokens | Checked edge predictors, DC and signs by independent 4×4 mean reconstruction. No AC, inter frames, depth or subsampling options. |
| Partition assembly | Removed simultaneous full token and output buffers. Regression on extracted old assembly failed to reuse reserved space. No decoded pixel discrepancy found. |

* Seed 176, 512 Python-generated raw 8-bit 420 images including 1×1, both 16,383×1 orientations, 4,096² and odd sizes. Independently padded with edge samples, summed and rounded using integer arithmetic. Wrapped raw output in IVF. FFmpeg 9.1 native VP8 and libvpx each matched all 512 planesets exactly, 0 wrong, 0 refused.
* All 2,048 short or oversized plane cases refused without panic, false success or 10 s timeout. End-to-end 42.46 s, maximum child RSS 174,068 KiB. Separate 4,096² encoder comparison gave identical 2,513,293 bytes, RSS 30,528 → 28,020 KiB and 0.380 → 0.333 s in one run.
* Both isolated Rust tests passed. Of 15 mutations, 14 detected after strengthening header, mode and rounding checks. Changing initial chroma top storage survived because the top row ignores it and overwrites it before use.

No separate official raw encoder corpus, full workspace or cross-platform check verified.
