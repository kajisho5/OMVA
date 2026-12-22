# OMVA probe Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA probe Contract Specification |
| Version | 0.2-draft (2026-12-05) |
| Status | **Draft, unpublished.** The first publication candidate for "OMVA as a standard" in §8 of the overall design v0.3 |
| Reference implementation | probe v1.1 in kajisho5/OMVA (Rust, zero external crates). The descriptions in this specification are based on the actual behavior of the reference implementation and on verification with the real binary. The divergences recorded in §11.1–§11.3 were resolved on 2026-12-05 when the reference implementation followed, and the errors recorded in §11.4, §11.9 and §11.10 were corrected on 2026-12-23 |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF, the structure of MP4/MOV), the QuickTime File Format (Apple, audio sample entries of version 1 and 2), ISO/IEC 14496-1 / 14496-3 (`esds` and AudioSpecificConfig), ISO/IEC 11172-3 / 13818-3 (the frame structure and bitrate tables of MPEG audio), the RIFF/WAVE format (Microsoft, the WAVE Format specification) |

## 1. Positioning of this specification

- What OMVA publishes as a specification is the "component contract" (overall design §8). The probe contract is the promise of three things: **what it accepts (input), what it returns (output), and how it fails (errors)**. How it is implemented (the language, the internal processing steps themselves) is not part of the contract. However, this specification does define decision procedures and how fields are derived, to the extent necessary to guarantee that "the same input returns the same output".
- Claiming conformance: an implementation that conforms to a version of this specification may call itself "OMVA probe specification (version) conforming". How conformance is judged is defined in §10.
- The final authority for "correctness" is the primary standards and the definitions in this specification, not agreement with ffprobe output. Agreement checking is only a verification means for the migration period (overall design §8, "independence of semantics").
- Normative language: provisions written in this specification as "**must**" and "**must not**" are mandatory conditions for conformance. "**Is output**" and "**is omitted**" define the observable behavior of a conforming implementation. Passages written as "In the current reference implementation, ..." are informational and are not provisions.
- Decisions and follow-up: at the time this version was drafted, there were three provisions that this specification had decided but the reference implementation did not yet follow (reporting of all tracks §5.3, the declared value of channels §5.5, the XML root element name §8.3). All three were resolved on 2026-12-05 when the reference implementation followed. The history is recorded in §11.

## 2. Interface

### 2.1 Invocation form

```
probe [--format <format>] <file>
probe [--format=<format>] <file>
```

- `<format>` is one of `json` / `xml` / `csv` (case-sensitive). When omitted, it is `json`.
- `--format` may be specified multiple times. In that case, the **last specification** takes effect.
- There must be exactly one positional argument (the file path). The order of `--format` and the positional argument is free.

### 2.2 Argument syntax errors (usage errors)

If any of the following applies, the implementation must treat it as a usage error, write only the single line `Usage: probe [--format json|xml|csv] <file>` to standard error, and exit with exit code **2**. It must not return a structured error (§9), and it must write nothing to standard output.

1. There is no positional argument, or there are two or more
2. The value of `--format` is not given as a following argument (it is at the end of the argument list)
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. There is an argument beginning with `-` that is neither `--format` nor `--format=` (therefore, a file name beginning with `-` cannot be specified)

### 2.3 Exit codes and output destinations

| Situation | Exit code | Standard output | Standard error |
|---|---|---|---|
| Success | 0 | The output of §8 | Writes nothing |
| Processing failure | 1 | Writes nothing | The structured error of §9 (one line of JSON) |
| Argument syntax error | 2 | Writes nothing | One line of usage |

### 2.4 Determinism and environment independence

- For identical file contents, it must always return byte-for-byte identical output. The output must not contain file paths, times, or random numbers.
- **Arithmetic precision**: all derivation formulas of sections 5.5, 6.5, and 7.3 are evaluated in IEEE 754 binary64 (double precision), performing the operations in the order in which each formula is written in this specification; intermediate values are not rounded except where section 8.4 prescribes display rounding. This, together with the tie-breaking rules of section 8.4, is what makes the byte-identical-output requirement of this section well-defined across independent implementations.
- Standard output, standard error, and the exit code must not depend on environment variables, the current directory, or the state of the network. It must not launch external processes.
- The input must be a regular file. Before reading, the implementation obtains the file's metadata and checks its file type; if the path does not name a regular file (a FIFO, device file, socket, directory, etc.), it returns io_error (§9) without reading the file.
- The implementation reads exactly the byte length reported by that metadata, obtained beforehand. Bytes appended to the file after the metadata was taken are not part of the input. If fewer bytes than that length can be read (for example because the file shrank during the read), this is a read failure and becomes an io_error of §9.
- If allocating the input buffer for that byte length fails, the implementation returns an io_error of §9.
- This contract provides no timeout or cancellation facility for the input read. The anti-hang requirement of the overall design (§6-4) is met for this step by the two points above: the read length is fixed before any byte is read, and the read never waits on a FIFO or other special file. Any other read failure is an io_error of §9.

## 3. Format decision procedure

The format of the input file must be decided by applying the following procedure **in this order**. When a step matches, the format is fixed as that format and the later steps are not applied.

1. **WAV decision**: if the file length is at least 12 bytes, bytes 0–3 are `RIFF`, and bytes 8–11 are `WAVE`, it is WAV (§7). The value of the RIFF size field (bytes 4–7) is used neither for the decision nor for parsing. The RF64 format is out of scope and does not match at this step.
2. **MP3 decision (tag)**: if the file length is at least 3 bytes and bytes 0–2 are `ID3`, it is MP3 (§6). When the format is fixed at this step, even if no valid frame is found later, it does not become another format; it becomes the no_audio_frames error of §9.
3. **MP4 decision (box scan)**: if a "known box" is found by the following scan, it is ISO BMFF (§5). The scan starts at offset 0 and repeats for at most 8 boxes: (a) if fewer than 8 bytes remain, the scan fails; (b) if the box type at that position is one of {`ftyp`, `moov`, `mdat`, `free`, `skip`, `wide`, `pnot`, `uuid`, `meta`}, the scan succeeds; (c) otherwise, advance to the next box position using the box length (the size interpretation of §5.1; however, if a 64-bit-size header does not fit within the file, or the size is 0, the scan fails). If the box length is less than the header size, the scan also fails.
4. **MP3 decision (frame sync)**: scan byte by byte from offset 0, and if even one frame header satisfying the establishment conditions of §6.2 is found, it is MP3 (§6).
5. If none of the above applies, it becomes the unsupported_format error of §9.

Boundary conditions for the decision:

- **A 0-byte file**: matches no step and becomes unsupported_format
- **Exactly 3 bytes, `ID3`**: fixed as MP3 at step 2 and becomes no_audio_frames
- The decision is made on the file contents alone; the extension is not used
- The scan in step 3 is lenient (it succeeds at the point where a known type first appears) and may decide MP4 under looser conditions than the full parsing of §5. In that case, the full parsing may produce errors such as the absence of moov

## 4. (Reserved)

This section is reserved for future format additions. The supported formats are only the three formats of §5 (ISO BMFF), §6 (MP3), and §7 (WAV).

