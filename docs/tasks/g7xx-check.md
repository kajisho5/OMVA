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
