# VC-2

Started at main c796241, merged codex/check-theora-dirac-h261
4a0231e. The reviewed VC-2 entry is in that shared branch.
Use SMPTE ST 2042-1:2022 for Low Delay (0) and High Quality (3),
including asymmetric transforms and fragmented pictures. Annex C
points to earlier editions for Simple (1) and Main (2). Use the
2012 edition for both core profiles.

- https://pub.smpte.org/pub/st2042-1/st2042-1-2022.pdf
- https://pub.smpte.org/doc/st2042-1/20120802-pub/st2042-1-2012.pdf

Observed FFmpeg n9.1 emit one sequence per frame and a next parse
offset of 13 at the end of each. The normative value is zero. Write
zero and accept an explicit header length for interoperability.

## First interoperation

Implemented all four coded picture syntaxes, including 2012 arithmetic
contexts and multi-codeblock subbands. Seven reversible integer lifting
filters. Default matrices from Tables D.1 through D.8. Added variable
slice grids, quantizer control, fragments, asymmetric transforms and
field or frame coding. Full HQ zero suffixes gave exact FFmpeg n9.1
playback in the initial examples. Relying on implicit bounded ones
produced four different bytes in 73728 at Q0. Decode both forms.

48 FFmpeg HQ streams across 420/8, 422/10, 444/12, four filters and
depths 1, 3, 4, 5 decoded exactly. The first 16 files in the reverse
direction with LeGall 5/3 also matched in all four profiles. Broader
probes found differences on other filters and high depths. With an
explicit Low Delay allocation of 128, 256 and 512 bytes per slice,
FFmpeg and OMVA differed, yet 127, 129, 257 and 513 matched. Retain the
13.5.3 length rule and avoid powers of two when picking a size.
