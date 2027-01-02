# Scopes review of #147

| Reference | Result | Limit |
| --- | --- | --- |
| BT.709-6 Table 3 matrix, full range by API contract | Use integer coefficients until final half-up pixel rounding. A neutral RGB ramp previously produced two chroma positions. It now plots at the centre alone. | No limited range, primaries or transfer selection |
| Rectangular DFT | Reuse adjacent columns for identical windows. A 513-sample impulse distinguishes repeated and new starts. | No Nyquist row or alternate window |
| PCM and chromaticity | Tested full scale, one frame, 8 channels, silence, phase and red xy | No spectral locus or true-peak interpolation |

The neutral ramp regression failed before repair. Both isolated scope tests passed. Twelve functional mutations detected after adding green (0,96,0) and exactly 512 silent samples. Mutated three matrix coefficients, rounding, chroma denominator, range, minimum window, repeated column copy, window start, phase channel, peak divisor and plot color.

Python seed 147 produced 512 planar RGB, YUV444/422/420 files, 8–16 bits, 1x1 through 99x91 bounds, odd grids included. All 512 complete vectorscopes agreed with separate NumPy equations. Zero wrong or rejected. FFmpeg and ImageMagick each returned exact PPM pixels for 24. Four truncated inputs per file including empty gave 2048 refusals, no false success, panic or 6 s timeout. No official raster goldens identified. No full-size video performance sweep.

Mixed run 11.40 s and 33936 KiB peak child RSS. The original example's 12 kHz tone matched the hand-computed raster and pre-change bytes. Its single 512-sample window now runs once instead of 256 times. Example elapsed time 69.5 to 2.8 ms, 8448 KiB both times, one local run each.
