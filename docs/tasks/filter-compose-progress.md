# filter-compose: composite frames and generate test patterns

## Implementation

Add source-over with a straight alpha plane, six blend modes, fades, crossfades, wipes, slides and row-major layouts. Add chroma key and spill suppression, borders, grids, vignettes, solid patches, eight full-amplitude bars, ramps and checkerboards. The example processes planar RGB or full-range BT.709 YCbCr, including partial edge cells.

## Verification

Five isolated Rust tests and the generated raw frame script passed. Coverage includes 8–16 bits, all four layouts, odd dimensions, clipped overlays, bad alpha, flat colour arithmetic, keying, transitions and layouts. Scratch faults that ignored the alpha column, omitted the slide offset and disabled spill removal failed alpha_and_clip, moves_and_tiles and green_key respectively.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Opaque backdrop. Mixing uses encoded samples. For keying, measure squared Euclidean distance after projecting off the grey axis and suppress positive projection onto the key. Use equal-sized cells, black padding and box averaging at chroma edges. The bars are synthetic, without broadcast calibration. No ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.w3.org/TR/compositing-1/
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.709-6-201506-I!!PDF-E.pdf

## Repository checks

On Linux, cargo test passed (704 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-compose passed (1/1) with the pinned ffmpeg toolchain.
