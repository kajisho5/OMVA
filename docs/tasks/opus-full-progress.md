# Opus decoder continuation

**Incomplete.** Based on main e7df6cc, incorporating #110 and #256. The 48 kHz decoder passes 3 of 12 complete vectors in stereo and 3 of 12 in mono. No external codec source read. No new tables copied. The inherited numeric tables, names and license remain in src/opus/celt/coefficients.rs.

## Changes

* Decoder::high_rejection adds a narrowband interpolator. Zero insertion by six, a 12th-order inverse Chebyshev low pass with 56 dB rejection from 4.5 kHz and 18 samples of delay give about 26 samples of low-frequency delay. Decoder::new retains the linear phase option. The example uses the new filter and accepts --mono for a signed average of the pair.
* Decoder::conceal takes explicit losses in units of 48 kHz samples per channel. Repeat a shared estimated period, fade to zero within 60 ms and blend into the next packet over 2.5 ms. This estimates the output waveform and does not reconstruct missing prediction state. Handle transitions between SILK and silent CELT with state reset and a squared window. No PLC substitution for unsupported packets.
* celt::redundancy locates the independently coded 5 ms tail and reads its prefix, accounting for medium band mapping to wide band. This is inspection only.

## Official comparison

Ran python3 tests/opus-full/vectors.py DECODE OPUS_COMPARE VECTOR_DIRECTORY RFC8251_TEXT with an optimized rustc build of the module and example with overflow checks, Xiph 1.5.2 comparison utility, all 36 SHA-1s verified. The command exits nonzero until all vectors pass. Both alternate reference outputs gave the same decisions. Each full result requires all packet ranges plus the PCM metric. First packet indices start at zero.

|Vector|Stereo|Mono|First failure or quality|
|---|---|---|---|
|01|unsupported|unsupported|0 CELT spectrum|
|02|pass|pass|41.6% / 41.1%, 1,185 ranges. Stereo error 0.801559 before, 0.153376 after|
|03|pass|pass|32.9% / 32.6%, 998 ranges|
|04|pass|pass|70.6% / 71.3%, 1,265 ranges|
|05|unsupported|unsupported|0 hybrid high band|
|06|unsupported|unsupported|0 hybrid high band|
|07|unsupported|unsupported|0 CELT spectrum|
|08|unsupported|unsupported|4 redundant CELT|
|09|unsupported|unsupported|4 redundant CELT|
|10|unsupported|unsupported|34 CELT spectrum|
|11|unsupported|unsupported|0 CELT spectrum|
|12|unsupported|unsupported|136 redundant CELT|

RFC 6716 §4.3.2.1 gives a distribution family and names a table but delegates integer Laplace decoding to code. §4.3.4.1 leaves the allowed pulse subsets unspecified. §4.3.4.4 does not define the split gain precision rule. §6 makes code authoritative and only named coefficient tables were permitted. Spectral decoding, hybrid synthesis and redundant audio transitions remain unsupported. No claim of conformance or of identical results on other systems.

## Robustness

All 22 Opus unit tests passed in isolation. Rejected 2,048 malformed frame counts. Of 4,096 deterministic packet body and configuration mutations, 1,061 decoded and 3,035 returned errors. No panic. A mutation need not be invalid. All eight planted defects detected in separate builds. These changed the fade, lag, loss limit, stereo mapping, interpolation gain, cutoff, redundancy bandwidth and direct mode transition. The loss limit and direct switch escaped initially. Added a 5880-sample request and a switch without preceding loss, then repeated all eight.

## References

* https://www.rfc-editor.org/rfc/rfc6716 §§4.2.9, 4.3.7, 4.4, 4.5, 6
* https://www.rfc-editor.org/rfc/rfc8251
* https://opus-codec.org/static/testvectors/opus_newvectors.tar.gz
* https://en.wikipedia.org/wiki/Chebyshev_filter#Type_II_Chebyshev_filters

Repository checks on Linux: cargo test passed (1,016 tests in the initial run), cargo clippy completed without warnings, and python3 .claude/skills/verify/check.py opus-full opus passed both components, including the latest Opus tests. The pinned ffmpeg build was n9.1-7-gb19b76de55.
