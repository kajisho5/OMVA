# OMVA Video Decode Backend Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA Video Decode Backend Contract Specification |
| Version | 0.1-draft (2026-12-07) |
| Status | **Draft, unpublished**. The first contract specification for the decode infrastructure, based on Overall Design v0.3 §5 (Codec and Backend Policy) and §8 (OMVA as a Standard) |
| Reference implementation | None (this specification precedes it). The first implementation is to be a pure Rust, CPU backend conforming to the v1 conformance profile in §12 |
| Primary standard references | ITU-T H.264 / ISO/IEC 14496-10 (H.264 encoding/decoding process), ISO/IEC 14496-15 (avcC / AVCDecoderConfigurationRecord and NAL length format), ISO/IEC 14496-12 (ISO BMFF; container-side reading is specified by the probe contract specification §5) |

## 1. Positioning of this specification

- This specification defines the **invocation contract** between OMVA components (the requesting side) and video decoder implementations (backends). The contract covers: what is accepted (the request), what is returned (the response), how failure occurs (errors), and how a backend is selected. The decoding algorithm itself is defined by the H.264 primary standard and is not redefined by this specification
- This contract is not an inter-process protocol. A backend is an implementation module linked into the component binary, and data is passed as in-memory byte strings (Overall Design §3-1, "library calls are authoritative"). Forms that launch a process, or that pass data via files or the network, are out of scope for this contract
- **Backend candidates** are OS platforms (VideoToolbox / Media Foundation, etc.), hardware, and in-house implementations (Overall Design §5). **ffmpeg / libav-family implementations must not be incorporated as a backend.** This is a mandatory condition for conformance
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
| IDR access unit | An AU in which every slice of the picture is an IDR slice (H.264 nal_unit_type = 5). Non-slice NAL units such as SPS / PPS / SEI / AUD may coexist |
| Frame | The decoded pixels and accompanying information for one picture (§6.2). It refers to the pixels of the display region (after frame cropping is applied) |

## 3. Invocation Model

- Invocation is **batch-oriented**: in a single request, the component passes the configuration record and the entire sequence of AUs, and the backend returns the entire sequence of decoded frames. Sequential (streaming) invocation is out of scope for this version (§14)
- A request is **all-or-nothing**: if an error occurs while processing a request, the backend must not return any frames, and must return a structured error as defined in §9. It must not return a partial sequence of frames as a success
- A backend must not access files, the network, environment variables, or the current time. The only input is the byte strings and values contained in the request
- A backend must be independent per request: processing of one request must not affect the results of other requests. The ability to process multiple requests concurrently (concurrency safety) is required as a premise for parallel execution on the component side. A backend must not hold mutable state that persists across requests
- A backend must not launch an external process. An OS-platform backend calling an OS framework does not constitute launching an external process

## 4. Capability Declaration

A backend must declare the following items for each codec. The declaration must be obtainable as a value, and the component cross-checks it against the selection rules of §5 for each request.

| Item | Type | Meaning |
|---|---|---|
| backend_id | string | Uniquely identifies the backend. Consists only of lowercase ASCII alphanumerics and hyphens (`-`). Example: `omva-cpu-h264`, `videotoolbox` |
| kind | enum | One of `cpu` (in-house CPU decoding), `os` (delegation to an OS platform), or `hw` (hardware decoding) |
| codec | string | The name of the supported codec. Uses the same vocabulary as the codec_name mapping in the probe contract specification §5.5. Only `h264` is defined in this version |
| profiles | array of integers | The list of supported H.264 profile_idc values (e.g., 66 = Baseline, 77 = Main, 100 = High) |
| chroma_formats | array of integers | The list of supported chroma_format_idc values (0 = monochrome, 1 = 4:2:0, 2 = 4:2:2, 3 = 4:4:4) |
| bit_depths | array of integers | The list of supported bit depths. Applies to both luma and chroma (§7.3) |
| max_width / max_height | integer | The upper bound (in px) of decodable encoded frame dimensions (before cropping, per the formula in §7.3) |
| interlaced | boolean | Whether streams with frame_mbs_only_flag = 0 (including field pictures and MBAFF) are supported |
| random_access_only | boolean | If true, this backend accepts only IDR AUs (§7.4) |

