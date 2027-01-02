# OMVA Video Decode Backend Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA Video Decode Backend Contract Specification |
| Version | 0.21-draft (2027-01-02) |
| Status | **Draft, unpublished**. The first contract specification for the decode infrastructure, based on Overall Design v0.3 §5 (Codec and Backend Policy) and §8 (OMVA as a Standard) |
| Reference implementation | `src/h264.rs` with the modules it names (backend_id `omva-cpu-h264`): a pure Rust, CPU backend conforming to the v1 conformance profile in §12, `src/hevc/` (`omva-cpu-hevc`, §12.1), `src/av1/` (`omva-cpu-av1`, §12.2), `src/vp9/` (`omva-cpu-vp9`, §12.3), `src/vp8/` (`omva-cpu-vp8`, §12.4) and `src/mpeg2/` (`omva-cpu-mpeg2`, §12.5). `src/video.rs` is the interface that the components call |
| Primary standard references | ITU-T H.264 / ISO/IEC 14496-10 (H.264 encoding/decoding process), ISO/IEC 14496-15 (avcC / AVCDecoderConfigurationRecord and NAL length format), ISO/IEC 14496-12 (ISO BMFF; container-side reading is specified by the probe contract specification §5) |
## 1. Positioning of this Specification

- This specification defines the **invocation contract** between OMVA components (the requesting side) and video decoder implementations (backends). The contract covers: what is accepted (the request), what is returned (the response), how failure occurs (errors), and how a backend is selected. The decoding algorithm itself is defined by the H.264 primary standard and is not redefined by this specification
- This contract is not an inter-process protocol. A backend is an implementation module linked into the component binary, and data is passed as in-memory byte strings (Overall Design §3-1, "library calls are authoritative"). Forms that launch a process, or that pass data via files or the network, are out of scope for this contract
- **All backends are written for OMVA** (owner's decision, 2026-12-25; Overall Design §5). Existing codec libraries, **those of the ffmpeg / libav family above all, must not be incorporated as a backend.** This is a mandatory condition for conformance. The kinds `os` and `hw` of §4 stay in the vocabulary for a backend that may be added later and is then chosen explicitly
- Backends must be replaceable. A requesting component must depend only on the requests, responses, and errors defined in this specification, and must not depend on the internal specifics of a particular backend (such as the API shape of an OS framework)
- The contract includes a two-tier structure: if a fast path such as hardware is available, it is used; otherwise, it falls back to a CPU path. In an environment where no fallback destination exists, the result is not "it does not work," but rather a structured error determined by the selection rules (§5)
- The axis on which this contract surpasses an ffmpeg equivalent is the very existence of the contract and its verifiability: prior declaration and cross-check of capabilities (eliminating silent degradation), the requirement of exact pixel match (§8), classified structured errors (§9), and backend replaceability
- Normative expressions: provisions written in this specification as "**must**" or "**must not**" are mandatory conditions for conformance. "**is returned**" and "**is omitted**" define the observable behavior of a conforming implementation. Passages written as "Currently, ..." are informative and not normative
- The ultimate basis of "correctness" is the pixels defined by the decoding process of the H.264 primary standard, not the output of any particular existing implementation (including ffmpeg). Cross-checking against existing implementations is merely differential verification during the migration period (§11)
## 2. Terminology

| Term | Definition |
|---|---|
| Component (requesting side) | An OMVA execution-layer component that invokes a backend (e.g., a frame extraction component). The CLI interface and reports are specified by each component's contract specification |
| Backend | A video decoder implementation conforming to this contract. It is linked into the component binary |
| Access unit (AU) | Encoded data for one picture. It corresponds to one sample in the input container (MP4/MOV). The internal structure of the byte string is given in §7.2 |
| Configuration record (config) | The set of parameters required prior to decoding of the codec. For H.264, this is the SPS / PPS byte strings and the NAL length size (§7.1) |
| Capability declaration | A prior declaration of the codecs, profiles, formats, etc. that a backend supports (§4). For the declared range, exact match as defined in §8 must be guaranteed |
| IDR access unit | An AU in which all slices of the picture are IDR slices (H.264 nal_unit_type = 5). Non-slice NAL units such as SPS / PPS / SEI / AUD may also be present |
| Frame | The decoded pixels of one picture together with accompanying information (§6.2). This refers to the pixels of the display region (after frame cropping is applied) |
## 3. Invocation Model

- A request has two forms. In the **batch form**, a component passes the entire configuration record and sequence of AUs in a single request, and the backend returns the entire sequence of decoded frames, or only the last one if the component asks for that (`last_only`, §6.1). In the **sequential form** (§6.3), the AUs are handed over and the frames returned one after the other, so that the memory in use does not grow with the length of the request. The two forms differ in when a frame is handed over, not in what it contains
- A request is **all-or-nothing**: if an error occurs during processing of a request, the backend must not return any frames and must return a structured error as defined in §9. A partial frame sequence must not be returned as a success. In the sequential form, the component has part of this duty (§6.3)
- A backend must not access files, the network, environment variables, or the current time. The only input is the byte strings and values contained in the request
- A backend must be independent per request: processing of one request must not affect the result of another request. The ability to process multiple requests concurrently (concurrency safety) is required as a precondition for parallel execution on the component side. A backend must not hold mutable state that persists across requests
- A backend must not launch external processes. An OS-platform backend's invocation of an OS framework does not constitute the launching of an external process
## 4. Capability Declaration

A backend must declare the following items for each codec. The declaration must be retrievable as a value, and for each request, a component must cross-check this declaration against the selection rules of §5.

| Item | Type | Meaning |
|---|---|---|
| backend_id | String | Uniquely identifies the backend. Consists only of lowercase ASCII alphanumerics and hyphens (`-`). Example: `omva-cpu-h264`, `videotoolbox` |
| kind | Enumeration | One of `cpu` (in-house CPU decoding implementation) / `os` (delegation to an OS platform) / `hw` (hardware decoding) |
| codec | String | Name of the supported codec. Uses the same vocabulary as the codec_name mapping in probe contract specification §5.6. `h264`, `hevc`, `av1`, `vp9`, `vp8` and `mpeg2video` are defined in this version. §7 is about H.264. §7.8 says what is different for HEVC, §7.9 for AV1 and VP9, §7.10 for VP8 and §7.11 for MPEG-2 |
| profiles | Sequence of integers | Sequence of supported H.264 profile_idc values (e.g., 66 = Baseline, 77 = Main, 100 = High) |
| chroma_formats | Sequence of integers | Sequence of supported chroma_format_idc values (0 = monochrome, 1 = 4:2:0, 2 = 4:2:2, 3 = 4:4:4). 4:4:0 of VP9 has no number there |
| bit_depths | Sequence of integers | Sequence of supported bit depths. Applies to both luma and chroma (§7.3) |
| max_width / max_height | Integer | Upper bound (px) of decodable encoded frame dimensions (before cropping, per the formula in §7.3) |
| interlaced | Boolean | Whether streams with frame_mbs_only_flag = 0 (including field pictures and MBAFF) are supported |
| random_access_only | Boolean | If true, this backend accepts only IDR AUs (§7.4). If false, this backend decodes inter-predicted pictures (P / B slices) as specified in §7.7 |

- A backend declaring H.264 must support CAVLC decoding. A backend whose profiles includes 77 (Main) or 100 (High) must also support CABAC decoding. This is not a declaration item but a conformance condition for declaring H.264
- A backend must not implicitly support an item not present in its capability declaration. For input outside the declaration, it is correct behavior for the rules of §5 to produce an error; a backend must not silently fall back to a lower-precision path or otherwise degrade behavior
- In this version, a capability declaration must not declare a chroma_format or bit_depth that the response model of §6.2 cannot represent: chroma_formats must contain only values from 0 to 3, and bit_depths must contain only 8 unless the backend rounds to 8 bits (§7.8). A declaration containing other values is a conformance violation by the declaring backend; it is not an input error, and no §9 code applies
## 5. Backend Selection Rules

### 5.1 Derivation of Requesting-Side Requirements

This derivation is performed by the component (the requesting side), as part of this contract, before backend selection (§5.2) is evaluated and before decoding begins.

The component determines the requirements as follows:

1. The component takes the first AU of the request and extracts the RBSP of its first VCL NAL unit (emulation-prevention byte removal per the H.264 standard). From this RBSP the component parses the slice header fields first_mb_in_slice, slice_type, and pic_parameter_set_id (unsigned Exp-Golomb), in that order, parsing no further than needed.
2. The component resolves pic_parameter_set_id to the PPS so identified in the configuration record, and resolves that PPS's sps_id to the SPS so identified in the configuration record. The SPS so resolved is the SPS referenced by the picture of the first AU. When the configuration record holds multiple SPS, only the SPS so resolved plays a role in derivation; unreferenced SPS play no role.
3. From the referenced SPS, the component parses the fields listed in §7.3 (profile_idc, chroma_format_idc, bit depth (luma / chroma), encoded frame dimensions, frame_mbs_only_flag, and cropping), per the SPS syntax parsing procedure of §7.3.

From the above, the component derives the following requirements: the codec (the request's codec value itself), profile_idc, chroma_format_idc, bit depth (luma / chroma), encoded frame dimensions, and whether interlaced is required (frame_mbs_only_flag).

- Judgment is made based on profile_idc alone; constraint flags (constraint_set*_flag) do not relax the requirement

The component additionally determines, for every AU of the request, whether it is an IDR AU, by the IDR determination of §7.4 (examination of the NAL header and slice header only; no decoding is performed). From this the component derives one further requirement: whether the request contains any AU that is not an IDR AU.

- Requirement derivation must be performed before decoding begins, and the dimension upper-bound check must also be performed before allocation (this prevents unbounded allocation based on untrusted header values).

If derivation cannot be completed — the first AU contains no VCL NAL unit, the slice header cannot be parsed, the PPS or SPS identified above is absent from the configuration record, the SPS syntax violates the H.264 specification (§7.3), or the IDR determination for some AU cannot be made because the bitstream is too corrupted (§7.4) — the component returns corrupt_file / invalid_bitstream. This is determined, and the error is returned, before backend selection (§5.2) is evaluated.

Backend selection (§5.2) based on the requirements derived above is likewise performed by the component. The unsupported_* errors of §5.2 are issued by the component. Errors arising during decoding are issued by the selected backend.

### 5.2 Candidate Narrowing and Error Determination

A candidate is a backend whose capability declaration covers all of the requirements derived in §5.1. If there are no candidates, the error to be returned is determined by the component by the following staged narrowing (this provision exists to make the determination deterministic; it checks, in order from the top, whether there exists a backend that can be narrowed down to that stage). All errors of this section are issued by the component; errors arising during decoding are issued by the selected backend (§5.1, §5.4).

| Stage | Condition | Error (§9) |
|---|---|---|
| 1 | No backend declares the codec | unsupported_format / unsupported_codec |
| 2 | No backend covers profile_idc | unsupported_format / unsupported_profile |
| 3 | No backend covers chroma_format_idc | unsupported_format / unsupported_chroma_format |
| 4 | No backend covers the bit depth | unsupported_format / unsupported_bit_depth |
| 5 | No backend covers the dimension upper bound | unsupported_format / dimensions_exceeded |
| 6 | No backend covers the interlaced requirement | unsupported_format / interlaced_not_supported |
| 7 | Every backend that covers the requirements of stages 1-6 is random_access_only, and the request contains an AU that is not an IDR AU | unsupported_format / inter_frame_not_supported |

### 5.3 Priority Order

If there are multiple candidates, the selection must be uniquely determined as follows:

1. Priority order of kind: `hw` → `os` → `cpu` (the fast path is prioritized, and CPU is the final tier; this is the contractual substance of the two-tier structure)
2. Within the same kind, the one with the smaller backend_id in byte order (lexicographic order) is selected

- Selection must be performed for each request, and the selected backend_id must be included in the response (§6.2). The component must record it in its own report (observability)
- Selection must be performed only once, at the start of the request. **Backends must not be silently switched to another one partway through processing.** If the selected backend returns an unsupported_* class error for input within the range of its capability declaration, this is a conformance violation by that backend, and the component must surface the error as-is (it must not be hidden by switching)

### 5.4 Mid-Request Requirement Changes

If an in-band SPS (§7.5) is activated partway through a request, the selected backend derives the requirements of the new SPS by the procedure of §5.1 / §7.3 (applied to the new SPS in place of the SPS referenced by the first AU). If any of these requirements exceed the backend's own capability declaration, the backend applies, against its own declaration only, the same order of checks as the stages of §5.2 (stages 1 through 7, in order), and returns the code of the first stage whose requirement its declaration does not cover. This error is issued by the selected backend: it detects the excess at activation time, during decoding, and needs no knowledge of the capability declarations of other backends, nor does it evaluate them. The response remains all-or-nothing, and preceding frames are not returned either (§3).
## 6. Requests and Response Data Model

### 6.1 Request

| Field | Type | Required | Meaning |
|---|---|---|---|
| codec | string | Required | The codec name: `h264`, `hevc`, `av1`, `vp9`, `vp8` or `mpeg2video` |
| config | Structure in §7.1 | Required | The configuration record |
| access_units | Array | Required | Each element is { data: byte string, pts: i64, dts: i64 }. There must be one or more elements. Each AU must be arranged in decoding order |
| timescale | u32 | Required | The unit of pts / dts (ticks per second). It must be 1 or greater |
| deadline_ms | u64 | Optional | The permitted elapsed time (in milliseconds) from the start of the request. Unlimited if omitted. The meaning is given in §10 |
| last_only | boolean | Optional | If true, only the frame of the last AU is returned (§6.2). false if omitted |

- pts / dts are values that a backend must not interpret or convert; they are used only for passing through to the frame (§6.2). Reordering (sorting into display order) is the backend's responsibility
- last_only is for a component that needs a single picture and has to pass the AUs in front of it because the picture refers to them. It changes what is returned, not what is decoded: every AU of the request is processed as without it, and a request fails exactly when it fails without it, with the same error. A backend does not need to produce the frames that are not returned, so that they take up neither time nor memory
- A structural defect (an empty access_units, a timescale of 0, a missing required element of config, etc.) is treated as invalid_argument / invalid_request (§9). Problems with the contents of the byte string are governed by the provisions of §7
- Order of validation: structural validation of the request (invalid_request) must be performed prior to evaluation of the selection rules of §5. For a request with a structural defect, invalid_request is returned without evaluating the selection rules. A codec value that is undefined in this specification is not a structural defect; it is treated as unsupported_codec (OMVA Error Taxonomy Registry (0.1), Decision D5)

### 6.2 Response

The response is { backend_id: string, frames: array of frames }. Each frame has the following fields:

| Field | Type | Meaning |
|---|---|---|
| source_index | u32 | The position (0-indexed) within the request's access_units of the AU that produced this picture |
| pts | i64 | The pts of that AU, returned unchanged (not converted) |
| random_access | boolean | Whether that picture is an IDR picture |
| width / height | u32 | The display dimensions (after frame cropping is applied, by the formula in §7.3) (px) |
| pixel_format | string | `yuv420p8`, `yuv422p8`, `yuv444p8` or `yuv440p8`: three planes with 8 bits, and one sample of each colour for 2 × 2, 2 × 1, 1 × 1 or 1 × 2 samples of luma (across × down) |
| planes | Array of 3 elements | In the order Y / U / V, or G / B / R if matrix_coefficients is 0. Each element is { data: byte string, stride: u32 }. The dimensions of Y are width × height, and the dimensions of U / V are ceil(width/a) × ceil(height/d), with a × d samples of luma for one of colour (pixel_format). The length of data must be stride × plane height, and stride must be greater than or equal to the plane width |
| color | Object | Color information obtained from the SPS VUI. { colour_primaries: u8 (optional), transfer_characteristics: u8 (optional), matrix_coefficients: u8 (optional), full_range: boolean, chroma_location: u8 (optional; chroma_sample_loc_type of the first field) }. If there is no VUI, or the corresponding parameter is absent, that field is omitted, and full_range is false |
| sample_aspect | Two u16, optional | The width and the height of a sample, from the VUI (aspect_ratio_idc, or sar_width and sar_height). Omitted if the VUI does not state it, or states 0 for one of them |
| is_interlaced | boolean | Whether the odd lines can be from another moment than the even ones. Always false for backends with interlaced = false |

- frames must be arranged in **display order** (ascending order of pts). Frames with equal pts must be ordered by ascending source_index
- All pictures produced by the AUs included in the request must be included in the response. There must be no frame that is retained internally and not emitted by the end of the request (because this is a batch form, flushing occurs simultaneously with request completion)
- With last_only = true, frames must instead contain exactly one frame: that of the last AU of the request in decoding order. All its fields, source_index and the pixels included, must be those of the frame that the response without last_only contains for this AU
- The pixel values themselves are the subject of the exact match in §8, and are passed only in the form of pixel_format and planes. Color conversion (such as conversion to RGB) is not the backend's job; it is performed by the consuming component using color

### 6.3 Sequential Form

The sequential form is for a component that examines the frames one after the other and does not need all of them at once. Its request has the fields of §6.1 except last_only, and access_units is a sequence whose elements the backend takes one after the other instead of an array.

- The backend must return the frames in **decoding order**: the n-th frame is that of the n-th AU, so that source_index counts up from 0. Sorting into display order is the component's job in this form
- Each frame must be, in all its fields, the frame that the response of the batch form contains for the same AU
- The backend must take an AU only when the component asks for its frame. The first one is an exception: it may be taken when the request is made. The component can therefore read the AUs from a file as they are needed, can choose the next one by what it has found in the frames so far (which ones may be left out: §7.7), and can stop at any point without having decoded the rest
- A component that needs only the luma plane may ask for that alone. The backend then lends it the plane of the decoded picture for as long as the component examines it, instead of handing over a copy. The samples, width, height and full_range must be those of the frame. The last row may end behind its last sample, so that the plane has at least stride × (height − 1) + width bytes. The backend need not produce the chroma samples of such a request, but its errors must be those of a request for whole frames: damage that only concerns chroma is reported as well. If the planes are G, B and R (matrix_coefficients 0, 4:4:4), the first one is not the luma. The backend then forms it: Y = (13933 R + 46871 G + 4732 B + 2^15) >> 16, which is that of BT.709 with the bits and the range of the stream
- The memory in use must not grow with the number of AUs: a backend holds no more than the reference pictures of its reference state (§7.7) and the frame that it returns
- If an error occurs, it must take the place of the frame of its AU, and it must be the last element that the backend returns. It is the error that the batch form returns for the same request. The frames in front of it have already been handed over; the component must not report anything derived from them as a success. This is how a request stays all-or-nothing (§3)
- If the component's own sequence of AUs fails (for example because the file cannot be read), the backend must pass that error on unaltered in the place of the frame, and end there
- The structure of the request (§6.1) and the parameter sets of config are examined when the request is made. A request that fails there, also because its sequence of AUs is empty, returns no frame at all
## 7. Provisions Specific to H.264

### 7.1 Configuration Record (config)

The config for H.264 consists of the following:

| Field | Type | Meaning |
|---|---|---|
| sps | Array of byte strings | The content of SPS NAL units (the NAL body, not including the start code or length prefix). One or more elements |
| pps | Array of byte strings | The content of PPS NAL units (same as above). One or more elements |
| nal_length_size | Integer | The number of bytes of the NAL length prefix within an AU. **Must be one of 1 / 2 / 4** |

- The provenance of the config (extraction from the avcC of MP4/MOV) is specified by the contract specification of the consuming component. This contract specifies only that it is received in the above form
- A request in which sps or pps is an empty array is treated as invalid_argument / invalid_request

### 7.2 Internal Structure of an Access Unit

The data of an AU is a concatenation of length-prefixed NAL units:

- Each NAL consists of "a big-endian length of nal_length_size bytes + a byte string of that length (the NAL body)"
- If the length exceeds the number of remaining bytes, this is treated as corrupt_file / truncated
- A NAL with a length of 0 is treated as corrupt_file / invalid_bitstream
- If a slice, an SPS or a PPS contains the bytes 0, 0, 1, they are the start code of a byte stream (Annex B), because they cannot occur within such a NAL (H.264 §7.4.1). It ends in front of them, and of the bytes 0 before them. This is found in a real file, whose program left an end of sequence there. If a further slice, SPS or PPS follows, or nothing, this is treated as corrupt_file / invalid_bitstream: a component that leaves out the AU (§7.7) would not know of it. Other NALs are not examined for these bytes
- An AU whose data is 0 bytes is treated as corrupt_file / truncated
- The handling of NALs that do not affect pixels (AUD, SEI, filler, etc.) follows the provisions of the H.264 primary standard. The in-band occurrence of SPS / PPS is covered in §7.5
- **Interlaced pictures**: the AU holds one frame, which is either one picture or both fields, in any order. The second field begins at the second slice with first_mb_in_slice = 0, and NALs between the slices of both belong to it. A field without the other one is unsupported_format / interlaced_not_supported. ffmpeg writes movies that have a sample for each field, and these are refused so. Two fields that do not belong together, and a second picture behind a frame, are corrupt_file / invalid_bitstream

### 7.3 Derivation from the SPS

Requirement derivation (§5.1) and frame dimensions are determined, from the SPS referenced by the picture (resolved per §5.1), as follows. The fields below are read from the RBSP of the referenced SPS by parsing the SPS syntax in order, up to the last field needed; derivation does not require parsing beyond the VUI-independent fields listed below.

- **Encoded frame dimensions**: frame_width = (pic_width_in_mbs_minus1 + 1) × 16, frame_height = (2 − frame_mbs_only_flag) × (pic_height_in_map_units_minus1 + 1) × 16
- **Display dimensions**: width = frame_width − (crop_left + crop_right) × sub_width_c, height = frame_height − (crop_top + crop_bottom) × sub_height_c. Here, crop_* is frame_crop_offset (all zero when frame_cropping_flag = 0), and sub_width_c / sub_height_c are values determined from chroma_format_idc; for 4:2:0 (chroma_format_idc = 1), sub_width_c = 2 and sub_height_c = 2 × (2 − frame_mbs_only_flag). The pixels of the output frame must be the rectangle of this display dimension (cropping is applied by the backend). Cropping that leaves nothing of the picture is corrupt_file / invalid_bitstream
- **Bit depth**: for luma, bit_depth_luma_minus8 + 8; for chroma, bit_depth_chroma_minus8 + 8. The determination in stage 4 of §5.2 must be made for both, and if either one is not covered, unsupported_bit_depth is returned
- **Chroma sample correspondence (4:2:0)**: output chroma sample (cx, cy) of the U and V planes (§6.2) is the decoded picture's chroma sample at chroma coordinates (crop_left + cx, crop_top × (2 − frame_mbs_only_flag) + cy), where crop_* are the frame_crop_offset values above (0 when frame_cropping_flag = 0). The U and V planes hold ceil(width/2) × ceil(height/2) consecutive samples (§6.2) starting from that origin. At an odd display width or height, the final chroma column or row is the next consecutive chroma sample; samples are never dropped, duplicated, or interpolated. This makes the chroma correspondence relied upon by consuming components (e.g. frame-extract specification §6.2) well-defined
- A request must not be rejected on the grounds of level_idc
- If the syntax of the SPS itself violates the H.264 specification, this is treated as corrupt_file / invalid_bitstream

### 7.4 IDR-Only Backends (random_access_only)

- A backend with random_access_only = true decodes only IDR AUs. If the request contains even one AU that is not an IDR, the request must fail with unsupported_format / inter_frame_not_supported (it must not be partially decoded and returned)
- **A non-IDR intra picture (a non-IDR I picture) is also not an IDR.** Even though it can be decoded without reference pictures, this contract unifies the definition of a random access point to IDR, and a non-IDR I picture is treated as inter_frame_not_supported (consideration of relaxing this is discussed in §14)
- The determination of slice type must be made based on the NAL header and the slice header (first_mb_in_slice, slice_type, and PPS/SPS reference resolution). If the bitstream is too corrupted to make this determination, it is treated as invalid_bitstream

### 7.5 In-Band SPS / PPS

- SPS / PPS NALs appearing within an AU must be processed as specified by the H.264 primary standard (including the timing of activation). In-band parameter sets whose content is identical to the SPS / PPS of the configuration record must be accepted as-is
- Re-determination of requirements accompanying the activation of a new SPS is governed by §5.4

### 7.6 Decoding Process

- The decoding procedure and the derivation of pixels (including intra prediction I_4x4 / I_8x8 / I_16x16 / I_PCM, inter prediction for P / B slices, the inverse transform, and the deblocking filter) are the normative decoding process of the H.264 primary standard itself. This specification does not redefine it
- For a backend with random_access_only = false, the normative process includes everything that inter prediction rests on: picture order count derivation (all three pic_order_cnt_type values), reference picture marking (sliding window and memory management control operations, including long-term reference pictures), reference picture list construction and modification, motion vector prediction, the skip and direct modes (spatial and temporal), fractional-sample interpolation, and weighted prediction (explicit and implicit). None of these may be omitted or approximated within the declared range
- **The deblocking filter is part of the normative process, and omitting or approximating it is a violation of the exact match requirement in §8.** Regardless of whether CABAC or CAVLC entropy coding is used, the decoded pixels must be identical
- **What the standard rules out is refused, not worked around.** A decoder can go on behind many kinds of damage and return pictures that look like a result. Where the standard says that a bitstream does not contain something, finding it shows the damage, and the backend answers corrupt_file / invalid_bitstream. At least the following belong to this: a transform coefficient, a level of a DC block, or a result of a pass of the inverse transform that does not fit into 16 bits (8.5.10 to 8.5.13); intra prediction from samples that are not available (8.3); an arithmetic decoder that starts with codIOffset = 510 or 511 (9.3.1.2); and a slice that ends before the macroblock with which the next slice or the end of the picture begins, or goes on behind it (7.3.4)
- **The primary coded picture is the one that is returned.** Slices with redundant_pic_cnt > 0 repeat a picture for receivers that lost parts of it (7.4.3). The access units of a request are complete, so the backend leaves these slices out
- **Frames with two fields** come out as one frame that has the lines of both, with is_interlaced = true. This is so if the frame is coded as two fields, or with mb_adaptive_frame_field_flag = 1, whether or not a part of it uses them. In a stream with frame_mbs_only_flag = 0 it is also so for a frame that is coded as a whole, if its fields have different picture order counts, or if pic_struct in its picture timing message is 3 to 6 (D.2.3, table D-1). Any other frame has is_interlaced = false, also if other frames of the stream have fields
- The bits in front of the samples of an I_PCM macroblock should be zero (pcm_alignment_zero_bit). x264 writes others there if it uses CABAC. They say nothing about the picture, so they are not checked

### 7.7 Inter-Frame Decoding and the Start of a Request

This section applies to a backend with random_access_only = false.

- **Reference state belongs to the request.** The reference pictures used for inter prediction are only the pictures decoded from the AUs of the same request (§3: a backend holds no state across requests). Decoding starts from an empty reference state at the first AU
- **The first AU must be an IDR AU.** If the first AU of the request (in decoding order) is not an IDR AU, the backend must fail the request with unsupported_format / non_idr_start_not_supported, before decoding any picture. This holds even when the first AU is a non-IDR I picture (the definition of a starting point is unified on IDR, as in §7.4; relaxation is discussed in §14). The determination is made by the IDR determination of §7.4. A component that wants a picture in the middle of a GOP must pass the request starting from the preceding IDR AU
- **AUs that a request may leave out.** A component may leave out an AU between the IDR AU and the picture that it wants if every NAL unit of that AU has nal_ref_idc = 0. Such an AU has no parameter set and no slice of a reference picture (7.4.1). No other picture refers to its picture, and the frame_num and picture order count derivations of the pictures behind it give the same values without it (8.2.1, 8.2.5.2)
- AUs after the first may be IDR or non-IDR, in any combination the bitstream contains. A later IDR AU resets the reference state as the H.264 primary standard specifies
- **A missing reference is corruption, not non-support.** If a slice refers to a reference picture that does not exist in the reference state built from the request (for example, an AU was removed from the middle of the sequence), this is treated as corrupt_file / invalid_bitstream. A backend must not substitute another picture or synthesize one
- **Gaps in frame_num.** If frame_num is discontinuous while gaps_in_frame_num_value_allowed_flag = 0, this is treated as corrupt_file / invalid_bitstream. The handling when the flag is 1 is specified per backend in its conformance profile (§12)
- Every AU of the request produces exactly one frame in the response, including pictures that are not used for reference, unless last_only is set (§6.2). random_access is true only for frames produced by IDR AUs
- The order of frames in the response is the display order of §6.2 (ascending pts, ties by source_index). The backend does not reorder by picture order count; pts is supplied by the component and passed through unchanged

### 7.8 HEVC

For `hevc`, ITU-T H.265 (01/2026) takes the place of H.264 in this contract. The differences:

- **config** consists of nal_length_size and the NAL units of the hvcC box, in the order of the box. It may have no parameter sets at all, as with the sample entry `hev1`, whose samples contain them. The requirements (§5.1) are then known when the first picture is read, and the same errors are returned there
- **Only the base layer is decoded.** NAL units with a nuh_layer_id above 0, such as the second view of a stereo movie, are passed over, as H.265 rules for a decoder of the base layer. A component that changes the pictures reports the boxes that state such layers (convert-spec.md §4)
- **Start of a request**: the first AU must be an IRAP picture (IDR, BLA or CRA). Otherwise it is unsupported_format / non_idr_start_not_supported
- **Pictures that do not exist.** If a request begins with a CRA picture or contains a BLA picture, the RASL pictures behind it refer to pictures that are not there, and H.265 §8.3.3 does not output them. Some streams also say of a picture that it is not output (pic_output_flag). Such an AU gives no frame. If the movie shows its sample, it is unsupported_format / unsupported_format, because there is nothing right to show. If the movie hides it with an edit list, it is passed over
- **End of a sequence.** NAL units of type 36 and 37 stand behind a picture. Where a file has one in front of a picture instead, it says the same of the picture before it. The next CRA picture then begins a new sequence, so that the RASL pictures behind it do not exist
- **Which samples a component passes on.** For a picture that is decoded behind a CRA picture and refers to pictures in front of it, the request begins at an earlier IRAP picture. If an edit list begins with such a picture, this applies to it as well
- **AUs that a request may leave out**: those whose slices all have a sub-layer non-reference type (the even nal_unit_type values up to 14) in the highest layer in time that the sequence parameter set states, and which have no parameter set. Nothing refers to them (H.265 §7.4.2.2)
- **Samples with more than 8 bits**: the decoded samples are those of H.265 (§8 of this specification). The frame of §6.2 has 8 bits, each sample rounded to the nearest: min(255, (v + 2^(b−9)) >> (b − 8)) for b bits. Samples that use all values (`video_full_range_flag` 1, RGB of pictures, alpha) have 2^b − 1 as their largest value, and not a multiple of 2^(b−8): they become round(v × 255 / (2^b − 1)), chroma counted from the middle (H.273 §8.3). A component that asks for the luma plane alone gets the samples with all their bits
- **Pictures without colours** (4:0:0) give a frame whose chroma samples are all 128. Pictures in 4:2:2 and 4:4:4 keep all their chroma samples. What to do with them is the business of the component
- **Interlaced**: HEVC has no coding of its own for fields. If field_seq_flag says that each picture is one field, it is unsupported_format / interlaced_not_supported
- **Checksums in the stream**: many streams contain a checksum of each picture (the SEI message decoded picture hash). It is compared, and a difference is corrupt_file / invalid_bitstream

### 7.9 AV1 and VP9

For `av1`, the AV1 Bitstream & Decoding Process Specification takes the place of H.264 in this contract, and for `vp9` the VP9 Bitstream & Decoding Process Specification v0.7. An access unit is a sample of the track: a temporal unit of AV1, or a chunk of VP9, which can be a superframe. The differences:

- **config**: for `av1`, the OBUs of the av1C box, which may be none. For `vp9`, the numbers of the vpcC box for the primaries, the transfer and the matrix. They count where the stream states none. Everything else comes from the stream
- **The requirements** (§5.1) come from the sequence header or the key frame with which the request begins, because a file may have another size in its boxes
- **OBUs without a size**: the last OBU of a sample may leave its size out. It reaches to the end of the sample then
- **Start of a request**: an AV1 sample with a sequence header, and behind it a key frame that is shown, as the first frame. A VP9 sample that begins with a key frame. Delayed random access points of AV1 (a key frame that is shown later) are no start
- **Every sample is decoded.** Each frame can change the probabilities with which the next ones are read, so that none can be left out
- **The picture of a sample** is the last one that it shows. A stream with spatial layers can show several, which are the same picture in several sizes. A sample that shows none returns no frame. If the movie shows that sample, it is unsupported_format / unsupported_format, because nothing would be right
- **Operating point**: AV1 streams with layers are decoded at operating point 0, which has all of them
- **Size**: a frame has the size with which it was coded, after the superresolution of AV1. render_size, which recommends a size for the display, is not used. The pictures of a track can have several sizes. frame returns each in its own, and black and convert refuse the track (unsupported_format / unsupported_format)
- **Film grain** of AV1 is part of the decoded picture. It is the same each time, since the stream contains the start of its random numbers
- **Samples with more than 8 bits, pictures without colours, 4:2:2 and 4:4:4** are treated as in §7.8. So is 4:4:0
- **Neither has fields or checksums in the stream.** A damaged stream is only noticed if something in it contradicts the specification

### 7.10 VP8

For `vp8`, RFC 6386 takes the place of H.264. Where its text and the decoder that it contains do not agree, the decoder counts, as the RFC itself says (§1). An access unit is a sample of the track, which has one frame. §7.9 applies, with these differences:

- **config**: the numbers of the vpcC box for the primaries and the transfer. The matrix is that of BT.601, the only one that the stream knows (RFC 6386 §9.2)
- **Start of a request**: a sample with a key frame that is shown
- **A frame that is not shown has a sample of its own.** If the movie shows that sample, the picture of the sample in front of it stays. Most files give it no time of its own, so that the next sample replaces it at once
- **Size**: the scaling that a key frame recommends for the display is not applied
- **A partition that ends too early** is corrupt_file / truncated or corrupt_file / invalid_bitstream. Other decoders go on with zeros

### 7.11 MPEG-2

For `mpeg2video`, Rec. ITU-T H.262 takes the place of H.264. An access unit is a sample of the track with one frame: a frame picture, or both fields of one. A second frame in the same sample, or a field without the other one, is an error. The differences:

- **config**: the sequence header of the `esds` box, which may be absent, since the samples have it too, and the colours that the sample entry states
- **Start of a request**: a sample with a sequence header and an I picture. An I picture without a sequence header is no start, because pictures in front of it can have loaded matrices that are still in use
- **Groups of pictures**: the B pictures that follow the I picture of an open group can refer to the group in front of it. They are treated like the RASL pictures of HEVC (§7.8): if a request begins with this I picture, or if broken_link is set, those that do refer to it return no frame. Those that do without it are decoded
- **B pictures are left out** if nobody needs them, because nothing refers to them. Those whose access unit has something that lasts are decoded all the same: matrices, a sequence header or the end of a sequence
- **Colours**: if the stream states none, those of the config hold, which are the ones of the `colr` box. If that is missing too, they are those of BT.709, whatever the size (H.262 §6.3.6). Many programs take small pictures for BT.601 in this case, ffmpeg among them, and write files without the statement. The standard leaves no room for this
- **Shape of a sample**: from the shape of the screen in the sequence header, and the part of the picture that is meant for it if sequence_display_extension states one. That part is not cut out
- **Interlaced pictures** (progressive_frame is 0) are returned with the lines of both fields, in frames with is_interlaced = true. So the picture can show two moments. frame reports this, and convert refuses it with unsupported_format / interlaced_not_supported
- **Another size** begins another sequence, also if the code for the end of the last one is not there
- **repeat_first_field** is not applied. How long a picture is shown is what the container says
- **4:2:2** is treated as in §7.8
- **MPEG-1**, which has no sequence extension, is unsupported_format
- H.262 allows a small difference between decoders in the inverse transform (Annex A). This backend computes it in one fixed way

### 7.12 JPEG, PNG and Other Pictures

For `mjpeg`, `png`, `gif`, `webp`, `jpeg2000` and `ffv1`, image-spec.md §4 takes the place of the standard for H.264. For JPEG, PNG, JPEG 2000 and a WebP file with one picture, an access unit is a sample of the track, which is one whole picture:

- **config**: nothing but the colours that the sample entry states. They count where the picture does not state its own
- **Every access unit is a start of a request**, no picture refers to another one, and last_only leaves out all but the last
- **The planes** of a JPEG are as it has them, and a grey one has no planes of colour. Those of a PNG are G, B and R (§6.3)
- **Alpha** is a fourth plane with 8 bits for each pixel. It is present only if a pixel is not opaque. Consumers that have no use for it must refuse the picture, and not leave it out
- The size can change from one picture to the next, as with the other codecs

GIF, animations in WebP, and FFV1 are decoded one picture after the other from a key frame on:

- **config**: for GIF the header of the file with its table of colours, for an animation in WebP the size, and for FFV1 the configuration record, the size, and the colours that the sample entry states
- **An access unit of GIF or WebP** is drawn over the picture before it. The response has the whole picture each time

## 8. Accuracy and Determinism

- **Exact pixel match**: For input within the scope of the capability declaration, the pixels returned by the backend **must match, byte for byte, the pixels defined by the decoding process of the H.264 primary standard**. Approximation, rounding differences, and omission of filters are all conformance violations. Because H.264 decoding is defined deterministically, this requirement is verifiable independently of the implementation method
- A backend that cannot achieve exact match within the scope of a declaration must not declare that scope (narrowing the declared scope is the correct response; broadening the supported range at the expense of accuracy is not permitted)
- **Determinism**: For the same request, the same response must always be returned, byte for byte. Pixels must not change depending on the execution environment (CPU type, number of threads, etc.)
- **Parallelization**: Parallel processing, such as by time chunks, is permitted only when it produces results byte-for-byte identical to serial processing. Parallelization in a form that does not allow verification of boundaries must not be performed (Overall Design §3-3)
- **Pictures decoded side by side**: A backend may decode the pictures of an H.264 request at the same time. This is verifiable, because what a picture takes from the ones in front of it is known without decoding them:
  - The headers of all AUs are read one after the other, in decoding order. From them alone follow the frame_num and picture order count state, the marking of reference pictures (§7.7), the reference lists of each slice and the parameter sets in effect (§7.5). Whatever fails here belongs to this AU
  - The macroblocks of a picture need samples and motion data of the pictures in its reference lists, and of no other picture. A block may be predicted only from rows of samples that do not change any more, that is, that have been through the deblocking filter
  - The response is that of serial processing: the frames in the order of §6.2, and on failure the error of the AU that fails first in decoding order. An error in a later AU must not replace it. aborted / timeout and aborted / cancelled depend on elapsed time and on the moment of cancellation, and are outside this identity (§10)
- **Order of errors within an AU**: The headers of all slices of an AU are checked before its macroblocks are decoded. If both are damaged, the error is that of the headers. This holds with one thread as well
- It is structurally impossible for pixels to change as a result of backend selection (§5.3), given the exact-match requirement. Accordingly, the output pixels of a component do not depend on the outcome of backend selection (environmental differences)
## 9. Error Classification

Failures are returned as the structured error common to the OMVA family. What the contract covers is **category and code**; the wording of the human-facing message is not covered by the contract (the structured error format is the same as probe contract specification §9). Categories and codes across the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.2**. Per Registry §6, this section is in two parts: (1) the codes this backend references from the Registry and their occurrence conditions in this backend, and (2) the codes this backend newly registers in the Registry.

**1. Codes referenced from the Registry.** The categories and codes this backend returns are limited to the following (OMVA Error Taxonomy Registry 0.2, §4.1, §4.2, §4.3, §4.4, §4.5). The occurrence condition of each code is defined below, in terms of this backend's input.

| category | code | Occurrence Condition |
|---|---|---|
| invalid_argument | invalid_request | The structure of the request is invalid: access_units is empty, timescale is 0, sps / pps of config is empty, or nal_length_size is other than 1 / 2 / 4. This does not include the case where the value of codec is undefined (in that case, unsupported_codec applies, per the validation order in §6.1) |
| unsupported_format | unsupported_codec | No backend exists that declares codec (§5.2, stage 1) |
| unsupported_format | unsupported_profile | No backend exists that covers profile_idc (stage 2) |
| unsupported_format | unsupported_chroma_format | No backend exists that covers chroma_format_idc (stage 3) |
| unsupported_format | unsupported_bit_depth | No backend exists that covers the bit depth (either luma or chroma) (stage 4) |
| unsupported_format | dimensions_exceeded | The encoded frame dimensions exceed the declared upper limit of all backends (stage 5) |
| unsupported_format | interlaced_not_supported | No backend exists that covers a stream with frame_mbs_only_flag = 0 (stage 6), or an AU has one field only (§7.2) |
| unsupported_format | inter_frame_not_supported | Issued at two points: §5.2 stage 7, by the component at selection, when every backend covering the other requirements is random_access_only and the request contains an AU that is not an IDR AU; and §7.4, by a random_access_only backend invoked with a request containing a non-IDR AU |
| unsupported_format | non_idr_start_not_supported | The first AU of a request passed to a backend with random_access_only = false is not an IDR AU (§7.7). Issued by the selected backend, before any picture is decoded |
| corrupt_file | invalid_bitstream | The bitstream violates H.264 syntax: a NAL of length 0, a syntax violation in the SPS, an unresolvable slice header, or the absence of a referenced PPS / SPS. For a backend with random_access_only = false, also: a slice refers to a reference picture absent from the reference state built from the request, or frame_num is discontinuous while gaps_in_frame_num_value_allowed_flag = 0 (§7.7). For a backend that decodes slice data, also what §7.6 names: values that the standard rules out, and slices that do not end where the next one begins |
| corrupt_file | truncated | Truncation such as a NAL length prefix exceeding the remainder of the AU, or the data of an AU being 0 bytes |
| aborted | timeout | deadline_ms (§10) was exceeded |
| aborted | cancelled | Cancellation (§10) was detected at an AU boundary |
| io_error | backend_failure | An internal backend failure (such as an error from the OS framework) that cannot be classified into any of the above |

**2. Codes newly defined in this specification.** This specification introduces backend_failure (OMVA Error Taxonomy Registry 0.2, §4.1); timeout, cancelled (§4.2); unsupported_codec, unsupported_profile, unsupported_chroma_format, unsupported_bit_depth, dimensions_exceeded, interlaced_not_supported, inter_frame_not_supported, non_idr_start_not_supported (§4.3); invalid_bitstream (§4.4); and invalid_request (§4.5); these are registered in the Registry with this specification as their introducing specification. The remaining code in the table above, truncated, is introduced by the probe contract specification; this specification only references it. This specification does not define any codes beyond those listed above.

- Note: if an error occurs, no frame is returned (all-or-nothing, per §3). The principle of not leaving behind artifacts that have failed validation works doubly, in conjunction with exit validation on the component side.
## 10. Hang Countermeasures (Timeout and Cancellation)

- If deadline_ms is specified in a request, the backend must check the elapsed time **at each AU boundary**, and if it is exceeded, must not begin processing that AU and must return aborted / timeout. deadline_ms = 0 is treated as "already exceeded at the start". In the sequential form (§6.3), the time between two frames in which the component does its own work counts as well
- A component can attach a cancellation signal (cancellation token) to a request. The backend must check it at each AU boundary, and if cancellation has occurred, must return aborted / cancelled
- The decoding of a single AU is itself a finite computation, and a backend must not wait indefinitely on external factors (device response, network, etc.). Even when an OS / HW backend exceeds the deadline while waiting for a framework response, it is the backend's responsibility to return timeout
- In the case of timeout / cancelled as well, all-or-nothing is maintained (no frame is returned)
- When a backend decodes pictures side by side (§8), it checks the elapsed time and the cancellation signal before it reads the headers of an AU, and once more before it begins with the macroblocks. Pictures in front of it may still be in progress
## 11. Conformance Testing (Verifiability)

Conformance is determined by whether each provision can be tested according to the following correspondence table. Meaning of the Method column: "cross-check" = full cross-check against reference pixels for fixed input; "definition-based" = confirmation with small inputs for which the expected result can be derived from the primary standard's and this specification's definitions; "reproduction" = confirmation of the category/code using input constructed to meet specific conditions.

| Provision | Verification Viewpoint | Method |
|---|---|---|
| §4 Capability Declaration | All declared items can be obtained as values and used for the cross-check in §5 | Definition-based |
| §5.2 Staged Errors | For SPS fixtures in which each of the profile / chroma / bit_depth / dimension / interlaced requirements is individually placed outside the declaration, the corresponding code is returned. For a fixture in which every backend covering the other requirements is random_access_only and the request contains a non-IDR AU, inter_frame_not_supported is returned. When multiple requirements are violated simultaneously, the code of the higher-priority stage is returned | Reproduction |
| §5.3 Determinism of Selection | For the same environment and the same request, the selected backend_id is always identical. The priority order of kind and the lexicographic order among equal priority take effect | Definition-based |
| §6.2 Display Order | For a request containing B pictures (a backend that is not random_access_only), frames is ordered by ascending pts, and no held frame remains at the end | Cross-check |
| §7.2 AU Structure | Length overrun → truncated; NAL with length 0 → invalid_bitstream; empty AU → truncated | Reproduction |
| §7.3 Dimensions and Cropping | For an SPS fixture with frame_cropping, the display dimensions and the pixel rectangle match the formulas | Definition-based / Cross-check |
| §7.4 IDR Restriction | A request containing a non-IDR AU → inter_frame_not_supported (no frame is returned). The same holds for a non-IDR I picture | Reproduction |
| §7.7 Start of a Request | A request to a backend with random_access_only = false whose first AU is a non-IDR AU (including a non-IDR I picture) → non_idr_start_not_supported (no frame is returned). A request from which a referenced AU was removed mid-sequence → invalid_bitstream | Reproduction |
| §7.7 Frames per AU | For a request of N AUs containing P and B pictures, exactly N frames are returned; random_access is true only for frames of IDR AUs | Cross-check |
| §6.1 / §6.2 last_only | For requests that end at each AU of a stream with P and B pictures, the response with last_only = true contains exactly one frame, which matches the frame of the same AU in the response to the whole stream byte-for-byte. The same holds if the AUs that §7.7 permits are left out. A request with a damaged AU fails with the same error as without last_only | Cross-check / Reproduction |
| §6.3 Sequential Form | The frames of the sequential form, sorted into display order, match those of the batch form in every field, pixels included. source_index counts up from 0. An AU is taken only when its frame is asked for. A request with a damaged AU returns the frames in front of it and then the error of the batch form, and nothing behind it | Cross-check / Reproduction |
| §7.5 In-Band SPS | A fixture in which the SPS switches mid-stream is correctly decoded. A switch that exceeds the requirements results in the code determined by the staged rule of §5.4, evaluated against the selected backend's own declaration | Cross-check / Reproduction |
| §7.6 / §8 Exact Match | For a fixture containing many boundaries where Baseline / Main / High, CABAC / CAVLC, I_4x4 / I_16x16 / I_PCM, and deblocking take effect, the output matches the reference pixels byte-for-byte | Cross-check |
| §7.6 / §8 Exact Match (inter) | For a backend with random_access_only = false: for fixtures covering P and B slices under both CAVLC and CABAC (all three cabac_init_idc values), multiple reference frames, B pictures used for reference, spatial and temporal direct modes, explicit and implicit weighted prediction, the 8x8 transform in inter macroblocks, intra macroblocks inside P / B slices, multiple slices per picture, and motion vectors pointing outside the picture, every frame of the response matches the reference pixels byte-for-byte | Cross-check |
| §8 Determinism | The same request is executed twice, and the responses match byte-for-byte. Parallel execution also matches serial execution | Cross-check |
| §10 Hang Prevention | deadline_ms = 0 → timeout (no frames). The deadline is exceeded partway through a large request, and processing stops at an AU boundary | Reproduction |
| §9 All-or-Nothing | For a request in which a mid-stream AU is corrupted, not a single frame is returned | Reproduction |

- **Source of Reference Pixels (Transition Period)**: During the transition period, ffmpeg's raw pixel output (yuv420p) is used as a difference detector. However, this is not a "ground truth" but a difference detector, and the disposition of any mismatch is made by reference to the text of the H.264 primary standard (Overall Design §6-5, §8). In the final form, this is to be replaced by a specification-based test suite grounded in conformant bitstreams derived from the primary standard (such as ITU-T's H.264 conformance test material)
- **Seeded Defect**: When a deliberate defect is seeded into a backend (e.g., omitting deblocking, skipping one CABAC context update, or ignoring cropping), it is confirmed that the above tests detect it and fail. A test that cannot detect such a defect is considered insufficient as a test (VDC discipline, Overall Design §6)
## 12. Conformance Profile of the v1 Reference Backend

The first implementation (reference backend) is defined as having the following capability declaration for this contract:

| Item | Value |
|---|---|
| backend_id | `omva-cpu-h264` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `h264` |
| profiles | 66 (Baseline), 77 (Main), 100 (High), 110 (High 10), 122 (High 4:2:2), 244 (High 4:4:4 Predictive) and 44 (CAVLC 4:4:4 Intra). An interlaced stream with profile_idc = 88 and constraint_set1_flag = 1 counts as Main (Annex A) |
| chroma_formats | 0, 1, 2, 3, with and without separate colour planes |
| bit_depths | 8 to 14, rounded to 8 in frames (§7.8) |
| max_width / max_height | 8192 / 8192. With more than 8 bits or other colours than 4:2:0, a stream whose reference pictures and two more need over 1 GiB is refused with dimensions_exceeded, such as 7680x4320 in 4:4:4 with three of them |
| interlaced | true: both fields of a frame, and frames whose macroblocks choose between frame and field (MBAFF) |
| random_access_only | false (P / B slices are decoded, §7.7) |

- As a consequence of this declaration, other profiles result in unsupported_profile, and a request whose first AU is not an IDR AU results in non_idr_start_not_supported (§7.7). Each of these is an explicit indication of non-support, not a silent degradation. Because random_access_only is false, this backend does not issue inter_frame_not_supported
- **Recorded gaps of this backend (explicit refusals, not silent degradation).** Two parts of the normative process are not implemented in this backend and are refused: (1) with io_error / backend_failure, a picture whose frame_num has a gap while gaps_in_frame_num_value_allowed_flag = 1 (the "decoding process for gaps in frame_num" is not implemented); (2) with unsupported_format / unsupported_element, slice groups (num_slice_groups_minus1 > 0). Both are within the declared profiles, so both are deviations from full conformance of the declaration and are tracked in §14
- **Two sets of routines.** 4:2:0 with 8 bits is decoded in bytes (`src/h264.rs`). Everything else, and streams that are coded without loss, goes through `src/h264_high.rs`, which keeps every sample in 16 bits. Both share the headers, the reference pictures and the order of the work. For a stream that both can decode they give the same pictures. Verified: the test streams of ITU-T for the professional profiles and for High (see the pull request of version 0.20 for the numbers), and streams of x264 in each format with 8 and 10 bits, with CAVLC and CABAC, and without loss. **Not verified:** pictures of cameras, which use these profiles most
- **Pictures decoded side by side.** This backend uses as many threads of the standard library (no external crate) as the execution environment reports as available. One thread reads the headers of the AUs. The macroblocks of the pictures are decoded by whichever thread is free, in decoding order, and at most two more pictures than there are threads are in progress. A picture hands its samples to the later ones in parts of 64 rows, each as soon as its rows have been through the deblocking filter; 20 rows of the next part are added, so that no block needs two parts. Whoever needs a part that is not there yet waits for it. A picture waits only for pictures in front of it, and threads take the pictures in decoding order, so that a wait always ends. If a picture fails, its missing parts are marked as such, and nobody waits for them. The last picture of a request, and every picture if no other thread can help, is not divided into parts
  - Verified: every case of `tests/h264/run_tests.py` is decoded with the default number of threads, with one and with three, and all give the same frames, or the same error; one case replaces SPS and PPS in-band in the middle of the request, and one damages requests in seven ways. Compared with version 0.8, which divided a request only at its IDR AUs: the same pictures or the same error for the 84 streams of the test suite and for 788 different movies, with one, two and four threads. For 42,000 damaged copies of the streams the answer never depends on the number of threads; 114 of them give another error than version 0.8, because the headers of an AU come first now. Unit tests cover pictures that refer to rows far above and below their own, the parts of a picture, and a picture that is given up while others wait for it
  - **Not verified:** deadline_ms with several threads. A test checks only that a picture whose headers were read in time is not decoded behind the deadline
- **The sequential form.** This backend decodes the AUs of a request in the sequential form (§6.3) one after the other, on the thread that asks for the frame. For the luma plane alone, a component can also have the headers of an AU read and decode the picture later, on any thread; black uses this from its version 0.5 on. Verified: every case of `tests/h264/run_tests.py` is decoded in the sequential form as well and gives the same frames, or the same error, as the batch form
- **Luma alone.** For a request for the luma plane, this backend reads all levels and checks them, but does not predict, transform or filter chroma samples, and stores none. No luma sample depends on them in the supported formats. Verified: for every case of `tests/h264/run_tests.py`, damaged streams included, the luma samples are those of the frames, or the error is the same. The reports of black before and after are the same byte for byte for 144 files with five settings each and for 12,000 damaged copies
- **Chroma offsets of the deblocking filter.** Slices of one picture can use different picture parameter sets. The filter takes chroma_qp_index_offset and second_chroma_qp_index_offset from the parameter set of the slice to which a macroblock belongs, as the inverse transform does. Until version 0.8 it took those of the last slice for the whole picture. **Not verified against another decoder:** for a hand-built picture of two slices with different offsets, ffmpeg 9.1 gives other chroma samples in the lower slice than for a picture that uses the parameter set of that slice alone, and openh264 refuses the picture. The text of ITU-T H.264 was not at hand
- **Speed work in 0.4 and 0.5 (no change to any returned byte).** The decoding process is unchanged. In 0.4 the reading of CAVLC and CABAC and intra prediction were rewritten for speed. The straightforward form is kept in the test code and unit tests compare the two (table lookup against bit-by-bit search for every CAVLC table, and the read-ahead arithmetic decoder against the bit-serial one, including on input that ends early). In 0.5 the deblocking filter and the prediction from other pictures were written anew (`src/h264_deblock.rs`, `src/h264_mc.rs`). They work on sixteen lines of an edge, or on all samples of a block, at once, in 16 bits and without branches that depend on the samples, so that the compiler can use the vector instructions that every processor of a target has. That each sample is the one of the standard is proven for all inputs (contracts-and-proofs.md §3.1). That the right samples go in and out is tested against the definition: edges and boundary strengths of random macroblocks, and blocks of every size for every fractional position inside a picture, across its edges and far outside. The decoder before and after this change gives the same pictures, or the same error, for 84 streams of the test suite and three movies of 1080p, each with one and with three workers, and for 35,280 damaged copies of these streams. One shortcut rests on the standard rather than on a second implementation: with direct_8x8_inference_flag = 1 the colocated block of spatial direct prediction is looked up once per 8x8 block (8.4.1.2.2). No processor-specific instructions are named (no `std::arch`), so there is one code path on every target
- **Speed work and stricter checks in 0.7.** From the levels to the residual the decoder was written anew (`src/h264_transform.rs`, and the parts of `src/h264_cabac.rs`, `src/h264_cavlc.rs` and `src/h264_pred.rs` that use it). A level is scaled when it is read and goes straight to its coefficient, only blocks that have a level are transformed, and an arithmetic decision has no branch that depends on the symbol. One processor needs 9 to 28 % less time for three movies of 1080p. That a level is scaled, and an arithmetic decision made, as the standard says is proven for all inputs, and so is that nothing overflows in a pass of the transforms (contracts-and-proofs.md §3.1). Whole blocks, DC blocks, residual blocks of each category and all modes of intra prediction with every combination of neighbours are tested against the formulas of the standard, and so is the check on 16 bits with blocks that lie at the limit. The checks of §7.6 are new. The decoder before and after this change gives the same pictures, or the same error, for 82 of the 84 streams of the test suite; the other two are damaged on purpose, and their damage was not noticed before. It also does so for 828 of 829 different movies that were at hand; the last one is a copy with four damaged bytes. Of 5,040 damaged copies of the streams, 617 were decoded without an error before and are refused now, and none gives other pictures than before
- **Verification status of inter-frame decoding (what has and has not been cross-checked).** Cross-checked, byte for byte against ffmpeg's raw yuv420p output decoded on a single thread: 57 streams encoded with libx264 and 13 hand-built streams (`tests/h264/run_tests.py`, `tests/h264/synth.py`). The hand-built streams carry the tools libx264 does not emit: pic_order_cnt_type = 1, long-term reference pictures (memory_management_control_operation 2, 3, 4 and 6, reference list modification that names long-term pictures, long_term_reference_flag on an IDR picture), memory_management_control_operation 5, explicit weighted prediction in B slices, direct_8x8_inference_flag = 0, and disable_deblocking_filter_idc = 2. Every case first checks that its stream really contains the tools it is meant to exercise. Four further cases reproduce the refusals of §7.7 and the frame_num gap refusal above. The reference decode is single-threaded because, with frame threads, the output of ffmpeg 6.1.1 for pictures whose slices differ in direct prediction mode or in reference lists was observed to depend on the thread count. **Not verified:** (1) temporal direct prediction from a co-located picture whose slices used different reference lists; (2) derivations that depend on picture order count (initial reference lists of B slices, temporal direct prediction, implicit weights) when they involve the picture that carried memory_management_control_operation 5. In both, the output of ffmpeg 6.1.1 differs from this backend's, this backend follows the primary standard's wording as its author understands it, and the disposition by the text of the primary standard that §11 requires has not been carried out; the hand-built streams avoid both situations, so neither is covered by any test. (3) The hand-built streams use CAVLC and carry no residual, so the tools listed above are not cross-checked in combination with CABAC or with residual data. (4) The CABAC context initialisation tables for P and B slices and the tC0 table were compared with the data tables of independent implementations, not with the printed primary standard. These four points are tracked in §14
- The declared values (in particular, the dimension limits) must be within the range that the implementation can actually satisfy. If a future version broadens the declaration, passing the conformance tests (§11) for the broadened range is a condition for doing so
### 12.1 The Backend for HEVC

| Item | Value |
|---|---|
| backend_id | `omva-cpu-hevc` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `hevc` |
| profiles | Main, Main 10, Main Still Picture and the range extensions, without separate colour planes. Not: screen content coding, and the layers of the scalable, multiview and 3D extensions |
| chroma_formats | 0, 1, 2, 3 |
| bit_depths | 8 to 16, rounded to 8 in frames (§7.8) |
| max_width / max_height | What the level in the stream allows (H.265 Table A.8). 142,606,336 samples if it is level 8.5, which has no limit of its own |
| interlaced | false |
| random_access_only | false |

- Verified: the output for all 196 conformance streams of ITU-T for the version 1 and range extension profiles is right by their checksums. They are not in the repository. `tests/hevc/run_tests.py` compares streams of libx265 with the pictures that ffmpeg decodes, and runs frame, black and convert on movies with HEVC
- **Not verified**: combinations of tools that none of these streams contains, and the speed on processors other than that of the development computer
- The decoder is slower than that of ffmpeg, which uses instructions written by hand (comparison-with-ffmpeg.md §4.1)

### 12.2 The Backend for AV1

| Item | Value |
|---|---|
| backend_id | `omva-cpu-av1` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `av1` |
| profiles | Main, High and Professional. Not: large scale tiles |
| chroma_formats | 0, 1, 2, 3 |
| bit_depths | 8, 10 and 12, rounded to 8 in frames (§7.8) |
| max_width / max_height | What the level in the stream allows (AV1 Annex A). 35,651,584 samples if it is level 31, which has no limit of its own |
| interlaced | false |
| random_access_only | false |

- Verified: of the 244 test streams of AOMedia (`av1-1-b…`), 242 are right by their checksums. The other two have larger pictures than the level that they state allows, and are refused. 177 streams that libaom wrote with random options are the same as with dav1d and with libaom. The streams are not in the repository. `tests/av1/run_tests.py` compares others with the pictures that ffmpeg decodes, and runs the components on movies with AV1
- **Not verified**: combinations of tools that none of these streams contains, and streams of cameras and of encoders in hardware

### 12.3 The Backend for VP9

| Item | Value |
|---|---|
| backend_id | `omva-cpu-vp9` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `vp9` |
| profiles | 0, 1, 2 and 3 |
| chroma_formats | 1, 2, 3 and 4:4:0 |
| bit_depths | 8, 10 and 12, rounded to 8 in frames (§7.8) |
| max_width / max_height | 35,651,584 samples, the limit of the highest level (VP9 Annex A). The stream does not state its level |
| interlaced | false |
| random_access_only | false |

- Verified: of the 345 test streams of the WebM project, 343 are right by their checksums. The other two are refused, because they break the specification: one has a coefficient outside the range that it allows, and one a superframe that is cut off. For a stream with three spatial layers, the list has only the last picture of each chunk, which is also the one that the components use. 166 streams that libvpx wrote with random options are the same as with libvpx. The streams are not in the repository. `tests/vp9/run_tests.py` compares others with the pictures that ffmpeg decodes, and runs the components on movies with VP9
- **Not verified**: combinations of tools that none of these streams contains, and streams of encoders in hardware

### 12.4 The Backend for VP8

| Item | Value |
|---|---|
| backend_id | `omva-cpu-vp8` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `vp8` |
| profiles | 0, 1, 2 and 3 |
| chroma_formats | 1 |
| bit_depths | 8 |
| interlaced | false |
| random_access_only | false |

- Verified: the 62 test streams of the WebM project, with the checksums of 1,932 pictures. Four of them have another name in the header of their IVF file, which was corrected for this. None of them shows a mistake in the context of blocks whose tokens are all zero, which 200 streams of our own with random, valid syntax found. These are the same as with libvpx now. `tests/vp8/run_tests.py` compares others with the pictures that ffmpeg decodes, and runs the components on movies with VP8
- **Not verified**: streams of encoders in hardware

### 12.5 The Backend for MPEG-2

| Item | Value |
|---|---|
| backend_id | `omva-cpu-mpeg2` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `mpeg2video` |
| profiles | Simple, Main and High without scalability, and 4:2:2 |
| chroma_formats | 1 and 2 |
| bit_depths | 8 |
| interlaced | true: frame pictures with fields, and pictures of one field |
| random_access_only | false |

- Verified: 560 streams of our own with random, valid syntax, which use all kinds of prediction in frames and fields, are the same as with ffmpeg 9.1. So are 71 that mpeg2enc wrote with random options. `tests/mpeg2/run_tests.py` compares others, and runs the components on movies with MPEG-2
- **Not verified**: the official conformance streams (ISO/IEC 13818-4), which could not be obtained, and recordings of broadcasts

### 12.6 The Backends for JPEG, PNG and Other Pictures

| Item | `mjpeg` | `png` |
|---|---|---|
| backend_id | `omva-cpu-jpeg` | `omva-cpu-png` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) | `cpu` (the same) |
| profiles | baseline, extended and progressive, with Huffman coding | every kind of colour, without animation |
| chroma_formats | 0, 1, 2 and 3, and 4:4:0 | 3 |
| bit_depths | 8 | 1 to 16, of which more than 8 are rounded for consumers of 8 |
| max_width / max_height | 2²⁰ blocks of 8x8 coefficients in all planes together | 256 MiB of pixels |
| interlaced | false | does not apply. The interlacing of PNG is only an order of the data |
| random_access_only | true | true |

