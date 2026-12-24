# OMVA frame (Frame Extraction) Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA frame Contract Specification |
| Version | 0.2-draft (2026-12-07) |
| Status | **Draft, unpublished**. The first consuming component of the video decoding foundation. It is established on top of the backend contract specification (omva-video-decode-backend-spec) |
| Reference implementation | None (this specification precedes implementation). The implementation defaults to Rust, with no external crates |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF), ISO/IEC 14496-15 (avcC), ITU-T H.264 / ISO/IEC 14496-10 (decoding is delegated to the backend contract specification), PNG specification (W3C / ISO/IEC 15948), RFC 1950 (zlib), RFC 1951 (DEFLATE; this version uses only stored blocks) |
## 1. Positioning of this Specification

- frame is a component that extracts, from an MP4/MOV file with an H.264 video track, a single **keyframe closest to the specified time** and writes it out as a PNG. A contract refers to the promise of three things: what is accepted (input and arguments), what is returned (PNG and report), and how it fails (errors)
- It follows the flow common to all components (overall design §4): **probe at entry (measurement) → execute with measured values → probe at exit (cross-check and verification)**. Entry-stage measurement uses the parsing rules of the probe contract specification **0.2** as-is (§3). References to that specification in this document mean this version until frame reads its input with the movie model, as probe has done since version 0.3 (movie-model-spec.md §12-1); its text is in the history of this repository. Decoding is delegated to the backend contract specification, and this specification does not redefine decoding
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
- `--track` selects the video track (1-based, in the order video tracks appear within the file). If omitted, `1` is used. Its meaning is given in §3.3
- `--output` is mandatory. Omitting it results in a usage error
- There must be exactly one positional argument (the input file)

### 2.2 Argument Syntax Errors (Usage Errors)

If any of the following applies, the implementation must treat it as a usage error, write only the single line `Usage: frame [--format json|xml|csv] [--time <seconds>] [--track <n>] [--overwrite] <input> --output <path>` to standard error, and exit with exit code **2**. It must not return a structured error (§10), and must write nothing to standard output.

Argument interpretation rules (these fix, including the order of interpretation, the acceptance of both forms described in §2.1):

- Options that take a value (`--format` / `--time` / `--track` / `--output`) accept both the `--name value` and `--name=value` forms. When `=` is not used, the immediately following argument is consumed as the value of that option regardless of its content (even if it begins with `-`)
- `--overwrite` is a flag that takes no value. However, the `--overwrite=value` form is also accepted, and the value is ignored
- An empty value given in the `--name=` form is treated as a value having been given. An empty value for `--format` / `--time` / `--track` results in a usage error under items 3–5 below, but an empty value for `--output` does not result in a usage error; it instead fails at the later write stage (§2.4)
- An argument consisting of `-` alone is treated as a positional argument

1. There are no positional arguments, or there are two or more
2. `--output` is not specified, or a value-taking option is given no value (not in `=` form, and located at the end of the argument list so no following argument can be consumed)
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. The value of `--time` does not match the numeric grammar in §4.1
5. The value of `--track` cannot be read as a decimal integer, or is `0`
6. There is an argument beginning with `-` that is none of the known options (`--format` / `--time` / `--track` / `--output` / `--overwrite`, including their `=` forms) and has not been consumed as a value (therefore a file name beginning with `-` cannot be specified, except for `-` alone)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit Code | Standard Output | Standard Error |
|---|---|---|---|
| Success | 0 | The report in §8 | Nothing is written |
| Processing failure | 1 | Nothing is written | The structured error in §10 (a single line of JSON) |
| Argument syntax error | 2 | Nothing is written | The usage line |

### 2.4 Processing Order

To make it possible to determine which error is returned when multiple failures could occur, processing must be performed in the following order. An error at a given stage masks errors at any later stage.

1. Argument interpretation (usage error, §2.2)
2. Validation of argument values (if `--time` is negative, `invalid_argument` / `invalid_range`. §4.1)
3. Reading the entire input file (failure results in `io_error`. §10)
4. Checking whether the output path is identical to the input file (if identical, `io_error` / `output_is_input`). Identity is determined by matching strings normalized to absolute paths
5. Checking for the existence of the output file (if it exists and `--overwrite` is absent, `io_error` / `output_exists`)
6. Entry verification: container parsing and track selection (§3)
7. Keyframe selection (§4)
8. Acquisition of sample data (§3.4) and extraction of the configuration record (§3.5)
9. Decoding by the backend (§5)
10. Color conversion (§6) and writing the PNG to a temporary file (§7; the location and naming of the temporary file are given below)
11. Exit verification (§9). Verification is performed on the temporary file, and only if all checks are satisfied is the temporary file renamed to the output path

