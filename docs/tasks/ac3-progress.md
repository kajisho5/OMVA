# AC-3 and E-AC-3 progress

## Stage 1 — synchronization and error detection

From main 60d1061. Source: [ETSI TS 102 366 V1.4.1](https://www.etsi.org/deliver/etsi_ts/102300_102399/102366/01.04.01_60/ts_102366v010401p.pdf), clauses 4, 6, 7 and Annex E. No implementation sources consulted. The ETSI publication directory lists only the PDF. No official streams identified there.

Check sync word, bsid, sample rate, size, mode, LFE, substream identification, block count and CRC remainders before audio parsing. Two unit tests passed. ffmpeg 9.1 generated 18 streams at 192 kb/s, AC-3 and E-AC-3 at 32, 44.1 and 48 kHz with 1, 2 and 6 channels. All 126 frames passed framing and CRC. No PCM result yet.

## Stage 2 — side information, allocation and transforms

Added AC-3 and E-AC-3 bitstream information and audio frame parameters, grouped exponents, masking, delta bit allocation and both transform lengths. Extracted Tables 6.12, 6.14–16, 6.33 and E.1.9 from the ETSI text. Six unit tests passed, including a comparison of the two radix-2 transforms to the direct complex sums, a short-block delay check, table boundaries, differential exponent limits and header checks. These units are not yet a PCM decoder.

## Stage 3 — PCM decoding

Added grouped and signed mantissas, per-channel dither (§6.3.4 permits different sequences), ordinary coupling, stereo rematrixing and overlap. Unmixed planes are in coding order with dialogue level reported separately. No player gain, downmix or dynamic range compression. The example writes interleaved speaker-order s16le. Eight unit tests passed.

|Generated input|AC-3 fully decoded|E-AC-3 fully decoded|Maximum absolute PCM difference vs ffmpeg 9.1 across full streams|
|---|---:|---:|---:|
|192 kb/s 600 Hz, 3 rates × 1/2/6 channels|5/9|9/9|6|
|448 kb/s independent two-tone channels, same matrix|6/9|9/9|138|

Seven AC-3 streams violate §4.5(1). At 192 kb/s this affects 44.1 and 48 kHz mono (first rejection frame 6) and stereo (frame 0). In a diagnostic copy, tracing the end of block 1 showed 4,295 vs 4,176 bits for the first 44.1 kHz mono failure and 3,990 vs 3,840 at 48 kHz mono. Continuing the trace yielded every sample within 4 counts for all four files. At 448 kb/s all three six-channel AC-3 streams fail the boundary in frame 0. Production rejects these, retaining both §4.5 buffer constraints.

Unsupported E-AC-3 features include additional or dependent substreams, adaptive hybrid transform, spectral extension, enhanced coupling and transient processing. No official test archive found.

## Stage 4 — AC-3 encoding

Long transforms (§7.2.3.2), one D15 spectral envelope per channel across six blocks, no coupling or dither, a shared SNR search, grouped mantissas, both buffer constraints and both CRCs. The initial reverse CRC computation omitted the initial two bytes. The crc_regions regression checks the two zero remainders and single-byte damage. 44.1 kHz alternates word counts using accumulated fractional words. Input is interleaved s16le, 1,536 samples per channel per call, one of 32/44.1/48 kHz, mono, stereo or 5.1, Table 4.13 rates of at least 48 kb/s per channel. No automatic final padding. Delay 256 samples, LFE limited to seven spectral bins.

Eleven unit tests passed. Generated integration test ran against standalone release builds. Cross-decoded nine Rust streams (54 frames) through OMVA and ffmpeg 9.1, maximum difference one s16 count. Checked source RMS per channel after compensating delay. Compared all samples for 18 external streams, including 5.1 AC-3 with a mono source, and verified the three separate 448 kb/s 5.1 boundary rejections. No multichannel downmix or target loudness processing.

## Stage 5 — hostile data and regression tests

20,000 changed, truncated, repeated or exchanged frames, including mutations with regenerated CRCs to reach block syntax. 4,064 yielded PCM and 15,936 errors, maximum 22.774 ms. 20,000 similarly modified mono PCM buffers, 10,000 encoded and decoded, 10,000 length errors, maximum 26.938 ms. Combined peak RSS 8,448 KiB. No panic or timeout. Tested 29 faults in temporary builds. An incorrect initial exponent limit of 14 survived, then failed after adding a silent-envelope test. All eleven unit tests now pass on unmodified builds.

## Stage 6 — speed and quality

Precompute the cosines of §7.2.3.2, accumulate independent bins with the same summation order and reuse a phase table in both inverse transforms. Every timed bitstream and PCM file matched baseline byte for byte. Repeated the generated comparisons successfully. cargo clippy for the library and both examples passed.

30 frames per case, mono or multichannel generated two-tone signals, median seconds of three interleaved release runs including startup and file I/O on a shared machine. ffmpeg 9.1 encoded at the same nominal rate. Decoding uses the same Rust elementary stream throughout.

|Rate, channels, kb/s|Operation|Before|After|ffmpeg -threads 1|ffmpeg default|
|---|---|---:|---:|---:|---:|
|32k 1 96|encode|0.5755|0.0157|0.0320|0.0390|
|44.1k 2 192|encode|1.2953|0.0427|0.0440|0.0687|
|48k 2 192|encode|1.2730|0.0399|0.0321|0.0347|
|48k 6 448|encode|2.6028|0.0643|0.0332|0.0339|
|32k 1 96|decode|0.0114|0.0042|0.0323|0.0325|
|44.1k 2 192|decode|0.0158|0.0104|0.0675|0.0675|
|48k 2 192|decode|0.0196|0.0077|0.0793|0.0323|
|48k 6 448|decode|0.0321|0.0092|0.0324|0.0338|

Summed medians 5.7466 to 0.1626 s encoding, 0.0789 to 0.0315 s decoding. Encoding was slower than ffmpeg at 48 kHz, especially 5.1. Short process timings are sensitive to scheduling.

Sample SNR vs original using ffmpeg decoding after compensating 256 samples of delay. Counted 30 coded frames, excluding the extra ffmpeg flush frame. For equal SNR estimated ffmpeg size by linear interpolation between adjacent rates. Timings at both endpoints include the flush.

|Case|Rust dB / bytes|ffmpeg dB at bracketing rates|Estimated ffmpeg bytes|ffmpeg seconds at endpoints|
|---|---:|---|---:|---|
|32k 1|50.34 / 17280|58.72 at minimum 32 kb/s|No match, 5760 already better|0.0158|
|44.1k 2|43.57 / 25076|39.37–44.81 at 56–64|8122|0.0322–0.0862|
|48k 2|44.81 / 23040|41.55–49.33 at 64–80|8485|0.0322–0.0321|
|48k 6|45.55 / 53760|43.39–50.62 at 160–192|20350|0.0323–0.0320|

The fixed spectral envelope and uncoupled encoder cost about 2.6–3.1 times the bytes at comparable waveform SNR on these signals. No perceptual quality claim.

## Repository checks

`cargo test` passed 670 tests. Both example test targets compiled (zero tests). `cargo clippy` and the example checks were clean. `python3 .claude/skills/verify/check.py ac3` passed with ffmpeg 9.1 in 10.1 s.

## Spectral extension follow-up

Implemented E-AC-3 spectral extension from §§E.1.3.3 and E.2.6. Added band structure, coordinate reuse, ordinary coupling and rematrix boundaries, translation with wrapping, RMS noise blending and attenuation. Extracted Table E.2.12 from the same ETSI text. Added checks of its monotonicity and a midpoint value.

13 isolated tests passed. Generated six mono streams from the syntax, using three extension ranges with and without attenuation. All 9,216 output samples matched ffmpeg 9.1 to one s16 count or better. Noise blending was checked separately with a known noise value. No external comparison of multichannel extension with coupling or of random noise sequences. All original integration comparisons and three expected rejections still passed.

Repeated 20,000 frame mutations and 20,000 PCM mutations, unchanged counts, maxima 26.831 and 32.525 ms. Additional runs seeded by 27 generated spectral extension cases including noise: 6,562 of 20,000 frames and 10,000 of 20,000 PCM inputs yielded audio. Maximum 32.053 and 39.346 ms, peak 8,448 KiB. No panics or timeouts. Five more temporary changes tested. A range check mutation escaped initially because the test packet also ended early. Added enough backing bytes to isolate that check.

## Repository checks after spectral extension

`cargo test` passed 672 tests. Both example test targets built (no additional tests). `cargo clippy` and clippy on both examples were clean. `python3 .claude/skills/verify/check.py ac3` passed in 10.2 s, including the six new spectral extension comparisons.

## Next

No merge requested. Remaining E-AC-3 exclusions include dependent and additional substreams, adaptive hybrid transform, enhanced coupling and transient processing.
