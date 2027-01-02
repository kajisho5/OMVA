# FLV v1 review of #140

| Adobe video file format 10.1, Annex E | Result | Limit |
| --- | --- | --- |
| Header, tag fields and previous sizes | Damaged flags, stream IDs and back pointers refused | Extensions still skipped |
| AudioTagHeader, pp. 70–71 | Require complete interleaved samples for formats 0 and 3 and mandatory flags for Speex | AAC rate/type recommendations are not mandatory, codec frames opaque |
| VideoTagBody and AVCVIDEOPACKET, pp. 72–73 | Commands use one byte, value 0 or 1. AVC end carries no NAL units | No decoder configuration or NAL parsing |
| Script data | Remains opaque | AMF not validated |

Previously a lone byte of 16-bit PCM, invalid Speex flags and AVC data after end-of-sequence could be written successfully. Three regression tests failed before the fix. The reader and writer now use the same checks. Six isolated tests and pinned component verification passed. All 12 mutations detected (channels, sample size, Speex flags, AVC end, command, flags, ID, previous size, timestamp, composition sign shift, initial back pointer, AVC type).

FFmpeg seed 140, 512 PCM files varying mono/stereo, 8/16 bits, 11025/22050/44100 Hz and 1–8192 frames. All 512 byte-identical on remux and exact PCM on decode, zero wrong or rejected. MediaInfo identified PCM in 20 outputs, metadata only. Four corruptions each gave 2048 rejections, zero successes, panics or 10 s timeouts. Separate Python seed 14140, 512 additional byte-exact remuxes with both PCM formats and a near-limit body. No public official test collection identified. No independent full second audio decode or broad compressed-video sweep.

The final isolated FFmpeg run took 80.10 s with peak child RSS 32220 KiB. An overlapping scratch run shared filenames and was discarded. Validate all tags before allocating the exact serialized size, avoiding vector growth and allocation on late errors. A 72 MiB remux stayed byte-exact, RSS about 145 MiB before and after, 0.35 vs 0.42 s in single concurrent runs. No speedup established.