## 5. Provisions for ISO BMFF (MP4 / MOV / M4A, etc.)

### 5.1 General rules for box parsing

A box consists of "size (4 bytes, big-endian) + type (4 bytes) + content". Parsing of a box list proceeds over a given range [start, end) according to the following rules.

- If the size value is **1**: the following 8 bytes (big-endian) are the 64-bit size, and the header size is 16 bytes. If 16 bytes do not fit within the range, a truncated error
- If the size value is **0**: that box extends to the end of the range (the header size is 8 bytes)
- Otherwise: the size value itself is the total length of the box (the header size is 8 bytes)
- If the size is less than the header size, an invalid_header error
- If the end of the box exceeds the end of the containing range, a truncated error
- A region of fewer than 8 bytes remaining at the end of the range is ignored (it is not an error)
- When there are multiple boxes of the same kind, a provision that refers to a single box uses the **first one** (only `trak` is enumerated in full, as in §5.3)
- Parsing descends only into the following set of boxes: the top level (the whole file), `moov`, `trak`, `mdia`, `minf`, `stbl`, `edts`. It does not descend into the interior of any other box (`udta`, `meta`, etc.)

### 5.2 Error propagation rules

When reading a structure fails, whether that failure becomes an overall error or remains a missing field is defined by the following table.

| Read target | Handling on failure |
|---|---|
| Box list parsing (all levels to which §5.1 applies) | **Overall error** (returns truncated / invalid_header as-is) |
| The time headers of `mvhd` / `mdhd` (§5.4) | **Overall error** (truncated) |
| Reading of `hdlr` | **Overall error** (truncated) |
| Entry reading of `stsd` (§5.4) | Continues even on failure. That track's codec_name becomes `unknown`, and dimensions, channels, and sample_rate are omitted |
| Reading of `stts` | Continues even on failure. avg_frame_rate and the correction of the sample duration stop working (§5.5) |
| Reading of `stsz` | Continues even on failure. bit_rate is omitted |
| Reading of `tkhd` | Continues even on failure. The overwriting of dimensions stops working |
| Reading of `elst` | Continues even on failure. The correction of duration stops working |

### 5.3 Track selection

- All `trak` directly under `moov` are processed in order of appearance. If there is no `moov` at the top level, a missing_required_box error results.
- A trak that falls under any of the following is **silently skipped**, without an error (it is not included in streams): there is no `mdia`; there is no `hdlr`; there is no `mdhd`; there is no `minf`; there is no `stbl`
- The reporting targets are **all trak**. codec_type is determined from the handler type by the following table:

| Handler | codec_type |
|---|---|
| `vide` | video |
| `soun` | audio |
| `text` | subtitle |
| `subt` | subtitle |
| `sbtl` | subtitle |
| Anything else | data |

- In the reference implementation at the time of drafting, trak other than `vide` and `soun` were skipped; this was resolved on 2026-12-05 when the implementation followed (§11.1)

### 5.4 How to read each box

All offsets are byte counts from the start of the box content (immediately after the header). All multi-byte integers are big-endian.

- **Time headers (common to mvhd / mdhd)**: byte 0 is the version. If the version is **1**, timescale is the u32 at offset 20 and duration is the u64 at offset 24. Otherwise (all values, including 0), timescale is the u32 at offset 12 and duration is the u32 at offset 16. If the content is less than 32 bytes for version 1, or less than 20 bytes otherwise, a truncated error
- **tkhd**: if the version is 1, from offset 88; otherwise, from offset 76, the width and height are stored as 4-byte 16.16 fixed-point values each. The width and height that are output are their integer parts (the upper 16 bits). If the read range does not fit within the box, it is truncated (but, as in §5.2, it does not propagate)
- **hdlr**: the handler type is the 4 bytes at offset 8. If the content is less than 12 bytes, a truncated error
- **stsd**: the u32 at offset 4 is the entry count. If the entry count is 0, that track continues with codec_name `unknown` (it does not become missing_required_box). Only the **first entry** is used; the second and later entries are not read. An entry begins with "size (u32) + fourcc (4 bytes)". If the entry size is less than 8, or the end of the entry exceeds the range of stsd, it is treated as a read failure (§5.2)
- **Video sample entry**: the width (u16) is at offset 32 from the start of the entry, and the height (u16) is at offset 34. If 36 bytes from the start of the entry do not fit, the dimensions cannot be read (they are omitted)
- **Audio sample entry**: the interpretation branches on the version field (u16) at offset 16 from the start of the entry
  - Version **2** (QuickTime): sample_rate is the integer part of the big-endian Float64 at offset 40, and channels is the u32 at offset 48. If 52 bytes do not fit, or if the Float64 is not greater than 0 or is greater than 4294967295, neither can be read (they are omitted). Basis: §11.4
  - Any other version (including 0 and 1): channels is the u16 at offset 24, and sample_rate is the integer part (the upper 16 bits) of the 16.16 fixed-point u32 at offset 32, unless a box of the entry states it (below). If the fourcc of the entry is `mlpa`, all 32 bits are the integer. If 36 bytes do not fit, neither can be read (they are omitted)
- **Boxes of the audio sample entry**: they begin at offset 36 from the start of the entry, but in the entries of QuickTime at offset 52 if the version is 1 (four more fields of 4 bytes), and at the offset that the u32 at offset 36 states if the version is 2. An entry of version 1 is one of QuickTime if the version of `stsd` (byte 0 of its content) is 0. A box that is not found there is looked up in the content of the box `wave`, where QuickTime puts what the decoder needs. The rules of §5.1 apply. If they produce an error, the entry has no boxes
- **sample_rate stated by a box**: the 16.16 field ends at 65535 Hz. For a higher rate, files hold a fraction of it there (48000 for 96000) or its lower 16 bits (30464), and state the rate itself in a box. For entries other than version 2, the first of the following values that can be read and is not 0 therefore takes the place of the field. Basis: §11.9
  1. `srat`: the u32 at offset 4 of the content
  2. If the fourcc of the entry is `fLaC`: in the content of `dfLa`, the upper 20 bits of the u32 at offset 18, provided that the first metadata block is STREAMINFO (the lower 7 bits of the byte at offset 4 are 0)
  3. If the fourcc is `alac`: in the content of the box `alac`, the u32 at offset 24
  4. If the fourcc is `mp4a` and the objectTypeIndication (below) is 0x40: the rate of the output that the AudioSpecificConfig states. If it signals SBR, this is the rate of extensionSamplingFrequencyIndex. SBR is signalled by an audioObjectType of 5 or 29, or, for audioObjectType 2 with a channelConfiguration other than 0, by syncExtensionType 0x2B7, audioObjectType 5 and sbrPresentFlag 1 directly behind the GASpecificConfig. If it does not signal SBR, this is the rate of samplingFrequencyIndex, but only if it is greater than 65535: HE-AAC does not have to signal SBR, and the AudioSpecificConfig then states half of the output rate, while the field can hold the output rate
