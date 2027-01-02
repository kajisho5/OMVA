# Picture subtitle review of #148

| EN 300 743 V1.6.1 | Result | Gap |
| --- | --- | --- |
| §7.2.3 | Check x + width and y + height within 720 by 576 in both directions before allocation | No display definition segment support |
| §7.2.4 | Exactly one CLUT depth flag. Emit all-zero components when Y is zero and reject malformed entries | Legacy noncanonical transparent entries are now rejected |
| §7.2.5 | Accept absent or one zero stuffing byte, verify interleaved fields and short runs | No progressive or stateful composition |
| DVD and PGS | Existing DVD nibble fixture and explicit PGS refusal checked | No new PGS support or DVD program-chain integration |

The original wrote nonzero transparent components and allowed off-screen regions. Regression failed before repair. Three isolated tests and existing fixture function passed. All 12 changes caught after adding an unused palette entry case. Mutations covered four edge inequalities, two flag checks, transparent component read/write, stuffing, run count, alpha and field order.

Python seed 148 generated 512 raw DVB display sets with a binary mask, randomized position and dimensions up to 128 by 68, including 1x1 and odd fields. Rust read and rewrote all 512. Independent Python field parser and FFmpeg via PyAV each returned all 512 masks exactly. FFmpeg also matched all coordinates. Zero wrong or rejected. Invalid sync, x, y and CLUT flags led to 2048 refusals without panic, false success or 5 s timeout. 6.69 s total, peak child RSS 31216 KiB. Reserve the known raster length while interleaving. No official suite identified. No full-screen or broad DVD random sweep, no independent renderer color comparison.
