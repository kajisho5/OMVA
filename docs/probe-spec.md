# OMVA probe Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA probe Contract Specification |
| Version | 0.14-draft (2027-01-02) |
| Status | **Draft, unpublished.** The first publication candidate for "OMVA as a standard" in §8 of the overall design v0.3 |
| Reference implementation | `omva::probe` in kajisho5/OMVA (Rust, zero external crates), used by the component probe and by the info section of analyze. What version 0.2 and its implementation got wrong, and the evidence for the changes, is recorded in §11 |
| Related specifications | The OMVA Movie Model and Stream-Copy Writer Specification (movie-model-spec.md, below "the movie model") defines how an MP4/MOV file is read. The OMVA Error Taxonomy Registry (error-taxonomy.md) defines the error codes |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF, the structure of MP4/MOV), the QuickTime File Format (Apple: sample entries, `pasp`, matrices), ISO/IEC 14496-1 / 14496-3 (`esds` and AudioSpecificConfig), ISO/IEC 11172-3 / 13818-3 (the frame structure and bitrate tables of MPEG audio), the RIFF/WAVE format (Microsoft, the WAVE Format specification) |

## 1. Positioning of this specification

- What OMVA publishes as a specification is the "component contract" (overall design §8). The probe contract is the promise of three things: **what it accepts (input), what it returns (output), and how it fails (errors)**. How it is implemented (the language, the internal processing steps themselves) is not part of the contract. However, this specification does define decision procedures and how fields are derived, to the extent necessary to guarantee that "the same input returns the same output".
- Claiming conformance: an implementation that conforms to a version of this specification may call itself "OMVA probe specification (version) conforming". How conformance is judged is defined in §10.
- The final authority for "correctness" is the primary standards and the definitions in this specification, not agreement with ffprobe output. Agreement checking is only a verification means for the migration period (overall design §8, "independence of semantics").
- Normative language: provisions written in this specification as "**must**" and "**must not**" are mandatory conditions for conformance. "**Is output**" and "**is omitted**" define the observable behavior of a conforming implementation. Passages written as "In the current reference implementation, ..." are informational and are not provisions.
- Decisions: §11 records what was decided and what was found to be wrong, with the evidence. Rules for which no text of a standard was at hand are marked "(behavior)": they follow what readers that do not derive from each other do.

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

If any of the following applies, the implementation must treat it as a usage error, return an error of the category `usage` (Registry §3.1) with the usage `probe [--format json|xml|csv] <file>` in `details`, and exit with exit code **2**. Nothing is written to standard output.

1. There is no positional argument, or there are two or more
2. The value of `--format` is not given as a following argument (it is at the end of the argument list)
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. There is an argument beginning with `-` that is neither `--format` nor `--format=` (therefore, a file name beginning with `-` cannot be specified)

### 2.3 Exit codes and output destinations

| Situation | Exit code | Standard output | Standard error |
|---|---|---|---|
| Success | 0 | The output of §8 | Writes nothing |
| Processing failure | 1 | Writes nothing | The structured error of §9 (one line of JSON) |
| Argument syntax error | 2 | Writes nothing | An error of the category `usage` as one line of JSON |

### 2.4 Determinism and environment independence

- For identical file contents, it must always return byte-for-byte identical output. The output must not contain file paths, times, or random numbers.
- **Arithmetic precision**: all derivation formulas of sections 5, 6 and 7 are evaluated in IEEE 754 binary64 (double precision), performing the operations in the order in which each formula is written in this specification; intermediate values are not rounded except where section 8.4 prescribes display rounding. Times of an MP4/MOV file are exact fractions (§4.3 of the movie model) that are converted once. This, together with the tie-breaking rules of section 8.4, is what makes the byte-identical-output requirement of this section well-defined across independent implementations.
- The only function in these formulas whose result IEEE 754 does not fix is the angle of §5.7. Its error must be so small that it does not change the three decimals that are written, and an implementation must not take it from the system, because the last digits then differ between systems.
- Standard output, standard error, and the exit code must not depend on the operating system, environment variables, the current directory, or the state of the network. Only what an error message quotes from the operating system may differ. It must not launch external processes.
- The input must be a regular file. Before opening it, the implementation obtains the file's metadata and checks its file type; if the path does not name a regular file (a FIFO, device file, socket, directory, etc.), it returns io_error (§9) without opening the file.
- The length of the file is taken once, when it is opened. Bytes that are appended later are not part of the input. If a byte within this length cannot be read (for example because the file shrank), this is a read failure and becomes an io_error of §9. So does a failed allocation of memory for the input.
- This contract provides no timeout or cancellation facility for the input read. The anti-hang requirement of the overall design (§6-4) is met for this step because the number of bytes to read is fixed before any byte is read, and because the read never waits on a FIFO or other special file.
- In the current reference implementation, the memory needed does not grow with the media data: of an MP4/MOV file only the boxes that describe the media are read, of a WAV file only the headers of its chunks, and MPEG audio is read in blocks.

## 3. Format decision procedure

The format is decided by the content of the file alone, never by its name. The steps are applied **in this order**; the first one that matches decides.

1. **WAV**: the file has at least 12 bytes, bytes 0–3 are `RIFF`, `RF64` or `BW64`, and bytes 8–11 are `WAVE`. It is read by §7, unless it has ADPCM (step 8)
2. **ISO BMFF**: one of the first eight boxes has a known type, by the rule of the movie model (§3.1-2 there). It is read by §5
3. **Matroska and WebM**: the file begins with an EBML header that states one of these two types. It is read by the Matroska specification (matroska-spec.md), and §5 applies to the movie that results
4. **MPEG transport streams**: 47 stands at five positions with a distance of 188, 192 or 204 bytes, the first of them at offset 0 (188, 204) or 4 (192). The file is read by mpegts-spec.md, and §5 applies to the movie that results
5. **FLAC**: the file begins with `fLaC`, possibly behind tags (§6.1). It is read by flac-spec.md, and §5 applies to the movie that results
6. **Files of frames**: three frames of AC-3, E-AC-3 or AAC with ADTS headers follow each other from the start of the file, possibly behind tags (§6.1). It is read by ac3-spec.md §3, and §5 applies to the movie that results
7. **Pictures**: the file begins with FF D8 FF (JPEG), 89 50 4E 47 0D 0A 1A 0A (PNG, also animated), "GIF8" (GIF), "RIFF" with "WEBP" at offset 8 (WebP), the signature of JP2 followed by `ftyp` with the brand `jp2 `, or FF 4F FF 51 (JPEG 2000), or it is one of the 20 formats of image-spec.md §3.2. It is read by image-spec.md §3, and §5 applies to the movie that results
8. **Other containers and streams without one**: the file begins like an AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF or AU file (containers-spec.md §3), or it is WAV or CAF with ADPCM (§11 there), IVF, YUV4MPEG2, or a stream of H.264, H.265, H.266, MPEG-1, MPEG-2, AV1 or H.261 (§9 there). §5 applies to the movie that results. A stream that does not state its pictures per second is unsupported_format / missing_frame_rate
9. **Other formats**: the file has one of the signatures below. The result is unsupported_format, and the error **must** name the format (`details.format`, §9). If tags (§6.1) are at the start of the file, the signature is looked for behind them, because AAC files can have such tags as well
10. **MPEG audio**: the search of §6.6 finds a stream. It is read by §6. If this stream consists of a tag frame (§6.4) and nothing else, the result is no_audio_frames
11. **Otherwise** the result is no_audio_frames if the file starts with `ID3`, and unsupported_format if it does not

| `details.format` | Signature (hexadecimal unless in quotes; at offset 0 unless stated) |
|---|---|
| `avi` | "RIFF", and "AVI " at offset 8 |
| `rifx` | "RIFX" |
| `wave64` | "riff" 2E 91 CF 11 |
| `flv` | "FLV" 01 |
| `mpegts` | That of step 4, behind a tag |
| `mpegps` | 00 00 01 BA |
| `mxf` | 06 0E 2B 34 02 05 01 01 0D 01 02 |
| `asf` (also WMV, WMA) | 30 26 B2 75 8E 66 CF 11 |
| `ogg` | "OggS" |
| `adts` (AAC) | three frames that follow each other: 12 bits FFF, layer 0, and a frame length (13 bits from bit 30) of at least 7 that leads to the next one |
| `ac3` (also E-AC-3) | 0B 77 |
| `dts` | 7F FE 80 01 |
| `aiff` | "FORM", and "AIFF" or "AIFC" at offset 8 |
| `caf` | "caff" |
| `au` | ".snd" |
| `wavpack` | "wvpk" |
| `tiff` | 49 49 2A 00, or 4D 4D 00 2A |
| `pdf` | "%PDF" |
| `zip` | "PK" 03 04 |
| `gzip` | 1F 8B 08 |
| `tar` | "ustar" at offset 257 |

- Step 8 is there because MPEG audio has no signature of its own and because other formats can contain it: a ZIP, tar or AVI file can hold long runs of MPEG audio frames
- A still image in ISO BMFF (HEIF, AVIF) matches step 2. It has no `moov`, and the movie model makes it unsupported_format as well (§3.1-3 there)
- **A 0-byte file** matches no step and becomes unsupported_format. **Exactly 3 bytes, `ID3`** become no_audio_frames

