# MPEG-2 video progress

## Stage 1 — elementary stream syntax

Started at main 60d1061. Source: [ITU-T H.262 (02/2000)](https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.262-200002-S!!PDF-E&type=items), clauses 6–8 and Annex B. The 2012 publication requires a TIES login. The public 2000 text includes syntax, decoding and VLC tables. The ITU video-site h262 directory lists documents only. No official bitstreams obtained there. No external implementation source consulted.

Start codes, sequence and picture syntax, matrix loading, level dimension limits, scans. Three unit tests passed. Parsed sequence headers and counted 96 pictures in eight generated ffmpeg 9.1 streams, 174×98, 4:2:0 and 4:2:2 with and without B pictures and alternate scan. No pixel comparison yet. Table 8-11 limits High level to 1920×1088 and the samples are 8-bit, so 4K and 10-bit timings would be outside this specification.

## Next

Decode macroblocks and reconstruct transform coefficients.