- **stts**: the u32 at offset 4 is the entry count. Each entry is "sample count (u32) + sample delta (u32)". The total sample count (for avg_frame_rate in §5.5) is the sum of the sample counts, and the sample duration total is Σ (sample count × delta). If the declared entries do not fit within the range, it is treated as a read failure (§5.2)
- **stsz**: the u32 at offset 4 is the fixed sample size, and the u32 at offset 8 is the sample count. If the fixed size is not 0, the total byte count is fixed size × sample count, and the individual entries are not read. If the fixed size is 0, the sample count's worth of u32 values from offset 12 are summed. If the declared entries do not fit within the range, it is treated as a read failure (§5.2)
- **elst** (directly under edts): byte 0 is the version. The u32 at offset 4 is the entry count. An entry of version 1 is 20 bytes (segment_duration u64, media_time i64, and so on); otherwise it is 12 bytes (segment_duration u32, media_time i32, and so on). Into the total of durations, count **only the segment_duration of entries whose media_time is 0 or greater** (entries with a negative media_time are empty edits and are not counted). If the declared entries do not fit within the range, it is treated as a read failure (§5.2)
- **Resolving mp4a by esds**: if the fourcc of an audio entry is `mp4a`, look up the box `esds` (see above) and read the objectTypeIndication from the descriptors in its content, which begin at offset 4: it is the first byte of the DecoderConfigDescriptor (tag 0x04) in the ES_Descriptor (tag 0x03), behind the ES_ID, the flags and the fields that the flags announce. If it is 0x40, `aac`; if it is 0x6B or 0x69, `mp3`; for any other value, or if esds cannot be read, it remains `aac`. Basis: §11.10

### 5.5 Field derivation

Notation: `mvhd_ts` / `mvhd_dur` are the timescale / duration of mvhd (if there is no mvhd, mvhd_ts = 0). For each track, `mdhd_ts` / `mdhd_dur` are defined in the same way. Rounding follows the rules of §8.4.

- **Track base duration** `track_dur`: when mdhd_ts > 0, mdhd_dur / mdhd_ts. When mdhd_ts = 0, undefined
- **Sample duration** `sample_dur`: the initial value is track_dur. If stts exists, its duration total could be read, and mdhd_ts > 0, it is replaced by stts total / mdhd_ts
- **Reported duration** (stream.duration): the initial value is sample_dur. If elst exists, its total could be read, the total is > 0, and mvhd_ts > 0, it is replaced by elst total / mvhd_ts. If it is undefined, the field is omitted. If the value becomes 0, it is output as `0.000000` (not an omission)
- **avg_frame_rate** (video only): if the total sample count of stts could be read, sample_dur is defined, and sample_dur > 0, total sample count / sample_dur. Otherwise, it is omitted. The reported duration replaced by elst is not used
- **stream.bit_rate**: if the total byte count of stsz could be read, sample_dur is defined, and sample_dur > 0, round(total byte count × 8 / sample_dur). Otherwise, it is omitted
- **Width and height** (video only): first, use the values of the video sample entry (if they could be read; 0 is possible). If tkhd could be read and **both** the width and the height are not 0, overwrite them with the tkhd values. If they are obtained from neither, they are omitted
- **channels / sample_rate** (audio only): only when they could be read by the rules of §5.4. channels returns the declared value as-is. Even if it is 0 or a large value, it must not be rounded or replaced
- **codec_name**: stringify the fourcc (bytes that cannot be read as UTF-8 are replaced with the replacement character, leading and trailing whitespace is removed, and the result is lowercased), and then apply the mappings: for video {`avc1`→`h264`, `hev1`→`hevc`, `hvc1`→`hevc`, `av01`→`av1`, `mp4v`→`mpeg4`, `vp09`→`vp9`}; for audio {`mp4a`→ the esds resolution of §5.4 (if it does not resolve, `aac`), `ac-3`→`ac3`, `ec-3`→`eac3`}. A fourcc that is not in the mapping tables returns the lowercased fourcc itself. If there is no stsd, or the entry cannot be read, it is `unknown`
- **format.duration**: if mvhd exists, mvhd_ts > 0, and mvhd_dur > 0, mvhd_dur / mvhd_ts. Otherwise, if the maximum of the reported durations is greater than 0, that maximum (if the reported durations of all tracks are 0 or undefined, it is omitted)
- **format.bit_rate**: if format.duration is defined and is > 0, round(file size × 8 / format.duration). Otherwise, it is omitted
- **format.format_name**: always the string `mov,mp4,m4a,3gp,3g2,mj2`
- **format.size**: the number of bytes of the file
- **Empty result**: even if there is not a single track to report, it is a success, and streams is an empty array

## 6. Provisions for MP3 (MPEG audio)

### 6.1 Skipping the ID3v2 tag

- If the start of the file is `ID3`, the first 10 bytes are the tag header. The tag size is the synchsafe integer in bytes 6–9 (the 28-bit value formed by concatenating the lower 7 bits of each byte). If bit 0x10 of byte 5 (the flags) is set, a 10-byte footer is attached at the end of the tag
- The total length of the tag is 10 + tag size + (10 if there is a footer). If this length exceeds the file length, it is clamped to the file length (in that case, the frame search range becomes empty and it becomes the no_audio_frames of §6.4)
- The frame search starts immediately after the tag. The ID3v1 tag (the 128 bytes at the end of the file) is not treated specially (in the estimation of §6.5, it is included in the remainder of the file)

### 6.2 Frame header establishment conditions

A frame header is 4 consecutive bytes, and it is established when it satisfies **all** of the following conditions. The search proceeds byte by byte, and the first position at which it is established is the first frame.

1. Byte 0 is 0xFF, and the upper 3 bits of byte 1 are all 1 (the sync word)
2. The version bits (bits 3–4 of byte 1) are not `01`. `11` = MPEG1, `10` = MPEG2, `00` = MPEG2.5
3. The layer bits (bits 1–2 of byte 1) are not `00`. `11` = Layer I, `10` = Layer II, `01` = Layer III
4. The bitrate index (the upper 4 bits of byte 2) is neither 0 (free format) nor 15
5. The sample rate index (bits 2–3 of byte 2) is not 3

Values determined from an established header:

- **Bitrate**: the table in §6.3 (the unit is kbps; the output is the value multiplied by 1000, in bit/s)
- **Sample rate**: MPEG1 is {44100, 48000, 32000}, MPEG2 is {22050, 24000, 16000}, MPEG2.5 is {11025, 12000, 8000} (in the order of indices 0, 1, 2)
- **channels**: 1 when the channel mode (the upper 2 bits of byte 3) is `11` (single channel); 2 otherwise
- **Samples per frame**: Layer I is 384, Layer II is 1152, Layer III is 1152 for MPEG1 and 576 otherwise
- **codec_name**: Layer I is `mp1`, Layer II is `mp2`, Layer III is `mp3`
- The total length of a frame (Layer I: floor(12 × bitrate / sample rate + padding) × 4; Layer II/III: floor(144 × bitrate / sample rate) + padding; padding is bit 1 of byte 2) is used only for judging whether the header is established, and **whether the frame body fits completely within the file is not verified**. Therefore, if there is one established header, the file is processed as MP3 even if the subsequent data is missing
- The second and later frames are not examined at all. All values are determined by the first frame (even in a file where the version, layer, or sample rate changes partway through, the output is the values of the first frame)