## 4. (Reserved)

This section is reserved. §5 (ISO BMFF), §6 (MPEG audio) and §7 (WAV) have the rules of their formats. Every other format that §3 reads becomes a movie by a specification of its own, to which §5 applies.

## 5. Provisions for ISO BMFF (MP4 / MOV / M4A, etc.)

### 5.1 Reading the file

The file is read as the movie model states: its boxes (§3.1 there), its tracks (§3.2), its samples, whether sample tables or movie fragments describe them (§3.3 and §3.4), and the timeline on which they are played (§4). All components read a file by these rules. What probe reports is therefore what the other components work with.

### 5.2 Errors

An error of the movie model is the result of probe (§9). probe does not leave out a field because a box could not be read, and does not skip a track. Fields are left out only where §5.4 to §5.7 say so.

### 5.3 Track selection

- All `trak` directly under `moov` are reported in order of appearance. codec_type is determined from the handler type by the following table:

| Handler | codec_type |
|---|---|
| `vide` | video |
| `soun` | audio |
| `text` | subtitle |
| `subt` | subtitle |
| `sbtl` | subtitle |
| Anything else | data |

- A file whose `moov` has no `trak` is a success, and streams is an empty array

### 5.4 The sample entry

The fields codec_name, width, height, display_width, display_height, sample_rate and channels are taken from **one** sample entry of `stsd`: the one that the first sample of the track uses, or the first one if the track has no samples. If the samples of a track use several entries, the values can be different for later samples; `sample_entries` states how many are used.

All offsets are byte counts from the start of the entry. All multi-byte integers are big-endian.

- **Video**: the width (u16) is at offset 32, and the height (u16) at offset 34. They count the pixels that are stored. The boxes of the entry begin at offset 86. If 36 bytes do not fit, the dimensions are omitted
- **Audio**: the interpretation branches on the version field (u16) at offset 16
  - Version **2** (QuickTime): sample_rate is the integer part of the big-endian Float64 at offset 40, and channels is the u32 at offset 48. If 52 bytes do not fit, or if the Float64 is not greater than 0 or is greater than 4294967295, neither can be read (they are omitted). Basis: §11.4
  - Any other version (including 0 and 1): channels is the u16 at offset 24, and sample_rate is the integer part (the upper 16 bits) of the 16.16 fixed-point u32 at offset 32, unless a box of the entry states them (below). If the fourcc of the entry is `mlpa`, all 32 bits are the integer. If 36 bytes do not fit, neither can be read (they are omitted)
- **Boxes of the audio sample entry**: they begin at offset 36 from the start of the entry, but in the entries of QuickTime at offset 52 if the version is 1 (four more fields of 4 bytes), and at the offset that the u32 at offset 36 states if the version is 2. An entry of version 1 is one of QuickTime if the version of `stsd` (byte 0 of its content) is 0. A box that is not found there is looked up in the content of the box `wave`, where QuickTime puts what the decoder needs. The box rules of the movie model (§3.1-1 there) apply. If they produce an error, the entry has no boxes
- **sample_rate stated by a box**: the 16.16 field ends at 65535 Hz. For a higher rate, files hold a fraction of it there (48000 for 96000) or its lower 16 bits (30464), and state the rate itself in a box. For entries other than version 2, the first of the following values that can be read and is not 0 therefore takes the place of the field. Basis: §11.9
  1. `srat`: the u32 at offset 4 of the content
  2. If the fourcc of the entry is `fLaC`: in the content of `dfLa`, the upper 20 bits of the u32 at offset 18, provided that the first metadata block is STREAMINFO (the lower 7 bits of the byte at offset 4 are 0)
  3. If the fourcc is `alac`: in the content of the box `alac`, the u32 at offset 24
  4. If the fourcc is `mp4a` and the objectTypeIndication (below) is 0x40: the rate of the output that the AudioSpecificConfig states. If it signals SBR, this is the rate of extensionSamplingFrequencyIndex. SBR is signalled by an audioObjectType of 5 or 29, or, for audioObjectType 2 with a channelConfiguration other than 0, by syncExtensionType 0x2B7, audioObjectType 5 and sbrPresentFlag 1 directly behind the GASpecificConfig. If it does not signal SBR, this is the rate of samplingFrequencyIndex, but only if it is greater than 65535: HE-AAC does not have to signal SBR, and the AudioSpecificConfig then states half of the output rate, while the field can hold the output rate
- **channels stated by a box**: the field of the entry is a copy, and a decoder follows its configuration. Where the configuration states the number of channels, it is therefore the number to report, in entries of every version. Basis: §11.2

| Entry | Number of channels |
|---|---|
| `mp4a` with objectTypeIndication 0x40, 0x66, 0x67 or 0x68 | From the channelConfiguration of the AudioSpecificConfig: 1 to 6 state themselves, 7 is 8 channels, 11 is 7, 12 and 14 are 8. For 0 it is the sum over the elements of the program_config_element: 1 for a single channel element, 2 for a channel pair element, 1 for an LFE element. Other values state nothing. One channel with audioObjectType 29 (parametric stereo) is 2 |
| `ac-3` | From `dac3`: acmod (3 bits from bit 10 of the content) 0 to 7 is 2, 1, 2, 3, 3, 4, 4, 5 channels, and lfeon (the next bit) adds 1 |
| `ec-3` | From `dec3`: acmod and lfeon of the first independent substream in the same way (from bit 28 and at bit 31), plus the channels of its dependent substreams: if num_dep_sub (4 bits from bit 35) is not 0, chan_loc (9 bits from bit 39) names them, and its bits from the lowest to the highest stand for 2, 2, 1, 1, 2, 2, 2, 1 and 1 channels |
| `Opus` | From `dOps`: the byte at offset 1 |
| `fLaC` | From `dfLa`: the 3 bits behind the sample rate, plus 1 |
| `alac` | From the box `alac`: the byte at offset 13 |
| All others | The field of the entry |

- **MPEG audio**: for the entries that §5.6 names by the frame header of the first sample, sample_rate and channels are those of this header (§6.2), if there is one
- **`esds`**: the objectTypeIndication is the first byte of the DecoderConfigDescriptor (tag 0x04) in the ES_Descriptor (tag 0x03), behind the ES_ID, the flags and the fields that the flags announce. The descriptors begin at offset 4 of the content of `esds`. The AudioSpecificConfig is the content of the DecoderSpecificInfo (tag 0x05) in the DecoderConfigDescriptor. Basis: §11.10

### 5.5 Field derivation

Notation, for each track: `count` is the number of its samples, `bytes` the sum of their sizes, `ticks` the sum of their durations, and `timescale` the timescale of `mdhd`, in whose units they count. Its *pieces* are the parts of the media that the movie plays (movie model §4.1). Times count from the point at which the playback of the file begins (movie model §4.2). Rounding follows the rules of §8.4.

- **stream.duration**: the sum of the lengths of the pieces, that is, how long the track plays. If it plays nothing, the field is omitted. It is 0 if the track shows nothing but a last picture without a duration (movie model §4.1)
- **stream.start_time**: the time at which the first piece begins. It is greater than 0 if the track starts later than the file. If the track plays nothing, the field is omitted
- **avg_frame_rate** (video only): count × timescale / ticks. It is omitted if ticks is 0
- **stream.bit_rate**: round((bytes × 8) × timescale / ticks), where bytes × 8 is an exact integer. It is omitted if ticks is 0
- **stream.sample_entries**: the number of different sample entries that the samples of the track use
- **codec_name**: §5.6. **width, height, display_width, display_height, rotation, mirrored** (video only): §5.7. **channels, sample_rate** (audio only): §5.4
- **format.duration**: the time at which the last piece of all tracks ends. It is omitted if no track plays anything. The durations that `mvhd`, `tkhd` and `mdhd` state are not used: they are copies, and can be wrong
- **format.start_time**: the start time of the recording (movie model §4.2). It is 0 except in fragments of a live recording
- **format.bit_rate**: if format.duration is present and greater than 0, round(file size × 8 / format.duration). Otherwise, it is omitted
- **format.unrecognized_bytes**: the number of bytes behind the last box (at most 7; movie model §3.1-1). In a Matroska file, those of the incomplete end of a recording. In a transport stream, those behind the last whole packet
- **format.format_name**: the string `mov,mp4,m4a,3gp,3g2,mj2`, or `matroska,webm`
- **format.size**: the number of bytes of the file

### 5.6 Codec names

For video, audio and subtitle tracks alike, the name follows from the fourcc of the sample entry. A fourcc that is in none of the tables below is its own name: its bytes are read as ISO/IEC 8859-1, control characters are replaced with the replacement character (U+FFFD), leading and trailing whitespace is removed, and the result is lowercased. Encrypted tracks therefore keep the names `encv` and `enca`.

