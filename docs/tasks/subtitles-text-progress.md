# subtitles-text: read and rewrite timed text and CEA-608 pairs

## Implementation

Parse ASS, SSA, TTML, SCC, MicroDVD, LRC and SAMI timing. Serialize edited cue bodies into their source documents. Keep ASS/SSA style sections, fields, local colour, position and override syntax, markup and line endings. Decode and encode odd-parity 608 pairs and basic single-line channel-one pop-on events.

## Verification

Three isolated tests and generated examples passed. All seven formats reproduced the source bytes, then changed only the requested cue text or SCC pair. Checked drop-frame boundaries, basic CEA-608 accented characters, parity and style selection. Changing centisecond scaling failed styled and time_bases. Inverting parity failed parity. Using the wrong style column failed styled.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

UTF-8 source-preserving editing. ASS/SSA require standard event columns. Caller retains inline formatting when replacing bodies. TTML handles explicit unprefixed paragraphs with clock or second/millisecond times, without inherited timing, XML validation or styling interpretation. SAMI uses successive sync starts. LRC supports a single timestamp per line. MicroDVD returns frame numbers. SCC transmission events preserve other controls but text conversion handles only basic single-line pop-on, not roll-up, paint-on or a complete caption renderer. No ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.matroska.org/technical/subtitles.html
- https://aegisub.org/docs/latest/ass_tags/
- https://www.w3.org/TR/ttml2/
- https://www.theneitherworld.com/mcpoodle/SCC_TOOLS/DOCS/SCC_FORMAT.HTML
- https://www.theneitherworld.com/mcpoodle/SCC_TOOLS/DOCS/CC_CODES.HTML
- https://en.wikipedia.org/wiki/MicroDVD
- https://en.wikipedia.org/wiki/LRC_(file_format)
- https://en.wikipedia.org/wiki/SAMI
- https://www.theneitherworld.com/mcpoodle/SCC_TOOLS/DOCS/cc_charset.gif

## Repository checks

On Linux, cargo test passed (702 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py subtitles-text passed (1/1) with the pinned ffmpeg toolchain.
