# Independent review of #184

| Reference / item | Result and limits |
|---|---|
| [Microsoft ADPCM](https://wiki.multimedia.cx/index.php/Microsoft_ADPCM) | At the negative rail several nibbles reconstruct identically. Picking −8 could triple a delta of 20,000 to 60,000 and cause severe disagreement on the next sample. Prefer the smaller magnitude in clipped ties and keep newly encoded deltas representable in a signed word. This is an encoder interoperability choice. Preserve wide decoder arithmetic. |
| IMA WAV and QuickTime | Checked step values, saturation, predictor and index bounds and nibble order. Mono only. |
| Dialogic and XA | Checked the 49 numerical steps, high nibble first, header copies, shifts and filter-zero groups. No predictive XA or Yamaha support. |

* Python seed 184, libsndfile generated 256 IMA and 256 MS WAV blocks at 8–48 kHz including silence and full-range random PCM. No refusals. 446 exact against libsndfile, 66 MS differences (peak 58,252). Independent predictor, clipping and adaptation arithmetic agreed with OMVA on all 256 MS inputs. For example a delta of 18,913 multiplied by 768/256 gives 56,739, then 50,976 after scale 230. From −32,768 the next +1 gives 18,208, whereas a reset to 16 gives −32,752. Existing streams may still differ across readers.
* On re-encoded outputs, libsndfile differences fell from 206/512 to 0/512. Native FFmpeg 9.1 and libsndfile now both reproduce OMVA's reconstruction on 512/512. This compares decoders, not lossless input recovery.
* All 2,048 damaged blocks rejected, no panic or 10 s timeout. 32.35 s including external tools, max child RSS 31,484 KiB. Reserve output lengths once. Before-fix regression failed. Two isolated Rust tests, original example and 12/12 fault injections passed, including empty, single-sample and clipping boundaries.

No official suite verified. No stereo, full workspace, cross-platform or general quality certification.
