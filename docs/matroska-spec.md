# OMVA Specification for Matroska and WebM v0.7 Draft

Created 2027-01-01. This document states how the components read and write Matroska files (`.mkv`, `.mka`) and WebM files. Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/matroska.rs` (the format), `src/mux/matroska.rs` (writing), `src/mux/new_entries.rs` (the sample entries) and `src/mux/foreign.rs` (the movie).

## 1. The Design

**A file of another format is read as the movie that it is equivalent to.** The reader describes the file with the boxes of an MP4 file: in front of the bytes of the file it puts the header of a `mdat` box, behind them a `moov` box whose tables state where in the file each frame lies. Nothing writes this movie. It only exists while a component reads the file, and the samples are not copied.

- All components that read MP4 and MOV files can read the new format at once, with the rules they already have: probe, remux, cut, extract, join, convert, decode, frame, black and analyze
- The exit verification of the writers compares an output with the original file, because the positions in the movie are positions in that file
- What the movie cannot state is listed in the report (§7). Nothing is lost without a word

Only the following is not taken from the file as it is: texts, which MP4 stores differently (§6), bytes that the file states once for all frames (§4-5), and the header of frames of ProRes (§5). These are put behind the file in memory.

## 2. Evidence

| Question | Source |
|---|---|
| Elements and their meaning, lacing, times | RFC 9559, read in its repository: https://github.com/ietf-wg-cellar/matroska-specification (`ebml_matroska.xml`, `cellar-matroska/`) |
| The notation of elements, unknown lengths, checksums | RFC 8794 (EBML), quoted by the same documents |
| What each codec puts into `CodecPrivate` and into frames | `cellar-codec/` in the same repository |
| Lengths of packets of Opus, and `OpusHead` | RFC 6716 §3.1, RFC 7845 §5.1 |
| Lengths of frames of FLAC | RFC 9639 §9.1 |

`www.rfc-editor.org` could not be reached from the environment in which this version was written. The rules from RFC 6716 and 7845 are therefore checked with files that ffmpeg 9.1 wrote (libopus, its own encoder of FLAC), and not with the text. The layout of the sample entries for MP4 was compared with files of ffmpeg 9.1 as well.

## 3. The File

1. The file begins with an EBML header whose `DocType` is `matroska` or `webm`. Another document type is no format that is supported
2. Empty elements may lie between the header and the segment. A file without a segment is corrupt_file / missing_required_box. A second segment is refused (unsupported_combination), because players treat such files in different ways
3. `Info` and `Tracks` are needed, wherever they are. The first of each counts
4. An element without a length is only possible for the segment and for clusters. Such a cluster ends where an element begins that lies beside clusters
5. An element that ends behind the file or behind the element around it makes the file corrupt_file: truncated in the first case, invalid_header in the second
6. **Recordings that were not finished** state no length of the segment or no `Duration`. Programs write these two at the end. In such a file, an incomplete last block does not count. Its bytes are `unrecognized_bytes` in the report of probe. In all other files a missing end is an error, because something is lost that the file promised
7. `Info`, `Tracks` and `Chapters` are checked against their checksum if they have one. A wrong one is corrupt_file / invalid_header
8. An element that describes the file must not be longer than 256 MiB

## 4. Frames

1. All three kinds of lacing are read. A block whose sizes do not add up is corrupt_file / invalid_bitstream
2. The time of a block is that of its cluster plus its own, in ticks of `TimestampScale`, minus `CodecDelay`. Further frames of a block follow without a gap: after `DefaultDuration`, after an equal share of `BlockDuration`, or, for sound of a known codec, after the samples of the frame in front
3. A frame in a `SimpleBlock` is a sync sample if it is marked as a key frame, one in a `BlockGroup` if the group has no `ReferenceBlock`. All frames of sound and texts are sync samples
4. Refused with unsupported_combination: frames that are decoded but not shown (`invisible`), a configuration that changes (`CodecState`), encrypted files, and more than one frame of an unknown length in a block
5. Header stripping (`ContentCompAlgo` 3) is undone. A track that is compressed in another way is described, but not decoded or copied

### 4.1 Pictures

Files state times in whole milliseconds as a rule, so pictures at 29.97 per second are 33 or 34 ms apart. **If a track states `DefaultDuration`, and if every time lies within one tick of a multiple of it, the movie has the exact times.** The rate is then a whole number, a whole number × 1000/1001, or a multiple of 1/1000. Pictures may be missing on the grid. If a single picture does not lie on the grid, all times are those of the file.

- The timescale is the numerator of the rate, multiplied so that it is at least 10,000. With less, a picture could last one unit, which only samples of uncompressed sound do in the files of other programs
- The decode time of the picture number *n* in the file is the time at which the picture number *n* is shown. An edit list hides the delay that this leads to
- The last picture is shown for its `BlockDuration`, else for `DefaultDuration`, else as long as the one before it, else until the `Duration` of the file

### 4.2 Sound

- The timescale is the sample rate, and the length of a frame comes from the frame itself (§5), not from the times in the file
- A block that begins more than half a frame and two ticks before or behind the end of the one in front of it begins a new part. If something at the end of that one is not heard, two ticks are enough. The movie then has a pause there, or ends the earlier part sooner. Smaller deviations come from rounding and are ignored
- Uncompressed sound of 8 bits has no sign here, but one in the entry `ipcm` of MP4. It gets the entry `raw ` of QuickTime, whose samples have none either
- What lies before the time 0 is not played, and as much as `CodecDelay` states is never played, even if the sound begins later. `DiscardPadding` of a block shortens its end, or its start if it is negative
- If the length of a frame is only known from the times, and the last one states both how long it is heard (`BlockDuration`) and what of it is not (`DiscardPadding`), it lasts as long as both together, provided that this is the length of the one in front
- `SeekPreRoll` becomes a sample group of the type `roll`. AAC gets one of at least one frame even if the file states nothing: every frame needs the one in front of it, and Apple's software leaves out 2,112 samples more at the start of a movie that does not say so. It needs the edit list as well, so a track with such a group always has one, even if it plays everything from the start on
- Uncompressed sound has one sample per point in time, as in all movies
- If nothing of a track is played, for example because `CodecDelay` hides all of it, an edit list says so. Without one, a player would play all of it

## 5. Codecs

| `CodecID` | Sample entry | Length of a frame |
|---|---|---|
| V_MPEG4/ISO/AVC | `avc1`, `avcC` from `CodecPrivate` | |
| V_MPEGH/ISO/HEVC | `hvc1` if all parameter sets are in `hvcC`, else `hev1` | |
| V_AV1 | `av01`, `av1C` | |
| V_VP9, V_VP8 | `vp09`, `vp08`; `vpcC` from `CodecPrivate` and from the first frame | |
| V_PRORES | the type in `CodecPrivate`. Each frame gets back its length and `icpf` | |
| V_MPEG4/ISO/SP, ASP, AP; V_MPEG2; V_MPEG1; V_MJPEG | `mp4v` with the object types 0x20, 0x61, 0x6A, 0x6C | |
| V_MS/VFW/FOURCC with the code `MPNG` or `MJPG` in the BITMAPINFOHEADER of Windows that is its `CodecPrivate` | `png `, `jpeg`. Matroska has no name of its own for PNG, and PNG is written in this way, too | |
| V_FFV1, or V_MS/VFW/FOURCC with the code `FFV1` | `FFV1`, with the configuration in `glbl`. It is written as V_FFV1 | |
| V_THEORA | An entry of our own with the three headers, because MP4 has none. So it can only be written to Matroska | |
| V_UNCOMPRESSED, and V_MS/VFW/FOURCC or V_QUICKTIME with the code of uncompressed pictures, Hap or H.261 | The same for uncompressed pictures with `UncompressedFourCC`. The others keep their entry of QuickTime or header of Windows. Decoded by containers-spec.md §10. Formats of QuickTime are written as V_QUICKTIME with their whole sample entry | |
| A_MS/ACM with the tag of ADPCM | `ms` with the two bytes of the tag, and the description of Windows in the box `wave` of QuickTime (containers-spec.md §11). Written in the same way | |
| A_MS/ACM with the tags 6 and 7 | `alaw`, `ulaw`. Written in the same way | |
| A_AAC, A_AAC/… | `mp4a`, 0x40. The older names state the configuration | 1024 or 960, 512 or 480 for LD |
| A_MPEG/L1, L2, L3 | `mp4a`, 0x6B or 0x69 | frame header |
| A_OPUS | `Opus`, `dOps` from `OpusHead` | first byte of the packet |
| A_FLAC | `fLaC`, `dfLa` | frame header |
| A_AC3, A_EAC3 | `ac-3`, `ec-3`; `dac3` and `dec3` from the first frame | 1536, or 256 per block |
| A_ALAC | `alac` | configuration, or the frame if it is shorter |
| A_PCM/INT/LIT, BIG (16, 24, 32 bits), A_PCM/FLOAT/IEEE | `ipcm`, `fpcm` with `pcmC` | number of bytes |
| A_VORBIS | `mp4a`, 0xDD | times of the file |

- **Every other codec** gets a private entry that carries its `CodecID`. probe describes the track with its size or its sample rate and channels, and components that use other tracks work. A component that would have to write it refuses it with unsupported_codec and states how to leave it out (`remux --without`)
- More than 65,535 samples a second do not fit into the field of a sample entry. FLAC, Apple Lossless and AAC state them in their configuration. For all others, the entry has the version 1 and a box `srat`
- A track without a single frame is a track of the movie as well. Where the configuration comes from the first frame, it is then made from the rate and the channels that the track states
- A rate of 0 in the configuration of Apple Lossless or FLAC does not count, and `SamplingFrequency` takes its place
- Vorbis does not state the length of a packet in a simple way, so its times are only as exact as those of the file, which are milliseconds as a rule
- From the description of the pictures, the movie takes: size, shape of the pixels (`DisplayWidth`, `DisplayHeight`), cropping (`clap`), colour (`colr`, `mdcv`, `clli`), two pictures in one (`st3d`), projections (`sv3d`), Dolby Vision, and turns by multiples of 90 degrees (`ProjectionPoseRoll`). Other angles are refused (unsupported_format)

## 6. Texts, Names and Chapters

- S_TEXT/UTF8, S_TEXT/ASCII, S_TEXT/WEBVTT and the older D_WEBVTT become subtitles of the kind that `convert --subtitles` adds (`tx3g`), with the same rules for styles. Positions and other styles are reported as left out. A text that cannot be read is an error that names its time; it does not make the others disappear. The subtitles are placed for the picture as it is shown, after a turn. Subtitles with pictures, ASS and SSA are described only
- The title, the time at which the file was made, names and languages of tracks are kept. If a track has `LanguageBCP47`, `Language` does not count. The field of three letters then has the code of ISO 639-2/T for the first part of the tag, or `und` if it has none, and `elng` has the whole tag
- The chapters of the default edition become chapters of the movie. Ordered chapters are refused (unsupported_combination), because such a file plays its parts in another order. Hidden and nested chapters, and other editions, are reported as left out
- The movie enables all tracks with pictures that the file enables, one track with sound (the default one, or the first), and a track with subtitles only if the file marks it as default

## 7. What Is Reported as Left Out

`not_carried_over` of the writers names, by their path in the file: `Tags`, `Attachments`, chapters that are not shown, `FlagForced`, transparency (`AlphaMode`), stereo modes and projections that MP4 cannot state, `TrackOperation`, additional data of blocks, interlaced pictures of which it is not stated which field comes first (`FlagInterlaced`; otherwise the movie has a box `fiel`), emphasis, the flags for commentaries, for the original language, for texts that describe and for people who hear or see little, and every element of a track or of a cluster that the reader does not know, by its number. Numbers that only tell tracks apart, hints for the memory of players and links to decoders are not listed.

## 8. Writing

**If the name of the output ends with `.mkv`, `.mka`, `.mks`, `.mk3d` or `.webm`, remux, cut, extract, join and convert write this format** (`src/mux/matroska.rs`). Otherwise they write MP4, or QuickTime if the input is QuickTime. **A name with the ending of another format, such as `.ts`, `.avi`, `.flac` or `.wav`, is unsupported_format / unsupported_output**: an MP4 under this name would be a wrong result. The movie that the component plans is put together in memory first, and passes the verification that an MP4 file would have to pass. The file is then written from this movie, so every rule about times and samples exists once.

### 8.1 The File

1. The segment and all clusters state their length. In front are `SeekHead`, `Info`, `Tracks` and `Chapters`. The index (`Cues`) lies in front of the clusters with `--faststart`, which is the default, and behind them with `--no-faststart`
2. Times are whole milliseconds. A track with pictures at an even rate, or with frames of sound of one length, states `DefaultDuration`, so that a reader can restore the exact times (§4.1)
3. The same input leads to the same bytes. `TrackUID` is the number of the track, and the time of writing is not stated
4. A cluster begins with a key frame of the first track with pictures if the one before it has lasted a second, and in any case after 5 seconds or 5 MiB. The index lists key frames, at most two a second, the clusters if there are no pictures, and every subtitle
5. Blocks are in the order of their times, as far as the order in which pictures are decoded allows
6. A `SimpleBlock` holds a frame unless something has to be stated about it: how long the last picture and a subtitle are shown, and which part of a frame of sound is not heard

### 8.2 Sound

- What is not heard in front of the first sound is `CodecDelay`. That much is never played, wherever the sound begins; the reader follows the same rule
- What is not heard later is `DiscardPadding`: at the end of a frame as a positive number, at its start as a negative one. A frame of which only the middle is heard is refused, unless it is the first one
- Movies state the end of a recording by a shorter length of the last frame. Decoders give all of the frame, so the rest becomes `DiscardPadding`. The length comes from the frame (§5)
- Movies can also state other lengths for frames in the middle, as recorders do whose clock is not that of the sound. What counts is then the length of the frame, and the time that the movie states for it. What lies behind the end of a frame is silence
- Readers ignore pauses shorter than half a frame, because clocks drift. In front of such a pause, the frame gets a `DiscardPadding` of one nanosecond. It tells OMVA's reader that the pause is meant, and changes nothing for others. A pause of up to two milliseconds disappears, but several of them do not add up: as soon as the sound would be more than two milliseconds early, the next frame states its time in this way
- Uncompressed sound is written in blocks of up to 40 ms, and only the samples that are heard

### 8.3 What Is Refused

Nothing is written in these cases, because a player would show something else than the movie does:

| Case | Error |
|---|---|
| Pictures that are decoded and not shown, as after a cut between key frames | unsupported_format / unsupported_edit_list |
| A track of which nothing is played | unsupported_format / unsupported_edit_list |
| Parts of frames in the middle of the sound that are not heard, if the frames do not tell how long they are (Vorbis, DTS), as after joining clips | unsupported_format / unsupported_edit_list |
| A pause of 2 to about 10 milliseconds behind a frame that is not heard from its start | unsupported_format / unsupported_edit_list |
| Times without a picture between two pictures, parts that are played twice, in another order or at another speed | unsupported_format / unsupported_edit_list |
| A codec that has no name in this format or in §5; in a WebM file all but VP8, VP9, AV1, Vorbis, Opus and WebVTT | unsupported_format / unsupported_codec |
| A configuration of the decoder that changes within a track | unsupported_format / unsupported_combination |
| Mirrored pictures, and turns by other angles than multiples of 90 degrees | unsupported_format / unsupported_combination |
| Pictures that are stored more than 32 seconds away from their time, and more than 126 tracks | unsupported_format / unsupported_combination |
| A text that a player would take for a tag | unsupported_format / unsupported_combination |

An experiment with ffmpeg 9.1 led to the first rule: it shows blocks that are marked as invisible, and pictures with negative times.

### 8.4 Texts, Chapters and What Is Lost

- `tx3g` and the texts of QuickTime become S_TEXT/UTF8, and D_WEBVTT/SUBTITLES in WebM. Bold, italic and underlined stay, also if only the sample entry states them. Empty lines are left out, because they would end the text. Colours and positions that differ from the usual ones are in `not_carried_over`, and so are the styles of single characters in texts of QuickTime. The size of the letters is left to the player
- An unknown colour (2), an unknown brightness (0) and an unknown order of the fields are not written, and `nclc` of QuickTime counts as the limited range
- Chapters come from `chpl`, or else from a track with chapters of QuickTime
- The title, the time at which the movie was made, names and languages of tracks stay. `not_carried_over` lists the other boxes that say something: other items of metadata, tracks with time codes, Dolby Vision, pictures for two eyes, projections

### 8.5 The Verification

The written file is read by the rules of §3-7 and compared with the movie: number and kind of the tracks, codec and configuration, size, shape, colour and turn of the pictures, rate and channels, number of the samples and a digest of their bytes, key frames, the time of every picture (2 ms), which part of each frame is heard (3 ms and a sample; a part that is not longer can be missing), every text with its styles and times, chapters, title, names and languages. A digest of the whole file is compared with that of the bytes that were written. A unit test changes each byte of a file in three ways, and the verification notices every change.

## 9. Comparison with ffmpeg

`tests/matroska/run_tests.py` lets ffmpeg 9.1 write files with 17 combinations of codecs. OMVA turns each into MP4, and ffmpeg reads both: every packet, every decoded picture and every decoded sample of sound has to be the same, and no time may differ by more than a millisecond. Vorbis is the exception with up to 64 samples at the end. OMVA then writes each file, and the MP4 file made from it, as MKV or WebM, and ffmpeg has to read the same packets, pictures and samples from these. cut, join, extract and convert have to write the same as they write to MP4.

Where the results differ on purpose: ffmpeg copies the rounded times, so its MP4 file of a movie with 29.97 pictures per second has pictures of different lengths. OMVA's has the exact rate (§4.1).

## 10. Open Issues

1. Writing subtitles in WebVTT (`wvtt`) from MP4, ASS, and subtitles with pictures
2. The length of packets of Vorbis, which comes with a decoder for it
3. Tracks that are compressed with zlib (subtitles in older files)
4. DTS, TrueHD, subtitles with pictures, ASS
5. Files of several segments, and ordered chapters
6. Memory: the list of frames takes about 200 bytes per frame while the file is opened. A file with 1.2 million frames (5.5 hours at 60 per second) needed 266 MB, and the same movie in MP4 26 MB

## Change History

- v0.7 (2027-01-02): uncompressed pictures and Hap are written, and so are A-law and µ-law (§5)
- v0.6 (2027-01-02): Theora, uncompressed pictures, Hap, H.261 and ADPCM (§5)
- v0.5 (2027-01-02): uncompressed sound of 8 bits can be copied to MP4 and MOV (§4). MPEG-2 is written with the headers in front of its first picture as `CodecPrivate` if the source states none, as MOV and MXF do
- v0.4 (2027-01-02): FFV1 (§5)
- v0.3 (2027-01-02): PNG and Motion JPEG with the codes of Windows (§5)
- v0.2 (2027-01-01): writing (§8). The reader hides as much of the start as `CodecDelay` states wherever the sound begins, keeps the order of the fields, and reads the padding of every block
- v0.1 (2027-01-01): first version
