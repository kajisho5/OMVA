# g7xx progress

## Stage 1 — Telephony audio

Implement G.711 A-law and µ-law (11/1988), G.722 subband ADPCM (11/1988) at 48/56/64 kbit/s and G.726 ADPCM (12/1990) at 16/24/32/40 kbit/s. Include synchronous companded G.726 output. Native streams use MSB-first G.726 packing and left-justified G.722 octets. Examples take signed little-endian 16-bit PCM.

The 12 focused tests passed. All 256 G.711 octets for both laws reconstructed identically to FFmpeg 9.1. The encoder applied the table decision intervals, differing at 964 A-law and 512 µ-law inputs out of 65,536. ITU G.722 Appendix II test data from the 09/2012 archive matched in all 17 ASCII files and both byte orders, with 151,296 exact active outputs plus reset markers. These tests bypass QMF per II.2. The full G.722 PCM path matched FFmpeg, including all three decoding rates.

ITU G.726 Appendix II (03/1991) matched all 112 comparisons, 32 encodes and 80 decodes including both laws, both reset and homing, overload, normal and cross-law paths. That covers 294,912 encoder symbols and 851,968 decoder bytes.

### G.726 interoperability limits

With FFmpeg 9.1, 8,192 samples per signal gave the following results. The 40 kbit/s sine (amplitude 14,000 and angular frequency 0.1 rad/sample) has a large cross-decoder error even though all official checks pass. Differences appear sensitive to scale adaptation rounding, saturation and 40 kbit/s quantizer boundaries and predictor leakage. This is based on black-box comparisons. The generated script measures a second failing 40 kbit/s tone with a 5.68 dB cross-decoded SNR, checks the observed discrepancy on pinned FFmpeg and requires more than 30 dB on the native path.

| input | kb/s | differing codes | differing decoded samples | FFmpeg → OMVA SNR dB | OMVA → FFmpeg SNR dB |
|---|---:|---:|---:|---:|---:|
| silence | 16 | 0 | 0 | exact | exact |
| silence | 24 | 0 | 0 | exact | exact |
| silence | 32 | 0 | 0 | exact | exact |
| silence | 40 | 0 | 0 | exact | exact |
| sine | 16 | 4848 | 5637 | 24.95 | 24.64 |
| sine | 24 | 5802 | 2088 | 28.00 | 27.41 |
| sine | 32 | 6444 | 984 | 32.00 | 30.99 |
| sine | 40 | 6817 | 8184 | 1.54 | 7.13 |
| noise | 16 | 31 | 1269 | 10.72 | 6.14 |
| noise | 24 | 628 | 1125 | 14.88 | 9.61 |
| noise | 32 | 1466 | 1977 | 20.56 | 6.35 |
| noise | 40 | 2700 | 8175 | 18.84 | 6.57 |
| scaled noise | 16 | 646 | 5785 | 7.24 | 7.32 |
| scaled noise | 24 | 601 | 6671 | 13.95 | 13.93 |
| scaled noise | 32 | 1665 | 4004 | 19.83 | 19.81 |
| scaled noise | 40 | 2458 | 8160 | 19.24 | 20.54 |

## Stage 2 — Performance and robustness

Use compile-time G.711 decision tables. An exhaustive 16-bit PCM comparison matched in both laws. On one million pseudo-random samples, median encoding over eleven runs fell from 3,565 to 478 µs for A-law and 3,238 to 663 µs for µ-law. Keep arithmetic decoding because a trial lookup did not consistently improve both laws.

Narrow G.722 state where specified and bound filter sums. Median CPU time over five runs of the isolated benchmark fell from 45.47 to 42.44 ms for encode and from 36.80 to 32.96 ms for decode. The official test sequences still matched.

G.726 now precomputes decision and coefficient tables and uses compact delays. The 112 official comparisons still passed. On 80,000 samples per rate with four passes each for encoding and linear and µ-law decoding, five-run median CPU fell from 464.52 to 348.31 ms. A separate 100,000 PCM inputs and 200,000 codes per rate kept the same results.

### G.7xx measurements

Each source contains 30 seconds of mono s16le PCM at 8 kHz (16 kHz for G.722), with a chirp, a fixed 2080 Hz tone, seeded noise and one second of silence. The figures are median wall times in milliseconds for three fresh CLI processes after one warm-up, including file I/O. Rust used `rustc --edition=2021 -O -C overflow-checks=yes`. FFmpeg 9.1 used raw `alaw`, `mulaw`, `g722` or `g726` with its default threads and with `-threads 1` on the tested codec. G.726 used 32 kbit/s big-endian packing. Decode timing uses FFmpeg-produced streams. Measurements include startup and vary with host load.

| Codec | Operation | Rust before | Rust after | FFmpeg default | FFmpeg 1 | Speedup |
|---|---|---:|---:|---:|---:|---:|
| alaw | encode | 3.5 | 2.5 | 30.1 | 27.4 | 1.41× |
| alaw | decode | 2.6 | 2.0 | 17.8 | 21.7 | 1.27× |
| mulaw | encode | 3.6 | 3.0 | 23.7 | 28.7 | 1.20× |
| mulaw | decode | 2.4 | 2.4 | 24.8 | 18.7 | 1.00× |
| g722-8 | encode | 32.7 | 32.5 | 58.4 | 61.4 | 1.01× |
| g722-8 | decode | 28.7 | 25.7 | 33.1 | 29.7 | 1.12× |
| g726-4 | encode | 24.3 | 19.0 | 45.8 | 46.8 | 1.28× |
| g726-4 | decode | 20.0 | 16.9 | 37.6 | 37.7 | 1.18× |

