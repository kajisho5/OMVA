# OMVA decode Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA decode Contract Specification |
| Version | 0.3-draft (2026-12-23) |
| Status | **Draft, unpublished**. The reference implementation already exists, and this specification transcribes its current behavior (the order of precedence is reversed compared to probe and others, where the specification preceded the implementation). Drafted in response to Fable review (2026-12-07) finding #2, "Three specifications normatively reference the audio decode component's contract specification even though it does not exist" |
| Reference implementation | The decode in kajisho5/OMVA (packaged version 0.1.0, Rust, zero external crates). A single binary integrating an AAC-LC decoder (decode v1) and an MP3 decoder (decode v2). The descriptions in this specification are based on verification against the reference implementation's source and the actual binary |
| Primary Standard References | ISO/IEC 14496-12 (ISO BMFF, the structure of MP4/MOV), ISO/IEC 14496-3 (MPEG-4 Audio, the AAC bitstream and AudioSpecificConfig), ISO/IEC 11172-3 / 13818-3 (MPEG Audio, the frame structure of Layer III), RIFF/WAVE format (Microsoft, the WAVE Format specification; referenced as the output format) |

## 1. Positioning of This Specification

- What is published as an OMVA specification is the "contract of the component" (Overall Design §8). The contract of decode refers to the promise regarding three things: **what it accepts (input), what it returns (the output WAV and report), and how it fails (errors)**. The implementation method (the language, the internal processing procedure itself) is not included in the contract. However, this specification defines the determination procedures and the derivation methods of fields to the extent necessary to guarantee "the same input returns the same output"
- The responsibility of decode is limited to "restoring compressed audio to PCM WAV." loudness / silence do not receive compressed audio directly; they take this component's output WAV as input (loudness specification §3, silence specification §3). analyze defines its measured values on the premise of "the same decoding as decode" (analyze specification §7.2). This specification defines here the premise that these three specifications reference normatively
- Claim of conformance: An implementation that conforms to this version of this specification may claim "OMVA decode Specification (version) Conformant." The method for determining conformance is in §12. However, the waveform criteria in §12 are error-based, and byte-identical output is not included among the conformance conditions (§14-1)
- The ultimate basis for "correctness" is the primary standards and the definitions in this specification, not agreement with ffmpeg's output. Agreement checking is merely a verification means during the transition period (Overall Design §8, "Independence of Semantics")
- Normative expressions: provisions in this specification written as "**must**" or "**must not**" are mandatory conditions for conformance. "**Is output**" and "**is omitted**" define the observable behavior of a conformant implementation. Passages written as "In the current reference implementation, ..." are informative and are not provisions
- This specification transcribes the current behavior of the reference implementation as authoritative. Where this diverges from the conventions of the other components in the family, the implementation is treated as authoritative, and such divergences are consolidated and recorded in §13 "Differences from the Implementation"

## 2. Interface

### 2.1 Invocation Form

```
decode [--format <format>] [--overwrite] [--track <n>] <input file> --output <output path>
```

- `--format` is one of `json` / `xml` / `csv` (case-sensitive). When omitted, `json` is used
- `--output` is required and specifies the path of the output WAV. Both the forms `--output <value>` and `--output=<value>` are accepted
- `--track` selects the audio track, specifying its order (1-indexed) among the audio tracks. When omitted, `1` is used. Both the forms `--track <value>` and `--track=<value>` are accepted. The interpretation of the value is governed by condition 4 of §2.2
- `--overwrite` is a flag permitting overwriting when the output file already exists
- `--format` / `--track` / `--output` may each be specified multiple times, in which case the **last specification** takes effect. The order of options and positional arguments is free
- There must be exactly one positional argument (the input file path)

### 2.2 Argument Syntax Errors (usage errors)

If any of the following applies, the implementation must treat it as a usage error, write to standard error exactly one line, `Usage: decode [--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>`, and exit with exit code **2**. A structured error (§10) is not returned, and nothing is written to standard output.

1. There is no positional argument, or there are two or more
2. `--output` is absent, or the value of `--output` is not given as a following argument (it is at the end of the argument list)
3. The value of `--format` is not given as a following argument, or the value is none of `json` / `xml` / `csv` (including the empty string)
4. The value of `--track` is not given as a following argument, or the value cannot be interpreted as an unsigned integer (including negative numbers, decimals, and non-numeric strings; therefore `--track 0` is not a usage error but rather track_out_of_range in §4.3)
5. There is an argument beginning with `--` that is none of `--format` / `--overwrite` / `--track` / `--output` (therefore a file name beginning with `--` cannot be specified; an argument beginning with a single `-` is treated as a positional argument)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit Code | Standard Output | Standard Error |
|---|---|---|---|
| Success | 0 | The report in §9 | Nothing is written |
| Processing failure | 1 | Nothing is written | The structured error in §10 (one line of JSON) |
| Argument syntax error | 2 | Nothing is written | One line of usage |
### 2.4 Order of Pre-checks

After argument interpretation succeeds, the implementation **must** perform the following checks **in this order**. If an earlier check applies, the later checks are not performed, and processing terminates with that error.

1. **output_is_input**: The output path and the input path match (§10). Path comparison is by string equality after making relative paths absolute by joining them with the current directory. Symbolic links are not resolved.
2. **output_exists**: A file exists at the output path and `--overwrite` is not given.
3. **unsupported_output**: The output path does not end with `.wav` (case-insensitive).
4. **Reading the input**: The entire input file is read. Any failure here becomes io_error / read_failed (§10, §13-1).

Because of this ordering, even when the input file does not exist, problems on the output side (1 through 3) may be reported first.

### 2.5 Determinism and Environment Dependency

- For identical input file content and identical arguments, the output WAV **must** be byte-for-byte identical. The report **must** be identical except for the input/output paths (including the literal strings given as arguments)
- Processing **must not** use the time of day, OS-derived random numbers, or the network. The random numbers used by PNS (§5.2) are deterministically generated from a seed fixed per channel, and this does not violate this provision
- **Dependency on an external process**: For entry/exit verification (§8), the implementation launches the bundled probe binary. The probe search order is "`probe` (`probe.exe` on Windows) in the same directory as the decode executable → `probe` on PATH." If probe cannot be launched, this becomes verification_failed / probe_unavailable. The probe component itself does not launch external processes (probe specification §2.4), but decode is the component that combines family components, and this dependency is included in the contract
- The input file is read in its entirety before processing

### 2.6 Telemetry

- This component is subject to OMVA telemetry recording. The tool name is `decode`, and the recorded items and activation condition (environment variable `OMVA_USAGE_LOG`) follow the OMVA common telemetry rules (not redefined in this specification)
- Reference (behavior of the current common implementation): What is recorded is only the tool name, version, success/failure, failure classification (kind = error category, reason = error code), the names of options used (whichever of `--format` / `--output` / `--overwrite` / `--track` were actually passed), and elapsed time; file paths and argument values are not recorded. For usage errors, kind is recorded as `usage`. A failure to record does not affect the result or exit code of this processing

## 3. Format Determination and Path Selection

Where §3, §4 and §6 refer to the probe specification for the reading of the input, its version **0.2** is meant, until decode reads its input with the movie model, as probe has done since version 0.3 (movie-model-spec.md §12-1). The sample entry (§4.2) is read by the current version. What decode obtains from probe at run time (§8, §9) is what the current version reports.

