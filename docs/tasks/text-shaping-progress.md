# Text shaping

Unicode 17 extended graphemes passed all 766 official test cases via a local
Rust harness. The included derived property tables carry the Unicode license.
Linux cargo clippy and python3 tests/text-shaping/run_tests.py passed. Breaking
ZWJ handling, pair advance or axis normalization failed separate checks.

Implemented Japanese break candidates and single-line bidi for letters,
digits and whitespace. OpenType entry points take preselected subtables for
single and ligature substitution, pair advance, COLR v0 layers and fvar axes.
No full script or feature selection, outline variation, CPAL rendering, other
lookup formats, general UAX 14 or full UAX 9. No system comparison.
