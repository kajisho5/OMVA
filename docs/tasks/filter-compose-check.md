# Independent review of #128

| Requirement | Result and limits |
|---|---|
| W3C Compositing and Blending Level 1 §9, opaque backdrop | Straight source alpha and opacity scale the contribution. For coincident equal-format planes with uniform opacity, use the same code-unit interpolation as crossfade. |
| §10 separable modes | Compared normal, multiply, screen, difference, darken and lighten to the listed functions. No nonseparable modes or translucent backdrop. |
| ITU-R BT.709-6 | Checked 0.2126/0.7152/0.0722 luma and 1.8556/1.5748 differences. Full-range example, no broadcast calibration. |
| Transitions and drawing | Aligned crossfade now rounds (1+32)/2 to 17 in either direction. The old normalized route yielded 16. No guarantee for near ties in other floating-point paths, including masks or clipped origins. |
| Key and vignette | Checked projection and squared radius. No calibrated keying suite. |

A separate Python program generated 512 pairs (seed 128, four layouts,
1–31 by 1–33, 8–16 bits, random t=k/256). A scratch Rust driver used
the module for crossfade and normal overlay. Both matched the integer
oracle (x(256-k)+yk+128) div 256 for every stored sample. 512 correct,
0 wrong, 0 rejected. The direct path also avoids interpolation per luma
pixel and re-averaging each chroma cell.

The midpoint regression failed on the original code. Six focused tests
passed. In isolated rustc --test runs the tests caught 12/12 injected
faults after adding the missed vertical vignette assertion: multiply,
screen, alpha index, slide offset, spill, border, grid, radius sign,
rounding, tile width, interpolation direction and wipe condition.
Sources: https://www.w3.org/TR/compositing-1/ and BT.709-6 as linked by #128.
No complete official vector set established, no macOS or Windows run.

The Linux release example also matched 512 randomized even-code fade
or identical-input wipe cases, with no errors. 2048 wrong-length random
1×1 RGB inputs all returned errors with no output, panic or timeout.
This does not detect valid-length pixel corruption. FFmpeg and ImageMagick
read the planar grey ramp byte-for-byte. An 8192×4096 RGB8 fade took
18.42 s under load, peak child RSS across the script 492596 KiB.
cargo test, cargo clippy and python3 .claude/skills/verify/check.py
filter-compose have no final result yet.
