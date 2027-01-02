# dts progress

## Stage 1 — DTS core

Read core headers, side information, transient scales, Huffman, block and linear quantizers, sum/difference channels and LFE. Reconstruct up to 5.1 with a stateful 32-band filter bank and LFE interpolation. Write signed 24-bit PCM. Source: ETSI TS 102 114 V1.6.1, clauses 5, C.3 and D. Earlier official V1.2.1 resolves missing D65 and duplicated D129 labels. Annex D.10 omits the VQ and ADPCM coefficient tables, so frames that need them fail explicitly.

Eleven focused tests passed. On 45 FFmpeg 9.1 generated streams with nine sample rates and five layouts, peak deviation was 7 signed 24-bit units, worst RMS 1.43. A separate 67 streams had peak deviation 9 over 454,656 samples. All 67 corresponding ADPCM examples were rejected with a reason.

## Stage 2 — Performance and robustness

All 2,709 entries in 62 Huffman trees match ETSI TS 102 114 V1.2.1 D.5. Optimize single-bit reads and filter bank arithmetic, retaining exactly the same output. The end-to-end wall time varied with contention, including a stereo regression in the three-run comparison.

### DTS core decode speed

Generated ten seconds of 48 kHz floating-point PCM with per-channel tones, impulses, and seeded noise. Encoded each layout with FFmpeg 9.1 `-c:a dca -strict -2 -b:a 1411200 -f dts`. Each file decodes to 938 blocks of 512 samples per channel including padding. The table gives median wall time in milliseconds for three fresh processes after one warm-up, including file I/O and packed s24le output. Rust used `rustc --edition=2021 -O -C overflow-checks=yes` with one decoding thread. FFmpeg 9.1 used `-c:a dca -core_only 1 -f dts` with default threads and with `-threads 1` before the input. Timings are specific to this shared host.

| Input | DTS bytes | PCM bytes | Rust before | Rust after | FFmpeg default | FFmpeg 1 | Speedup | Peak / RMS difference (s24 units) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Stereo | 1767192 | 2881536 | 40.8 | 43.2 | 68.0 | 81.4 | 0.94× | 8 / 1.70 |
| 5.1(side) | 1767192 | 8644608 | 144.1 | 120.6 | 82.8 | 75.0 | 1.19× | 8 / 1.53 |

Rust produced identical PCM bytes before and after optimization in all runs. The FFmpeg thread settings also yielded identical PCM to each other. Differences above compare Rust with FFmpeg. Rust PCM SHA-256 digests follow.

- Stereo `eb81adfd13d8292f5c8dabfb96c1aa1df91cfc756e7d9c9d84e58c9410593000`
- 5.1(side) `b5ff51d814d43dc6bf4837c2318a249b953b8eb6edd4362aa9621b0fc8169aba`

Host contention affected wall times. A separate median of nine runs gave 42.1 to 31.3 ms for stereo and 119.4 to 131.9 ms for 5.1. These measurements do not establish a consistent end-to-end speedup. An isolated filter check matched all 30,000 arrays bit for bit and reduced median time from 103 to 81 ms per 100,000 calls over seven runs.

### DTS core robustness and comparisons

FFmpeg n9.1 produced 134 four-frame DTS core streams from synthetic PCM ramps, seeded noise and channel-specific impulses. The set includes nine supported encoder rates from 8 to 48 kHz, mono, stereo, quad, 5.0 and 5.1, with and without ADPCM. FFmpeg declined four additional 5.1 encoding requests at 384 and 512 kbit/s. These requests are excluded.

The decoder and CLI accepted all 67 examples without ADPCM. The 67 ADPCM examples returned explicit unsupported results for the unavailable predictor table. Rates, channel counts and sample counts matched all supported examples. Comparing signed 24-bit WAVE-order samples with FFmpeg's default core-only decoder gave 151,116 exact matches and 303,540 differences in 454,656 samples. The maximum absolute difference was 9 units. Peak differences for 1, 2, 4, 5 and 6 channels were 7, 7, 9, 9 and 8 respectively. These figures concern FFmpeg's default decoding path. Its optional bitexact mode produced different values.

Two optimized Rust runs with overflow checks and a 600,000 KiB address-space ceiling each processed 24,000 changed inputs from the 67 supported seeds. Groups of 3,000 covered the following cases.

|Target|Accepted|
|---|---:|
|Whole frame changes, missing, repeated or exchanged bytes|921|
|Sync, frame type, count, size, layout, sampling rate and bitrate fields|373|
|Flags and initial channel fields|1073|
|Side information region|656|
|Payload bit flips and zero or all-one runs|2336|
|Changed lengths with rewritten size, swapped words and byte reversals|968|
|Frame removal, duplication, exchange, truncation or replacement|1834|
|Corruption later in a multiframe stream|928|

Every accepted result contained nonempty, complete interleaved groups with signed 24-bit samples. No independent PCM oracle was applied to damaged streams. There were 9,089 accepted results and 14,911 errors per run. Neither run panicked or exceeded ten seconds per mutation. Maximum measured call time was 18.66 ms and peak RSS was 10,752 KiB. The 83,970,644-byte accepted output logs were identical across both runs and the earlier build.

## Stage 3 — Repository checks

On Linux, cargo test passed 710 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py dts passed with the pinned FFmpeg 9.1 build in 13.2 s for the comparison script.

## Next

Review the draft and the documented coverage limits.
