# Independent review of #190

| Item | Result and gaps |
|---|---|
| H.261 (03/93) §4.2.3.1 Table 1 | Legal MBA stuffing following a GOB header or macroblock previously failed. Consume full 11-bit words at those positions only, keeping the 4096-byte cap. Reject trailing partial words. |
| H.261 picture and DC syntax | Tested temporal references, ordered groups, fixed quantizer, DC 1–254 including 128 represented by 255, EOB. Still intra-only, no AC or rate control. |
| Theora 3.2.1 and VC-2 | Original example covered identification and parse offsets. No setup packets or wavelet coding. RFC 8450 is transport guidance. No complete VC-2 validation. |

Python seed 190 generated 512 independent QCIF/CIF streams with random MBA stuffing positions, TR and block values. All 512 decoded exactly, 0 wrong or refused. Pinned FFmpeg 9.1 reproduced every re-encoded plane. A separate Python reader checked each output field, DC against expected plane, EOB and stuffing. It is limited to this fixed subset.

All 2,048 damaged PSC, PEI, group start or extension inputs refused, no false success, panic or 10 s timeout. End-to-end 20.62 s, peak child RSS 29,908 KiB. Removed full pixel re-encoding and temporary bit vector during decode. The original example and isolated boundary test passed, the latter failed before. Detected 12/12 mutations.

No official corpus verified. Randomized comparisons cover H.261 only. No full suite or other OS checks.
