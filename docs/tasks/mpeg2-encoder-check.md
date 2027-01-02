# Independent review of #174

[H.262 (02/2000)](https://www.itu.int/rec/T-REC-H.262-200002-S/en), 4:2:2 Profile at Main Level.

| Area | Finding / limit |
|---|---|
| 6.3, Tables 8-5 and 8-11 to 8-14 | Checked sequence fields, profile, 25 Hz, temporal ordering and level bounds. Only aligned 8-bit pictures, no general motion search. |
| DCT and quantization, chapter 7 and Annex B | The DC basis product is 1/8. Repeating the test row eight times gave a mean of 126.5 but the two floating products rounded it down to 126. Compute DC exactly so the encoder's chosen tie rule gives 127. This is encoder consistency, not a mandated encoder rounding rule. Flat blocks skip both matrix products. |
| Annex C | Picture start spacing at 400 kbit/s is 2,000 bytes with delay 3,600 ticks. No full buffer simulation. |

* Isolated regression failed with 126 before, all five tests passed after. Header, DC, ordering, count, rate and quantizer mutations detected 12/12. Boundaries include empty, 1×1, 512/513 frames and misaligned field height.
* Python seed 174 generated 512 streams (1–7 pictures, constant 8×8 blocks per frame or field, repeated references, B on/off, quantizers 1–31, CBR/VBR, up to 720×576). Pinned FFmpeg and libmpeg2 0.5.1 pgmpipe each returned exact Y/Cb/Cr in display order for 512, wrong 0, refused 0. These signals isolate DC, not arbitrary AC quality.
* All 2,048 last-picture plane size corruptions rejected, no panic, false success or 10 s timeout. Run took 33.29 s including tools, peak child RSS 33,556 KiB. Sixteen flat 720×576 encodes were byte-identical before/after with 0.292/0.194 s user CPU and 0.490/0.504 s wall time under concurrent load.

No official raw encoder corpus verified. Full workspace, other systems and exhaustive VLC checks remain open.
