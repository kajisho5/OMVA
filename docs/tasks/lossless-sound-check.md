# Independent review of #188

| Reference | Findings / gaps |
|---|---|
| [WavPack 4 & 5 §§1–3](https://www.wavpack.com/WavPack5FileFormat.pdf) | Enforce the published 131,072-sample and 1 MB block bounds (interpreted as 1 MiB). Earlier code allowed 32 MiB. Reject unflagged checksum metadata in the non-checksummed profile. Preflight exact odd-byte rounding and short/large headers before allocating once. Payload and PCM CRC are still opaque. |
| [MLP directory](https://wiki.multimedia.cx/index.php/Meridian_Lossless_Packing) | Enforce the MLP info signature and agreement of its four-bit count with the outer directory. TrueHD sync extensions and checksum are unverified. |
| TTA / Shorten | Unsupported. No PCM codec added. |

* Seed 188, pinned FFmpeg 9.1 produced 512 WavPack files, 1,293 blocks. Random 16/32-bit samples or silence, 8–48 kHz, mono/stereo/eight channels. OMVA reframed each audio block without outer tags. FFmpeg and wvunpack 5.8.1 each reproduced 512/512 PCM payloads exactly. Zero wrong or refused. A separate one-sample request failed in the external encoder before OMVA.
* 2,048 damaged inputs (magic, version, excessive sample count, checksum ID) all refused. No false success, panic or 10 s timeout. 38.71 s including external tools, peak child RSS 32,268 KiB.
* Both isolated tests failed before and passed after. Checked exact block boundary, count, parity and extension cases, ran the original example and caught 12/12 mutations.

No official corpus verified, randomized coverage limited to WavPack. Full workspace and other systems outstanding.
