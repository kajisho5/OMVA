# Video filter integration

## Integration

Based on main 1c541e5 and the ten checked filter branches. The sole change to the library root exports filters. Moved the material into src/filters. Removed the old module paths and updated their examples. One Frame, Format and Layout serve all stages. Native-grid algorithms borrow planes from that frame. No program wiring or edits to shared media infrastructure.

## Use

Run `cargo run --release --example filters_video -- catalog` to get the 108 entries as JSON. For raw planar data, a pipeline such as `cargo run --release --example filters_video -- raw 17 13 10 420 gamma gamma=2 reverse < input.yuv > output.yuv` writes pictures to stdout and timing and analysis to stderr.

Use Config::new(name, args) for each stage, then Chain::new, push or extend, and finish with a fallible output callback. Times are signed integer ticks and durations must be positive. Keep one format per stage. A source can be clocked with generate or take its format and timing from an input frame. Synchronous filters consume consecutive groups in argument order and take the first timestamp. Incomplete groups fail on finish. Sliding filters replicate missing endpoints. Speed assumes contiguous constant duration frames. Separate returns two full-height row-repeated pictures so that odd subsampled fields can be woven without changing format. Reverse and loop use fixed-size records in a temporary file and need disk space proportional to clip size.

## Verification

The 53 isolated video tests include all 108 default invocations both streamed and batched on 17×13, 8 and 10 bits, YUV 4:2:0, 4:2:2, 4:4:4 and RGB. Compared every output sample and timestamp. Independently checked fixed levels, cadence pairs, speed phases and tail delivery. Checked every generator with no input picture. The JSON and raw example checks exercised every entry. An additional argument sweep reported 842 successes and 88 explicit errors for incompatible values, geometry or depth, with no panic across 930 calls.

Rejected 4,096 malformed inputs (truncation, high sample bits, overflowing widths and damaged in-memory planes). Temporary faults and the detecting tests follow.

| Change | Failing test |
|---|---|
| Ignore sample peak | corrupt_inputs_and_callback_error |
| Increment the playback phase by one too many | known_pixels_and_rates |
| Replay reverse in forward order | cadence_and_flush |
| Shorten every cadence interval by a tick | cadence_and_flush |
| Drop the first item of a batch | all_formats_and_chunking |

With 64 and 2,048 repeated 128×128 frames, reverse, loop and double_rate each produced the expected complete byte sequence. No temporary files remained. The observed process high-water mark was 10,752 KiB for both lengths, including the launcher memory floor.

On Linux, cargo test passed 752 tests and cargo test --examples passed 2. cargo clippy and cargo clippy --examples finished without warnings. python3 .claude/skills/verify/check.py filters-video passed 1 of 1 with the pinned ffmpeg 9.1 tools. The extra cargo clippy --lib --bins --examples --tests run failed on 29 disallowed floating-point method calls in existing unrelated tests. No shared test or program files were changed to suppress them. Used incremental off, debug info off for dev and test, and release LTO off with 16 codegen units. Overflow checks remained enabled.

Linux only. No macOS or Windows execution, subjective quality study or proof over every parameter combination. The inherited algorithms retain their documented limits, including a 4 Mi-sample BM3D plane limit, aligned inverse pulldown and the transfer and primaries assumptions of the colour operations. The benchmark is a sample, not a throughput guarantee.

## 1920×1080 measurements

Linux x86-64, one fresh process per operation, default arguments and 8-bit 4:2:0 deterministic ramps. Identical inputs make an exact inverse cadence. Each row times a minimum complete group, including drain, divided by output count. Excludes input preparation. Peak process RSS in KiB includes inputs, runtime and launcher floor. Measured via wait4 and the benchmark example using a standalone rustc -Copt-level=3 -Coverflow-checks=yes build of the same modules. Zero-input rows have one clock tick.

