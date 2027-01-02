# Independent check of #105

| ITU-T H.265 (01/2026) | Result |
| --- | --- |
| Annex A.4.2 and Table A.9 | The constant-rate API accepted 301 fps and over 4278190080 coded luma samples/s despite signalling level 6.2. Enforce both limits using padded dimensions. |
| §§7.3–7.4 | Checked the advertised level, cropping units and format validation. Unchanged coding of valid inputs. |
| Annex C | Full buffer model and target bitrate accuracy unverified. The new guard applies when the caller supplies a frame rate. |

Regression failed before the change. 300 fps on 32×32 and 120 fps on 8192×4352 are accepted. 121 fps on 8192×4290 is refused because the coded height is 4320. No full-size frame allocation needed for those tests.

Seed 105, Python-generated random raw inputs, 1–3 frames, 1×1 and odd geometry, 8/9/10/12 bits and all four chroma formats. FFmpeg 9.1 reproduced all 512 lossless streams exactly, zero wrong or refused. libde265 1.0.15 independently reproduced 16 selected 8-bit 4:2:0 streams exactly. 2048 empty, truncated or misaligned raw input calls rejected without output, panic or timeout. Raw frames have no integrity metadata. Harness elapsed 91.54 s, peak child RSS 30988 KiB. No speed branch changes.

29 isolated tests passed. Detected 12/12 injected faults in rate bounds, zero rate and budget, luma ceiling, cropping, balance, feedback scale and sign, picture order and reference count. Release examples built and tests/hevc_encoder/run_tests.py passed with the pinned tools. No official raw encoder test suite found. The random sweep does not cover higher depths or certify lossy quality.
