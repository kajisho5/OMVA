# VP9 decoder progress

Branch `codex/vp9-decoder` from main at 1ef8eef. The specification, input streams and scratch drivers stay outside the repository.

## Stage 1 — chunks, headers and display schedule

- Read the [WebM VP9 Bitstream & Decoding Process Specification v0.7](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6.1–6.2, 6.4, 7, 8.2 and 8.9–10, Annexes A and B. Implemented chunk boundaries, headers, tile partitions, reference refresh and redisplay, probability context initialization and inherited filter and segment parameters. No pixel output yet. The public decoder reports unsupported reconstruction.
- Listed [WebM project data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp9&max-keys=1000) through the last page. Downloaded all 746 streams and 727 MD5 lists and checked all 1,473 ETags. Used ffmpeg 9.1 with -copyinkf and stream copy to rewrap WebM packets into IVF, including vp90-2-13-largescaling.ivf which starts with an EBML header. A scratch Rust driver passed each packet to the header path. 743 schedules match the listed dimensions and counts, or IVF dimensions and packet counts where no labels were available. The 19 long streams without lists account for 390,518 shown frames. Prepared per-frame ffmpeg reference comparisons separately.
- vp90-2-15-fuzz-flicker.webm fails at chunk 4. Its 17 bytes end in 0xd5, forbidden by §9.2.3, and are too short for the implied 20-byte index. Both ffmpeg decoders report errors. vp90-2-15-segkey_adpq.webm has 852×480 samples at the start despite the 1280×720 labels. The first picture check with ffmpeg's native VP9 decoder gives 613,440 bytes and the listed digest. vp90-2-22-svc_1280x720_3.ivf signals three shown frames per chunk (60 outputs per §§5.26 and 8.9). Its list covers only the 20 top-layer pictures, as returned by libvpx. Native ffmpeg outputs 60.
- Even before testing this decoder's pixels, ffmpeg's native VP9 decoder reproduced only 535 of 727 lists. Several series predate July 2013. Keep every stream in the comparison, including the older files.
- `cargo test --lib vp9::` passed six tests and `cargo clippy` was clean. Five temporary faults in sign, refresh, profile and the two size byte orders were detected.

## Stage 2 — Boolean partitions and probabilities

- Implemented forward updates, context reset and save, branch counts and backward adaptation including the post-key coefficient factor. Extracted 75 numerical tables from §§6, 8, 9 and 10 with a Python script, including 2,051 entries in the initial model. Checked shapes, scans, filter sums, unused probability slots and positional sums. The modules are test-only until the tile decoder uses them.
- A scratch driver consumed compressed headers through Boolean exit on all 746 inputs, with the same three schedule observations as stage 1. No tile counts yet. All 19 long inputs passed the header checks. No new errors.
- `cargo test --lib vp9::` passed 11 and `cargo clippy` was clean. Five more scratch mutations were detected.

## Next

Stage 3. Decode intra blocks, transforms, coefficients and lossless pictures.
