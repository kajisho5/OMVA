# AC-3 and E-AC-3 progress

## Stage 1 — synchronization and error detection

From main 60d1061. Source: [ETSI TS 102 366 V1.4.1](https://www.etsi.org/deliver/etsi_ts/102300_102399/102366/01.04.01_60/ts_102366v010401p.pdf), clauses 4, 6, 7 and Annex E. No implementation sources consulted. The ETSI publication directory lists only the PDF. No official streams identified there.

Check sync word, bsid, sample rate, size, mode, LFE, substream identification, block count and CRC remainders before audio parsing. Two unit tests passed. ffmpeg 9.1 generated 18 streams at 192 kb/s, AC-3 and E-AC-3 at 32, 44.1 and 48 kHz with 1, 2 and 6 channels. All 126 frames passed framing and CRC. No PCM result yet.

## Stage 2 — side information, allocation and transforms

Added AC-3 and E-AC-3 bitstream information and audio frame parameters, grouped exponents, masking, delta bit allocation and both transform lengths. Extracted Tables 6.12, 6.14–16, 6.33 and E.1.9 from the ETSI text. Six unit tests passed, including a comparison of the two radix-2 transforms to the direct complex sums, a short-block delay check, table boundaries, differential exponent limits and header checks. These units are not yet a PCM decoder.

## Next

Decode coupled and independent blocks and compare generated PCM.