Rust outputs matched byte for byte before and after optimization. Both FFmpeg thread settings also produced identical bytes. Each ratio is input PCM bytes divided by encoded bytes. The SNR columns compare each path with the source in dB, compensating for the measured 22-sample G.722 delay. The first letter denotes the encoder and the second denotes the decoder. R is Rust and F is FFmpeg.

| Codec | Encoded bytes | Ratio | Encoded bytes differing | RR | FF | FR | RF |
|---|---:|---:|---:|---:|---:|---:|---:|
| alaw | 240000 | 2× | 5236 | 37.99 | 38.09 | 38.09 | 37.99 |
| mulaw | 240000 | 2× | 2415 | 37.88 | 37.99 | 37.99 | 37.88 |
| g722-8 | 240000 | 4× | 0 | 28.38 | 28.38 | 28.38 | 28.38 |
| g726-4 | 120000 | 4× | 92660 | 27.76 | 27.75 | 22.43 | 21.96 |

For G.711 and G.722, both decoders agreed exactly on either encoder’s stream. For G.726 the decoder differences reached 20200 peak and 530.66 RMS on FFmpeg streams, and 45096 peak and 569.35 RMS on Rust streams, in signed 16-bit sample units. The comparable round-trip SNRs do not imply identical reconstruction.

### Hostile input and repeatability

The standalone Rust 2021 harness used rustc 1.101.0 with `-C opt-level=2 -C overflow-checks=yes`, one thread and a 600,000 KiB process address space limit. It exercised 3,000 mutations of PCM and 3,000 mutations of encoded bytes per mode, 54,000 cases in total. Synthetic seeds included silence, negative one, alternating full-scale samples, ramps, impulses and pseudorandom PCM. The generator used xorshift with seed `0x711722726`. Mutations flipped bits, filled spans, deleted, truncated, duplicated, reversed, swapped, overwrote or inserted spans and XORed multiple bytes. A fallback bit change ensured each input differed from its seed.

|Mode|Accepted PCM out of 3,000|Accepted bitstreams out of 3,000|
|---|---:|---:|
|A-law|3,000|3,000|
|µ-law|3,000|3,000|
|G.722 6 bits|2,374|3,000|
|G.722 7 bits|2,402|3,000|
|G.722 8 bits|2,395|3,000|
|G.726 2 bits|2,102|3,000|
|G.726 3 bits|1,958|2,159|
|G.726 4 bits|2,378|3,000|
|G.726 5 bits|1,926|1,984|
|Total|21,535|25,143|

All acceptances and rejections agreed with the sample and codeword alignment rules. All 505 invalid codec and width combinations failed in both directions in separate checks. Each successful encode yielded exactly the expected bit count and decoded to the original sample count. G.722 auxiliary bits were clear after encoding and toggling them preserved decoded audio. G.726 decoding also produced the expected counts or errors for both companded laws. These raw formats allow arbitrary changes to complete codes, so the checks cover lengths, auxiliary bits, repeatability and robustness. They do not prove sample accuracy for mutated inputs.

Two complete runs on the optimized code produced byte-identical 5,941,987-byte logs of accepted output and framing with SHA-256 `e2add9af87a88701b8b66dc3b058e1c2b66fe0bb3b25ac274ac1b934b390ac09`. A separate byte comparison against the pre-optimization build also matched exactly. The slowest encode case including decode was 2.87 ms and the slowest decode case 2.85 ms, both below the 10 s limit. Peak child RSS was 10,752 KiB. Neither run panicked, timed out or exceeded the memory limit.

### Additional black-box comparison

FFmpeg 9.1 and the standalone examples were run on generated mono PCM and raw codes. These comparisons are separate from ITU vector verification.

- G.711 decoded every octet identically in both laws. Across all 65,536 signed PCM inputs, 964 A-law and 512 µ-law codes differed. In every disagreement the results represented adjacent reconstruction levels. G.711 §3.6 leaves the treatment of uniform PCM decision values to the equipment specification.
- G.722 matched the 4,096 encoded octets derived from an 8,192-sample full-scale and pseudorandom sequence in each mode, masking FFmpeg's unused low bits for the embedded rates. All 7,680 decoded samples per mode from 3,840 arbitrary input bytes matched.
- G.726 linear PCM and encoded bytes differed at all four rates. In ascending width order, 409 of 2,048, 656 of 3,072, 1,248 of 4,096 and 2,507 of 5,120 encoded octets differed. On 3,840 arbitrary packed bytes, 5,021 of 15,360, 2,737 of 10,240, 3,220 of 7,680 and 6,116 of 6,144 decoded samples differed. The first mismatches were at zero-based samples 9, 17, 59 and 14. The 4-bit case returned −32,768 versus 28,656 from FFmpeg. These comparisons establish no general bit-exact agreement with FFmpeg for G.726.

## Stage 3 — Repository checks

On Linux, cargo test passed 712 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py g7xx passed with the pinned FFmpeg 9.1 build in 7.1 s for the comparison script. The comparisons exercise both decoding paths while explicitly recording the 40 kbit/s tone discrepancy. They do not establish general G.726 interoperability with FFmpeg.

## Next

Review the draft and the documented coverage limits.
