# Full APV

Started from 11a58863 with check-apv f932cf63. RFC 9924 sections 4
through 9 and Appendix A. At QP 12 in 422-10, isolated DC +32 decoded
as a flat 522 in FFmpeg 9.1. Scan slot 1 at +32 produced rows
526,524,520,515,509,504,500,498. Slot 2 at -32 produced the reversed
sequence down columns. These probes distinguish coefficient-local
indices and the inverse orientation of the basis in Figure 25.

Implemented full pixel input and output in AccessUnit and read_unit,
including the seven primary profiles, partial edge tiles, per-component
and per-tile QP, custom matrices, optional repeated sizes and AU info,
colour information, typed and opaque metadata. Frame::pixels now also
reconstructs the original coefficient-domain API. The legacy example
checks actual samples for the signed extremes.

The generated cross-decode suite passed 56 byte comparisons (14 from
liboapv, 42 from OMVA). A 12-bit QP 0 ramp exposed saturation with
matrix[0] = 8 in the example. A constant offset of 2048 would require
a DC magnitude of 52429, outside signed 16-bit syntax. The example
now uses 16 through 39. Nonzero custom entries 1 through 255 remain
legal, with coefficient clipping. The original-accuracy and exact
cross-decoder tests pass together. Full repository checks in progress.

Draft PR #239. Linux cargo test passed 773 with no ignored tests.
cargo clippy passed. check.py full-apv apv passed both components.
All commands used CARGO_PROFILE_DEV_DEBUG=0. Four additional 1080p
cross-decodes (40 and 72 tiles) agreed exactly. Debug and optimized
outputs and decodes matched for 28 cases. No macOS or Windows run.
The mutation test rejected eight faults in matrix addressing, column
shift, orientation, scan order, tile origin, output depth, metadata
length and DC adaptation. The unchanged control passed.