### 6.3 Bitrate table (kbps)

The rows are bitrate indices 1–14 and the columns are version and layer (identical to the tables of ISO/IEC 11172-3 / 13818-3).

| Index | MPEG1 L1 | MPEG1 L2 | MPEG1 L3 | MPEG2/2.5 L1 | MPEG2/2.5 L2/L3 |
|---|---|---|---|---|---|
| 1 | 32 | 32 | 32 | 32 | 8 |
| 2 | 64 | 48 | 40 | 48 | 16 |
| 3 | 96 | 56 | 48 | 56 | 24 |
| 4 | 128 | 64 | 56 | 64 | 32 |
| 5 | 160 | 80 | 64 | 80 | 40 |
| 6 | 192 | 96 | 80 | 96 | 48 |
| 7 | 224 | 112 | 96 | 112 | 56 |
| 8 | 256 | 128 | 112 | 128 | 64 |
| 9 | 288 | 160 | 128 | 144 | 80 |
| 10 | 320 | 192 | 160 | 160 | 96 |
| 11 | 352 | 224 | 192 | 176 | 112 |
| 12 | 384 | 256 | 224 | 192 | 128 |
| 13 | 416 | 320 | 256 | 224 | 144 |
| 14 | 448 | 384 | 320 | 256 | 160 |

### 6.4 Xing / Info / LAME tags

- The size of the side information immediately following the first frame is, for MPEG1, 17 bytes when channels is 1 and 32 bytes when it is 2. For MPEG2/2.5, it is 9 bytes when channels is 1 and 17 bytes when it is 2
- The position of the Xing header is "frame start + 4 + side information size". Only if 8 bytes can be read from that position and the first 4 bytes are `Xing` or `Info` is there a Xing header
- Contents of the Xing header: the u32 at offset 4 is the flags. If bit 0x1 of the flags is set, the total frame count (u32) follows; if 0x2, the total byte count (u32); if 0x4, the TOC (100 bytes, skipped); if 0x8, the quality indicator (4 bytes, skipped), in this order
- The LAME tag starts immediately after all of the above fields. Only if 36 bytes can be read from the start position are the encoder delay and padding read from the 3 bytes at offsets 21–23: delay = (b21 << 4) | (b22 >> 4), padding = ((b22 & 0xF) << 8) | b23
- The correction for delay + padding is applied only when 0 < delay + padding < total sample count

### 6.5 Field derivation

The streams of MP3 always has exactly one element (index 0, and codec_type is audio). codec_name, sample_rate, and channels are determined in §6.2.

- **Xing branch** (when **both** the total frame count and the total byte count could be read):
  - Total sample count = total frame count × samples per frame. If the correction of §6.4 can be applied, subtract delay + padding from the total sample count
  - duration = total sample count / sample rate (it may become 0, in which case it is output as `0.000000`)
  - stream.bit_rate: if the tag is `Info`, the bitrate of the first frame. If it is `Xing`, when duration > 0, round(total byte count × 8 / duration); when duration = 0, the bitrate of the first frame
  - format.bit_rate: when duration > 0, round(file size × 8 / duration); when duration = 0, stream.bit_rate
- **Estimation branch** (when there is no Xing header, or either the total frame count or the total byte count is missing):
  - duration = (file size − total length of the ID3v2 tag) × 8 / bitrate of the first frame
  - stream.bit_rate and format.bit_rate are both the bitrate of the first frame
- **format.format_name**: always `mp3` (it does not change even for Layer I/II files)
- **format.duration**: the same value as stream.duration. **format.size**: the number of bytes of the file
- If not a single valid frame header is found, it becomes a no_audio_frames error (§9)

## 7. Provisions for WAV (RIFF)

### 7.1 Chunk scanning

- It is a precondition that bytes 0–3 are `RIFF` and bytes 8–11 are `WAVE` (§3, step 1). Input that does not satisfy this precondition never reaches this section, but if it does not satisfy it, it is invalid_header
- Chunks are scanned from offset 12. Each chunk consists of "ID (4 bytes) + size (4 bytes, **little-endian**) + content"
- If the end of a chunk exceeds the end of the file, a truncated error results
- If the content size is odd, proceed to the next chunk as if there were 1 byte of padding immediately after the content (even if the padding is missing at the end of the file, it is not an error)
- A region of fewer than 8 bytes remaining at the end of the file is ignored
- It does not depend on the order in which chunks appear (`data` may come before `fmt `)
- When there are multiple chunks of the same kind, for both `fmt ` and `data`, the **last one** is effective

### 7.2 The fmt chunk

- If the content is less than 16 bytes, a truncated error results
- Fields (all little-endian): audio_format (u16, offset 0), channels (u16, 2), sample_rate (u32, 4), byte_rate (u32, 8), block_align (u16, 12; not used in the output), bits_per_sample (u16, 14)
- If audio_format is 0xFFFE (WAVE_FORMAT_EXTENSIBLE) and the content is at least 40 bytes, the u16 at offset 24 is taken as the subformat, and if the 14 bytes at offsets 26–39 match the tail of the KSDATAFORMAT GUID (`00 00 00 00 10 00 80 00 00 AA 00 38 9B 71`), audio_format is replaced with the subformat. If they do not match, it remains 0xFFFE

### 7.3 Field derivation

- **Effective byte rate** `byte_rate_eff`: if the byte_rate of fmt is not 0, that value. If it is 0, sample_rate × channels × bits_per_sample / 8 (integer division)
- **duration**: when byte_rate_eff > 0, the size of the data chunk / byte_rate_eff. When byte_rate_eff = 0, 0. It is always output (it is not omitted)
- **codec_name**: by the following mapping table

| audio_format | bits_per_sample | codec_name |
|---|---|---|
| 1 (PCM) | 8 | `pcm_u8` |
| 1 | 16 | `pcm_s16le` |
| 1 | 24 | `pcm_s24le` |
| 1 | 32 | `pcm_s32le` |
| 1 | Anything else | `pcm_s16le` |
| 3 (IEEE float) | 64 | `pcm_f64le` |
| 3 | Anything else | `pcm_f32le` |
| 6 | Any | `alaw` |
| 7 | Any | `mulaw` |
| 0x55 | Any | `mp3` |
| Anything else | Any | `unknown` |

- Non-PCM formats (float, A-law, etc.) are not errors either. Formats that are not in the table continue as `unknown`
- **stream.bit_rate**: when audio_format is 1 (PCM), sample_rate × bits_per_sample × channels. Otherwise, byte_rate_eff × 8
- **format.bit_rate**: byte_rate_eff × 8. It is not based on the file size. This definition may differ from ffprobe (which derives it from the file size and duration), and this specification takes the byte-rate basis as correct
- **sample_rate / channels**: the declared values of fmt are returned as-is (including when they are 0; no rounding or replacement is done)
- **format.format_name**: always `wav`. **format.duration**: the same value as stream.duration. **format.size**: the number of bytes of the file
- streams always has exactly one element (index 0, and codec_type is audio)
- If there is no `fmt ` chunk, it becomes missing_required_box (fmt chunk not found); if there is no `data` chunk, missing_required_box (data chunk not found). If both are missing, the fmt side is reported first