The temporary file must be created in the same directory as the output path (so that the rename is an atomic operation within the same filesystem). The implementation may decide the name of the temporary file, but it must not collide with an existing file, and must not be left behind regardless of how the process terminates.

If processing fails partway through, the output of that run must not appear at the output path. An existing file whose presence was confirmed at step 5 must not be modified in any way until the rename succeeds, and must remain with its original contents on failure (this holds regardless of whether `--overwrite` is present).

### 2.5 Determinism and Environment Independence

- For the same input file and the same arguments, the implementation must always return a byte-identical PNG and an identical report. The report must not include file paths, timestamps, or random values
- The pixels of the PNG do not depend on the backend selected (by the exact-match provision of backend contract specification §8). Only the `backend_id` field of the report may depend on the execution environment (the set of available backends)
- The input file is read in its entirety before processing

### 2.6 Telemetry

- This component is subject to OMVA telemetry recording. The tool name is `frame`, and the items recorded and the activation condition (the `OMVA_USAGE_LOG` environment variable) follow the common OMVA telemetry rules (not redefined in this specification). Only the tool name, version, success/failure, failure category, the names of options used, and the elapsed time are recorded; file paths and argument values are not recorded
---

## 3. Entry Verification: Container Parsing and Track Selection

### 3.1 General Parsing Rules

The box parsing rules (size interpretation, handling of ranges, "the first one" in case of duplicates) apply the probe contract specification §5.1 as-is. Format determination also follows the procedure of probe contract specification §3; input that is not ISO BMFF is unsupported_format / unsupported_format. If `moov` is not present at the top level, it is corrupt_file / missing_required_box.

### 3.2 Tables Read by This Component and Failure Propagation

Because the processing of this component depends on the sample's time, position, and configuration, reads that are specified in probe as "continue even on failure" become overall errors in this component. The propagation rules are specified in the table below (offsets are from the beginning of the box content; multi-byte integers are big-endian except for part of stsd).

| Read Target | Behavior on Failure |
|---|---|
| Parsing the box list (all hierarchy levels) | **Overall error** (truncated / invalid_header) |
| `mvhd` / `mdhd` / `hdlr` | **Overall error** (truncated). If mdhd's timescale is 0, it is invalid_header |
| `stsd` | **Overall error**. If the entry referenced by the selected sample (§3.5) cannot be read, it is truncated |
| `stts` / `ctts` / `stss` / `stsc` / `stsz` / `stco` / `co64` | **Overall error**. If the box itself is absent, it is missing_required_box (however, the absence of `ctts` and `stss` is legal, and the meaning in that case is specified in §4.2 / §4.3). If the declared entries do not fit within the box range, it is truncated |
| `elst` | **Overall error** (truncated). If the box is absent, it is treated as E = 0 as described in §4.2 |

How to read each table (only those not defined in probe contract specification §5.4 are defined here):

- **stts**: The u32 at offset 4 is the entry count. Each entry is (sample count u32, sample delta u32)
- **ctts**: The u32 at offset 4 is the entry count. Each entry is (sample count u32, offset u32). If the version (byte 0) is 1, the offset is interpreted as signed (i32). If the version is other than 0 / 1, it is invalid_header
- **stss**: The u32 at offset 4 is the entry count. Each entry is a sample number (u32, **1-based**)
- **stsc**: The u32 at offset 4 is the entry count. Each entry is (first_chunk u32, samples_per_chunk u32, sample_description_index u32). Chunk numbers are 1-based
- **stsz**: The u32 at offset 4 is the fixed sample size, and the u32 at offset 8 is the sample count. If the fixed size is 0, the sample count u32 values starting at offset 12 are the individual sizes
- **stco / co64**: The u32 at offset 4 is the entry count. Each entry is the chunk's absolute offset from the beginning of the file (u32 for stco, u64 for co64)
- **stsd**: Follows the reading method of probe contract specification §5.4 (entries begin with "size u32 + fourcc 4 bytes")

### 3.3 Track Selection

- The method for determining tracks subject to reporting is the same as probe contract specification §5.3, and among them, those whose codec_type is `video` are called **video tracks**. If there is not even one video track, it is unsupported_format / no_video_track
- `--track <n>` selects the n-th video track, in the order of appearance within the file (1-based). If n exceeds the number of video tracks, it is invalid_argument / track_out_of_range
- If the number of samples in the selected track is 0, it is corrupt_file / no_keyframe

### 3.4 Obtaining Sample Data

The byte range of sample i (0-based) must be determined from stsc / stco (or co64) / stsz using the following procedure:

