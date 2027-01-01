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

## Next

Exercise mutations and time both directions.
