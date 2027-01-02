# Independent review of #182

| Reference | Result / gap |
|---|---|
| [YUV4MPEG2](https://wiki.multimedia.cx/index.php/YUV4MPEG2) | A tab after the magic was previously accepted despite the required ASCII space. Require the ten-byte signature, printable ASCII and decimal digits. Validate all frame lengths before reserving the output. Still a strict progressive subset without extension tags. |
| [TN2162](https://developer.apple.com/library/archive/technotes/tn2162/_index.html), [Microsoft P010](https://learn.microsoft.com/en-us/windows/win32/medfound/10-bit-and-16-bit-yuv-video-formats), r210/R10k | Check ten-bit word padding directly, including partial and unused v210 words. Keep the existing strict zero-padding contract. No QuickTime range mapping or arbitrary strides. |
| UYVY, YUY2, NV12 and Hap | Original literal vectors, size checks, BC1 truncations passed. No compressed or multi-section Hap coverage. |

Python seed 182, 512 8-bit streams with 1–4 frames, varied rate, even dimensions, 420jpeg/422/444. All 512 were byte-exact through OMVA. Pinned FFmpeg and mjpegtools yuvfps in header-only mode each read back every payload exactly. Zero incorrect or refused. All 2,048 malformed headers rejected without panic, false success or 10 s timeout. Comparison took 20.73 s with peak child RSS 28,332 KiB.

The tab regression failed before. Isolated Rust tests also flip every padding bit in small all-ones frames, include 1×1, and the example covers odd Y4M. Detected 12/12 mutations. A 4,096² P010 zero frame took 0.540 s and 99,392 KiB peak RSS before, 0.158 s and 50,236 KiB after removing the temporary packed copy.

No official suite verified, randomized interoperability here covers Y4M only. No full workspace or cross-platform run.
