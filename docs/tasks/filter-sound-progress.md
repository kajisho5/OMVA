# filter-sound: process multichannel audio and route channels

## Implementation

Implement second-order low-pass, high-pass, peaking and shelving filters, linked compressor, gate and split-band de-esser. Include fades, overlapping crossfades, single-tap delay, mixing, equal-power mono pan, 5.1/7.1 downmix and split/join. The example uses interleaved f64 little-endian audio.

## Verification

Four isolated Rust tests and the synthetic example tests passed. Measurements cover DC, quarter-rate and Nyquist responses, compression ratio and gate range, de-essing, impulses and routing, 1–8 channels and 8–192 kHz boundaries. Flipping the shelf numerator sign failed gains. Changing the compression slope failed levels. Swapping back channels failed routing.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Each call processes a complete block starting at rest. No implicit clipping. Stereo downmix expects L R C LFE SL SR [BL BR], drops LFE and uses 0.5 for each side and back component in 7.1 to preserve their combined power. Delay up to ten seconds. No listening tests or ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.w3.org/TR/audio-eq-cookbook/
- https://en.wikipedia.org/wiki/Dynamic_range_compression
- https://www.w3.org/TR/webaudio-1.0/
- https://en.wikipedia.org/wiki/Noise_gate
- https://en.wikipedia.org/wiki/De-essing

## Repository checks

On Linux, cargo test passed (703 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-sound passed (1/1) with the pinned ffmpeg toolchain.
