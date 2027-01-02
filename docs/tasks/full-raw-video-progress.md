# Raw video

Started with main e7df6cc and codex/check-raw-video 40730d4. Keep the
checked compact interfaces intact. Extend all seven formats with row
pitch and orientation, expose stream and frame-level Y4M interlacing,
and implement Hap packet compression, texture and pixel workflows.

FFmpeg 9.1 probes with setfield and a 32 by 20, 30000/1001 test signal
gave It, Ib and Ip with interlaced and top-first flags (1,1), (1,0)
and (0,0). Ten-bit Y4M used C420p10 and XYSCSS=420P10. The eight-bit
4:2:0 default output had C420jpeg and XYSCSS=420JPEG.

## Row and field layout

Rows and Layout select offsets, strides and orientation, with independent
UV addressing in semiplanar formats. Checked all seven formats with odd
pitch, both orientations, partial v210 words and guard bytes. Y4mReader
iterates frames without allocating from a frame count. Y4mHeader retains
chroma siting, depth, aspect, rate, dominance and X extensions. All seven
mixed presentation symbols round-tripped with field row checks. Malformed
mixed flags and missing mixed-frame tags failed as expected.

## Hap packets

Implemented raw Snappy literal lengths and all three copy widths, an
independent history per chunk and a four-byte match finder. The new
HapFrame handles short and extended headers, raw, Snappy, chunk tables,
explicit offsets, reordered chunks and multi-image Q plus alpha. All
eight texture variants round-tripped in four packet layouts. Checked
the compressor table against FFmpeg 9.1 four-chunk Hap1, Hap5 and HapY
samples. Replacing blocks with known RGB565 and alpha endpoints established
the integer channel expansion and selector rounding for pixel tests.

## Pixel reconstruction and encoding

Added RGBA conversion for Hap, Alpha, Q, Q Alpha, Alpha Only and R.
Signed and unsigned Hap HDR expose RGB half-float bit patterns. Fitting
uses integer arithmetic. GL_ARB_texture_compression_bptc supplies the
partition, anchor and endpoint bit tables. Tested 4096 blocks for each
of BC7, BC6H unsigned and BC6H signed, spanning every mode. All output
bytes matched glGetTexImage with GL_RGBA/UNSIGNED_BYTE or GL_RGB/HALF_FLOAT.
The latter resolves a discrepancy with comparing an 8-bit DDS output.
The same checksums are reproducible in the Rust tests. Ran 32,768 damaged
inputs. Four FFmpeg frames each of Hap1, Hap5 and HapY decoded to the
same 196608 RGBA bytes per movie.

## Files and commands

Build with `cargo build --release --example full_raw_video`. Run the
executable in target/release/examples with one of the following sets
of arguments. Use a new output path in each case.

```text
make source.rgba video.mov 128 96 HapY 4+ 30000:1001
movie video.mov decoded.rgba
encode frame.rgba sample.hap 128 96 HapM snappy
decode sample.hap frame-out.rgba 128 96
repack sample.hap chunks.hap 128 96 8
y4m source.y4m preserved.y4m
rows frame.bin tight.bin 130 26 nv12 143 bottom 159
```

Compression arguments are raw, snappy or the number of chunks. Append a
plus sign for explicit offsets. The movie example uses one constant-rate
track. The packet API applies independently of container and timing.
For HapH and HapH-signed use interleaved little-endian RGB binary16
samples. HapA returns white RGB with the decoded values in alpha. FFmpeg
9.1 exposes these values as gray, confirmed with changing alpha.

Seven FFmpeg layouts with nonzero guard bytes passed in both directions.
63 files covering both field orders and progressive, plus four mixed
streams, passed. All 12 reference Hap movies and 25 OMVA movies supported
by FFmpeg agreed on the decoded components. Hap7 and HapH used native
round trips and independent OpenGL texture readback. All eleven isolated
mistakes were detected. Full workspace validation is running.

## Final verification

All 1006 cargo tests passed. Both cargo clippy and cargo clippy --example
full_raw_video were clean. The pinned check.py full-raw-video raw-video
run passed 2/2 components. Debug and optimized builds on x86-64 Linux
agreed on 157 files. The independent binary Snappy comparison passed
72 checks up to 4096 by 4096. Six extra 1080p and 4K HapY, HapM and Hap5
movies decoded to identical RGBA in FFmpeg 9.1 and OMVA. No physical GPU,
macOS or Windows run. Draft https://github.com/kajisho5/OMVA/pull/264
remains unmerged.
