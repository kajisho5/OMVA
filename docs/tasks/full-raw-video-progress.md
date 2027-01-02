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
