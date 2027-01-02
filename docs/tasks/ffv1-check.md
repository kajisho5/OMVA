# Independent check of #119

| RFC 9043 | Observation |
| --- | --- |
| §4.2.2 | Stable future micro versions were silently clamped. A configuration declaring 300 returned 255 before the fix. Decoder::version now returns Option<(u8,u32)>. Callers with explicit u8 annotations must adjust. |
| §4.2 parameters | Added a 4:2:2 assertion for independent subsampling axes. Reserved and experimental syntax remains unsupported. |
| §§4.3, 4.9 | Exercised configuration and frame CRC checks. CRC-free corruption is not fully covered. |
| §§4.4–4.8 | Compared decoded samples across context, slice and coder settings. Maximum-size allocation and exhaustive context combinations remain unchecked. |

No official corpus located in the RFC. Using seed 119, the PR's AVI wrapper and pinned FFmpeg 9.1, generated 512 four-frame v3 streams with random format, depth, context, coder, one or four slices and dimensions including odd single-slice sizes. 512 exact, zero wrong or rejected in both directions, including OMVA re-decoding. Also checked 1×1 and 31×35 grayscale with FFmpeg and MediaInfo. MediaInfo confirmed codec and dimensions only. Independent second pixel decoder still unverified.

2048 random single-bit packet changes rejected without output, panic or timeout. The wrapper also checked truncation and cleared CRC on each encode. Total elapsed 62.59 s and peak child RSS 39900 KiB. No obvious media-path waste isolated. The sweep preceded the metadata change.

Detected 12/12 scratch mutations including CRC polynomial and seed, version, micro clamp, experimental cutoff, coder, quantization scale and reflection, colour, depth, EC and subsampling. The last survived until adding the asymmetric case. Focused cargo tests passed 20/20 and repository FFV1 verification passed. Rechecked the final assertion in the isolated suite and ran library Clippy.
