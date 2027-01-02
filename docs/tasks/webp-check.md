# Independent check of #121

| RFC 9649 | Finding |
| --- | --- |
| §2.7 extended format and ICCP ordering | A VP8X file claiming a missing profile succeeded as sRGB. Regression reproduced on the original reader. Reject the contradiction before reconstruction. A supplied profile still returns unsupported. |
| §2.7 animation | Reuse the decoded RGBA buffer when a frame replaces the entire canvas. Added checks for asymmetric loop bytes, linear dark values and opacity rounding. |
| §3 VP8L | Checked lossless samples, signature, version and maximum side. Exhaustive entropy group and 64 Mi pixel limit testing remains open. |

No official archive located in the RFC. Seed 121, FFmpeg 9.1 lossless RGBA with varying alpha and quality, sizes 1–100 including odd sides. 512 exact, zero wrong or rejected. Also round-tripped 16384×1 in OMVA. Both FFmpeg and ImageMagick reproduced all 32 selected OMVA stills exactly. 2052 damaged inputs (truncation, signature, version and FourCC) rejected without output, panic or timeout. 32.03 s elapsed, peak child RSS 33264 KiB. No independent exhaustive lossy interpolation or animated blend comparison.

One 4096×2048 transparent full replacement, optimized standalone build with overflow checks, identical output. Wall time 485 to 378 ms and peak RSS 99532 to 66756 KiB in a single local trial.

18 focused cargo tests passed and 18 isolated tests passed after adding assertions. Injected 12 faults in ICC checks, rectangle bounds, disposal, replacement, background, loop endianness, duration, padding, opacity, transfer curve and dimensions. All 12 detected after adding loop and dark blend coverage. An additional VP8 height byte swap survived the lossless unit suite.
