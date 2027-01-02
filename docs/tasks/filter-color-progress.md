# filter-color: apply colour controls, cube LUTs and HDR tone mapping

## Implementation

Add planar 8–16 bit RGB and 4:4:4, 4:2:2 and 4:2:0 processing including partial edge cells. Convert BT.601/709/2020 matrix coefficients and full or limited ranges. Chain brightness, contrast, saturation, hue, gamma, piecewise linear curves, balance, temperature, mixing, levels and 1D linear or 3D tetrahedral LUTs. Decode PQ or HLG and map to SDR with the BT.2446 method A curve. Include a raw frame example.

## Verification

Seven isolated Rust tests passed. The generated raw frame script passed, including odd sizes across all depths, neutral grey, primaries, HDR endpoints, inversion and invalid input. In separate scratch builds, neutral_and_primary caught a changed BT.709 red coefficient, domain_and_tetrahedron caught swapped red and green strides, and hdr_anchor_points caught an altered PQ exponent.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Matrix changes preserve RGB primaries. No gamut adaptation. Temperature uses three Planck samples relative to 6500 K. HDR assumes a 1000 cd/m² display and 100 cd/m² BT.2020 SDR target. One LUT per cube file. A text search of the Adobe specification incidentally displayed lines of its sample appendix. Only the specification text in sections 5–8 was used for the parser and interpolation. No external HDR display or ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.601-7-201103-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.709-6-201506-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.2020-2-201510-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.2100-3-202502-I!!PDF-E.pdf
- https://www.itu.int/dms_pub/itu-r/opb/rep/R-REP-BT.2446-1-2021-PDF-E.pdf
- https://kono.phpage.fr/images/a/a1/Adobe-cube-lut-specification-1.0.pdf
- https://www.w3.org/TR/filter-effects-1/
- https://en.wikipedia.org/wiki/Planck%27s_law

## Repository checks

On Linux, cargo test passed (706 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-color passed (1/1) with the pinned ffmpeg toolchain.
