# OMVA decode Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA decode Contract Specification |
| Version | 0.11-draft (2027-01-02) |
| Status | **Draft, unpublished**. Up to version 0.3 this specification recorded the behavior of an implementation that was older than it. It was drafted in response to Fable review (2026-12-07) finding #2, "Three specifications normatively reference the audio decode component's contract specification even though it does not exist". Since version 0.4 the specification comes first, and the implementation follows it |
| Reference implementation | The decode in kajisho5/OMVA (packaged version 0.1.0, Rust, zero external crates). The decoders (AAC-LC, MPEG audio, FLAC, AC-3 and E-AC-3) and the placement of the sound in time are part of the library crate `omva`. analyze uses the same code |
| Primary Standard References | ISO/IEC 14496-12 (ISO BMFF, the structure of MP4/MOV), ISO/IEC 14496-3 (MPEG-4 Audio, the AAC bitstream and AudioSpecificConfig), ISO/IEC 11172-3 / 13818-3 (MPEG Audio, the frame structure of the three layers), RIFF/WAVE format (Microsoft, the WAVE Format specification; referenced as the output format), EBU Tech 3306 (RF64, for WAV files above 4 GiB) |
| Referenced specifications | probe contract specification 0.3 (the format of a file, the frames of MPEG audio, WAV), movie model specification 0.3 (reading MP4/MOV, and when a movie plays what) |

## 1. Positioning of This Specification

- What is published as an OMVA specification is the "contract of the component" (Overall Design §8). The contract of decode refers to the promise regarding three things: **what it accepts (input), what it returns (the output WAV and report), and how it fails (errors)**. The implementation method (the language, the internal processing procedure itself) is not included in the contract. However, this specification defines the determination procedures and the derivation methods of fields to the extent necessary to guarantee "the same input returns the same output"
- The responsibility of decode is limited to "restoring compressed audio to PCM" and writing it without any loss, as WAV or FLAC. loudness / silence do not receive compressed audio directly; they take this component's output WAV as input (loudness specification §3, silence specification §3). analyze defines its measured values on the premise of "the same decoding as decode" (analyze specification §7.2). This specification defines here the premise that these three specifications reference normatively
- Claim of conformance: An implementation that conforms to this version of this specification may claim "OMVA decode Specification (version) Conformant." The method for determining conformance is in §12. However, the waveform criteria in §12 are error-based, and byte-identical output is not included among the conformance conditions (§14-1)
- The ultimate basis for "correctness" is the primary standards and the definitions in this specification, not agreement with ffmpeg's output. Agreement checking is merely a verification means during the transition period (Overall Design §8, "Independence of Semantics")
- Normative expressions: provisions in this specification written as "**must**" or "**must not**" are mandatory conditions for conformance. "**Is output**" and "**is omitted**" define the observable behavior of a conformant implementation. Passages written as "In the reference implementation, ..." are informative and are not provisions
- Where decode departs from the conventions of the other components, §13 says so

## 2. Interface

### 2.1 Invocation Form

```
decode [--format <format>] [--overwrite] [--track <n>] <input file> --output <output path>
```

- `--format` is one of `json` / `xml` / `csv` (case-sensitive). When omitted, `json` is used
- `--output` is required and specifies the path of the output. If it ends with `.flac`, the output is a FLAC file (§7.5), otherwise a WAV file. Both the forms `--output <value>` and `--output=<value>` are accepted
- `--track` selects the audio track, specifying its order (1-indexed) among the audio tracks. When omitted, `1` is used. Both the forms `--track <value>` and `--track=<value>` are accepted. The interpretation of the value is governed by condition 4 of §2.2
- `--overwrite` is a flag permitting overwriting when the output file already exists
- `--format` / `--track` / `--output` may each be specified multiple times, in which case the **last specification** takes effect. The order of options and positional arguments is free
- There must be exactly one positional argument (the input file path)

### 2.2 Argument Syntax Errors (usage errors)

If any of the following applies, the implementation must treat it as a usage error, return an error of the category `usage` (Registry §3.1) with the usage `decode [--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>` in `details`, and exit with exit code **2**. Nothing is written to standard output.

1. There is no positional argument, or there are two or more
2. `--output` is absent, or the value of `--output` is not given as a following argument (it is at the end of the argument list)
3. The value of `--format` is not given as a following argument, or the value is none of `json` / `xml` / `csv` (including the empty string)
4. The value of `--track` is not given as a following argument, or the value cannot be interpreted as an unsigned integer (including negative numbers, decimals, and non-numeric strings; therefore `--track 0` is not a usage error but rather track_out_of_range in §4.2)
5. There is an argument beginning with `--` that is none of `--format` / `--overwrite` / `--track` / `--output` (therefore a file name beginning with `--` cannot be specified; an argument beginning with a single `-` is treated as a positional argument)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit Code | Standard Output | Standard Error |
|---|---|---|---|
| Success | 0 | The report in §9 | Nothing is written |
| Processing failure | 1 | Nothing is written | The structured error in §10 (one line of JSON) |
| Argument syntax error | 2 | Nothing is written | An error of the category `usage` as one line of JSON |

### 2.4 Order of Pre-checks

After argument interpretation succeeds, the implementation **must** perform the following checks **in this order**. If an earlier check applies, the later checks are not performed, and processing terminates with that error.

1. **output_is_input**: The output path and the input path name the same file (§10). If both exist, they are compared after symbolic links have been resolved, otherwise as absolute paths.
2. **output_exists**: A file exists at the output path and `--overwrite` is not given.
3. **unsupported_output**: The output path ends neither with `.wav` nor with `.flac` (case-insensitive).
4. **Opening the input**, by the rules of the probe specification §2.4: file_not_found if it does not exist, io_error if it is not a regular file or cannot be read.

Because of this ordering, even when the input file does not exist, problems on the output side (1 through 3) may be reported first.

### 2.5 Determinism, Environment and Memory

- For identical input file content and identical arguments, the output WAV **must** be byte-for-byte identical, on every system and processor for which the implementation exists. The report **must** be identical except for the input/output paths (including the literal strings given as arguments)
- The mathematical functions of a system (sine, powers) are therefore no basis for the tables of a decoder: their last digits differ between systems, and this is enough to change samples. The implementation needs functions of its own for them
- Processing **must not** use the time of day, OS-derived random numbers, the network or another process. The noise of PNS follows from the bytes of the input (§5.2)
- Several threads may decode frames at the same time. Their number and the division of the frames **must not** change anything: neither a sample, nor the report, nor which error is reported. A thread therefore first decodes as many frames in front of its own as the decoder keeps something of: one for AAC, none for FLAC, two for MP3, whose main data is put together in the order of the frames before that. Of several errors, the one that comes first in the order of the frames is reported
- The input is read in parts, and the output is written in parts. The memory that decode needs **must not** grow with the length of the sound, apart from the tables with which an MP4 file describes its samples

### 2.6 Telemetry

- This component is subject to OMVA telemetry recording. The tool name is `decode`, and the recorded items and activation condition (environment variable `OMVA_USAGE_LOG`) follow the OMVA common telemetry rules (not redefined in this specification)
- Reference (behavior of the current common implementation): What is recorded is only the tool name, version, success/failure, failure classification (kind = error category, reason = error code), the names of options used (whichever of `--format` / `--output` / `--overwrite` / `--track` were actually passed), and elapsed time; file paths and argument values are not recorded. For usage errors, kind is recorded as `usage`. A failure to record does not affect the result or exit code of this processing

## 3. Format Determination

The format follows from the content of the input alone, by the procedure of the probe specification §3. The extension is not used. decode **must** agree with probe on what the file is, which streams it has and how long they are.

| What probe states | What decode does |
|---|---|
| MP4 / MOV (`mov,mp4,m4a,3gp,3g2,mj2`) | §4 and §5 |
| FLAC (`flac`) | §4 and flac-spec.md |
| Files of frames (`ac3`, `eac3`, `adts`) | §4 and ac3-spec.md |
| AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF, AU | §4 and containers-spec.md |
| WAV with ADPCM | §4 and containers-spec.md §11 |
| MPEG audio whose first frame is Layer III | §6 |
| MPEG audio whose first frame is Layer I or II | §6.5 |
| Any other WAV | If the output is FLAC: the samples are written by §7.5. Otherwise unsupported_format / unsupported_format, because from WAV to WAV there is nothing to do |
| An error | The same error with the same `details`. For a format that probe knows by name, such as WavPack or ASF, that is unsupported_format / unsupported_format, and `details` names it |

## 4. ISO BMFF Path (MP4 / MOV / M4A)

### 4.1 Reading the File

- The file is read with the movie model (movie-model-spec.md §3). Samples that are described in movie fragments are therefore read like those in the sample tables. What the model refuses ends with the same category, code and `details` here. That holds for all tracks of the file, not only for the selected one
- An **audio track** is a track whose handler type is `soun`. **The presence of video, subtitle, or data tracks does not cause an error**. They appear only in the total count of input.streams in the report

### 4.2 Track Selection and Codec Determination

The implementation **must** perform the following determinations **in this order**.

