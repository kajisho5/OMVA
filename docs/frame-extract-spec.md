# OMVA frame Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA frame Contract Specification |
| Version | 0.1-draft (2026-12-07) |
| Status | **Draft, unpublished**. The first consuming component of the video decoding foundation. It is established on top of the backend contract specification (omva-video-decode-backend-spec) |
| Reference implementation | None (this specification precedes implementation). The implementation defaults to Rust, with no external crates |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF), ISO/IEC 14496-15 (avcC), ITU-T H.264 / ISO/IEC 14496-10 (decoding is delegated to the backend contract specification), PNG specification (W3C / ISO/IEC 15948), RFC 1950 (zlib), RFC 1951 (DEFLATE; this version uses only stored blocks) |

## 1. Positioning of this specification

- frame is a component that extracts, from an MP4/MOV file with an H.264 video track, a single **keyframe closest to the specified time** and writes it out as a PNG. A contract refers to the promise of three things: what is accepted (input and arguments), what is returned (PNG and report), and how it fails (errors)
- It follows the flow common to all components (overall design §4): **probe at entry (measurement) → execute with measured values → probe at exit (cross-check and verification)**. Entry-stage measurement uses the parsing rules of the probe contract specification as-is (§3). Decoding is delegated to the backend contract specification, and this specification does not redefine decoding
- The axes on which this component surpasses the equivalent ffmpeg functionality (frame extraction) are: the semantics of keyframe selection are fixed as a specification, and the difference between the requested time and the actual frame time always appears in the report (ffmpeg's input seek silently snaps to a keyframe); built-in exit verification; and structured, categorized errors
- Explicitly noted inferior axis: in this version, PNG uses only uncompressed storage, and is therefore inferior to ffmpeg's PNG in file size (Open Question 1 in §13). This is not a silent deficiency but a known inferiority, recorded here
- Normative expressions: provisions in this specification written with "**must**" or "**must not**" are mandatory conditions of conformance. "**is output**" and "**is omitted**" define the observable behavior of a conforming implementation
- The ultimate basis of "correctness" is the primary standards and the definitions in this specification, not agreement with ffmpeg's output. Agreement checking is merely a transitional verification means (§11)

## 2. Interface

### 2.1 Invocation Form

```
frame [--format <format>] [--time <seconds>] [--track <n>] [--overwrite] <input file> --output <PNG path>
```

- All options accept both the `--name value` and `--name=value` forms. Options may be specified multiple times, in which case the **last specification** takes effect (repeated specification of `--overwrite` is merely redundant)
- `--format` must be one of `json` / `xml` / `csv` (case-sensitive). If omitted, `json` is used
- `--time` is the time (in seconds) to extract. If omitted, `0` is used. The grammar and interpretation of the value are given in §4.1
- `--track` selects the video track (1-based, in order of appearance of video tracks within the file). If omitted, 1 is used. Its meaning is given in §3.3
- `--output` is required. Omitting it results in a usage error
- There must be exactly one positional argument (the input file)

### 2.2 Argument Syntax Errors (Usage Errors)

If any of the following applies, the implementation must treat it as a usage error, write exactly one line, `Usage: frame [--format json|xml|csv] [--time <seconds>] [--track <n>] [--overwrite] <input> --output <path>`, to standard error, and exit with exit code **2**. A structured error (§10) must not be returned, and nothing must be written to standard output.

1. There are no positional arguments, or there are two or more
2. `--output` is not specified, or its value is not given as a following argument (it is at the end of the argument list). The same applies when the value of any other option is missing
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. The value of `--time` does not match the numeric grammar in §4.1
5. The value of `--track` cannot be read as a decimal integer, or is 0
6. There is an argument beginning with `-` that is none of `--format` / `--time` / `--track` / `--output` / `--overwrite` (and therefore a file name beginning with `-` cannot be specified)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit code | Standard output | Standard error |
|---|---|---|---|
| Success | 0 | The report in §8 | Nothing is written |
| Processing failure | 1 | Nothing is written | A structured error (one line of JSON) per §10 |
| Argument syntax error | 2 | Nothing is written | One line of usage |

### 2.4 Processing Order

To make it possible to determine which error is returned when multiple failures are possible, processing must be performed in the following order. An error at a given stage masks errors from any later stage.

1. Argument interpretation (usage error, §2.2)
2. Reading the entire input file (failure results in io_error; §10)
3. Checking whether the output path is identical to the input file (if identical, io_error / output_is_input). Identity is determined by matching strings normalized to absolute paths
4. Checking for existence of the output file (if it exists and `--overwrite` is not given, io_error / output_exists)
5. Entry verification: container parsing and track selection (§3)
6. Keyframe selection (§4)
7. Obtaining sample data (§3.4) and extracting the configuration record (§3.5)
8. Decoding by the backend (§5)
9. Color conversion (§6) and writing out the PNG (§7)
10. Exit verification (§9). On failure, the output file must be deleted and verification_failed must be returned

If processing fails partway through, no output file created by that run must remain (this does not apply to a pre-existing file whose existence was confirmed at stage 4).

### 2.5 Determinism and Environment Independence

- For the same input file and the same arguments, the implementation must always return a byte-identical PNG and a byte-identical report. The report must not include file paths, times, or random numbers
- The pixels of the PNG do not depend on the selected backend (by exact match per backend contract specification §8). Only the backend_id field of the report may depend on the execution environment (the set of available backends)
- The input file must be read in its entirety before processing

### 2.6 Telemetry

- This component is subject to OMVA telemetry recording. The tool name is `frame`, and the items recorded and the activation condition (the environment variable `OMVA_USAGE_LOG`) follow the OMVA common telemetry rules (not redefined in this specification). Only the tool name, version, success/failure, failure category, option names used, and duration are recorded; file paths and argument values are not recorded

## 3. Entry Verification: Container Parsing and Track Selection

### 3.1 General Parsing Rules

The box parsing rules (size interpretation, handling of ranges, "the first one" in case of duplicates) apply directly from probe-spec §5.1. Format determination also follows the procedure in probe-spec §3; input that is not ISO BMFF is treated as unsupported_format / unsupported_format. If there is no top-level `moov`, this is treated as corrupt_file / missing_required_box.

### 3.2 Tables This Component Reads, and Failure Propagation

Because the processing of this component depends on the timing, position, and configuration of samples, readings that probe treats as "continue even on failure" become overall errors in this component. The propagation rules are specified in the following table (offsets are from the start of the box content; multi-byte integers are big-endian, except for part of stsd).

| Read target | Handling on failure |
|---|---|
| Box list parsing (all levels) | **Overall error** (truncated / invalid_header) |
| `mvhd` / `mdhd` / `hdlr` | **Overall error** (truncated). If the mdhd timescale is 0, this is invalid_header |
| `stsd` | **Overall error**. If the entry referenced by the selected sample (§3.5) cannot be read, this is truncated |
| `stts` / `ctts` / `stss` / `stsc` / `stsz` / `stco` / `co64` | **Overall error**. If the box itself is absent, this is missing_required_box (however, the absence of `ctts` and `stss` is legal; the meaning in that case is specified in §4.2 / §4.3). If the declared entries do not fit within the box range, this is truncated |
| `elst` | **Overall error** (truncated). If the box is absent, this is treated as E = 0 per §4.2 |

How to read each table (defined here only for those not defined in probe-spec §5.4):

- **stts**: The u32 at offset 4 is the entry count. Each entry is (sample count u32, sample delta u32)
- **ctts**: The u32 at offset 4 is the entry count. Each entry is (sample count u32, offset u32). If the version (byte 0) is 1, the offset is interpreted as signed (i32). If the version is other than 0 / 1, this is invalid_header
- **stss**: The u32 at offset 4 is the entry count. Each entry is a sample number (u32, **1-based**)
- **stsc**: The u32 at offset 4 is the entry count. Each entry is (first_chunk u32, samples_per_chunk u32, sample_description_index u32). Chunk numbers are 1-based
- **stsz**: The u32 at offset 4 is the fixed sample size, and the u32 at offset 8 is the sample count. If the fixed size is 0, individual sizes for the sample count follow as u32 values starting at offset 12
- **stco / co64**: The u32 at offset 4 is the entry count. Each entry is the absolute offset of a chunk from the start of the file (u32 for stco, u64 for co64)
- **stsd**: Follows the reading method in probe-spec §5.4 (an entry begins with "size u32 + fourcc 4 bytes")

### 3.3 Track Selection

- The method for determining the track to report is the same as probe-spec §5.3; among these, a track with codec_type of `video` is called a **video track**. If there are no video tracks, this is treated as unsupported_format / no_video_track
- `--track <n>` selects the nth video track (1-based) in order of appearance within the file among video tracks. If n exceeds the number of video tracks, this is treated as invalid_argument / track_out_of_range
- If the selected track has a sample count of 0, this is treated as corrupt_file / no_keyframe

### 3.4 Obtaining Sample Data

The byte range of sample i (0-based) **must** be determined from stsc / stco (or co64) / stsz using the following procedure:

1. The stsc entries define chunk ranges: entry j applies to the chunks whose first_chunk value is greater than or equal to the value of entry j and less than the first_chunk of the next entry (the last entry applies through the final chunk)
2. Count samples from the beginning, allocating samples_per_chunk samples to each chunk in order, to determine the chunk c to which sample i belongs and its position k (0-based) within that chunk
3. File offset of sample i = stco[c] + (sum of the sizes of samples preceding i within chunk c). Sizes are obtained from stsz (either fixed size or individual sizes)
4. Length of sample i = the size of i obtained from stsz. If that range does not fit within the file, this is treated as corrupt_file / truncated

- The sample description index is determined by the sample_description_index (1-based) of the stsc entry that applies to the chunk to which sample i belongs. The configuration record in §3.5 is taken from the stsd entry pointed to by this index

### 3.5 Extracting the Configuration Record (avcC)

- If the fourcc of the stsd entry determined in §3.4 is not `avc1`, this is treated as unsupported_format / unsupported_codec (`avc3` and others are out of scope for this version as well; see §13)
- The avcC box is searched for among the child box sequence starting at **byte offset 86** from the start of the video sample entry (the box parsing rules for child boxes are the same as §3.1; the search range is within the entry's declared size). If avcC is absent, this is treated as corrupt_file / missing_required_box
- How to read the contents of avcC (ISO/IEC 14496-15): byte 0 is configurationVersion, the lower 2 bits of byte 4 are lengthSizeMinusOne, the lower 5 bits of byte 5 are the number of SPS entries, followed by each SPS as "u16 length + body", followed by one byte for the number of PPS entries, followed by each PPS as "u16 length + body"
  - If configurationVersion is not 1, this is treated as corrupt_file / invalid_header
  - If lengthSizeMinusOne is **2**, this is treated as corrupt_file / invalid_header (length 3 is a reserved value and is not used). The NAL length size is lengthSizeMinusOne + 1
  - If the declared length exceeds the range of avcC, this is treated as corrupt_file / truncated
  - If there are 0 SPS entries, this is treated as corrupt_file / missing_required_box
- The extracted { sps, pps, nal_length_size } is passed to the backend as the config in backend-spec §7.1

## 4. Time Model and Keyframe Selection

### 4.1 Interpretation of the Requested Time

- Grammar of the `--time` value: a string consisting of an integer part (1 to 12 decimal digits) followed by an optional fractional part (`.` + 1 to 18 decimal digits). Exponential notation is not permitted. A value with a leading `-` (negative number) is read as matching the grammar, and is then treated as invalid_argument / invalid_range per §10. A value that does not match the grammar is a usage error (§2.2, item 4)
- The value must be interpreted as an **exact rational number**: letting A be the integer part and B be the digit string of the fractional part (k digits), the requested time is t = (A × 10^k + B) / 10^k seconds. Comparisons must not be performed via conversion to floating-point numbers

### 4.2 Presentation Time of a Sample

Notation: ts = the mdhd timescale of the selected track (not 0; §3.2). For sample i:

- **dts_i**: the decode time (an integer in timescale units). dts_0 = 0, dts_{i} = dts_{i−1} + (the delta for sample i in stts)
- **cto_i**: the composition offset. 0 if ctts is absent. If present, the offset for sample i in ctts (signed in version 1)
- **raw_pts_i** = dts_i + cto_i
- **E (edit shift)**: if edts/elst is present, the media_time of the first entry whose media_time is 0 or greater. Entries with a negative media_time (empty edits) are not used in the time calculation. If no such entry exists, or if elst is absent, E = 0. How elst is read (version and entry length) follows probe Contract Specification §5.4. Note that in this version, entries other than the first non-empty entry are not used in the time calculation (§13)
- **Presentation time** p_i = (raw_pts_i − E) / ts (seconds, an exact rational number)
- All of the above calculations must be performed using integer arithmetic; if a value does not fit in i64, this is corrupt_file / invalid_header. p_i may be negative

### 4.3 Definition of a Keyframe

- If stss is present, only the samples pointed to by its entries (1-based sample numbers) are keyframes. If an stss entry exceeds the sample count, this is corrupt_file / invalid_header. If stss has 0 entries, this means no keyframe exists, and this is corrupt_file / no_keyframe
- **If stss is absent, every sample is a keyframe** (per the semantics of ISO/IEC 14496-12)

### 4.4 Selection Rules

Selection for the requested time t **must** be uniquely determined by the following rules:

1. **Normal selection**: among the keyframes satisfying p_i ≤ t, select the one with the largest p_i. If multiple keyframes have the same p_i, select the one with the smallest sample number (index)
2. **Before the start (clamping)**: if no keyframe satisfies p_i ≤ t (i.e., t is less than the presentation time of the first keyframe), select the keyframe with the smallest p_i (if tied, the one with the smallest index). This is not an error. It **must** be observable that clamping occurred, through the report's actual_time differing from requested_time
3. **After the end**: if t is greater than the presentation time of the last keyframe, the last keyframe is selected per item 1 (no special handling)

- Comparisons are exact comparisons between the rational numbers of §4.1 / §4.2, performed as an integer comparison of (raw_pts_i − E) × 10^k and (A × 10^k + B) × ts (care must be taken with sign; i128 may be used for the calculation)
- Example of boundary conditions (to confirm the definition): if keyframes have presentation times of 0 / 2.0 / 4.0 seconds, then t = 2.0 → the 2.0 keyframe (an exact match is that keyframe itself), t = 3.9 → 2.0, t = 4.0 → 4.0, t = 100 → 4.0. If the first keyframe is at 0.5 seconds, t = 0 → the 0.5 keyframe (clamping per item 2)

## 5. Delegation of Decoding

- This component takes only the single sample of the selected keyframe as the AU, assembles a request per the backend Contract Specification together with the config from §3.5, and passes it to the backend. The request's access_units must consist of only that one element, and pts / dts must be passed as raw_pts_i / dts_i from §4.2 (in timescale units)
- Backend selection follows the rules of backend Contract Specification §5. This component does not intervene in the selection. The backend_id from the response is recorded in the report (§8)
- If the selected keyframe is not an IDR AU (a sync sample in stss can be a non-IDR sample), the v1 backend returns unsupported_format / inter_frame_not_supported. This component **must** return this error as-is (it **must not** silently substitute a different keyframe or otherwise work around the error)
- Any error (category / code) returned by the backend **must** be returned as-is as this component's error
- The response **must** contain exactly one frame. Either 0 or 2 or more constitutes a conformance violation on the part of the backend, and this component **must** fail with verification_failed / mismatch
- The frame's pixels (YUV 4:2:0, 8-bit) and color are received in the form specified by backend Contract Specification §6.2

## 6. Color Conversion (YUV → RGB)

Decoded pixels **must** be converted to RGB (8 bits each), based on the color (matrix_coefficients, full_range) received from the backend, according to the following rules.

### 6.1 Determining the Matrix and Range

- If matrix_coefficients is **1**, BT.709 is used; if **5** or **6**, BT.601 is used. If the field is absent (no VUI) or the value is **2** (unspecified), **BT.601** is used. For any other value (0, 4, 7, 8, etc.), this is unsupported_format / unsupported_color_matrix
- If full_range is true, the full-range formulas are used; if false (including when no VUI is present), the limited-range formulas are used

### 6.2 Chroma Correspondence

- The chroma corresponding to pixel (x, y) (0-based) is U[(y >> 1)][(x >> 1)] and V[(y >> 1)][(x >> 1)] (no interpolation is performed. Chroma sample location information (chroma_sample_loc_type) is not used in this version; §13)

### 6.3 Conversion Formulas

Notation: Y is the luma of the pixel, U / V are the chroma values from §6.2, Uc = U − 128, Vc = V − 128, Y16 = Y − 16. clip(v) = 0 (when v < 0), 255 (when v > 255), otherwise v. `>>` is an arithmetic right shift (rounding toward negative infinity for negative numbers). All computations must be performed using signed integers.

- **BT.601, limited**: R = clip((298×Y16 + 409×Vc + 128) >> 8), G = clip((298×Y16 − 100×Uc − 208×Vc + 128) >> 8), B = clip((298×Y16 + 516×Uc + 128) >> 8)
- **BT.709, limited**: R = clip((298×Y16 + 459×Vc + 128) >> 8), G = clip((298×Y16 − 55×Uc − 136×Vc + 128) >> 8), B = clip((298×Y16 + 541×Uc + 128) >> 8)
- **BT.601, full range**: R = clip((256×Y + 359×Vc + 128) >> 8), G = clip((256×Y − 88×Uc − 183×Vc + 128) >> 8), B = clip((256×Y + 454×Uc + 128) >> 8)
- **BT.709, full range**: R = clip((256×Y + 403×Vc + 128) >> 8), G = clip((256×Y − 48×Uc − 120×Vc + 128) >> 8), B = clip((256×Y + 475×Uc + 128) >> 8)

- Plane strides are as specified in backend Contract Specification §6.2, and conversion **must** respect the stride when reading (row packing must not be assumed)
- Relation to differential verification (§11): the target of cross-checking against ffmpeg is an **exact match of the decoded pixels (YUV planes)**; the conversion formulas in this section are authoritative for the RGB of the PNG. Pixel-level agreement with ffmpeg's PNG output is not a conformance condition (because ffmpeg's chroma upsampling method is not fixed as a specification)

## 7. PNG Output Format

The PNG that is written **must** be fixed to the following form (for byte-level determinism):

- Signature: 8 bytes `137 80 78 71 13 10 26 10`
- Chunks consist of **exactly one each of IHDR, IDAT, and IEND, in that order**, with no ancillary chunks attached. Each chunk consists of "length (u32 big-endian) + type (4 bytes) + data + CRC (u32)". The CRC is the CRC-32 defined by the PNG specification (computed over type + data)
- **IHDR** (13 bytes): width (u32), height (u32), bit depth = 8, color type = 2 (truecolor RGB), compression = 0, filter = 0, interlace = 0. width / height **must** match the presentation dimensions of the decoded frame
- **Image data**: scanlines are ordered top to bottom. Each scanline consists of "filter byte 0x00 (filter type None) + width × 3 bytes of RGB"
- **IDAT**: a single zlib stream (RFC 1950) is used as the data as-is:
  - The zlib header is `0x78 0x01`
  - The DEFLATE portion consists **only of stored blocks (BTYPE = 00 in RFC 1951)**. Each block consists of: a header byte (0x01 for the final block, 0x00 otherwise), LEN (u16 little-endian, at most 65535), NLEN (the one's complement of LEN, u16 little-endian), and LEN bytes of raw data. Splitting into blocks is performed only by cutting the data from the beginning into chunks of at most 65535 bytes
  - At the end, place the Adler-32 (as defined by RFC 1950; u32 big-endian) of the entire uncompressed data
- **IEND**: data is empty

The decision not to use compression (e.g., DEFLATE Huffman coding) in this version is an intentional choice that prioritizes determinism and implementability (no external crates). Improving file size is Open Question 1 in §13.

## 8. Report

On success, a report with the following fields **is returned** on standard output. The output order of fields is fixed to the order of this table. Fields whose values cannot be obtained are omitted (null is not returned).

| Field | Type | Occurrence condition | How the value is determined |
|---|---|---|---|
| track_index | integer (0 or greater) | Always | The index within streams, in the report of the probe contract specification §5.3, of the selected video track |
| codec_name | string | Always | Always `h264` (otherwise it results in an error) |
| backend_id | string | Always | The backend_id returned in the response of the backend contract specification §6.2 |
| requested_time | number (0 or greater) | Always | The requested time actually used (0 if omitted). Notation per §8.1 |
| actual_time | number | Always | The presentation time p_i of the selected keyframe. Notation per §8.1 |
| sample_index | integer (0 or greater) | Always | The index of the selected sample within the track (0-based) |
| width | integer (1 or greater) | Always | The width of the PNG (the frame's presentation dimensions) |
| height | integer (1 or greater) | Always | The height of the PNG |
| output_size | integer (0 or greater) | Always | The byte size of the PNG file written out |

- The difference between requested_time and actual_time is precisely the magnitude of the snap to the keyframe (§4.4). Always emitting both is the contract for "not silently shifting"

### 8.1 Representation by Format and Numeric Notation

- **JSON**: the structure is `{"frame": {...}}`. Indentation is 2 spaces, with a trailing newline (LF). The string escaping rules are the same as JSON in the probe contract specification §8.3
- **XML**: the first line emits `<?xml version="1.0" encoding="UTF-8"?>`, the root element is `omva`, under which a single `<frame .../>` element is placed. All fields are expressed as attributes, and the attribute order is the order of the table. The escaping rules are the same as XML in the probe contract specification §8.3
- **CSV**: no header row is attached. There is one row, with column order `frame, track_index, codec_name, backend_id, requested_time, actual_time, sample_index, width, height, output_size` (11 columns including the leading `frame`). The quoting rules are the same as CSV in the probe contract specification §8.3
- **Time notation**: requested_time / actual_time are always emitted with a fixed 6 decimal places (e.g., `2.000000`, `0.500000`). Digits beyond the 7th decimal place of the internal value (a rational number) are rounded for display

## 9. Exit Verification

After writing out the PNG, before returning success, all of the following **must** be confirmed:

1. Reading back the written PNG, it can be parsed as the format of §7 of this specification (including the signature, CRC, and zlib Adler-32)
2. The width / height of the IHDR match the presentation dimensions of the decoded frame
3. The RGB pixels read back exactly match, byte for byte, the RGB obtained from the conversion in §6

- If any of these is not satisfied, the output file **must** be deleted, and verification_failed / mismatch **must** be returned
- This verification is self-verification (the first layer of verification). Specification verification and diff verification are handled by the conformance tests in §11

## 10. Error Classification

Failures **are returned** to standard error as a single line of JSON (with a trailing newline) in the following form (always JSON regardless of the value of --format):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-oriented description>"}}
```

- What is included in the contract are **category, code, and the exit code**. The wording of message is not included in the contract
- The categories and codes returned by this component are limited to the following, plus those propagated from the backend (all codes in the backend contract specification §9)

| category | code | Condition |
|---|---|---|
| io_error | file_not_found | The input path does not exist, and reading fails with "does not exist" |
| io_error | io_error | Any other input/output failure (including input read failure, output write failure, a directory being specified, etc.) |
| io_error | output_is_input | The output path is identical to the input file (§2.4, third step) |
| io_error | output_exists | The output file exists and `--overwrite` is not given (§2.4, fourth step) |
| unsupported_format | unsupported_format | The input is not ISO BMFF (per the determination in the probe contract specification §3) |
| unsupported_format | no_video_track | There is no video track at all |
| unsupported_format | unsupported_codec | The fourcc of the stsd entry referenced by the selected sample is not `avc1` (§3.5) |
| unsupported_format | unsupported_color_matrix | A matrix_coefficients value not supported by the color conversion was specified (§6.1) |
| corrupt_file | truncated | The box, table, sample range, or avcC extends past the end (§3.1 / §3.2 / §3.4 / §3.5) |
| corrupt_file | invalid_header | The box size is less than the header size, the mdhd timescale is 0, the ctts version is other than 0 / 1, an stss entry exceeds the sample count, the avcC configurationVersion is not 1, the avcC lengthSizeMinusOne is 2, or an i64 overflow occurs in time computation (§3.2 / §3.5 / §4.2 / §4.3) |
| corrupt_file | missing_required_box | `moov` is absent, a required table from §3.2 is absent, avcC is absent, or avcC has 0 SPS entries (§3.1 / §3.2 / §3.5) |
| corrupt_file | no_keyframe | The sample count of the selected track is 0, or the stss has 0 entries (§3.3 / §4.3) |
| invalid_argument | invalid_range | The value of `--time` is negative (§4.1) |
| invalid_argument | track_out_of_range | `--track` exceeds the number of video tracks (§3.3) |
| verification_failed | mismatch | A mismatch in exit verification (§9), or the number of frames in the backend's response is not 1 (§5) |

## 11. Conformance Tests (Verifiability)

Conformance is determined by the ability to test each provision using the following mapping table. Meaning of the Method column: "fixture cross-check" = a complete cross-check against expected output for a fixed input; "definition-based" = verification using a small input for which the expected value can be computed by hand from the definition; "reproduction" = verification of the category, code, and exit code for broken input or conditions.

| Provision | Verification Perspective | Method |
|---|---|---|
| §2.2 Usage errors | For each of the 6 conditions, that exit code 2 is used, only a single usage line is output, and no structured error is present | Reproduction |
| §2.4 Processing order | When input absence and output existence overlap, that io_error (input side) is returned. When the output is identical to the input, that output_is_input takes precedence over other parsing errors | Reproduction |
| §2.5 Determinism | Running the same input twice, that the PNG and report match byte-for-byte | Fixture cross-check |
| §3.3 Track selection | For an input with two video tracks, that --track 2 selects the latter. Out of range → track_out_of_range. No video track → no_video_track | Definition-based / Reproduction |
| §3.4 Sample acquisition | For an input with multiple chunks and variable sample sizes, that the byte string of the selected sample matches the manifest (the expected byte string) | Definition-based |
| §3.5 avcC | No avcC → missing_required_box. lengthSizeMinusOne = 2 → invalid_header. fourcc not avc1 → unsupported_codec | Reproduction |
| §4.4 Selection rules | That the boundary examples of §4.4 (exact match / within interval / before the start / after the end) each select the sample defined. For an input without stss, that all samples are candidates. For keyframes with equal presentation times, that the smaller index is selected | Definition-based |
| §4.2 Time calculation | For an input with ctts (version 0 / 1) and elst (an entry with positive media_time), that actual_time becomes the rational number defined | Definition-based |
| §5 Decoding delegation | For an input whose stss sync sample is non-IDR → that inter_frame_not_supported propagates. That a backend error is returned without changing category / code | Reproduction |
| §6 Color conversion | For a single-color YUV frame (known Y / U / V values), that RGB matches a manual calculation of the formulas in §6.3 for all 4 combinations of 601 / 709 × limited / full range. For an input with an unspecified matrix (no VUI), that 601 is used | Definition-based |
| §7 PNG format | For a small frame (e.g., 2×2), that the PNG matches a golden byte string exactly. That the CRC and Adler-32 are verifiable | Fixture cross-check |
| §9 Exit verification | For an implementation seeded with a defect in the write path (e.g., flipping one byte after conversion), that exit verification returns mismatch and no output file remains | Reproduction (seeded-defect) |
| §10 Errors | That all codes match their occurrence conditions (including output_exists, output_is_input, invalid_range) | Reproduction |

- **Differential verification (transition period only)**: For decoded pixels (YUV), a frame-by-frame cross-check against ffmpeg's raw pixel output is performed, with **exact pixel match** as the passing criterion (since H.264 decoding is deterministic). For PNG, as noted in §6.3, pixel match against ffmpeg's PNG is not a conformance condition
- **Seeded-defect**: When an implementation is seeded with an intentional defect (e.g., selecting the keyframe "at or after" the time instead of "at or before" it, unconditionally using BT.709, or substituting a backend that omits deblocking), it is confirmed that the above tests detect the defect and fail. A test that cannot detect such a defect is considered inadequate as a test (VDC discipline, overall design §6)

## 12. Versioning Policy

- The version of this specification is expressed as `major.minor` (this document is 0.1-draft)
- **Changes that increment the minor version**: changes that do not break existing users, such as adding report fields, adding error codes, or adding supported inputs (e.g., avc3 support)
- **Changes that increment the major version**: changes to the meaning/definition of existing fields, changes to the keyframe selection rules, changes to the color conversion formulas, changes to the PNG format (including the introduction of compression), changes to the CSV column order
- Status transitions: draft (drafting, unpublished) → published (published; subject to the change management above thereafter) → superseded (replaced by a new version). While in draft status, the specification may change without notice, but changes are recorded in the Change History at the end of this document
- Correspondence with reference implementation versions: at publication time, a correspondence table of "specification (version) ⇔ corresponding reference implementation version" is appended to this document

## 13. Open Questions

- **Introduction of PNG compression**: This version uses only stored blocks and is inferior to ffmpeg in terms of size (§1). If the code table and block partitioning of fixed-Huffman DEFLATE are fixed as part of the specification, compression should be achievable while preserving determinism; to be considered in the next version
- **Chroma upsampling**: This version uses nearest-neighbor, top-left correspondence (§6.2) and does not use chroma_sample_loc_type. Interpolation (e.g., bilinear) and reflecting position information, together with a pixel cross-check criterion, are to be considered in a future version
- **Interlaced material**: Since the v1 backend has interlaced = false, an input with frame_mbs_only_flag = 0 results in interlaced_not_supported. To be addressed together with backend-side support
- **Support for avc3**: avc3, which carries the configuration in-band, could be supported by additionally defining a method for extracting the config (obtaining SPS / PPS from the first IDR AU). To be considered once there is a track record
- **Batch extraction of multiple times**: This version extracts only a single frame per invocation. A form that processes multiple times in a single process (including making the report an array) is to be considered together with the design of the planning layer
- **Addition of output formats**: Formats other than PNG (e.g., JPEG) presuppose an encoding backend contract and are therefore out of scope for this specification, deferred to a future version
- **Full application of elst**: This version uses only the media_time of the first non-empty entry (§4.2). A complete time-mapping definition for edits spanning multiple entries (such as interval swaps) is to be defined in a future version
- **Finalization of the component name `frame`**: The component name will be finalized together with the finalization of OMVA's official name (an open item in overall design §10)

## Change History

- 0.1-draft (2026-12-07): Initial version. As the first consuming component built on top of the backend contract specification, this defines the invocation form and usage errors, processing order, container parsing and sample acquisition (position determination via stsc / stco / stsz, avcC extraction), a rational-number time model and keyframe selection rules (including boundary definitions for exact match, clamping before the start, and after the end), integer formulas for color conversion (601 / 709 × limited / full range), a PNG format fixed to uncompressed storage, the report, exit verification, and error classification
