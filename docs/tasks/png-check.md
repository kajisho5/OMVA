# PNG on main e7df6cc

An IHDR width bit flip changed the reported width from 4 to 5 without updating the CRC. probe and analyze both reported verified=true for the damaged file. The full decoder already checked the CRC. The header reader now checks the same chunk type and data bytes before trusting dimensions, colour, animation or orientation. W3C PNG Third Edition §§5.3–5.5 and decoder error handling, plus docs/image-spec.md §4.

- The new generated test failed before this change. It covers seven damaged data or CRC positions across IHDR, cICP, IDAT and IEND. probe and analyze now reject the damaged width and read the control.
- cargo test --lib png:: passed 22/22. cargo clippy --lib and python3 .claude/skills/verify/check.py png passed including 19 exact cross-decoder streams, compositing, transparency and 16-bit checks.
- Seed 900. 512 random RGBA inputs, 8-bit and 16-bit big-endian, widths 1–70 and heights 1–65. After encoding, OMVA and FFmpeg 9.1 restored all source bytes. 2048 signature errors and truncations rejected without output, panic or timeout.
- Detected 7/7 planted mistakes affecting CRC comparison, covered byte range, animation flag, full-range polarity, sRGB recognition, cICP field order and end offset.

CRC verification in the header path reads compressed bytes but does not inflate them. The reader can still report properties of a file with invalid pixel syntax and correct checksums. No performance, cross-platform or full workspace run.
