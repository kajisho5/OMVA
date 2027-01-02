# OMVA frame (Frame Extraction) Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA frame Contract Specification |
| Version | 0.12-draft (2027-01-02) |
| Status | **Draft, unpublished**. The first consuming component of the video decoding foundation. It is established on top of the backend contract specification (omva-video-decode-backend-spec) |
| Reference implementation | `src/frame.rs`, with `src/movie.rs` (what the movie shows), `src/picture.rs` (track, configuration record and samples to be decoded) and `src/video.rs` (the backends) of the `omva` library. Rust, no external crates |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF), ISO/IEC 14496-15 (avcC, hvcC), the AV1 and the VP Codec ISO Media File Format Binding (av1C, vpcC), ITU-T H.264 and H.265, H.262, RFC 6386 (VP8), the specifications of AV1 and VP9 (decoding is delegated to the backend contract specification), PNG specification (W3C / ISO/IEC 15948), RFC 1950 (zlib), RFC 1951 (DEFLATE), ITU-T T.81 and T.871 (JPEG) |
## 1. Positioning of this Specification

- frame is a component that writes out **the picture that the movie shows at the specified time** as a PNG, JPEG, WebP or JPEG 2000 file or in one of 18 further formats (§7.4), from a movie with a video track in H.264, HEVC, AV1, VP9, VP8, MPEG-2, FFV1, JPEG, PNG, Hap, H.261, Theora or without compression. A file with a single picture (image-spec.md §3) is a movie with one picture here, and an animation in GIF, PNG or WebP is a movie, too. A contract refers to the promise of three things: what is accepted (input and arguments), what is returned (PNG and report), and how it fails (errors)
- It follows the flow common to all components (overall design §4): **probe at entry (measurement) → execute with measured values → probe at exit (cross-check and verification)**. The input is read with the movie model (movie-model-spec.md), like that of the other components, so that all of them agree on when a picture is shown. Decoding is delegated to the backend contract specification, and this specification does not redefine decoding
- The axes on which this component surpasses the equivalent ffmpeg functionality (frame extraction) are: it is fixed which picture belongs to a time, namely the one that a viewer sees at that time, and the report states from when to when it is shown. ffmpeg 9.1 returns the next picture for a time between the beginnings of two pictures, and no picture at all with exit code 0 for a time after the beginning of the last one (§11). Further axes are built-in exit verification and structured, categorized errors
- Explicitly noted inferior axes: a JPEG of the same quality has more bytes than one of ffmpeg (image-spec.md §6). Decoding can start only at an IDR picture (§13). The pictures between it and the selected one are decoded side by side on all processors (backend contract §8), but with one or two processors a picture far behind an IDR picture takes longer than with ffmpeg. These are not silent deficiencies but known inferiorities, recorded here
- Normative expressions: provisions in this specification written with "**must**" or "**must not**" are mandatory conditions of conformance. "**is output**" and "**is omitted**" define the observable behavior of a conforming implementation
- The ultimate basis of "correctness" is the primary standards and the definitions in this specification, not agreement with ffmpeg's output. Agreement checking is merely a transitional verification means (§11)
## 2. Interface

### 2.1 Invocation Form

```
frame [--format <format>] [--time <seconds>] [--track <n>] [--quality <n>] [--overwrite] <input file> --output <picture path>
```

- All options accept both the `--name value` and `--name=value` forms. Options may be specified multiple times, in which case the **last specification** takes effect (repeated specification of `--overwrite` is merely redundant)
- `--format` must be one of `json` / `xml` / `csv` (case-sensitive). If omitted, `json` is used
- `--time` is the time (in seconds) to extract. If omitted, `0` is used. The grammar and interpretation of the value are given in §4.1
- `--track` selects the video track (1-based, in the order video tracks appear within the file). If omitted, `1` is used. Its meaning is given in §3.3
- `--output` is mandatory. Omitting it results in a usage error. The ending of the name decides the format: `.jpg` and `.jpeg` mean JPEG, `.webp` WebP, `.jp2` JPEG 2000, those of §7.4 their formats, and every other name PNG, except that the usual endings of formats that are not written, such as `.gif` and `.hdr`, are refused (§2.4). Capitals make no difference
- `--quality` is that of a JPEG, a whole number from 1 (small) to 100 (large). If omitted, 90 is used. The other formats lose nothing, and `--quality` is refused for them (§2.4)
- There must be exactly one positional argument (the input file)

### 2.2 Argument Syntax Errors (Usage Errors)

If any of the following applies, the implementation must treat it as a usage error, return an error of the category `usage` (Registry §3.1) with the usage `frame [--format json|xml|csv] [--time <seconds>] [--track <n>] [--quality 1-100] [--overwrite] <input> --output <path>` in `details`, and exit with exit code **2**. Nothing is written to standard output.

Argument interpretation rules (these fix, including the order of interpretation, the acceptance of both forms described in §2.1):

- Options that take a value (`--format` / `--time` / `--track` / `--quality` / `--output`) accept both the `--name value` and `--name=value` forms. When `=` is not used, the immediately following argument is consumed as the value of that option regardless of its content (even if it begins with `-`)
- `--overwrite` is a flag that takes no value. However, the `--overwrite=value` form is also accepted, and the value is ignored
- An empty value given in the `--name=` form is treated as a value having been given. An empty value for `--format` / `--time` / `--track` / `--quality` results in a usage error under items 3–6 below, but an empty value for `--output` does not result in a usage error; it instead fails at the later write stage (§2.4)
- An argument consisting of `-` alone is treated as a positional argument

1. There are no positional arguments, or there are two or more
2. `--output` is not specified, or a value-taking option is given no value (not in `=` form, and located at the end of the argument list so no following argument can be consumed)
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. The value of `--time` does not match the numeric grammar in §4.1
5. The value of `--track` cannot be read as a decimal integer, or is `0`
6. The value of `--quality` is not a whole number from 1 to 100
7. There is an argument beginning with `-` that is none of the known options (`--format` / `--time` / `--track` / `--quality` / `--output` / `--overwrite`, including their `=` forms) and has not been consumed as a value (therefore a file name beginning with `-` cannot be specified, except for `-` alone)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit Code | Standard Output | Standard Error |
|---|---|---|---|
| Success | 0 | The report in §8 | Nothing is written |
| Processing failure | 1 | Nothing is written | The structured error in §10 (a single line of JSON) |
| Argument syntax error | 2 | Nothing is written | An error of the category `usage` as one line of JSON |

### 2.4 Processing Order

To make it possible to determine which error is returned when multiple failures could occur, processing must be performed in the following order. An error at a given stage masks errors at any later stage.