1. The entries of stsc define chunk ranges: entry j applies to the group of chunks whose first_chunk is greater than or equal to the value of j and less than the first_chunk of the next entry (the last entry applies through the final chunk)
2. Counting samples from the beginning and assigning samples_per_chunk samples to each chunk, determine the chunk c to which sample i belongs and its order k (0-based) within that chunk
3. The file offset of sample i = stco[c] + (the sum of the sizes of the samples preceding i within chunk c). The sizes are obtained from stsz (fixed size or individual sizes)
4. The length of sample i = the size of i obtained from stsz. If this range does not fit within the file, it is corrupt_file / truncated

- The sample description index is determined by the sample_description_index (1-based) of the stsc entry that applies to the chunk to which sample i belongs. The configuration record in §3.5 is taken from the stsd entry that this index points to

### 3.5 Extracting the Configuration Record (avcC)

- If the fourcc of the stsd entry determined in §3.4 is not `avc1`, it is unsupported_format / unsupported_codec (`avc3` and the like are also out of scope in this version; see §13)
- The avcC box must be searched for among the sequence of child boxes starting at position **86 bytes** from the start of the video sample entry (the parsing rules for child boxes are the same as §3.1; the search range is within the entry's declared size). If avcC is not present, it is corrupt_file / missing_required_box
- How to read the contents of avcC (ISO/IEC 14496-15): byte 0 is configurationVersion, the low-order 2 bits of byte 4 are lengthSizeMinusOne, the low-order 5 bits of byte 5 are the number of SPS entries, followed by each SPS as "u16 length + body", then the following 1 byte is the number of PPS entries, followed by each PPS as "u16 length + body"
  - If configurationVersion is not 1, it is corrupt_file / invalid_header
  - If lengthSizeMinusOne is **2**, it is corrupt_file / invalid_header (a length of 3 is a reserved value and is not used). The NAL length size is lengthSizeMinusOne + 1
  - If the declared length exceeds the range of avcC, it is corrupt_file / truncated
  - If there are 0 SPS entries, it is corrupt_file / missing_required_box
- The extracted { sps, pps, nal_length_size } is passed to the backend as the config in backend contract specification §7.1
## 4. Time Model and Keyframe Selection

### 4.1 Interpretation of the Requested Time

- Grammar of the `--time` value: a string consisting of an integer part (1 to 12 decimal digits) followed by an optional fractional part (`.` + 1 to 18 decimal digits). Exponential notation is not permitted. A value with a leading `-` (a negative number) is read as matching the grammar, and is then treated as invalid_argument / invalid_range per §10. A value that does not match the grammar is a usage error (§2.2, item 4)
- The value must be interpreted as an **exact rational number**: letting A be the integer part and B be the digit string of the fractional part (k digits), the requested time is t = (A × 10^k + B) / 10^k seconds. Comparisons must not be performed via conversion to a floating-point number

### 4.2 Sample Presentation Time

Notation: ts = the mdhd timescale of the selected track (never 0; §3.2). For sample i:

- **dts_i**: decode time (an integer in timescale units). dts_0 = 0, dts_{i} = dts_{i−1} + (the delta of sample i in stts)
- **cto_i**: composition offset. 0 if ctts is absent. If present, the offset of sample i in ctts (signed in version 1)
- **raw_pts_i** = dts_i + cto_i
- **E (edit shift)**: if edts/elst is present, the media_time of the first entry whose media_time is 0 or greater. An entry with a negative media_time (an empty edit) must not be used in time calculations. If no such entry exists, and if elst is absent, E = 0. How elst is read (version and entry length) follows the probe contract specification §5.4. Note that in this version, entries other than the first non-empty entry are not used in time calculations (§13)
- **Presentation time** p_i = (raw_pts_i − E) / ts (seconds, an exact rational number)
- All of the above calculations must be performed using integer arithmetic; if a value does not fit within i64, it must be treated as corrupt_file / invalid_header. p_i may be negative

### 4.3 Definition of Keyframes

- If stss is present, only the samples indicated by its entries (sample numbers, 1-based) are keyframes. If an stss entry exceeds the sample count, it must be treated as corrupt_file / invalid_header. If stss has 0 entries, this must be treated as corrupt_file / no_keyframe, on the basis that no keyframe exists
- **If stss is absent, every sample is a keyframe** (per the semantics of ISO/IEC 14496-12)

### 4.4 Selection Rule

The selection for a requested time t must be uniquely determined by the following rule:

1. **Normal selection**: among the keyframes satisfying p_i ≤ t, the one with the largest p_i is selected. If multiple keyframes have an equal p_i, the one with the smallest sample number (index) is selected
2. **Before the beginning (clamping)**: if no keyframe satisfies p_i ≤ t (i.e., t is smaller than the presentation time of the first keyframe), the keyframe with the smallest p_i is selected (if tied, the one with the smallest index). This is not an error. The fact that clamping occurred must be observable through the report's actual_time differing from requested_time
3. **After the end**: if t is greater than the presentation time of the last keyframe, the last keyframe is selected by item 1 (no special handling is applied)

- Comparisons must be exact comparisons between the rational numbers of §4.1 / §4.2, performed as integer comparisons between (raw_pts_i − E) × 10^k and (A × 10^k + B) × ts (care must be taken with sign; i128 may be used for the calculation)
- Example of a boundary case (confirming the definition): when the presentation times of the keyframes are 0 / 2.0 / 4.0 seconds, t = 2.0 → the keyframe at 2.0 (an exact match selects that keyframe itself), t = 3.9 → 2.0, t = 4.0 → 4.0, t = 100 → 4.0. When the first keyframe is at 0.5 seconds, t = 0 → the keyframe at 0.5 (clamping per item 2)
## 5. Delegation of Decoding

- This component assembles a backend contract specification request, using only the single sample of the selected keyframe as the AU together with the config from §3.5, and passes it to the backend. The request's access_units must contain only that one element, and pts / dts must be passed as raw_pts_i / dts_i from §4.2 (in timescale units)
- Backend selection follows the rules of backend contract specification §5. This component does not intervene in the selection. The backend_id from the response is recorded in the report (§8)
- Requirement derivation and backend selection are executed by this component itself, by performing the procedures of backend contract specification §5.1 / §5.2 (executing the contract's procedure is not an "intervention" in selection within the meaning of the preceding bullet). If derivation fails, this component returns corrupt_file / invalid_bitstream, issued by this component under the backend contract (this error is not propagated from a backend, since backend selection has not yet occurred)
- If the selected keyframe is not an IDR AU (the sync sample in stss may be non-IDR), the v1 backend returns unsupported_format / non_idr_start_not_supported (backend contract specification 0.3, §7.7; a backend that is random_access_only returns inter_frame_not_supported instead). This component returns this error as-is (it must not perform a silent substitution such as replacing it with another keyframe)
- An error (category / code) returned by the backend is returned as-is as this component's error
- The response must contain exactly one frame. Whether it is 0 or 2 or more, this constitutes a conformance violation on the backend's part, and this component must fail as verification_failed / mismatch
- The frame's pixels (YUV 4:2:0, 8bit) and color are received in the form specified by backend contract specification §6.2
## 6. Color Conversion (YUV → RGB)

Based on the color information (matrix_coefficients, full_range) received from the backend, the decoded pixels must be converted to RGB (8 bits each) according to the following rules.

### 6.1 Determining the Matrix and Range

- If matrix_coefficients is **1**, BT.709 is used; if **5** or **6**, BT.601 is used. If the field is absent (VUI not present) or the value is **2** (unspecified), **BT.601** is used. For any other value (0, 4, 7, 8, etc.), this is treated as unsupported_format / unsupported_color_matrix
- If full_range is true, the full-range formulas are used; if false (including when VUI is absent), the limited-range formulas are used

### 6.2 Chroma Correspondence

- The chroma corresponding to pixel (x, y) (0-indexed) is U[(y >> 1)][(x >> 1)] and V[(y >> 1)][(x >> 1)] (no interpolation is performed. Chroma sample location information (chroma_sample_loc_type) is not used in this version; see §13)

### 6.3 Conversion Formulas

Notation: Y is the luma of the pixel in question; U / V are the chroma from §6.2; Uc = U − 128; Vc = V − 128; Y16 = Y − 16. clip(v) = 0 (when v < 0), 255 (when v > 255), otherwise v. `>>` is an arithmetic right shift (rounding toward negative infinity for negative numbers). All computations must be performed using signed integers.

- **BT.601, Limited Range**: R = clip((298×Y16 + 409×Vc + 128) >> 8), G = clip((298×Y16 − 100×Uc − 208×Vc + 128) >> 8), B = clip((298×Y16 + 516×Uc + 128) >> 8)
- **BT.709, Limited Range**: R = clip((298×Y16 + 459×Vc + 128) >> 8), G = clip((298×Y16 − 55×Uc − 136×Vc + 128) >> 8), B = clip((298×Y16 + 541×Uc + 128) >> 8)
- **BT.601, Full Range**: R = clip((256×Y + 359×Vc + 128) >> 8), G = clip((256×Y − 88×Uc − 183×Vc + 128) >> 8), B = clip((256×Y + 454×Uc + 128) >> 8)
- **BT.709, Full Range**: R = clip((256×Y + 403×Vc + 128) >> 8), G = clip((256×Y − 48×Uc − 120×Vc + 128) >> 8), B = clip((256×Y + 475×Uc + 128) >> 8)

- The stride of each plane is as defined in the backend contract specification §6.2, and the conversion must read data respecting the stride (no assumption of row packing may be made)
- Relationship to difference verification (§11): the target of cross-checking against ffmpeg is **exact agreement of the decoded pixels (YUV planes)**; the RGB values of the PNG are governed by the conversion formulas in this section, which are authoritative. Pixel-level agreement with ffmpeg's PNG output is not made a conformance condition (because ffmpeg's chroma upsampling method is not fixed as a specification)
## 7. PNG Output Format

The PNG to be written out must be fixed to the following form (for byte-level determinism):

- Signature: 8 bytes `137 80 78 71 13 10 26 10`
- The chunks must be **exactly one each of IHDR, IDAT, and IEND, in that order**, with no ancillary chunks attached. Each chunk consists of "length (u32 big-endian) + type (4 bytes) + data + CRC (u32)". The CRC is the CRC-32 of the PNG specification (computed over type + data)
- **IHDR** (13 bytes): width (u32), height (u32), bit depth = 8, color type = 2 (truecolor RGB), compression = 0, filter = 0, interlace = 0. width / height must match the display dimensions of the decoded frame
- **Image data**: scanlines are ordered top to bottom. Each scanline consists of "filter byte 0x00 (filter type None) + width × 3 bytes of RGB"
- **IDAT**: a single zlib stream (RFC 1950) is used as-is for the data:
  - The zlib header is `0x78 0x01`
  - The DEFLATE portion consists **only of stored blocks (BTYPE = 00 per RFC 1951)**. Each block consists of: a header byte (0x01 if the final block, otherwise 0x00), LEN (u16 little-endian, 65535 or less), NLEN (one's complement of LEN, u16 little-endian), and LEN bytes of raw data. Division into blocks is done solely by cutting the data from the start into chunks of at most 65535 bytes each
  - At the end, place the Adler-32 (as defined by RFC 1950; u32 big-endian) of the entire uncompressed data
- **IEND**: the data is empty

Not using compression (such as DEFLATE's Huffman coding) in this version is a deliberate decision prioritizing determinism and implementability (no external crates). Improving file size is Open Question 1 in §13.
## 8. Report

On success, a report with the following fields is returned to standard output. The output order of the fields is fixed to the order of this table. Fields whose values cannot be obtained are omitted (null is not returned). In this component, since the occurrence condition for all fields is "always", omission never occurs.

| Field | Type | Occurrence Condition | How the Value Is Determined |
|---|---|---|---|
| track_index | Integer (0 or greater) | Always | The index within streams in the report of probe contract specification §5.3, for the selected video track |
| codec_name | String | Always | Always `h264` (otherwise it becomes an error) |
| backend_id | String | Always | The backend_id returned in the response of backend contract specification §6.2 |
| requested_time | Number (0 or greater) | Always | The requested time actually used (0 if omitted). Notation is given in §8.1 |
| actual_time | Number | Always | The presentation time p_i of the selected keyframe. Notation is given in §8.1 |
| sample_index | Integer (0 or greater) | Always | The index (0-based) within the track of the selected sample |
| width | Integer (1 or greater) | Always | The width of the PNG (the display dimension of the frame) |
| height | Integer (1 or greater) | Always | The height of the PNG |
| output_size | Integer (0 or greater) | Always | The byte size of the written-out PNG file |

- The difference between requested_time and actual_time is precisely the magnitude of the snap to the keyframe (§4.4). Always outputting both is the contract for "not silently shifting"

### 8.1 Representation per Format and Numeric Notation

- **JSON**: The structure is `{"frame": {...}}`. Indentation is 2 spaces, and a trailing newline (LF) is appended. The string escaping rules are the same as JSON in probe contract specification §8.3
- **XML**: `<?xml version="1.0" encoding="UTF-8"?>` is output on the first line; the root element is `omva`, under which a single `<frame .../>` element is placed. All fields are represented as attributes, and the attribute order follows the order of the table. The escaping rules are the same as XML in probe contract specification §8.3
- **CSV**: No header row is attached. The row is a single line, with column order `frame, track_index, codec_name, backend_id, requested_time, actual_time, sample_index, width, height, output_size` (10 columns including the leading `frame`). The quoting rules are the same as CSV in probe contract specification §8.3
- **Notation of Times**: requested_time / actual_time are always output fixed to 6 decimal places (e.g., `2.000000`, `0.500000`). Digits of the internal value (rational number) beyond the 6th decimal place are rounded at display time
## 9. Exit Verification

After writing the PNG to the temporary file (§2.4, step 10), before returning success, the following must all be confirmed for the temporary file:

1. The temporary file must be read back and parsed as the format defined in §7 of this specification (including the signature, CRC, and zlib Adler-32)
2. The width / height in the IHDR must match the display dimensions of the decoded frame
3. The RGB pixels read back must match, byte-for-byte, the RGB obtained from the conversion in §6

- If any of these is not satisfied, the temporary file must be deleted and verification_failed / mismatch must be returned. Nothing is written to the output path, and even if an existing file was confirmed to exist in §2.4 step 5, its contents are not changed
- If all are satisfied, the temporary file must be renamed to the output path (replacing the existing file if `--overwrite` is specified). A failure of the rename is treated as io_error / write_failed
- This verification is self-verification (the first layer of verification). Specification verification and diff verification are handled by the conformance tests in §11
## 10. Error Classification

On failure, standard error returns a single line of JSON (with a trailing newline) in the following form (always JSON, regardless of the value of --format):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable description>"}}
```

- What is included in the contract is **category, code, and exit code**. The wording of message is not included in the contract
- The categories and codes of the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.1**. Per §6 of that document, this section is in two parts: (1) the codes this specification references from the Registry, together with the conditions under which they occur in frame, and (2) the codes this specification newly defines in the Registry

**1. Codes referenced from the Registry.** The categories and codes returned by frame are limited to the following (OMVA Error Taxonomy Registry 0.1, §4.1, §4.3, §4.4, §4.5, §4.6). The condition of occurrence for each code is defined below in terms of frame's own processing. The separation of write failures into `write_failed` follows Decision D3 of the Registry

| category | code | Condition of Occurrence |
|---|---|---|
| io_error | file_not_found | The input path does not exist, and reading fails with "does not exist" |
| io_error | io_error | Any other input/output failure (input read failure, a directory specified as input, etc. Write failures are not included) |
| io_error | write_failed | Failure to write to the temporary file, or failure of the rename after exit verification succeeds (§2.4 step 10, §9) |
| io_error | output_is_input | The output path is identical to the input file (§2.4 step 4) |
| io_error | output_exists | The output file exists and `--overwrite` is not given (§2.4 step 5) |
| unsupported_format | unsupported_format | The input is not ISO BMFF (per the determination in Probe Contract Specification §3) |
| unsupported_format | no_video_track | There is no video track at all |
| unsupported_format | unsupported_codec | The fourcc of the stsd entry referenced by the selected sample is not `avc1` (§3.5) |
| unsupported_format | unsupported_color_matrix | A matrix_coefficients value not supported by color conversion is specified (§6.1) |
| corrupt_file | truncated | A box, table, sample range, or avcC exceeds its bounds (§3.1 / §3.2 / §3.4 / §3.5) |
| corrupt_file | invalid_header | The box size is less than the header size, mdhd's timescale is 0, ctts's version is other than 0 / 1, an stss entry exceeds the sample count, avcC's configurationVersion is not 1, avcC's lengthSizeMinusOne is 2, or time computation exceeds i64 (§3.2 / §3.5 / §4.2 / §4.3) |
| corrupt_file | missing_required_box | `moov` is absent, a required table from §3.2 is absent, avcC is absent, or avcC has 0 SPS entries (§3.1 / §3.2 / §3.5) |
| corrupt_file | no_keyframe | The sample count of the selected track is 0, or stss has 0 entries (§3.3 / §4.3) |
| invalid_argument | invalid_range | The value of `--time` is negative (§4.1) |
| invalid_argument | track_out_of_range | `--track` exceeds the number of video tracks (§3.3) |
| verification_failed | mismatch | A mismatch in exit verification (§9), or the backend's response frame count is not 1 (§5) |

- Note (normative): in addition to the codes listed above, the codes propagated unaltered from the backend (all codes in Backend Contract Specification §9) are also returned

**2. Codes newly defined in this specification.** Of the codes listed above, `no_video_track` and `unsupported_color_matrix` (OMVA Error Taxonomy Registry 0.1, §4.3) and `no_keyframe` (§4.4) are introduced by this specification, with frame as the introducing component, and are registered accordingly in the OMVA Error Taxonomy Registry 0.1. All other codes in the table above are references to codes already defined in the Registry. This specification defines no codes beyond these three

Conformance note: the current reference implementation writes the PNG to a temporary (`.part`) file, runs exit verification against that temporary file, and only then renames it onto the output path; it returns write failures as `write_failed`. The implementation conforms to the provisions of this specification.
## 11. Conformance Testing (Verifiability)

Conformance is judged by whether each provision can be tested according to the following correspondence table. Meaning of the Method column: "fixture match" = exact match against expected output for a fixed input; "definition-based" = confirmation with small inputs for which the expected value can be hand-calculated from the definition; "reproduction" = confirmation of the category, code, and exit code for broken inputs or conditions.

| Provision | Verification Viewpoint | Method |
|---|---|---|
| §2.2 usage errors | For each of the 6 conditions, exit code 2, only a single usage line, and no structured error | Reproduction |
| §2.4 Processing order | When input absence and output existence overlap, io_error (input side) must be returned. When the output is identical to the input, output_is_input must precede other parsing errors | Reproduction |
| §2.5 Determinism | Running the same input twice, the PNG and the report must match byte-for-byte | Fixture match |
| §3.3 Track selection | For an input with 2 video tracks, --track 2 must select the latter. Out of range → track_out_of_range. No video track → no_video_track | Definition-based, Reproduction |
| §3.4 Sample retrieval | For an input with multiple chunks and variable sample sizes, the byte sequence of the selected sample matches the manifest (expected byte sequence) | Definition-based |
| §3.5 avcC | No avcC → missing_required_box. lengthSizeMinusOne = 2 → invalid_header. fourcc other than avc1 → unsupported_codec | Reproduction |
| §4.4 Selection rule | The boundary examples in §4.4 (exact match / within interval / before the start / after the end) must select the sample as defined. For an input without stss, all samples become candidates. For keyframes with equal display times, the one with the smaller index must be selected | Definition-based |
| §4.2 Time calculation | For an input with ctts (version 0 / 1) and elst (an entry with a positive media_time), actual_time must be the rational number defined | Definition-based |
| §5 Decoding delegation | For an input whose stss sync sample is non-IDR → non_idr_start_not_supported must propagate. Backend errors must be returned without altering category / code | Reproduction |
| §6 Color conversion | For a single-color YUV frame (with known Y / U / V values), RGB must match hand calculation of the formula in §6.3 for all 4 combinations of 601 / 709 × limited / full range. For an input where matrix is unspecified (VUI absent), 601 must be used | Definition-based |
| §7 PNG format | The PNG of a small frame (e.g., 2×2) must exactly match the golden byte sequence. CRC and Adler-32 must be verifiable | Fixture match |
| §9 Exit verification | For an implementation with a seeded defect in the write path (e.g., flipping one byte after conversion), exit verification must return mismatch, no file must remain at the output path, and an existing file must remain unchanged in its original content | Reproduction (seeded-defect) |
| §10 Errors | For all codes, the occurrence conditions must be as defined (including output_exists, output_is_input, invalid_range) | Reproduction |

- **Differential verification (transition period only)**: For decoded pixels (YUV), frame-by-frame comparison is made against ffmpeg's raw pixel output, and **exact pixel match** is the pass criterion (since H.264 decoding is deterministic). For PNG, as noted in §6.3, pixel match with ffmpeg's PNG is not made a conformance condition
- **Seeded-defect (defect seeding)**: When an intentional defect is seeded into the implementation (e.g., selecting the keyframe "at or after" the specified time instead of "at or before" it, unconditionally using BT.709, or substituting a backend that omits deblocking), it must be confirmed that the above tests detect it and fail. A test that cannot detect it is considered insufficient as a test (VDC discipline, Overall Design §6)
## 12. Versioning Policy

- The version of this specification is expressed as `major.minor` (this document is 0.2-draft)
- **Changes that increment the minor version**: changes that do not break existing users, such as adding report fields, adding error codes, or adding supported inputs (e.g., avc3 support)
- **Changes that increment the major version**: changes to the meaning or definition of existing fields, changes to the keyframe selection rule, changes to the color conversion formula, changes to the PNG format (including the introduction of compression), changes to the CSV column order
- State transitions: draft (drafting, unpublished) → published (published; subsequent changes follow the change management above) → superseded (replaced by a new version). While in draft, the specification may change without notice, but changes are recorded in the change history at the end of this document
- Correspondence with reference implementation versions: at the time of publication, a correspondence table of "specification (version) ⇔ corresponding reference implementation version" must be attached to this document
## 13. Open Questions

- **Introduction of PNG Compression**: This version uses only stored blocks, and is inferior to ffmpeg in the size axis (§1). Fixing the fixed-Huffman DEFLATE code table and block partitioning as part of the specification is expected to enable compression while preserving determinism; this will be considered in a future version
- **Chroma Upsampling**: This version uses nearest-neighbor / top-left correspondence (§6.2) and does not use chroma_sample_loc_type. Interpolation (e.g., bilinear) and reflection of position information, together with the pixel cross-check criteria, will be considered in a future version
- **Interlaced Material**: Since the v1 backend has interlaced = false, input with frame_mbs_only_flag = 0 results in interlaced_not_supported. This will be addressed together with backend-side support
- **Support for avc3**: avc3, which carries its configuration in-band, could be supported by additionally defining a method for extracting config (obtaining SPS / PPS from the first IDR AU). This will be considered once there is a track record
- **Batch Extraction of Multiple Times**: This version extracts only a single frame per invocation. A format for processing multiple times within a single process (including arraying the report) will be considered together with the design of the planning layer
- **Addition of Output Formats**: Formats other than PNG (e.g., JPEG) presuppose an encoding backend contract, and are therefore out of scope for this specification and deferred to a future version
- **Full Application of elst**: This version uses only the media_time of the first non-empty entry (§4.2). A complete time-mapping definition for edits spanning multiple entries (such as interval swapping) will be defined in a future version
- **Finalization of the Component Name `frame`**: The component name will be finalized together with the finalization of the official OMVA name (an open question in Overall Design §10)
## Change History

- 0.2-draft (2026-12-24): no provision changed, but the reference implementation now keeps to §2.4: the temporary file does not collide with an existing file. Until now it was always called like the output with `.part` behind it, and a file of the user with this name was overwritten
- 0.2-draft correction (2026-12-23): §1 states that the references to the probe contract specification mean its version 0.2, whose container parsing this component still follows. An input that is not a regular file is io_error instead of waiting for ever. No other provision changed
- 0.2-draft (2026-12-18): Follow-up to backend contract specification 0.3 (inter-frame decoding). The error for a selected keyframe that is not an IDR AU, which this component propagates unaltered from the backend, is now `non_idr_start_not_supported` (registered in OMVA Error Taxonomy Registry 0.2) instead of `inter_frame_not_supported`, because the v1 backend is no longer random_access_only. §5 and the §11 conformance row were updated accordingly. The codes defined by this specification, the report, and the selection rule are unchanged; this component still passes a single keyframe AU to the backend
- 0.2-draft (2026-12-09): §5 gains a clarifying bullet (review finding #19): requirement derivation and backend selection are executed by this component itself, performing the procedures of backend contract specification §5.1 / §5.2, and a derivation failure returns corrupt_file / invalid_bitstream issued by this component under the backend contract (not propagated from a backend). No behavior, code, or category changed
- 0.2-draft (2026-12-09): §10 restructured into the Registry §6 two-part form (part 1: referenced codes with their occurrence conditions; part 2: the three codes this specification introduces — no_video_track, unsupported_color_matrix, no_keyframe). Registry name unified to "OMVA Error Taxonomy Registry". The stale "Deviation from the current reference implementation" paragraph in §10 is removed and replaced with a conformance note: the reference implementation already writes via a temporary (.part) file with exit verification before rename and returns write failures as write_failed, so the previously recorded deviation no longer exists. No code, category, or occurrence condition changed. This completes the Registry §7 migration for this specification.

- 0.2-draft (2026-12-07): Addressed Fable review findings and migrated to the OMVA Error Classification Registry (0.1). Corrected the number of CSV columns to 10, matching the enumeration (Finding #20). Specified the argument interpretation rules in §2.2 (acceptance of the `=` form, the order in which values are consumed, acceptance of `--overwrite=value`, handling of an empty value for `--output=`, and handling of a bare `-`), and revised Item 6 so that it does not contradict §2.1 (Finding #26). Unified the handling of the output file on verification failure into a temporary-file approach (write → verify → rename), resolving the self-contradiction between the exception wording in §2.4 and the unconditional deletion in §9 (Finding #4). Also specified in §2.4 a check step for a negative `--time` value, and separated the write failure in §10 from `io_error` into `write_failed` (Registry Decision D3)
- 0.1-draft (2026-12-07): Initial version. As the first consuming component built on top of the backend contract specification, this version defines the invocation form and usage errors, the processing order, container parsing and sample acquisition (position determination via `stsc` / `stco` / `stsz`, `avcC` extraction), the time model based on rational numbers and the keyframe selection rules (exact match, clamping before the start, and the definition of boundaries including after the end), the integer formulas for color conversion (601 / 709 × limited / full range), the PNG format fixed to uncompressed storage, the report, exit verification, and error classification