The format of the input **must** be determined by applying the following procedure **in this order** (after the reading in §2.4).

1. **MP3 path**: If any of the following applies, the MP3 path (§6) is entered
   - The file length is at least 10 bytes, the first 3 bytes are `ID3`, bytes 3 and 4 are each not 0xFF, and bytes 6 through 9 are all below 0x80 (this has the shape of an ID3v2 header)
   - The first 4 bytes constitute a valid Layer III header as defined in §6.2
   - The first 4 bytes are a Layer I or Layer II header (in this case, the MP3 path is entered and then unsupported_format of §6.2 results)
2. **MP4 path**: If box scanning identical to the third stage of probe specification §3 (the set of known box types, up to 8 boxes, size interpretation) finds a "known box," the MP4 path (§4) is entered as ISO BMFF
3. If neither applies, an unsupported_format / unsupported_format error results

Boundary conditions for determination:

- Determination is based solely on the file content; the extension is not used
- **WAV files are out of scope** and result in unsupported_format (decode does not accept PCM as input)
- Raw AAC in ADTS format, MKV, and other containers are out of scope and result in unsupported_format
- Because the MP3 path is determined first, MP4-family files that begin with an ID3 header enter the MP3 path and may fail with invalid_data or similar
## 4. ISO BMFF Path (MP4 / MOV / M4A)

### 4.1 Container Parsing

- The general rules for box parsing are identical to probe specification §5.1 (size 1 = 64-bit size, size 0 = to the end of the range, invalid_header if the size is less than the header, truncated if the end is exceeded, and boxes into which parsing descends are limited to top-level, `moov`, `trak`, `mdia`, `minf`, `stbl`, and `edts`)
- If there is no `moov` at the top level, it becomes unsupported_format / unsupported_format (this differs from the probe specification, where it is missing_required_box. §13-2)
- If there is no `mvhd` directly under `moov`, it becomes corrupt_file / missing_required_box
- All `trak` boxes directly under `moov` are processed in order of appearance. A trak without `mdia` and a trak without `hdlr` are silently skipped without being treated as errors
- A trak whose handler type is not `soun` is out of scope and is silently skipped. **The presence of video, subtitle, or data tracks does not cause an error** (only audio is subject to decoding; other tracks appear only in the total count of input.streams in the report)
- For a `soun` trak, if any of `mdhd` / `minf` / `stbl` / `stsd` / `stsz` / `stsc` / `stco` or `co64` is missing, it becomes corrupt_file / missing_required_box
- Only the first entry of `stsd` is used. If there is not even one entry, it becomes corrupt_file / invalid_header
- The sample sequence is extracted by building the byte range of every sample from `stsz` (the individual size list, including the fixed-size form), `stsc`, and `stco` / `co64`. If a sample's range exceeds the end of the file, it becomes corrupt_file / truncated. Inconsistencies in `stsc` (first_chunk out of range, disordering, etc.) become corrupt_file / invalid_header

### 4.2 Determination of Codec Name

- The codec name of an audio track is determined from the fourcc of the first entry of stsd according to the following mapping: `mp4a` → `aac`, `ac-3` → `ac3`, `ec-3` → `eac3`, `alac` → `alac`, `Opus` / `opus` → `opus`, `twos` / `sowt` → `pcm`; otherwise, the fourcc is stringified (characters other than printable ASCII and space are replaced with `?`)
- The resolution via esds described in probe specification §5.4 (objectTypeIndication 0x6B / 0x69 → `mp3`) is **not performed** when determining the codec name for decode. `mp4a` is always treated as `aac`, and objectTypeIndication is retained separately for the determination in §4.3
- If the fourcc is `mp4a`, the box `esds` is looked up by the rules of the probe specification §5.4, which also cover the entries of QuickTime (MOV), and objectTypeIndication and the AudioSpecificConfig (ASC) are read from it. If esds is absent or unreadable, the ASC becomes empty (leading to missing_decoder_config in §4.3). The sample_rate / channels in the output and report are derived from the ASC (§5.1), not from the entry

### 4.3 Track Selection and Codec Determination

After parsing, the implementation **must** perform the following determinations **in this order**.

1. If there is not even one audio track, it becomes unsupported_format / no_audio_track
2. If the value of `--track` (default 1) is outside the range of 1 to the number of audio tracks, it becomes invalid_argument / track_out_of_range (the message includes the valid range)
3. If the codec name of the selected track is not `aac`, it becomes unsupported_format / unsupported_codec
4. If objectTypeIndication is present and is not 0x40, it becomes unsupported_format / unsupported_codec
5. If the ASC is empty, it becomes unsupported_format / missing_decoder_config

Audio tracks that are not selected do not cause an error even if their codec is unsupported (only their count appears in decode.audio_tracks in the report).
## 5. AAC-LC Decode (Decoding of the MP4 Path)

### 5.1 Interpretation of AudioSpecificConfig

The ASC **must** be interpreted as AudioSpecificConfig of ISO/IEC 14496-3 according to the following rules.