The backends `omva-cpu-gif`, `omva-cpu-webp`, `omva-cpu-jpeg2000` and `omva-cpu-ffv1` have these limits:

| Item | `gif` | `webp` | `jpeg2000` | `ffv1` |
|---|---|---|---|---|
| chroma_formats | 3 | 1 and 3 | 0 to 3, and 4:4:0 | 0 to 3, and 4:4:0 |
| bit_depths | 8 | 8 | 1 to 16, of which fewer than 8 are returned as 8 | 8 to 16 |
| the largest picture | 2²⁶ pixels | 2²⁶ pixels | 2²⁶ samples | 2²⁴ pixels |
| random_access_only | false | false for an animation | true | false |

- image-spec.md §7 states what was verified

`omva-cpu-apng` has the limits of `omva-cpu-png`, but not its random access. Three more backends are for movies:

| Item | `omva-cpu-plain` | `omva-cpu-h261` | `omva-cpu-theora` |
|---|---|---|---|
| codec_name | `rawvideo`, `v210`, `v308`, `v408`, `v410`, `r210`, `r10k`, `hap` | `h261` | `theora` |
| chroma_formats | 0 to 3, with opacity | 1 | 1 to 3 |
| bit_depths | 5 to 16, of which fewer than 8 are returned as 8 | 8 | 8 |
| the largest picture | 16384 on each side | 352x288 | that of the header |
| random_access_only | true | false | false |