| Name | Pictures supplied | Outputs | ms/output | Peak KiB |
|---|---:|---:|---:|---:|
| balance | 1 | 1 | 154.3333 | 19824 |
| bars | 0 | 1 | 45.7606 | 13560 |
| bars100 | 0 | 1 | 70.2088 | 13560 |
| bars75 | 0 | 1 | 34.7446 | 13688 |
| bilateral | 1 | 1 | 699.6414 | 19800 |
| blend | 2 | 1 | 35.1024 | 25720 |
| bm3d | 1 | 1 | 1013.8592 | 62352 |
| border | 1 | 1 | 59.3238 | 19576 |
| box_blur | 1 | 1 | 127.5892 | 35916 |
| brightness | 1 | 1 | 112.2446 | 19832 |
| checker | 0 | 1 | 37.5408 | 13752 |
| chroma_key | 2 | 1 | 221.7161 | 35832 |
| chromaticity | 1 | 1 | 500.1019 | 13992 |
| colors | 0 | 1 | 37.6846 | 13680 |
| contrast | 1 | 1 | 127.5389 | 19808 |
| convert_color | 1 | 1 | 4.2459 | 19788 |
| convolve | 1 | 1 | 65.0625 | 19660 |
| curve | 1 | 1 | 153.4638 | 19820 |
| dct | 1 | 1 | 43.8016 | 19808 |
| deband | 1 | 1 | 109.7518 | 19836 |
| deblock | 1 | 1 | 290.9218 | 19788 |
| deflicker | 2 | 1 | 23.5514 | 25868 |
| deinterlace | 3 | 3 | 65.5185 | 38000 |
| denoise | 1 | 1 | 1078.1759 | 19816 |
| despill | 1 | 1 | 153.7791 | 23772 |
| detect | 2 | 2 | 6.9454 | 25780 |
| dilate | 1 | 1 | 53.0874 | 19752 |
| displace | 3 | 1 | 95.3758 | 37804 |
| double_rate | 3 | 6 | 20.3115 | 38016 |
| duplicate | 2 | 2 | 7.9817 | 25748 |
| erode | 1 | 1 | 53.9458 | 19808 |
| exposure | 1 | 1 | 14.0436 | 19816 |
| fade | 1 | 1 | 66.6992 | 19692 |
| field_match | 3 | 1 | 31.1348 | 31820 |
| gamma | 1 | 1 | 500.9938 | 19576 |
| gaussian_blur | 1 | 1 | 87.4016 | 35924 |
| gradient | 0 | 1 | 30.7185 | 13560 |
| grid | 1 | 1 | 66.1676 | 19748 |
| guided | 2 | 1 | 136.3004 | 25804 |
| haar | 1 | 1 | 34.4510 | 19820 |
| histogram | 1 | 1 | 10.9185 | 14124 |
| hstack | 2 | 1 | 119.4549 | 31820 |
| hsv_key | 1 | 1 | 63.5711 | 19832 |
| hue | 1 | 1 | 176.4940 | 19704 |
| interpolate | 2 | 1 | 237.2525 | 25908 |
| inverse_pulldown | 5 | 4 | 23.9293 | 62148 |
| join | 3 | 1 | 14.8317 | 31908 |
| keep_hsv | 1 | 1 | 73.0684 | 19824 |
| keep_luma | 1 | 1 | 18.5406 | 19660 |
| key_mask | 1 | 1 | 103.3979 | 25816 |
| lens | 1 | 1 | 54.9547 | 19896 |
| levels | 1 | 1 | 145.7483 | 19576 |
| loop | 1 | 2 | 17.3185 | 16728 |
| luma_key | 1 | 1 | 15.9984 | 19696 |
| lut | 1 | 1 | 167.6615 | 19704 |
| mandelbrot | 0 | 1 | 118.2105 | 13688 |
| map | 1 | 1 | 27.6255 | 19824 |
| masked_blend | 3 | 1 | 43.5067 | 33908 |
| median | 1 | 1 | 57.1865 | 19808 |
| miniature | 1 | 1 | 45.6849 | 19704 |
| mix_frames | 2 | 1 | 18.3864 | 25804 |
| mixer | 1 | 1 | 133.9177 | 19896 |
| monochrome | 1 | 1 | 4.7767 | 19852 |
| mosaic | 1 | 1 | 8.8456 | 19752 |
| noise | 1 | 1 | 17.6855 | 19832 |
| non_local_means | 1 | 1 | 2338.4446 | 19832 |
| overlay | 2 | 1 | 19.3676 | 25836 |
| overlay_mask | 3 | 1 | 83.2822 | 31976 |
| palette | 1 | 1 | 270.4656 | 19768 |
| palette_use | 1 | 1 | 90.4186 | 19680 |
| panorama | 1 | 1 | 522.7199 | 19704 |
| perspective | 1 | 1 | 135.7314 | 19800 |
| pixel_art | 1 | 1 | 149.3994 | 58064 |
| pseudocolor | 1 | 1 | 100.5684 | 19828 |
| pulldown | 4 | 5 | 18.5511 | 62268 |
| ramp | 0 | 1 | 31.1390 | 13604 |
| remove_logo | 1 | 1 | 4.6242 | 19896 |
| reverse | 1 | 1 | 23.0854 | 16632 |
| rotate | 1 | 1 | 118.2897 | 19788 |
| sample_lut | 1 | 1 | 7.8008 | 19820 |
| saturation | 1 | 1 | 161.8623 | 19704 |
| scroll | 1 | 1 | 48.9593 | 19832 |
| separate | 1 | 2 | 10.1936 | 28900 |
| sharpen | 1 | 1 | 72.8281 | 35924 |
| shear | 1 | 1 | 87.9504 | 19704 |
| sobel | 1 | 1 | 46.7428 | 19808 |
| solid | 0 | 1 | 25.3769 | 13604 |
| source_noise | 0 | 1 | 31.7521 | 13660 |
| speed | 2 | 4 | 9.6008 | 25912 |
| split | 1 | 1 | 5.3287 | 19748 |
| stabilize | 2 | 1 | 56.0008 | 25840 |
| stereo | 2 | 1 | 51.4238 | 46020 |
| stretch | 1 | 1 | 16.7855 | 19700 |
| temperature | 1 | 1 | 491.4875 | 19680 |
| temporal_denoise | 3 | 1 | 3370.7531 | 31948 |
| temporal_mean | 3 | 1 | 21.7270 | 31800 |
| temporal_median | 3 | 1 | 24.7093 | 31928 |
| tile | 4 | 1 | 258.2226 | 56156 |
| to_sdr | 1 | 1 | 2094.5319 | 19576 |
| transition | 2 | 1 | 19.5466 | 25836 |
| vectorscope | 1 | 1 | 26.9779 | 14120 |
| vibrance | 1 | 1 | 4.8430 | 19808 |
| vignette | 1 | 1 | 72.5034 | 19808 |
| vstack | 2 | 1 | 116.2601 | 31664 |
| waveform | 1 | 1 | 31.2555 | 14264 |
| weave | 2 | 1 | 91.9213 | 32216 |
| zone_plate | 0 | 1 | 104.9017 | 13644 |
| zoom | 1 | 1 | 49.1591 | 19800 |

