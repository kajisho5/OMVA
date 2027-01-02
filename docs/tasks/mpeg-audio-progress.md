# MPEG audio Layers I and II

## Scope

Starting point c796241. Standalone Layer I and II frame decoder and Layer II encoder. No edits to shared files or program wiring. The example imports the new module by path and uses OMVA's existing MPEG header reader, deterministic math and input/output types.

- Decode grouped and ungrouped samples, scale reuse, mono, stereo, dual channel and intensity stereo. Check the protected header bits, allocation and Layer II SCFSI before changing history. Validate the frame size, band limits and unused codes. Free-format input needs an explicit unpadded byte count or one complete frame per API call.
- Analysis and synthesis each keep 16 groups per channel. The two window tables agree in their integer numerators. Output is interleaved signed 16-bit PCM. No implicit trimming, tags or concealed bad frames.
- Encode 1,152 samples per channel per call, with rational slot padding, optional CRC, mono, stereo, dual channel or a selected intensity boundary. Search scale-sharing patterns and quantizer classes by weighted error per bit. The perceptual weights are a subband approximation. Annex D's example FFT psychoacoustic model is not implemented.
- Example: cargo run --release --example mpeg_audio_codec -- encode 48000 2 192 input.s16le audio.mp2 --crc. Decode using the same example with decode audio.mp2 output.s16le.

## Sources

- [ISO/IEC 11172-3:1993 and Cor.1, standard PDF](https://raw.githubusercontent.com/hch54237/Otonashi/b7e134a8453fe4d72fd963039c88d1de3c229c10/documentation/references/ISO-IEC-11172-3.pdf), §§2.4.1–3, Figures A.2 and A.9, Tables B.1–B.5, Annexes C, D and G.1. Used the standard document only.
- [ETSI EN 300 401 V1.4.1](https://www.etsi.org/deliver/etsi_en/300400_300499/300401/01.04.01_60/en_300401v010401p.pdf), §§7.1.6–8, 7.2, 7.3 and Annex C. The 24 kHz allocation rows are Table 15. Independently checked all 512 window numerators.
- [ITU-T J.52 (07/1996)](https://www.itu.int/rec/T-REC-J.52-199607-I/en), normative Annex A.1–3, especially Table A.1, for 16, 22.05 and 24 kHz rate indices, frame length and padding.
- [BBC R&D 1996/4](https://downloads.bbc.co.uk/rd/pubs/reports/1996-04.pdf), §§4.1, 4.3 and Table II specify the low-frequency changes to the bit-rate and allocation tables while retaining the syntax. Applied that single low-frequency allocation table at all three rates. The complete ISO/IEC 13818-3 publication was unavailable for an independent cross-check at 16 and 22.05 kHz.

## Checks

- All 32 input phases in the analysis/synthesis impulse check peak with positive gain after 481 samples. Peak 24,000 for input 24,000, largest other sample 1. A separate 160-frame Layer I signal with five-bit samples on every subband gave at most one signed-16 unit of difference from each of FFmpeg 9.1's mp1 and mp1float outputs across 61,440 samples.
- Initial mono and independent stereo encoder sweep across all 288 rate, channel, indexed bitrate and CRC combinations, six frames each: FFmpeg 9.1 decoded every frame with CRC checking and the two decoders differed by at most one sample unit. No claim that distinct lossy encoders produce identical output.
- Isolated changes in temporary copies: both allocation thresholds failed allocation_limits_and_widths. Reversing base-three extraction, grouping Layer I, accepting out-of-range packed codes and accepting scale 63 each failed quantizers_and_unused_words. Changing the scale exponent or the SCFSI repetition failed scale_selection. Bypassing CRC failed no_history_change_after_damage. Narrowing the low-rate limit failed header_limits and counting padding in bytes for Layer I failed free_format_obeys_slot_size_and_padding. All eleven faults detected, unmodified control passed.
- Further encoder sweep with explicit stereo, dual and intensity modes: 832 six-frame streams including tones with CRC and noise without CRC. All decoded with FFmpeg 9.1, peak difference one. Two more injected faults (swapped intensity gains and missing dual flag) both detected.
- cargo test passed 1,095 tests. cargo clippy and cargo clippy --example mpeg_audio_codec passed. cargo test --example mpeg_audio_codec passed 18 tests, including 4,096 malformed frames from header combinations with missing or all-one payloads. A separate broader clippy --tests run failed on the existing prohibited f64::sin call in tests/inputs.rs:206. That shared test is unchanged.
- python3 .claude/skills/verify/check.py mpeg-audio and python3 tests/mpeg-audio/run_tests.py --no-build passed with n9.1-7-gb19b76de55-20261130. Across 168 indexed streams and 1,336 frames, the signed differences OMVA minus FFmpeg were −1 for 204,415 values, zero for 1,641,803 and +1 for 239,670. **All 2,085,888 sample values within ±1.** 25 explicit CRC mode settings. 180 additional free-format frames tested using silence and indexed equivalents (119,808 signal samples within ±1). The runner rejected 3,010 distinct damaged frames and preserved prior output on errors.
- Simple high-bitrate tone checks after the measured 481-sample delay gave 81.25–84.62 dB SNR through this encoder and FFmpeg decoding versus 44.25–73.68 dB using the FFmpeg encoder. This small signal set cannot establish perceptual quality.

## Limits and open checks

No comparison directly demuxing free format with FFmpeg. Its optional strict CRC check rejects the synthetic joint-stereo Layer I cases at every boundary. Normal FFmpeg decoding matches within one unit. Our independent generator and decoder both protect the allocation fields actually transmitted per §2.4.1.5 and Table B.5. Strict checks passed the other Layer I modes and tested Layer II cases.

No de-emphasis (explicit error), MPEG-2 multichannel extension rendering or MPEG-2.5. This is the mono/two-channel core and lower sample rate extension. The encoder emits indexed rates, defaults to independent stereo and requires whole frames. No automatic intensity boundary selection. Shared-band opposite-phase signals can cancel in that mode. No macOS or Windows execution, independent listening evaluation or exhaustive conformance claim.
