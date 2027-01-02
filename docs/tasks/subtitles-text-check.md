# Subtitle editing review of #145

| Reference | Finding and repair | Remaining scope |
| --- | --- | --- |
| XML 1.0 §§2.5–2.7 and 3.1 | Skip comments, processing instructions and CDATA while locating tags. Ignore quoted greater-than signs. Preserve original byte offsets. | No full XML validation or namespace resolution |
| TTML2 paragraph timing | Explicit unprefixed paragraphs only. Reject timed body/div ancestors, sequential containers, nested and self-closing paragraphs rather than editing the wrong span. | No frame/tick timebase or inherited timing evaluation |
| ASS, SSA, SCC, SAMI, LRC, MicroDVD | Existing seven-format preservation and edit fixture function passed against isolated example | No comprehensive caption display, styling or audio sync verification |

Originally a comment could become an editable cue, a quoted greater-than sign could terminate a tag and CDATA could truncate a cue. The regression failed before repair. Four isolated tests passed. Detected 12 changes across comments, CDATA, quotes, parent timing, empty tags, fractional units, duration, centiseconds, style, SAMI end, parity and drop-frame count. Added an unmatched close after a self-closing paragraph to catch the surviving empty-tag change.

W3C ttml2-tests main archive, all 739 presentation/validation case XMLs including pending, excluding configurations and resource files. Of 387 labeled valid, 35 preserved byte exactly and 352 refused. All 352 labeled invalid refused. Many refusals are unsupported features or lack of editable cues. These counts measure editability, not validation or rendering conformance.

Python seed 145 generated 512 timed documents with UTF-8, randomized lengths, start and duration, and a commented copy of the editable word. 512 correct edits, 0 wrong, 0 refused. Both Expat via minidom and libxml2 via lxml read all outputs and returned the expected paragraph. Missing root close, unterminated CDATA, duplicate begin or unsupported inherited timing gave 2048 refusals, no false success, panic or 4 s timeout. 5.10 s including comparisons, peak child RSS 16628 KiB. The TTML path no longer allocates a lowercase copy of the document. The 16 MiB cap was not load-tested.