## 8. Output

### 8.1 Overall structure

The output consists of two parts: `streams` (an array) and `format` (an object).

- `streams`: an array of the streams arranged in the order of their appearance in the file. `index` starts at 0 and is a **serial number within the returned array**
- `format`: information about the file as a whole
- The output order of the fields is fixed to the order of the table in §8.2. A field whose value cannot be obtained is **omitted** (null is not returned; in CSV, it becomes an empty field)

### 8.2 Field definitions

| Field | Type | Unit | Presence condition | How the value is determined |
|---|---|---|---|---|
| streams[].index | Integer (0 or greater) | - | Always | Serial number within the array (0-based) |
| streams[].codec_name | String | - | Always | By the mappings of §5.5 (MP4 family) / §6.2 (MP3) / §7.3 (WAV) |
| streams[].codec_type | String | - | Always | `video` or `audio` (for the decided extension, see §5.3) |
| streams[].width | Integer (0 or greater) | px | Video only, and when a value was obtained in §5.5 | §5.5 |
| streams[].height | Integer (0 or greater) | px | Video only, and when a value was obtained in §5.5 | §5.5 |
| streams[].avg_frame_rate | Number (greater than 0) | fps | Video only, and when the conditions of §5.5 are satisfied | §5.5. The notation is §8.4 |
| streams[].sample_rate | Integer (0 or greater) | Hz | Audio only, and when a value was obtained (always for WAV/MP3) | §5.5 / §6.2 / §7.3 |
| streams[].channels | Integer (0 or greater) | ch | Audio only, and when a value was obtained (always for WAV/MP3) | The declared value as-is (§5.5 / §6.2 / §7.3) |
| streams[].bit_rate | Integer (0 or greater) | bit/s | When the conditions of §5.5 / §6.5 / §7.3 are satisfied | A rounded integer (§8.4) |
| streams[].duration | Number (0 or greater) | seconds | When it is defined in §5.5 (always for MP3/WAV) | §5.5 / §6.5 / §7.3. The notation is §8.4 |
| format.format_name | String | - | Always | One of `mov,mp4,m4a,3gp,3g2,mj2` / `mp3` / `wav` |
| format.duration | Number (0 or greater) | seconds | When it is defined in §5.5 / §6.5 / §7.3 | The notation is §8.4 |
| format.size | Integer (0 or greater) | bytes | Always | The number of bytes of the input file |
| format.bit_rate | Integer (0 or greater) | bit/s | When the conditions of §5.5 / §6.5 / §7.3 are satisfied | A rounded integer (§8.4) |

### 8.3 Representations by format

#### JSON

- The structure is `{"streams": [...], "format": {...}}`. The indentation is 2 spaces. A newline (LF) is appended at the end
- String escaping: `"` is `\"`, `\` is `\\`, LF is `\n`, CR is `\r`, tab is `\t`, and other control characters below U+0020 are `\u00xx` (hexadecimal, lowercase, 4 digits). All other characters are emitted as-is
- Numeric notation follows §8.4 (duration is to the 6th decimal place, and avg_frame_rate, with trailing zeros removed, becomes the JSON numeric literal as-is)

#### XML

- `<?xml version="1.0" encoding="UTF-8"?>` is emitted on the first line. A newline (LF) is appended at the end
- The root element is `omva`
- Under the root, place a `<streams>` element (with `<stream .../>` children arranged in the order of streams) and a `<format .../>` element. All fields are represented as attributes, and the order of the attributes is the order of the table in §8.2. An omitted field does not appear as an attribute at all
- Attribute value escaping: `&` is `&amp;`, `<` is `&lt;`, `>` is `&gt;`, `"` is `&quot;`, `'` is `&apos;`

#### CSV

- No header row is attached (decided, §11.5). The line ending is LF
- For each element of streams, one `stream` line is emitted, and finally one `format` line is emitted
- The column order is fixed:
  - stream line: `stream, index, codec_name, codec_type, width, height, avg_frame_rate, sample_rate, channels, bit_rate, duration` (12 columns, including the leading `stream`)
  - format line: `format, format_name, duration, size, bit_rate` (5 columns, including the leading `format`)
- An omitted field becomes an empty-string column
- If a value contains any of `,`, `"`, LF, or CR, the whole value is enclosed in `"`, and `"` inside the value is replaced with `""` (therefore, format_name `mov,mp4,m4a,3gp,3g2,mj2` is always quoted)

### 8.4 Numeric notation and rounding

- **Notation of duration**: it is always emitted fixed to the 6th decimal place (examples: `10.000000`, `0.000023`). The 7th and later decimal places of the internal value are rounded at display time; when the discarded part is exactly one half of the last kept unit, the value is rounded to the even neighbor (round half to even), this rounding being performed by the binary64 display formatting (examples: `0.0078125` → `0.007812`; `0.0234375` → `0.023438`).
- **Notation of avg_frame_rate**: the value is rounded to the 3rd decimal place (0.0005 is rounded in the direction that increases the absolute value), all trailing zeros of the decimal notation are removed, and if a decimal point remains at the end, it is removed as well (examples: `30`, `29.97`, `23.976`). If the rounded result is 0, it is written as `0`
- **Rounding of bit_rate**: the result of the derivation formula is rounded to an integer (0.5 is rounded up)
- In JSON, XML, and CSV alike, the above notation is identical

## 9. Error taxonomy

