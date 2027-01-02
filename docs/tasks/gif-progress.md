# gif progress

## Stage 1 — GIF87a and GIF89a

From the GIF89a specification hosted by W3C, including Appendices E and F. Read interlaced and sequential images, global and local palettes, transparent indices, disposal, loop counts and delays. Write LZW with growing codes and table resets, reduce large palettes by weighted median cuts, and crop unchanged opaque pixels. The reader handles deferred clear codes. The examples use full RGBA frames.

The generated script passed 70 FFmpeg 9.1 comparisons, half from each writer. It exposed a single zero byte after a byte-aligned end code on some FFmpeg streams. A regression test now checks the alignment and rejects longer or nonzero tails. Independent round trips included an opaque 256-color frame followed by transparency. The focused standalone suite passed.

## Next

Optimize LZW and screen composition, measure and finish hostile-input checks.
