# filter-spatial: filter and transform planar images

## Implementation

Add separable box and Gaussian blur, Gaussian unsharp masking, bilateral spatial and temporal denoising, pixelwise non-local means, rotation and inverse homography resampling, and rectangular logo removal. Accept odd-sized RGB, 4:2:0, 4:2:2 and 4:4:4 from 8 through 16 bits.

## Verification

Four isolated Rust tests and the example script passed. Signals included a single impulse, flat planes across layouts and depths, similar and dissimilar temporal samples, a coordinate ramp and a projective mapping. Changing the two-axis normalization failed impulse. Discarding temporal frames failed similar_patches. Reversing a rotation offset failed geometry.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Filters operate on native planes. Geometry uses integer pixel centres, bilinear interpolation, replicated input chroma and averaged output cells. Noise filtering uses bounded direct searches without motion registration. The logo mask is filled from inverse-distance weighted row and column boundaries and cannot recover original objects. No subjective evaluation or ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.ipol.im/pub/art/2011/bcm_nlm/article.pdf
- https://en.wikipedia.org/wiki/Gaussian_blur
- https://en.wikipedia.org/wiki/Unsharp_masking
- https://en.wikipedia.org/wiki/Bilinear_interpolation
- https://en.wikipedia.org/wiki/Homography_(computer_vision)
- https://en.wikipedia.org/wiki/Rotation_matrix
- https://en.wikipedia.org/wiki/Bilateral_filter

## Repository checks

On Linux, cargo test passed (703 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py filter-spatial passed (1/1) with the pinned ffmpeg toolchain.
