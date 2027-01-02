# Independent check of #126

| Recommendation | Observation |
| --- | --- |
| G.711 (1988) §3 and Tables 1–2 | A-law and µ-law decode comparisons exact. Decision-value ties remain implementation-dependent. |
| G.722 (1988) §4, Tables 17–19 and Appendix II | Consume left-justified octets directly. Mode 2 and 3 interval selection already ignores auxiliary bits. Removed an entire temporary code buffer and shift pass. |
| G.726 (1990) and Appendix II (1991) | All official comparisons below exact. Random full-scale PCM interoperability remains unresolved. |

G.722 Appendix II vectors from ITU 09/2012. Verified each of the 17 ASCII files against both binary byte orders, and checked the per-entry archive CRCs. The archive transfer stopped in the subsequent PDF. Used the 1988 Recommendation for the equations. 151296 exact active subband outputs plus reset checks, bypassing QMF as prescribed. G.726 Appendix II, reset and homing, both laws and cross-law paths, all rates. 32/32 encodes (294912 symbols), 80/80 decodes (851968 bytes). No official G.711 archive located.

Seed 126, FFmpeg 9.1, 576 mono streams. 519 exact, 57 different, zero rejected. All 80 A-law, 97 µ-law and 335 G.722 decodes matched. G.726 matched 7/64. The official companded tests do not resolve arbitrary linear PCM differences. The known 40 kbit/s concern remains. Both SoX and FFmpeg decoded 177 OMVA G.711 streams identically. No second external reader verified for G.722 or G.726.

Rejected 2048 incomplete 3- or 5-bit G.726 streams without output, panic or timeout. 47.14 s, peak child RSS 28804 KiB. Unframed G.711 and G.722 have no intrinsic corruption signal. Mono only. A 4 MiB G.722-6 zero stream yielded identical bytes before and after. Single process trials 492 to 403 ms and 37996 to 37916 KiB peak RSS including CLI output buffers.

The direct subband decoder test failed before the change. 14/14 focused Cargo tests and repository verification passed. Detected 11 behavioural mutations in QMF, band selection, initial scales and companding. A twelfth edit removed a redundant mask with equivalent output. Kept that simplification, reran the isolated 14 tests and repeated the large byte comparison.

## G.726 first divergence audit of #181

Kept the decoder unchanged. Added fixed-point checkpoints at all four rates, including both in-range 32 kbit/s cases and an overload test of each polarity. Independently evaluated the integer equations of ITU-T G.726 (12/1990) in a separate Python calculation using the text alone. All 465,120 linear samples of the 57 differing inputs match that calculation after the documented interface scaling. No external implementation source consulted.

Seed 126, CPython random.Random, FFmpeg 9.1, mono s16le. IDs are zero-based across the original 576 cases. To reproduce the generator state for each of the first 512 cases, draw choice from five formats, n = 2*randint(1,1024), randbytes(2*n) except silence every ninth case starting at 0, then randbytes(m*randrange(64)+r) for (m,r) = (3,1),(5,2),(3,2),(5,4). For IDs 512–575 draw 8,160 samples with the same silence rule, no other draws. Encode at 8 kHz and 8*(2+ID%4) kbit/s to MSB-first g726. Decode the identical bytes at that word size. The 512 earlier streams and seven G.726 streams matched. First differences below are sample indices from zero.

### Decision

- 45 in-range first differences. OMVA agrees with the reconstructed SR of §§4.2.3–4.2.7 at each one. Dividing the external PCM by four does not recover SR. This rules out that result as an exact scaled SR, without inferring the external decoder's private state.
- 12 overloads at 32 kbit/s. The external result equals the signed low 16 bits of 4*SR, reversing polarity. OMVA saturates the scaled value. Example 514 has SR = −8470, so −33880 becomes −32768 versus +31656. §4.2.6 ADDB reduces the **unscaled** sum modulo 65536. §§3.6–3.7 and 4.2.8 specify COMPRESS and SYNC for A-law or µ-law, not a scaled s16le API. This is an interface difference. The Recommendation alone cannot establish a violation by an external linear API.
- Specifically §§4.2.4–5 FILTD, LIMB, FILTE, LIMA and MIX give Y = (YL >> 6) + sign(D) * ((abs(D) * AL) >> 6), D = YU − (YL >> 6). FILTD uses an arithmetic shift on (32*WI − Y). Tables 11–14 and §4.2.3 ADDA give DQL = (DQLN + (Y >> 2)) & 4095. ANTILOG sets magnitude zero for DQL ≥ 2048, else ((128 + (DQL & 127)) << 7) >> (14 − (DQL >> 7)). Apply DQS, then §4.2.6 FMULT, ACCUM and ADDB. For 40 kbit/s UPB uses 1/512 leakage. For example 517 starts with codes 4,3,4,4. At index 3, YU = 1266, YL = 36714, AP = 90, AL = 22. Thus Y = 573 + 238 = 811 and DQL = 373 + 202 = 575. DQ = −23, SE = 0 and SR = −23, giving −92 versus −96.
- Reran G.726 Appendix II, 32/32 encodes (294912 symbols) and 80/80 decodes (851968 bytes), both laws, reset, homing and cross-law. This does not prove general FFmpeg compatibility or resolve all encoder differences. No production change or workaround for cross-decoder tone quality.
- cargo test --lib g7xx:: passed 16/16. cargo clippy --lib and python3 .claude/skills/verify/check.py g7xx passed.
- Rejected 2048 malformed packed groups without output, panic or timeout. Detected 8/8 mutations affecting MIX difference and bias, PCM saturation, ANTILOG mantissa, FILTD rounding, AP and YL shifts and FMULT mantissa.

