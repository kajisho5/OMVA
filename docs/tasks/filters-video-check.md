# Independent integration review of #216

| Contract | Result / gap |
|---|---|
| Chain lifecycle | Empty extend previously reported success after finish or failure. Reject before advancing the iterator. Release all buffered frames and scratch files on terminal returns, including incomplete groups. Validate generator intervals before allocating images. |
| Native grids and time | Checked wraparound by modular indexing per plane, bottom-first split/weave, reverse, two loops and tick output. Plane extents use ceiling division. No new color transforms. |
| Rectilinear sampling | Every ray from a 1×1 source has the same texel. Skip trig only after dimension and angle validation. The 33,554,432×1 16-bit 420 projection exceeded a 10 s probe before, then emitted 134,217,728 bytes in 0.465 s. |

* Python seed 216 generated 512 raw files with 1–5 frames, 8/9/10/12/16 bits, RGB and YUV 420/422/444 including 1×1 and odd sizes. NumPy independently checked every output byte and all timestamps. 512 exact, 0 wrong, 0 refused. FFmpeg 9.1 also read the planar outputs unchanged (GBR plane transport for RGB, no color comparison).
* 2,048 damaged lengths rejected, no false success, panic or 10 s timeout, no partial stdout. End-to-end 19.82 s, peak child RSS 28,204 KiB. Separate baseline default and argument-edge sweep, excluding extreme panorama dimensions after the timeout, gave 2,107 successes and 197 errors in 2,304 calls. These are stability probes, not reference matches.
* Both new regressions failed before. 58 isolated tests passed including the existing 108-entry exercise. Detected 12/12 compiled mutations after adding direct passthrough validation and an incomplete synchronous group.

No common official corpus identified for the combined stages. No independent numerical oracle for all 108 effects, full workspace or other operating systems.