- A backend declaring H.264 must support CAVLC decoding. A backend whose profiles includes 77 (Main) or 100 (High) must also support CABAC decoding. This is not a declared item, but a conformance condition for the H.264 declaration
- A backend must not implicitly support items not present in its capability declaration. For input outside the declared range, erroring out per the rules of §5 is the correct behavior; a backend must not silently degrade, such as by falling back to a lower-precision path

## 5. Backend Selection Rules

### 5.1 Deriving the Requirements of the Requesting Side

The component derives the following requirements from the SPS contained in the request's configuration record (the SPS referenced by the picture of the first AU; see §7.3 for derivation details): codec (the request's codec value itself), profile_idc, chroma_format_idc, bit depth (luma / chroma), coded frame dimensions, and interlaced requirement (frame_mbs_only_flag).

- Judgment is based on profile_idc alone; constraint flags (constraint_set*_flag) do not relax the requirement
- Requirement derivation **must** be performed before decoding begins, and the dimension upper-bound check **must** also be performed before allocation (this prevents unbounded allocation based on untrusted header values)

### 5.2 Narrowing the Candidates and Determining the Error

A candidate is a backend whose capability declaration covers all of the requirements in §5.1. If there are no candidates, the error to return **must** be determined by the following staged narrowing (this provision exists to make the determination unambiguous; it checks, in order from the top, whether a backend exists that can be narrowed down to that stage):

| Stage | Condition | Error (§9) |
|---|---|---|
| 1 | No backend declares the codec | unsupported_format / unsupported_codec |
| 2 | No backend covers profile_idc | unsupported_format / unsupported_profile |
| 3 | No backend covers chroma_format_idc | unsupported_format / unsupported_chroma_format |
| 4 | No backend covers the bit depth | unsupported_format / unsupported_bit_depth |
| 5 | No backend covers the dimension upper bound | unsupported_format / dimensions_exceeded |
| 6 | No backend covers the interlaced requirement | unsupported_format / interlaced_not_supported |

### 5.3 Priority Order

When there are multiple candidates, the selection **must** be uniquely determined by the following:

1. Priority order of kind: `hw` → `os` → `cpu` (the fast path is prioritized, with CPU as the final tier; this is the contractual substance of the two-tier structure)
2. Within the same kind, the backend_id that is smaller in byte order (lexicographic order) is selected

- Selection is performed per request, and the selected backend_id **must** be included in the response and returned (§6.2). The component **must** record it in its own report (observability)
- Selection is performed only once, at the start of the request. **The component must not silently switch to a different backend partway through processing.** If the selected backend returns an unsupported_* error for input that is within the scope of its capability declaration, that is a conformance violation by that backend, and the component surfaces the error as is (it does not hide it by switching)

### 5.4 Requirement Changes Mid-Request

If an in-band SPS (§7.5) becomes active partway through a request, and the requirements of the new SPS exceed the capability declaration of the selected backend, an error determined by the same staged rules of §5.2 **must** be returned at that point. The response is all-or-nothing, and even the preceding frames are not returned (§3).

## 6. Request and Response Data Model

### 6.1 Request

| Field | Type | Required | Meaning |
|---|---|---|---|
| codec | string | Required | Codec name. In this version, only `h264` is defined |
| config | Structure of §7.1 | Required | Configuration record |
| access_units | array | Required | Elements are { data: byte string, pts: i64, dts: i64 }. There **must** be at least one element. Each AU is arranged in decoding order |
| timescale | u32 | Required | Unit of pts / dts (ticks per second). **must** be 1 or greater |
| deadline_ms | u64 | Optional | Allowed elapsed time from the start of the request (milliseconds). Unlimited if omitted. See §10 for the meaning |

- pts / dts are values that the backend **must not** interpret or convert, and are used only for passing through to frames (§6.2). Reordering (arranging into display order) is the responsibility of the backend
- Structural invalidity (access_units being empty, timescale being 0, missing required elements of config, etc.) is treated as invalid_argument / invalid_request (§9). Problems with the contents of the byte strings are governed by the provisions of §7

### 6.2 Response

The response is { backend_id: string, frames: array of frames }. Each frame has the following fields:

| Field | Type | Meaning |
|---|---|---|
| source_index | u32 | The position (0-based) within the request's access_units of the AU that produced this picture |
| pts | i64 | The pts of that AU, returned as-is (no conversion) |
| random_access | boolean | Whether that picture is an IDR picture |
| width / height | u32 | Display dimensions (after frame cropping is applied, per the formula in §7.3) (px) |
| pixel_format | string | In this version, only `yuv420p8` (YUV 4:2:0, 8-bit, planar format) |
| planes | array of 3 elements | In order Y / U / V. Each element is { data: byte string, stride: u32 }. The dimensions of Y are width × height, and those of U / V are ceil(width/2) × ceil(height/2). The length of data **must** be stride × plane height, and stride **must** be greater than or equal to the plane width |
| color | object | Color information obtained from the SPS's VUI. { colour_primaries: u8 (optional), transfer_characteristics: u8 (optional), matrix_coefficients: u8 (optional), full_range: boolean }. If there is no VUI, or the corresponding parameter is absent, that field is omitted, and full_range is set to false |

- frames **must** be arranged in **display order** (ascending pts). Among frames with the same pts, source_index ascending order is used
- All pictures produced by the AUs contained in the request **must** be included in the response. There **must not** be any frame that remains held internally and fails to be output at the end of the request (because this is batch-oriented, flushing occurs simultaneously with request completion)
- The pixel values themselves are subject to the exact-match requirement of §8, and are passed only in the form of pixel_format and planes. Color conversion (such as conversion to RGB) is not the job of the backend; it is performed by the consuming component using color

## 7. H.264-Specific Provisions

### 7.1 Configuration Record (config)

The H.264 config consists of:

| Field | Type | Meaning |
|---|---|---|
| sps | array of byte strings | Content of the SPS NAL unit (the NAL body, not including the start code or length prefix). One or more elements |
| pps | array of byte strings | Content of the PPS NAL unit (same as above). One or more elements |
| nal_length_size | integer | Number of bytes of the NAL length prefix within an AU. **must** be one of 1 / 2 / 4 |

- The provenance of the config (extraction from the avcC of MP4/MOV) is specified by the contract specification of the consuming component. This contract only specifies receiving it in the above form
- A request in which sps or pps is an empty array is invalid_argument / invalid_request

### 7.2 Internal Structure of an Access Unit

The data of an AU is a concatenation of length-prefixed NAL units:

- Each NAL consists of "a nal_length_size-byte big-endian length + a byte string of that length (the NAL body)"
- If the length exceeds the remaining number of bytes, it is corrupt_file / truncated
- A NAL with a length of 0 is corrupt_file / invalid_bitstream
- An AU whose data is 0 bytes is corrupt_file / truncated
- The handling of NALs that do not affect pixels (AUD, SEI, filler, etc.) follows the provisions of the H.264 primary standard. The in-band occurrence of SPS / PPS is covered in §7.5

### 7.3 Derivation from the SPS

Requirement derivation (§5.1) and frame dimensions are determined from the SPS referenced by the picture (determined via the PPS), as follows:

- **Encoded frame dimensions**: frame_width = (pic_width_in_mbs_minus1 + 1) × 16, frame_height = (2 − frame_mbs_only_flag) × (pic_height_in_map_units_minus1 + 1) × 16
- **Display dimensions**: width = frame_width − (crop_left + crop_right) × sub_width_c, height = frame_height − (crop_top + crop_bottom) × sub_height_c. Here, crop_* is frame_crop_offset (all zero when frame_cropping_flag = 0), and sub_width_c / sub_height_c are values determined from chroma_format_idc; for 4:2:0 (chroma_format_idc = 1), sub_width_c = 2 and sub_height_c = 2 × (2 − frame_mbs_only_flag). The pixels of the output frame **must** be the rectangle of this display size (cropping is applied by the backend)
- **Bit depth**: luma is bit_depth_luma_minus8 + 8, chroma is bit_depth_chroma_minus8 + 8. The determination in the fourth step of §5.2 is made for both, and if either one is not covered, it is unsupported_bit_depth
- A request must not be rejected on the grounds of level_idc
- If the syntax of the SPS itself violates the H.264 provisions, it is corrupt_file / invalid_bitstream

### 7.4 IDR-Only Backends (random_access_only)