1. Argument interpretation (usage error, §2.2)
2. Validation of argument values (if `--time` is negative, `invalid_argument` / `invalid_range`. §4.1)
3. Opening the input file (failure results in `io_error`. §10)
4. Checking whether the output path is identical to the input file (if identical, `io_error` / `output_is_input`). Identity is determined by matching strings normalized to absolute paths. Then the format of the output (§2.1): the ending of another picture format is unsupported_format / unsupported_output, and `--quality` for a PNG is invalid_argument / invalid_range
5. Checking for the existence of the output file (if it exists and `--overwrite` is absent, `io_error` / `output_exists`)
6. Entry verification: reading the file and selecting the track (§3.1, §3.2)
7. Selection of the picture (§4.3)
8. Extraction of the configuration record (§3.3) and collection of the samples to be decoded (§4.4)
9. Decoding by the backend (§5)
10. Color conversion (§6), turning (§6.4), and writing the picture to a temporary file (§7; the location and naming of the temporary file are given below)
11. Exit verification (§9). Verification is performed on the temporary file, and only if all checks are satisfied is the temporary file renamed to the output path

The temporary file must be created in the same directory as the output path (so that the rename is an atomic operation within the same filesystem). The implementation may decide the name of the temporary file, but it must not collide with an existing file, and must not be left behind regardless of how the process terminates.

If processing fails partway through, the output of that run must not appear at the output path. An existing file whose presence was confirmed at step 5 must not be modified in any way until the rename succeeds, and must remain with its original contents on failure (this holds regardless of whether `--overwrite` is present).

### 2.5 Determinism and Environment Independence

- For the same input file and the same arguments, the implementation must always return a byte-identical picture file and an identical report. The report must not include file paths, timestamps, or random values
- The bytes of the picture file do not depend on the backend selected (by the exact-match provision of backend contract specification §8). Only the `backend_id` field of the report may depend on the execution environment (the set of available backends)
- Of the input file, only the boxes that describe the movie and the samples between the IDR picture and the selected one (§4.4) are read. The memory needed must not grow with the length of the movie, apart from the tables with which the file describes its samples

### 2.6 Telemetry

- This component is subject to OMVA telemetry recording. The tool name is `frame`, and the items recorded and the activation condition (the `OMVA_USAGE_LOG` environment variable) follow the common OMVA telemetry rules (not redefined in this specification). Only the tool name, version, success/failure, failure category, the names of options used, and the elapsed time are recorded; file paths and argument values are not recorded
---

## 3. Entry Verification: Reading the File and Selecting the Track

### 3.1 Reading the File

- The format follows from the content of the input alone, by the procedure of the probe specification §3. Every format that the movie model reads is accepted (movie-model-spec.md §3.6), also pictures and animations (image-spec.md §3). WAV and MPEG audio are unsupported_format / unsupported_format. An error of probe is returned here as it is, with the same `details`. For a format that probe only knows by name, such as AVI, that is unsupported_format / unsupported_format, and `details` names it
- The file is read with the movie model (movie-model-spec.md §3). Samples that are described in movie fragments are therefore read like those in the sample tables. What the model refuses ends with the same category, code and `details` here. That holds for all tracks of the file, not only for the selected one

### 3.2 Track Selection

- A **video track** is a track whose handler type is `vide`. If there is not even one, it is unsupported_format / no_video_track
- `--track <n>` selects the n-th video track, in the order of appearance within the file (1-based). If n exceeds the number of video tracks, it is invalid_argument / track_out_of_range
- If the edit list of the selected track plays a part at another speed than 1.0, it is unsupported_format / unsupported_edit_list. An edit list is never applied in part
- If the movie shows no picture of the selected track, because it has no samples or because the edit list leaves all of them out, it is unsupported_format / no_samples

### 3.3 Extracting the Configuration Record (avcC, hvcC, av1C, vpcC)

