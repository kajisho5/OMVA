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

## Rate and error control

Added field splitting and weaving for both temporal orders. Added
rational rate allocation, quantizer search with bounded padding,
picture count wraparound, geometry and partition limits. Independent
plane budgets can be lowered by the caller. A single iterator holds
only one partial picture.

An initial DC ramp exposed open-loop accumulation. Use reconstructed
DC neighbors for core and automatic Low Delay analysis. At Q18 with
LeGall depth 3 and a 320 by 192 testsrc2 frame this raised Simple
and Main PSNR from 34.859 to 42.773 dB and Low Delay from 42.673
to 47.550 dB. A fixed allocation of bytes per Low Delay slice can
change the quantizer after the transform and retains open-loop
prediction. Added a step-one ramp regression.

At 25 frames/s, four frames at 2 and 4 Mbit/s used 40013 and 80013
bytes respectively in all four profiles. These counts include the
13-byte terminal unit. The earlier runs decoded byte-exactly with
FFmpeg. Top and bottom field order tests and both v3 fragmented
profiles recovered lossless input. The focused suite includes 8192
damaged cases, all seven filters, 49 asymmetric filter pairs and
all default matrices.

## Integer Daubechies check

Generated 257 individual LL planes from -128 to +128 with all other
bands zero. The expected 2 by 2 sample groups come directly from
Table 22 with doubled coefficients at the boundary. For -128 the
expected values are 86, 85, 86, 85 in scan order. FFmpeg returned
85 throughout that group. OMVA agreed with the equations in all
257 cases and FFmpeg differed in 228.

## File tests and independent predictions

Run the example with planar files, using fresh output names. The
arguments after the profile are width, height, chroma, bit depth,
wavelet index, transform depth, quantizer and partition columns and
rows. The grid selects codeblocks in Simple and Main. The example
uses 25 fps and little-endian samples for depths above eight bits.

```sh
cargo build --release --example full_vc2
target/release/examples/full_vc2 encode in.yuv out.vc2 hq 1920 1080 422 10 1 3 18 5 3
target/release/examples/full_vc2 decode out.vc2 decoded.yuv
```

The API accepts other rates, color parameters, slice quantizers,
matrix entries, per-level codeblock grids and sample limits. The
example limits compressed input to 256 MiB. The default plane limit
is 2^24 padded samples total, adjustable up to 2^27. The decoder checks
the minimum payload before allocating the picture.

A zero-length neutral HQ component produced differences of up to
four codes in FFmpeg at 10 and 12 bits. One explicit byte of ones
fixed all six neutral tests for LeGall, Haar with shift and Fidelity.
Direct Simple packets built from the tables gave two additional
12-bit checks independent of the encoder.

- For Fidelity at depth three with zero high bands, a constant value
  of 512 above midpoint gives LL = 512 * 64 = 32768. FFmpeg diverged
  there and agreed at 511. OMVA gave the expected constants through
  2047. This is consistent with a signed width boundary.
- For Haar with shift, three neighbors of -8176, -14184 and -15280
  predict floor((-37640+1)/3) = -12547. Residual 8835 yields -3712.
  After three shifts and adding midpoint the required sample is
  1584. OMVA returned 1584 and FFmpeg 1585 across that 8 by 8 region.

Eight LeGall 1920 by 1080 10-bit 422 files (four profiles at Q0 and
Q18) decoded exactly against FFmpeg. At 160 by 96 the 56 compressed
streams and their 56 decoded outputs were identical with and without
optimization on Linux. The first planted tap error was invisible with
a zero high band. Added a nonzero high pair and reran all 13 fault
injections. Each now fails the corresponding test.

## Verification checkpoint

- Eight more files at 3840 by 2160, 8-bit 420, LeGall depth 3,
  Q0 and Q18, grid 15 by 9, matched between the two decoders.
- Repeated the 168-file comparison after the neutral-component fix.
  All 84 lossless files recovered the original pixels. 112 of 168
  matched FFmpeg. The 56 differences include filter 6, non-HQ
  Fidelity at 10 and 12 bits and non-HQ filters 0, 1, 2, 4 at
  12 bits. The probes above isolate specific examples. They do
  not establish the cause of every difference.
- cargo test passed 1104 tests, none failed or ignored.
- cargo clippy and cargo clippy --example full_vc2 passed.
- python3 .claude/skills/verify/check.py full-vc2 theora-dirac-h261
  passed both components with FFmpeg n9.1.
- Draft PR #293. Stopped at item 10 by request. Items 11 and 12
  remain unstarted. Resume with full-speech-codecs from fresh main.
