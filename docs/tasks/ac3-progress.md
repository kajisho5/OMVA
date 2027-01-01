# AC-3 and E-AC-3 progress

## Stage 1 — synchronization and error detection

From main 60d1061. Source: [ETSI TS 102 366 V1.4.1](https://www.etsi.org/deliver/etsi_ts/102300_102399/102366/01.04.01_60/ts_102366v010401p.pdf), clauses 4, 6, 7 and Annex E. No implementation sources consulted. The ETSI publication directory lists only the PDF. No official streams identified there.

Check sync word, bsid, sample rate, size, mode, LFE, substream identification, block count and CRC remainders before audio parsing. Two unit tests passed. ffmpeg 9.1 generated 18 streams at 192 kb/s, AC-3 and E-AC-3 at 32, 44.1 and 48 kHz with 1, 2 and 6 channels. All 126 frames passed framing and CRC. No PCM result yet.

## Next

Read exponents, allocate mantissa bits and synthesize audio.
