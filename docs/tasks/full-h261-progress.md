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
