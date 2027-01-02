# File subtitles

Base 1c541e5 with checked text shaping 78470f4 and subtitle rendering 2e4d717.
The checked shaping review outside the requested paths is excluded. Both library exports share one added line.

Work in progress. Implement file parsing, font shaping and time-based RGBA rendering, then measure placement against the pinned ASS filter, run damaged inputs, mutations and the repository tests. Do not start the next component before acceptance.

OpenType layout now reads a selected face, maps script features and applies GSUB, pair positioning and mark anchors. A local probe using DejaVu Sans reduced office to four glyphs and Arabic salaam to three. TTC outlines and Noto Color Emoji cmap checked. Remaining work includes variable outlines, bitmap decoding, script interpretation and raster comparison.

Script::parse and frame now take actual UTF-8 ASS/SSA, a font list, output size and time. Rasterizer, override transforms, clipping, karaoke and curve drawing connected. First 39 pinned executable comparisons found one failure. An underline using a fixed offset ends three pixels too low. Use the font post metrics and repeat. Bitmap colors and gvar still pending.

Fixed the underline using post metrics. All four ink edges now within one pixel on the initial 39 samples at alpha >= 16. Added TrueType variable font instantiation with avar, gvar, sparse point interpolation, composite offsets and phantom advance deltas. Rendered the same Roboto text at wght 100, 400, 850. Alpha sums were 169575, 491562, 796254. Noto Color Emoji U+1F600 rendered with 103 RGB values including the background. Added embedded bitmap decoding including PNG checksums. Pending reproducible tests, deliberate defects and full verification.

## Usage

Create Face::read(font_bytes, 1) for each font, or Face::instance with design coordinates. Script::parse takes UTF-8 bytes. Script::frame(&fonts, width, height, ms) returns straight RGBA scanlines. The example accepts script, milliseconds, dimensions and font paths with optional #face and @wght=700 suffixes. A leading @ in an ASS font name selects vertical layout.

## Verification checkpoint

Linux CARGO_PROFILE_DEV_DEBUG=0 cargo clippy passed. SUBTITLE_ROBOTO=/tmp/var.ttf python3 tests/full-subtitles/run_tests.py passed with pinned FFmpeg n9.1-7-gb19b76de55 and system DejaVu Sans. 39/39 bounding boxes at 640 by 360 within one pixel on every side at alpha threshold 16. 28 exactly equal. Remaining differences are at partially covered edge pixels. Font selection confirmed through the executable log. The first SSA comparison used different kerning settings. With kerning off the right edge for Frame is 127 and with it on 125 in both renderers. Independent rectangle checks include timing, layer order, motion, clips, accelerated transforms, rotation, border, fade and karaoke.

6144 damaged inputs completed. 2048 invalid UTF-8 inputs, 1210 of 2048 ASCII edits and 1652 of 2048 truncated or bit-flipped fonts rejected. Some mutations affect unused fields or leave a valid input. No panic. python3 -B tests/full-subtitles/mutations.py passed a clean control then detected seven individual changes to end time, motion time, karaoke units, rotation sign, opacity, clipping and shadow offset.

## Acceptance

cargo test passed all 703 tests without skips. cargo clippy passed. With the pinned executable, python3 .claude/skills/verify/check.py full-subtitles text-shaping subtitle-render passed all three components. Debug and optimized builds generated identical RGBA bytes for all 39 samples and three extra fonts on Linux. In a separate optimized harness 2048 mutations of Roboto glyf, gvar, loca, fvar, avar and hmtx completed, 737 were rejected. The two damage runs total 8192 inputs.

The measured target is placement. This is not certification of every optional script, font table, language or Unicode conformance test. Windows and macOS remain untested. Inputs are UTF-8 and fonts are supplied separately. The color paths use COLR v0 and CBLC/CBDT, and variation uses TrueType outlines. Complex isolate controls and script-specific Indic reordering are unverified. No program integration.
