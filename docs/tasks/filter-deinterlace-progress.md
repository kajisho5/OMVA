# filter-deinterlace: separate fields, double frame rate and reverse pulldown

## Implementation

Add field separation and weaving, motion-adaptive double-rate reconstruction, 2:3 telecine and inverse telecine, scan classification and duplicate detection. The raw example can return both progressive frames in temporal order. A 60-field/s input gives 60 progressive pictures/s.

## Verification

Four isolated Rust tests and the generated example tests passed. Verified alternating fields from either parity, exact ten-field sequence, recovered originals, damaged repeat rejection, static and moving rows, invalid lengths and odd dimensions across all depths and layouts. Changing the interpolation neighbour or tolerance boundary failed moving_and_static. Substituting the wrong repeated picture failed cadence.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Supply field order and aligned groups of four or five pictures. Inverse telecine requires exact repeats. Chroma rows in 4:2:0 alternate by field, with a single chroma line retained for both outputs. Detection uses moving vertical extrema and returns inconclusive when static. Thresholds and heuristic accuracy have not been assessed on camera footage. No timestamp handling or ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://en.wikipedia.org/wiki/Three-two_pull_down
- https://en.wikipedia.org/wiki/Deinterlacing
- https://en.wikipedia.org/wiki/Telecine

## Repository checks

On Linux, cargo test passed (703 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-deinterlace passed (1/1) with the pinned ffmpeg toolchain.
