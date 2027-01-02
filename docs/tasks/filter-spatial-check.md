# Independent review of #129

| Requirement | Evidence and gaps |
|---|---|
| Inverse homography | Projective coordinates are invariant to common nonzero scaling. The old determinant accepted identical rows and refused identity scaled by 1e±200. Normalize rows for the rank test and reject cancellation within a conservative floating-point error bound. Extremely ill-conditioned valid matrices may be refused. |
| Rotation and bilinear sampling | Checked inverse signs, replicated edges, poles and convex weights. Skip a redundant full sample scan before perspective validates the frame. Extreme coordinate arithmetic can still be refused. |
| Blur and sharpening | Checked impulse, separable normalization and radius 128. Sharpening uses rounded blur. |
| IPOL Buades et al. (2011), pixelwise NL-means | Squared patch distance and exponential weighting. Per-plane variant without noise-floor subtraction, not the patchwise demo. |
| Temporal bilateral and logo fill | Checked range and spatial terms, inverse distance and boundary refusal. No motion registration or original detail recovery. |

Sources: https://www.ipol.im/pub/art/2011/bcm_nlm/article.pdf and
the projective, rotation and interpolation formulas linked in #129.
No complete official suite established. Linux only.

The duplicate-row regression failed before repair. Five module tests
passed in an isolated rustc --test build. Tests caught 13/13 injected
errors after adding a missed maximum-radius case: normalization,
Gaussian variance, radius, temporal input, both rotation offsets,
determinant tolerance and scaling, division by z, averaging divisor,
edge index, patch error and logo boundary.

Python seed 127 generated 512 RGB or YUV files at 8–16 bits, 1–33
by 1–31. Compared 0/360 degrees with identity and ±180 on full planes
with reversed planes. 512 exact, 0 wrong, 0 refused.
2048 random wrong-length RGB files yielded 2048 errors, no output,
panic or timeout. Valid-length pixel damage is not detectable by length.
FFmpeg and ImageMagick read back a planar grey ramp. A maximum
8192×4096 RGB8 zero rotation took 22.11 s under build load, peak child
RSS 492592 KiB across the script. cargo build --release --example
filter_spatial passed. No final check.py, full cargo test or clippy result.