1. If there is not even one audio track, it becomes unsupported_format / no_audio_track
2. If the value of `--track` (default 1) is outside the range of 1 to the number of audio tracks, it becomes invalid_argument / track_out_of_range (the message includes the valid range)
3. If the samples of the track use entries of the type `fLaC`, the track is FLAC, and flac-spec.md §4 and §6 apply instead of §5.1 and §5.2. Its configuration is the box `dfLa`. Steps 4 and 5 apply to it accordingly. If they use `ac-3`, `ec-3`, or `mp4a` with the objectTypeIndication 0xA5 or 0xA6, the track is AC-3 or E-AC-3, and ac3-spec.md §4 applies instead. If they use `.mp3`, or `mp4a` with the objectTypeIndication 0x6B or 0x69 and frames of Layer III, the track is MP3. With `.mp2`, or frames of the other layers, it is MP1 or MP2 (§6.5). If they use an entry of sound that is not compressed, it is that. containers-spec.md §5 and §6 then apply. Otherwise, if a sample entry that samples of the track use is not `mp4a`, or its `esds` states an objectTypeIndication other than 0x40, it becomes unsupported_format / unsupported_codec. Encrypted sound (`enca`) is among these. A track without samples is judged by its first entry. `esds` is looked up by the rules of the probe specification §5.4, which also cover the entries of QuickTime (MOV)
4. If there is no `esds`, or no AudioSpecificConfig (ASC) in it, it becomes corrupt_file / missing_required_box
5. The ASC is read (§5.1). The sample rate and the number of channels come from it, not from the sample entry. If samples use entries whose ASCs state different sample rates or channels, it becomes unsupported_format / unsupported_format
6. If the composition offsets of the samples differ from each other, it becomes unsupported_format / unsupported_format. Frames of sound are presented in the order in which they are decoded
7. If a part of the media is to be played at another speed than 1.0, it becomes unsupported_format / unsupported_edit_list. An edit list is never applied in part
8. If the track has no samples, or if the movie plays none of them, it becomes unsupported_format / no_samples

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

- If the total number of channels consumed by the elements within an access unit does not match the channels of the ASC, it becomes corrupt_file / invalid_bitstream
- If the remaining bits fall below 3, that access unit is treated as having ended (this is not treated as an error)
- Within the ICS, if predictor_present is set, it becomes unsupported_format / unsupported_prediction, and if gain_control_present is set, it becomes unsupported_format / unsupported_gain_control
- The supported tools are MS stereo, intensity stereo, TNS, pulses, and PNS (codebook 13)
- **Noise (PNS).** The random values **must** depend on nothing but the bytes of the access unit and the channel. The same frame then has the same samples after the file was cut or joined without re-encoding, and wherever decoding starts (§5.3). In the reference implementation, the seeds of the two channels are the halves of a 64-bit hash of the access unit, and noise is generated by a linear congruential method (x ← 1664525x + 1013904223, with the value given by ((x >> 8) & 0xFFFF) / 32768 − 1), then normalized to the band's target energy. That it does not match other decoders on a per-sample basis is a premise of the conformance criteria (energy comparison) in §12
- **Tools that encoders seldom use.** Up to 0.3 the reference implementation departed from other decoders in the following points, or refused the file. The independent decoders of §12 agree on them, except where the table there says otherwise
  - The first half of the window of a frame has the shape that the frame before it states. With short windows this holds for the first of the eight
  - The resolution of the TNS coefficients is stated for each window, not once per frame
  - The band at which pulses start has 6 bits. A pulse is added to the absolute value of its line. A line whose value is 0 becomes negative
  - The second length of a data stream element has 8 bits, like the first one
- **Joint stereo.** For a CPE with a common window, every scale factor band of every window group **must** be treated according to exactly one of the following rules, before TNS and the filter bank. A band is flagged if ms_mask_present is 2, or if it is 1 and ms_used is set for the band
  - **Intensity**, if the codebook of the right channel is 15 or 14: R = L × 0.5^(position / 4) for 15, and the negative of that for 14. The position is the accumulated value that the scale factor data gives for the band. The sign is turned around if ms_mask_present is 1 and ms_used is set, but not if ms_mask_present is 2. This also applies if the left channel is coded as noise
  - **Shared noise**, if the band is flagged and the codebook is 13 in both channels: both channels use the same random values, each at its own energy
  - **Mid/side**, if the band is flagged and both codebooks are between 0 and 11: L = M + S and R = M − S, where M and S are what the bitstream gives for the left and the right channel. A codebook of 0 stands for a spectrum of zeros and **must not** exclude the band. An encoder writes it for the side of a signal that is the same in both channels, and the result is that signal in both channels
  - Otherwise the channels stay as they are, also if a flagged band is coded as noise in only one of them
