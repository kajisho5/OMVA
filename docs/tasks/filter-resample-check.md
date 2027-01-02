# Independent review of #133

| Requirement | Evidence and gaps |
|---|---|
| Windowed sinc | Checked cutoff below the lower Nyquist, support scaling and phase normalization. The single-frame constant extension now repeats samples exactly without computing kernels. |
| PCM | Signed 2–32 bit rails checked. Dithering after clipping at −1 could turn an overloaded −2 into −127 at 8 bits. Preserve one quantizer step of headroom before adding noise, then saturate. Keep the draw order. |
| Duration and cache | Integer positions and ceiling length, cache bounded at 512 phases. No exhaustive coprime-rate timing. |

Sources: https://www.dsprelated.com/freebooks/pasp/Windowed_Sinc_Interpolation.html
and the triangular difference of two unit uniform variables.
Both regressions failed before repair. Six module tests passed.
Python verify reproduced the four rate pairs in #133, worst measured
relative RMS error 1.62e-6, largest alias level −116.05 dBFS.
No exhaustive official corpus established.

Python seed 132 varied 1–128 frames, 1–8 channels, 8–192 kHz and
2–32 bit signed output. Of 512 files, 512 matched independent integer
rounding and saturation, 0 wrong, 0 refused. All 2049 empty, partial-word
or nonfinite files failed without output, panic or timeout. FFmpeg and
Python struct read a same-rate f64le result. A 32 Mi-sample identity
run used 1049692 KiB peak child RSS. Releasing obsolete buffers reduced
this to 525388 KiB, 3.58 s under load, silent samples identical by cmp.
The example verification passed again.

Isolated rustc tests detected 12/12 implementation faults: cutoff,
normalization, dither sign, upper rail, minimum depth, constant extension,
overload clamp, phase sign, channel offset, remainder, scale and tap index.
The minimum depth mutation was repeated with the test range untouched.
Linux optimized isolated example with overflow checks and error stub.
No full cargo test, clippy, pinned check.py or cross-platform result.
