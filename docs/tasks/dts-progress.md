# dts progress

## Stage 1 — DTS core

Read core headers, side information, transient scales, Huffman, block and linear quantizers, sum/difference channels and LFE. Reconstruct up to 5.1 with a stateful 32-band filter bank and LFE interpolation. Write signed 24-bit PCM. Source: ETSI TS 102 114 V1.6.1, clauses 5, C.3 and D. Earlier official V1.2.1 resolves missing D65 and duplicated D129 labels. Annex D.10 omits the VQ and ADPCM coefficient tables, so frames that need them fail explicitly.

Eleven focused tests passed. On 45 FFmpeg 9.1 generated streams with nine sample rates and five layouts, peak deviation was 7 signed 24-bit units, worst RMS 1.43. A separate 67 streams had peak deviation 9 over 454,656 samples. All 67 corresponding ADPCM examples were rejected with a reason.

## Next

Optimize synthesis and bit input, measure, and finish robustness and repository checks.
