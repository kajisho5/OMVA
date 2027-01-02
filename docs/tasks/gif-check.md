# Independent check of #122

| GIF89a | Result |
| --- | --- |
| §§20–23 | Section 22 requires every raster index to be in the active table. An index of 2 in a two-entry table succeeded when transparent. Section 23 suppresses drawing only. Check before allocating a canvas. |
| §23 disposal, Appendix E | Checked restoration, delays and interlace. Plain text is still unsupported. |
| Appendix F | Tested LZW with 1–64 generated colours. Existing single aligned zero byte exception after EOI remains. |

No official corpus located in the W3C text. Seed 122, ImageMagick, random 1–100 dimensions and interlace settings. 512 exact compared to the decoded palette, 0 wrong, 0 rejected. Five differed from pre-encoding RGB because the generator changed palette values. Also round-tripped 65535×1. Both ImageMagick and FFmpeg 9.1 reproduced 32 OMVA stills exactly with one frame requested. Truncated, bad signature, zero width and zero height cases gave 2052 rejections without panic, output or timeout. Harness elapsed 51.19 s, maximum child RSS 135424 KiB including external tools. Full 64 Mi pixel canvas allocation not attempted.

Isolated module 13/14 before, 14/14 after. Detected all 12 injected faults covering palette bounds, disposal validity, transparency flag, right edge, interlace, background, trailer, comment, loop, delay, LZW minimum and plain text label. Added a diagnostic assertion after the last survived. Focused Cargo tests passed 14/14. Full repository tests pending.