| Entry (video) | codec_name |
|---|---|
| `avc1`, `avc2`, `avc3`, `avc4`, `dva1`, `dvav` | `h264` |
| `hvc1`, `hev1`, `dvh1`, `dvhe` | `hevc` |
| `vvc1`, `vvi1` | `vvc` |
| `av01`, `dav1` | `av1` |
| `vp08` | `vp8` |
| `vp09` | `vp9` |
| `apch`, `apcn`, `apcs`, `apco`, `ap4h`, `ap4x` | `prores` |
| `AVdn`, `AVdh` | `dnxhd` (behavior, §11.14) |
| `m1v `, `m2v1` | `mpeg1video`, `mpeg2video` (behavior, §11.14) |
| `s263`, `h263`, `H263` | `h263` |
| `jpeg`, `mjpa` | `mjpeg` |
| `png ` | `png` |
| `FFV1` | `ffv1` |
| `2vuy`, `yuvs`, `yuv2`, `raw ` and the other entries of uncompressed pictures (containers-spec.md §10) | `rawvideo`. `v210`, `v308`, `v408`, `v410`, `r210` and `R10k` have their own name, `r10k` in lower case |
| `Hap1`, `Hap5`, `HapY`, `HapM` and others of Hap | `hap` |
| `h261` | `h261` |
| `mjp2` | `jpeg2000` |
| `mp4v` | By the objectTypeIndication: 0x20 `mpeg4`, 0x21 `h264`, 0x23 `hevc`, 0x60 to 0x65 `mpeg2video`, 0x6A `mpeg1video`, 0x6C `mjpeg`, 0x6D `png`, 0x6E `jpeg2000`, 0xA3 `vc1`, 0xA4 `dirac`, 0xB1 `vp9`. For another value xx it is `mp4v.xx` (hexadecimal, lowercase). Without `esds` it is `mpeg4` |

| Entry (audio) | codec_name |
|---|---|
| `mp4a` | By the objectTypeIndication, see below |
| `.mp3` | MPEG audio, as for objectTypeIndication 0x6B below. If the first sample has no frame header, it is `mp3` |
| `ms` and two more bytes, of which the first is neither a letter nor a digit | The name that §7.3 gives to the audio_format in the two bytes (big-endian). 0x0055 is MPEG audio, as for `.mp3` |
| `ima4` | `adpcm_ima_qt` |
| `samr`, `sawb` | `amr_nb`, `amr_wb` |
| `ac-3`, `ec-3`, `ac-4` | `ac3`, `eac3`, `ac4` |
| `dtsc`, `dtsh`, `dtsl`, `dtse` | `dts` |
| `mlpa` | `truehd` |
| `ulaw`, `alaw` | `mulaw`, `alaw` (the names of §7.3) |
| `raw ` with 8 bits; `NONE` and 00 00 00 00 with 8 bits | `pcm_u8` |
| `sowt`, `twos` with 8 bits | `pcm_s8` |
| `sowt` with 16 bits | `pcm_s16le` |
| `twos` with 16 bits; `NONE` and 00 00 00 00 with 16 bits | `pcm_s16be` |
| `in24`, `in32`, `fl32`, `fl64` | `pcm_s24be`, `pcm_s32be`, `pcm_f32be`, `pcm_f64be`; with `le` instead of `be` if the entry has a box `enda` whose content is 00 01 |
| `lpcm` in an entry of version 2 | By the u32 at offset 56 (bits per channel) and the flags in the u32 at offset 60: `pcm_`, then `f` if the flag 1 is set, else `s` if the flag 4 is set, else `u`, then the bits, then `be` if the flag 2 is set, else `le`. Without the last part if there are 8 bits |
| `ipcm`, `fpcm` | By the content of `pcmC`: `pcm_s` or `pcm_f`, then the byte at offset 5 (bits), then `le` if bit 0 of the byte at offset 4 is set, else `be` |

An entry of PCM whose number of bits is not named here, or whose box is missing, is its own name.

The objectTypeIndication of `mp4a`:

| Value | codec_name |
|---|---|
| 0x40 | By the audioObjectType of the AudioSpecificConfig: 1 to 6, 17, 19, 20, 23, 29, 39 and 42 are `aac`; 32, 33 and 34 are `mp1`, `mp2` and `mp3`; for another number n it is `mp4a.40.n` (decimal). Without an AudioSpecificConfig it is `aac` |
| 0x66, 0x67, 0x68 | `aac` |
| 0x69, 0x6B | MPEG audio; the value does not state the layer. It is `mp1`, `mp2` or `mp3` by the frame header (§6.2) at the start of the first sample. If there is none, it is `mp4a.69` or `mp4a.6b` |
| 0xA5, 0xA6 | `ac3`, `eac3` |
| 0xA9, 0xAA, 0xAB, 0xAC | `dts` |
| 0xAD | `opus` |
| Another value xx | `mp4a.xx` (hexadecimal, lowercase) |
| No `esds` | `mp4a` |

