# filter-stretch: change tempo and pitch and control noise and level

## Implementation

Implement shared-offset waveform similarity overlap-add, independent pitch change by stretching and windowed resampling, noise-profile suppression in overlapping cosine transforms, and linked peak gain control. The raw example exposes tempo, pitch and level.

## Verification

Three isolated Rust tests and the generated audio tests passed. Checked frame counts and positive crossings of a 400 Hz signal at two tempo and two pitch factors, unity reconstruction with zero suppression, matched noise attenuation, linked peak response, invalid factors and boundary formats. Using the wrong time ratio failed cycles. Disabling noise subtraction and ignoring the gain envelope each failed levels.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Tempo uses a 10 ms hop, squared error over candidate overlaps and a 5 ms search each side. Requires 40 ms input for non-identity processing, with factors from 0.25 to 4. The noise estimate assumes a separate stationary noise-only example. Gain control targets peak level. Perceptual quality, transient behaviour on complex material and ffmpeg comparisons are unverified. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.mdpi.com/2076-3417/6/2/57
- https://www.dsprelated.com/freebooks/pasp/Windowed_Sinc_Interpolation.html
- https://en.wikipedia.org/wiki/Discrete_cosine_transform
- https://en.wikipedia.org/wiki/Automatic_gain_control
- https://en.wikipedia.org/wiki/Wiener_filter

## Repository checks

On Linux, cargo test passed (702 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-stretch passed (1/1) with the pinned ffmpeg toolchain.
