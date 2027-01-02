# Text shaping review of #166

| Unicode 17 or OpenType provision | Exact | Different | Refused |
| --- | ---: | ---: | ---: |
| GraphemeBreakTest, UAX 29 | 766 | 0 | 0 |
| LineBreakTest vs Japanese candidate policy | 13991 | 5347 | 0 |
| BidiCharacterTest, visual indices | 1 | 0 | 91706 |
| BidiTest, visual indices by requested base | 4668 | 0 | 765573 |
| Python GSUB type 4 sets, seed 166 | 512 | 0 | 0 |
| Broken GSUB sets | 0 | 0 | 2048 |

UAX 14 LB14 prohibits a break between opening punctuation and the next character even across spaces. The original offered such a break. Mandatory breaks and the exclusive end are preserved. This remains a Japanese tailoring. The large difference count includes incomplete default line-breaking rules. Bidi was checked only for returned order. Auto direction was supplied externally and unsupported classes in the abstract class suite were represented by an unsupported neutral. Refusals are not passes.

OpenType GSUB LigatureSet orders records by preference. The first match hid malformed later records in the selected set. Retain that preference while checking all selected records within the existing comparison budget. Unselected sets, full font lookup selection and all variation instances remain unchecked.

Both regressions failed before repair. Two isolated tests and original example passed. Twelve mutations caught after adding an offset into the set header and an adjacent SingleSubst fixture. Mutations covered punctuation context, preference, component bounds, component size, offsets, output glyph and matching. Random files varied glyph IDs and 2–30 components. Truncations and null offsets all refused, no false success, panic or 5 s timeout. 5.34 s mixed run, largest child RSS 8704 KiB. Constant extra state for both repairs. No file writer or full font corpus here.