| ID | kb/s | Index | I | Y | DQL | DQ | SE | SR | OMVA | FFmpeg |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 512 | 16 | 11 | 2 | 2335 | 948 | -180 | -4 | -184 | -736 | -740 |
| 514 | 32 | 155 | 8 | 5120 | 1705 | -10816 | 2346 | -8470 | -32768 | 31656 |
| 515 | 40 | 6 | 15 | 1395 | 914 | 146 | -4 | 142 | 568 | 572 |
| 516 | 16 | 11 | 2 | 2335 | 948 | -180 | 7 | -173 | -692 | -696 |
| 517 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 518 | 32 | 88 | 7 | 4978 | 1669 | 8512 | 433 | 8945 | 32767 | -29756 |
| 519 | 40 | 6 | 16 | 1395 | 914 | -146 | 5 | -141 | -564 | -568 |
| 520 | 16 | 11 | 2 | 2335 | 948 | -180 | 12 | -168 | -672 | -676 |
| 521 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 523 | 40 | 6 | 15 | 1395 | 914 | 146 | -4 | 142 | 568 | 572 |
| 524 | 16 | 11 | 2 | 2335 | 948 | -180 | 2 | -178 | -712 | -716 |
| 525 | 24 | 3 | 3 | 811 | 575 | 23 | 0 | 23 | 92 | 96 |
| 526 | 32 | 75 | 8 | 4978 | 1669 | -8512 | 234 | -8278 | -32768 | 32424 |
| 527 | 40 | 6 | 16 | 1395 | 914 | -146 | 5 | -141 | -564 | -568 |
| 528 | 16 | 11 | 1 | 2335 | 948 | 180 | 1 | 181 | 724 | 728 |
| 529 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 530 | 32 | 14 | 5 | 4967 | 1564 | 4992 | -145 | 4847 | 19388 | 19516 |
| 532 | 16 | 11 | 1 | 2335 | 948 | 180 | -1 | 179 | 716 | 720 |
| 533 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 534 | 32 | 44 | 8 | 5035 | 1683 | -9408 | 359 | -9049 | -32768 | 29340 |
| 535 | 40 | 6 | 15 | 1395 | 914 | 146 | 2 | 148 | 592 | 596 |
| 536 | 16 | 11 | 2 | 2335 | 948 | -180 | -15 | -195 | -780 | -784 |
| 537 | 24 | 3 | 3 | 811 | 575 | 23 | 0 | 23 | 92 | 96 |
| 538 | 32 | 85 | 7 | 4978 | 1669 | 8512 | 92 | 8604 | 32767 | -31120 |
| 539 | 40 | 6 | 16 | 1395 | 914 | -146 | 4 | -142 | -568 | -572 |
| 541 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 542 | 32 | 34 | 6 | 5120 | 1653 | 7840 | 742 | 8582 | 32767 | -31208 |
| 543 | 40 | 6 | 16 | 1395 | 914 | -146 | -4 | -150 | -600 | -604 |
| 544 | 16 | 11 | 2 | 2335 | 948 | -180 | 7 | -173 | -692 | -696 |
| 545 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 546 | 32 | 68 | 6 | 5065 | 1639 | 7392 | 1000 | 8392 | 32767 | -31968 |
| 547 | 40 | 6 | 16 | 1395 | 914 | -146 | 5 | -141 | -564 | -568 |
| 548 | 16 | 11 | 2 | 2335 | 948 | -180 | 4 | -176 | -704 | -708 |
| 550 | 32 | 68 | 9 | 5120 | 1653 | -7840 | -447 | -8287 | -32768 | 32388 |
| 551 | 40 | 6 | 15 | 1395 | 914 | 146 | 3 | 149 | 596 | 600 |
| 552 | 16 | 11 | 2 | 2335 | 948 | -180 | 5 | -175 | -700 | -704 |
| 553 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 554 | 32 | 122 | 7 | 4978 | 1669 | 8512 | 176 | 8688 | 32767 | -30784 |
| 555 | 40 | 6 | 16 | 1395 | 914 | -146 | 15 | -131 | -524 | -528 |
| 556 | 16 | 11 | 1 | 2335 | 948 | 180 | -1 | 179 | 716 | 720 |
| 557 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 559 | 40 | 6 | 16 | 1395 | 914 | -146 | 1 | -145 | -580 | -584 |
| 560 | 16 | 11 | 1 | 2335 | 948 | 180 | -8 | 172 | 688 | 692 |
| 561 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 562 | 32 | 95 | 8 | 4985 | 1671 | -8640 | 85 | -8555 | -32768 | 31316 |
| 563 | 40 | 6 | 15 | 1395 | 914 | 146 | -3 | 143 | 572 | 576 |
| 564 | 16 | 11 | 1 | 2335 | 948 | 180 | 7 | 187 | 748 | 752 |
| 565 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 566 | 32 | 49 | 6 | 5020 | 1628 | 7040 | 1301 | 8341 | 32767 | -32172 |
| 568 | 16 | 11 | 2 | 2335 | 948 | -180 | 5 | -175 | -700 | -704 |
| 569 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 570 | 32 | 46 | 7 | 5120 | 1705 | 10816 | -1163 | 9653 | 32767 | -26924 |
| 571 | 40 | 7 | 16 | 1618 | 970 | -202 | 5 | -197 | -788 | -792 |
| 572 | 16 | 11 | 2 | 2335 | 948 | -180 | 0 | -180 | -720 | -724 |
| 573 | 24 | 3 | 4 | 811 | 575 | -23 | 0 | -23 | -92 | -96 |
| 574 | 32 | 11 | 6 | 4598 | 1522 | 3872 | -1 | 3871 | 15484 | 15548 |
| 575 | 40 | 6 | 16 | 1395 | 914 | -146 | -2 | -148 | -592 | -596 |