containers-spec.md §10 states which pictures `omva-cpu-plain` takes, and its §7 how all three were verified

The backends for AV1, VP9, VP8 and MPEG-2 decode the pictures between two key frames one after the other. They are slower than the decoders of ffmpeg, and black needs more memory with them (comparison-with-ffmpeg.md §4.1).

## 13. Versioning Policy

- The version of this specification is expressed as `major.minor` (this document is 0.5-draft)
- **Changes that increment the minor version**: changes that do not break existing users, such as additions to capability declaration items, additions of error codes, or additions of supported codecs
- **Changes that increment the major version**: changes to the meaning of, or removal of, request/response fields; changes to the meaning of existing error codes; changes to the priority order of selection rules
- State transitions: draft (drafting, unpublished) → published (public; subsequent changes follow the change-management rules above) → superseded (replaced by a new version). While in draft status, the specification may change without notice, but changes are recorded in the change history at the end of this document
- Correspondence with reference implementation versions: at the time of publication, a correspondence table of "specification (version) ⇔ corresponding reference implementation version" is to be appended to this document
## 14. Open Issues

- **Environment Variable Override For Backend Selection**: A means of fixing the selection for testing / CI purposes. Proposal: a component interprets the environment variable `OMVA_VIDEO_BACKEND=<backend_id>`; if the specified backend satisfies the requirements, it is used, and if it does not satisfy them or does not exist, this results in an error rather than silently switching to another backend
- **Runtime Fallback**: Whether to switch to the CPU backend when a selected HW / OS backend fails at runtime (backend_failure) within the range of its capability declaration. Proposal: in this version, do not switch, and surface the error instead (for determinism and to prevent concealment of conformance violations). This is to be reconsidered once track record has accumulated
- **Sequential (Streaming) API (Resolved)**: Resolved in 0.5 by the sequential form of §6.3. The premise that a component can split its requests does not hold for a file with an IDR picture only at the beginning: `black` had to hold every picture of the track there, 938 MB for ten seconds of 1920x1080, against 44 MB with the sequential form
- **Category Assignment Of timeout / cancelled / backend_failure (Resolved)**: By decision D2 of the OMVA Error Taxonomy Registry (0.1), timeout / cancelled have been moved to the new category `aborted`, and backend_failure remains in io_error. This has already been reflected in §9 and §10 of 0.2 of this document
- **Relaxation For Non-IDR Intra Pictures**: §7.4 and §7.7 unify on IDR. Non-IDR I pictures can be decoded without reference, and this is to be reconsidered as an extension of the definition of a random access point if a requirement arises to broaden the scope of frame extraction. For a backend with random_access_only = false, this includes starting a request at a recovery point (recovery point SEI, open GOP), which §7.7 currently refuses with non_idr_start_not_supported. frame needs this since its version 0.3: if a file has an IDR picture only at the beginning, it has to decode everything in front of the picture that it wants
- **Gaps In frame_num And Slice Groups In The Reference Backend**: The v1 reference backend refuses frame_num gaps (when gaps_in_frame_num_value_allowed_flag = 1) and slice groups with backend_failure (§12). Both lie inside the declared profiles. To be resolved either by implementing them or by adding capability declaration items that let the selection rules of §5 classify them as unsupported_format before decoding
- **Unverified Areas Of Inter-Frame Decoding In The Reference Backend**: The four points recorded as not verified in §12 (temporal direct prediction from a co-located picture whose slices used different reference lists; picture-order-count-dependent derivations involving the picture that carried memory_management_control_operation 5; the hand-built tools in combination with CABAC and residual data; comparison of the CABAC context initialisation tables and the tC0 table with the printed primary standard). The first two are to be resolved by the text of the primary standard, as §11 requires for a mismatch against the difference detector, and by a second independent decoder if one becomes available; until then the declaration random_access_only = false rests on the cross-checks listed in §12 and not on these areas
- **Parameter Passing To OS Backends**: Whether the conversion rules from SPS / PPS to format descriptors such as those of VideoToolbox are treated as an internal implementation matter of the backend, or whether the correctness of the conversion is also included as subject to contract conformance. This is to be decided when implementation of the OS backend begins
- **Method Of Stating H.264 Patent / License Information**: Overall Design §5 stipulates that each component must state explicitly "on which rights it rests." Once the distribution form of the reference backend is settled, the wording and scope of this statement are to be examined in detail
- **Passing Of chroma_sample_loc_type**: The chroma sample location information in the SPS VUI is not currently included in the color field. Once a requirement arises for use on the color conversion side (in conjunction with the open issue of the frame extraction specification), this is to be handled as a field addition (a minor change)
- **More Than 8 Bits In Frames**: pictures of HEVC, AV1 and VP9 with more bits are rounded to 8 (§7.8, §7.9). To be resolved with the next item
- **Response Model Extension**: Frames with more than 8 bits are future work (§6.2). Until then they are rounded (§7.8)
## Change History