## Sources for the integrated operations

- https://en.wikipedia.org/wiki/Alpha_compositing
- https://en.wikipedia.org/wiki/Bilateral_filter
- https://en.wikipedia.org/wiki/Bilinear_interpolation
- https://en.wikipedia.org/wiki/Block-matching_algorithm
- https://en.wikipedia.org/wiki/CIE_1931_color_space
- https://en.wikipedia.org/wiki/Color_bars
- https://en.wikipedia.org/wiki/Color_quantization
- https://en.wikipedia.org/wiki/Deinterlacing
- https://en.wikipedia.org/wiki/Discrete_Fourier_transform
- https://en.wikipedia.org/wiki/Discrete_cosine_transform
- https://en.wikipedia.org/wiki/Distortion_(optics)
- https://en.wikipedia.org/wiki/Equirectangular_projection
- https://en.wikipedia.org/wiki/Gaussian_blur
- https://en.wikipedia.org/wiki/Gnomonic_projection
- https://en.wikipedia.org/wiki/HSL_and_HSV
- https://en.wikipedia.org/wiki/Haar_wavelet
- https://en.wikipedia.org/wiki/Homography_(computer_vision)
- https://en.wikipedia.org/wiki/Linear_congruential_generator
- https://en.wikipedia.org/wiki/Mandelbrot_set
- https://en.wikipedia.org/wiki/Median_filter
- https://en.wikipedia.org/wiki/Motion_compensation
- https://en.wikipedia.org/wiki/Nearest-neighbor_interpolation
- https://en.wikipedia.org/wiki/Planck%27s_law
- https://en.wikipedia.org/wiki/Rotation_matrix
- https://en.wikipedia.org/wiki/SRGB
- https://en.wikipedia.org/wiki/Shear_mapping
- https://en.wikipedia.org/wiki/Sobel_operator
- https://en.wikipedia.org/wiki/Telecine
- https://en.wikipedia.org/wiki/Three-two_pull_down
- https://en.wikipedia.org/wiki/Unsharp_masking
- https://en.wikipedia.org/wiki/YCbCr
- https://en.wikipedia.org/wiki/Zone_plate
- https://kono.phpage.fr/images/a/a1/Adobe-cube-lut-specification-1.0.pdf
- https://people.csail.mit.edu/kaiming/publications/eccv10guidedfilter.pdf
- https://www.cs.tut.fi/~foi/GCF-BM3D/BM3D_TIP_2007.pdf
- https://www.ipol.im/pub/art/2011/bcm_nlm/article.pdf
- https://www.itu.int/dms_pub/itu-r/opb/rep/R-REP-BT.2446-1-2021-PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.2020-2-201510-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.2100-3-202502-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.601-7-201103-I!!PDF-E.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.709-6-201506-I!!PDF-E.pdf
- https://www.itu.int/rec/T-REC-P.910-202310-S/en
- https://www.w3.org/TR/compositing-1/
- https://www.w3.org/TR/filter-effects-1/
