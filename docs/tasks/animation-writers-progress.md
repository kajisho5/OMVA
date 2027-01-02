# Animation writers

Based on main c796241. The example imports the standalone module directly. No changes to programs, library exports or shared codecs.

## Implementation and acceptance

- Accept absolute integer presentation ticks, the final end tick and total plays (zero for infinite). Derive each duration including the final hold. Convert exactly to centiseconds, fractions or milliseconds. Return a reason when a field cannot represent the request. Only GIF counts repeats after the first presentation.
- GIF generates palettes by variance partitioning and nearest-colour centroid refinement, with optional integer Floyd–Steinberg diffusion. Preserve exact colours when possible, skip unchanged pixels, anticipate erasures using disposal and retain delays on identical frames. The first display establishes the screen.
- APNG reads and writes animations including separate default images, RGBA8/16 and zero denominators. Use OMVA PNG for raster coding and decoding, handle permitted early frame controls, crop changed rectangles and choose disposal by the next frame. Include hidden RGB changes.
- Animated WebP writes lossless replacement rectangles on the even offset grid, including the alpha channel. A hold needs only a single pixel. Existing OMVA still image coding is reused in all three paths.

## Checks

- cargo test passed 1,095 tests. cargo test --example animation_writers passed 15 tests. cargo clippy, cargo clippy --example animation_writers and python3 .claude/skills/verify/check.py animation-writers passed.
- On Linux the generated 11 animations (60 frames) decoded identically in OMVA and FFmpeg n9.1-7-gb19b76de55-20261130 after normalizing invisible RGB. Repeated encodes were byte identical. Checked motion, holds, clear, fractional time, transparency, palette limits and differing dither results. Another four frames from an independent zlib writer tested OVER (half red on blue gives 128,0,127,255), PREVIOUS, BACKGROUND and denominator zero.
- Chromium 156.0.8078.79 ImageDecoder and canvas on localhost matched all 64 displayed RGBA frames and all play counts including infinite. All 58 integer-ms starts and durations matched. Chromium reports the six 1001/30000 s APNG delays as 33 ms each. OMVA retained the exact fractions. The browser measurement was a separate experiment outside the standard library test suite.
- Independent fractional arithmetic on four 73-frame APNG signals at 48×32, 8/16 bits, with and without poster, split and empty data chunks and all blend/disposal combinations matched all 292 displays and timing through re-encoding. FFmpeg matched 146 nonposter displays and reported separate posters as unimplemented. ImageMagick 7.1.1-43 verified both poster images. In a separate WebP experiment, FFmpeg decoded the individual lossless patches. Independent composition matched all 578,612 bytes of 17 frames including RGB under zero alpha. Output was 35,408 vs 575,024 bytes for full frames on this sparse signal.
- All 4,611 distinct damaged APNGs rejected (515 proper prefixes, 2,048 inconsistent counts with correct CRCs and 2,048 single-bit changes). Also rejected off-grid delays, out-of-range counts and fractional GIF alpha.
- Scratch APNG faults detected by the animation tests included using the poster as initial pixels, PREVIOUS as NONE, wrong numerator, omitting the background clear, forcing OVER, dropping the last changed pixel, rejecting valid early fcTL and starting sequence numbers incorrectly. WebP tests caught eight more involving blend, disposal, offsets, alpha flag, background order, duration, duplicate-frame area and odd origins. GIF tests detected incorrect disposal, missing erasure coverage, retained approximate colours in an exact image and changing the right diffusion weight from 7 to 2. No mutants retained.

## Limits and remaining checks

GIF offers binary transparency and loses colour precision above the available palette. Short delays can be clamped by viewers. The example uses RGBA8 input, at most 65,536 frames and 64 Mi pixels total. The direct APNG API allows 256 MiB decoded pixels including posters. WebP sides are limited to 16,384. No macOS, Windows, Firefox or Safari run. No claim about wall-clock scheduling.

## Sources

- https://www.w3.org/Graphics/GIF/spec-gif89a.txt sections 18–23, 26 and Appendix F
- https://www.cs.cmu.edu/~ph/ciq.ps.gz palette design
- https://perso.liris.cnrs.fr/victor.ostromoukhov/publications/pdf/SIGGRAPH01_varcoeffED.pdf Fig. 1
- https://www.w3.org/TR/png-3/ sections 4.9, 5.5, 11.3.6 and Table 7
- https://www.rfc-editor.org/rfc/rfc9649.html sections 2.3–2.4, 2.7 and 3.4
