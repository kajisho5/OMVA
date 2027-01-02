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

## Next

Benchmark each family, keep measured gains, and run hostile-input and repository tests.
