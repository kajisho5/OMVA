# filter-motion: interpolate motion and retime frame sequences

## Implementation

Add frame blending, motion-compensated interpolation using symmetric block matching, and on-demand playback with rational speed, reverse and finite repeat count. Output samples are addressed by index without allocating the repeated sequence.

## Verification

Three isolated Rust tests and the generated raw frame script passed. A translated line is a single midpoint line with motion compensation and two dim lines with blending. Verified fractional translation, constant midpoints for 8–16 bit odd RGB and YUV images, a reversed repeated half-speed ramp, double speed and invalid durations. Flipping a displacement sign failed translation. Disabling reverse or dropping fractional time failed timeline.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Exhaustive bounded integer search uses summed absolute differences, shortest displacement on ties, replicated edges and bilinear sampling. No scene cut or occlusion model. Playback assumes constant frame rate and holds the last sample to the clip boundary. Throughput on long sequences and ffmpeg comparison are unverified. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://en.wikipedia.org/wiki/Block-matching_algorithm
- https://en.wikipedia.org/wiki/Motion_compensation
- https://en.wikipedia.org/wiki/Bilinear_interpolation
- https://www.w3.org/TR/compositing-1/

## Repository checks

On Linux, cargo test passed (702 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-motion passed (1/1) with the pinned ffmpeg toolchain.
