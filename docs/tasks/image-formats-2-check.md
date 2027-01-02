# Independent review of #180

[ITU-T T.87](https://www.itu.int/rec/T-REC-T.87-199806-I/en), [FITS 4.0](https://fits.gsfc.nasa.gov/standard40/fits_standard40aa-le.pdf).

| Area | Result and limits |
|---|---|
| T.87 A.5 | Rejected the previously accepted long escape for a short quotient. A 1×1 malformed scan reproduced the silent acceptance. |
| A.7 steps 6–8 | A 5×5 valid interruption with Errval −128, RItype and map zero encodes 256 as payload 255. The old shared check refused it. Kept regular mode bounded at 255 and checked the signed interruption. CharLS and FFmpeg agree on the 25 pixels. |
| Annex E | All 12 official compressed files from jlsimgV100 tried and refused. They require color, near-lossless, custom settings or 16 bits. Zero decoded, zero incorrect successes. No Annex E conformance claim. Annex H exact in both directions. |
| DDS, PCX, SGI, Sun, XWD, PSD, ICO, XBM, XPM | Example round trips and truncations passed. ImageMagick matched all 9 RGB arrays. Only canonical headers tested. |
| FITS / EXR | FITS axis 1 varies fastest, ImageMagick displays rows in reverse vertical order. No orientation conversion added. Pinned FFmpeg read EXR, no independent UINT sample comparison. |

Seed 180 generated 512 CharLS 2.4.7 grayscale images including 1×1, 30,000×1, 1×30,000 and 2,048². All 512 decoded exactly and re-encoded outputs matched every sample with CharLS and native FFmpeg 9.1. Zero wrong or refused. All 2,048 altered scans (EOI, prefix, extra byte, precision) refused without panic or 10 s timeout. Whole run 27.43 s, peak child RSS 71,360 KiB. No additional raster buffer introduced.

Both regressions failed before their fixes. Three isolated tests and the original example passed. Detected 12/12 injected errors after adding gradient threshold checks. Large randomized comparisons covered JPEG-LS only. Other formats still need broader specification and official suite coverage. No full workspace or cross-platform run.