- **audioObjectType**: The leading 5 bits. If the value is 31, the following 6 bits are added to give 32 + value. **If it is not 2 (AAC-LC)**, it becomes unsupported_format / unsupported_profile (HE-AAC's 5, AAC-LD, etc. are all out of scope)
- **samplingFrequencyIndex**: 4 bits. 0 through 11 correspond to the sample rates in the following table. If the value is 15, the following 24 bits are the explicit sample rate, and if the value is not in the table, it becomes unsupported_format / unsupported_sample_rate. If it is 12 through 14, it becomes unsupported_format / unsupported_sample_rate

| index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 96000 | 88200 | 64000 | 48000 | 44100 | 32000 | 24000 | 22050 | 16000 | 12000 | 11025 | 8000 |

- **channelConfiguration**: 4 bits. **If it is not 1 (mono) or 2 (stereo)**, it becomes unsupported_format / unsupported_channel_config (0 = PCE-dependent, and multi-channel configurations of 3 or more are all out of scope)
- **GASpecificConfig**: If frameLengthFlag is 1 (960-sample frames), it becomes unsupported_format / unsupported_frame_length. If dependsOnCoreCoder is 1, the following 14 bits are skipped. extensionFlag is read but not interpreted
- If the bit reading of the ASC goes past the end of the data, it becomes corrupt_file / truncated

### 5.2 Coverage of Bitstream Elements

Each sample (access unit) is processed as a raw_data_block, with elements processed in order.

| Element | ID | Handling |
|---|---|---|
| SCE (single_channel_element) | 0 | Decoded |
| CPE (channel_pair_element) | 1 | Decoded (including MS stereo and intensity stereo) |
| CCE (coupling_channel_element) | 2 | unsupported_format / unsupported_element |
| LFE (lfe_channel_element) | 3 | unsupported_format / unsupported_element |
| DSE (data_stream_element) | 4 | Skipped |
| PCE (program_config_element) | 5 | unsupported_format / unsupported_element |
| FIL (fill_element) | 6 | The extension payload is skipped. However, if extension type 13 / 14 (SBR) appears, it becomes unsupported_format / unsupported_extension |
| END | 7 | Ends that access unit |

- If the total number of channels consumed by the elements within an access unit does not match the channels of the ASC, it becomes corrupt_file / invalid_bitstream. An unknown element ID also becomes invalid_bitstream
- If the remaining bits fall below 3, that access unit is treated as having ended (this is not treated as an error)
- Within the ICS, if predictor_present is set, it becomes unsupported_format / unsupported_prediction, and if gain_control_present is set, it becomes unsupported_format / unsupported_gain_control
- The supported tools are MS stereo, intensity stereo, TNS, and PNS (codebook 13). PNS noise generation **must** be deterministic. In the current reference implementation, the seed for channel c is 1 + c, and noise is generated by a linear congruential method (x ← 1664525x + 1013904223, with the value given by ((x >> 8) & 0xFFFF) / 32768 − 1), then normalized to the band's target energy. That it does not match other decoders on a per-sample basis is a premise of the conformance criteria (energy comparison) in §12
- **Joint stereo.** For a CPE with a common window, every scale factor band of every window group **must** be treated according to exactly one of the following rules, before TNS and the filter bank. A band is flagged if ms_mask_present is 2, or if it is 1 and ms_used is set for the band
  - **Intensity**, if the codebook of the right channel is 15 or 14: R = L × 0.5^(position / 4) for 15, and the negative of that for 14. The position is the accumulated value that the scale factor data gives for the band. The sign is turned around if ms_mask_present is 1 and ms_used is set, but not if ms_mask_present is 2. This also applies if the left channel is coded as noise
  - **Shared noise**, if the band is flagged and the codebook is 13 in both channels: both channels use the same random values, each at its own energy
  - **Mid/side**, if the band is flagged and both codebooks are between 0 and 11: L = M + S and R = M − S, where M and S are what the bitstream gives for the left and the right channel. A codebook of 0 stands for a spectrum of zeros and **must not** exclude the band. An encoder writes it for the side of a signal that is the same in both channels, and the result is that signal in both channels
  - Otherwise the channels stay as they are, also if a flagged band is coded as noise in only one of them
- An ms_mask_present of 3, and a codebook of 14 or 15 anywhere but in the right channel of a CPE with a common window, become corrupt_file / invalid_bitstream
- The definitions of Huffman decoding, inverse quantization, IMDCT, and the filter bank themselves follow ISO/IEC 14496-3. This specification does not make the precision of internal computation (in the reference implementation, mainly f32, with the IMDCT's FFT in f64) a conformance condition (§14-1)

### 5.3 Frame Processing and the Presented Part

- All samples of the selected track are decoded in the order in which they appear. One frame is 1024 samples/channel (this applies only when frameLengthFlag = 0; §5.1). The frames are laid end to end, which gives N = number of frames × 1024 samples per channel. The deltas in `stts` before the last one are not used, so no sample is dropped or inserted where they differ from the length of a frame
- **Only the part that the file presents is output.** An encoder puts samples in front of the audio (priming) and fills up the last frame, and the container states where the audio lies. The rules below are computed in integer arithmetic. An mdhd_timescale of 0 is treated as 1
- **End of the media (L)**: the sum of the deltas in `stts` is the length of the media, so a last sample that is shorter than a frame ends the media inside that frame. With d as the delta of the last sample, L = N − 1024 + round(d × sample_rate / mdhd_timescale) if d > 0 and (d + 1) × sample_rate ≤ 1024 × mdhd_timescale, that is, if the last sample is short by at least one unit of the media timescale. In every other case L = N: a full frame, a delta of 0, a delta longer than a frame, and an `stts` that is absent, unreadable or has no entry for the last sample
- **Edit list**: every entry of `edts` / `elst` (version 0 and version 1) with a media_time of 0 or greater presents one part of the media. The output is these parts one after the other, in the order of the list. Without such an entry, the output is the L samples from the beginning. For each entry:
  - start = floor(media_time × sample_rate / mdhd_timescale), limited to L
  - length = round(segment_duration × sample_rate / mvhd_timescale). The part runs to L instead if segment_duration or mvhd_timescale is 0, or if (L − start) × mvhd_timescale < (segment_duration + 1) × sample_rate, that is, if its end would lie beyond L or less than one unit of the movie timescale before it
- Reason for the last condition: segment_duration counts units of the movie timescale, often 1/1000 second, and states the end no more precisely than that, while `stts` states it in units of the media timescale. For example, 54,444 samples at 44.1 kHz are written as a segment_duration of 1234. Taken alone, that is 54,419 samples, and the last 25 samples of the audio would be lost
- Entries with a negative media_time (empty edits) present no media. They add nothing to the output, and the delay that they express is not represented (§14-8)
- **An edit list is never applied in part.** If an entry with a media_time of 0 or greater has a media_rate other than 1.0, or if the parts together are longer than L, the result is unsupported_format / unsupported_edit_list. If the `elst` box is too short for its number of entries, the result is corrupt_file / truncated
- The number of decoded samples before the first part is reported in decode.priming_samples, the number after the last part in decode.trailing_samples. With one part, samples_per_channel + priming_samples + trailing_samples = N
- Basis: the QuickTime File Format specification, on which ISO/IEC 14496-12 is based (read on 2026-12-23; the text of ISO/IEC 14496-12 itself was not at hand). "The edit list must not extend into the encoder delay or into any remainder samples of the encoded sound track" and "If the media timescale and movie timescale differ, the track duration may not be sample accurate" ([Using track structures to represent encoder delay explicitly](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly)); "the sum of all deltas gives the length of the media in the track" ([Time-to-sample atom](https://developer.apple.com/documentation/quicktime-file-format/time-to-sample_atom))
- **iTunSMPB is not read.** The gapless information present in MP4 metadata (`udta` / `meta`) is outside the scope of interpretation. Priming and padding that a file states only there remain in the output (this is stated as an inferior axis in §11)
- **Nothing is assumed that the file does not state.** Without an edit list the output starts at the first decoded sample, and priming_samples is 0. This also holds for encoders whose delay is known: FAAC writes its name into the bitstream, and ffmpeg 9.1 removes 1,024 samples from such a track (measured with FAAC 1.30)
- For tracks with a sample count of 0, see §14-3

## 6. MP3 Decoding (Decoding of the MP3 Path)

### 6.1 Scanning of Tags and Frames

- **ID3v2**: If the beginning is `ID3`, the first 10 bytes constitute the tag header. The tag size is a synchsafe integer in bytes 6–9 (the lower 7 bits of each byte). If bit 0x10 of byte 5 (flags) is set, a 10-byte footer is appended at the end. The entire tag (10 + size + footer) is skipped before frame scanning begins. If any of the synchsafe bytes is 0x80 or greater, or if the end of the tag exceeds the file length, the result is unsupported_format / unsupported_format
- **ID3v1**: At a frame boundary position, if 128 bytes or more remain and that position begins with `TAG`, the input is treated as having ended there, and decoding is terminated normally
- **Handling of the end**: If synchronization is not found before the first frame, the result is corrupt_file / invalid_data. If synchronization is lost partway through decoding, the case where the remainder is all 0 bytes and the case where the remainder is less than 128 bytes are both silently treated as the end. In other cases, the result is corrupt_file / invalid_data. If an entire frame does not fit within the file, the result is corrupt_file / truncated
- If not even one frame has been decoded, the result is corrupt_file / invalid_data

### 6.2 Conditions for Establishing the Frame Header and Scope of Support

The conditions for establishing the frame header (the sync word, and the conditions on the version, layer, bitrate index, and sample rate index) are identical to §6.2 of the probe specification. On that basis, the scope of support for decode is as follows.

- **Only Layer III is supported as the layer.** Layer I / Layer II streams result in unsupported_format / unsupported_format (the message is "MPEG Layer I/II not supported")
- **Version and sample rate**: MPEG-1 is {44100, 48000, 32000}, MPEG-2 is {22050, 24000, 16000}, and MPEG-2.5 is {11025, 12000, 8000} (in Hz). The number of samples per frame is 1152 for MPEG-1 and 576 otherwise. The number of granules is 2 for MPEG-1 and 1 otherwise
- **Bitrate**: Bitrate index 0 (free format) does not satisfy the establishment conditions and is not supported. The bitrate table for indices 1–14 follows ISO/IEC 11172-3 / 13818-3 (the Layer III column of §6.3 of the probe specification). VBR (streams whose bitrate changes from frame to frame) is supported
- **Channels**: When the channel mode is 3 (single channel), it is 1; otherwise it is 2. MS / intensity processing for joint stereo (mode 1) is supported
- **CRC**: For frames in which protection_bit is 0, the 2 bytes immediately following the header are skipped as the CRC. CRC verification is not performed
- Out-of-range values within the bitstream (such as big_values in the side information being out of range, etc.) result in corrupt_file / invalid_data. If bit reading goes beyond the end of the data, reading proceeds treating the bits as 0 (unlike §5.1 of the AAC path, the internal reader of the MP3 path does not treat over-reading as an error)
### 6.3 Fixing of Stream Parameters

- The version, sample rate, and channel count are **fixed at the first frame**. If any of these changes partway through, it becomes corrupt_file / invalid_data
- The bitrate and padding bit may change from frame to frame
- The main data reservoir (rewinding via main_data_begin) is processed by retaining the residue from past frames. The retained residue is at most 511 bytes

### 6.4 Gapless (Xing / Info / LAME)

- For the first frame, it is checked whether a `Xing` or `Info` header is present immediately after the side information (header 4 bytes + 2 bytes if CRC is present + side information). If present, **the decoded output of that frame (the number of samples per frame) is not counted as audio and is removed entirely**
- Immediately after sequentially skipping over the fields of the Xing / Info header (frame count, byte count, TOC, quality indicator), if there is a tag whose identifier begins with one of `LAME` / `Lavf` / `Lavc`, the encoder delay and padding are read from the 3 bytes at offsets 21–23 of that tag: delay = (b21 << 4) | (b22 >> 4), padding = ((b22 & 0xF) << 8) | b23
- If the delay and padding can be read, an additional "delay + 529" samples are removed from the start, and "padding − 529" samples (0 if negative) are removed from the end. 529 is a constant used by the reference implementation as the delay of the synthesis filter bank
- If the total removal (start + end) is greater than or equal to the total sample count, no removal is applied at all and all samples are output as-is
- The total amount removed from the start is reported in decode.priming_samples of the report, the amount removed from the end in decode.trailing_samples
- **iTunSMPB is not read**. Gapless information from the iTunSMPB frame within ID3 is out of scope for interpretation
- The frame count and byte count fields of the Xing header are not used to derive the decoded sample count (the sample count is counted by actual decoding; this differs in role from the duration derivation in probe specification §6.5)

## 7. Output WAV

### 7.1 Format

- The output is a WAV with only a standard 44-byte header (no extension chunk or fact chunk is attached)
- Header content: `RIFF` size = 36 + data length; the `fmt ` chunk is 16 bytes with audio_format = 1 (PCM), channels, sample_rate, byte_rate = sample_rate × channels × 2, block_align = channels × 2, bits_per_sample = 16; the `data` chunk is followed by the sample sequence
- Samples are 16-bit signed little-endian (pcm_s16le), with all channels interleaved per frame

### 7.2 Quantization

The internal PCM is an f32 sequence per channel. Conversion to output **must** be performed according to the following rules for each sample x.

1. Clamp x to the range [-1.0, 1.0]
2. Let s = round(x × 32767.0). round means "round half away from zero" (the semantics of the reference implementation's Rust f32::round)
3. Write out s as an i16

Therefore the range of output values is -32767 to 32767, and **-32768 does not appear**. The report's decode.peak_abs / decode.rms (§9) are computed from the f32 values before quantization.
### 7.3 Write-Out Procedure and Handling of Failures

- The implementation must write the entire WAV to a temporary file with `.part` appended to the output path, then perform the verification in §8, and **only if verification succeeds**, remove the existing output file (if any) and rename the temporary file to the output path
- If a failure occurs at any stage including verification, only the temporary file must be deleted, and the existing file at the output path must not be modified (even if `--overwrite` is specified, the original file remains until verification is complete)
- Failures in writing the temporary file, removing the existing output, or renaming result in io_error / write_failed
- If a file with the same name as the temporary file remains, it is deleted before writing

## 8. Verification (Entry Probe → Execution → Exit Probe)

Following the flow common to all components (Overall Design §4), decode uses probe at entry and exit to perform measurement and reconciliation. The invocation method for probe and the handling of failures are governed by §2.5.

### 8.1 Entry

- probe is executed against the input file, obtaining the measured values of format and streams (the source of the input section of the report; §9)
- If no input stream corresponding to the selected audio stream is found in the probe result, this results in verification_failed / selected_audio_stream_missing. Method of correspondence: for the AAC path, "among the probe's streams, those with codec_type of audio are counted in order, and the one matching the order of the selected audio track (decode.selected_audio_track)"; for the MP3 path, "the first audio stream"
- If probe returns a structured error for the input, the failure inherits that category / code

### 8.2 Exit Checks

probe is executed against the temporary output file, and the following checks are reconciled. The checks appear in the report in this order.

**AAC Path**:

| name | expected | actual | Condition for ok |
|---|---|---|---|
| stream_count | 1 | Number of streams in the output | Exact match |
| stream0.codec_type | `audio` | codec_type of output streams[0] | Exact match |
| stream0.sample_rate | sample_rate of the selected input stream | sample_rate of output streams[0] | Exact match |
| stream0.channels | channels of the selected input stream | channels of output streams[0] | Exact match |
| stream0.duration | duration of the selected input stream | duration of output streams[0] | Absolute difference ≤ 0.05 seconds |
| format.duration | duration of the selected input stream | duration of output format | Absolute difference ≤ 0.05 seconds |
| frames_decoded | Number of samples in the input track | Number of decoded frames | Exact match |
| pcm_samples | Number of samples that §5.3 presents for the number of samples in the input track | Number of samples per channel in the actual PCM | Exact match |
| output_size | `> 0` | Byte size of the temporary file | Greater than 0 |
| mismatched_samples | `0` | Number of samples that do not correspond between the temporary file and the decoded PCM | Exactly 0 |

**MP3 Path**: The composition is the same. However, the following points differ.

- The name of the second check is `stream0_codec_type` (the notation differs from `stream0.codec_type` in the AAC path; §13-4)
- The expected value of frames_decoded is the number of decoded frames itself
- The expected value of pcm_samples is the total sample count after removal as described in §6.4, and is derived from the same decode result as actual (§13-9)

Details of duration reconciliation: if both values are absent, they are considered a match. If only one is absent, this is considered a mismatch. Otherwise, the tolerance in the table above applies. The duration of the input is the one that probe reports. Since version 0.3 of the probe specification, this is how long the track plays by its edit list (§5.5 there), also if the only segment_duration is 0; until then, such a file was refused if the part started more than 0.05 seconds into the media. For integer and string checks, a match is considered to hold only if both values are absent; otherwise, an exact match is required.

Details of mismatched_samples: the implementation **must** read the temporary file back and compare every stored sample with the PCM sample of the same frame and channel. The code that reads the file **must not** share code with the code that wrote it.

- A stored sample s corresponds to the PCM sample x if x is a finite number and |s − 32767 × clamp(x, −1.0, 1.0)| ≤ 0.501. Half a step is what rounding to the nearest integer can leave, so the check does not repeat the rounding rule of §7.2. The remaining 0.001 covers the product x × 32767.0 formed in single precision, whose error is at most 2⁻¹⁰
- A sample that exists only in the file or only in the PCM does not correspond
- If the file cannot be interpreted as PCM WAV, the check is not ok

The checks above it compare the header and the counts. This one makes swapped channels, a shift by one sample, a wrong scale, a changed sample and a PCM value that is not a finite number end as a failure instead of as a file that looks right. It does not see an error in the decoding itself, because both sides come from the same decoded PCM (§12-3 and §12-4 cover that by comparison with an independent decoder), nor which of the two neighbors was taken where the value lies halfway between them.

### 8.3 Verification Failures

- If even one check is not ok, this results in verification_failed / mismatch, and the names of the failed checks are enumerated in the message. The output file is not created (§7.3)
- If the probe output cannot be interpreted, or if probe fails in a form other than a structured error, this results in verification_failed / mismatch
- If the temporary file cannot be read back for mismatched_samples, this results in verification_failed / probe_unavailable
- Success occurs only if all checks are ok, and the report's verified is always `true` on success (since failures are returned as errors rather than in the report, a report with `verified: false` does not exist)
## 9. Report

### 9.1 Overall Structure and Field Definitions

The report consists of six parts: `input` / `output` / `decode` / `streams` / `verified` / `checks`. The output order of fields is fixed in the order shown in the table below. Fields whose values cannot be obtained **are omitted** (null is not returned; in CSV, the field becomes blank).

| Field | Type | Unit | Appearance Condition | How the Value Is Determined |
|---|---|---|---|---|
| input.path | String | - | Always | The input path passed as an argument, as-is |
| input.format_name | String | - | Always | format.format_name from the entry probe |
| input.duration | Number | seconds | When the entry probe returns format.duration | Value from the entry probe. Notation per §9.3 |
| input.size | Integer | bytes | Always | Number of bytes in the input file |
| input.streams | Integer | - | Always | Total number of streams from the entry probe (not the count from decode's own container analysis; §13-8) |
| output.path | String | - | Always | The output path passed as an argument, as-is |
| output.size | Integer | bytes | Always | Number of bytes in the output file |
| decode.audio_tracks | Integer | - | Always | MP4 path: total number of audio tracks. MP3 path: always 1 |
| decode.selected_audio_track | Integer (1 or greater) | - | Always | Order of the selected audio track (1-based) |
| decode.selected_stream_index | Integer (0 or greater) | - | Always | MP4 path: index among all traks (0-based; non-audio tracks are also counted). MP3 path: always 0 |
| decode.codec_name | String | - | Always | MP4 path: codec name of the selected track (`aac` on success). MP3 path: `mp3` |
| decode.profile | String | - | Always | AAC path: `LC`. MP3 path: one of `MPEG-1 Layer III` / `MPEG-2 Layer III` / `MPEG-2.5 Layer III` |
| decode.frames | Integer | - | Always | Number of decoded frames (in the AAC path, this matches the number of access units) |
| decode.samples_per_channel | Integer | samples | Always | Number of samples per channel in the output (§5.3 / §6.4) |
| decode.priming_samples | Integer | samples | Always | Number of samples removed from the beginning (§5.3 / §6.4). 0 if no removal occurred |
| decode.trailing_samples | Integer | samples | Always | Number of samples removed from the end (§5.3 / §6.4). 0 if no removal occurred |
| decode.sample_rate | Integer | Hz | Always | Sample rate of the decoded result (derived from the ASC in the AAC path) |
| decode.channels | Integer | ch | Always | Number of channels in the decoded result |
| decode.peak_abs | Number | - | Always | Maximum value of \|x\| across all channels and all samples of the PCM **before quantization**. Notation per §9.3 |
| decode.rms | Number | - | Always | Root mean square across all channels and all samples of the PCM **before quantization**. Notation per §9.3 |
| streams[].index | Integer | - | Always | Always 0 (streams has only one element) |
| streams[].codec_name | String | - | Always | Always `pcm_s16le` (describes the output WAV) |
| streams[].codec_type | String | - | Always | Always `audio` |
| streams[].samples | Integer | samples | Always | Same value as decode.samples_per_channel |
| streams[].duration | Number | seconds | Always in the AAC path. In the MP3 path, when sample_rate is not 0 (effectively always) | samples_per_channel / sample_rate. Notation per §9.3 |
| verified | Boolean | - | Always | Always true on success (§8.3) |
| checks[].name | String | - | Always | Check name from §8.2 |
| checks[].expected | String | - | Always | String representation of the expected value (numeric values are also serialized as strings) |
| checks[].actual | String | - | Always | String representation of the measured value |
| checks[].ok | Boolean | - | Always | Determined by the condition in §8.2 |
### 9.2 Representation by Format

#### JSON

- The structure is `{"input": {...}, "output": {...}, "decode": {...}, "streams": [...], "verified": true, "checks": [...]}`. The indent is 2 spaces
- The string escaping rules are the same as JSON in the probe specification §8.3
- Numeric notation follows §9.3

#### XML

- The first line outputs `<?xml version="1.0" encoding="UTF-8"?>`
- The root element is `decode`, and it has a `verified` attribute
- The child elements are `input` / `output` (each field as an attribute), `selection` (all fields of the decode section as attributes), `streams` (with `stream` children), and `checks` (with `check` children). The order of attributes is the order of the table in §9.1. A field that is omitted does not output its attribute at all
- The attribute value escaping rules are the same as XML in the probe specification §8.3

#### CSV

- No header row is attached. Lines end with LF
- The structure of rows is fixed:
  - `input, path, format_name, duration, size, streams` (6 columns)
  - `output, path, size` (3 columns)
  - `decode, audio_tracks, selected_audio_track, selected_stream_index, codec_name, profile, frames, samples_per_channel, priming_samples, trailing_samples, sample_rate, channels, peak_abs, rms` (14 columns)
  - `stream, index, codec_name, codec_type, samples, duration` (6 columns. One row per element of streams, but the element is always exactly one)
  - `check, name, expected, actual, ok` (5 columns. One row per element of checks)
  - `verified, true` (2 columns)
- A field that is omitted becomes a column with an empty string. The value quoting rules are the same as CSV in the probe specification §8.3

### 9.3 Numeric Notation

- duration (input.duration / streams[].duration) is always output fixed to 6 decimal places (e.g., `10.000000`, `10.007800`)
- decode.peak_abs / decode.rms are always output fixed to 6 decimal places (e.g., `0.189332`)
- All other numeric fields are output as integers
- The above notation is identical across JSON, XML, and CSV
- A newline is attached to the end of the entire report. In the current reference implementation, in addition to the trailing newline output by the renderer, one more newline is attached, resulting in a blank line at the end (§13-5)
## 10. Error Taxonomy

On failure, a single line of JSON (terminated by a trailing newline) of the following form is returned to standard error (always JSON, regardless of the value of --format):

```
{"error": {"code": "<code>", "category": "<category>", "message": "<human-oriented description>"}}
```

- What is included in the contract is the **category, code, and exit code**. The message is a human-oriented description, and its wording is not part of the contract (implementations may change it). The fact that a space follows the colon in the format above is a formatting characteristic of the current reference implementation, and differs from the format in probe spec §9 (no space) (§13-3. The meaning as JSON is identical)
- The categories and codes returned by decode are limited to the following. The occurrence condition for each code is defined in terms of the input and arguments

| category | code | Occurrence condition |
|---|---|---|
| io_error | output_is_input | Check 1 of §2.4 (the output path matches the input path) |
| io_error | output_exists | Check 2 of §2.4 (the output exists and --overwrite is not given) |
| io_error | read_failed | Reading of the input file failed (**including the case where it does not exist**. No distinction is made for file_not_found. §13-1) |
| io_error | write_failed | Writing of the temporary file, removal of the existing output, or rename failed |
| unsupported_format | unsupported_format | None of the paths in the §3 determination apply. There is no moov. The ID3v2 header is invalid (§6.1). The stream is MPEG Layer I / II (§6.2) |
| unsupported_format | unsupported_output | Check 3 of §2.4 (the output path does not end in .wav) |
| unsupported_format | no_audio_track | On the MP4 path, there is not even one audio track (§4.3-1) |
| unsupported_format | unsupported_codec | The codec of the selected track is not AAC, or objectTypeIndication is not 0x40 (§4.3-3, 4) |
| unsupported_format | missing_decoder_config | The mp4a track has no ASC (esds is absent or unreadable. §4.3-5) |
| unsupported_format | unsupported_profile | The ASC's audioObjectType is not 2 (§5.1) |
| unsupported_format | unsupported_sample_rate | The ASC's sample rate index is 12–14, or the explicit rate is not in the standard table (§5.1) |
| unsupported_format | unsupported_channel_config | The ASC's channelConfiguration is not 1 or 2 (§5.1) |
| unsupported_format | unsupported_frame_length | The ASC's frameLengthFlag is 1 (§5.1) |
| unsupported_format | unsupported_element | A CCE / LFE / PCE element appeared in the bitstream (§5.2) |
| unsupported_format | unsupported_prediction | predictor_present is set in the ICS (§5.2) |
| unsupported_format | unsupported_gain_control | gain_control_present is set in the ICS (§5.2) |
| unsupported_format | unsupported_extension | An SBR extension (type 13 / 14) appeared in a fill element (§5.2) |
| unsupported_format | unsupported_edit_list | The edit list of the selected track plays a part at a rate other than 1.0, or its parts together are longer than the media (§5.3) |
| corrupt_file | truncated | A box range or end-of-box overrun, sample data outside the file range, elst truncation, an overrun while reading an AAC bitstream containing an ASC, or truncation of MP3 frame / side information |
| corrupt_file | invalid_header | A box size less than the header size, stsc inconsistency, sample offset overflow or inconsistency, or a missing stsd entry |
| corrupt_file | missing_required_box | Missing mvhd / mdhd / minf / stbl / stsd / stsz / stsc / stco or co64 within the audio track (§4.1) |
| corrupt_file | invalid_bitstream | Excess AAC channel elements or a channel-count mismatch, an unknown element ID, an abnormal bit-read width, the reserved value of ms_mask_present, or a misplaced intensity codebook (§5.2) |
| corrupt_file | invalid_data | MP3 path: no frame sync or sync lost partway through, stream parameters (version, sample rate, channel count) changed partway through, not even one frame present, or an out-of-range value in the side information |
| invalid_argument | track_out_of_range | --track is outside the valid range (MP4 path: 1 through the number of audio tracks. MP3 path: 1 only. §4.3-2) |
| verification_failed | probe_unavailable | The probe binary cannot be started (§2.5), or the temporary file cannot be read back (§8.3) |
| verification_failed | mismatch | A check mismatch under §8.2, the probe's output cannot be interpreted, or probe failed in a form that is not a structured error (§8.3) |
| verification_failed | selected_audio_stream_missing | The selected audio stream is not found in the entry probe's result (§8.1) |

- Note (normative): if the entry/exit probe returns a structured error for the input or output, that category / code is carried through as-is as the failure (the sole exception to being limited to the codes in the table above)
- Note (normative): **decode itself does not return decode_required**. decode_required is a code returned by loudness / silence / extract to indicate "run decode first"; for input that decode does not support, what decode returns is unsupported_format (§13-6)
## 11. Comparison with ffmpeg (Declaration of Design §2.1 Principle 6)

decode **must** surpass the equivalent ffmpeg operation (`ffmpeg -i input -map 0:a:N out.wav`, etc.) along the following axes:

- **Always Reporting Signal Information**: The peak (decode.peak_abs) and RMS (decode.rms) of the decoded result are included in the report every time. This is not obtained from ordinary ffmpeg decoding and requires an additional pass such as the astats filter
- **Deterministic Failure**: Failures are returned as structured errors (category / code / exit code), and no output file remains (§7.3). ffmpeg may return incomplete output while issuing warnings
- **Built-In Exit Verification**: The output is re-measured with probe, and every sample in it is compared with the decoded PCM (§8). ffmpeg has no equivalent self-verification
- **Reporting of Gapless Information**: The numbers of samples removed at the beginning and at the end are explicitly stated in the report (decode.priming_samples, decode.trailing_samples)
- **Exactness of the Presented Part (Measured)**: The output consists of exactly the samples that the edit list names (§5.3), and a list that cannot be applied is refused. ffmpeg 9.1 departs from the list without a message. For parts of 10,000 and 5,000 samples it outputs 15,360 samples, because the first part runs on to the end of a frame, and the second part starts 720 samples late. For a media timescale of 90,000 at a sample rate of 44,100 Hz it starts 1,066 samples (24 ms) late. Of 54,444 samples in a file with a movie timescale of 1,000 it drops the last 25. A media_rate of 2.0 is ignored. decode outputs 15,000, 44,100 and 54,444 samples from the stated positions and refuses the rate
- **Memory and Speed on Short Files (Measured)**: For a 5-second stereo MP3 file, OMVA took 0.036 seconds against ffmpeg's 0.051 seconds, and it needed 13 MB of memory against 47 MB. For 10 seconds of AAC it needed 13 MB against 48 MB, but was slower (see the axes of inferiority below). However, this is a declaration of measured values and is not a conformance condition of the specification

The axes in which decode is inferior are as follows, and are declared without concealment.

- **Scope of Support**: Only AAC-LC and MP3 codecs are supported, only 1–2 channels are supported, and only sample rates within the standard table are supported. ffmpeg supports virtually any codec or format
- **Speed (Measured)**: For 300 seconds of stereo audio, OMVA took 2.2 seconds against ffmpeg's 0.50 seconds (AAC, 48 kHz) and 2.1 seconds against 0.55 seconds (MP3, 44.1 kHz), about four times as long. For a 10-second AAC file it took 0.077 seconds against 0.057 seconds. Only on very short files is it ahead, because ffmpeg takes longer to start. Measured on 2026-12-23 with ffmpeg 9.1 on a 4-core virtual machine, best of 5 runs (15 runs for the short files). Until 0.2 this section stated that OMVA is faster on a 10-second AAC file; that was measured against an older ffmpeg
- **Memory on Long Inputs (Measured)**: The whole decoded track is held in memory. For the 300 seconds above, OMVA needed 178 MB (AAC) and 162 MB (MP3) against ffmpeg's 48 MB, which does not grow with the length
- **Gapless Information in iTunSMPB (Measured)**: Files that state the priming and the padding only in iTunSMPB, such as those of the encoder fdkaac 1.0.0 in its default setting, are decoded with both. For 52,920 samples at 44.1 kHz the output has 55,296 samples and the audio starts 2,048 samples (46 ms) late. The report does not point this out: priming_samples is 0. ffmpeg 9.1 outputs exactly the 52,920 samples (§14-4)
- **Waveform Agreement for PNS**: PNS is deterministic but does not match other decoders at the sample level (it matches only in energy; §12)
- **Input Containers**: AAC is supported only in ISO BMFF, and MP3 only as a standalone file. AAC in ADTS, MP3 in MP4, and the like are not supported

## 12. Conformance Testing

Conformance is judged from the following perspectives. The numerical criteria are transcribed as primary information from the acceptance criteria actually used during development of the reference implementation (test suite: tests/decode/run_tests.py).

1. **Structural Correctness**: The input determination, track selection, and output WAV format in §4–§7 **must** conform to this specification
2. **Sample Count Agreement**: Compared against the decoding result of ffmpeg 9.1 (pcm_s16le), the output's sample count, channel count, and sample rate **must match exactly** (no tolerance). This is judged on fixtures for which the rules of §5.3 / §6.4 and those of ffmpeg lead to the same part: one entry in the edit list, a media timescale equal to the sample rate, and an end that the movie timescale can state exactly. ffmpeg 6.1.1 does not serve as the reference, because it leaves the padding at the end of AAC tracks in place
3. **Waveform Agreement (Deterministic Fixtures)**: Compared against the ffmpeg decoding result, the maximum per-sample absolute error **must be 64 LSB or less**, and the RMS error of the waveform difference **must be 2 LSB or less**. For 48kHz stereo and 32kHz mono fixtures, the maximum absolute error criterion is **128 LSB or less** (the RMS error criterion is the same). The fixtures **must** include stereo files whose bands use the rules for joint stereo in §5.2: mid and side, mid alone, intensity in phase and out of phase, in long and in short windows. Shared noise is excepted, because ffmpeg 9.1 does not share it
4. **Energy Agreement (Fixtures Containing PNS)**: Sample-level comparison is not performed. Compared against the ffmpeg result, the RMS of each 1024-sample frame **must** differ by 15% or less, and the mean level over the file in each of 16 equal parts of the spectrum by 0.75 dB or less. One step of the noise energy in the bitstream is 1.5 dB (19% of the amplitude), so both limits lie below the smallest error in it. They cannot be much lower: ffmpeg 9.1 and FAAD2 2.11.1, which only use different random values, differ by up to 6% in a frame. The fixtures **must** contain noise in a substantial part of the bands and no frame near silence. Until 0.2 the limit was 5% per frame, but the fixture was a tone above the bandwidth of the encoder: almost all of its frames were below one LSB, so that the comparison said nothing about PNS
5. **Error Agreement**: In each of the following cases, the category / code as specified in the tables of this specification **must** be returned, and no output file **must** remain:
   - An MPEG Layer II stream → unsupported_format
   - An MP3 truncated partway through → corrupt_file / truncated
   - `--track 2` on the MP3 path → invalid_argument / track_out_of_range
   - WAV input → unsupported_format / unsupported_format
   - A corrupted MP4 → corrupt_file / truncated
   - A video-only MP4 → unsupported_format / no_audio_track
   - An out-of-range `--track` specification → invalid_argument / track_out_of_range
   - An output path that is not .wav → unsupported_format / unsupported_output
   - An output path identical to the input path → io_error / output_is_input
   - Execution without `--overwrite` against an existing output → io_error / output_exists
6. **Self-Contained Verification**: In a successful run, all checks in §8.2 **must** be ok, and `verified` in the report **must** be true
7. **Positioning of Byte-Identity**: Exact byte-for-byte agreement of the output WAV with other implementations is not treated as a conformance condition. The complete fixing of internal computation precision and rounding is undecided (§14-1). Judgment is based on the numerical criteria in 2–4
8. **Planted Defects at the Exit**: When one of the following defects is planted in the file that §8.2 reads back, mismatched_samples **must** count every sample that no longer corresponds: the channels swapped, the samples shifted by one frame, one sample changed by one step, one frame missing or added, the scale 32768 instead of 32767, a PCM value that is NaN or infinite
9. **Presented Part**: For a file whose tables are altered as follows, the output **must** consist of exactly the samples that §5.3 names, taken from the decoding result of the same frames without an edit list: an end inside a frame; a start and an end inside the media; an end less than one unit of the movie timescale before the end of the media; an end slightly beyond the media; a segment_duration of 0; a last sample shorter than a frame without an edit list; a last delta of 0 and one longer than a frame; two parts, also in reverse order; an empty edit in front of the part; a version 1 list; a media timescale other than the sample rate. A media_rate other than 1.0, and parts that together are longer than the media, **must** result in unsupported_format / unsupported_edit_list
10. **Sample Entries**: AAC in MP4, and in MOV with entries of version 1 and 2, at 48000, 88200 and 96000 Hz, **must** be decoded. The output for a MOV file **must** be bytewise the same as for the MP4 file with the same frames and the same edit list

## 13. Divergence from Implementation (Discrepancies Between the Current Reference Implementation and Family Conventions)

The reference implementation was developed prior to the establishment of the probe specification, and there are points where it diverges from family conventions. The following is a record of the current state; which side is to be treated as authoritative is determined by the note for each item.

1. **Inconsistency between read_failed and file_not_found**: decode treats all input read failures as io_error / read_failed, and does not distinguish the case where the file does not exist. probe specification §9 defines file_not_found as a separate code. Unification across the family as a whole will be decided as part of the development of the canonical error classification (Fable review finding #1). This specification transcribes the current actual behavior (read_failed)
2. **Asymmetry in codes for a missing moov**: when moov is absent, the result is unsupported_format / unsupported_format, but when mvhd is absent, the result becomes corrupt_file / missing_required_box (§4.1). In probe, a missing moov is also missing_required_box. This stems from the fact that decode's container parsing is a separate implementation from probe's
3. **Whitespace in error JSON**: the top-level error JSON of decode is output in a format with a space after the colon (§10). The format of probe specification §9 has no space. The meaning as JSON is identical, but users who compare it as a string need to be careful
4. **Variation in check name notation**: the notation differs between `stream0.codec_type` (dot) on the AAC path and `stream0_codec_type` (underscore) on the MP3 path (§8.2). Consumers of the report need to handle both. Future unification is a matter for consideration
5. **Trailing blank line in the report**: the report output has an additional newline at the end, ending with a blank line (§9.3). The convention of the probe specification is a single trailing newline
6. **decode_required is not returned**: decode returns unsupported_format for unsupported input. This also applies to WAV input, and its role differs from decode_required, which loudness / silence return for "input that requires decode" (note in §10)
7. **invalid_data is a code specific to decode**: corrupt_file / invalid_data on the MP3 path is a code that does not exist in the classification of the probe specification. decode introduced it to represent internal inconsistency within the bitstream
8. **Origin of input.streams**: input.streams in the report is the total stream count reported by the entry-point probe, not the trak count counted by decode's own container parsing (§9.1). Because the two parsers coexist, for inputs where the two disagree, the value in the report and decode's internal state can fail to match
9. **The pcm_samples check on the MP3 path is not independent**: because both expected and actual are derived from the same decode result, an error in the derivation of the sample count itself cannot be detected (§8.2). frames_decoded on the AAC path is independent because it is cross-checked against the sample table of the input container
10. **A non-numeric value for --track is a usage error**: `--track abc` results in a usage error with exit code 2 (§2.2). In loudness / silence, the convention is that an invalid numeric parameter is returned as invalid_argument / invalid_range, which is not aligned within the family
## 14. Open Issues

1. **Computation Precision and Byte Identity**: If the precision of internal computation (the use of f32 / f64), the order of operations, and quantization were completely fixed, byte-identical output across implementations could be required. However, the reference implementation does not fix precision (IMDCT is partly f64, with the rest in f32; dequantization uses a tabulated powf approximation), and this specification does not make byte identity a conformance condition (§12-7). Whether byte identity will be required in a future version is undecided (noted here in response to Fable review finding #5)
2. **Handling of the WAV Header for Huge Inputs**: When the number of output samples exceeds the range representable by the u32 data length (over approximately 6.8 hours for 44.1kHz stereo), the current reference implementation caps the header's data length at the maximum value of u32 while still writing out all of the samples themselves, causing a mismatch between the header and the actual data. No empirical verification has been obtained for inputs in this range, and the correct handling (whether to treat it as an error, or to use RF64) is undecided
3. **Audio Tracks with a Sample Count of 0**: For an audio track with 0 frames, it is expected that a 0-sample WAV is output normally, but this has not been confirmed empirically, including the behavior of the exit-validation duration check
4. **iTunSMPB**: Whether to support it, for AAC files that state the priming and the padding only there, is undecided. If supported, a revision of §5.3 would be required
5. **Expansion of Supported Scope**: Whether and when to support HE-AAC (SBR / PS), multichannel (e.g., 5.1), and AAC in ADTS is undecided. Any of these would be defined by raising the version of this specification
6. **Specification Licensing and Governance, and the Location of the Conformance Suite**: This is an open issue shared with probe specification §13, and will be decided there
7. **Relationship to the Canonical Error Taxonomy**: The code table in §10 is a transcription of the current reference implementation's actual behavior, and may be revised to align with the family-wide canonical error taxonomy (Fable review finding #1) once that is established
8. **Delay Expressed by an Empty Edit**: An empty edit in front of the audio delays it relative to the other tracks of the file. decode neither writes this delay as silence nor reports it (§5.3), so a user who combines the output with the video again has to take the delay from the input. Whether to report it is undecided

---

## Change History

| Version | Date | Content |
|---|---|---|
| 0.3-draft correction | 2026-12-23 | **probe 0.3 (§3, §8.2).** decode still reads its input by version 0.2 of the probe specification, but compares its output with what the current probe reports. An AAC track whose only edit has the length 0 and starts more than 0.05 seconds into the media was refused with verification_failed; it is now decoded, because probe reports how long such a track plays. The number of channels and the length of MP3 files are those of probe 0.3 as well |
| 0.3-draft correction | 2026-12-23 | **The sample entry (§4.2, §12-10).** AAC was refused in every MOV file, with missing_decoder_config, because `esds` was not looked up where QuickTime puts it. AAC above 65535 Hz was refused with verification_failed, because probe reported another sample rate. Both are now read by the rules of the probe specification §5.4. 275 AAC files from ffmpeg 9.1, FDK AAC and FAAC were copied into MOV; all of them are decoded, 209 to the same bytes as from MP4 and the others without the samples that the edit list of the MOV file leaves out |
| 0.3-draft | 2026-12-23 | **Joint stereo corrected (§5.2).** The rules were not stated, and the reference implementation departed from ISO/IEC 14496-3 in three ways, each of them with `verified: true`. A flagged band was left as mid and side if either of the two had codebook 0, so that a signal that is the same in both channels came out in the left channel only. The right channel of an intensity band was some 2^25 times too quiet, which is silence, and an ms_mask_present of 2 turned its sign around. Noise in both channels of a flagged band was not shared. The fixtures of the suite, encoded with ffmpeg 6.1.1, contained no such bands, and the exit checks compare the file with the decoded PCM, not with the input. The correction was verified with 281 files from four encoders (ffmpeg 9.1 and 6.1.1, FDK AAC 2.0.2, FAAC 1.30). 223 of them agree with ffmpeg 9.1 to within 1.3 LSB; before the correction, 139 of these did not. The other 58 contain noise. In these, no band level departs by more than 1.3 dB from the nearer of ffmpeg 9.1 and FAAD2 2.11.1. **The presented part.** The output is exactly the part that the file presents (§5.3). The padding at the end of AAC tracks is removed according to the edit list and `stts`, all entries of the edit list are applied, and a list that decode cannot apply is refused (unsupported_edit_list, §10). Until 0.2, everything from the first presented sample to the end of the last frame was output, and a file whose edit list ended more than 0.05 seconds before that failed with verification_failed / mismatch. The number of samples removed at the end is reported in the new field decode.trailing_samples (§9.1), also for MP3 (§6.4). In CSV it is a new column after priming_samples; the row now has the 14 columns that §9.2 stated before, when it had 13. **Comparison.** The comparison with ffmpeg (§11) and the conformance conditions (§12-2 to §12-4, §12-9) refer to ffmpeg 9.1, the latest stable version, instead of 6.1.1. Against it, decode is slower except on very short files |
| 0.2-draft | 2026-12-23 | Added the exit check mismatched_samples (§8.2), which compares every sample of the written file with the decoded PCM, together with its failure rule (§8.3, §10) and its conformance condition (§12-8). Until 0.1 the exit checks read the header and the counts only. The output file and every other field are unchanged. Added the speed on long inputs to the axes on which decode is inferior to ffmpeg (§11) |
| 0.1-draft | 2026-12-07 | Initial version. Created based on the current behavior of the reference implementation decode (AAC-LC / MP3), in response to Fable review (2026-12-07) finding #2 |