- A backend with random_access_only = true decodes only IDR AUs. If a request contains even one non-IDR AU, that request **must** fail with unsupported_format / inter_frame_not_supported (it must not be partially decoded and returned)
- **An intra picture that is not an IDR (a non-IDR I picture) is also not an IDR.** Even though it can be decoded without reference pictures, this contract unifies the definition of a random access point to IDR, and a non-IDR I picture is treated as inter_frame_not_supported (consideration of relaxing this is in §14)
- The determination of slice type is based on the NAL header and the slice header (first_mb_in_slice, slice_type, and resolution of PPS/SPS references). If the bitstream is too corrupted to determine this, it is invalid_bitstream

### 7.5 In-Band SPS / PPS

- SPS / PPS NALs appearing within an AU **must** be processed exactly as provided by the H.264 primary standard (including the timing of activation). In-band parameter sets with content identical to the SPS / PPS of the configuration record **must** be accepted as-is
- Re-determination of requirements accompanying the activation of a new SPS follows §5.4

### 7.6 Decoding Process

- The decoding procedure and pixel derivation (including intra prediction I_4x4 / I_16x16 / I_PCM, the inverse transform, and the deblocking filter) are exactly the normative decoding process defined by the H.264 primary standard. This specification does not restate it
- **The deblocking filter is part of the normative process, and omitting or approximating it is a violation of the exact-match requirement in §8.** Regardless of whether CABAC or CAVLC entropy coding is used, the decoded pixels **must** be identical

## 8. Exactness and Determinism

- **Exact pixel match**: For input within the range of the capability declaration, the pixels returned by the backend **must match byte-for-byte** the pixels defined by the decoding process of the H.264 primary standard. Any approximation, difference in rounding, or omission of a filter is a conformance violation. Because H.264 decoding is deterministically defined, this requirement can be verified regardless of the implementation method
- A backend that cannot achieve an exact match within the range of its declaration must not declare that range (narrowing the declaration is the correct response; it is not permitted to widen the supported range by reducing accuracy)
- **Determinism**: For the same request, the same response **must** always be returned byte-for-byte. Pixels must not change depending on the execution environment (CPU type, number of threads, etc.)
- **Parallelization**: Parallel processing, such as by time chunks, is only permitted when it produces a byte-for-byte identical result to sequential processing. Parallelization in a form where boundaries cannot be verified must not be performed (overall design §3-3)
- Because of the exact-match requirement, it is structurally impossible for pixels to change depending on backend selection (§5.3). Therefore, the output pixels of a component do not depend on the backend selection outcome (environmental differences)

## 9. Error Classification

Failures are returned in the form of the structured error common to the OMVA family. The contract includes **category, code**; the wording of the human-facing message is not part of the contract (the overall shape of the classification scheme is the same as probe contract specification §9).

| category | code | Condition |
|---|---|---|
| invalid_argument | invalid_request | The structure of the request is invalid: access_units is empty, timescale is 0, config's sps / pps is empty, nal_length_size is other than 1 / 2 / 4, codec is a value not defined by this specification |
| unsupported_format | unsupported_codec | No backend declares the codec (§5.2, stage 1) |
| unsupported_format | unsupported_profile | No backend covers profile_idc (stage 2) |
| unsupported_format | unsupported_chroma_format | No backend covers chroma_format_idc (stage 3) |
| unsupported_format | unsupported_bit_depth | No backend covers the bit depth (either luma or chroma) (stage 4) |
| unsupported_format | dimensions_exceeded | The encoded frame dimensions exceed the declared upper bound of every backend (stage 5) |
| unsupported_format | interlaced_not_supported | No backend covers streams with frame_mbs_only_flag = 0 (stage 6) |
| unsupported_format | inter_frame_not_supported | A request directed at a random_access_only backend contains a non-IDR AU (§7.4) |
| corrupt_file | invalid_bitstream | The bitstream violates H.264 syntax: a NAL of length 0, an SPS syntax violation, an unresolvable slice header, a referenced PPS / SPS that is absent |
| corrupt_file | truncated | Truncation such as a NAL length prefix exceeding the remainder of the AU, or an AU data of 0 bytes |
| io_error | timeout | deadline_ms (§10) was exceeded |
| io_error | cancelled | Cancellation (§10) was detected at an AU boundary |
| io_error | backend_failure | An internal backend failure (e.g., an OS framework error) that cannot be classified under any of the above |