On failure, JSON of the following form is returned to standard error on one line (with a newline at the end) (always JSON, regardless of the value of --format):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable explanation>"}}
```

- What is included in the contract is **category, code, and the exit code**. message is a human-readable explanation, and its wording is not part of the contract (an implementation may change it)
- The error categories and codes across the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.1**. Per its §6, this section consists of (1) the codes probe references from the Registry, with their occurrence condition in probe, and (2) the codes probe newly defines in the Registry.

**1. Codes referenced from the Registry.** The categories and codes that probe returns are limited to the following (OMVA Error Taxonomy Registry 0.1, §4.1, §4.3, §4.4). The occurrence condition of each code is defined, below, in the language of the input

| category | code | Occurrence condition |
|---|---|---|
| io_error | file_not_found | The specified path does not exist, and the read fails as "does not exist" |
| io_error | io_error | Any other read failure (including when a directory is specified, when there is no permission, when the path does not name a regular file such as a FIFO/device/socket, and when allocating the input buffer fails) |
| unsupported_format | unsupported_format | In the decision procedure of §3, it matches none of the formats |
| corrupt_file | truncated | Any of the following occurs: the box range and end overruns of §5.1; the truncation of the time headers and hdlr that §5.2 designates as an "overall error"; the chunk end overrun of §7.1; the fmt chunk of §7.2 being less than 16 bytes |
| corrupt_file | invalid_header | In §5.1, the box size is less than the header size. Or, input that does not satisfy the precondition (RIFF/WAVE) of §7.1 is passed to WAV parsing |
| corrupt_file | missing_required_box | In the MP4 family, there is no `moov` at the top level. Or, in WAV, there is no `fmt ` chunk, or there is no `data` chunk |
| corrupt_file | no_audio_frames | It was decided to be MP3, but not a single valid frame header (§6.2) is found |

- Note (provision): the reads that the table in §5.2 designates as "continues even on failure" (stsd / stts / stsz / tkhd / elst) do not become errors even if their contents are broken. For example, even if the entry count of stsd is 0, it does not become missing_required_box, and that track is reported with codec_name `unknown`

**2. Codes newly defined in this specification.** The seven codes listed above — file_not_found, io_error (OMVA Error Taxonomy Registry 0.1, §4.1); unsupported_format (§4.3); truncated, invalid_header, missing_required_box, no_audio_frames (§4.4) — were introduced by this specification and are registered in the OMVA Error Taxonomy Registry 0.1 with probe as a user component. This specification defines no other codes.

- Note: the other components of the OMVA family use additional categories and codes (e.g., `invalid_argument`, `verification_failed`, and additional codes of `unsupported_format` and `io_error`); these are defined in the OMVA Error Taxonomy Registry 0.1 and are outside the contract of this specification.

## 10. Conformance tests (verifiability)

Conformance is judged by each provision being testable with the following correspondence table. The meanings of the Method column: "Fixture comparison" = complete comparison against the expected output for a fixed input; "Definition-based" = confirmation with a small input whose expected value can be calculated by hand from the definitions of §5–§7; "Reproduction" = confirmation of the category, code, and exit code with a broken input.

| Provision | Verification viewpoint | Method |
|---|---|---|
| §2.2 usage errors | For each of the five conditions, the exit code is 2, there is only the one usage line, and there is no structured error | Reproduction |
| §2.4 determinism | The same input is run twice, and the outputs agree byte for byte | Fixture comparison |
| §3 decision procedure | It is fixed in the order: RIFF first, ID3 first, box scan (an input where a known type is in the second or a later box; an input where it is in the ninth box does not become MP4), frame sync | Definition-based |
| §3 boundaries | 0 bytes → unsupported_format. 3 bytes of `ID3` → no_audio_frames. A nonexistent path → file_not_found. A directory → io_error | Reproduction |
| §5.1 box rules | Size 0 / size 1 (64-bit) / a size less than the header → invalid_header / an end overrun → truncated / a remainder of fewer than 8 bytes at the end is ignored / for duplicate boxes, the first one is used | Definition-based, Reproduction |
| §5.2 propagation rules | Even if stsd, stts, stsz, tkhd, or elst is broken, it does not become an overall error, and the corresponding fields become missing or uncorrected. Breaking mvhd, mdhd, hdlr, or a box list becomes an overall error | Reproduction |
| §5.3 track selection | A trak missing mdia / hdlr / mdhd / minf / stbl is skipped. If there is no moov, missing_required_box. If there is nothing to report, it is a success with empty streams | Definition-based, Reproduction |
| §5.4 / §5.5 field derivation | For an MP4 that has elst (including one with an entry whose media_time is negative), dimensions from stsd only and from tkhd only, that zero dimensions in tkhd do not overwrite, that an mp4a whose esds OTI is 0x6B becomes mp3, the fixed-size form of stsz, audio entries of all three versions, a sample rate above 65535 Hz stated in each of the places of §5.4, and an `esds` whose ES_ID contains the byte 0x04, the expected values are as defined. For audio entries, files written by a third party **must** be included, and the expected sample_rate **must** be known from the signal itself (number of samples and duration), not from another reader alone (§11.4) | Definition-based, Fixture comparison |
| §6 MP3 | The duration / bit_rate of CBR (Info) and VBR (Xing); that the duration changes depending on the presence or absence of the LAME correction; that with only the frame count of Xing (and no byte count) it becomes the estimation branch; that with Layer I/II, codec_name becomes mp1/mp2; skipping an ID3v2 tag with a footer | Definition-based |
| §7 WAV | Input in which data comes before fmt, duplicate data chunks (the last is effective), the padding of odd-sized chunks, subformat resolution of the extensible format (0xFFFE), the codec_name of non-PCM (float / alaw), missing_required_box when fmt / data is missing | Definition-based, Reproduction |
| §8 output | Golden comparison of JSON / XML / CSV (the output samples in tests/samples of the reference implementation). CSV quoting (that format_name is quoted), the handling of omitted fields, the notation of duration and avg_frame_rate | Fixture comparison |
| §9 errors | broken.mp4 → truncated, a non-media file → unsupported_format, and so on; for all codes, that they are as per the occurrence conditions | Reproduction |
| §2.4 input reading | A FIFO given as input is rejected with io_error without being read (no hang), and a file that shrinks during the read is io_error | Reproduction |

- Fixture storage: the fixed input media for conformance are defined by the Conformance Fixture Ledger (docs/conformance-fixtures.md), which records a generation command and a SHA-256 for each fixture; tests/fixtures-regen.sh regenerates the fixtures and verifies them against the ledger. The Google Drive zip ("OMVA テストフィクスチャ.zip") is only a distribution convenience, not the canonical source; the three fixtures that cannot be regenerated (join/diff-*) are obtained from it and must match the SHA-256 values in the ledger. tests/samples of the reference implementation still holds the probe golden outputs and the sample files (sample.mp4 / sample.mp3 / sample.wav / broken.mp4 / notmedia.txt).
- **Differential verification (migration period only)**: field-by-field comparison with ffprobe (the reference implementation records agreement on 51/51 fields). However, the definition differences stated in §5.5, §6.5, and §7.3 (the format.bit_rate of WAV, the rounding of the stream.bit_rate of MP4, etc.) are not counted as disagreements. Differential verification is a means for the migration period, and the final authority for conformance is the table above
- **Seeded defects**: when an intentional defect is seeded into an implementation (examples: ignoring elst, rounding channels, dropping subtitle tracks), confirm that the tests above detect it and fail. A test that cannot detect it is regarded as insufficient as a test (the discipline of VDC, overall design §6). Note that the divergences in §11.1–§11.3 were of a nature such that applying this test suite to the reference implementation before it followed would have detected them. After the follow-up, the same test suite serves to detect regressions

## 11. Known divergences and decisions

This specification was written based on the actual behavior of the reference implementation, but in the course of the investigation and revision, points that should be decided as the specification and points that should be recorded as problems on the implementation side were found. They are collected here.

### 11.1 Handling of subtitle and other tracks (decided; resolved)

- Measured (at the time of drafting): an MP4 that contains a subtitle track (mov_text) has 3 streams as a real object, but the probe of the reference implementation returns only the 2 streams, video and audio, and makes no mention whatsoever of the existence of the subtitle track (exit code 0)
- This violates OMVA's principle "never drop silently" (overall design §2.1), and its policy also conflicts with the other components (remux / cut / extract make unsupported_track_type a structured error)
- **Decision**: as the specification, "all trak are reporting targets, and codec_type is determined from the handler," as in §5.3, is correct. The reference implementation followed on 2026-12-05, and this item is resolved
- **Correction (2026-12-05)**: after the decision above, it was found that because `sbtl` was missing from the table in §5.3, a mov_text subtitle track generated by ffmpeg (whose handler is `sbtl`) was reported as data instead of subtitle. `sbtl` is defined in ISO/IEC 14496-12 as the handler for subtitle tracks, and this was an omission on the specification-table side, so `sbtl` → subtitle was added to the table in §5.3 to correct it. The reference implementation followed on the same day, and `sbtl` tracks are now reported as subtitle (the sbtl item is resolved)

### 11.2 Rounding of channels (decided; resolved)

- Measured (at the time of drafting): for an audio entry of the MP4 family, when channels is 0 or exceeds 64, the reference implementation replaces it with 2 and returns that
- **Decision**: as the specification, "return the declared value as-is; do not round or replace" (§5.5) is correct. An abnormality in a declared value should not be hidden with an inferred value; making it observable by the user as-is is in line with the principle that "measured values are the truth". The reference implementation followed on 2026-12-05, and this item is resolved

### 11.3 XML root element name (decided; resolved)

- Measured (at the time of drafting): the root element name of the XML output of the reference implementation is `ffprobe`
- **Decision**: the root element name is `omva`, OMVA's own name (§8.3). There is no reason to leave a name derived from ffmpeg on the surface of the OMVA specification. The reference implementation followed on 2026-12-05, and this item is resolved

### 11.4 Version 2 form of audio sample entries (corrected; resolved)

- Until 2026-12-23, §5.4 stated the offsets 42 for the Float64 and 50 for channels. Both were two bytes too high. For real files of this form, the reference implementation reported neither sample_rate nor channels, and gave no error
- The mistake remained unnoticed because the hand-made fixture contained it as well: it wrote a field of two bytes with four. ffprobe agreed on the sample_rate of that fixture only because it reports the timescale of `mdhd` when it finds no rate in the entry (reproduced on 2026-12-23: with a timescale of 32000, it reports 32000 for the same entry). An agreement with one other reader is therefore no proof (§10)
- Basis of the offsets: the order and the sizes of the fields in the QuickTime File Format ([version 2](https://developer.apple.com/documentation/quicktime-file-format/sound_sample_description_version_2), [version 1](https://developer.apple.com/documentation/quicktime-file-format/sound_sample_description_version_1), read on 2026-12-23). The page on version 2 does not list the 8 bytes of the rate. With them, the structure has the 72 bytes that its field sizeOfStructOnly, "the offset to sound sample description structure's extensions", states in the files below
- Verified: for MOV files written by ffmpeg 9.1 with AAC (88.2 and 96 kHz), Apple Lossless (96 kHz) and PCM (96 and 192 kHz), sample_rate and channels are those of the signal. MediaInfo 24.01 and, for PCM, GStreamer 1.24.2, neither of which derives from ffmpeg, read the same values. A file written by Apple's software was not at hand

### 11.5 CSV header row (decided; the implementation conforms)

- **Decision**: no header row is attached to CSV. The column order is fixed in §8.3, and a header is redundant. The reference implementation conforms to this decision

### 11.6 Error taxonomy migration (decided; resolved)

The OMVA Error Taxonomy Registry 0.1-draft is now the single source of truth for error categories and codes across the OMVA family. §9 of this specification has been rewritten into the two-part form required by Registry §6: (1) the list of codes probe references from the Registry, together with their occurrence conditions, and (2) the declaration of the codes probe newly defines in Registry 0.1 — namely file_not_found, io_error, unsupported_format, truncated, invalid_header, missing_required_box, and no_audio_frames. Decisions D1-D8 of the Registry do not change any probe code, category, or occurrence condition, and the reference implementation already conformed to these definitions prior to the Registry's drafting; consequently, no implementation change was required for this migration.

### 11.7 Input reading: regular-file requirement, bounded read, allocation failure (decided; resolved)

Plain `fs::read` leaves two failure modes undefined: given a FIFO with no writer, it blocks forever (violating the anti-hang requirement of §6-4), and if the backing allocation fails, the behavior is an unstructured process abort rather than a reportable error. Both are unacceptable for a probe that must always terminate and always report through the defined error categories of §9.

The decision is to check the file type from metadata obtained before reading, rejecting anything other than a regular file with io_error without reading it; to fix the read length from that same metadata so the read is bounded and bytes appended afterwards are ignored, with a short read treated as a read failure; and to use a fallible reservation for the input buffer so an allocation failure is reported as io_error instead of aborting the process. No timeout or cancellation facility is added to the probe contract: with the file type restricted to regular files and the read length fixed beforehand, the read is bounded by construction and cannot wait indefinitely, so §6-4 is satisfied without one.

### 11.8 Arithmetic precision and rounding ties (decided; resolved)

Previously, the byte-identity requirement of section 2.4 was not well-defined across independent implementations, because neither the arithmetic type used to evaluate the derivation formulas of sections 5.5, 6.5, and 7.3, nor the tie-breaking rule applied when formatting duration for display, was specified. This has been decided: all derivation formulas are evaluated in IEEE 754 binary64, with operations performed in the order each formula is written in this specification; and duration display (section 8.4) rounds ties to the even neighbor (round half to even), matching the reference implementation's `{:.6}` formatting behavior. The `bit_rate` and `avg_frame_rate` fields already had their own tie-breaking rule specified (round half away from zero) and are unchanged by this decision.

### 11.9 Sample rates that the entry cannot hold (decided; resolved)

- Until 2026-12-23, probe returned the 16.16 field of the entry for every rate, without any remark. For files at 96 kHz this was 48000 (written by ffmpeg 9.1) or 30464 (FDK AAC, FAAC), for FLAC at 192 kHz 48000, and for `mlpa` (Dolby TrueHD) 0 at 48 kHz and 1 at 96 kHz. decode compares its output with this value, and therefore refused AAC above 65535 Hz with verification_failed
- **Decision**: the rate is taken from the place where the file states it (§5.4). The field is not the value to report if the format says that it cannot hold it
- Basis
  - FLAC: "the native value from the METADATA_BLOCK_STREAMINFO header in the FLACSpecificBox MUST be read to determine the correct sample rate of the bitstream" (Encapsulation of FLAC in ISO Base Media File Format, version 0.0.4, §3.3.1; doc/isoflac.txt in the source of FLAC 1.4.3)
  - Apple Lossless: the structure ALACSpecificConfig in Apple's ALACAudioTypes.h
  - AAC: the AudioSpecificConfig of ISO/IEC 14496-3, read as in the decode specification §5.1
  - `srat` is the SamplingRateBox of ISO/IEC 14496-12, and `mlpa` is defined by Dolby. The text of neither was at hand. mp4box.js 2.6.0 reads `srat` in the same way; GPAC 2.2.1 and MediaInfo 24.01 read `mlpa` in the same way
- Verified: 344 files with AAC, FLAC, Apple Lossless, PCM, TrueHD, AC-3, E-AC-3, Opus, MP3 and DTS, 35 of them above 65535 Hz, written with ffmpeg 9.1 and 6.1.1, FDK AAC 2.0.2 and FAAC 1.30. For all of them sample_rate and channels are those of the signal, and ffprobe 9.1 reports the same. Before the correction, 36 were wrong. Other readers have the same problem: GPAC 2.2.1 reports 48000 for FLAC and Apple Lossless at 96 kHz, and MediaInfo 24.01 reports 48000 for PCM with `srat`
- Not verified: a file with HE-AAC was not at hand. The rules for SBR were checked with files whose AudioSpecificConfig was replaced by hand; ffprobe 9.1 reports the same rates for them
- Limitation: for a codec that is not listed in §5.4 and has no `srat`, a rate above 65535 Hz is still reported as the entry states it

### 11.10 Finding the object type in esds (corrected; resolved)

- Until 2026-12-23, the reference implementation did not read the descriptors in `esds`, but took the first byte 0x04 in it for the tag of the DecoderConfigDescriptor. ffmpeg writes the number of the track into the ES_ID, which comes earlier. For track 4, probe therefore took an MP3 track for AAC, and remux refused every file whose fourth track was AAC, with unsupported_combination and the objectTypeIndication 4. No fixture had four tracks
- decode and analyze did not find `esds` in the entries of QuickTime, and refused AAC in every MOV file with missing_decoder_config
- **Decision**: all components read the entry with the same code, `omva::sample_entry`. Before, there were six copies of the reader that had the errors of §11.4 and §11.9, and a second one for `esds`

## 12. Versioning policy

- The version of this specification is expressed as `major.minor` (this document is 0.2-draft)
- **Changes that raise the minor version**: additions of fields, additions of supported formats, additions of error codes, and other changes that do not break existing users
- **Changes that raise the major version**: changes to the meaning or definition of existing fields, deletion of fields, changes to the meaning of existing error codes, changes to the CSV column order
- Rather than changing the meaning of an existing field, prefer cutting a new field (so as not to silently break users' comparison code)
- State transitions: draft (being drafted, unpublished) → published (public; thereafter, it follows the change management above) → superseded (replaced by a new version). While it is a draft, it may change without notice, but the changes are left in the change history at the end of this document
- Correspondence with the version of the reference implementation: at publication, a correspondence table "specification (version) ⇔ corresponding version of the reference implementation" is attached to this document. If the reference implementation changes behavior ahead of the specification, that difference does not become "the specification" until it is recorded in this document in the form of §11

## 13. Open questions

- The license and governance of the specification document (a requirement of overall design §8: the rules for who can change it, and how. This cannot be decided by the wording of the document alone)
- The official location and operation of the conformance test suite (including the distribution form of the fixtures. §10 defines the verification method, but the location is an operational decision)
- ~~Whether to make the specification of the taxonomy as a whole (the error categories of the other components) a separate document, or an extension of this document~~ — Resolved by the drafting of the OMVA Error Taxonomy Registry (0.1-draft): the taxonomy as a whole is specified in that document; this specification only lists the codes it references from the Registry and declares the codes it newly defines there (§9)

## Change history

- 0.2-draft correction (2026-12-23): how the audio sample entry is read (§5.4). The offsets of the version 2 form were two bytes too high (§11.4). A sample rate that the entry cannot hold is now taken from the box that states it (§11.9). `esds` is looked up among the boxes of the entry, and its descriptors are read in their order (§11.10). In §10, files written by a third party and expected values known from the signal are now required, because the hand-made fixture had the same error as the specification, and ffprobe agreed with it by accident. The reference implementation was corrected on the same day, in all components.
- 0.2-draft correction (2026-12-08): specified that all derivation formulas in sections 5.5/6.5/7.3 are evaluated in IEEE 754 binary64 with operations in written order (section 2.4); specified that duration display rounding (section 8.4) uses round-half-to-even, matching the reference implementation; added section 11.8 recording this as a resolved decision.
- 0.2-draft correction (2026-12-08): §2.4 now requires the input to be a regular file (checked via metadata before reading, so a FIFO/device/socket/directory is rejected without reading), fixes the read length from that metadata (a short read is a failure), and requires the input buffer allocation to be fallible; §9's io_error row and the §10 conformance table were extended accordingly, and §11.7 records the decision. The reference implementation was updated to match on the same day.
- 0.2-draft correction (2026-12-08): Restructured §9 into the two-part form (referenced codes / newly defined codes) required by OMVA Error Taxonomy Registry 0.1 §6, replacing the "Reference (outside the scope of probe)" paragraph with a reference to the Registry. Resolved the §13 open issue "formalization of the entire taxonomy" as resolved by the drafting of the Registry. No code, category, or occurrence condition was changed, and no implementation change was required.
- 0.2-draft correction (2026-12-05): updated the status notes following the reference implementation's follow-up (the provisions themselves are unchanged). §11.1–§11.3 are now marked resolved, and the "not yet followed" notes in §1 / §5.3 / §5.5 / §8.3 / §10 were brought up to date. The reading of the version 2 layout was added to §5.4 as a provision, and §11.4 was rewritten as a record of the scope of verification. The cross-references in §1 (channels §8.2 / XML root element name §8.5) were also corrected to §5.5 / §8.3
- 0.2-draft correction (2026-12-05): added `sbtl` → subtitle to the mapping table in §5.3 (`sbtl` is the subtitle handler of ISO/IEC 14496-12; a correction of an omission in the table, matching the actual form of ffmpeg-generated mov_text tracks). The reference implementation followed on the same day (see the correction note in §11.1)
- 0.2-draft (2026-12-05): revision raising it to the level of a standard (based on the criterion of overall design §8, "a third party can implement from this document alone, and can judge whether it conforms").
  - Added: the definition of normative language (§1), enumeration of the occurrence conditions of usage errors (§2.2), the decision procedure written in a decidable form and the boundary conditions (§3), the general rules of box parsing (§5.1), the error propagation rules (§5.2), how to read each box (offsets, version interpretation, §5.4), field derivation defined by formulas (§5.5 / §6.5 / §7.3), the MP3 bitrate table and the frame header establishment conditions (§6.2 / §6.3), how to read Xing/LAME (§6.4), the chunk rules of WAV and the completion of the codec mapping table (§7), the details of the output grammar (escaping, quoting, numeric notation, §8.3 / §8.4), the occurrence conditions of errors defined in the language of the input (§9), the provision-to-test correspondence table (§10)
  - Decided: reporting of all tracks (§5.3, resolving the open question of the former §8.1), channels returns the declared value as-is (§5.5, resolving the open question of the former §8.2), the XML root element name is `omva` (§8.3), no header row is attached to CSV (§11.5). Some of these include points that the reference implementation does not yet follow (§11)
  - Corrections of errors in the old version (all cases where the description on the old specification side disagreed with the implementation): (1) for WAV, it stated that "non-PCM is invalid_header", but the implementation accepts non-PCM as well and returns a codec_name; (2) the definition of the format.bit_rate of MP3 was correct only for the Xing branch case, so it was redefined for each branch; (3) it gave an stsd entry count of 0 as an example of missing_required_box, but in the implementation it is not an error and continues with codec_name `unknown`; (4) the definition of the format.bit_rate of WAV was made precise, from "PCM data rate" to "effective byte rate × 8" (with a self-consistent PCM header, the two agree)
  - Additional record: the limitation of the version 2 form of audio sample entries (§11.4)
- 0.1-draft (2026-12-05): the first version. Drafted based on the actual behavior of the reference implementation probe v1.1
