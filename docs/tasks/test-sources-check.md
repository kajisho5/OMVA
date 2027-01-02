# Test source review of #161

| Basis | Result | Gap |
| --- | --- | --- |
| Linear ramp and BT.709 | Integer half-up gradient, neutral chroma and equal luma across RGB and YUV layouts | Color matrix rounding for arbitrary non-grey signals not exhaustively tested |
| Real inverse DFT | Mirror coefficients about the integer delay instead of evaluating both sides | Circular symmetry only |
| Other sources | Existing examples for bars, fractal escape, seeded noise, chart carry and PCM passed. Added single-frame eight-channel full scale. | No broadcast conformance signal |

The original 8-bit YUV midpoint was 127 when the same RGB gradient produced 128. Both new tests passed after repair. Twelve changes to rounding, direction, length, peak, midpoint, both sampling axes, mirror range, inverse normalization, gain weights and both PCM endpoints were detected.

Seed 161. Python supplied 512 randomized gain files and corresponding gradient requests at 8–16 bits, all four layouts and both directions, including 1x1. All image codes exact, 512 symmetric FIR vectors agree with NumPy irfft at absolute tolerance 1e-12, no wrong or rejected inputs. FFmpeg and ImageMagick both reproduced 20 first planes in test-only 16-bit PGM envelopes. Four invalid arrays per request (empty, one, nonfinite and excessive) yielded 2048 refusals without panic, false success or 6 s timeout. No official suite identified.

Mixed run 8.87 s, peak child RSS 33664 KiB. Combined 4096-square 16-bit 420 gradient and 4096-tap maximum FIR test went from 666 to 560 ms, 83140 to 83004 KiB. FIR bytes identical. Gradient ties intentionally corrected.
