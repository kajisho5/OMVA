# Independent review of #197

| Specification | Finding / limits |
|---|---|
| ID3v2.4 Structure §§3.3 and 4, Frames §4.2 | Mutagen's terminated UTF-8 title and trailing zeros were rejected. Accept a single optional terminator and all-zero padding after frames, reject interior separators and title newlines. Write compact tags without preserving unused padding. Do not strip trailing zero bytes from embedded covers. |
| Exif and ICC.1:2022 §10.15 | Inspected ASCII termination and localized string layout. Original example exercises fixed-size edits. No general directory or profile validation. |
| XMP / C2PA | Original rating and preservation example only. No validation of claims, signatures or image content. |

Seed 197, Mutagen 1.48.1 generated 512 unflagged tags with varied Unicode, padding and opaque PNG/JPEG-labelled bytes. Mutagen and an independent synchsafe field reader each verified all 512 rewritten titles, MIME values and payloads exactly. Zero wrong or refused. This measures field preservation, not byte-identical padding or image validity.

All 2,048 nonzero padding, size high-bit, flag and newline corruptions refused. No panic, false success or 10 s timeout. Whole comparison took 7.03 s with peak child RSS 11,904 KiB. Scan padding only at frame boundaries without copying. Both regressions failed before. Three isolated Rust tests and original example passed. Detected 12/12 mutations after adding an explicit 128 boundary check.

No official suite verified. No large randomized tests outside ID3, full workspace or cross-platform validation.
