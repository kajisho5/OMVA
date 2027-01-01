# Vorbis decoder progress

## Stage 1 — framing and probability model

Base main 60d1061. Sources: [Vorbis I, July 2020](https://xiph.org/vorbis/doc/Vorbis_I_spec.pdf) and [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533) §6. No other implementation source consulted. No official conformance set identified in the Xiph Vorbis documentation, release index or media index.

Implemented Ogg lacing, page CRC, chaining, least-significant-bit packing and Vorbis codebooks including sparse and ordered representations, both VQ lookups and the 2015 single-entry erratum. Five isolated tests passed. The generated framing check caught a CRC offset error (field begins at byte 22), now covered by a unit test. All 12 ffmpeg 9.1 generated Ogg streams parsed at 8/16/44.1/48 kHz and 1/2/6 channels. Audio synthesis not tested yet.

## Stage 2 — decoder setup

Implemented identification, comment framing, block sizes, codebook loading, floor 0 and 1 configuration, residue 0/1/2 cascades, submaps, coupling and mode checks (§§4–8). Cap the combined codebook entries and scalar lookup values at 4,194,304. Six isolated tests passed. All 12 generated streams parsed with expected channel counts, sample rates and block sizes (512/512, 512/1024 and 256/2048).

## Stage 3 — frequency-domain decoding

Implemented floor 0 LSP and Bark mapping, floor 1 piecewise integer reconstruction using the §10.1 table, residue 0/1/2, submaps and reverse polar coupling. Preserve the different packet exhaustion semantics in §§4.3.2 and 8.6.2. Eight isolated tests passed. All 272 generated audio packets produced finite spectral peaks. These checks do not establish waveform accuracy.

## Stage 4 — PCM synthesis

Implemented §4.3.7–9 IMDCT by factoring the cosine into Fourier sums and rotations. Added hybrid windows, center-to-center overlap, native Vorbis channel order, chained streams and Appendix A trim. The example writes interleaved f32le. Ten unit tests passed, including direct cosine sums and complementary windows.

For 0.54 s test signals, default ffmpeg 9.1 returned lengths differing by −256 to +448 samples per channel from the original PCM and final granule. With `-flags2 +skip_manual`, discarding half the initial short block and selecting the known source span, all 12 initial streams matched to 8.95e-8 absolute error or better. The generated integration test additionally uses independent channel frequencies, explicit speaker layouts, qualities 2/4/6 and multiple pages. All 18 streams (1 through 8 channels) matched the original length and every sample was within 2e-6 of ffmpeg, after channel reordering. Concatenating two links doubled the exact PCM. Altering the last byte failed CRC validation.

## Stage 5 — error handling and test sensitivity

Added exact one-band floor 0, silent and bad selector cases and explicit residue 0/1/2 vector layouts. All 12 unit tests passed. Of 27 temporary source changes, the tests caught 26 initially. The remaining change incorrectly skipped the merged classword when only channel two was active. After adding that case, layouts detected the change.

Ran 20,000 deterministic flips, deletions, duplications and swaps on twelve generated streams, recalculating the Ogg CRC for flips and swaps. 5,126 returned normally and 14,874 returned errors. No panic or 10 s timeout. Maximum 1.182 s and peak RSS 12,060 KiB. A successful return on a changed packet does not imply undamaged audio.

## Stage 6 — speed

Precompute Fourier rotations and the five possible windows after validating block sizes. Traverse independent butterfly pairs within each contiguous group. The 12 initial streams and four timing files gave byte-identical f32le before and after. All 18 generated comparisons still passed. A repeat of the 20,000 mutations gave the same success/error counts, maximum 0.469 s and peak RSS 12,220 KiB.

Eight seconds of a synthetic 311 Hz plus 1789 Hz signal per case, libvorbis quality 4. Wall seconds to decode to f32le including startup and I/O, median of three, release with overflow checks. ffmpeg 9.1 native Vorbis. Shared host, so timing noise is substantial for these short runs.

|Hz|Channels|Before|After|ffmpeg -threads 1|ffmpeg default|
|---:|---:|---:|---:|---:|---:|
|8000|1|0.02031|0.00562|0.05505|0.05091|
|44100|2|0.15937|0.02685|0.04978|0.05126|
|48000|6|0.44441|0.09853|0.07172|0.05272|
|96000|2|0.39935|0.07380|0.11681|0.06361|

Sum 1.02344 → 0.20480 s, down 80.0%. Still slower than ffmpeg default in the six-channel and 96 kHz cases.

## Repository checks

`cargo test` passed 671 tests. `cargo test --example vorbis_decode` built the example (no additional tests). `cargo clippy` and `cargo clippy --example vorbis_decode` were clean. `python3 .claude/skills/verify/check.py vorbis` passed in 9.8 s. No official archive located. Floor 0 and residue 0 were exercised with synthetic unit tests. Multiplexed Ogg and setup above the stage 2 limit are unsupported.

## Next

No merge requested. Review coverage limits before integration.
