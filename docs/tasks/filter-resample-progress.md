# filter-resample: resample with windowed sinc and quantize signed PCM

## Implementation

Add phase-normalized Blackman-Nuttall windowed sinc interpolation from 8–192 kHz to 8–192 kHz. Scale support and cutoff for decimation. Use exact integer sample positions and a bounded phase cache. Add 2–32 bit signed PCM conversion and optional seeded triangular dither.

## Verification

Four isolated Rust tests and the generated example script passed. Disabling cutoff scaling failed no_alias. Adding the two uniform draws instead of subtracting failed integer_conversion. Changing DC normalization failed phase_and_dc.

Measured unit sine waves, 125 ms duration, excluding 20 ms at each end. Worst relative RMS error over six tones at 1, 10, 25, 50, 75 and 88 percent of the lower Nyquist frequency. Alias levels are the largest output RMS relative to the input full-scale sine over five tones above the new Nyquist frequency.

| kHz | Passband error | Alias dBFS |
|---|---:|---:|
|48 → 16|4.42e-7|−126.22|
|48 → 44.1|1.18e-6|−116.05|
|44.1 → 48|1.62e-6|N/A|
|192 → 8|6.03e-7|−120.41|

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Point samples of frequency response only. Measurements exclude constant-extension transients and dither. Output length rounds up. Raw example PCM uses sign-extended i32 words. No listening or ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.dsprelated.com/freebooks/pasp/Windowed_Sinc_Interpolation.html
- https://en.wikipedia.org/wiki/Window_function
- https://en.wikipedia.org/wiki/Dither

## Repository checks

On Linux, cargo test passed (703 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-resample passed (1/1) with the pinned ffmpeg toolchain.
