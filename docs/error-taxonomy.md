# OMVA Error Taxonomy Registry

| Item | Content |
|---|---|
| Document name | OMVA Error Taxonomy Registry |
| Version | 0.14-draft (2027-01-02) |
| Status | **Draft, unpublished**. Drafted as the single source of truth for the error taxonomy of the OMVA family, in response to Fable review (2026-12-07) finding #1 |
| Reference implementation | None. This document defines the taxonomy and does not follow the actual behavior of any specific implementation; each component's implementation must conform to both its own component specification and this document. As of this writing, the component implementations already return the categories and codes registered here as structured errors |
| Referenced documents | Overall Design v0.3 (§2.1 Principle 4 "Failures are classified and returned"), probe contract specification 0.4, movie model specification v0.6, Stage 2 specification (remux) v0.4, cut / extract / join component specification v0.2, decode contract specification 0.5, loudness component specification v0.5, silence component specification v0.2, video decode backend contract specification 0.5, frame contract specification 0.3, analyze contract specification 0.5, black contract specification 0.3 |

## 1. Positioning of This Specification

- This document is the **single source of truth for the error taxonomy (categories and codes)** used by all components of the OMVA family. Only this document defines the semantics of categories, the definitions of codes, and whether retries are permitted. Each component specification only references the codes registered in this document and defines the occurrence conditions for that component; a component specification must not redefine the meaning of a code or issue an unregistered code
- Background of drafting: Previously, the overall picture of the taxonomy was shown only non-exhaustively as a "reference" in probe contract specification §9, and the full specification of the taxonomy was deferred as something "to be addressed in a separate document." With that separate document never having been created, subsequent specifications each issued new codes independently, and in practice this resulted in separate codes for the same concept (`decode_required` and `requires_video_decode`), differing occurrence conditions for codes of the same name (`unsupported_codec`), and drift in category membership (write failures being folded into `write_failed` versus `io_error`) (Fable review findings #1, #3, #24, #30, #32, #39). As the source of truth, this document resolves these issues through the decisions in §5
- Declaration of conformance: For a component specification or implementation to state that it "conforms to the OMVA error taxonomy" means that it specifies the version of this document, uses only the categories and codes registered in that version's registry (§4), and uses each code with exactly the meaning defined in this document
- Normative language: Provisions in this specification written as "**must**" or "**must not**" are mandatory conditions for conformance. "**is returned**" and "**is omitted**" define observable behavior of a conforming implementation
- What this document does not cover: The handling of output files upon failure (whether to delete or retain them) is not part of the taxonomy but is a contractual matter for each component, and is not defined in this document. Unifying file handling across the family upon validation failure is a separate issue (Fable review finding #4)

## 2. Common Framework

### 2.1 How Errors Are Returned

- A failure is returned to standard error as a single line of JSON (terminated by a newline) in the following form (always JSON, regardless of the value of the report's `--format`):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable explanation>"},"omva":{"component":"<component>","version":"<version>","output_version":1}}
```

- What is included in the contract is **category, code, and exit code**. The message is a human-readable explanation, and its wording is not part of the contract (implementations may vary it). However, matters that §5 decisions have made mandatory to state in the message (e.g., explicitly stating that no resolution exists) are part of the contract to that extent
- An error can have one more field, `details`: an object with the particulars of the failure for programs, such as the number of the track or the permitted range. It is optional. Each component specification states for which codes it returns `details` and which fields it has. A caller must not need it to tell the type of failure
- On success, a structured error is not returned. On failure, the report (standard output) is not returned (except where a component specification provides otherwise)
- **Every failure is returned in this form**, also a defect of the component itself (`internal_error`) and a report that cannot be written (`write_failed`). A component must not end with another exit code than those of §2.2, and must not write anything else about the failure to standard error. The exceptions are the cases in which the operating system ends the process: the memory or the stack is exhausted, or a signal arrives
- **A failure leaves no output behind.** What was written until then is a temporary file, which is deleted. The only exception is a report that cannot be written after the output file is complete: the file has been checked and stays

### 2.2 Exit Codes

| Situation | Exit Code |
|---|---|
| Success | 0 |
| Processing failure (structured error) | 1 |
| Argument syntax error (usage error) | 2 |

- The exit code is fixed to these three values. Exit codes must not be differentiated by category (§5 Decision D7). The distinction between types of failure is made by category and code
- A usage error is returned like any other (§2.1), with the category and the code `usage`. Until 0.11 it was a line of text, which a program could not read. The occurrence conditions for usage errors (the enumeration of argument syntax errors) are defined by each component specification

### 2.3 Where Codes Appear

- Codes appear in two places:
- **Overall error**: returned in the form shown in §2.1 as a failure of the component as a whole
- **Within a section**: for components that return partial results, such as analyze, appearing as the reason for `unavailable` for a section or element. A code within a section does not become an overall error
- Regardless of which location it appears in, the meaning of a code must be identical to the definition in this document. In the registry (§4), the "Used by components" column must explicitly note cases where the code appears within a section
- Two codes can be returned by every component as an overall error, for the same reason in each: `not_unicode` and `internal_error`. The component specifications do not repeat them

### 2.4 Notation for Retry Eligibility

The "Retry" column of the registry is written using the following vocabulary:

| Notation | Meaning |
|---|---|
| Not possible | The same input and the same arguments will always result in the same failure. Retrying must not be done |
| Possible (fix arguments) | May succeed if the arguments/parameters are changed |
| Possible (prerequisite processing) | May succeed if the specified prerequisite processing (e.g., decoding) is performed first |
| Possible (change conditions) | May succeed if execution conditions are changed, such as extending the deadline or splitting the processing |
| Depends on cause | May succeed if the cause of the failure (disk space, permissions, etc.) is resolved. Retrying under the same conditions is not effective |
| Automatic retry not possible | Not a failure, or is a matter of the caller's intent. Must not be retried automatically |

### 2.5 The Head of Every Result

Every report and every error says which component returned it, so that a caller that keeps results can read them later:

| Field | Meaning |
|---|---|
| component | The name of the component, as it is called |
| version | The version of OMVA |
| output_version | The version of the output format, an integer. It is 1 |

- **JSON**: the first member of the report, `"omva": { "component": "cut", "version": "0.1.0", "output_version": 1 }`. In an error the same member follows `error`
- **XML**: three attributes of the root element, in front of its others
- **CSV**: the first row, `omva,<component>,<version>,<output_version>`
- output_version is raised if a field is removed or renamed or gets another meaning. It is not raised if a field, a row or an element is added, so **a caller must pass over what it does not know**
- A component that writes its report into a file (`analyze --output`) writes the head into this file as well
- **Every report has `verified: true` and `checks`**, the list of what was compared, each with name, expected, actual and ok. The component specifications say which checks there are. A report whose checks do not hold is not returned (§3.6). In CSV, each check is a row `check,name,expected,actual,ok`, and the last row is `verified,true`. In XML, `verified` is an attribute of the root element. The only exception are the operations of share that do no more than change or return the state of a job (take, done, give-up, reopen and status)

## 3. Definition of Categories

Categories are limited to the following 7. The establishment of new categories is performed only through a major change to this document (§6).

### 3.1 usage (Argument Syntax Error)

- **Meaning**: The shape of the call's arguments itself is broken (number of positional arguments, unknown options, missing values, value grammar violations). A failure that has not reached either the input data or processing
- **Return method**: An error with the code `usage`, whose `details` always have the field `usage`, the form that the call must have, and exit code 2 (§2.2). The message names the reason only if it is certain: that there are no arguments, or which option the component does not have
- **Retry principle**: Can be retried if the arguments are corrected

### 3.2 io_error (Input/Output Failure)

- **Meaning**: Failure of input/output itself, such as files, devices, or output destinations. Includes input read failures, failures caused by the state of the output destination (already exists, is identical to the input), output write failures, and failures of the execution infrastructure (internal to the backend) that cannot be classified elsewhere
- **Attribution decision**: `output_exists` and `output_is_input` are placed in this category. Reason: the state of the output destination is a filesystem state, not an invalidity of the argument value itself (even with the same argument, success or failure can change depending on timing or the behavior of other processes — this is a failure dependent on the state of input/output). That the issue can be resolved by the argument is not grounds for changing the attribution (response to the point raised in Fable review comment #1)
- **Retry principle**: Differs by code (see registry). Retrying under the same conditions is rarely effective

### 3.3 unsupported_format (Outside Supported Range)

- **Meaning**: The format, codec, or configuration of the input (or request) is outside the supported range of that component. Used when the input is not "broken" but rather "cannot be handled." If the structure is broken after reading on the assumption that the format is supported, it is corrupt_file; the two must not be confused
- When resolvable by prerequisite processing, the code for guiding that (`decode_required`) is placed in this category
- **Retry principle**: Not possible with the same input. This does not apply to codes resolvable by prerequisite processing

### 3.4 corrupt_file (Input Corruption)

- **Meaning**: As a result of reading the input on the assumption that it is in a supported format, it violates the structure, syntax, or declarations of that format (it is corrupted). Includes exceeding declared ranges, missing required elements, invalid header values, and bitstream syntax violations
- **Retry principle**: Not possible with the same input

### 3.5 invalid_argument (Invalid Argument/Request)

- **Meaning**: Not the input data, but the call's arguments or request parameters are invalid. Includes out-of-range values and invalid request structure (empty, zero, outside enumeration). This is a failure that can occur even when the input data is normal, distinguishing it from corrupt_file
- Boundary with usage (§3.1): when the "shape" of the argument itself is broken, it is usage; when the "shape is correct but the value is out of range or structurally invalid," it is invalid_argument
- **Retry principle**: Can be retried if the argument/request is corrected

### 3.6 verification_failed (Verification Failure)

- **Meaning**: A failure in which processing itself could be executed, but its correctness cannot be guaranteed. Includes discrepancies in exit verification (cross-checking against remeasurement/re-derivation), unreachability of the target, inability to execute the verification means itself, and the checks that a component makes of its own work while it runs (`internal_error`)
- **Attribution decision**: `target_unreachable` (the target and constraints are incompatible) is placed in this category. Reason: the determination of reachability is, by nature, performed within the exit verification of normalization (cross-checking via remeasurement), and falls within the semantics of this category, namely "processing ran, but the deliverable matching the declared target cannot be guaranteed" (response to the point raised in Fable review comment #1)
- **Retry principle**: Not possible under the same conditions. With deterministic processing, the same discrepancy will recur. mismatch is treated as suspected of being an implementation defect, unless the component specification names an input that contradicts itself as the cause (decode: times that do not fit the sample rate)

### 3.7 aborted (Termination)

- **Meaning**: Processing was terminated before completion. Includes exceeding the deadline and cancellation by the caller. Cancellation is not a failure (it is the caller's intent; neither the input nor the processing is at fault)
- **Reason for establishment**: If deadline exceedance and cancellation were placed in io_error, the semantics of "io_error is an input/output failure" would collapse, violating the principle of determining retryability by category (Overall Design §2.1, Principle 4) (Fable review comment #30). Finalized by Decision D2 in §5
- **Retry principle**: timeout can be retried if conditions are changed. cancelled must not be automatically retried

## 4. Code Registry

- This section constitutes the entirety of the codes available for use within the OMVA family. Codes not present here must not be used
- This document owns the "Definition" of each code (the authoritative source of meaning). The "Summary of occurrence conditions" is the skeleton of the occurrence conditions common to the family, and the concrete occurrence conditions for each component are defined by each component specification as a specialization of this document's definition (§5 Decision D6)
- "Introduced in" indicates the document that first defined that code. Subsequent changes are tracked in this document's change history

### 4.1 io_error

| code | Definition | Summary of occurrence conditions | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| file_not_found | The specified path does not exist, and the read failed with "does not exist" | The input path does not exist | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze | probe specification |
| io_error | A read failure that cannot be classified into another code (a catch-all code with the same name as the category) | The path does not name a regular file (a directory, a named pipe, a device), there is no permission, or another read failure | Depends on cause | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze | probe specification |
| input_changed | The input changed while the component read it | Its size at the end is not the one that it had when it was opened. Somebody is still writing it | Possible (change conditions): when the file is complete | probe | This document (0.12) |
| output_exists | The output destination already exists and overwrite permission (`--overwrite`) is not given | The output destination already exists | Possible (fix the argument) | remux / cut / extract / join / convert / decode / share / loudness / frame / analyze | Stage 2 specification |
| output_is_input | The output destination is identical to the input file | The output path is identical to the input | Possible (fix the argument) | remux / cut / extract / join / convert / decode / share / loudness / frame / analyze | Stage 2 specification |
| write_failed | An I/O failure that occurred while writing the output | I/O failure during writing (disk full, permission, loss of write destination, etc.). Also if the report cannot be written to standard output, for example because nobody reads it anymore | Depends on cause | All (unified across the family by §5 Decision D3) | Stage 2 specification |
| backend_failure | An internal backend failure that cannot be classified into any other code | A failure that occurred inside the backend, such as an OS framework error | Not possible | Video decode backend | Backend contract specification |

### 4.2 aborted

| code | Definition | Summary of occurrence conditions | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| timeout | Processing was terminated because the specified deadline was exceeded | Exceedance of deadline_ms was detected at an AU boundary or similar | Possible (change the conditions) | Video decode backend | Backend contract specification (migrated from io_error) |
| cancelled | Processing was terminated due to cancellation by the caller. This is not a failure | A cancellation signal was detected at a boundary | Automatic retry not possible | Video decode backend | Backend contract specification (migrated from io_error) |

### 4.3 unsupported_format

| code | Definition | Summary of occurrence conditions | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| unsupported_format | In format determination, does not correspond to any supported format (a catch-all code sharing the same name as the category) | No match in the format determination procedure, or a format that is recognized but that no component reads (Ogg, AVI and others; `details` then names it). Input format, PCM format, or channel configuration outside the component's acceptance range. A stream that changes its sample rate or channels on the way (decode). A transport stream that has several programs or recordings, or whose streams change or have no beginning (MPEG transport stream specification §3, §5, §6) | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze (also used within sections) | probe specification |
| unsupported_track_type | The input contains a track of a type that cannot be handled | Presence of a track type that the component cannot handle, such as a hint track. Subtitles, chapters, timecodes and timed metadata are copied. cut and join refuse subtitles whose samples state times from the start of the track (`stpp`) | Not possible | remux / cut / join / convert | Family (reference description in probe specification §9) |
| unsupported_combination | The combination of codec and destination container is not valid | The samples cannot be stored without boxes that the component does not rebuild (encryption), or the file counts the frames of sound and not the packets that contain them (old QuickTime sound). A Matroska file is encrypted or has parts that a movie cannot state (Matroska specification §3, §4, §6). A stream of a transport stream is encrypted | Not possible | probe / remux / cut / extract / join / convert / decode / frame / black / faults / analyze | Second-stage specification |
| no_streams | There are no video or audio tracks at all | The number of target tracks is 0 | Not possible | remux / cut / extract / join / convert | Second-stage specification |
| no_audio_track | There is no audio track | For processing or sections that require audio, no audio stream exists | Not possible | extract / decode / share / convert / analyze (within sections) | Family (reference description in probe specification §9) |
| no_video_track | There is no video track | For processing that requires video, no video track exists | Not possible | frame / black / convert | frame specification |
| decode_required | Decoded data required for processing has not been obtained. Decoding is a prerequisite | loudness / silence: MP4/MOV, MP3, FLAC or AC-3 was passed directly, that is, a format that decode reads. All other formats are unsupported_format. extract: a WAV file was requested as the output. Or, deriving a section requires decoded data (pixels/samples) but it has not been obtained | Possible (prerequisite processing). However, if a means of resolution is not yet implemented, this must be explicitly stated in `message` | loudness / silence / extract / analyze (within sections) | loudness / silence specification (generalized in definition at §5 Decision D1) |
| unsupported_codec | The target codec is outside the supported range of the component (or selectable backend) | Backend: no backend exists that declares the codec. frame / black: the fourcc of the stsd entry for the target sample(s) is not `avc1`. decode: the audio track is neither AAC nor FLAC nor AC-3 nor E-AC-3. analyze (within sections): the same. remux / cut / join / convert: a track of a Matroska file or a transport stream that would be copied has a codec without a sample entry in MP4, or a track has a codec that the format of the output does not hold or that is not written to it (containers-spec.md §8). convert: the codec that was asked for has no place in the output (convert specification §4.7, §5.9) | Not possible | Video decode backend / remux / cut / join / frame / black / faults / decode / share / convert / analyze (within sections) | Backend contract specification (meaning unified at §5 Decision D6) |
| unsupported_profile | The target profile is outside the supported range of the component (or of all backends) | Backend: no backend exists that declares profile_idc (second stage of selection rules). decode: the audioObjectType is not AAC-LC | Not possible | Video decode backend / decode / share / convert / analyze (within sections) | Backend contract specification |
| unsupported_chroma_format | No backend exists that covers the target chroma format | No backend exists that declares chroma_format_idc (third stage) | Not possible | Video decode backend (propagates to frame / black / convert) | Backend contract specification |
| unsupported_bit_depth | No backend exists that covers the target bit depth | No backend exists that declares the luma / chroma bit depth (fourth stage) | Not possible | Video decode backend (propagates to frame / black / convert) | Backend contract specification |
| dimensions_exceeded | The encoded frame dimensions exceed the declared upper limit of all backends | Dimensions exceed max_width / max_height of all backends (fifth stage) | Not possible | Video decode backend | Backend contract specification |
| interlaced_not_supported | The interlaced format is not covered | No backend exists that declares a stream with frame_mbs_only_flag = 0, a sample has one field of a picture only, or convert is to encode an interlaced picture | Not possible | Video decode backend (propagates to frame / black / convert) | Backend contract specification |
| inter_frame_not_supported | A request to a random-access-only backend contains an AU that is not an IDR | A request to a random_access_only backend contains a non-IDR AU | Not possible | Video decode backend (propagates to frame) | Backend contract specification |
| non_idr_start_not_supported | The first AU of a request is not an IDR AU, so decoding has no starting point | The first AU (in decoding order) of a request to a backend that is not random_access_only is not an IDR AU. The reference pictures that precede the request are not available to the backend | Not possible | Video decode backend (propagates to frame / black / convert) | Backend contract specification |
| unsupported_color_matrix | A color matrix that cannot be handled by color conversion is specified | matrix_coefficients is outside the supported range of color conversion, or the planes are G, B and R with fewer chroma samples than 4:4:4. convert: also if a codec needs other colours, and the matrix is none of 1, 5, 6 and 9 | Not possible | frame, convert | frame specification |
| requires_video_decode | Consolidated into `decode_required` (§5 Decision D1). Must not be reused | (Used by analyze 0.1 in the scene section) | — | analyze 0.1 only (old version) | analyze specification (deprecated) |
| no_samples | The file describes tracks, but there are no samples to process | No track has a sample, as in an initialization segment without its media segments. extract / decode / frame / black: the selected track has none. decode / frame / black: the file plays none of its samples | Not possible | remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze (within sections) | Movie model specification |
| external_media_data | The media of a track lies in another file to which the input refers | A data reference in use is not self-contained and names another file | Not possible | probe / remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze | Movie model specification |
| missing_frame_rate | The stream does not state how many pictures per second it has | A bare stream of H.264, H.265, H.266 or AV1 without a container states no rate, or a clock without the promise of even distances. `details.likely_rate` has what the clock would give | Possible (`remux --input-rate`) | every component that reads movies | containers-spec.md §9 |
| unsupported_edit_list | The edit list of a track plays the media in a way that the component cannot reproduce | A part is played at a speed other than 1.0. decode: also if pauses and repeated parts add more than 24 hours to the media. remux / cut / extract / join / black / analyze: also if repeated parts show millions of samples more than the track has. remux / cut / extract / join / convert: also if the output has a format without edit lists (containers-spec.md §8), and a picture would be hidden or the track is put together from several pieces | Not possible | remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze (within sections) | decode specification |
| unsupported_output | The component cannot write a file of the requested type | decode: the output path does not end in `.wav`. share: it ends neither in `.srt` nor in `.vtt`, or the format of the file has no way to state one of the texts. remux / cut / extract / join / convert: the output path has the ending of a format that they do not write, such as `.flac`, `.wav` or `.wmv`. frame: the output path has the ending of a picture format that it does not write, or the format cannot hold the picture, such as a transparent one in JPEG | Possible (fix the argument) | decode / share / remux / cut / extract / join / convert / frame | decode specification, matroska-spec.md §8, frame specification §7 |
| unsupported_sample_rate | The sample rate is outside the supported range of the component | The AudioSpecificConfig states a reserved index, or a rate that is not in the standard table | Not possible | decode / share / convert / analyze (within sections) / encode backend | decode specification, encode backend specification |
| unsupported_channel_config | The arrangement of the channels is outside the supported range of the component | The channelConfiguration of AAC is neither 1 nor 2. Sound with more than two channels is to be encoded (convert) or measured (analyze) | Not possible | decode / share / convert / analyze (within sections) / encode backend | decode specification, encode backend specification |
| unsupported_frame_length | The number of samples per frame is outside the supported range of the component | AAC frames with 960 samples | Not possible | decode / share / convert / analyze (within sections) | decode specification |
| unsupported_element | The bitstream uses an element that the component does not decode | A CCE, LFE or PCE element in AAC; an element of an HEVC stream that the decoder does not have; a tile list of AV1 | Not possible | decode / share / convert / analyze (within sections) / frame / black / faults / convert (HEVC, through the video decode backend) | decode specification |
| unsupported_prediction | The bitstream uses prediction, which the component does not decode | predictor_present in AAC | Not possible | decode / share / convert / analyze (within sections) | decode specification |
| unsupported_gain_control | The bitstream uses gain control, which the component does not decode | gain_control_present in AAC | Not possible | decode / share / convert / analyze (within sections) | decode specification |
| unsupported_extension | The bitstream contains an extension without which the decoded sound would be incomplete | SBR data (HE-AAC) in a fill element of AAC. Tools of the range, screen content or multilayer extensions of HEVC that the decoder does not have | Not possible | decode / share / convert / analyze (within sections) / frame / black / faults / convert (HEVC, through the video decode backend) | decode specification |
| unsupported_text_encoding | A text file is in an encoding that the component does not read | A subtitle file that is neither UTF-8 nor UTF-16 with a byte order mark. The file does not state its encoding, and a wrong guess would change its text | Not possible | convert / share | convert specification |
| unsupported_font | A font file is of a kind that the component does not draw with | Outlines in `CFF2` or of a rare kind in `CFF `, bitmaps only, a variable font, or a file that is no font | Possible (another font) | convert | convert specification |
| unsupported_script | A text has characters that cannot be drawn one after the other | Scripts whose letters change their form or order, run from right to left or carry marks. The message states the line | Not possible | convert | convert specification |

### 4.4 corrupt_file

| code | Definition | Occurrence conditions (summary) | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| truncated | The declared range or length exceeds the end of the actual data, or the file is cut off partway through | Exceeding a box range/end, exceeding a chunk end, a length prefix exceeding the remaining data, a sample or a frame that ends behind the end of the file, packets of a transport stream that are missing | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / backend / frame / black / faults / analyze (also used within the section) | probe specification |
| invalid_header | A premise of the header or structure does not hold (invalid value, violation of format premise) | Box size less than the header, invalid WAV header value, invalid version value, integer overflow in time calculation, etc. | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze (also used within the section) | probe specification |
| missing_required_box | A box or chunk that is mandatory in the format is absent | No `moov` in MP4-family formats, no `fmt ` or `data` chunk in WAV, no avcC, no esds, no table of a program in a transport stream, etc. | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze (also used within the section) | probe specification |
| no_audio_frames | Determined to be an audio format, but not a single valid frame can be found | The file starts with an ID3 tag, but nothing that can be read follows it. Or its MPEG audio consists of nothing but a frame with data about the stream | Not possible | probe / decode / share / loudness / silence / analyze | probe specification |
| invalid_bitstream | The bitstream violates the syntax of the target codec | Syntax violations in H.264 (zero-length NAL, SPS syntax violation, absent reference target, etc.), AAC (channel elements that do not fit the configuration, a codebook where none of its kind may be, a scale factor out of range, etc.) or MP3 (bytes between two frames that belong to nothing, main data that cannot be right) or FLAC (a wrong checksum of a frame or of the whole sound, frames that do not follow each other, etc.) | Not possible | video decoding backend / decode / share / convert / analyze (referenced within the section as the propagation destination for decode failures) | backend contract specification |
| invalid_subtitles | A subtitle file violates its syntax | A block without times, times that are no numbers, an end in front of the start, or a file without any subtitle. The message states the line | Not possible | convert / share | convert specification |
| invalid_font | A font file violates its syntax | A table that lies outside of the file, an outline that ends too early, a glyph that consists of itself | Not possible | convert | convert specification |
| invalid_job | The folder of a job is damaged, or it is no such folder | `job.txt` or a result is missing, does not have the digest that it states, or cannot be read. The message names the file | Not possible | share | share specification |
| no_keyframe | Deprecated in 0.8: a track without samples has the code `no_samples` (unsupported_format), and no component needs key frames any more. Must not be reused | (Used by frame and black 0.2 if the selected track had no samples or no key frames) | — | frame 0.2 and black 0.2 only (old versions) | frame specification (deprecated) |

### 4.5 invalid_argument

| code | Definition | Occurrence conditions (summary) | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| invalid_range | An argument value is outside the allowed range, or cannot be interpreted as a number | A parameter such as a target value, threshold, or time is out of range, or is not a number | Possible (fix the argument) | loudness / silence / frame / black / faults / cut / convert / share | loudness / silence specification |
| range_out_of_bounds | The specified range exceeds the range of the input | A trim range, etc., starts behind the end of the input, or no track plays anything within it. share: a subtitle begins behind the end of the sound for which it was written. The message states the line | Possible (fix the argument) | cut / convert / share | Family (reference note in probe specification §9) |
| track_out_of_range | The specified track number exceeds the number of target tracks | `--track` exceeds the number of target tracks | Possible (fix the argument) | remux / frame / black / extract / decode / share / convert | Family (reference note in probe specification §9) |
| incompatible_streams | The stream specifications do not match between the targets of joining/concatenation | Codec, dimensions, sample rate, timescale, parameter sets, etc., do not match between inputs | Not possible | join | Family (reference note in probe specification §9) |
| too_few_inputs | The number of inputs does not satisfy the minimum required for processing | Only one target for concatenation, etc. | Possible (fix the argument) | join | Family (reference note in probe specification §9) |
| not_unicode | An argument is not Unicode text | An argument, usually a file name, contains bytes that are not UTF-8 (on Windows: surrogates without their counterpart). Such a name cannot be stated in a report | Possible (fix the argument) | All | This document |
| invalid_request | The structure of the request is invalid (missing value, 0, value outside the enumeration, etc.) | `access_units` is empty, `timescale` is 0, `sps` / `pps` in `config` is empty, `nal_length_size` is outside the enumeration. Does not include undefined values of `codec` (§5 Decision D5). Encoder: settings that it cannot carry out | Possible (fix the argument) | video decoding backend / encode backend / convert / share | backend contract specification |
| invalid_filter | A filter of the request is wrong | The name, an argument, its value or the times of a filter are not possible, or not for this movie (filters specification §6). The message states what would be | Possible (fix the argument) | convert | filters specification |
| unknown_claim | The claim of the request does not exist | Nobody has made the claim to a section that the request names, or the text is not the name of a claim | Possible (fix the argument) | share | share specification |
| job_not_finished | The job has sections without a result | The results are to be put together, but a section is free, in work or set aside. The message and `details` list them | Possible (after the work) | share | share specification |
| missing_characters | The font of the request does not have all characters of the text | A character has no glyph, or one without an outline although it is not blank. The message lists the characters and their lines | Possible (another font) | convert | convert specification |
| text_too_long | A text does not fit into the picture | A subtitle, with others that are shown then, is higher than 90 % of the picture. The message states the line | Possible (fix the text) | convert | convert specification |

### 4.6 verification_failed

| code | Definition | Occurrence conditions (summary) | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| mismatch | Exit verification (cross-check against re-measurement/re-derivation) did not match | Even one verification item was off, or the written file cannot be read back. decode: also if the times that the input states contradict its sample rate | Not possible | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze (also within sections) | Stage 2 specification |
| target_unreachable | The declared target and constraints are mutually incompatible and cannot be reached | The target Integrated and the True Peak ceiling are mutually incompatible, etc., determined to be unreachable either before execution or at the exit-check. convert: also if encoding with the `--qp` of the request destroys drawn letters, or if a codec with whole numbers cuts off so much beyond full scale that the loudness changes | Possible (fix the argument) | loudness / convert | loudness specification |
| internal_error | The component found that a rule on which it relies does not hold, and stopped | A check in the component failed: a calculation left the range of its numbers, or an access lay outside of its data. This is always a defect of the component. The message names the place in the source code | Not possible | All | This document |
| probe_unavailable | The re-measurement/re-derivation for verification (verification means) could not be executed | The exit re-measurement, or an internal re-derivation, could not be executed. The specifics of the verification means (whether an external probe execution or an internal recomputation) are not at issue (§5 Decision D4) | Depends on the cause | loudness / analyze | loudness specification |

### 4.7 usage

| code | Definition | Occurrence conditions (summary) | Retry | Used by components | Introduced in |
|---|---|---|---|---|---|
| usage | The arguments do not have the form that the component states | An argument is missing or unknown, or a value does not follow its grammar. The conditions are in §2.2 of each component specification, or in its section on the command line | Possible (fix arguments) | all | This document (0.12) |

## 5. Resolution Decisions for Known Drift

The decisions in this section are normative. Reflection into each component specification is carried out via the migration procedure in §7.

### D1. Unification to `decode_required` (deprecation of `requires_video_decode`)

- The code for the concept of "decoded data is required" is unified to `decode_required`. `requires_video_decode`, which the analyze specification newly established for the scene section, is deprecated and its reuse is prohibited (it is recorded in the registry §4.3 as a deprecated code)
- Accordingly, the definition of `decode_required` is generalized from "compressed data was passed without going through decoding" to "decoded data required for processing has not been obtained" (the definition in registry §4.3 is authoritative)
- Rationale: (1) There is a single concept, and having a separate code per component forces the caller (AI) into per-component branching, which goes against the purpose of classification (Principle 4: making retry decisions fast). (2) The distinction between audio and video is expressed via message, not via code. (3) The scene section of analyze uses this as a section-level code, which is consistent with the §2.3 principle that the meaning is identical whether used as a section-level code or as an overall error
- Accompanying obligation: The action the caller should take differs between the case where `decode_required` "is resolved by first passing through the decode component" and the case where "the means of resolution (the underlying infrastructure) is not implemented." In the latter case, the implementation must explicitly state this fact (that the prerequisite infrastructure is not implemented) in the message. In the former case, it is desirable that the message be written so that the processing that should be performed first is clear

### D2. Establishment of the `aborted` category (migration of timeout / cancelled)

- A new category `aborted` is established (§3.7), and `timeout` and `cancelled`, which the backend contract specification placed under io_error, are moved to aborted
- `backend_failure` remains in io_error. Reason: an internal backend failure is a failure equivalent to input/output in the sense that "the execution infrastructure for processing has failed," and differs both from cancellation (aborted) and from the nature of the input (unsupported / corrupt). A dedicated code is maintained, separate from the identically-named code in io_error, as a catch-all for internal failures that cannot otherwise be classified
- Rationale: cancellation is not a failure, and a deadline being exceeded is not an input/output failure either. Placing these under io_error causes category-level retry decisions (e.g., "io_error is a retry candidate") to misfire (Fable review finding #30)

### D3. Unification of write failures (`write_failed`)

- The code for I/O failures during writing is unified to `write_failed` (io_error). The introduction in the second-stage specification is confirmed as a family-wide decision
- The current conflation in the frame specification and the loudness specification, whereby "the io_error code includes write failures," is corrected at migration time. The io_error code, which is the catch-all for read failures, must not include write failures
- Since the analyze specification had no provision for write failures at all, `write_failed` is added at migration time as the code for a failure to write to `--output` (this also addresses Fable review finding #24)

### D4. Generalization of the definition of `probe_unavailable`

- The definition of `probe_unavailable` is generalized to "re-measurement or re-derivation for verification (a verification means) could not be executed," and is fixed to a single definition. The breakdown of verification means (execution of an external probe, built-in recomputation) is not included in the definition
- Under this definition, loudness's "re-measurement (probe) at the exit point could not be executed" and analyze's "re-derivation in §12 could not be executed" are both correct specializations of the same code. The divergence between the code name and its meaning (Fable review finding #32) is resolved by generalizing the definition
- Whether this can occur differs by component (it does not occur in components where verification consists solely of built-in processing and cannot fail independently). Each component specification must state explicitly, as an occurrence condition, whether this code can occur in that component

### D5. Order of structural validation and selection rules (invalid_request and unsupported_codec)

- The order of validation in the backend contract is fixed as "structural validation of the request → backend selection rules." A request with an invalid structure must be returned as `invalid_request` before the selection rules are evaluated
- The condition that the codec value is "a value undefined in this specification" is removed from the occurrence conditions of `invalid_request`. A codec value that is syntactically well-formed but undefined is uniformly treated as `unsupported_codec`
- Rationale: handling of an unknown codec means "there is no corresponding backend, i.e., it is unsupported," and this semantics belongs to unsupported_format. Since "the request is malformed" (invalid_argument) and "it is not supported" (unsupported_format) lead to different branching on the caller's side, they are distinguished by meaning (this addresses Fable review finding #39)

### D6. Model for unifying the meaning of identically-named codes

- This document alone defines the meaning of a code. A component specification may define its occurrence conditions in that component as a **specialization** of the definition in this document, but must not attach occurrence conditions that contradict the definition in this document
- Application example: `unsupported_codec`, under this document's definition of "the target codec is outside the supported range of that component (or of the selectable backends)," has occurrence conditions for backend (absence of a declaring backend), frame (the fourcc of stsd is not avc1), and analyze (the audio is not aac). These do not contradict one another and are all specializations of the same meaning (this addresses the discrepancy in occurrence conditions for identically-named codes noted in Fable review finding #1)

### D7. Fixing the exit code

- The exit code is fixed to the three values in §2.2 (0 / 1 / 2), and all structured errors, including verification_failed, have exit code 1
- As a result, branch 6 of the second-stage specification §9 (whether the exit code at the time of a verification discrepancy should be unified to 1 or given a separate code) is resolved as "unified to 1." The distinction between types of failure is made via category / code, not via exit code. Reason: branching on exit code would increase the branching on the caller's side with every addition of a category, which is incompatible with extending the classification system while keeping the caller's side stable

### D8. Finalization of category assignment (output_exists / target_unreachable)

- The assignment of `output_exists` / `output_is_input` to io_error, and the assignment of `target_unreachable` to verification_failed, are finalized as decisions of this document. The rationale is recorded in §3.2 and §3.6
- Going forward, changes to these assignments shall be made only as a major change to this document

## 6. Procedure for Adding New Codes

- **Registration first, reference later**: Component specifications must not use a code that is not registered in this document. When a new code is needed, it must first be registered in this document (incrementing the version of this document), and only thereafter may a component specification reference that code. Even when registration is performed concurrently with the drafting of a component specification, the registered content must be finalized in this document first
- **Items required for registration**: category, code, definition, summary of occurrence conditions, retry eligibility (vocabulary of §2.4), where it appears (overall error / within a section), used by components, introduced in (the name of the component specification being drafted). These match the columns of the registry (§4)
- **Naming convention**: code must be lower-case snake_case. When registering, it must be confirmed that no existing synonymous code exists across the entire registry (introducing a new synonymous alias is a recurrence of drift and is prohibited). A code with the same name as a category is reserved exclusively for that category's catch-all code (precedent: `io_error`, `unsupported_format`)
- **Establishing a new category**: This may be done only as a major change to this document, and only when the semantics do not fit within any of the existing 7 categories. Component specifications must not establish new categories
- **Changes to meaning and deprecation**: Changes to an existing code's definition, category membership, or retry eligibility, as well as deprecation of a code, may be made only as a major change to this document. A deprecated code name must not be reused with a different meaning (deprecated codes remain in the registry marked as "deprecated")
- **How to write the error section of a component specification**: The error section of each component specification must consist of the following two columns:
  1. **List of referenced codes**: The codes referenced from this document and their occurrence conditions in that component (a specialization of the definition in this document). This document must be referenced using the format "OMVA Error Taxonomy Registry (version) §4.x" rather than a bare section number
  2. **Codes newly defined in this specification**: A list of codes registered in this document concurrently with the drafting of that component specification (a declaration that registration has been completed). A code that has not yet been registered must not be written in this column

## 7. Application to Each Component Specification (Migration Procedure)

Migration is performed in the following steps:

1. Finalize the content of version 0.1 of this document (the drafting of this document corresponds to this step)
2. At the next revision of each component specification, rewrite the error section into the two-column format of §6, and unify the reference format to this document as "OMVA Error Taxonomy Registry (version) §4.x". At the same time, reflect each decision (D1–D5) of §5 into the relevant part of that specification
3. Implementation follow-up occurs after the specification revision, and the history of the drift and its resolution is recorded in the "Known Drift and Decisions" section of each component specification (in the format of probe specification §11)

Proposed application order: probe (the normative source most frequently referenced) → second stage (remux) → loudness / silence → backend / frame → analyze.

Main migration work for each specification:

| Specification | Main migration work |
|---|---|
| probe | Delete the paragraph "Reference (outside the scope of probe)" in §9 and replace it with a reference to this document. Record the open issue "formalization of the entire taxonomy" in §13 as resolved by the drafting of this document |
| Second stage (remux) | Revise "truncated and others" in §8 into a complete enumeration. The codes of corrupt_file that remux may return are limited to `truncated` / `invalid_header` / `missing_required_box` (`no_audio_frames`, which is MP3-specific, must not be returned. This addresses Fable review comment #31). Record branch 6 in §9 as resolved by D7 |
| loudness | Replace the erroneous section-number reference "the taxonomy in probe specification §6" at the beginning of §7 with a reference to this document. Align the occurrence conditions of `probe_unavailable` with the definition in D4. Separate write failures from io_error into `write_failed` (D3) |
| silence | Unify the reference format in §7 (currently without a section number) to a reference to this document |
| Backend | Move `timeout` / `cancelled` in §9 to the aborted category (D2). Remove the clause concerning undefined codec values from the occurrence conditions of `invalid_request`, and explicitly specify the order of structural validation preceding §5 (D5). Record the open issue "category membership" in §14 as resolved by this document |
| frame | Separate write failures from the io_error code into `write_failed` (D3) |
| analyze | Replace `requires_video_decode` with `decode_required` (D1). Add `write_failed` (write failure to `--output`) to §14 (D3). Align the occurrence conditions of `probe_unavailable` with the definition in D4 |

## 8. Versioning Policy

- The version of this document is expressed as `major.minor` (this document is 0.13-draft)
- **Changes that raise the minor version**: changes that do not break existing users, such as adding codes, clarifying the gist of occurrence conditions (within a range that does not change the meaning), or adding components used by components
- **Changes that raise the major version**: establishment of a new category, changes to the definition/meaning of an existing code, changes to category membership, changes to retryability, deprecation of a code, changes to exit codes
- Rather than changing the meaning of an existing code, priority is given to cutting a new code (so as not to silently break the error handling of users)
- State transitions: draft (drafting, unpublished) → published (published; subsequent changes follow the change management described above) → superseded (replaced by a new version). While in draft, the document may change without notice, but changes are recorded in the Change History at the end of this document
- Component specifications must state, in their error sections, the version of this document being referenced. The version of this document and the versions of component specifications proceed independently

## 9. Open Issues

1. **Governance and licensing of this document**: The procedure for who approves registrations and how, and the license of the document, are undecided (shared open issue with probe specification §13). Proposal: while in draft, operate under the rule that "registration occurs simultaneously with the revision of a component specification, and the drafting origin is recorded in this document's Change History," and define the approval procedure at the time of becoming published
2. **Four codes of decode that were not registered**: Resolved in 0.6. The decode specification was drafted without registering its codes here. Version 0.4 registered those that have a meaning of their own. The other four were synonyms of registered codes, which §6 prohibits. Since version 0.4 of its specification, decode returns the registered ones instead: `file_not_found` or `io_error` for `read_failed`, `invalid_bitstream` or `no_audio_frames` for `invalid_data`, `missing_required_box` for `missing_decoder_config`, and `mismatch` for `selected_audio_stream_missing`. The four names must not be used again
3. **Machine-readable supplementary information for message**: Resolved in 0.4 by the optional field `details` (§2.1). Its fields differ from code to code. Whether common names are needed (for a track number, a permitted range) is to be decided when more components return it
4. **Namespace of codes within sections**: Currently, the same registry is used for both whole-error codes and codes within sections, and they are distinguished by "where they appear" (a decision of this document). If section-specific codes increase in number, the separation of namespaces should be reconsidered

## Change History

- 0.14-draft correction (2027-01-02): `unsupported_codec`, `unsupported_color_matrix` and `target_unreachable` have the conditions that come with the other codecs of convert (convert specification 0.17). No code, category or exit code changes
- 0.14-draft (2027-01-02): registered `missing_frame_rate` (unsupported_format) for streams without a container (containers-spec.md §9)
- 0.13-draft correction (2027-01-02): 12 further containers and 18 further picture formats are written (containers-spec.md §8, frame contract specification 0.11). `unsupported_codec`, `unsupported_edit_list` and `unsupported_output` have the conditions that come with them. No code, category or exit code changes
- 0.13-draft (2027-01-02): Registered `invalid_filter` (invalid_argument) for the filters of convert (filters specification 0.1)
- 0.12-draft correction (2027-01-02): AVI, FLV, Ogg, MPEG program streams, MXF, AIFF, CAF, AU, RF64, GIF, WebP and JPEG 2000 are read (containers-spec.md, image-spec.md), and are no longer `unsupported_format`. No code, category or exit code changes
- 0.12-draft correction (2027-01-02): JPEG and PNG are read (image-spec.md). `frame` returns `unsupported_output` for a name of a picture format it does not write. Until now it wrote a PNG with that name. Components that need a time return `unsupported_format` for a file with a single picture. No code, category or exit code changes
- 0.12-draft correction (2027-01-02): `frame` and `convert` take every chroma format that a backend decodes, and no longer return `unsupported_chroma_format` themselves. `unsupported_color_matrix` has the condition that comes with it. No code, category or exit code changes
- 0.12-draft correction (2027-01-02): AC-3, E-AC-3 and files of frames are read (ac3-spec.md). remux, cut, extract, join and convert return `unsupported_output` for a name that belongs to a format they do not write. Until now they wrote an MP4 under that name. No code, category or exit code changes
- 0.12-draft correction (2027-01-01): FLAC is read (flac-spec.md). The codes above have the conditions that come with it. No code, category or exit code changes
- 0.12-draft (2027-01-01): Every report and every error has a head with the component, the version and the version of the output format (§2.5). Usage errors are returned as JSON, with the new code `usage` (§3.1, §4.7). New code `input_changed` (§4.1), returned by probe, which also returns `mismatch` now. Their exit code is 2 as before
- 0.12-draft correction (2027-01-01): Added the new component faults (faults specification 0.1) to "Used by components". What it cannot examine is no error of the run: the codes of unsupported_format appear in `not_examined`, in front of the reason. No code, category or exit code changes
- 0.12-draft correction (2027-01-01): `frame`, `black` and `convert` decode HEVC (video decode backend contract specification 0.13). `unsupported_extension` and `unsupported_element` have the conditions that come with it, and the components that return the codes of the backend are named. No code, category or exit code changed
- 0.12-draft correction (2027-01-02): `frame`, `black` and `faults` decode interlaced H.264 (video decode backend contract specification 0.16). `interlaced_not_supported` has the condition that comes with it, and slice groups of H.264 are `unsupported_element` instead of `backend_failure`. No code, category or exit code changes
- 0.12-draft correction (2027-01-02): `frame`, `black` and `convert` decode VP8 and MPEG-2 (video decode backend contract specification 0.15). `interlaced_not_supported` has the condition that comes with it. No code, category or exit code changes
- 0.12-draft correction (2027-01-01): `frame`, `black` and `convert` decode AV1 and VP9 (video decode backend contract specification 0.14). `unsupported_element` and `unsupported_chroma_format` have the conditions that come with it. No code, category or exit code changes
- 0.11-draft correction (2027-01-01): MPEG transport streams are no longer `unsupported_format` in the components that read MP4/MOV (movie model specification 0.9). The codes above have the conditions that come with them. No code, category or exit code changed
- 0.11-draft correction (2027-01-01): `unsupported_codec`, `unsupported_combination` and `unsupported_edit_list` have the conditions under which a movie cannot be written to a Matroska or WebM file (Matroska specification 0.2 §8.3). No code, category or exit code changed
- 0.11-draft correction (2027-01-01): Matroska and WebM files are no longer `unsupported_format` in the components that read MP4/MOV (movie model specification 0.8). `unsupported_combination`, `unsupported_codec` and `track_out_of_range` have the conditions that come with them and with `remux --without`. No code, category or exit code changed
- 0.11-draft correction (2026-12-26): `unsupported_font` no longer applies to fonts with outlines in `CFF `, except for rare kinds of them (convert specification 0.5). No code, category or exit code changed
- 0.11-draft (2026-12-26): Registered three codes for the component share, which divides a job among several agents (share specification 0.1): `invalid_job` (corrupt_file), `unknown_claim` and `job_not_finished` (invalid_argument). Added share to "Used by components" of the codes it uses. `unsupported_output` and `range_out_of_bounds` state the additional conditions of share
- 0.10-draft (2026-12-25): Registered five codes for the subtitles that convert draws into pictures (convert specification 0.4): `unsupported_font` and `unsupported_script` (unsupported_format), `invalid_font` (corrupt_file), `missing_characters` and `text_too_long` (invalid_argument)
- 0.9-draft (2026-12-25): Registered two codes for the subtitle files that convert reads: `unsupported_text_encoding` (unsupported_format) and `invalid_subtitles` (corrupt_file). Added convert (convert specification 0.1) to "Used by components" of the codes it uses. `invalid_request` is also returned by convert, for a bit rate that the encoder cannot write
- 0.8-draft correction (2026-12-25): `unsupported_track_type` no longer applies to subtitles, chapters, timecodes and timed metadata, except for TTML (`stpp`) in cut and join, and extract no longer returns it. `unsupported_combination` no longer depends on the codec (movie model specification 0.7, stage 2 specification 0.5). No code, category or retry value changed
- 0.8-draft correction (2026-12-25): `range_out_of_bounds` means that no track plays anything in the range. Until now cut also returned it if a single track played nothing there (cut / extract / join specification 0.3). No code, category or exit code changed
- 0.8-draft (2026-12-24): `no_keyframe` is deprecated. frame returns the picture that the movie shows and not the nearest key frame any more, and black never used key frames (frame contract specification 0.3, black contract specification 0.3). A track without samples now has the code that all other components return for it, `no_samples`. The deprecation of a code is a major change by §8. It is made within the draft, whose major version is 0, and recorded here. Added frame and black to "Used by components" of `no_samples`, `external_media_data` and `unsupported_edit_list`, and the limit of the movie model §4.4 to the summary of the last one. No category, exit code or definition of another code changed (53 entries, of which 2 are deprecated)
- 0.7-draft (2026-12-24): Registered two codes that every component can return: `not_unicode` (invalid_argument) and `internal_error` (verification_failed). Until now such a run ended with exit code 101 and a message that was not JSON. §2.1 states that every failure is returned as a structured error and leaves no output behind, and which exceptions remain. `write_failed` covers a report that cannot be written; "Used by components" is now all of them. No category, exit code or definition changed (53 entries, of which 1 is deprecated)
- 0.6-draft (2026-12-23): decode and the audio sections of analyze read files with the same code as the other components (decode contract specification 0.4, analyze contract specification 0.3). Added to "Used by components": decode for `file_not_found`, `io_error`, `external_media_data` and `no_audio_frames`, decode and analyze (within sections) for `no_samples`, and analyze (within sections) for `mismatch`. Removed: decode from `probe_unavailable`. Clarified the summaries of `unsupported_format`, `no_samples`, `unsupported_edit_list`, `truncated`, `missing_required_box`, `invalid_bitstream` and `mismatch`, and the retry principle of §3.6. Open issue 2 is resolved: decode no longer returns codes that are not registered. No code was added, and no category, exit code, definition or retry eligibility changed (51 entries, of which 1 is deprecated)
- 0.5-draft (2026-12-23): probe, loudness, silence and the info section of analyze now read files with the same code (probe contract specification 0.3). Added to "Used by components": probe and analyze for `external_media_data`, loudness and silence for `missing_required_box` and `no_audio_frames`. loudness and silence return `decode_required` only for formats that decode reads; for FLAC, Ogg and others it had sent the caller to a component that refuses them. Clarified the summaries of `io_error`, `unsupported_format`, `unsupported_combination`, `decode_required` and `no_audio_frames`. No code was added, and no category, exit code, definition or retry eligibility changed (51 entries, of which 1 is deprecated)
- 0.4-draft (2026-12-23): Registered 11 codes, all in unsupported_format: `no_samples` and `external_media_data` (movie model specification 0.1), `unsupported_edit_list`, `unsupported_output`, `unsupported_sample_rate`, `unsupported_channel_config`, `unsupported_frame_length`, `unsupported_element`, `unsupported_prediction`, `unsupported_gain_control` and `unsupported_extension` (decode specification 0.3, which had used them without registration). Added the optional field `details` (§2.1). Completed "Used by components" for remux, cut, extract, join, decode and analyze. Clarified the summaries of `unsupported_combination`, `decode_required`, `unsupported_codec`, `unsupported_profile`, `invalid_bitstream`, `range_out_of_bounds`, `incompatible_streams` and `mismatch`; the definition of `unsupported_profile` now covers components without backends. Open issue 2 names four codes of decode that are to be replaced by registered ones. No category, exit code or retry eligibility changed (51 entries, of which 1 is deprecated)
- 0.3-draft (2026-12-18): Added the black component (black contract specification 0.1) to "Used by components" of the codes it uses: `file_not_found`, `io_error`, `unsupported_format`, `no_video_track`, `unsupported_codec`, `non_idr_start_not_supported` (propagated from the backend), `truncated`, `invalid_header`, `missing_required_box`, `no_keyframe`, `invalid_range`, `track_out_of_range`, `mismatch`. Added black's occurrence condition to the summaries of `unsupported_codec` and `no_keyframe`. No code was added, and no category, exit code, or definition changed (40 entries, of which 1 is deprecated)
- 0.2-draft (2026-12-18): Registered one new code, `non_idr_start_not_supported` (category unsupported_format, §4.3), introduced by the video decode backend contract specification 0.3 together with inter-frame (P / B slice) decoding. It covers a request to a backend that is not random_access_only whose first AU is not an IDR AU. The existing `inter_frame_not_supported` is unchanged in definition and meaning (a new code was cut instead of changing an existing one, per §8). No category, exit code, or existing code changed (40 entries, of which 1 is deprecated)
- 0.1-draft (2026-12-07): Initial version. In response to Fable review finding #1, drafted a single authoritative source for the classification system. Identified and registered all categories actually present across the specifications (7 categories, of which `aborted` is newly established) and all codes (39 entries, of which 1 is deprecated), defined the semantics of categories and retryability. As normative decisions resolving drift, established: unification to `decode_required` (D1), establishment of `aborted` (D2), family-wide unification of `write_failed` (D3), generalization of the definition of `probe_unavailable` (D4), the order of structural validation and selection rules (D5), a unified semantic model for same-named codes (D6), fixing of exit codes (D7), and finalization of category membership (D8). Also specified the registration procedure for new codes (§6) and the migration procedure for each component specification (§7)