- **What cannot be right** ends as corrupt_file / invalid_bitstream, with the number of the frame, its time and its position in `details`: an ms_mask_present of 3; a codebook of 14 or 15 anywhere but in the right channel of a CPE with a common window; the codebook 12; a section that reaches beyond max_sfb; a max_sfb above the number of bands that the sample rate has; the reserved bit of ics_info set; a scale factor outside 0 to 255; pulses with short windows, from a band that does not exist or beyond the last line; an escape value above 8191; a TNS order above 12 (7 with short windows); and values so large that a sample is not a finite number. Up to 0.3 some of these were decoded without a message
- An access unit that ends in the middle of an element becomes corrupt_file / truncated, with the same `details`
- The definitions of Huffman decoding, inverse quantization, IMDCT, and the filter bank themselves follow ISO/IEC 14496-3. This specification does not make the precision of internal computation (in the reference implementation, mainly f32, with the IMDCT's FFT in f64) a conformance condition (§14-1)

### 5.3 Frame Processing and the Presented Part

**Frames.** The decoder returns 1,024 samples per channel for each frame, whatever time the file states for it (this applies only when frameLengthFlag = 0; §5.1). The windows of neighboring frames overlap, so these samples depend on the frame and on the one in front of it. Each part that is output is therefore decoded from the frame in front of the one in which it begins. The result **must** be the same as if the track had been decoded from its start. Frames that no part needs are not decoded, and damage in them has no effect.

**Only the part that the file presents is output.** An encoder puts samples in front of the audio (priming) and fills up the last frame, and the container states where the audio lies. The *parts* are the pieces of the movie model (movie-model-spec.md §4.1): the parts of the media that the edit list plays, the recording that `iTunSMPB` states, or the whole media if the file has neither. The rules below are computed in exact arithmetic (§4.3 there); "round" means to the nearest integer, halves upwards.

**The place of each frame.** Let t(k) be the time that the file states for frame k within the media, k = 0, 1, …, n, in units of the media timescale, and s(k) the position of its first sample in the sound of the media. The frames are laid end to end, apart from pauses: s(k) = 1024 × k + P(k), where P(k) is the length of all pauses in front of frame k.

- **Pauses inside the media.** late(k) = (t(k) − t(0)) × sample_rate / mdhd_timescale − 1024 × k states by how many samples a frame begins later than without any pause. Let *front* be the greatest of late(k−127), …, late(k), and *behind* the least of late(k+1), …, late(k+128), or of as many as there are. There is a pause between frame k and the next one if all of the following hold. P(k+1) is then round(behind), and in every other case P(k+1) = P(k):
  - the stated duration of frame k is at least 1,792 samples (1.75 frames)
  - behind − front is at least 768 samples (0.75 frames)
  - round(behind) is greater than P(k)
- If more than half of the frames have a stated duration of at least 1,792 samples, no pause is assumed anywhere. Such a file does not have gaps, but contradicts its own sample rate. The verification then fails (§8.2)
- Reason: where a recorder has lost sound, or a stream was interrupted, the file states a gap in the times. Laid end to end, everything behind it would be too early. The sound behind a pause begins at the time that the file states for it, even if the frames in front of it have moved away from their times. A smaller difference is not a pause: a recorder with a clock of its own states times that drift away from the sample rate, by some seconds per day, and others state when a frame arrived. Such differences are not corrected, but reported (`drift`, below). The 128 frames on both sides, almost three seconds, keep frames that arrive late and then in a burst from being taken for a pause
- **End of the sound (L).** With d as the stated duration of the last frame n, L = s(n) + round(d × sample_rate / mdhd_timescale) if d > 0 and (d + 1) × sample_rate ≤ 1024 × mdhd_timescale, that is, if it is short by at least one unit of the media timescale. In every other case L = s(n) + 1024: a full frame, a duration of 0, and one longer than a frame. What is stated beyond the last sample is not a pause, because no sound follows. If `iTunSMPB` applies (movie-model-spec.md §4.1-6), L is the end of the recording that it states, if that is earlier

**From times to samples.** A time u of the media belongs to the last frame k that begins at or before u, or to the first one of several that begin exactly at u. It lies at the sample s(k) + round((u − t(k)) × sample_rate / mdhd_timescale), but at s(k+1) at the latest (for the last frame, at s(n) + 1024). A part begins with the sample at which its start lies, and it ends in front of the sample at which its end lies. A part that is too short for a sample is left out.

- A part whose end lies less than one unit of the movie timescale in front of the end of the media, or behind it, runs to L. In both cases it ends where the part that follows it in the list begins, if that is earlier. The end of the media is t(n) + d, or the time of L if that is earlier
- Reason: the length of an edit counts units of the movie timescale, often 1/1000 second, and states the end no more precisely than that, while `stts` states it in units of the media timescale. For example, 54,444 samples at 44.1 kHz are written as a segment_duration of 1234. Taken alone, that is 54,419 samples, and the last 25 samples of the audio would be lost

**The output** is these parts one after the other, in the order of the list.

- **Pauses between parts.** The movie plays nothing between two parts because of an empty edit, or of an edit that reaches beyond the media. The output has silence there, so that the second part begins at its time: round((start of the part − start of the first part) × sample_rate) − the number of samples in front of it, but not less than 0. Parts that follow each other directly have no silence between them, however far the frames have drifted
- **What lies in front of the first part** is not written. The time at which the movie plays the first sample of the output is reported in decode.start_time. A user who combines the output with the video again places it there
- **decode.drift** is the largest distance between the time at which the movie plays a sound and the time at which the output has it, in seconds. It is taken at the start of each part and at every frame that begins within one. It is 0 if all these times are whole numbers of samples and follow from the length of the frames
- **decode.priming_samples** is the number of samples of the media in front of the first part, **decode.trailing_samples** the number behind the last part, up to s(n) + 1024. **decode.silence_samples** is the number of samples of silence in the output that stand for pauses. With one part, samples_per_channel + priming_samples + trailing_samples = 1024 × number of frames + the pauses inside the media
- **Limit.** If the output would have more samples than 1024 × number of frames + 24 hours, the result is unsupported_format / unsupported_edit_list. A single damaged time could otherwise fill the storage medium with silence
- Basis: the QuickTime File Format specification, on which ISO/IEC 14496-12 is based (read on 2026-12-23; the text of ISO/IEC 14496-12 itself was not at hand). "The edit list must not extend into the encoder delay or into any remainder samples of the encoded sound track" and "If the media timescale and movie timescale differ, the track duration may not be sample accurate" ([Using track structures to represent encoder delay explicitly](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly)); "the sum of all deltas gives the length of the media in the track" ([Time-to-sample atom](https://developer.apple.com/documentation/quicktime-file-format/time-to-sample_atom)). None of them says how a decoder is to treat a gap between the times of two frames. The rules on pauses are therefore a decision of this specification: the output **must** have the sound at the time at which the file plays it
- **decode.trim_source** names what states the samples in front and behind: `itunsmpb`; `edit_list` for an edit list with at least one entry; `none` if the file states nothing, so that everything is output. A user who gets `none` for AAC has to expect samples of the encoder at the start and at the end
- **Nothing is assumed that the file does not state.** Without an edit list the output starts at the first decoded sample, and priming_samples is 0. This also holds for encoders whose delay is known: FAAC writes its name into the bitstream, and ffmpeg 9.1 removes 1,024 samples from such a track (measured with FAAC 1.30)

## 6. MP3 Decoding (Decoding of the MP3 Path)

### 6.1 Finding the Frames

The tags, the frames and what lies between them are those of the probe specification §6. decode therefore counts the same frames as probe. A tag frame (§6.4 there) is not decoded, and `--track` can only be 1 (invalid_argument / track_out_of_range otherwise).

A file can hold bytes that belong to no frame and no tag. In front of the first frame and behind the last one they do no harm. They are accepted, and the report states their number (input.unrecognized_bytes). In the following cases, however, sound is missing or in doubt, and the file is refused. `details` states the position in the file, the number of the next frame and its time. If several cases apply, the one that comes first in the file is returned.

- **The last frame is cut off**: a frame of the stream follows directly on a frame or tag, and the audio data ends inside it. Result: corrupt_file / truncated
- **Bytes between two frames of the stream** that belong to nothing. A download or an editor has damaged the file there. This includes bytes that are 0, which the probe specification §6.6 does not count as unrecognized. Result: corrupt_file / invalid_bitstream
- **Frames of another stream**, with another sample rate, number of channels, version or layer. Result: unsupported_format / unsupported_format. Until 0.3 this was corrupt_file, but such a file is not damaged: it holds two recordings that do not fit into one WAV file

Not refused, but reported, is a file that ends with a complete frame, but has fewer frames than its tag frame states (input.missing_frames). Tools that cut MP3 files leave such a number behind.

Tags between two frames are skipped. The reservoir (§6.3) goes on behind them. The segments of a stream (HTTP Live Streaming) each start with a tag, and the frames refer to data in front of it.

### 6.2 Frame Header and Scope of Support

The frame header is that of the probe specification §6.2. On that basis, the scope of support for decode is as follows.

- **Layer III.** §6.5 is about the others
- **Version and sample rate**: MPEG-1 is {44100, 48000, 32000}, MPEG-2 is {22050, 24000, 16000}, and MPEG-2.5 is {11025, 12000, 8000} (in Hz). The number of samples per frame is 1152 for MPEG-1 and 576 otherwise. The number of granules is 2 for MPEG-1 and 1 otherwise
- **Bitrate**: it can change from frame to frame (VBR). Bitrate index 0 (free format) is not supported
- **Channels**: When the channel mode is 3 (single channel), it is 1; otherwise it is 2. MS / intensity processing for joint stereo (mode 1) is supported
- **CRC**: For frames in which protection_bit is 0, the 2 bytes behind the header are the CRC, and the side information follows them. It is not verified. The tag of a tag frame does not move by these 2 bytes (probe specification §6.4). Until 0.3 it was looked up 2 bytes later in such files, so the priming stayed in the output, and the file was refused because its length did not fit

### 6.3 Main Data

Decoding follows ISO/IEC 11172-3 and 13818-3. The text of both was not at hand. This section states what decoders do not do alike, or what 0.3 did otherwise. The basis is the comparison of independent decoders in §12.

- **Reservoir.** The main data of a frame can begin in the frames in front of it, by up to 511 bytes (main_data_begin). They are taken from what these frames have left unused behind their own main data. What a frame has used is not available to the next one
- **Silent frames.** If main_data_begin reaches further back than that, the beginning of the main data is not in the file. This is the case for the first frames of a file that was cut out of a longer one without re-encoding, and where such files were joined. The frame **must** then be decoded as if all its frequency lines were 0, which gives silence of the same length. The number of these frames is reported (decode.silent_frames). Other bytes **must not** be used in place of the missing ones. What the file has behind the main data of this frame **must** stay available to the next ones, so that the sound begins with the first frame whose data is complete
- **Quadruples.** The values above the big values (count1) are read in groups of four until part2_3_length is reached. If the last group runs beyond it, its values are discarded, and they are 0. The encoder Shine leaves such groups behind. Read as sound, they are wrong by up to 77 steps of 16 bits
- **Regions with window switching.** The first of the two regions has the lines of the first three short bands if the block type is 2, whether the block is mixed or not (36 lines, 72 at 8000 Hz), and otherwise those of the first eight long bands (36 lines with MPEG-1, 54 with MPEG-2, 108 at 8000 Hz)
- **Mixed blocks** (mixed_block_flag with block type 2). The two lowest subbands have a long block with the window of block type 0, and long scale factor bands: 8 of them with MPEG-1, 6 with MPEG-2. The short bands begin with number 3 above them. Aliasing is reduced between these two subbands only. Below 16000 Hz (MPEG-2.5), decoders do not agree on what belongs to the long part, and no standard decides it. The result is unsupported_format / unsupported_format there. With the other block types the flag gives the two lowest subbands the window of block type 0
- **Intensity stereo** applies to the bands above the last one that has a value other than 0 in the right channel. With short blocks this holds for each of the three windows on its own. The highest band, which has no scale factor, takes the position of the band below it. A band whose position says "none" stays M/S or L/R as the header states: 7 with MPEG-1, and with MPEG-2 the largest value that the size of the scale factor can state. A size of 0 bits means the position 0
- **What cannot be right** ends as corrupt_file / invalid_bitstream, with the number of the frame, its time and its position in `details`: big_values above 288; window switching with block type 0; a region with values that uses the tables 4 or 14, which do not exist; scale factors or big values beyond part2_3_length; a granule that needs more main data than reservoir and frame have; joint stereo with two different types of blocks in the two channels; a second granule that takes over scale factors (scfsi) of a first one with short blocks. Until 0.3, missing bits were read as 0 and the rest was decoded without a message

### 6.4 Gapless (Xing / Info / LAME)

- The tag frame and what it states are read as in the probe specification §6.4
- If it states a delay and a padding, the output begins delay + 529 samples behind the start of the first frame that is not a tag frame. It ends padding − 529 samples (0 if negative) in front of the end of the last frame that the tag counts, but not behind the end of the last frame that is there. 529 samples is how far the output of a decoder lags behind
- If the file has more frames than the tag counts, another file was appended. All samples of these further frames follow in the output. The padding thus lies between the two files, where it is removed, and nothing is removed from the end of the second one. A tag frame at the start of the second file is a frame like any other here: it is decoded, and gives 1,152 (or 576) samples of silence, as in other decoders
- The number of samples of the output is therefore `samples` of the probe specification §6.5
- Without them, the output is everything that the frames contain
- If no sample remains, the result is unsupported_format / no_samples. Until 0.3, nothing was removed in this case
- decode.priming_samples is the number of samples in front of the output, decode.trailing_samples the number behind it. A padding between two files counts for neither. The samples of the tag frame no longer count for priming_samples and decode.frames, because it is not decoded
- decode.trim_source is `info_tag` if the tag frame states a delay and a padding, otherwise `none`
- **iTunSMPB in an ID3 tag is not read** (§14-3). For MP4 files, §5.3 applies

### 6.5 Layers I and II

Decoding follows ISO/IEC 11172-3 and 13818-3, as far as Layer III does (§6.3). §6.1 applies, and so does §6.2, with these differences:

- A frame has 384 samples in Layer I, and 1152 in Layer II, whatever the version. It contains all of its data, so there are no silent frames (§6.3)
- There is no tag that states a delay. The output is everything that the frames contain, and trim_source is `none`. In a movie the edit list counts as always
- A frame sounds into the 480 samples behind it. Two frames in front of the first one that is wanted are therefore decoded too
- Refused are the sample rates below 16000 Hz (unsupported_format / unsupported_profile), which the standards do not have for these layers, free format, and frames that ask for de-emphasis (unsupported_format / unsupported_format)
- The values are calculated with 64 bits, and become 16 bits by §7.2. In the tests the result is at most two steps away from that of ffmpeg's decoder for real numbers (`mp2float`), which multiplies by 32768 instead of 32767. ffmpeg's usual decoder, `mp2`, calculates with integers and deviates from both

## 7. Output

### 7.1 Format

- The output is a WAV file with 16-bit signed little-endian samples (pcm_s16le), with all channels interleaved per frame. The header is followed by the samples and nothing else. For FLAC, §7.4 applies. An output path that ends with `.flac` gives the file of §7.5 instead
- **Up to 4 GiB**, the header has 44 bytes: `RIFF` size = 36 + data length; the `fmt ` chunk is 16 bytes with audio_format = 1 (PCM), channels, sample_rate, byte_rate = sample_rate × channels × 2, block_align = channels × 2, bits_per_sample = 16; then the `data` chunk with its length
- **Above that**, that is, if 36 + data length does not lie below 0xFFFFFFFF, the file is an RF64 file, and the header has 80 bytes: `RF64` with the size 0xFFFFFFFF, `WAVE`, a `ds64` chunk of 28 bytes (the size of the file − 8, the data length and the number of samples per channel, as u64 each, and a table length of 0 as u32), the same `fmt ` chunk, and `data` with the length 0xFFFFFFFF. At 48 kHz stereo this is the case from 6 hours and 12 minutes on. The probe specification §7 reads such files, and so does ffmpeg 9.1

### 7.2 Quantization

The internal PCM is an f32 sequence per channel. Conversion to output **must** be performed according to the following rules for each sample x.

1. Clamp x to the range [-1.0, 1.0]
2. Let s = round(x × 32767.0). round means "round half away from zero" (the semantics of the reference implementation's Rust f32::round)
3. Write out s as an i16

Therefore the range of output values is -32767 to 32767, and **-32768 does not appear**. The report's decode.peak_abs / decode.rms (§9) are computed from the f32 values before quantization.

### 7.3 Writing the File

- The length of the output is known before the first sample is written (§5.3, §6.4). The header is written once, at the start
- The output is written to a new file in the folder of the output path, verified (§8), and only then given its name, by the rules of the movie model specification §5.6. An existing file is never deleted or written to for this, and an existing output is replaced by the renaming itself. If anything fails before that, the new file is deleted, and an existing output stays as it was, also with `--overwrite`
- Failures in writing, reading back or renaming the file result in io_error / write_failed

### 7.4 Sound That Lost Nothing

FLAC gives back the samples that were coded. They are written with their bits, and §7.2 does not apply.

- A sample takes 8, 16, 24 or 32 bits, the smallest of these numbers that suffices (pcm_u8, pcm_s16le, pcm_s24le, pcm_s32le). If it has fewer bits, they are the upper ones, and the rest is 0. Samples of 8 bits are stored without a sign, as always in WAV files
- The plain `fmt ` chunk of §7.1 is used for one or two channels with exactly 8 or 16 bits and no stated loudspeakers. In all other cases it is WAVE_FORMAT_EXTENSIBLE: 40 bytes with the tag 0xFFFE, the number of bits that count, the channel mask, and the subformat PCM. The header then has 68 bytes, or 104 as RF64
- The mask is the one that the source states (flac-spec.md §3-3), otherwise the usual one of RFC 9639 §9.1.3: 0x4, 0x3, 0x7, 0x33, 0x37, 0x3F, 0x70F, 0x63F for 1 to 8 channels
- If the samples have an odd number of bytes, a byte 0 follows, which the size of the chunk does not count

### 7.5 FLAC as the Output

If the output path ends with `.flac`, the same samples are written as a FLAC file (RFC 9639): those of §7.4 with their bits, and all others with the 16 bits of §7.2.

- The file has the STREAMINFO with the number of samples and the MD5 of the sound, a comment block, and frames of 4,096 samples. The same input gives the same bytes, whatever the number of threads
- FLAC has fixed loudspeakers for each number of channels (RFC 9639 §9.1.3). If the source states others, they are in the comment `WAVEFORMATEXTENSIBLE_CHANNEL_MASK`, which other programs write too, and which decode reads. In the mask of a WAV file the bits above the first 18 are reserved, and of more bits than channels the highest ones don't count ([WAVEFORMATEXTENSIBLE](https://learn.microsoft.com/windows-hardware/drivers/ddi/ksmedia/ns-ksmedia-waveformatextensible), remarks)
- Sound that is stored in real numbers would lose something. It is unsupported_format / unsupported_output. 1 to 8 channels, 4 to 32 bits and up to 1,048,575 Hz are possible, anything else is unsupported_format / unsupported_format
- WAV files are accepted as the input. Until 0.9 all input had to be compressed

## 8. Verification (Entry Probe → Execution → Exit Probe)

Following the flow common to all components (Overall Design §4), decode measures the input before and the output after its work, and compares both. It uses the code of probe for this, within its own process.

### 8.1 Entry

The input is read as probe reads it. The result is the source of the input section of the report (§9). If probe refuses the file, decode fails with the same error (§3).

### 8.2 Exit Checks

The samples are written in blocks. Each block is read back from the file and compared with the decoded PCM, which is still in memory, and a digest is formed over the bytes that were read. When everything is written, the file is opened anew, its header is read by the rules of the probe specification §7, and the digest is formed again over the samples that the header states. The checks appear in the report in this order. They are the same for all codecs, except that the last one is only for FLAC.

A FLAC file is not read back while it is written. Once it is finished, it is opened anew and decoded as a whole by the decoder of this component. There is no check `mismatched_samples` then: `data_digest` compares the MD5 of the samples that were handed to the encoder with that of the samples that were decoded from the file.

| name | expected | actual | Condition for ok |
|---|---|---|---|
| stream_count | 1 | Number of streams in the output | Exact match |
| stream0.codec_type | `audio` | codec_type of output streams[0] | Exact match |
| stream0.codec_name | `pcm_s16le`; for FLAC by §7.4; `flac` by §7.5 | codec_name of output streams[0] | Exact match |
| stream0.sample_rate | sample_rate of the selected input stream | sample_rate of output streams[0] | Exact match |
| stream0.channels | channels of the selected input stream | channels of output streams[0] | Exact match |
| stream0.duration | How long the input plays the sound | duration of output streams[0] | Difference at most T |
| format.duration | How long the input plays the sound | duration of output format | Difference at most T |
| drift | `<= ` and T | decode.drift | At most T |
| frames_decoded | Number of frames that the parts need | Number of decoded frames | Exact match |
| pcm_samples | Number of samples that §5.3 / §6.4 state for the input | Number of samples per channel that the header of the output states | Exact match |
| output_size | Length of the header and the samples | Byte size of the file | Exact match |
| mismatched_samples | `0` | Number of samples that do not correspond between the file and the decoded PCM | Exactly 0 |
| data_digest | The digest of the bytes that were compared | The digest of the samples in the finished file | Exact match |
| bits_per_sample | The bits of the samples | Those that the output states | Exact match. Only if the output is FLAC |
| channel_mask | The loudspeakers, or `usual` | Those that the output states | Exact match. Only if the output is FLAC |
| source_md5 | The MD5 that the source states | The MD5 of the decoded samples | Exact match. Only if the source states one and all of its samples are output. A difference is not reported as a failed check, but as corrupt_file / invalid_bitstream, because the source is damaged |

- **How long the input plays the sound** is, for MP4, the time from the start of the first part to the end of the last one, with the pauses between them, as the movie states it. With one part this is the duration that probe reports, except that a last frame counts as 1,024 samples at most. For MP3 it is the duration that probe reports
- **T**, for MP4: the length of one frame, plus the *unevenness* of the times, plus one unit of the media timescale and one of the movie timescale, plus 0.2 % of the duration. Recorders whose clock differs from that of the sound, and a change of speed by 1000/1001, stay below 0.2 %. A sample rate that contradicts the stated times does not. For MP3 it is 0.000001 seconds, the precision of the numbers in the report
- **The unevenness** is the greatest number of samples by which a frame is later than others both in front of it and behind it: the maximum over all k of late(k) − max(min(late(k−128), …, late(k)), min(late(k), …, late(k+128))), with late as in §5.3. It is 0 for a clock that is only faster or slower. Some recorders of screens and network streams state when a frame arrived, so that their times go back and forth by more than a frame. Their sound is output, and the distance is reported. The times of a file with a wrong sample rate go ever further in one direction, and do not count here
- **mismatched_samples**: A stored sample s corresponds to the PCM sample x if x is a finite number and |s − 32767 × clamp(x, −1.0, 1.0)| ≤ 0.501. Half a step is what rounding to the nearest integer can leave, so the check does not repeat the rounding rule of §7.2. The remaining 0.001 covers the product x × 32767.0 formed in single precision, whose error is at most 2⁻¹⁰. For FLAC, s must be exactly x. A sample that exists only in the file or only in the PCM does not correspond
- The code that reads the file **must not** share code with the code that wrote it

The checks above mismatched_samples compare the header and the counts. The last two make swapped channels, a shift by one sample, a wrong scale, a changed sample, a PCM value that is not a finite number, and a block that was written to the wrong place or changed later end as a failure instead of as a file that looks right. They do not see an error in the decoding itself, because both sides come from the same decoded PCM (§12-3, §12-4 and §12-15 cover that), nor which of the two neighbors was taken where the value lies halfway between them.

### 8.3 Verification Failures

- If even one check is not ok, this results in verification_failed / mismatch, and the names of the failed checks are enumerated in the message. `details` holds these checks with their expected and actual values. The output file is not created (§7.3)
- If the finished file cannot be read as WAV, this results in verification_failed / mismatch as well, with the reason in the message
- Success occurs only if all checks are ok, and the report's verified is always `true` on success (since failures are returned as errors rather than in the report, a report with `verified: false` does not exist)

## 9. Report

### 9.1 Overall Structure and Field Definitions

The report consists of six parts: `input` / `output` / `decode` / `streams` / `verified` / `checks`. The output order of fields is fixed in the order shown in the table below. Fields whose values cannot be obtained **are omitted** (null is not returned; in CSV, the field becomes blank).

| Field | Type | Unit | Appearance Condition | How the Value Is Determined |
|---|---|---|---|---|
| input.path | String | - | Always | The input path passed as an argument, as-is |
| input.format_name | String | - | Always | format.format_name of probe |
| input.duration | Number | seconds | When probe states format.duration | Value of probe. Notation per §9.3 |
| input.size | Integer | bytes | Always | Number of bytes in the input file |
| input.streams | Integer | - | Always | Total number of streams of probe |
| input.unrecognized_bytes | Integer | bytes | Always | format.unrecognized_bytes of probe: bytes at places where the format has no use for any |
| input.missing_frames | Integer | - | MP3, and if the file states a number of frames | format.missing_frames of probe: how many of the stated frames the file does not have |
| input.left_out | Array of strings | - | When probe states it | format.left_out of probe: what of the file is not in the result |
| output.path | String | - | Always | The output path passed as an argument, as-is |
| output.size | Integer | bytes | Always | Number of bytes in the output file |
| decode.audio_tracks | Integer | - | Always | MP4 path: total number of audio tracks. MP3 path: always 1 |
| decode.selected_audio_track | Integer (1 or greater) | - | Always | Order of the selected audio track (1-based) |
| decode.selected_stream_index | Integer (0 or greater) | - | Always | MP4 path: index among all traks (0-based; non-audio tracks are also counted). MP3 path: always 0 |
| decode.codec_name | String | - | Always | MP4 path: codec name of the selected track (`aac`, `flac`, `ac3`, `eac3`, `mp1`, `mp2`, `mp3`, `pcm_…`, `mulaw` or `alaw` on success). MP3 path: `mp1`, `mp2` or `mp3` |
| decode.profile | String | - | Always | AAC path: `LC`. FLAC: `lossless`. AC-3: `AC-3` or `E-AC-3`. Sound that is not compressed: `uncompressed`. MP3: one of `MPEG-1 Layer III` / `MPEG-2 Layer III` / `MPEG-2.5 Layer III`, and with `Layer I` or `Layer II` accordingly |
| decode.frames | Integer | - | Always | Number of frames of the selected track. A tag frame of MP3 is not counted |
| decode.samples_per_channel | Integer | samples | Always | Number of samples per channel in the output (§5.3 / §6.4) |
| decode.priming_samples | Integer | samples | Always | Number of samples in front of the output (§5.3 / §6.4) |
| decode.trailing_samples | Integer | samples | Always | Number of samples behind the output (§5.3 / §6.4) |
| decode.sample_rate | Integer | Hz | Always | Sample rate of the decoded result (derived from the ASC in the AAC path) |
| decode.channels | Integer | ch | Always | Number of channels in the decoded result |
| decode.peak_abs | Number | - | Always | Maximum value of \|x\| across all channels and all samples of the PCM **before quantization**. Notation per §9.3 |
| decode.rms | Number | - | Always | Root mean square across all channels and all samples of the PCM **before quantization**. Notation per §9.3 |
| decode.start_time | Number | seconds | Always | When the movie plays the first sample of the output (§5.3). MP3 path: 0. Notation per §9.3 |
| decode.silence_samples | Integer | samples | Always | Number of samples of silence that were inserted for pauses (§5.3). MP3 path: 0 |
| decode.drift | Number | seconds | Always | The largest distance between the time at which the movie plays a frame and its time in the output (§5.3). MP3 path: 0. Notation per §9.3 |
| decode.silent_frames | Integer | - | Always | Number of frames that were decoded as silence because the file does not have the beginning of their data (§6.3). AAC path: 0 |
| decode.trim_source | String | - | Always | What states decode.priming_samples and decode.trailing_samples: `edit_list` / `itunsmpb` (§5.3), `info_tag` (MP3, §6.4) or `none` |
| streams[].index | Integer | - | Always | Always 0 (streams has only one element) |
| streams[].codec_name | String | - | Always | `pcm_s16le` (describes the output). For FLAC by §7.4. `flac` by §7.5 |
| streams[].codec_type | String | - | Always | Always `audio` |
| streams[].samples | Integer | samples | Always | Same value as decode.samples_per_channel |
| streams[].duration | Number | seconds | Always | samples_per_channel / sample_rate. Notation per §9.3 |
| streams[].bits_per_sample | Integer | bits | Always | How many bits of a sample count: 16, and for FLAC those of the source |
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
  - `input, path, format_name, duration, size, streams, unrecognized_bytes, missing_frames, left_out` (9 columns)
  - `output, path, size` (3 columns)
  - `decode, audio_tracks, selected_audio_track, selected_stream_index, codec_name, profile, frames, samples_per_channel, priming_samples, trailing_samples, sample_rate, channels, peak_abs, rms, start_time, silence_samples, drift, silent_frames, trim_source` (19 columns)
  - `stream, index, codec_name, codec_type, samples, duration, bits_per_sample` (7 columns. One row per element of streams, but the element is always exactly one)
  - `check, name, expected, actual, ok` (5 columns. One row per element of checks)
  - `verified, true` (2 columns)
- A field that is omitted becomes a column with an empty string. The value quoting rules are the same as CSV in the probe specification §8.3
- New fields are added behind the existing ones, so a column keeps its number

### 9.3 Numeric Notation

- The values in seconds are always output fixed to 6 decimal places (e.g., `10.000000`, `10.007800`)
- decode.peak_abs / decode.rms are always output fixed to 6 decimal places (e.g., `0.189332`)
- All other numeric fields are output as integers
- The above notation is identical across JSON, XML, and CSV
- The report ends with one newline

## 10. Error Taxonomy

On failure, a single line of JSON (terminated by a trailing newline) of the following form is returned to standard error (always JSON, regardless of the value of --format). `details` is omitted if there is nothing to add:

```
{"error":{"code":"<code>","category":"<category>","message":"<human-oriented description>","details":<JSON value>}}
```

- What is included in the contract is the **category, code, and exit code**. The message is a human-oriented description, and its wording is not part of the contract (implementations may change it)
- An error in a frame, or in what lies in its place, has `details` with these fields: `frame`, the number of the frame within its track, from 0; `time`, when the file plays it, in seconds (§5.3, §6.4; 0 if it lies in front of what is played); and `position`, where it begins in the file, in bytes. With mismatch, `details` holds the checks that failed (§8.3)
- The categories and codes returned by decode are limited to the following. All of them are defined in the OMVA Error Taxonomy Registry 0.7. The occurrence condition for each code is defined in terms of the input and arguments

| category | code | Occurrence condition |
|---|---|---|
| io_error | output_is_input | Check 1 of §2.4 (the output path names the input file) |
| io_error | output_exists | Check 2 of §2.4 (the output exists and --overwrite is not given) |
| io_error | file_not_found | The input does not exist (§2.4) |
| io_error | io_error | The input is not a regular file, or reading it failed (§2.4) |
| io_error | write_failed | Writing the new file, reading it back or renaming it failed (§7.3) |
| unsupported_format | unsupported_format | The format is none that decode reads, or it is WAV and the output is not FLAC (§3). Layer I or II in free format or with de-emphasis (§6.5), or more than FLAC can hold (§7.5). The sample entries of the track state different sample rates or channels, or its composition offsets differ (§4.2). An MP3 file holds frames of another stream (§6.1), or mixed blocks below 16000 Hz (§6.3). What the movie model refuses with this code |
| unsupported_format | external_media_data | The samples of a track lie in another file (movie model §3.2) |
| unsupported_format | unsupported_output | Check 3 of §2.4 (the output path ends neither in .wav nor in .flac), or real numbers for a FLAC file (§7.5) |
| unsupported_format | no_audio_track | On the MP4 path, there is not even one audio track (§4.2-1) |
| unsupported_format | no_samples | The track has no samples, or the movie plays none of them (§4.2-8). The tag of an MP3 file leaves none (§6.4) |
| unsupported_format | unsupported_codec | The codec of the selected track is none of AAC, FLAC, AC-3, E-AC-3, MP1, MP2, MP3 and the uncompressed ones (§4.2-3) |
| unsupported_format | unsupported_profile | The ASC's audioObjectType is not 2 (§5.1). Layer I or II below 16000 Hz (§6.5) |
| unsupported_format | unsupported_sample_rate | The ASC's sample rate index is 12–14, or the explicit rate is not in the standard table (§5.1) |
| unsupported_format | unsupported_channel_config | The ASC's channelConfiguration is not 1 or 2 (§5.1) |
| unsupported_format | unsupported_frame_length | The ASC's frameLengthFlag is 1 (§5.1) |
| unsupported_format | unsupported_element | A CCE / LFE / PCE element appeared in the bitstream (§5.2) |
| unsupported_format | unsupported_prediction | predictor_present is set in the ICS (§5.2) |
| unsupported_format | unsupported_gain_control | gain_control_present is set in the ICS (§5.2) |
| unsupported_format | unsupported_extension | An SBR extension (type 13 / 14) appeared in a fill element (§5.2) |
| unsupported_format | unsupported_edit_list | The edit list of the selected track plays a part at a rate other than 1.0, or pauses and repeated parts add more than 24 hours (§5.3) |
| corrupt_file | truncated | What the movie model refuses with this code, such as a box or a sample that ends behind the end of the file. An overrun while reading the ASC or an access unit of AAC. An MP3 file that ends inside its last frame (§6.1) |
| corrupt_file | invalid_header | What the movie model refuses with this code |
| corrupt_file | missing_required_box | What the movie model refuses with this code. The selected track has no `esds` or no ASC in it (§4.2-4) |
| corrupt_file | invalid_bitstream | FLAC: the cases of flac-spec.md §3, §4 and §6-2. AAC: the cases of §5.2. MP3: bytes between two frames that belong to nothing (§6.1), or main data that cannot be right (§6.3) |
| corrupt_file | no_audio_frames | An ID3 tag is followed by no MPEG audio, or a tag frame by no other frame (probe specification §9) |
| invalid_argument | track_out_of_range | --track is outside the valid range (MP4 path: 1 through the number of audio tracks. MP3 path: 1 only) |
| verification_failed | mismatch | A check of §8.2 is not ok, or the finished file cannot be read (§8.3) |

- Note (normative): **decode itself does not return decode_required**. decode_required is a code returned by loudness / silence / extract to indicate "run decode first"; for input that decode does not support, what decode returns is unsupported_format (§13-1)
- The codes read_failed, invalid_data, missing_decoder_config, selected_audio_stream_missing and probe_unavailable, which decode returned up to 0.3, are no longer used. The registry names the codes that replace them

## 11. Comparison with ffmpeg (Declaration of Design §2.1 Principle 6)

decode is compared with the equivalent operation of ffmpeg 9.1 (`ffmpeg -i input -map 0:a:N out.wav`), measured on 2026-12-23. It is ahead in the following points:

- **Always Reporting Signal Information**: The peak (decode.peak_abs) and RMS (decode.rms) of the decoded result are included in the report every time. This is not obtained from ordinary ffmpeg decoding and requires an additional pass such as the astats filter
- **Deterministic Failure**: Failures are returned as structured errors (category / code / exit code) that name the frame, its time and its position, and no output file remains (§7.3). ffmpeg may return incomplete output while issuing warnings
- **Built-In Exit Verification**: The output is measured again, and every sample in it is compared with the decoded PCM (§8). ffmpeg has no equivalent self-verification
- **Reporting of Gapless Information**: The numbers of samples removed at the beginning and at the end are explicitly stated in the report (decode.priming_samples, decode.trailing_samples), together with what states them (decode.trim_source)
- **Exactness of the Presented Part (Measured)**: The output consists of exactly the samples that the edit list names (§5.3), and a list that cannot be applied is refused. ffmpeg departs from the list without a message. For parts of 10,000 and 5,000 samples it outputs 15,360 samples, because the first part runs on to the end of a frame, and the second part starts 720 samples late. For a media timescale of 90,000 at a sample rate of 44,100 Hz it starts 1,066 samples (24 ms) late. Of 54,444 samples in a file with a movie timescale of 1,000 it drops the last 25. A media_rate of 2.0 is ignored. decode outputs 15,000, 44,100 and 54,444 samples from the stated positions and refuses the rate
- **iTunSMPB (Measured)**: ffmpeg does not compare the numbers with the sound, and loses parts of the recording without a message if they do not fit (movie model specification §9). decode uses them only if they fit
- **Sound at Its Time (Measured)**: Where the file states a pause, the output has silence of the same length, and the delay in front of the sound is reported (§5.3). ffmpeg drops all of this without a message, so everything behind a pause comes too early. For two parts with a pause of one second between them it outputs 100,176 samples instead of 144,100, for a gap of one second between two frames 204,800 instead of 248,900. A constant drift of the times is output as it is by both, but only decode reports it
- **MP3 Files That Are Not One Plain Stream (Measured)**: ffmpeg returns the following with exit code 0. When frames change between stereo and joint stereo, which the standard allows, it loses up to a third of the samples (in 12 of 18 synthetic streams). In a file without its first frames, it plays the frame whose data is missing with wrong content; decode outputs silence for it and counts it. Behind an APE tag or bytes that are 0 it does not find the tag frame, so that priming and padding stay in the output (2,520 samples more). Of two files with ID3 tags, one behind the other, it loses 1,152 samples in the middle
- **Files Above 4 GiB (Measured)**: decode writes RF64 (§7.1). In its default setting, ffmpeg writes a RIFF header whose sizes are 0xFFFFFFFF, without a message. Its option `-rf64 auto` avoids this
- **Speed (Measured)**: decode is 1.8 to 2.6 times as fast as ffmpeg, whatever the length, although it reads its output back and compares it. It decodes on all processor cores at the same time (§2.5). It also needs less processor time in all:

| Stereo, 44.1 kHz | decode: elapsed / processor time | ffmpeg 9.1: elapsed / processor time |
|---|---|---|
| AAC, 5 s | 0.014 s / 0.024 s | 0.037 s / 0.049 s |
| AAC, 10 s | 0.019 s / 0.043 s | 0.047 s / 0.075 s |
| AAC, 10 min | 0.64 s / 2.15 s | 1.40 s / 3.04 s |
| AAC, 1 h | 3.93 s / 12.55 s | 8.78 s / 18.69 s |
| MP3, 5 s | 0.017 s / 0.036 s | 0.036 s / 0.051 s |
| MP3, 10 s | 0.027 s / 0.067 s | 0.056 s / 0.083 s |
| MP3, 10 min | 1.04 s / 3.50 s | 1.92 s / 3.71 s |
| MP3, 1 h | 6.07 s / 20.38 s | 11.33 s / 21.70 s |

  Measured on 2026-12-25 on a virtual machine with 4 cores, with the files in memory, the median of 3 runs (of 5 for ten minutes, of 31 for the short files). The bit rates were 128 kbit/s for AAC and 192 kbit/s for MP3.
- **Memory (Measured)**: 13 MB, whatever the length. ffmpeg needed 34 to 41 MB for the files in the table above

The axes in which decode is inferior are as follows, and are declared without concealment.

- **Scope of Support**: Only AAC-LC, MPEG audio, FLAC, AC-3, E-AC-3 and sound that is not compressed are supported. AAC and MPEG audio may have 1–2 channels and the sample rates of the standard table. ffmpeg supports virtually any codec or format
- **Speed on One Core (Measured)**: If both may use only one processor core, decode takes 1.4 times as long as ffmpeg for ten minutes of AAC (1.45 and 1.05 s), and 1.6 times as long for MP3 (2.36 and 1.45 s). It reads its output back and compares it, and its decoders have few vector instructions
- **Damaged Files**: One damaged frame, or a last frame that is cut off, makes decode refuse the whole file. ffmpeg outputs the rest, with a message (§14-6)
- **Samples of the Encoder That No File States (Measured)**: They stay in the output (§5.3). For the encoder FAAC, ffmpeg removes 1,024 samples. For others it does the same as decode, but does not say so
- **Waveform Agreement for PNS**: PNS is deterministic but does not match other decoders at the sample level (it matches only in energy; §12)
- **Input Containers**: AAC in LATM and the like are not supported. WAV files are refused unless the output is FLAC, because there is nothing to decode in them

## 12. Conformance Testing

Conformance is judged from the following perspectives. The test suite is tests/decode/run_tests.py. Expected values come from the standards, from signals that are known beforehand, or from two decoders that do not derive from each other. Agreement with ffmpeg alone is no evidence: where a limit below refers to "the reference decoder", the values of the suite come from ffmpeg 9.1, and FAAD2 2.11.1 (AAC) and mpg123 1.32.5 (MP3) **must** confirm them within the same limits. Where the reference decoders disagree, the standard decides.

1. **Structural Correctness**: The input determination, track selection, and output WAV format in §4–§7 **must** conform to this specification
2. **Sample Count Agreement**: Compared against the reference decoder (pcm_s16le), the output's sample count, channel count, and sample rate **must match exactly** (no tolerance). This is judged on fixtures for which the rules of §5.3 / §6.4 and those of ffmpeg lead to the same part: one entry in the edit list, a media timescale equal to the sample rate, and an end that the movie timescale can state exactly
3. **Waveform Agreement (Deterministic Fixtures)**: Compared against the reference decoder, the maximum per-sample absolute error **must be 64 LSB or less**, and the RMS error of the waveform difference **must be 2 LSB or less**. For 48kHz stereo and 32kHz mono fixtures, the maximum absolute error criterion is **128 LSB or less** (the RMS error criterion is the same). The fixtures **must** include stereo files whose bands use the rules for joint stereo in §5.2: mid and side, mid alone, intensity in phase and out of phase, in long and in short windows. Shared noise is excepted, because ffmpeg 9.1 does not share it. For MP3 they **must** include files with the lower sample rates of MPEG-2 and MPEG-2.5
4. **Energy Agreement (Fixtures Containing PNS)**: Sample-level comparison is not performed. Compared against the reference decoder, the RMS of each 1024-sample frame **must** differ by 15% or less, and the mean level over the file in each of 16 equal parts of the spectrum by 0.75 dB or less. One step of the noise energy in the bitstream is 1.5 dB (19% of the amplitude), so both limits lie below the smallest error in it. They cannot be much lower: ffmpeg 9.1 and FAAD2 2.11.1, which only use different random values, differ by up to 6% in a frame. The fixtures **must** contain noise in a substantial part of the bands and no frame near silence
5. **Error Agreement**: In each of the following cases, the category / code as specified in the tables of this specification **must** be returned, and no output file **must** remain:
   - An MPEG Layer II stream with 8000 Hz → unsupported_format / unsupported_profile
   - Real numbers to FLAC → unsupported_format / unsupported_output
   - An MP3 truncated partway through → corrupt_file / truncated
   - An MP3 with foreign bytes between two frames → corrupt_file / invalid_bitstream
   - Two MP3 files with different sample rates, one behind the other → unsupported_format / unsupported_format
   - An MP3 whose side information contradicts its main data → corrupt_file / invalid_bitstream
   - `--track 2` on the MP3 path → invalid_argument / track_out_of_range
   - WAV input → unsupported_format / unsupported_format
   - An input that does not exist → io_error / file_not_found
   - A corrupted MP4 → corrupt_file / truncated
   - A video-only MP4 → unsupported_format / no_audio_track
   - An out-of-range `--track` specification → invalid_argument / track_out_of_range
   - An output path that is not .wav → unsupported_format / unsupported_output
   - An output path identical to the input path → io_error / output_is_input
   - Execution without `--overwrite` against an existing output → io_error / output_exists
6. **Self-Contained Verification**: In a successful run, all checks in §8.2 **must** be ok, and `verified` in the report **must** be true
7. **Positioning of Byte-Identity**: Exact byte-for-byte agreement of the output WAV with other implementations is not treated as a conformance condition. The complete fixing of internal computation precision and rounding is undecided (§14-1). Judgment is based on the numerical criteria in 2–4
8. **Planted Defects at the Exit**: When one of the following defects is planted in the file that §8.2 reads back, the checks **must** fail: the channels swapped, the samples shifted by one frame, one sample changed by one step, one frame missing or added, the scale 32768 instead of 32767, a PCM value that is NaN or infinite, and a sample changed after its block was compared
9. **Presented Part**: For a file whose tables are altered as follows, the output **must** consist of exactly the samples that §5.3 names, taken from the decoding result of the same frames without an edit list: an end inside a frame; a start and an end inside the media; an end less than one unit of the movie timescale before the end of the media; an end slightly beyond the media; a segment_duration of 0; a last sample shorter than a frame without an edit list; a last delta of 0 and one longer than a frame; two parts, also in reverse order, and the same part twice; an empty edit in front of the part; a version 1 list; a media timescale other than the sample rate. A media_rate other than 1.0, and pauses of more than 24 hours, **must** result in unsupported_format / unsupported_edit_list
10. **Sample Entries**: AAC in MP4, and in MOV with entries of version 1 and 2, at 48000, 88200 and 96000 Hz, **must** be decoded. The output for a MOV file **must** be bytewise the same as for the MP4 file with the same frames and the same edit list
11. **Times**: For a file whose stated times are altered as follows, every sample **must** lie at the place that §5.3 names: a pause between two parts; a gap inside the media, of one frame and longer; frames that arrive in bursts, without a pause; times that drift by 50 millionths in either direction over one hour, with and without an edit list, where no sample is lost; an overlong last delta. Deltas that are twice as long as the frames **must** result in verification_failed / mismatch
12. **Fragmented Files**: The output for a file with movie fragments **must** be bytewise the same as for the file with sample tables that holds the same frames and times
13. **Same Frames, Same Samples**: The samples of a frame **must** be the same after the file was cut, extracted or rewritten without re-encoding, also with PNS (§5.2)
14. **Special MP3 Files**: Of two files in a row, each with a tag frame, all samples **must** be in the output, without the padding between them. A file without its first frames **must** give the samples of the complete one, at the latest from 1,152 samples behind the start of the first frame whose data is in the file; overlap and filter bank reach that far. A file whose frames got checksums **must** give the same samples as without them
15. **Seldom Used Tools**: The rules of §5.2 and §6.3 **must** hold for streams that are built for each of them, bit by bit. Their output is compared with what the rule states, or with a stream that says the same in another way. For MP3, a signal that is known beforehand, brought into frames with the analysis filter bank and the MDCT of the standard, **must** come back with a signal-to-noise ratio above 60 dB, for long, short and mixed blocks. The tests are part of the library crate (src/aac.rs, src/mp3_tests.rs) and need no other program
16. **Memory**: The memory for a sound of one hour **must not** exceed that for ten minutes by more than the tables that describe the samples
17. **Samples of the Encoder**: For each case of the movie model specification §4.1-6, the output **must** have exactly the samples that are stated there, and decode.trim_source **must** name what decided. For files that Apple's `afconvert` writes, the output **must** begin and end with the recording, and no sample may be more than one step away from that of Apple's decoder (tests/apple/run_tests.py, on macOS only)
18. **Threads**: One thread and several, with pieces of different lengths, **must** give the same samples and the same error (§2.5). The files of this test have several parts, pauses, MP3 frames that lack their data, and damaged frames (src/sound_tests.rs)

**Comparison with independent decoders** (informative; measured on 2026-12-23). Real encoders use only a part of the tools. Two generators therefore wrote streams at random that use all of them: for AAC 48 streams of 12 frames for each of 17 combinations of tools, for MP3 18 streams of 12 frames for each of 32, with all sample rates of §5.1 and §6.2. They are not part of the repository. decode agrees with FAAD2 2.11.1 in all AAC streams without noise (largest difference 1e-4 at a peak of 9.1, with TNS; without TNS 2.4e-7). FDK AAC, whose output has 16 bits, agrees to within one step of it wherever the values stay within full scale. In MP3 it agrees with mpg123 1.32.5 in all streams except those named below (largest difference 5e-7). The other decoders were FDK AAC 2.0.2 and symphonia-codec-aac 0.5.5 for AAC, libmad 0.15.1, minimp3 (as its translation nanomp3-core 0.2.0) and symphonia-bundle-mp3 0.5.4 for MP3, and ffmpeg 9.1 for both. They disagree in the following points:

| Point | decode, and who agrees with it | Who departs |
|---|---|---|
| AAC: intensity with ms_mask_present 2 | The sign stays: FAAD2, FDK AAC, symphonia | ffmpeg turns it around |
| AAC: a pulse in a band without a codebook | It counts: FAAD2, FDK AAC | ffmpeg. symphonia departs with all pulses |
| MP3: groups of values with filling behind them | mpg123, libmad, ffmpeg, symphonia | minimp3 |
| MP3: stereo and joint stereo from frame to frame | mpg123, minimp3, libmad, symphonia | ffmpeg loses frames |
| MP3: mixed blocks with MPEG-1 | mpg123, minimp3, libmad, ffmpeg | symphonia |
| MP3: mixed blocks at 16 to 24 kHz | mpg123, ffmpeg | minimp3, libmad, symphonia |
| MP3: intensity in these mixed blocks | ffmpeg | mpg123, and the three above |
| MP3: mixed blocks at 8 to 12 kHz | None: decode refuses them | Three different readings |
| MP3: the flag for mixed blocks changes between neighboring granules | mpg123, libmad | minimp3, ffmpeg, symphonia |
| MP3: intensity with short blocks, where the right channel has a value in the highest band | No intensity in this window: minimp3, libmad, ffmpeg | mpg123 |
| MP3: intensity in the highest band, where the right channel has a value in the band below it | The position of the band below: mpg123, ffmpeg, symphonia | minimp3: the middle. libmad never takes over a position |
| MP3: intensity with MPEG-2, the position that means "none" | The largest value of its size: minimp3, libmad | mpg123: 7. ffmpeg: from 16 on. symphonia: 31 |
| MP3: intensity with MPEG-2, a size of 0 bits | Position 0: mpg123, minimp3, ffmpeg, symphonia | libmad |
| MP3: scale factors taken over from a granule with short blocks | None: decode refuses them | mpg123, ffmpeg and symphonia agree with each other. minimp3 and libmad depart |

Where decode follows only a part of the decoders, the text of ISO/IEC 13818-3 has to decide (§14-8). None of the files from the encoders at hand (LAME 3.100, libshine and the encoders of ffmpeg) has these features at the lower sample rates.

## 13. Departures from the Conventions of the Family

1. **decode_required is not returned**: decode returns unsupported_format for unsupported input. This also applies to WAV input, and its role differs from decode_required, which loudness / silence return for "input that requires decode" (note in §10)
2. **A non-numeric value for --track is a usage error**: `--track abc` results in a usage error with exit code 2 (§2.2). In loudness / silence, the convention is that an invalid numeric parameter is returned as invalid_argument / invalid_range, which is not aligned within the family

The other eight departures that this section listed up to 0.3 no longer exist: the code read_failed, the codes for a missing `moov`, the spaces in the error JSON, the check name `stream0_codec_type` for MP3, the blank line behind the report, the code invalid_data, the two parsers for the input, and a sample count for MP3 that was compared with itself.

## 14. Open Issues

1. **Computation Precision and Byte Identity**: If the precision of internal computation (the use of f32 / f64), the order of operations, and quantization were completely fixed, byte-identical output across implementations could be required. However, the reference implementation does not fix precision (IMDCT is partly f64, with the rest in f32; dequantization uses a tabulated powf approximation), and this specification does not make byte identity a conformance condition (§12-7). Whether byte identity will be required in a future version is undecided (noted here in response to Fable review finding #5)
2. **The text of EBU Tech 3306** was not at hand. The structure of the `ds64` chunk (§7.1) follows from three independent readers and writers of such files (probe specification §7). It is to be compared with the text
3. **iTunSMPB in MP3 files**: An ID3 tag can hold the same numbers as the item in MP4 files (§6.4). Whether to read them, and what applies if a tag frame states other ones, is undecided
4. **Expansion of Supported Scope**: Whether and when to support HE-AAC (SBR / PS), multichannel (e.g., 5.1), AAC in ADTS and MP3 in MP4 is undecided. Any of these would be defined by raising the version of this specification
5. **Specification Licensing and Governance, and the Location of the Conformance Suite**: This is an open issue shared with probe specification §13, and will be decided there
6. **Damaged files.** One damaged frame makes decode refuse the whole file. The error states where it is, but OMVA has no component yet that removes it. Rescuing such files belongs to branch 5 of stage2-spec.md §9 (repair)
7. **Drift.** The sound of a recording whose clock differs from the sample rate is output as it is, and only the distance is reported. Whether to offer an output that is stretched to the stated times is undecided
8. **The texts of ISO/IEC 14496-3, 11172-3 and 13818-3** were not at hand. §5.2 and §6.3 follow from the independent decoders of §12. Where these disagree on intensity stereo with MPEG-2, and on mixed blocks below 32000 Hz, the text has to decide

---

## Change History

| Version | Date | Content |
|---|---|---|
| 0.11-draft | 2027-01-02 | **ADPCM** of Microsoft, IMA, Yamaha and Oki in WAV, AVI, MOV, CAF and Matroska (containers-spec.md §11). Its output is that of §7.4. Until now it was refused |
| 0.10-draft | 2027-01-02 | **MPEG audio of Layers I and II (§6.5), and FLAC as the output (§7.5).** WAV is read for it. Until now all of these were refused. The WAV files for other inputs are the same as before |
| 0.9-draft | 2027-01-02 | **MP3 within movies, sound that is not compressed, and eight more containers (§3, §4.2, containers-spec.md).** Until now all of these were refused. The outputs for other inputs are the same as before |
| 0.8-draft | 2027-01-02 | **AC-3, E-AC-3, and files of frames (§3, §4.2, ac3-spec.md).** Up to 6 channels of 16 bits with the loudspeakers in the header. New field `decode.dialogue_level`, and one more column at the end of the row `decode` in CSV. `.aac` files with ADTS headers are read. Until now all of these were unsupported_format |
| 0.7-draft | 2027-01-01 | **FLAC (§4.2, §7.4, flac-spec.md).** Its samples are written with their bits, up to 32 and with up to 8 channels, and compared with the MD5 of the source (check `source_md5`). New field `streams[].bits_per_sample`. The outputs for AAC and MP3 are the same as before |
| 0.6-draft correction | 2027-01-01 | **MPEG transport streams (§9.2).** They are read like MP4/MOV files (movie model specification 0.9). New field `input.left_out`, and one more column in CSV |
| 0.6-draft | 2026-12-25 | **Several threads (§2.5, §12-18).** Frames may be decoded side by side. The rules say what a thread has to decode in front of its own frames, and that nothing may depend on the number of threads. The samples are those of 0.5. **Speed measured again (§11):** decode was up to 3.3 times slower than ffmpeg for long sound, and is now ahead at every length |
| 0.5-draft correction | 2026-12-25 | **Speed and memory beside ffmpeg measured again (§11),** with a build of ffmpeg that starts in 13 ms instead of 52 ms. That decode is faster for short files was a property of the other build. The provisions are unchanged |
| 0.5-draft | 2026-12-24 | **iTunSMPB (§5.3).** Files that state only there which part of the sound is the recording are decoded without the samples of the encoder. `afconvert` of macOS and fdkaac write such files with the extension `.m4a`. Until 0.4 all samples were output, so the sound began 2,112 or 2,048 samples (48 or 46 ms) late and had silence at its end, and the report did not say so. The new field decode.trim_source names what states the samples that are not output, or that the file states nothing (§9.1). In CSV it is a new last column of the row `decode` |
| 0.4-draft correction | 2026-12-24 | **The same samples on every system (§2.5).** The tables of the decoders were made with the mathematical functions of the system. Of 529,200 samples, 4 to 27 were one step higher or lower on macOS than on Linux and Windows. The new tables differ from the old ones by rounding only |
| 0.4-draft | 2026-12-23 | **The specification comes first now**, and the implementation was rewritten according to it. **Reading.** decode reads its input with the code of probe and with the movie model (§3, §4), no longer with parsers of its own. Movie fragments are read. The codes read_failed, invalid_data, missing_decoder_config, selected_audio_stream_missing and probe_unavailable are gone, and file_not_found, io_error, no_samples, external_media_data and no_audio_frames are new (§10). An error in a frame names the frame, its time and its position. **Times (§5.3).** Pauses between two parts, and gaps inside the media, become silence; until 0.3 everything behind them came too early, with `verified: true`. A recording whose clock drifts from the sample rate keeps all of its sound; until 0.3 it was refused, or lost its end if it had an edit list (0.18 s of an hour at 50 millionths). The new fields start_time, silence_samples, drift and silent_frames state what the output does not show by itself. The same part of the media can be played more than once, up to 24 hours more than the media holds. **AAC (§5.2).** Frames with pulses were refused, long data stream elements were refused, and the window shape of the first short window and the resolution of TNS were read wrongly. The random values of PNS depend on the frame alone, so the samples of bands with noise differ from those of 0.3. **MP3 (§6).** Files with a CRC, and files with an ID3 tag, an APE tag or zeros at an unexpected place, are decoded; they were refused. A frame whose data begins in front of the file is silent, and the sound begins with the next complete one; it was decoded from other bytes, or the whole file stayed silent. Groups of values that run beyond their granule are dropped, mixed blocks with MPEG-2 are read correctly, and of two files in a row, the end of the second one is no longer cut off by the padding of the first. Two MP3 files with ID3 tags in a row are decoded completely. **Output (§7, §8).** The file is written in blocks and compared while it is written; it gets its name only when it is verified. Above 4 GiB it is an RF64 file. The checks are the same for AAC and MP3; drift and data_digest are new, and pcm_samples no longer compares a number with itself. The report ends with one newline, and the error JSON has no spaces. **Memory** is 13 MB for any length; an hour of AAC needed 1.9 GB. **Evidence (§11, §12).** The comparisons were repeated with ffmpeg 9.1, and with decoders that do not derive from it. §12 names the points on which decoders disagree |
| 0.3-draft correction | 2026-12-23 | **probe 0.3 (§3, §8.2).** decode still reads its input by version 0.2 of the probe specification, but compares its output with what the current probe reports. An AAC track whose only edit has the length 0 and starts more than 0.05 seconds into the media was refused with verification_failed; it is now decoded, because probe reports how long such a track plays. The number of channels and the length of MP3 files are those of probe 0.3 as well |
| 0.3-draft correction | 2026-12-23 | **The sample entry (§4.2, §12-10).** AAC was refused in every MOV file, with missing_decoder_config, because `esds` was not looked up where QuickTime puts it. AAC above 65535 Hz was refused with verification_failed, because probe reported another sample rate. Both are now read by the rules of the probe specification §5.4. 275 AAC files from ffmpeg 9.1, FDK AAC and FAAC were copied into MOV; all of them are decoded, 209 to the same bytes as from MP4 and the others without the samples that the edit list of the MOV file leaves out |
| 0.3-draft | 2026-12-23 | **Joint stereo corrected (§5.2).** The rules were not stated, and the reference implementation departed from ISO/IEC 14496-3 in three ways, each of them with `verified: true`. A flagged band was left as mid and side if either of the two had codebook 0, so that a signal that is the same in both channels came out in the left channel only. The right channel of an intensity band was some 2^25 times too quiet, which is silence, and an ms_mask_present of 2 turned its sign around. Noise in both channels of a flagged band was not shared. The fixtures of the suite, encoded with ffmpeg 6.1.1, contained no such bands, and the exit checks compare the file with the decoded PCM, not with the input. The correction was verified with 281 files from four encoders (ffmpeg 9.1 and 6.1.1, FDK AAC 2.0.2, FAAC 1.30). 223 of them agree with ffmpeg 9.1 to within 1.3 LSB; before the correction, 139 of these did not. The other 58 contain noise. In these, no band level departs by more than 1.3 dB from the nearer of ffmpeg 9.1 and FAAD2 2.11.1. **The presented part.** The output is exactly the part that the file presents (§5.3). The padding at the end of AAC tracks is removed according to the edit list and `stts`, all entries of the edit list are applied, and a list that decode cannot apply is refused (unsupported_edit_list, §10). Until 0.2, everything from the first presented sample to the end of the last frame was output, and a file whose edit list ended more than 0.05 seconds before that failed with verification_failed / mismatch. The number of samples removed at the end is reported in the new field decode.trailing_samples (§9.1), also for MP3 (§6.4). In CSV it is a new column after priming_samples; the row now has the 14 columns that §9.2 stated before, when it had 13. **Comparison.** The comparison with ffmpeg (§11) and the conformance conditions (§12-2 to §12-4, §12-9) refer to ffmpeg 9.1, the latest stable version, instead of 6.1.1. Against it, decode is slower except on very short files |
| 0.2-draft | 2026-12-23 | Added the exit check mismatched_samples (§8.2), which compares every sample of the written file with the decoded PCM, together with its failure rule (§8.3, §10) and its conformance condition (§12-8). Until 0.1 the exit checks read the header and the counts only. The output file and every other field are unchanged. Added the speed on long inputs to the axes on which decode is inferior to ffmpeg (§11) |
| 0.1-draft | 2026-12-07 | Initial version. Created based on the current behavior of the reference implementation decode (AAC-LC / MP3), in response to Fable review (2026-12-07) finding #2 |
