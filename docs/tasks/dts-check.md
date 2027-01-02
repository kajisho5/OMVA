# Independent check of #124

| ETSI TS 102 114 V1.6.1 | Outcome |
| --- | --- |
| Table 5-7 | A 48 kHz stereo frame succeeded for each invalid RATE 25–28 and 30. Reject these before synthesizing PCM. Test all 32 codes. |
| Audio data unpacking, Annex D.2.2 | Retain 31 because the unpacking syntax explicitly selects the lossless steps for 0x1f despite Table 5-7. Code 29 is open mode. |
| Tables 5-5 and 5-17 | Checked frequency and source resolution mappings. |
| Annex D.10 | Predictor and VQ tables missing from the publication remain unsupported. No official corpus located. |

Seed 124, FFmpeg 9.1 DCA, 512 native streams from signed 16/24/32-bit input, nine rates, mono to 5.1, silence and random samples, lengths including 1 and both sides of 512. 64 byte exact, 448 with numerical differences, zero refusals. Worst absolute error 9 signed 24-bit units and worst per-stream RMS 1.761 or less. All within the repository comparison limits of 16 and 4. These limits do not certify normative synthesis accuracy. No stream exceeded either threshold.

2048 malformed streams (truncated frame, bad sync, invalid RATE or SFREQ) all rejected without output, panic or timeout. Elapsed 56.46 s, peak child RSS 29868 KiB. No redundant synthesis for invalid RATE after the fix. Full output budget and unsupported eight-channel extension were not exercised. Decoder only, no DTS writer to cross-read.

12/12 injected faults detected across reserved range endpoints, open code, lossless selection, block count, frequency, mode width, bit position, offset, bit order and empty input. The regression failed before the fix. Focused Cargo tests passed 12/12.