- 0.21-draft (2027-01-02): uncompressed pictures, Hap, H.261, Theora and animated PNG (§12.6)
- 0.20-draft (2027-01-02): H.264 with up to 14 bits, 4:2:2, 4:4:4, without colours and without loss (§12). Pictures of HEVC, AV1, VP9, VP8 and MPEG-2 are decoded faster, with the same samples
- 0.19-draft (2027-01-02): GIF, WebP, JPEG 2000 and FFV1 (§7.12, §12.6)
- 0.18-draft (2027-01-02): JPEG and PNG (§7.12, §12.6). Frames can have a fourth plane that says how opaque the pixels are
- 0.17-draft (2027-01-02): Frames in 4:2:2, 4:4:4 and 4:4:0 with all their chroma samples (§6.2, §7.8, §12), which were refused before. The luma plane of a stream whose planes are G, B and R is formed from all three (§6.3). Before, G was passed on as luma, so that black reported a magenta picture as black
- 0.16-draft (2027-01-02): Interlaced H.264 (§7.2, §7.6, §12). Slice groups are refused with unsupported_element instead of backend_failure, which reads like a failure of the program
- 0.15-draft (2027-01-02): VP8 and MPEG-2 (§7.10, §7.11, §12.4, §12.5). Frames state whether they are interlaced (§6.2). Nothing changes for the other codecs
- 0.14-draft (2027-01-01): AV1 and VP9 (§7.9, §12.2, §12.3). Nothing changes for H.264 and HEVC
- 0.13-draft (2027-01-01): HEVC (§7.8, §12.1). Nothing changes for H.264
- 0.12-draft (2027-01-01): An end of sequence, or another NAL that says nothing about samples, may stand behind a start code within the length of a slice (§7.2). Before, this was refused with `invalid_bitstream`
- 0.11-draft (2026-12-25): A frame states the shape of its samples and where the chroma samples lie, if the VUI does (§6.2). Cropping that leaves nothing of the picture is an error (§7.3)
- 0.10-draft (2026-12-25): All backends are written for OMVA; OS platforms and hardware are no candidates any more (§1). Nothing else changes
- 0.9-draft (2026-12-25): A backend may decode all pictures of a request side by side, and not only the parts between IDR AUs and pictures that no other one refers to (§8, §10). Within an AU, errors in the headers come before errors in the macroblocks (§8). §12 records how the reference backend does this, and that the deblocking filter takes the chroma offsets from the parameter set of each slice
- 0.8-draft (2026-12-25): A backend may leave out the chroma samples in a request for the luma plane alone, with unchanged errors (§6.3). §12 records how the reference backend does this
- 0.7-draft (2026-12-25): What the standard rules out is refused (§7.6, §9): coefficients and transforms beyond 16 bits, intra prediction from samples that are not available, a wrong start of the arithmetic decoder, and slices that do not end where the next one begins. Slices of redundant coded pictures are left out. §12 records this and the work on the speed of the residual
- 0.6-draft (2026-12-25): In the sequential form, the component may choose each AU by the frames so far, and may ask for the luma plane alone, which is lent without a copy (§6.3). black uses both from its version 0.4 on
- 0.5-draft (2026-12-25): §12 records that the deblocking filter and the prediction from other pictures were written anew for speed, and how this was verified. The contract is unchanged
- 0.5-draft (2026-12-24): The sequential form. A request can hand over its AUs and take its frames one after the other (new §6.3, with changes to §3 and §10, a conformance row in §11, the record of the reference backend in §12 and the resolution of an open issue in §14). black needs it since its version 0.3, so that its memory does not grow with the distance between two IDR pictures. The batch form is unchanged
- 0.5-draft (2026-12-24): A request can ask for its last picture alone. New optional request field last_only (§6.1), with the response that belongs to it (§6.2) and a conformance row (§11). §7.7 states which AUs a component may leave out of a request because nothing refers to them. frame needs both since its version 0.3, to return any picture and not only key frames. The header names the reference implementation, which has existed since version 0.2. A request without the new field has the same response as before; no error code, category or selection priority changed
- 0.4-draft (2026-12-19): Non-reference pictures. §8 gains the rule for decoding a picture that is not used for reference alongside the AUs after it, and for filling the frame of a stored reference picture the same way; §10 states where the deadline and the cancellation signal are checked for such a picture. §12 records how the v1 reference backend does this, how it was verified, and adds the further comparisons of the 0.4 speed work (whole-edge deblocking filters, whole-sample motion compensation, row-wise kernels) with the two shortcuts that rest on the standard
- 0.4-draft (2026-12-19): Parallel processing inside a request. §8 gains the rule for dividing an H.264 request: only at IDR AUs, each part from an empty reference state with the parameter sets in effect at its first AU, frames in the order of §6.2, and on failure the error of serial processing (the AU that fails first in decoding order); timeout and cancelled are outside this identity. §10 states where the deadline and the cancellation signal are checked when parts run in parallel. §12 records that the v1 reference backend decodes IDR-bounded parts on worker threads, how that was verified and what was not, and the speed work on the reference backend, which changes no returned byte. The count of cross-checked libx264 streams in §12 is now 57. No request or response field, error code, category, or selection priority changed
- 0.3-draft (2026-12-18): Inter-frame decoding. Added §7.7 (reference state belongs to the request; the first AU must be an IDR AU, otherwise unsupported_format / non_idr_start_not_supported; a missing reference picture and a disallowed frame_num gap are corrupt_file / invalid_bitstream; one frame per AU). §7.6 now names inter prediction and what it rests on as part of the normative process. §12: the v1 reference backend declares random_access_only = false and records its two explicit refusals (frame_num gaps when allowed by the SPS, slice groups). §9 gains the new code non_idr_start_not_supported (thirteen codes introduced by this specification) and references Registry 0.2; §11 gains the corresponding conformance rows; §14 gains three open issues. §12 also records the verification status of inter-frame decoding: what was cross-checked against the difference detector and the four points that were not. §7.4 and stage 7 of §5.2 are unchanged and continue to apply to random_access_only backends. No existing code, category, or selection priority changed
- 0.2-draft (2026-12-09): Resolved review findings #19-#23. (#19) §5.1 rewritten to define the requirement-derivation procedure normatively (slice-header parsing of the first AU, PPS/SPS resolution, SPS field parsing per §7.3), performed by the component; §5.1/§5.2 now state that selection errors are issued by the component and decoding errors by the selected backend, and that a derivation failure returns corrupt_file / invalid_bitstream before selection. (#20) §5.4 rewritten: on activation of an in-band SPS, the selected backend applies the §5.2 stage order against its own declaration only and returns the first uncovered stage's code, issued by the selected backend. (#21) §5.1 adds the derived requirement "whether the request contains a non-IDR AU" (determined per §7.4), and §5.2 gains stage 7 returning inter_frame_not_supported when every covering backend is random_access_only; §9 and §11 updated for the two issuance points of that code. (#22) §4 restricts capability declarations in this version to chroma_formats = {1} / bit_depths = {8}, the range the §6.2 response model can represent (a broader declaration is a backend conformance violation, not an input error); §14 records the response-model extension as an open issue. (#23) §7.3 defines the chroma sample correspondence between the decoded picture and the §6.2 U/V planes for 4:2:0, including odd display dimensions, making the §8 byte-exact criterion and the frame specification's chroma indexing well-defined. No error code, category, or selection priority changed
- 0.2-draft (2026-12-09): §9 restructured into the Registry §6 two-part form (part 1: referenced codes with their occurrence conditions; part 2: the twelve codes this specification introduces). Registry name unified to "OMVA Error Taxonomy Registry". No code, category, or occurrence condition changed in the specification. As an implementation follow-up in this same revision, the reference backend, which previously returned `timeout` with category io_error, now returns category `aborted` per Registry Decision D2. One known gap is recorded honestly: the reference backend does not yet expose a cancellation token, so `cancelled` cannot occur in the v1 reference backend; the contractual provision of §10 is unchanged. This completes the Registry §7 migration for this specification.

- 0.2-draft (2026-12-07): Migration to the OMVA Error Classification Registry (0.1). `timeout` / `cancelled` were moved from `io_error` to the new category `aborted` (registry decision D2; Fable review comment #30). The condition "`codec` has an undefined value" was removed from the triggering conditions of `invalid_request`, and the validation order (structural validation → selection rules) under which an undefined `codec` results in `unsupported_codec` was made explicit in §6.1 (decision D5; comment #39). A list of codes newly defined by this specification was added to §9, and the open issue regarding category assignment in §14 was recorded as resolved
- 0.1-draft (2026-12-07): Initial version. Concretized as a contract the backend policy of Overall Design v0.3 §5 (candidates are OS platforms, hardware, and in-house implementations; ffmpeg / libav-family implementations are not included; a two-tier fallback). Defined capability declaration, selection rules (including staged error determination), the batch-style request/response model, exact pixel match, and hang countermeasures, and defined the conformance profile of the v1 reference backend (pure Rust CPU, H.264, IDR only, 4:2:0, 8bit) in §12