- The configuration record is taken from the sample entry that the selected sample (§4.3) uses. If the type of the entry is none of those below, it is unsupported_format / unsupported_codec (`avc3` and the like are also out of scope in this version; see §13)
- The avcC box must be searched for among the sequence of child boxes starting at position **86 bytes** from the start of the video sample entry (the parsing rules for boxes are those of movie-model-spec.md §3.1; the search range is within the entry's declared size). If avcC is not present, it is corrupt_file / missing_required_box
- How to read the contents of avcC (ISO/IEC 14496-15): byte 0 is configurationVersion, the low-order 2 bits of byte 4 are lengthSizeMinusOne, the low-order 5 bits of byte 5 are the number of SPS entries, followed by each SPS as "u16 length + body", then the following 1 byte is the number of PPS entries, followed by each PPS as "u16 length + body"
  - If configurationVersion is not 1, it is corrupt_file / invalid_header
  - If lengthSizeMinusOne is **2**, it is corrupt_file / invalid_header (a length of 3 is a reserved value and is not used). The NAL length size is lengthSizeMinusOne + 1
  - If the declared length exceeds the range of avcC, it is corrupt_file / truncated
  - If there are 0 SPS entries or 0 PPS entries, it is corrupt_file / missing_required_box
- For `hvc1` and `hev1`, the box is hvcC, searched for in the same way. Byte 0 is configurationVersion, the low-order 2 bits of byte 21 are lengthSizeMinusOne, and byte 22 is the number of arrays. Each array is one byte with the type of its NAL units in the low-order 6 bits, "u16 number of units", and each unit as "u16 length + body". The errors are those of avcC, except that the parameter sets may be absent. A NAL unit of another type than its array states is corrupt_file / invalid_header
- For `av01`, the box is av1C: byte 0 is 0x81 (a marker and the version 1), and behind byte 3 stand OBUs, usually the sequence header. Bytes 1 to 3 repeat what it says and are not used. Another byte 0 is corrupt_file / invalid_header. There may be no OBUs, because the samples have the sequence header as well ([AV1 Codec ISO Media File Format Binding](https://github.com/AOMediaCodec/av1-isobmff), AV1 Codec Configuration Box)
- For `vp09` and `vp08`, the box is vpcC, a full box of version 1 (another one is corrupt_file / invalid_header). Only its numbers for the primaries, the transfer and the matrix are used, where the stream does not state them. 2 says that they are not known. Size, bits and the kind of colours come from the key picture ([VP Codec ISO Media File Format Binding](https://github.com/webmproject/vp9-dash))
- MPEG-2 is `m2v1`, which has no box of its own, or `mp4v` whose `esds` states an objectTypeIndication from 0x60 to 0x65. The DecoderSpecificInfo of the `esds` is the sequence header, and may be absent
- JPEG is `jpeg`, or `mp4v` with the objectTypeIndication 0x6C, and PNG is `png `, or `mp4v` with 0x6D. There is no configuration record. Every sample is a whole picture (image-spec.md §4). FFV1 is `FFV1` with `glbl` (image-spec.md §4). Any other `mp4v` is unsupported_format / unsupported_codec
- The box has no number for VP9 with 4:4:0 colours. A track of this kind in Matroska is unsupported_format / unsupported_codec
- A sample entry of any of these codecs that also has a box `dvcC`, `dvvC` or `dvwC` is a Dolby Vision stream. If that box states no other system for which the pictures can be taken (the upper four bits of byte 4 are 0, as in profile 5), it is unsupported_format / unsupported_format, because the pictures have colours of their own, which the stream itself does not describe. Dolby's specification of these boxes ("Dolby Vision Streams Within the ISO Base Media File Format") could not be opened for this version. The layout and the meaning of the value 0 are from general knowledge and are not confirmed
- The extracted { sps, pps, nal_length_size } is passed to the backend as the config in backend contract specification §7.1
- Parameter sets in the samples that are passed to the backend (§4.4) apply as well, from their place in decoding order on (backend contract specification §7.5). Files that ffmpeg joins from several recordings have one configuration record, and the parameter sets of each recording in its IDR pictures

## 4. Selecting the Picture

### 4.1 Interpretation of the Requested Time

- Grammar of the `--time` value: a string consisting of an integer part (1 to 12 decimal digits) followed by an optional fractional part (`.` + 1 to 18 decimal digits). Exponential notation is not permitted. A value with a leading `-` (a negative number) is read as matching the grammar, and is then treated as invalid_argument / invalid_range per §10. A value that does not match the grammar is a usage error (§2.2, item 4)
- The value must be interpreted as an **exact rational number**: letting A be the integer part and B be the digit string of the fractional part (k digits), the requested time is t = (A × 10^k + B) / 10^k seconds. Comparisons must not be performed via conversion to a floating-point number

### 4.2 What the Movie Shows

- Which samples the movie shows, and from when to when, follows from the movie model (movie-model-spec.md §4): from the decode times and composition offsets of the samples, from the edit list, and from the start time of a recording that does not begin at 0. All times are those of the movie, as probe, cut and analyze state them, and exact fractions
- A picture is shown until the next one in presentation order appears, and at the latest until its piece ends. A sample can be shown several times or not at all: an edit list can repeat parts of the media, leave them out, or pause
- A last picture without a duration, which appears when the media ends, belongs to what the movie shows (movie-model-spec.md §4.1). It disappears, by the times of the file, when it appears

### 4.3 Selection Rule

The picture for a requested time t must be uniquely determined by the following rules:

1. **Normal selection**: among all pictures that appear at t + 0.5 microseconds or earlier, the one that appears last. This is the picture on the screen at the time t
2. **Before the first picture**: if no picture has appeared by then, the first one that appears
3. **Where nothing is shown**, in a pause or after the end of the track, rule 1 yields the picture that was shown last

- Neither rule 2 nor rule 3 is an error. Both can be seen in the report: in the case of rule 2, actual_time is later than requested_time; in the case of rule 3, end_time is not later than requested_time (§8)
- The 0.5 microseconds are what the reports of the components round: they state times with six decimal places. A time that is copied from a report, for example that of a key frame, must mean the picture it came from, even if its exact time has more digits. cut has the same rule (cut-extract-join-spec.md §4.1)
- Example (confirming the definition): a track shows a picture every 0.1 seconds from 0 to 2.0, pauses, and goes on from 3.0 to 4.0. t = 0.1 → the picture that appears at 0.1; t = 0.19 → the same one; t = 0.2 → the one at 0.2; t = 2.5 → the one at 1.9 (rule 3); t = 3 → the one at 3.0; t = 100 → the one at 3.9 (rule 3). If the first picture appears at 0.5, t = 0 → that one (rule 2). At 30000/1001 pictures per second the third picture appears at 0.066733333…, and a report states 0.066733: t = 0.066733 → the third picture

### 4.4 Samples to Be Decoded

A picture can refer to pictures in front of it. The samples to be decoded are therefore a part of the track, in decoding order:

1. The **last** one is the sample that holds the selected picture
2. The **first** one is the nearest sample, at or in front of the last one, that contains an IDR picture (a NAL unit of nal_unit_type 5) and from which on all samples up to the last one use the same sample entry. This must be determined from the content of the samples, not from the sync flags of the file: these also mark pictures at which a decoder cannot start without the pictures in front of them (open GOP), and a wrong flag must not lead to a wrong picture
3. If there is no such sample, the first one is the one from which on all samples up to the last one use the same sample entry. The backend then refuses the request (§5)
4. Samples between the first and the last one are left out if all their NAL units have nal_ref_idc = 0 and none of them is a parameter set. Nothing refers to such pictures (backend contract specification §7.7)
5. If the content of a sample cannot be divided into NAL units to its end, only the NAL units in front of the damage are considered for rule 2, and the sample is not left out by rule 4. The backend then reports the damage

## 5. Delegation of Decoding

- This component assembles a backend contract specification request with the samples of §4.4 as its AUs, in decoding order, together with the config from §3.3, and passes it to the backend. last_only must be true, because only the last one of these pictures is wanted. pts and dts of an AU are the composition time and the decode time of its sample, in units of the timescale of the track
- Backend selection follows the rules of backend contract specification §5. This component does not intervene in the selection. The backend_id from the response is recorded in the report (§8)
- Requirement derivation and backend selection are executed by this component itself, by performing the procedures of backend contract specification §5.1 / §5.2 (executing the contract's procedure is not an "intervention" in selection within the meaning of the preceding bullet). If derivation fails, this component returns corrupt_file / invalid_bitstream, issued by this component under the backend contract (this error is not propagated from a backend, since backend selection has not yet occurred)
- If there is no IDR picture at or in front of the selected one (§4.4-3), the v1 backend returns unsupported_format / non_idr_start_not_supported (backend contract specification §7.7; a backend that is random_access_only returns inter_frame_not_supported instead, for every request with a picture that is not an IDR picture). This component returns this error as-is. It must not return another picture in place of the selected one
- An error (category / code) returned by the backend is returned as-is as this component's error
- The response must contain exactly one frame, and its source_index must be that of the last AU. Otherwise the backend violates its contract, and this component must fail as verification_failed / mismatch
- The frame's pixels (three planes, 8bit) and color are received in the form specified by backend contract specification §6.2

## 6. Color Conversion (YUV → RGB)

Based on the color information (matrix_coefficients, full_range) received from the backend, the decoded pixels must be converted to RGB (8 bits each) according to the following rules.

### 6.1 Determining the Matrix and Range

- The matrix, the range and the transfer characteristics are those of the `colr` box with the type `nclx` or `nclc`, if the movie has one, as in ffmpeg and in Apple's players. What it does not state comes from the stream
- If matrix_coefficients is **1**, BT.709 is used; if **5** or **6**, BT.601 is used. If the field is absent (VUI not present) or the value is **2** (unspecified), **BT.601** is used. For any other value (4, 7, 8, etc.), this is treated as unsupported_format / unsupported_color_matrix
- If matrix_coefficients is **0**, the planes are G, B and R (Rec. ITU-T H.273), and §6.3 has a formula for them. That only makes sense for 4:4:4. With any other chroma format it is unsupported_format / unsupported_color_matrix as well
- If the transfer characteristics are 16 or 18 (PQ and HLG of Rec. ITU-R BT.2100), it is unsupported_format / unsupported_format. The written file has no place for this, and the picture would be shown with wrong colours
- If full_range is true, the full-range formulas are used; if false (including when VUI is absent), the limited-range formulas are used

### 6.2 Chroma Correspondence

- The chroma corresponding to pixel (x, y) (0-indexed) is U[(y >> 1)][(x >> 1)] and V[(y >> 1)][(x >> 1)] (no interpolation is performed. Chroma sample location information (chroma_sample_loc_type) is not used in this version; see §13)
- That is 4:2:0. In 4:2:2 the sample is U[y][(x >> 1)], in 4:4:0 U[(y >> 1)][x], and in 4:4:4 U[y][x], and the same for V
- If a picture in 4:2:0 or 4:4:0 is interlaced (is_interlaced), the rows of chroma belong to the two fields in turn, like those of luma. The row is then 2 × (y >> 2) + (y & 1) instead of y >> 1, and the last one of the same field where the picture has no such row

### 6.3 Conversion Formulas

Notation: Y is the luma of the pixel in question; U / V are the chroma from §6.2; Uc = U − 128; Vc = V − 128; Y16 = Y − 16. clip(v) = 0 (when v < 0), 255 (when v > 255), otherwise v. `>>` is an arithmetic right shift (rounding toward negative infinity for negative numbers). All computations must be performed using signed integers.

- **BT.601, Limited Range**: R = clip((298×Y16 + 409×Vc + 128) >> 8), G = clip((298×Y16 − 100×Uc − 208×Vc + 128) >> 8), B = clip((298×Y16 + 516×Uc + 128) >> 8)
- **BT.709, Limited Range**: R = clip((298×Y16 + 459×Vc + 128) >> 8), G = clip((298×Y16 − 55×Uc − 136×Vc + 128) >> 8), B = clip((298×Y16 + 541×Uc + 128) >> 8)
- **BT.601, Full Range**: R = clip((256×Y + 359×Vc + 128) >> 8), G = clip((256×Y − 88×Uc − 183×Vc + 128) >> 8), B = clip((256×Y + 454×Uc + 128) >> 8)
- **BT.709, Full Range**: R = clip((256×Y + 403×Vc + 128) >> 8), G = clip((256×Y − 48×Uc − 120×Vc + 128) >> 8), B = clip((256×Y + 475×Uc + 128) >> 8)
- **Planes G, B and R, Limited Range**: each of them as clip((298×(v − 16) + 128) >> 8). **Full Range**: the values as they are

- The stride of each plane is as defined in the backend contract specification §6.2, and the conversion must read data respecting the stride (no assumption of row packing may be made)
- Relationship to difference verification (§11): the target of cross-checking against ffmpeg is **exact agreement of the decoded pixels (YUV planes)**; the RGB values of the PNG are governed by the conversion formulas in this section, which are authoritative. Pixel-level agreement with ffmpeg's PNG output is not made a conformance condition (because ffmpeg's chroma upsampling method is not fixed as a specification)
### 6.4 Turning

- The picture is written as it is shown: turned and mirrored as the matrix of the track says (movie-model-spec.md §3.2, probe-spec.md §5.7), or the Exif orientation of a JPEG (image-spec.md §3). Telephones store pictures as the sensor has them, and state how they are to be turned
- First it is mirrored, left and right changing places, if `mirrored` is true. Then it is turned clockwise by `rotation`. Both are in the report (§8) as what **was** done, and nothing is left to do for the reader of the file
- An angle that is not a multiple of 90 degrees is unsupported_format / unsupported_format. A matrix that leaves nothing of the picture says nothing about its direction, and counts as none (as in convert)
- Pixels that are not square are not stretched. `display_width` and `display_height` state the size in square pixels

## 7. Output Formats

### 7.1 PNG

The PNG to be written out must be fixed to the following form (for byte-level determinism):

- Signature: 8 bytes `137 80 78 71 13 10 26 10`
- The chunks must be **IHDR, IDAT and IEND, one of each, in that order**, with no ancillary chunks attached. Each chunk consists of "length (u32 big-endian) + type (4 bytes) + data + CRC (u32)". The CRC is the CRC-32 of the PNG specification (computed over type + data)
- **IHDR** (13 bytes): width (u32), height (u32), bit depth = 8, color type = 2 (RGB), or 6 (RGB and alpha) if at least one pixel of the source is not opaque, compression = 0, filter = 0, interlace = 0. width / height are those of the turned picture (§6.4)
- **Image data**: scanlines are ordered top to bottom. Each of them has the filter type, from 0 to 4, for which the sum of the absolute values of its bytes, taken as signed numbers, is smallest. Of equal ones the lowest type counts
- **IDAT**: one zlib stream (RFC 1950) with blocks of up to 65,535 bytes of data. Each block is stored, or coded with the fixed or with its own Huffman codes (RFC 1951), whichever is smallest. image-spec.md §5 has the details
- **IEND**: the data is empty

### 7.2 JPEG

- A baseline picture of ITU-T T.81 with the marker of ITU-T T.871, and thus in BT.601 with all values from 0 to 255 and the samples of colour in the middle of those of luma. image-spec.md §5 states the tables
- Y, Cb and Cr are formed from the RGB of §6 by the formulas of T.871 §7, in 65536ths and rounded half up. A sample of colour is that of the mean of its pixels
- There are as many samples of colour as in the source: 4:2:0 stays 4:2:0, and a picture in RGB becomes 4:4:4. If the picture is turned by 90 or 270 degrees, 4:2:2 and 4:4:0 change places
- A picture with a pixel that is not opaque is unsupported_format / unsupported_output, because JPEG has no transparency

### 7.3 WebP and JPEG 2000

- WebP is written in its lossless kind (RFC 9649 §3), with the pixels of §7.1: RGB, or RGB and alpha if at least one pixel of the source is not opaque
- JPEG 2000 is a JP2 file with R, G and B in 8 bits and the reversible transforms of ITU-T T.800, so that it loses nothing. A picture with a pixel that is not opaque is unsupported_format / unsupported_output, because the alpha is not written yet

### 7.4 Further Formats

- The ending decides: `.bmp`, `.dib`, `.tif`, `.tiff`, `.tga`, `.pbm`, `.pgm`, `.ppm`, `.pnm`, `.pam`, `.qoi`, `.dpx`, `.exr`, `.dds`, `.pcx`, `.sgi`, `.psd`, `.jls`, `.ico`, `.xbm` and `.xpm`. image-spec.md §3.2 says what each one holds. `.pnm` is a PPM
- All but PBM, PGM, PPM, PCX, JPEG-LS, XBM and XPM can hold alpha, and XPM can hold pixels that are fully transparent. Any other picture that the format cannot hold without loss is unsupported_format / unsupported_output: one with colours as PGM, one with more than black and white as PBM or XBM, and one with more than 256 pixels on a side as ICO

## 8. Report

On success, a report with the following fields is returned to standard output. The output order of the fields is fixed to the order of this table. Fields whose values cannot be obtained are omitted (null is not returned). Only end_time can be omitted.

| Field | Type | Occurrence Condition | How the Value Is Determined |
|---|---|---|---|
| track_index | Integer (0 or greater) | Always | The index of the selected video track among all tracks of the file, as in the streams of probe (probe specification §5.3) |
| codec_name | String | Always | `h264`, `hevc`, `av1`, `vp9`, `vp8`, `mpeg2video`, `mjpeg` or `png` |
| backend_id | String | Always | The backend_id returned in the response of backend contract specification §6.2 |
| requested_time | Number (0 or greater) | Always | The requested time actually used (0 if omitted). Notation is given in §8.1 |
| actual_time | Number (0 or greater) | Always | The time at which the selected picture appears (§4.2). Notation is given in §8.1 |
| sample_index | Integer (0 or greater) | Always | The index (0-based, in decoding order) within the track of the sample that holds the selected picture |
| width | Integer (1 or greater) | Always | The width of the written picture, which is that after turning (§6.4) |
| height | Integer (1 or greater) | Always | The height of the written picture |
| output_size | Integer (0 or greater) | Always | The byte size of the written-out file |
| end_time | Number (0 or greater) | Omitted for a file with a single picture | The time at which the selected picture disappears (§4.2). Notation is given in §8.1 |
| is_interlaced | Boolean | Always | Whether the odd lines of the picture can be from another moment than the even ones. The written picture has both |
| output_format | String | Always | `png` or `jpeg` |
| rotation | Number (0 or greater, below 360) | Always | The angle by which the picture was turned clockwise (§6.4) |
| mirrored | Boolean | Always | Whether left and right changed places before that |
| display_width, display_height | Integer (1 or greater) | Always | The size in square pixels at which the picture is shown (probe-spec.md §5.7). The same as width and height if the pixels are square |
| is_transparent | Boolean | Always | Whether there is a pixel that is not opaque, so that the written picture has alpha |
| left_out | List of strings | If there is anything | What the file states or contains and the written picture does not show, such as `ICC profile` (image-spec.md §3, matroska-spec.md, mpegts-spec.md). In CSV and XML the names are joined with `; ` |

- The three times say whether the written picture is what the movie shows at the requested time. It is if actual_time ≤ requested_time < end_time. Otherwise the movie shows nothing of this track at that time, and rule 2 or 3 of §4.3 has chosen the picture. For a last picture without a duration, end_time equals actual_time. Always outputting all three for a movie is the contract for "not silently shifting". A file with a single picture shows it at every time that is requested

### 8.1 Representation per Format and Numeric Notation

- The head of the error taxonomy registry §2.5 comes first in every notation, and `verified` and `checks` come last. The checks are `picture_composition_time` (the composition time of the picture that §4 chose and of the one that the backend returned, in the units of the track), `output_size` (the bytes that were written and those that were read back) and `output_rows` (the height and the number of rows that were unpacked and compared). If one of them does not hold, §9 refuses the output
- **JSON**: The structure is `{"omva": {...}, "frame": {...}, "verified": true, "checks": [...]}`. Indentation is 2 spaces, and a trailing newline (LF) is appended. The string escaping rules are the same as JSON in probe contract specification §8.3
- **XML**: `<?xml version="1.0" encoding="UTF-8"?>` is output on the first line; the root element is `omva`, under which a single `<frame .../>` element and a `<checks>` element are placed. All fields are represented as attributes, and the attribute order follows the order of the table. The escaping rules are the same as XML in probe contract specification §8.3
- **CSV**: No header row is attached. Between the row of the head and those of the checks there is a single row, with column order `frame, track_index, codec_name, backend_id, requested_time, actual_time, sample_index, width, height, output_size, end_time, is_interlaced, output_format, rotation, mirrored, display_width, display_height, is_transparent, left_out` (19 columns including the leading `frame`). Without an end_time its column is empty. The quoting rules are the same as CSV in probe contract specification §8.3
- **Notation of Times**: requested_time / actual_time / end_time are always output fixed to 6 decimal places (e.g., `2.000000`, `0.500000`). Digits of the internal value (rational number) beyond the 6th decimal place are rounded at display time, half away from zero
## 9. Exit Verification

After writing the picture to the temporary file (§2.4, step 10), before returning success, the following must all be confirmed for the temporary file:

1. The temporary file must be read back and have the bytes that were written, and the decoder for input (image-spec.md §4) must be able to decode it, which includes the CRC and the Adler-32 of zlib
2. Its width and height must be those of the turned picture
3. All formats but JPEG: the pixels read back must match those obtained by §6, byte for byte
4. JPEG: for each plane, the sum of the squared differences from the samples of §7.2 must not exceed what rounding with the tables of this quality can cause at most. The limit follows from the steps of the quantisation (image-spec.md §5). This does not tell whether the picture is good, but finds misplaced blocks and exchanged colours

- If any of these is not satisfied, the temporary file must be deleted and verification_failed / mismatch must be returned. Nothing is written to the output path, and even if an existing file was confirmed to exist in §2.4 step 5, its contents are not changed
- If all are satisfied, the temporary file must be renamed to the output path (replacing the existing file if `--overwrite` is specified). A failure of the rename is treated as io_error / write_failed
- This verification is self-verification (the first layer of verification). Specification verification and diff verification are handled by the conformance tests in §11
## 10. Error Classification

On failure, standard error returns a single line of JSON (with a trailing newline) in the following form (always JSON, regardless of the value of --format):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable description>","details":<JSON value>}}
```

- What is included in the contract is **category, code, and exit code**. The wording of message is not included in the contract. `details` is omitted unless probe or the movie model states it for the error (§3.1)
- The categories and codes of the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.8**. Per §6 of that document, this section is in two parts: (1) the codes this specification references from the Registry, together with the conditions under which they occur in frame, and (2) the codes this specification newly defines in the Registry

**1. Codes referenced from the Registry.** The categories and codes returned by frame are limited to the following (OMVA Error Taxonomy Registry 0.8, §4.1, §4.3, §4.4, §4.5, §4.6). The condition of occurrence for each code is defined below in terms of frame's own processing. The separation of write failures into `write_failed` follows Decision D3 of the Registry

| category | code | Condition of Occurrence |
|---|---|---|
| io_error | file_not_found | The input path does not exist, and reading fails with "does not exist" |
| io_error | io_error | Any other input/output failure (input read failure, an input that is not a regular file, etc. Write failures are not included) |
| io_error | write_failed | Failure to write to the temporary file, or failure of the rename after exit verification succeeds (§2.4 step 10, §9) |
| io_error | output_is_input | The output path is identical to the input file (§2.4 step 4) |
| io_error | output_exists | The output file exists and `--overwrite` is not given (§2.4 step 5) |
| unsupported_format | unsupported_format | The input is none of the formats that the movie model reads (§3.1). What the movie model refuses with this code. An angle that is not a multiple of 90 degrees (§6.4), PQ and HLG (§6.1) |
| unsupported_format | unsupported_output | The name of the output has the ending of another picture format (§2.4), or the format cannot hold the picture, such as a transparent one in JPEG (§7.2, §7.3, §7.4) |
| unsupported_format | external_media_data | The samples of a track lie in another file (movie-model-spec.md §3.2) |
| unsupported_format | no_video_track | There is no video track at all (§3.2) |
| unsupported_format | unsupported_edit_list | The edit list of the selected track plays a part at another speed than 1.0 (§3.2) |
| unsupported_format | no_samples | The movie shows no picture of the selected track (§3.2) |
| unsupported_format | unsupported_codec | The type of the sample entry that the selected sample uses is none of those in §3.3 |
| unsupported_format | unsupported_color_matrix | A matrix_coefficients value not supported by color conversion is specified (§6.1) |
| corrupt_file | truncated | What the movie model refuses with this code, such as a box or a sample that ends behind the end of the file. A length in avcC or hvcC exceeds the box, or av1C or vpcC is too short (§3.3) |
| corrupt_file | invalid_header | What the movie model refuses with this code, such as tables that contradict each other. The configurationVersion of avcC is not 1, or its lengthSizeMinusOne is 2 (§3.3) |
| corrupt_file | missing_required_box | What the movie model refuses with this code. avcC, hvcC, av1C or vpcC is absent, or avcC has 0 SPS or 0 PPS entries (§3.3) |
| invalid_argument | invalid_range | The value of `--time` is negative (§4.1), or `--quality` is given for another format than JPEG (§2.4) |
| invalid_argument | track_out_of_range | `--track` exceeds the number of video tracks (§3.2) |
| verification_failed | mismatch | A mismatch in exit verification (§9), or the backend's response is not the one frame that was requested (§5) |

- Note (normative): in addition to the codes listed above, the codes propagated unaltered from the backend (all codes in Backend Contract Specification §9) are also returned

**2. Codes newly defined in this specification.** Of the codes listed above, `no_video_track` and `unsupported_color_matrix` (OMVA Error Taxonomy Registry 0.8, §4.3) are introduced by this specification, with frame as the introducing component. So was `no_keyframe` (§4.4), which frame does not return any more since version 0.3. All other codes in the table above are references to codes already defined in the Registry. This specification defines no codes beyond these three

Conformance note: the current reference implementation writes the picture to a temporary file, runs exit verification against that temporary file, and only then renames it onto the output path; it returns write failures as `write_failed`. The implementation conforms to the provisions of this specification.
## 11. Conformance Testing (Verifiability)

Conformance is judged by whether each provision can be tested according to the following correspondence table. Meaning of the Method column: "fixture match" = exact match against expected output for a fixed input; "definition-based" = confirmation with small inputs for which the expected value can be hand-calculated from the definition; "reproduction" = confirmation of the category, code, and exit code for broken inputs or conditions.

| Provision | Verification Viewpoint | Method |
|---|---|---|
| §2.2 usage errors | For each condition, exit code 2 and an error of the category `usage` as one line of JSON | Reproduction |
| §2.4 Processing order | When input absence and output existence overlap, io_error (input side) must be returned. When the output is identical to the input, output_is_input must precede other parsing errors | Reproduction |
| §2.5 Determinism | Running the same input twice, the PNG and the report must match byte-for-byte | Fixture match |
| §3.1 Reading | A fragmented file must give the same PNG and the same times as the file that it was made from. WAV and MP3 → unsupported_format | Definition-based, Reproduction |
| §3.2 Track selection | For an input with 2 video tracks, --track 2 must select the latter. Out of range → track_out_of_range. No video track → no_video_track. No picture shown → no_samples. Another speed → unsupported_edit_list | Definition-based, Reproduction |
| §3.3 avcC | No avcC, no SPS or no PPS → missing_required_box. lengthSizeMinusOne = 2 → invalid_header. An entry of another type → unsupported_codec | Reproduction |
| §4.2, §4.3 Times and selection rule | For inputs with B pictures, unequal durations, an empty edit in front, a pause, a repeated part, and an edit list that hides the key frame: for times in front of, at, between and behind the pictures, sample_index, actual_time and end_time must be those that follow from the definition. A time copied from the report of another component must yield the picture it came from | Definition-based |
| §4.4 Samples to be decoded | For every picture of streams with P and B pictures, the pixels must be those of the same picture when the whole stream is decoded. The same for streams with non-IDR I pictures marked as sync samples (open GOP) | Fixture match |
| §5 Decoding delegation | For an input without an IDR picture → non_idr_start_not_supported must propagate. Backend errors must be returned without altering category / code | Reproduction |
| §6 Color conversion | For a single-color YUV frame (with known Y / U / V values), RGB must match hand calculation of the formula in §6.3 for all 4 combinations of 601 / 709 × limited / full range. For an input where matrix is unspecified (VUI absent), 601 must be used | Definition-based |
| §6.4 Turning | Movies and JPEG files that are to be turned or mirrored must give the stored pixels in the order that follows from the definition, for all 8 orientations | Definition-based |
| §7.1 PNG | The pixels, unpacked with a zlib that has nothing to do with this component, must be exactly the expected ones. The order of the chunks and their CRC must be right | Definition-based |
| §7.2 JPEG | The pixels that ffmpeg decodes must be as close to those of the same picture in a PNG as the quality allows. There must be as many samples of colour as in the source | Differential |
| §9 Exit verification | For an implementation with a seeded defect in the write path (e.g., flipping one byte after conversion), exit verification must return mismatch, no file must remain at the output path, and an existing file must remain unchanged in its original content | Reproduction (seeded-defect) |
| §10 Errors | For all codes, the occurrence conditions must be as defined (including output_exists, output_is_input, invalid_range) | Reproduction |

- **Differential verification (transition period only)**: For decoded pixels (YUV), frame-by-frame comparison is made against ffmpeg's raw pixel output, and **exact pixel match** is the pass criterion (since H.264 decoding is deterministic). For PNG, as noted in §6.3, pixel match with ffmpeg's PNG is not made a conformance condition
- **Comparison with ffmpeg 9.1 (2026-12-24)**: `ffmpeg -ss t -i <input> -frames:v 1` on a movie with 60 pictures, one every 0.1 seconds. For t = 0.05, 0.14 and 0.55 it returned the pictures that appear at 0.1, 0.2 and 0.6, although those at 0, 0.1 and 0.5 are on the screen then. For t = 5.95 and 6.5 it returned nothing, with exit code 0; the last picture appears at 5.9. frame returns the pictures at 0, 0.1, 0.5 and twice the one at 5.9. This is a difference in the definition, not a pass criterion
- **Seeded-defect (defect seeding)**: When an intentional defect is seeded into the implementation (e.g., selecting the picture "at or after" the specified time instead of "at or before" it, unconditionally using BT.709, or substituting a backend that omits deblocking), it must be confirmed that the above tests detect it and fail. A test that cannot detect it is considered insufficient as a test (VDC discipline, Overall Design §6)
## 12. Versioning Policy

- The version of this specification is expressed as `major.minor` (this document is 0.12-draft)
- **Changes that increment the minor version**: changes that do not break existing users, such as adding report fields, adding error codes, or adding supported inputs (e.g., avc3 support)
- **Changes that increment the major version**: changes to the meaning or definition of existing fields, changes to the selection rule, changes to the color conversion formula, changes to the output formats, changes to the CSV column order
- State transitions: draft (drafting, unpublished) → published (published; subsequent changes follow the change management above) → superseded (replaced by a new version). While in draft, the specification may change without notice, but changes are recorded in the change history at the end of this document
- Correspondence with reference implementation versions: at the time of publication, a correspondence table of "specification (version) ⇔ corresponding reference implementation version" must be attached to this document
## 13. Open Questions

- **Chroma Upsampling**: This version uses nearest-neighbor / top-left correspondence (§6.2) and does not use chroma_sample_loc_type. Interpolation (e.g., bilinear) and reflection of position information, together with the pixel cross-check criteria, will be considered in a future version
- **Interlaced Material**: the lines of both fields of H.264 and MPEG-2 are in the PNG, and is_interlaced says so. There is no way yet to get one field alone. H.264 with one field in each sample, and HEVC whose pictures are fields, result in interlaced_not_supported. This will be addressed together with backend-side support
- **Support for avc3**: avc3, which carries its configuration in-band, could be supported by additionally defining a method for extracting config (obtaining SPS / PPS from the first IDR AU). This will be considered once there is a track record
- **Pictures with More than 8 Bits, and High Dynamic Range**: pictures of HEVC, AV1 and VP9 with more bits are rounded to 8 (backend contract specification §7.8, §7.9). A picture whose matrix is that of BT.2020, or whose transfer characteristics are PQ or HLG, is refused (§6)
- **Batch Extraction of Multiple Times**: This version extracts only a single frame per invocation. A format for processing multiple times within a single process (including arraying the report) will be considered together with the design of the planning layer
- **Addition of Output Formats**: Animations, and JPEG 2000 with alpha, cannot be written yet. The written picture does not state its primaries and transfer characteristics, although PNG has a place for them
- **Starting at Other Pictures than IDR Pictures**: Some encoders write an IDR picture only at the beginning of a file and other I pictures after it (open GOP). frame then decodes everything from the beginning on, whereas ffmpeg starts at the nearest sync sample of the file. To be resolved together with the open issue of the backend contract specification on non-IDR I pictures (§14 there)
- **Parameter Sets in Front of the Samples to Be Decoded**: If an IDR picture relies on parameter sets that stand in an earlier sample, and neither in the configuration record nor in its own sample, frame decodes with the wrong ones, as a player does after a jump to this picture. The picture can then be wrong without an error. For the sample entry `avc1`, ISO/IEC 14496-15 puts all parameter sets into the configuration record (from memory, not verified against its text), so that such a file is damaged. To recognize it, all samples in front of the picture would have to be read
- **Pictures at Another Speed**: The movie model states how long a part at another speed lasts, but not when each of its pictures appears. Such tracks are refused (§3.2). No file with one was available
- **Finalization of the Component Name `frame`**: The component name will be finalized together with the finalization of the official OMVA name (an open question in Overall Design §10)
## Change History

- 0.12-draft (2027-01-02): uncompressed pictures, Hap, H.261, Theora and animated PNG (containers-spec.md §10, image-spec.md §3.1)
- 0.11-draft (2027-01-02): 18 further formats can be written and 20 read (§7.4, image-spec.md §3.2). **Correction:** the colours of a `colr` box count before those of the stream (§6.1). Until now the box was ignored, and the colours of such a movie could be wrong
- 0.10-draft (2027-01-02): WebP and JPEG 2000 can be written (§7.3). Pictures come from GIF, WebP, JPEG 2000 and FFV1, too
- 0.9-draft (2027-01-02): **The picture is upright** (§6.4). Until now it was written as it is stored, so that pictures of a telephone lay on their side although the report named no problem. The PNG is compressed, and keeps transparency (§7.1). JPEG output with `--quality` (§7.2). Movies of JPEG and PNG pictures, and files with a single one, are read (§3.1, §3.3, image-spec.md). Names of other picture formats are refused; until now a PNG was written under such a name. PQ and HLG are refused (§6.1). New fields output_format, rotation, mirrored, display_width, display_height, is_transparent and left_out, as the last ones in every format (§8)
- 0.8-draft (2027-01-02): Every chroma format, and pictures in G, B and R (§6.1 to §6.3)
- 0.7-draft correction (2027-01-02): Interlaced H.264 (§7.6 of the backend contract specification)
- 0.7-draft (2027-01-02): VP8 and MPEG-2 (§3.3, and §7.10 and §7.11 of the backend contract specification). New field is_interlaced, as the last one in every format (§8)
- 0.6-draft (2027-01-01): AV1 and VP9 (§3.3, and §7.9 of the backend contract specification)
- 0.5-draft (2027-01-01): HEVC (§3.3, and §7.8 of the backend contract specification). Decoding begins at an IDR, BLA or CRA picture. A CRA picture is not enough for the pictures that refer to what stands in front of it, and frame goes on to the one before it then
- 0.4-draft (2027-01-01): The report has the head that all components share, `verified` and `checks` (§8.1). Usage errors are returned as JSON (§2.2)
- 0.3-draft correction (2026-12-25): no provision changed. The conversion (§6), the checksums (§7) and the check of the file (§9) work on many bytes at once, and without copies of the picture. A picture near a key frame of a movie in 1920x1080 takes 0.08 instead of 0.17 s, and the PNG is the same, byte for byte. ffmpeg 9.1 takes 0.12 s
- 0.3-draft correction (2026-12-25): no provision changed. The pictures in front of the selected one are decoded on several threads (§1), so that the entry on this in §13 is gone. The 90th picture behind the only IDR picture of three movies in 1920x1080 takes 0.75, 0.83 and 1.37 s on 4 processors instead of 1.20, 1.51 and 2.55 s. ffmpeg 9.1 takes 1.47, 1.40 and 1.55 s
- 0.3-draft (2026-12-24): **frame returns the picture that the movie shows at the requested time**, and no longer the key frame at or before it (§1, §4). The old rule dates from the time when the backend could decode only IDR pictures (until 2026-12-18). It also returned pictures that the movie does not show at all: `ffmpeg -ss 1.55 -i <input> -c copy` hides the pictures between the key frame and 1.55 seconds with an edit list, and for such a file frame returned the hidden key frame, with an actual_time of −1.55. Whoever wants a key frame passes its time, which analyze states. §1 claimed that ffmpeg's input seek silently snaps to a key frame; measurement shows that it returns the next picture instead (§11).
  - Input (§3): the file is read with the movie model instead of the rules of version 0.2 of the probe specification. Fragmented files are read (until now corrupt_file / no_keyframe), all parts of an edit list apply, and an empty edit in front of the first picture delays it (its length was read wrongly, so that the times were wrong). Only the needed parts of the file are read
  - Decoding (§4.4, §5): frame passes all samples from the IDR picture on to the backend, with last_only of the backend contract specification 0.5. Files whose sync samples are not IDR pictures (open GOP) no longer fail with non_idr_start_not_supported
  - Report (§8): new field end_time, as the last one in every format. actual_time and sample_index are those of the picture that is shown
  - Errors (§10): no_samples replaces no_keyframe; unsupported_edit_list and external_media_data are new. An avcC without a PPS is corrupt_file / missing_required_box; until now it was invalid_argument / invalid_request, as if the caller had made a mistake
- 0.2-draft (2026-12-24): no provision changed, but the reference implementation now keeps to §2.4: the temporary file does not collide with an existing file. Until now it was always called like the output with `.part` behind it, and a file of the user with this name was overwritten
- 0.2-draft correction (2026-12-23): §1 states that the references to the probe contract specification mean its version 0.2, whose container parsing this component still follows. An input that is not a regular file is io_error instead of waiting for ever. No other provision changed
- 0.2-draft (2026-12-18): Follow-up to backend contract specification 0.3 (inter-frame decoding). The error for a selected keyframe that is not an IDR AU, which this component propagates unaltered from the backend, is now `non_idr_start_not_supported` (registered in OMVA Error Taxonomy Registry 0.2) instead of `inter_frame_not_supported`, because the v1 backend is no longer random_access_only. §5 and the §11 conformance row were updated accordingly. The codes defined by this specification, the report, and the selection rule are unchanged; this component still passes a single keyframe AU to the backend
- 0.2-draft (2026-12-09): §5 gains a clarifying bullet (review finding #19): requirement derivation and backend selection are executed by this component itself, performing the procedures of backend contract specification §5.1 / §5.2, and a derivation failure returns corrupt_file / invalid_bitstream issued by this component under the backend contract (not propagated from a backend). No behavior, code, or category changed
- 0.2-draft (2026-12-09): §10 restructured into the Registry §6 two-part form (part 1: referenced codes with their occurrence conditions; part 2: the three codes this specification introduces — no_video_track, unsupported_color_matrix, no_keyframe). Registry name unified to "OMVA Error Taxonomy Registry". The stale "Deviation from the current reference implementation" paragraph in §10 is removed and replaced with a conformance note: the reference implementation already writes via a temporary (.part) file with exit verification before rename and returns write failures as write_failed, so the previously recorded deviation no longer exists. No code, category, or occurrence condition changed. This completes the Registry §7 migration for this specification.

- 0.2-draft (2026-12-07): Addressed Fable review findings and migrated to the OMVA Error Classification Registry (0.1). Corrected the number of CSV columns to 10, matching the enumeration (Finding #20). Specified the argument interpretation rules in §2.2 (acceptance of the `=` form, the order in which values are consumed, acceptance of `--overwrite=value`, handling of an empty value for `--output=`, and handling of a bare `-`), and revised Item 6 so that it does not contradict §2.1 (Finding #26). Unified the handling of the output file on verification failure into a temporary-file approach (write → verify → rename), resolving the self-contradiction between the exception wording in §2.4 and the unconditional deletion in §9 (Finding #4). Also specified in §2.4 a check step for a negative `--time` value, and separated the write failure in §10 from `io_error` into `write_failed` (Registry Decision D3)
- 0.1-draft (2026-12-07): Initial version. As the first consuming component built on top of the backend contract specification, this version defines the invocation form and usage errors, the processing order, container parsing and sample acquisition (position determination via `stsc` / `stco` / `stsz`, `avcC` extraction), the time model based on rational numbers and the keyframe selection rules (exact match, clamping before the start, and the definition of boundaries including after the end), the integer formulas for color conversion (601 / 709 × limited / full range), the PNG format fixed to uncompressed storage, the report, exit verification, and error classification