Basis: the tables of the registration authority for MP4 ([sample entries](https://github.com/mp4ra/mp4ra.github.io/blob/main/data/sample-entries.csv), [sample entries of QuickTime](https://github.com/mp4ra/mp4ra.github.io/blob/main/data/sample-entries-qt.csv), [object types](https://github.com/mp4ra/mp4ra.github.io/blob/main/data/oti.csv), read on 2026-12-23), and Apple's list of [sound formats](https://developer.apple.com/documentation/quicktime-file-format/sound_sample_descriptions).

### 5.7 The picture as it is shown

`width` and `height` count the pixels that are stored. A pixel does not have to be a square, and the picture can have to be turned before it is shown. The following fields state this. They are output for every video track, except where it is said otherwise.

1. **Shape of a pixel** (its width divided by its height): if the entry has a box `pasp` whose two values (u32 at offsets 0 and 4 of the content) are not 0, the first divided by the second. Otherwise, if the width and the height in `tkhd` are both greater than 0, width in `tkhd` / height in `tkhd` × height / width. Otherwise 1. (behavior: ffprobe 9.1, MediaInfo and GStreamer agree in all combinations of the two)
2. **Matrix**: the product of the matrix in `tkhd` and the one in `mvhd`, in this order, with the rows (a, b, u), (c, d, v), (x, y, w). The matrix of `mvhd` applies to all tracks ([Apple, Matrices](https://developer.apple.com/documentation/quicktime-file-format/matrices))
3. **mirrored**: `true` if a × d − b × c is less than 0. The picture then has to be mirrored left to right, before it is turned
4. **rotation**: the angle in degrees by which the picture has to be turned clockwise, 0 ≤ rotation < 360: atan2(b, a), or atan2(−b, −a) if mirrored is `true`
5. If the matrix is none that turns, mirrors, scales or moves the picture (u or v is not 0, or a × d − b × c is 0, or the rows (a, b) and (c, d) are not at a right angle, that is, |a × c + b × d| is greater than a thousandth of the product of their lengths), rotation and mirrored are omitted, and it is not used in step 6
6. **display_width, display_height**: the size of the picture in square pixels, as it is shown. The width is width × shape of a pixel × (length of (a, b) / length of (c, d)), rounded to an integer and at least 1. The height is height. If rotation, rounded to an integer, is 90 or 270, the two change places. They are omitted if width or height is 0

- The number of rows stays, so an interlaced or progressive picture keeps every line that it has. How large a track is drawn next to other tracks (a matrix that scales both directions, a `tkhd` with half the size) is not part of these fields
- The clean aperture (`clap`) is not used

## 6. Provisions for MPEG audio (MP3, MP2, MP1)

### 6.1 Tags

Tags are not part of the audio. They are recognized

- at the start of the file, one behind the other, and between the frames where §6.6 says so: every tag that can be recognized from its start, that is, ID3v2, ID3v1, and APE with a header
- at the end of the file, one in front of the other: every tag that can be recognized from its end, that is, ID3v1, APE, and ID3v2 with a footer

| Tag | How it is recognized and how long it is |
|---|---|
| ID3v2 | A header of 10 bytes: `ID3`, two bytes of version below 0xFF, one byte of flags, and the size in four bytes below 0x80, whose lower 7 bits form a number of 28 bits. The tag is 10 bytes longer than this number, and 20 bytes if the flag 0x10 is set: a footer with the same fields then follows, which begins with `3DI` |
| ID3v1 | 128 bytes that begin with `TAG` |
| APE | A footer of 32 bytes at its end, and in APEv2 usually an equal header at its start: `APETAGEX`, then the version, the size, the number of items and the flags as little-endian u32. The size counts the items and the footer. The header adds 32 bytes; the flag bit 31 states that there is one, and the flag bit 29 that these 32 bytes are the header |

A tag that would reach beyond the file is none.

### 6.2 Frame header establishment conditions

A frame header is 4 consecutive bytes, and it is established when it satisfies **all** of the following conditions.

1. Byte 0 is 0xFF, and the upper 3 bits of byte 1 are all 1 (the sync word)
2. The version bits (bits 3–4 of byte 1) are not `01`. `11` = MPEG1, `10` = MPEG2, `00` = MPEG2.5
3. The layer bits (bits 1–2 of byte 1) are not `00`. `11` = Layer I, `10` = Layer II, `01` = Layer III
4. The bitrate index (the upper 4 bits of byte 2) is neither 0 (free format) nor 15
5. The sample rate index (bits 2–3 of byte 2) is not 3

Values determined from an established header:

- **Bitrate**: the table in §6.3 (the unit is kbps; the output is the value multiplied by 1000, in bit/s)
- **Sample rate**: MPEG1 is {44100, 48000, 32000}, MPEG2 is {22050, 24000, 16000}, MPEG2.5 is {11025, 12000, 8000} (in the order of indices 0, 1, 2)
- **channels**: 1 when the channel mode (the upper 2 bits of byte 3) is `11` (single channel); 2 otherwise
- **Samples per frame** (below `spf`): Layer I is 384, Layer II is 1152, Layer III is 1152 for MPEG1 and 576 otherwise
- **codec_name**: Layer I is `mp1`, Layer II is `mp2`, Layer III is `mp3`
- **Length of the frame in bytes**, header included: Layer I is floor(12 × bitrate / sample rate + padding) × 4, Layer II is floor(144 × bitrate / sample rate) + padding, and Layer III the same with 72 instead of 144 for MPEG2 and MPEG2.5. padding is bit 1 of byte 2
- Two headers **match** if version, layer, sample rate and channels are the same. The bitrate can differ from frame to frame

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

The first frame of a stream can hold data about the stream instead of audio. Such a **tag frame** is not counted. There are two kinds, both of them only in Layer III.

- **Xing or Info**: the first 4 bytes behind the side information are `Xing` or `Info`. The side information begins 4 bytes behind the start of the frame and is, for MPEG1, 17 bytes when channels is 1 and 32 bytes when it is 2. For MPEG2/2.5, it is 9 bytes when channels is 1 and 17 bytes when it is 2. The position is the same in frames with a CRC (bit 0 of byte 1 is 0): encoders do not count its 2 bytes (§11.12)
  - The u32 at offset 4 of the tag is the flags. If bit 0x1 is set, the number of frames without the tag frame (u32, below `stated`) follows, where 0 states nothing; if 0x2, a number of bytes (u32); if 0x4, a table (100 bytes); if 0x8, a quality indicator (4 bytes), in this order
  - Behind these fields, 9 bytes name the encoder. If they begin with `LAME`, `Lavf` or `Lavc`, the 3 bytes at offset 21 from the start of this name are the delay and the padding, in samples: delay = (b21 << 4) | (b22 >> 4), padding = ((b22 & 0xF) << 8) | b23. They must lie within the frame
- **VBRI**: the 4 bytes at offset 36 of the frame are `VBRI`. Its numbers are not used (behavior: ffmpeg 9.1 does not play this frame; mpg123 plays it as silence)

### 6.5 Field derivation

The streams of MPEG audio always has exactly one element (index 0, and codec_type is audio). codec_name, sample_rate, and channels are those of its first frame (§6.2). `frames` is the number of counted frames, and `frame_bytes` the sum of their lengths (§6.6).

- **Number of samples** (below `samples`):
  - without delay and padding: frames × spf
  - with them: a decoder begins delay + 529 samples into its output and ends padding − 529 samples before the end of the frames that the tag frame counts, but not behind the last of them that is there. 529 samples is how far the output of a decoder lags behind. With counted = stated, or frames if the tag frame states no number, and last = min(counted, frames) × spf, the first sample is start = min(delay + 529, last), and the end is end = min(max(counted × spf + 529 − padding, start), last)
  - if frames is greater than counted, another file was appended. The padding then lies between the two files, and all samples of the further frames are played, too (behavior: mpg123)
  - samples is therefore end − start + frames × spf − last
- **duration** (of the stream and of the format): samples / sample rate. **start_time** (of both): 0
- **stream.bit_rate**: the bitrate of the frames, if it is the same for all. Otherwise round(frame_bytes × 8 / (frames × spf / sample rate))
- **format.bit_rate**: if duration is greater than 0, round(file size × 8 / duration). Otherwise, it is omitted
- **format.unrecognized_bytes**: the bytes that §6.6 counts as unrecognized
- **format.missing_frames**: if the tag frame states a number of frames, stated − frames, but not less than 0. Otherwise, it is omitted. A value above 0 means that the file has been cut, or that the tag is from a longer version of it
- **format.format_name**: always `mp3` (it does not change even for Layer I/II files). **format.size**: the number of bytes of the file

### 6.6 Finding and counting the frames

The *audio data* is what lies between the tags at the start and the tags at the end of the file (§6.1). A *chain* is a row of frames: each starts where the one before ends, and its header matches that of the first one. The last one can be incomplete if the audio data ends within it. A chain is *reliable* if it has at least three frames, or if it reaches the end of the audio data and has at least two complete frames. At the first byte of the audio data one complete frame is enough for this second condition.

1. The stream starts at the first position within the first 65536 bytes of the audio data at which a reliable chain starts. If there is none, the file is not MPEG audio
2. If the first frame is a tag frame (§6.4), it is not counted
3. From there on, frame follows frame. A frame is counted if it is complete and its header matches that of the first frame
4. Where no such frame follows, a tag that starts there is skipped. Otherwise the search continues at the next byte. It ends at the next reliable chain, or at a tag behind which the audio data ends or another tag or a reliable chain follows
5. A reliable chain whose header does not match that of the first frame is **another stream**. Its frames, and all that match the header of the last such chain and follow a frame or tag directly, are passed over and not counted as frames
6. **Unrecognized** are the bytes of other streams, and those that are neither in a frame nor in a tag. A stretch of zero bytes only, between two frames or tags or at either end, is padding and is not counted
7. If more than half of the bytes of the audio data are neither in a frame, of whatever stream, nor in a tag nor padding, the file is not MPEG audio

- What was appended with another sample rate or another number of channels is therefore not part of the stream, and is stated as unrecognized. So are an incomplete last frame and everything that a download or an editor has left between the frames
- Three frames in a row occur by chance about once in 3 × 10¹⁴ bytes of random data. A single header occurs about once in 5,500 bytes
- Free format (bitrate index 0) is not supported. A file with such frames is unsupported_format

## 7. Provisions for WAV

### 7.1 Chunk scanning

- Chunks are scanned from offset 12. Each chunk consists of "ID (4 bytes) + size (4 bytes, **little-endian**) + content". If the size of the content is odd, a byte of padding follows it. The size in bytes 4–7 of the file (below, the RIFF size) is used only to recognize sizes that are not known
- **Long files.** In a file that starts with `RF64` or `BW64`, the chunk `ds64` states the RIFF size (u64, little-endian, at offset 0 of its content) and the size of `data` (u64 at offset 8). They take the place of bytes 4–7 and of a size of `data` of 0xFFFFFFFF. If there is no `ds64` in front of such a `data`, the result is missing_required_box
- **Sizes that are not known.** A program that writes to a pipe, or that is stopped, cannot state the sizes. If the size of `data` and the RIFF size are both 0, or if the size of `data` is 0xFFFFFFFF in a file that starts with `RIFF`, the content of `data` reaches to the end of the file (behavior: ffprobe 9.1, and MediaInfo for `RIFF`)
- The scan ends in front of the first 8 bytes that are no chunk: fewer than 8 bytes are left, or the content would end behind the end of the file. But a `data` chunk that would end there is a truncated error, with the stated and the present number of bytes in `details` (§9), and so is a `fmt ` chunk
- The order of the chunks is free. A second `fmt ` or a second `data` chunk is an invalid_header error: which of the two is meant is unknown (ffprobe 9.1 and SoX take the first `data`, OMVA took the last)
- If there is no `fmt ` chunk, the result is missing_required_box, and likewise if there is no `data` chunk. If both are missing, the `fmt ` chunk is reported

### 7.2 The fmt chunk

- If the content is less than 16 bytes, a truncated error results
- Fields (all little-endian): audio_format (u16, offset 0), channels (u16, 2), sample_rate (u32, 4), byte_rate (u32, 8), block_align (u16, 12), bits_per_sample (u16, 14)
- If audio_format is 0xFFFE (WAVE_FORMAT_EXTENSIBLE) and the content is at least 40 bytes, the u16 at offset 24 is taken as the subformat, and if the 14 bytes at offsets 26–39 match the tail of the KSDATAFORMAT GUID (`00 00 00 00 10 00 80 00 00 AA 00 38 9B 71`), audio_format is replaced with the subformat. If they do not match, it remains 0xFFFE
- **What must hold**: channels and sample_rate are not 0. For the formats 1 (PCM), 3 (IEEE float), 6 (A-law) and 7 (µ-law), whose frames all have the same size, bits_per_sample is not 0 and block_align is channels × ceil(bits_per_sample / 8). Otherwise the result is invalid_header. Microsoft defines block_align in this way for [PCM and WAVE_FORMAT_EXTENSIBLE](https://learn.microsoft.com/en-us/windows/win32/api/mmeapi/ns-mmeapi-waveformatex)

### 7.3 Field derivation

streams always has exactly one element (index 0, and codec_type is audio). `data_bytes` is the size of the content of `data`.

- **Number of samples per channel**: for the formats 1, 3, 6 and 7, floor(data_bytes / block_align). For all others, the u32 at offset 0 of the chunk `fact`, if there is one with at least 4 bytes and the value is neither 0 nor 0xFFFFFFFF
- **duration** (of the stream and of the format): number of samples / sample_rate. If it is not known, data_bytes / byte_rate. If byte_rate is 0 as well, it is omitted. byte_rate is a statement about the average and is used for nothing else. **start_time** (of both): 0
- **codec_name**: by the following mapping table. The width of a sample is ceil(bits_per_sample / 8) bytes, so 20 bits are stored in 24

| audio_format | Width of a sample | codec_name |
|---|---|---|
| 1 (PCM) | 1, 2, 3, 4, 8 bytes | `pcm_u8`, `pcm_s16le`, `pcm_s24le`, `pcm_s32le`, `pcm_s64le` |
| 3 (IEEE float) | 4, 8 bytes | `pcm_f32le`, `pcm_f64le` |
| 6 | Any | `alaw` |
| 7 | Any | `mulaw` |
| 2, 0x11 | Any | `adpcm_ms`, `adpcm_ima_wav` |
| 0x50, 0x55 | Any | `mp2`, `mp3` |
| 0xFF | Any | `aac` |
| 0x2000, 0x2001 | Any | `ac3`, `dts` |
| Anything else | Any | The value of audio_format as `0x` and four hexadecimal digits (lowercase) |

- **stream.bit_rate**: for the formats 1, 3, 6 and 7, block_align × 8 × sample_rate. For all others, round(data_bytes × 8 / duration) if duration is present and greater than 0; otherwise, it is omitted
- **format.bit_rate**: if duration is present and greater than 0, round(file size × 8 / duration). Otherwise, it is omitted
- **sample_rate / channels**: the values of `fmt `
- **format.unrecognized_bytes**: the bytes behind the last chunk, and, for the formats 1, 3, 6 and 7, those of an incomplete last frame (data_bytes modulo block_align)
- **format.format_name**: always `wav`. **format.size**: the number of bytes of the file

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
| streams[].codec_name | String | - | Always | §5.6 / §6.2 / §7.3 |
| streams[].codec_type | String | - | Always | `video`, `audio`, `subtitle` or `data` (§5.3); `audio` for MPEG audio and WAV |
| streams[].width | Integer (0 or greater) | px | Video only, and if the entry can be read | The pixels that are stored (§5.4) |
| streams[].height | Integer (0 or greater) | px | As for width | §5.4 |
| streams[].avg_frame_rate | Number (greater than 0) | fps | Video only, and by §5.5 | §5.5. The notation is §8.4 |
| streams[].sample_rate | Integer (greater than 0; 0 if an MP4/MOV file states it) | Hz | Audio only, and if the entry can be read | §5.4 / §6.2 / §7.3 |
| streams[].channels | Integer (greater than 0; 0 if an MP4/MOV file states it) | ch | As for sample_rate | §5.4 / §6.2 / §7.3 |
| streams[].bit_rate | Integer (0 or greater) | bit/s | By §5.5 / §7.3; always for MPEG audio | A rounded integer (§8.4) |
| streams[].duration | Number (0 or greater) | seconds | By §5.5 / §7.3; always for MPEG audio | How long the stream plays. The notation is §8.4 |
| streams[].start_time | Number (0 or greater) | seconds | As for duration | When the stream starts to play, counted from the start of the playback |
| streams[].display_width | Integer (greater than 0) | px | Video only, and by §5.7 | The picture as it is shown, in square pixels (§5.7) |
| streams[].display_height | Integer (greater than 0) | px | As for display_width | §5.7 |
| streams[].rotation | Number (0 or greater, below 360) | degrees | Video only, and by §5.7 | The angle by which the picture has to be turned clockwise (§5.7) |
| streams[].mirrored | `true` or `false` | - | As for rotation | Whether the picture has to be mirrored left to right before it is turned (§5.7) |
| streams[].sample_entries | Integer (0 or greater) | - | MP4/MOV only | How many sample entries the samples use. If there is more than one, codec_name, the sizes, sample_rate and channels are those of the first (§5.4) |
| format.format_name | String | - | Always | One of `mov,mp4,m4a,3gp,3g2,mj2` / `matroska,webm` / `mpegts` / `flac` / `aac` / `ac3` / `eac3` / `jpeg` / `png` / `gif` / `webp` / `jpeg2000` / `bmp` / `tiff` / `targa` / `pbm` / `pgm` / `ppm` / `pam` / `pfm` / `qoi` / `dpx` / `exr` / `hdr` / `dds` / `pcx` / `sgi` / `psd` / `jpegls` / `ico` / `xbm` / `xpm` / `avi` / `flv` / `ogg` / `mpeg` / `mxf` / `aiff` / `caf` / `au` / `mp3` / `wav` |
| format.duration | Number (0 or greater) | seconds | By §5.5 / §7.3; always for MPEG audio | When the last stream stops to play. The notation is §8.4 |
| format.size | Integer (0 or greater) | bytes | Always | The number of bytes of the input file |
| format.bit_rate | Integer (0 or greater) | bit/s | If duration is present and greater than 0 | File size × 8 / duration, a rounded integer (§8.4) |
| format.start_time | Number (0 or greater) | seconds | Always | The time at which the recording starts (§5.5). The times of the streams count from there |
| format.unrecognized_bytes | Integer (0 or greater) | bytes | Always | Bytes at places where the format has no use for any. 0 states that there are none |
| format.missing_frames | Integer (0 or greater) | - | MPEG audio only, and if the file states a number of frames | How many of the stated frames the file does not have (§6.5) |
| format.left_out | Array of strings | - | MPEG transport streams, FLAC, files of frames, pictures and the containers of containers-spec.md, and only if something was left out | What of the file is not in the result: streams with their PID (mpegts-spec.md), metadata blocks (flac-spec.md §3-4), tags and an incomplete frame (ac3-spec.md §3), what a picture file states besides the picture (image-spec.md §3-5) |

### 8.3 Representations by format

#### JSON

- The structure is `{"omva": {...}, "streams": [...], "format": {...}, "verified": true, "checks": [...]}`. `omva` is the head of the error taxonomy registry §2.5, here and in the other notations. The indentation is 2 spaces. A newline (LF) is appended at the end
- String escaping: `"` is `\"`, `\` is `\\`, LF is `\n`, CR is `\r`, tab is `\t`, and other control characters below U+0020 are `\u00xx` (hexadecimal, lowercase, 4 digits). All other characters are emitted as-is
- Numeric notation follows §8.4 (times are to the 6th decimal place, and avg_frame_rate, with trailing zeros removed, becomes the JSON numeric literal as-is). `mirrored` is a JSON literal without quotes. If there are no streams, the array is `[]` on the line of `streams`

#### XML

- `<?xml version="1.0" encoding="UTF-8"?>` is emitted on the first line. A newline (LF) is appended at the end
- The root element is `omva`, with the attributes of the head and `verified`
- Under the root, place a `<streams>` element (with `<stream .../>` children arranged in the order of streams), a `<format .../>` element and a `<checks>` element (with `<check .../>` children). All fields are represented as attributes, and the order of the attributes is the order of the table in §8.2. An omitted field does not appear as an attribute at all
- Attribute value escaping: `&` is `&amp;`, `<` is `&lt;`, `>` is `&gt;`, `"` is `&quot;`, `'` is `&apos;`

#### CSV

- No header row is attached (decided, §11.5). The line ending is LF
- The line of the head comes first. For each element of streams, one `stream` line is emitted, then one `format` line, one line `check, name, expected, actual, ok` for each check, and finally `verified, true`
- The column order is fixed:
  - stream line: `stream, index, codec_name, codec_type, width, height, avg_frame_rate, sample_rate, channels, bit_rate, duration, start_time, display_width, display_height, rotation, mirrored, sample_entries` (17 columns, including the leading `stream`)
  - format line: `format, format_name, duration, size, bit_rate, start_time, unrecognized_bytes, missing_frames, left_out` (9 columns, including the leading `format`). `left_out` is empty or has its texts with `; ` between them
- An omitted field becomes an empty-string column
- If a value contains any of `,`, `"`, LF, or CR, the whole value is enclosed in `"`, and `"` inside the value is replaced with `""` (therefore, format_name `mov,mp4,m4a,3gp,3g2,mj2` is always quoted)

### 8.4 Numeric notation and rounding

- **Notation of duration and start_time**: they are always emitted fixed to the 6th decimal place (examples: `10.000000`, `0.000023`). The 7th and later decimal places of the internal value are rounded at display time; when the discarded part is exactly one half of the last kept unit, the value is rounded to the even neighbor (round half to even), this rounding being performed by the binary64 display formatting (examples: `0.0078125` → `0.007812`; `0.0234375` → `0.023438`).
- **Notation of avg_frame_rate and rotation**: the value is rounded to the 3rd decimal place (0.0005 is rounded in the direction that increases the absolute value), all trailing zeros of the decimal notation are removed, and if a decimal point remains at the end, it is removed as well (examples: `30`, `29.97`, `23.976`). If the rounded result is 0, it is written as `0`. A rotation that is rounded to 360 is `0`
- **Rounding of bit_rate, display_width and display_height**: the result of the derivation formula is rounded to an integer (0.5 is rounded up)
- In JSON, XML, and CSV alike, the above notation is identical

### 8.5 Verification

Before the report is returned, it is checked. If a check fails, an error is returned instead (§9).

- `samples_in_file` (movies): expected = the number of samples of all tracks that the file describes, actual = the number of those that lie within the file. A file of which the end is missing is refused earlier, with its own code (§5.2), so a difference is a defect of probe and returned as `verification_failed` / `mismatch`
- `file_size` (if the input is a file): expected = the size when it was opened, which the report states, actual = the size after everything was read. They differ if somebody is still writing the file, and then the error is `io_error` / `input_changed`: the same call can succeed when the file is complete

The checks compare the file with what it says about itself. Whether the values of the report are what a player makes of the file is a matter of the tests (§10).

## 9. Error taxonomy

On failure, JSON of the following form is returned to standard error on one line (with a newline at the end) (always JSON, regardless of the value of --format):

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable explanation>"}}
```

- What is included in the contract is **category, code, the exit code, and the fields of `details`** that the table below names. message is a human-readable explanation, and its wording is not part of the contract (an implementation may change it)
- `details` is an object that follows `message`. It is there only in the cases for which the table names fields
- The error categories and codes across the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.12**. The codes that probe returns are limited to the following; the occurrence condition of each code is defined in the language of the input. This specification defines no other codes

| category | code | Occurrence condition | `details` |
|---|---|---|---|
| io_error | file_not_found | The specified path does not exist | - |
| io_error | io_error | Any other read failure: the path does not name a regular file (a directory, FIFO, device, socket), there is no permission, a byte of the file cannot be read, or memory cannot be allocated (§2.4) | - |
| io_error | input_changed | The size of the file changed while it was read (§8.5) | - |
| verification_failed | mismatch | Another check of the report failed (§8.5). That is a defect of probe | - |
| unsupported_format | unsupported_format | The file has none of the formats that it reads (§3, steps 9 and 11), or it is an MP4/MOV file that the movie model does not read (§3 there): still images without a movie, a compressed `moov`, a gap between fragments that no duration can state, sound whose sample entries state packets of different sizes | `format` (a name of the table in §3), if step 9 has decided |
| unsupported_format | external_media_data | The samples of a track of an MP4/MOV file lie in another file (movie model §3.2) | - |
| corrupt_file | truncated | A box, a table or a sample of an MP4/MOV file ends behind the end of the file (movie model §3), or the `fmt ` or `data` chunk of a WAV file does (§7.1). Or the `fmt ` chunk has less than 16 bytes (§7.2) | `chunk` (`fmt` or `data`), `stated_bytes` and `present_bytes`, if a chunk ends behind the end of the file |
| corrupt_file | invalid_header | Boxes or tables of an MP4/MOV file contradict each other (movie model §3). Or a WAV file has two `fmt ` or two `data` chunks (§7.1), or a `fmt ` chunk that does not hold what §7.2 requires | - |
| corrupt_file | missing_required_box | A box that the movie model requires is missing (§3 there). Or a WAV file has no `fmt ` chunk or no `data` chunk, or no `ds64` although it states the size of `data` there (§7.1) | - |
| corrupt_file | no_audio_frames | The file starts with `ID3`, but neither MPEG audio nor one of the formats of §3 lies behind the tags. Or MPEG audio consists of nothing but a tag frame (§6.4) | - |

- Note: the other components of the OMVA family use additional categories and codes (e.g., `invalid_argument`); these are defined in the Registry and are outside the contract of this specification.

## 10. Conformance tests (verifiability)

**What counts as evidence.** The expected value of a test **must** come from one of these: a calculation by hand from the rules of this specification, the text of a standard, or a signal whose properties are known because the test has made it. Another reader is a means to find mistakes, not a source of expected values. Readers share mistakes (§11.4), and each of those used for this version, ffprobe included, is wrong for some files (§11.11 to §11.15). Where no text of a standard was at hand, a rule is taken from readers that do not derive from each other, and is marked "(behavior)".

Conformance is judged by each provision being testable with the following correspondence table. The meanings of the Method column: "Fixture comparison" = complete comparison against the expected output for a fixed input; "Definition-based" = confirmation with a small input whose expected value can be calculated by hand from the definitions of §5–§7; "Known signal" = a file made by a program of a third party from a signal of known length, rate and channels; "Reproduction" = confirmation of the category, code, and exit code with a broken input.

| Provision | Verification viewpoint | Method |
|---|---|---|
| §2.2 usage errors | For each condition, exit code 2 and an error of the category `usage` as one line of JSON | Reproduction |
| §2.4 determinism | The same input is run twice, and the outputs agree byte for byte | Fixture comparison |
| §2.4 input reading | A FIFO and a directory given as input are rejected with io_error at once (no hang), by probe and by every other component | Reproduction |
| §3 decision procedure | Every signature gives unsupported_format with its name, also with ID3v2 and APE tags in front of it, and also if long runs of MPEG audio frames follow. A known box type in the eighth box makes the file MP4/MOV, one in the ninth does not | Definition-based |
| §3 other formats | Files of at least the formats Matroska, WebM, AVI, MPEG-PS, FLV, ASF, MXF, Ogg, AIFF, CAF, Wave64, GIF, PNG and JPEG, written by a third party, are named | Reproduction |
| §3 boundaries | 0 bytes → unsupported_format. 3 bytes of `ID3` → no_audio_frames. A nonexistent path → file_not_found. A directory → io_error. A text file and random bytes → unsupported_format | Reproduction |
| §5.1 / §5.2 reading | The conformance tests of the movie model (§10 there). One movie, once with sample tables and once in fragments, gives the same times | Definition-based, Known signal |
| §5.3 track selection | Subtitle tracks and tracks of other handlers are reported. A `moov` without `trak` is a success with empty streams | Definition-based |
| §5.4 sample entry | Audio entries of all three versions, a sample rate above 65535 Hz stated in each of the places of §5.4, an `esds` whose ES_ID contains the byte 0x04, 5.1 channels in each of the codecs of §5.4 with a field that states 2, 0 and 100, a program_config_element. For audio entries, files written by a third party **must** be included (§11.4) | Definition-based, Known signal |
| §5.5 field derivation | A track that starts later than the others, B pictures, more than one edit, a track that plays nothing | Definition-based, Known signal |
| §5.6 codec names | For each name, a file written by a third party if a program can write one. Otherwise an entry made by hand | Known signal, Definition-based |
| §5.7 picture | A picture with a mark in one corner, for each of the four right angles without mirroring, mirrored left to right, and mirrored top to bottom: in the pictures that a player shows, the mark lies in the corner to which mirroring and then turning by the reported values moves it. Pixels that are not square, upright and turned. The two matrices together | Known signal, Definition-based |
| §6 MPEG audio | The number of samples of the signal, and that of a decoder which does not derive from ffmpeg: constant and variable bitrate, with and without a tag frame; all layers; MPEG1, MPEG2 and MPEG2.5; mono and stereo; with a CRC; each kind of tag at each place; two files in a row, with the same and with another sample rate; bytes without meaning in front, in the middle and at the end; a file cut in half | Known signal, Definition-based |
| §7 WAV | All widths of PCM and float; sizes that are not known (0 and 0xFFFFFFFF); 64-bit sizes; data before fmt; the padding of odd-sized chunks; the extensible format; a wrong byte rate; ADPCM and MP3 with a `fact` chunk; bytes behind the last chunk; an incomplete last frame; each error of §9 | Known signal, Definition-based, Reproduction |
| §8 output | Golden comparison of JSON / XML / CSV (the output samples in tests/samples of the reference implementation). CSV quoting (that format_name is quoted), the handling of omitted fields, the notation of times, avg_frame_rate and rotation | Fixture comparison |
| §9 errors | Each code by an input that meets its condition, with the fields of `details` | Reproduction |

- Fixture storage: the fixed input media for conformance are defined by the Conformance Fixture Ledger (docs/conformance-fixtures.md), which records a generation command and a SHA-256 for each fixture; tests/fixtures-regen.sh regenerates the fixtures and verifies them against the ledger. The Google Drive zip ("OMVA テストフィクスチャ.zip") is only a distribution convenience, not the canonical source; the three fixtures that cannot be regenerated (join/diff-*) are obtained from it and must match the SHA-256 values in the ledger. tests/samples of the reference implementation holds the probe golden outputs. The other files of the table are made by the tests themselves (`tests/probe/run_tests.py` with ffmpeg; the unit tests of the library and `tests/inputs.rs` without)
- **Differential verification (migration period only)**: field-by-field comparison with ffprobe 9.1 (`tests/compare.py`). The three sample files agree on 51/51 fields, to the last digit that both write. Until version 0.2 the comparison allowed 0.15 seconds for a duration and 3 % for a bitrate. A difference has to be explained; it does not say which of the two is wrong. Differential verification is a means for the migration period, and the final authority for conformance is the table above
- **Damaged files**: files of all three formats with random damage **must** lead to a report or to a stated error, never to a crash, a hang, or memory that grows with a number stated in the file. The run for this version covered 3.5 million files; each was read in less than 0.02 seconds
- **Seeded defects**: when an intentional defect is seeded into an implementation (examples: ignoring elst, rounding channels, dropping subtitle tracks), confirm that the tests above detect it and fail. A test that cannot detect it is regarded as insufficient as a test (the discipline of VDC, overall design §6). The tests of this version were run against the implementation of version 0.2 as well: 86 of them fail there

## 11. Known divergences and decisions

This specification was written based on the actual behavior of the reference implementation, but in the course of the investigation and revision, points that should be decided as the specification and points that should be recorded as problems on the implementation side were found. They are collected here.

### 11.1 Handling of subtitle and other tracks (decided; resolved)

- Measured (at the time of drafting): an MP4 that contains a subtitle track (mov_text) has 3 streams as a real object, but the probe of the reference implementation returns only the 2 streams, video and audio, and makes no mention whatsoever of the existence of the subtitle track (exit code 0)
- This violates OMVA's principle "never drop silently" (overall design §2.1), and its policy also conflicts with the other components (remux / cut / extract make unsupported_track_type a structured error)
- **Decision**: as the specification, "all trak are reporting targets, and codec_type is determined from the handler," as in §5.3, is correct. The reference implementation followed on 2026-12-05, and this item is resolved
- **Correction (2026-12-05)**: after the decision above, it was found that because `sbtl` was missing from the table in §5.3, a mov_text subtitle track generated by ffmpeg (whose handler is `sbtl`) was reported as data instead of subtitle. `sbtl` is defined in ISO/IEC 14496-12 as the handler for subtitle tracks, and this was an omission on the specification-table side, so `sbtl` → subtitle was added to the table in §5.3 to correct it. The reference implementation followed on the same day, and `sbtl` tracks are now reported as subtitle (the sbtl item is resolved)

### 11.2 Number of channels (decided on 2026-12-05; changed on 2026-12-23)

- At first, the reference implementation replaced 0 and values above 64 with 2. On 2026-12-05 it was decided to return the field of the entry as it is, without rounding or replacing it
- What this missed: the field is a copy. A decoder follows its configuration, and so does what a player plays. For AAC with 1 channel and a field of 2, probe reported 2. decode compares its output with this value, and refused the file with verification_failed
- **Decision**: where the configuration of the decoder states the number of channels, it is the number to report (§5.4). The principle of 2026-12-05 stays: no value is replaced with a guess, and where no configuration states the number, the field is returned as it is
- Evidence: eight files with 1 or 6 channels (AAC, AC-3, E-AC-3, Opus, FLAC, Apple Lossless) whose field was set to 2 by hand. ffprobe 9.1 reports the number of the configuration for all of them, and so does MediaInfo 24.01 (which states none for Opus). GStreamer 1.24.2 does so for Apple Lossless, and passes the field on for the others. In nine files of AAC with 3 to 8 channels that a program_config_element describes, the number is that of the signal
- Not known: how common such files are. In the files at hand that ffmpeg 6.1.1 and 9.1, GPAC 2.2.1, GStreamer 1.24.2, FAAC 1.30 and FDK AAC 2.0.2 had written, both places state the same number
- The positions in `dac3` and `dec3` are those that GPAC 2.2.1 reads. They were confirmed with files of 1, 2, 5 and 6 channels that ffmpeg 9.1 wrote. The text of ETSI TS 102 366 was not at hand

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

The OMVA Error Taxonomy Registry 0.1-draft is now the single source of truth for error categories and codes across the OMVA family. §9 of this specification has been rewritten into the two-part form required by Registry §6: (1) the list of codes probe references from the Registry, together with their occurrence conditions, and (2) the declaration of the codes probe newly defines in Registry 0.1 — namely file_not_found, io_error, unsupported_format, truncated, invalid_header, missing_required_box, and no_audio_frames. (The list as of version 0.3 is in §9.) Decisions D1-D8 of the Registry do not change any probe code, category, or occurrence condition, and the reference implementation already conformed to these definitions prior to the Registry's drafting; consequently, no implementation change was required for this migration.

### 11.7 Input reading: regular-file requirement, bounded read, allocation failure (decided; resolved)

Plain `fs::read` leaves two failure modes undefined: given a FIFO with no writer, it blocks forever (violating the anti-hang requirement of §6-4), and if the backing allocation fails, the behavior is an unstructured process abort rather than a reportable error. Both are unacceptable for a probe that must always terminate and always report through the defined error categories of §9.

The decision is to check the file type from metadata obtained before reading, rejecting anything other than a regular file with io_error without reading it; to fix the read length from that same metadata so the read is bounded and bytes appended afterwards are ignored, with a short read treated as a read failure; and to use a fallible reservation for the input buffer so an allocation failure is reported as io_error instead of aborting the process. No timeout or cancellation facility is added to the probe contract: with the file type restricted to regular files and the read length fixed beforehand, the read is bounded by construction and cannot wait indefinitely, so §6-4 is satisfied without one.

Addition (2026-12-23): only probe followed this decision at first. The ten other components still waited forever on a FIFO. All of them now open their input with the same code (`omva::input`). Since version 0.3, only the parts of a file that are needed are read (§2.4).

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

### 11.11 The picture: pixels, shape and orientation (decided on 2026-12-23)

- Until version 0.2, `width` and `height` were those of `tkhd` if it stated them. A picture of 1440 × 1080 pixels with the shape 4:3 was reported as 1920 × 1080. A recording that has to be turned was reported as it is stored, without a remark
- **Decision**: `width` and `height` count the pixels that are stored, as in all other readers that were compared. Five new fields state how the picture is shown (§5.7). The values are those that a program needs in order to act: how large, how far to turn, whether to mirror
- Orientation: ffprobe 9.1 and MediaInfo 24.01 state an angle and nothing else. A picture that is mirrored left to right is "turned by 180 degrees" for both, and thereby the same as one that is upside down. ffprobe counts the angle against the clock
- Matrix of the movie: Apple's text states that the matrix in `mvhd` applies to the tracks. ffprobe 9.1 uses it, MediaInfo 24.01 does not
- Verified: 12 files with a mark in one corner of the picture, turned by the four right angles, and mirrored in no, the horizontal and the vertical direction. In all of them, ffmpeg 9.1 shows the mark in the corner to which mirroring and then turning by the reported values moves it. In 19 files, the number of pixels and their shape are those that ffprobe 9.1, MediaInfo 24.01 and GPAC 2.2.1 report
- Difference from other readers: a matrix that stretches the picture in one direction changes `display_width`. None of the readers above takes this into account. It follows from what the matrix is for. No real file with such a matrix was at hand

### 11.12 MPEG audio: all frames are counted (decided on 2026-12-23)

- Version 0.2 took the length from the tag frame, or computed it from the size of the file and the bitrate of the first frame. What follows was not looked at. A variable bitrate without a tag frame gave 140,428 or 108,853 of 442,368 samples. Two files in a row had the length of the first (10.0 of 20.06 seconds). A file that had been cut in half had its full length (10.0 instead of 4.89 seconds). 3,000 bytes of noise in front of the audio were counted as audio (10.22 instead of 10.03 seconds)
- **Decision**: the frames are counted (§6.6), and the file states what does not fit: `unrecognized_bytes` and `missing_frames`. The time for this is small: 0.019 seconds for one hour at 128 kbit/s (57.6 MB, read from memory). ffprobe 9.1 takes 0.015 seconds and estimates the length from the size of the file
- Verified with 52 files: LAME 3.100 and the encoders of ffmpeg 9.1, all layers, MPEG1, MPEG2 and MPEG2.5, constant, average and variable bitrate, with and without a CRC, each kind of tag, joined, cut and damaged files. The number of samples equals the output of mpg123 1.22.4, which does not derive from ffmpeg, for every file that mpg123 plays, with two exceptions: a 48 kHz file behind one of 44.1 kHz (mpg123 plays both at one rate), and free format (unsupported here)
- Where ffprobe 9.1 is wrong: a variable bitrate without a tag frame (328,101 and 331,706 of 442,368 samples), a tag frame behind an APE tag or behind zero bytes (443,516 instead of 441,000), a file that has been cut (the length of the whole file), two files in a row (885,884 instead of 884,520)
- Position of the tag frame's content in a frame with a CRC: LAME 3.100 puts it at the same position in files with and without a CRC (8 files), and mpg123 looks for it there. Version 0.2 looked for it at the right position; decode, whose reader adds the 2 bytes of the CRC, does not find it (its specification corrects this with its next version)
- VBRI: ffmpeg 9.1 does not play the frame, mpg123 plays it as silence. It holds no audio, so it is not counted

### 11.13 WAV: the length follows from the data (decided on 2026-12-23)

- Version 0.2 divided the size of `data` by the byte rate of the header. If the byte rate or block_align was wrong, so was the length. A file that a program had written to a pipe was refused as truncated, and so was one with 5,000 bytes behind its last chunk. Of two `data` chunks, the last counted
- **Decision**: §7. For formats whose frames all have the same size, only the frames count. A header that contradicts itself is an error, since nothing states which of its values is right. Sizes that a writer could not state are taken as "to the end of the file"
- Verified with 45 files that ffmpeg 9.1 and SoX 14.4.2 wrote or that were made by hand. For all files that are accepted, the length is that of ffprobe 9.1 (which states none for a file without samples). It is that of the signal as well, except for AAC, MP3 and AC-3, where `fact` counts the delay of the encoder, too. Other readers are wrong for some of them: SoX reports 1,073,741,823 samples for a file from a pipe, and MediaInfo 24.01 twice the length for a wrong block_align
- `ds64`: the fields are those that MediaInfo reads. In files of ffmpeg 9.1 they state the length of the signal, and SoX and MediaInfo read the same. If ffmpeg writes to a pipe, all of them are 0; ffprobe 9.1 then reads to the end of the file, and SoX and MediaInfo state no length. EBU Tech 3306 was not at hand
- Where OMVA refuses and others read on: a `data` chunk that is cut, two `data` chunks, a wrong block_align

### 11.14 Codec names (decided on 2026-12-23)

- Version 0.2 knew the types of a few entries and returned the others as they are: `ap4h` for ProRes, `sowt` for PCM, `jpeg` for Motion JPEG. All `mp4v` entries were `mpeg4`, also MPEG-1, MPEG-2, JPEG and PNG. All `mp4a` entries that were not MP3 were `aac`, also DTS, and MP2 was `mp3`
- **Decision**: the names follow from the tables of the registration authority and from Apple's text (§5.6). An entry that they do not list keeps its own name, so that nothing is claimed that the file does not state
- (behavior): `AVdn`, `AVdh`, `m1v ` and `m2v1` are in none of these tables. ffmpeg 9.1 writes them, and MediaInfo 24.01 calls them VC-3, MPEG Video 1 and MPEG Video 2
- Verified: 38 pairs of codec and container written by ffmpeg 9.1 (15 of video, 23 of audio). ffprobe 9.1 uses the same names, except for MP2 in MP4 (`mp3`) and for A-law and µ-law (`pcm_alaw`, `pcm_mulaw`; the names of OMVA are older than this comparison and stay). Uncompressed video keeps the name of its entry, such as `2vuy`, which ffprobe calls `rawvideo`

### 11.15 Format decision (decided on 2026-12-23)

- The last step of version 0.2 looked for a single frame header of MPEG audio anywhere in the file. One occurs in 5,500 bytes of random data on average. 14 of the 19 formats of the table in §10 (Matroska, WebM, AVI, both kinds of MPEG-TS, MPEG-PS, FLV, ASF, MXF, FLAC, AIFF, CAF, Wave64 and GIF) were therefore reported as MP3, MP2 or MP1 with a length and a bitrate, and exit code 0
- **Decision**: other formats are recognized and named (§3, step 9), so that the message states what the file is. MPEG audio needs a reliable chain of frames, and more meaning than noise (§6.6)
- ffprobe 9.1 reports a ZIP file and a tar file with an MP3 file inside as `mp3`

### 11.16 MP4/MOV is read through the movie model (decided on 2026-12-23)

- Version 0.2 had a reader of its own. For a fragmented file, it reported a length of 0 and no frame rate. A track that starts later than the others was reported without a remark. Tracks that it could not read were skipped, and broken tables left fields out, both without an error
- **Decision**: probe reads a file with the code that the writers use (§5.1). What it cannot read is an error, with the reason (§5.2). `duration` is how long a track plays, and `start_time` when it begins. `sample_entries` states whether one entry describes the whole track
- Sound of old QuickTime files whose tables count frames instead of packets (ADPCM) is read by packets (movie model §3.3-8)
- Addition (2026-12-24): the movie model reads `iTunSMPB`, by which `.m4a` files often state which part of the sound is the recording (§4.1-6 there). `duration` is the length of the recording

### 11.17 Comparison with ffprobe 9.1

- **Better**: bytes that belong to nothing, missing frames, a mirrored picture and more than one sample entry are stated. A file that is not read is named and refused. The lengths of MPEG audio are exact (§11.12). So are those of `.m4a` files that Apple's `afconvert` writes: 1.200000 seconds for a recording of this length, where ffprobe states 1.253878, with the samples of the encoder that ffmpeg itself does not play. Time and memory (measured on 2026-12-25): 0.019, 0.002 and 0.011 seconds for one hour of MP3, one hour of WAV and 30 minutes of MP4, with less than 14 MB; ffprobe takes 0.015, 0.047 and 0.029 seconds with 32 to 41 MB
- **Not better**: 26 of the 378 formats that ffprobe lists. No statement about profile and level, pixel format, colour, field order, languages, chapters and other metadata. A damaged file is refused, where ffprobe reports what it finds

## 12. Versioning policy

- The version of this specification is expressed as `major.minor` (this document is 0.3-draft)
- **Changes that raise the minor version**: additions of fields, additions of supported formats, additions of error codes, and other changes that do not break existing users
- **Changes that raise the major version**: changes to the meaning or definition of existing fields, deletion of fields, changes to the meaning of existing error codes, changes to the CSV column order
- Rather than changing the meaning of an existing field, prefer cutting a new field (so as not to silently break users' comparison code)
- State transitions: draft (being drafted, unpublished) → published (public; thereafter, it follows the change management above) → superseded (replaced by a new version). While it is a draft, it may change without notice, but the changes are left in the change history at the end of this document
- Correspondence with the version of the reference implementation: at publication, a correspondence table "specification (version) ⇔ corresponding version of the reference implementation" is attached to this document. If the reference implementation changes behavior ahead of the specification, that difference does not become "the specification" until it is recorded in this document in the form of §11

## 13. Open questions

- The license and governance of the specification document (a requirement of overall design §8: the rules for who can change it, and how. This cannot be decided by the wording of the document alone)
- The official location and operation of the conformance test suite (including the distribution form of the fixtures. §10 defines the verification method, but the location is an operational decision)
- ~~Whether to make the specification of the taxonomy as a whole (the error categories of the other components) a separate document, or an extension of this document~~ — Resolved by the drafting of the OMVA Error Taxonomy Registry (0.1-draft): the taxonomy as a whole is specified in that document; this specification only lists the codes it references from the Registry (§9)
- Fields for what §11.17 calls "not better", first of all colour description, field order and language: a component that burns in subtitles or converts colours needs them
- Files that were not at hand: HE-AAC (§11.9), a matrix that stretches the picture (§11.11), a recording of a camera with RF64 or BW64
- Free format of MPEG audio (§6.6). mpg123 plays it, ffmpeg 9.1 does not

## Change history

- 0.14-draft (2027-01-02): streams without a container, YUV4MPEG2, IVF, animated PNG, and WAV and CAF with ADPCM are read as movies (§3). **WAV with ADPCM** was reported by §7 until now
- 0.13-draft (2027-01-02): files in 20 further picture formats are read (§3). Until now they were unsupported_format. **Correction:** the width and height of a PNG whose header fails its checksum were reported, and so were those of a JPEG whose list of components contradicts its length
- 0.12-draft (2027-01-02): files in AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU are read (§3). Until now they were unsupported_format, and a tag in front of such a file still makes them so
- 0.11-draft (2027-01-02): files in GIF, WebP and JPEG 2000 are read (§3). Until now they were unsupported_format. The codec_name of FFV1 is `ffv1`
- 0.10-draft (2027-01-02): files with a single picture in JPEG or PNG are read (§3). Until now they were unsupported_format. They have no duration. PNG pictures in Matroska have the codec_name `png`, and no longer that of the private entry
- 0.9-draft (2027-01-02): files of frames of AC-3, E-AC-3 and AAC are read (§3). Until now they were unsupported_format
- 0.8-draft (2027-01-01): FLAC files are read (§3). Until now they were unsupported_format
- 0.7-draft (2027-01-01): The report is checked before it is returned, and has `verified` and `checks` (§8.5). It has the head of the error taxonomy registry §2.5. Usage errors are returned as JSON (§2.2)
- 0.6-draft (2027-01-01): MPEG transport streams are read (§3). Until now they were unsupported_format. New field `format.left_out` (§8.2), which says what of a file the result does not contain
- 0.5-draft (2027-01-01): Matroska and WebM files are read (§3). Until now they were unsupported_format. Codecs that MP4 cannot hold are named as well (§5.6)
- 0.4-draft correction (2026-12-24): a track that shows nothing but a last picture without a duration has a duration and a start time (§5.5). Until now they were omitted, as if it showed nothing
- 0.4-draft (2026-12-24): the lengths of files that state their recording in `iTunSMPB` no longer contain the samples of the encoder (§11.16). `duration` of the track and of the file, and `bit_rate` of the file, change for them
- 0.3-draft correction (2026-12-24): §2.4 also requires the same output on every operating system. No value changes
- 0.3-draft correction (2026-12-23): §6.5 states which samples of MPEG audio are played, not only how many. If another file was appended, the padding of the first one lies between the two. The number differs from the former one only if this first file is shorter than its delay + max(padding, 529)
- 0.3-draft (2026-12-23): revision after a comparison of version 0.2 and its implementation with real files and with readers that do not derive from ffmpeg. Every change is a correction of a wrong or missing statement; §11.2 and §11.11 to §11.16 record what was wrong and the evidence
  - Format decision (§3): other formats are recognized and named; MPEG audio needs a chain of frames
  - MP4/MOV (§5): read by the movie model, therefore also in fragments; times are those at which the movie plays; `width` and `height` count pixels; the number of channels comes from the configuration of the decoder; codec names by the tables of the registration authority. Errors that left fields out before are now reported
  - MPEG audio (§6): all frames are counted; tags are defined; WAV (§7): the length follows from the size of the data, sizes that are not known, and `ds64`
  - New fields (§8.2): start_time, display_width, display_height, rotation, mirrored, sample_entries, format.start_time, format.unrecognized_bytes, format.missing_frames. In CSV they follow the existing columns
  - Errors (§9): external_media_data is new for probe; `details` names the format or the chunk
  - §10 states what counts as evidence. The comparison with ffprobe is exact and uses version 9.1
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