- When an error occurs, no frame **is returned** (all-or-nothing, §3). The principle of leaving no artifact that has failed validation works doubly here, together with the component's exit-side validation.

## 10. Hang Countermeasures (Timeout and Cancellation)

- When deadline_ms is specified in the request, the backend **must** check the elapsed time **at every AU boundary**; if it has been exceeded, it **must not** begin processing that AU and **must** return io_error / timeout. deadline_ms = 0 is treated as "already exceeded at the start."
- A component can attach a cancellation signal (cancellation token) to a request. The backend **must** check it at every AU boundary and, if cancelled, **must** return io_error / cancelled.
- Decoding a single AU is itself a finite computation, and the backend **must not** wait indefinitely on external factors (device responses, the network, etc.). Even when an OS / HW backend exceeds the deadline while waiting for a framework response, it is the backend's responsibility to return timeout.
- All-or-nothing is maintained for timeout / cancelled as well (no frame is returned).

## 11. Conformance Tests (Verifiability)

Conformance is judged by the ability to test each provision using the following correspondence table. Meaning of the Method column: "Cross-check" = a complete cross-check against reference pixels for fixed input; "Definition-based" = confirmation on small inputs where the expectation can be derived from the definitions of the primary standard and this specification; "Reproduction" = confirmation of the category/code on an input crafted to create the condition.

| Provision | Verification viewpoint | Method |
|---|---|---|
| §4 Capability declaration | All declared items can be obtained as values and used for the cross-check in §5 | Definition-based |
| §5.2 Staged errors | For SPS fixtures in which each of the profile / chroma / bit_depth / dimensions / interlaced requirements is, one at a time, placed outside what is declared, the corresponding code is returned. When multiple requirements fail simultaneously, the code of the higher-priority stage is returned | Reproduction |
| §5.3 Determinism of selection | For the same environment and the same request, the selected backend_id is always identical. The priority order of kind and lexicographic order among ties take effect | Definition-based |
| §6.2 Display order | For a request containing B pictures (on a backend that is not random_access_only), frames are ordered in ascending pts, and no held frame remains at the end | Cross-check |
| §7.2 AU structure | Length overrun → truncated, a NAL of length 0 → invalid_bitstream, an empty AU → truncated | Reproduction |
| §7.3 Dimensions and cropping | For an SPS fixture with frame_cropping, the display dimensions and pixel rectangle match the formulas | Definition-based, cross-check |
| §7.4 IDR-only restriction | A request containing a non-IDR AU → inter_frame_not_supported (no frame is returned). The same holds even for a non-IDR I picture | Reproduction |
| §7.5 In-band SPS | A fixture in which the SPS switches partway through is decoded correctly. A switch that exceeds the requirements results in the code of §5.2 | Cross-check, reproduction |
| §7.6 / §8 Exact match | For fixtures covering Baseline / Main / High, CABAC / CAVLC, I_4x4 / I_16x16 / I_PCM, and many boundaries where deblocking takes effect, the result matches the reference pixels byte-for-byte | Cross-check |
| §8 Determinism | Running the same request twice, the response matches byte-for-byte. Parallel execution also matches serial execution | Cross-check |
| §10 Hang countermeasures | deadline_ms = 0 → timeout (no frames). Causing the deadline to be exceeded partway through a large request, and confirming it stops at an AU boundary | Reproduction |
| §9 All-or-nothing | For a request in which a middle AU is corrupt, not a single frame is returned | Reproduction |

- **Source of reference pixels (transition period)**: During the transition period, ffmpeg's raw pixel output (yuv420p) is used as a difference detector. However, this is not a "ground truth" but a detector of discrepancies; the arbitration of mismatches is performed against the text of the H.264 primary standard (Overall Design §6-5, §8). In the final form, this will be replaced by a specification-based test suite grounded in conformant bitstreams derived from the primary standard (such as ITU-T's H.264 conformance test material).
- **Seeded-defect**: When a deliberate defect is seeded into a backend (e.g., omitting deblocking, skipping one CABAC context update, ignoring cropping), it is confirmed that the above tests detect it and fail. A test that cannot detect it is deemed insufficient as a test (VDC discipline, Overall Design §6).

## 12. Conformance Profile of the v1 Reference Backend

The first implementation (the reference backend) is defined as having the following capability declaration against this contract:

| Item | Value |
|---|---|
| backend_id | `omva-cpu-h264` |
| kind | `cpu` (pure Rust, no external crates, in-house implementation) |
| codec | `h264` |
| profiles | 66 (Baseline), 77 (Main), 100 (High) |
| chroma_formats | 1 (4:2:0) only |
| bit_depths | 8 only |
| max_width / max_height | 8192 / 8192 |
| interlaced | false |
| random_access_only | true (IDR AU only) |

- As a consequence of this declaration, anything other than 4:2:0 / 8-bit results in unsupported_chroma_format / unsupported_bit_depth, interlaced content results in interlaced_not_supported, and non-IDR AUs result in inter_frame_not_supported. All of these are explicit statements of non-support, not silent degradation.
- The declared values (especially the dimension upper bounds) **must** be within the range the implementation can actually satisfy. If the declaration is broadened in a future version, it is conditional on passing the conformance tests (§11) extended to cover the broadened range.

## 13. Versioning Policy

- The version of this specification is expressed as `major.minor` (this document is 0.1-draft)
- **Changes that raise the minor version**: changes that do not break existing users, such as additions to capability declaration items, additions of error codes, or additions of supported codecs
- **Changes that raise the major version**: changes to the meaning of, or removal of, request/response fields, changes to the meaning of existing error codes, changes to the priority order of the selection rules
- Status transitions: draft (drafting, unpublished) → published (published; subject to the change management above thereafter) → superseded (replaced by a new version). While in draft status, the specification may change without notice, but changes must be recorded in the Change History at the end of this document
- Correspondence with reference implementation versions: at the time of publication, a correspondence table of "specification (version) ⇔ corresponding reference implementation version" must be appended to this document

## 14. Open Questions

- **Environment variable override for backend selection**: a means of pinning the selection for testing/CI purposes. Proposal: a component interprets the environment variable `OMVA_VIDEO_BACKEND=<backend_id>`, and if the specified backend covers the requirements, it is used; if it does not cover them or does not exist, this results in an error rather than silently switching to another backend
- **Runtime fallback**: whether to switch to the CPU backend when a selected HW / OS backend, within the scope of its capability declaration, fails at runtime (backend_failure). Proposal: in this version, do not switch, and instead surface the error (for determinism and to prevent hiding a conformance violation). This will be reconsidered once there is operational track record
- **Sequential (streaming) API**: whether a call style that streams long-form material on a per-AU basis is needed. Currently only the batch style exists, on the premise that the component side can work around this by splitting requests; this will be reconsidered depending on measured memory usage
- **Category assignment of timeout / cancelled / backend_failure**: in this version these are placed under io_error, but semantically they are not failures of input/output itself. This will be reconsidered, including the possible introduction of a dedicated category, when the overall classification scheme is specified (the same issue as the open question in the probe contract specification §13)
- **Relaxation for non-IDR intra pictures**: §7.4 unifies on IDR. Non-IDR I pictures can be decoded without reference pictures, and this will be reconsidered as an extension of the definition of random access points if a requirement arises to broaden the scope of frame extraction
- **Parameter passing to OS backends**: whether the rules for converting SPS / PPS into OS format descriptors such as those for VideoToolbox are to be treated as an internal implementation matter of the backend, or whether the correctness of the conversion is also subject to contract conformance. This will be decided when implementation of the OS backend begins
- **How to state H.264 patent/licensing information**: the overall design §5 stipulates that each component must state "which rights it relies upon." The wording and scope of this statement will be examined once the distribution form of the reference backend is settled
- **Passing of chroma_sample_loc_type**: the chroma sample location information in the SPS VUI is not currently included in the color field. Once a requirement emerges for its use on the color conversion side (linked to the open question in the frame extraction specification), this will be handled as a field addition (a minor change)

## Change History

- 0.1-draft (2026-12-07): Initial version. Concretized as a contract the backend policy of the overall design v0.3 §5 (candidates are the OS platform, HW, and in-house implementation; ffmpeg / libav-based implementations are not included; a two-tier fallback). Defined the capability declaration, selection rules (including staged error determination), the batch-style request/response model, exact pixel match, and hang countermeasures, and defined the conformance profile of the v1 reference backend (pure Rust CPU, H.264, IDR only, 4:2:0, 8-bit) in §12
