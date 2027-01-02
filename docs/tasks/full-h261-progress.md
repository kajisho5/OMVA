# H.261

Started from main c796241, merged codex/check-theora-dirac-h261
4a0231e. This is the reviewed branch for the H.261 module. Preserve
the original mono-picture calls and MBA stuffing checks. The shared
Theora and VC-2 entries stay as reviewed.

Source https://www.itu.int/rec/T-REC-H.261-199303-I/en
Use clauses 3.2, 4.2, 5.2 and Annexes A and B. Checked the visually
printed Tables 3 and 4 because PDF extraction introduced spurious
digits. Table 5 covers run and level, including first-inter exceptions.

## Decoder

Implemented the ten MTYPE forms, differential motion with boundary
resets, 8 by 8 separable prediction filtering, coded block patterns,
run-level and escape data, signed odd reconstruction and spare fields.
The iterator accepts contiguous bits and FFmpeg zero-aligned packets.
The first six-picture testsrc2 QCIF stream at Q6 from FFmpeg n9.1
decoded with maximum absolute differences 1, 2, 2, 2, 2, 2. The first
picture carried 5022 nonzero AC levels and 508 escape codes.

## Encoder

Implemented integer motion search across both axes, prediction with
optional filtering, DCT residuals, intra choice, skip, variable
quantization, picture caps and closed-loop rate control. Retained
the reviewed test for truncated MBA stuffing. Zero alignment is only
accepted at a normal packet boundary, never as a partial next word
in a trailing MBA stuffing run.

First FFmpeg n9.1 comparison of the reconstructed stream over 15
testsrc2 pictures per case gave maximum difference two at both
sizes, Q6, 128 and 384 kbit/s. At 384 kbit/s both measured 387596
bit/s over this short interval. Next check Annex A, longer rate
control and HRD occupancy.

## Buffer and precision

An initial 160-picture, 64000 bit/s CIF stream measured 64022 bit/s
overall, yet the simulated post-removal occupancy reached 12.1508
ticks of arrivals where Annex B requires less than four. Changed the
132-picture refresh to a rolling schedule. Track the decoder buffer
in 1/30000-bit units. Allocate residuals subject to a lower bound
before adding any mandatory stuffing. Drain only the first complete
picture at each eligible tick.

The independent simulation now stays below four ticks in all ten
160-picture comparisons. Table values include the initial acquisition
picture and use 30000/1001 pictures per second.

| Target bit/s | QCIF average | Peak ticks | CIF average | Peak ticks |
|---:|---:|---:|---:|---:|
| 64000 | 63952 | 3.1731 | 67206 | 3.9998 |
| 128000 | 127963 | 2.0573 | 129607 | 3.9996 |
| 384000 | 383961 | 2.0225 | 383961 | 2.0185 |
| 768000 | 767963 | 2.0136 | 767975 | 2.0116 |
| 1536000 | 1535940 | 1.0069 | 1535954 | 2.0063 |

At 64000 bit/s the initial CIF picture alone costs 26128 bits. The
last 40 of 140 frames in the integration test measured 63974 bit/s.
QCIF measured 64076 bit/s. The short-window average includes a real
startup penalty.

Annex A exercised 10000 blocks each for ranges [-256,255], [-5,5]
and [-300,300], then repeated with signs reversed. All per-pel limits
passed. The maximum error was one and the largest overall mean square
error was 70/640000. Zero maps exactly to zero.

## Stream checks

The two-picture independent fixtures cover all ten macroblock types,
GEI, PEI, stuffing and contiguous non-byte-aligned starts. The aligned
fixture matched FFmpeg n9.1 and the expected video planes
exactly. A staircase and the vectors +15, -1, +15, -15, +15 tested
the shared difference code for both signs of 16 and odd chroma
displacements. All expected samples matched both decoders.

All 4096 damaged pictures were processed. The 11 independent planted
errors were detected. Debug and optimized builds matched 30 files
and the reports for fixed quantizers and rate targets on Linux.

## Usage

For 352 by 288 video, replace 352 with 176 for QCIF. Inputs are
planar eight-bit 4:2:0. The optional interval counts source ticks.
Use fresh paths.

```sh
cargo build --example full_h261 --release
target/release/examples/full_h261 encode in.yuv out.h261 352 bps 384000 1 recon.yuv
target/release/examples/full_h261 decode out.h261 decoded.yuv
target/release/examples/full_h261 encode in.yuv fixed.h261 352 q 9 2
```

The Annex D API accepts a four-phase still at twice the width and
height, and can reassemble the selected versions of its sub-images.
This is an elementary video codec. No physical channel framing is
required for these files.

## Final checks

Both sizes and all 31 requested quantizers decoded in FFmpeg n9.1.
The seeded eight-picture noise runs peaked at 63616 and 254000 bits
under the two picture caps. All 1101 cargo tests passed. cargo clippy,
cargo clippy --example full_h261 and cargo build --release passed.
python3 .claude/skills/verify/check.py full-h261 theora-dirac-h261
passed 2/2. No other operating system or link-layer testing. Draft
PR #276 contains the fault injection list and measurements.
