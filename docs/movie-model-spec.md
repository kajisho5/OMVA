# OMVA Movie Model and Stream-Copy Writer Specification v0.14 Draft

Created 2026-12-23. This document states what the components share when they read an MP4/MOV file (the movie model, §3 and §4) and what remux, cut, extract and join share when they write one without re-encoding (§5 to §8). What each of these components does with the model is stated in its own specification: stage2-spec.md for remux, cut-extract-join-spec.md for cut, extract and join, probe-spec.md for probe, audio-decode-spec.md for decode, frame-extract-spec.md for frame, black-spec.md for black, analyze-spec.md for analyze. Error codes are those of the OMVA Error Taxonomy Registry 0.8.

Status: Draft. Reference implementation: `src/movie.rs` (model), `src/gapless.rs` (`iTunSMPB`), `src/mux/` (writer and exit verification) and `src/writer.rs` (what the writers share). All components that read MP4/MOV files use it: remux, cut, extract, join, convert, probe, decode, frame, black and analyze.

## 1. Why This Document Exists

Until 2026-12-22 every component had its own copy of the reader, and each of the four writers its own copy of the writer and of the exit verification. The review of that day found the following with real files. In every case the component reported success, and the writers reported `verified: true`.

| Finding | Cause |
|---|---|
| remux and join turned a fragmented MP4 into a file without any sample. probe reported a length of 0 | No reader knew movie fragments |
| An output in which every sample position was 4 bytes off passed the exit verification of all four writers | The "digest of the output" was computed from the bytes on their way to the file. The positions written into the file were never used |
| cut played a sound track that starts 0.48 seconds late from the first picture on | The empty edit at the start of the track was discarded |
| Joining 20 clips of 3 seconds left the sound 0.8 seconds behind the picture | The priming and padding of every sound track were played |
| cut lost the last picture at 18 of 38 end positions in a video with B pictures | The end was taken from the last sample in decoding order |
| extract kept a quarter of the uncompressed stereo sound of a QuickTime file | The file states a sample size of 1, which old QuickTime files do for every frame of such sound |

The rules below follow from this:

1. **One reader.** A file gives the same model whether its samples are described in the sample tables or in movie fragments
2. **Nothing is lost without a word.** Media data that no track refers to, and every box that is not carried over, is stated in the report
3. **The exit verification judges the file.** It opens the written file anew and compares what the file states and contains with the input. No value that the writer computed for the output takes part in the comparison

## 2. Evidence

The primary standard is ISO/IEC 14496-12 (ISO base media file format, below "the standard"). Its text could not be opened in the environment in which this version was written. The rules on movie fragments are therefore taken from published texts that quote the standard or define a subset of it. Where none of them decides a question, the rule is marked "(behavior)": it follows readers that do not derive from each other (ffmpeg 9.1, GPAC 2.2.1, GStreamer 1.24.2, MediaInfo 24.01, mp4box.js 2.6.0). ffmpeg alone is no evidence, and a difference from ffmpeg is no proof of a defect.

| Question | Source |
|---|---|
| Fields of `tfhd` and `trun`, their flags and order, defaults from `tfhd`, the flags of a sample | Microsoft [MS-SSTR] [2.2.4.5](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-sstr/513ea48c-9a57-4792-a32a-fb6202ce2a58), [2.2.4.6](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-sstr/6d796f37-b4f0-475f-becd-13f1c86c2d1f), [2.2.4.7](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-sstr/b487f9a4-9ab7-4140-a78a-2bc22b5ac68c), a strict subset of the standard |
| The base of the data offsets of a second track fragment that states none | [Quotation of 8.8.7.1](https://github.com/yuroyami/KitePlayer/issues/753) |
| Position of `tfdt`; first-sample flags together with the flags of every sample | [Quotations of 8.8.8 and 8.8.12](https://github.com/Kato-emb/isobmff-rs/pull/16) |
| A decode time in `tfdt` that differs from the sum of the durations before it | (behavior) ffmpeg and GStreamer place the samples by `tfdt`; GPAC and mp4box.js use it only in part |
| An edit of length 0 | (behavior) In a fragmented file it reaches to the end of the media with all readers that were tried. In other files it does with GStreamer and MediaInfo; ffmpeg 9.1 plays nothing |
| A last picture whose duration is 0 | Apple, [Time-to-sample atom](https://developer.apple.com/documentation/quicktime-file-format/time-to-sample_atom): the durations "are all nonnegative", so 0 is permitted. What the movie shows then is not stated. (behavior) ffmpeg 9.1 and GStreamer show the picture if there is no edit list, or if the last edit ends later than it appears. If the edit ends exactly at that time, they leave it out |
| A sample size of 1 for sound in old QuickTime files | (behavior) ffmpeg, GStreamer and MediaInfo take the size from the sample entry. The fields of its version 1: Apple, [Sound sample description (version 1)](https://developer.apple.com/documentation/quicktime-file-format/sound_sample_description_version_1) |
| Times in the tables of a track whose tables have no samples | (behavior) ffmpeg 9.1 writes them if it puts PCM into the fragments of a MOV file: an `stts` of 20480 samples beside an empty `stsz`. ffmpeg, GPAC, GStreamer and MediaInfo read these files |
| Which part of AAC is the recording if a track has no sample groups of the type `roll` | Apple, [Using track structures to represent encode delay explicitly](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly) and [Historical solution: implicit encoder delay](https://developer.apple.com/documentation/quicktime-file-format/historical_solution_implicit_encoder_delay): only the edit list together with these sample groups is a complete statement. Without them, the edit list starts at the beginning of the encoder delay, which is taken to be 2112 samples long. AVFoundation of macOS 26.7.3 does so, in MP4 as in MOV: with the sample groups it plays exactly what the edit list states, without them the sound begins 2112 samples later |
| The meaning of `iTunSMPB` | (behavior) No published specification of it is known. `afconvert` of macOS 26.7.3 writes it into `.m4a` files, without an edit list, and the frameworks of that system use it. With AAC-LC, HE-AAC, AAC-LD, AAC-ELD and Apple Lossless, its numbers are units of the media timescale and add up to the length of the media. The same holds for files of fdkaac 1.0.0 |

## 3. Reading a File

### 3.1 The File

1. The input is a regular file, whose length is taken once (probe-spec.md §2.4). The boxes of the file are read one after another. A size of 1 is followed by a 64-bit size; a size of 0 means that the box reaches to the end of the file. A box that ends behind the end of the file is corrupt_file / truncated, a size smaller than the header corrupt_file / invalid_header. Up to 7 bytes behind the last box are not a box and are ignored
2. The file is taken for MP4/MOV if one of its first eight boxes is `ftyp`, `styp`, `moov`, `moof`, `mdat`, `sidx`, `free`, `skip`, `wide`, `pnot`, `uuid` or `meta`. Otherwise the result is unsupported_format / unsupported_format
3. Without a `moov` the result is corrupt_file / missing_required_box. If the file has movie fragments, the message **must** say that the initialization segment is missing. If it has a `meta` and no movie fragments, it contains still images (HEIF, AVIF), and the result is unsupported_format / unsupported_format
4. A further `moov` is accepted only if its bytes are those of the first one (segments that were appended to each other together with their initialization segment). Otherwise the result is corrupt_file / invalid_header: samples would have to be read by two different descriptions
5. A `moov` that contains `cmov` (the compressed form of QuickTime) is unsupported_format / unsupported_format

### 3.2 Tracks

- `mvhd` is required. Each `trak` is a track, in the order of the file, and requires `tkhd`, `mdia`, `mdhd`, `hdlr`, `minf`, `stbl`, `stsd` with at least one entry, and `stsz` or `stz2`. Without one of them the result is corrupt_file / missing_required_box, with the box and the track in the message. No track is skipped
- The type of a track follows from its handler: `vide` is video, `soun` is audio, `text`, `subt` and `sbtl` are subtitles, everything else is data
- A timescale of 0 in `mvhd` or `mdhd` is corrupt_file / invalid_header
- If the sample entries of a track refer to a data reference that is not marked as self-contained and that names another file, the result is unsupported_format / external_media_data. The bytes at the stated positions of this file are not those samples
- A time above 2⁴⁰ seconds (about 35,000 years) or 2⁶¹ units is corrupt_file / invalid_header, wherever it is stated. No recording has such times, and the limit keeps crafted ones from exceeding the integers of the implementation

### 3.3 Samples Described in the Sample Tables

Each sample has a position and size in the file, a decode time, a duration, a composition offset, a sync flag, the number of its sample entry, and the byte of `sdtp`.

1. `stsc`, `stco` or `co64`, and `stts` are required if the track has samples (corrupt_file / missing_required_box). If `stsz` or `stz2` states 0 samples, `stts` and `ctts` are not read (behavior)
2. The tables **must** describe the same number of samples: the chunks of `stsc` and `stco`, the runs of `stts`, and the runs of `ctts` if the box exists. Otherwise the result is corrupt_file / invalid_header. Which sample a shorter or longer table means is unknown
3. The entries of `stsc` start at chunk 1, ascend, and lie within the chunks. The numbers in `stss` ascend strictly and lie within the samples. The sample entry that a chunk names exists. Otherwise the result is corrupt_file / invalid_header
4. Without `stss` every sample is a sync sample. An `stss` without entries means that none is
5. Composition offsets are read as signed 32-bit integers in both versions of `ctts` (behavior: version 0 is unsigned in the standard, but QuickTime files use negative values in it, and values from 2³¹ on do not occur)
6. An `sdtp` whose length does not match the number of samples is not used and counts as not carried over (§5.4)
7. Sample groups (`sbgp`): samples behind the end of the table belong to no description. A table for more samples than there are is not used
8. **Sound that is counted in frames.** If all samples of a sound track have the stated size 1 and `stsd` has version 0, the tables count frames of sound (one value of each channel). The sample entry states in what they are stored (behavior)
   - an entry of version 1 states how many frames a packet holds (u32 at offset 36 of the entry) and how many bytes it has (u32 at offset 44)
   - for an entry of version 0, a packet holds one frame. It has the number of channels times the bytes per value for `sowt`, `twos`, `raw ` and `NONE`, and the number of channels for `ulaw` and `alaw`
   - for all other entries, and where one of these numbers is 0, a sample is what the tables state
   - **A packet is one sample of the model**, with the duration of all its frames. All frames **must** have the same duration, and each chunk whole packets; only the last chunk can end inside a packet, whose last frames are then not used. Otherwise the result is corrupt_file / invalid_header
   - entries of one track with different numbers are unsupported_format / unsupported_format: a sample of the table would then mean something else in every entry

### 3.4 Samples Described in Movie Fragments

A file is **fragmented** if it has a `moof`, or an `mvex` in its `moov`. The samples of the `trun` boxes follow those of the sample tables, fragment by fragment in the order of the file.

1. **Track.** `tfhd` names the track. A track that `moov` does not contain is corrupt_file / invalid_header
2. **Defaults.** The sample entry, duration, size and flags of a sample come from `trun` if it states them, else from `tfhd`, else from the `trex` of the track. If a value is stated nowhere, the result is corrupt_file / missing_required_box (`trex`). The first sample of a run takes the first-sample flags if `trun` states them
3. **Base.** The base of the data offsets is the base data offset of `tfhd` if it is stated. Otherwise it is the first byte of the `moof` if `tfhd` has the flag default-base-is-moof or if the track fragment is the first of its `moof`, and the end of the data of the preceding track fragment for all others
4. **Position.** A run starts at the base plus its data offset. Without a data offset it follows the preceding run of the track fragment, and the first run starts at the base
5. **Composition offsets** are read as signed 32-bit integers in both versions of `trun`, for the reason of §3.3-5
6. **Flags.** A sample is a sync sample if the flag sample_is_non_sync_sample is 0. The byte of `sdtp` is formed from is_leading, sample_depends_on, sample_is_depended_on and sample_has_redundancy
7. **Decode time.** Without `tfdt` a fragment continues where the track ends. With `tfdt` its first sample has the stated decode time (behavior). If the track has samples before it, the last of them ends there: its duration becomes longer (a gap) or shorter (an overlap). A decode time before that of the preceding sample is corrupt_file / invalid_header, a gap that no 32-bit duration can state unsupported_format / unsupported_format
8. **Empty duration.** A track fragment with the flag duration-is-empty and no run lengthens the track by the default duration
9. **Sample groups.** An `sbgp` in a track fragment continues the assignment of the track. Numbers above 65536 mean descriptions that only this fragment has (`sgpd` in `traf`); such a group is not used and counts as not carried over, as does every other box in a fragment that is not named here
10. `sidx`, `mfra` and `styp` are not used. They repeat positions that the fragments themselves state

### 3.5 What Must Hold for Every Track

- Every sample lies within the file. Otherwise the result is corrupt_file / truncated
- A track has at most as many samples as the file has bytes, and at most 2³² − 1. Otherwise the result is corrupt_file / invalid_header. This keeps a crafted count of a few bytes from exhausting memory or time
- The model is as compact as the tables of the file. It **must not** need memory per sample for tracks whose samples are all alike (PCM has one sample per audio frame, 172.8 million per hour at 48 kHz)

### 3.6 Files of Other Formats

A Matroska or WebM file (matroska-spec.md), an MPEG transport stream (mpegts-spec.md), a FLAC file (flac-spec.md), a file of frames of AC-3, E-AC-3 or AAC (ac3-spec.md §3) an AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF or AU file (containers-spec.md) and a file with pictures in JPEG, PNG, GIF, WebP or JPEG 2000 (image-spec.md §3) are read as the movie that is equivalent to them: the reader describes the file with the boxes of §3, and every rule of this document applies to them. **Where the specification of a component says MP4/MOV for an input, these formats are included.** Only the following differ:

- The reports state the format and the size of the file itself, and `unrecognized_bytes` is what lies behind the end of the recording. Programs that write a file state these bytes in `not_carried_over`
- A file with a single picture has no duration. Only components that need none accept it: probe, analyze and frame
- A transport stream is not one run of bytes. The places in the movie are those in its streams
- What the format states and the movie cannot is in `not_carried_over`
- A track whose codec has no sample entry in MP4 gets an entry of the private type `mkv `. It can be described, but is not written: remux, cut, join and convert return unsupported_format / unsupported_codec if they would have to copy it to an MP4 file. A Matroska file can hold it (matroska-spec.md §8)

## 4. The Timeline

### 4.1 Presented Parts

The edit list states which parts of the media the movie plays, and when. A **piece** is a part of the media that is played without interruption: a start and an end in movie time, and the media time at its start.

1. An edit with a media_time below 0 is an empty edit: the movie plays nothing for its length
2. An edit whose media_rate is not 1.0 plays the media at another speed. Its piece lasts as long as the edit. What can be written from such a track is stated in §5.1
3. An edit of length 0 reaches to the end of the media if it is the last one of the list (behavior). In front of other edits it plays nothing: played to the end, it would lie on top of the edits that follow. No source decides this case
4. A piece begins at the earliest where the media begins and ends at the latest where it ends. What an edit states beyond that plays nothing. A piece without a length plays nothing either, except for a last picture without a duration (below)
5. Without an edit list, or with one that has no entries, the track is one piece: the whole media, at the movie time that equals its media time
6. **Samples of the encoder.** An encoder puts samples in front of the recording (priming) and behind it (padding). An edit list that states them leaves them out by the rules 1 to 5. Files for music often state them in `iTunSMPB` instead: an item `----` in `moov/udta/meta/ilst` whose `mean` is `com.apple.iTunes` and whose `name` is `iTunSMPB` (behavior). Its text consists of hexadecimal numbers with spaces between them. The second is the number of units in front of the recording, the third the number behind it, and the fourth the length of the recording, all in units of the media timescale. The others are ignored
   - **Whether the numbers fit.** They are used only if the file has exactly one such item and exactly one sound track, if the recording is longer than 0, and if the three numbers add up to the length of the media exactly. Otherwise they describe other samples than those of the file, for example because a program has cut the sound and copied the item
   - **What decides.** The item applies if the track has no edit list. It also applies if only one edit plays something, at normal speed and from the start of the media on, and the track has no sample groups of the type `roll`: such an edit list does not say where the recording begins (§2). Every other edit list decides on its own
   - **Result.** The piece begins when it would begin without the item, but with the first unit of the recording. It ends with the edit, and at the latest with the recording
7. **Nothing is assumed** that the file does not state. If it says nothing about samples of the encoder, the movie plays them (§12-6)

The media time of a sample is its composition time: decode time plus composition offset. The media begins with the earliest composition time. **A picture is shown until the next one in presentation order appears**; the last one until the latest end of a sample. The duration of a sample is a difference between decode times and says nothing about how long the picture is shown once pictures are reordered. For sound, both readings are the same.

**A last picture without a duration.** The last picture in presentation order can appear exactly when the media ends. Its duration is 0, so the file does not state how long it is shown. The movie shows it if the last piece of the track reaches the end of the media, also if this piece ends exactly there, and also if it consists of nothing but this time. Nothing follows the picture, so it stays on the screen: it is the answer to every question for the picture at this time or later. Its end is its start, so it adds nothing to the time for which the track plays. At the end of any other piece it is not shown, because the next piece or a pause takes its place at once. The same is true for every other picture without a duration: the next one replaces it at once. Readers differ here (§2). With this rule, no picture is lost without a word, and the writers state it in a way that leaves no choice (§5.3). Sound that lasts for no time is not heard.

### 4.2 Recordings That Do Not Start at 0

The first fragment of a live recording can state a decode time of hours or, counted from 1970, of decades. A recording has a **start time** if the file is fragmented, `moov` describes no samples, and the first decode time of every track with samples is later than 0. It is the earliest time at which a track plays something. It is subtracted from the movie time of all tracks alike, so their offsets from each other stay. The start time is stated in the report (`start_time`). In all other files it is 0.

### 4.3 Arithmetic

Times are compared as exact fractions. The reference implementation counts all times of an operation in units of 1/n second, where n is the least common multiple of all timescales involved. If n would exceed 2⁶², n is 10¹²; each time is then rounded to 1 picosecond.

### 4.4 Components That Go Through All Samples Shown

An edit list can repeat the media as often as it has entries. A small file can therefore show more samples than any program can go through. A component whose work grows with what the movie shows **must** refuse a track as unsupported_format / unsupported_edit_list if this is more than 2²⁴ (16,777,216) more than the track has samples. What is counted depends on the component:

- black, the key frame map of analyze, and cut for the track that decides its range (cut-extract-join-spec.md §4.2) go through single samples. Each sample shown counts. For pictures, this is 77 hours at 60 per second in repeated parts alone
- The components that write files compare all samples that the output is to show (§6). If all composition offsets of a track are the same, samples of the same duration that follow each other are compared in one step and count as one. Only the part of the input that is copied counts. Uncompressed sound has 48,000 samples per second and more. Counted one by one, less than six minutes of repetition would reach the limit

## 5. Writing

### 5.1 Input Contract

- A track is copied if its samples are complete by themselves. By the type in `hdlr` these are `vide`, `soun`, `text`, `sbtl`, `subt` and `clcp` (subtitles and chapters), `tmcd` (timecode) and `meta` (timed metadata). A track of any other type is unsupported_format / unsupported_track_type. A hint track, for example, contains instructions that point at samples of other tracks by their number
- cut and join play samples at other times than the input does. So they copy subtitles and chapters only if the sample entry is `tx3g`, `text`, `wvtt`, `c608` or `c708`. The documents of `stpp` (TTML) state times that count from the start of the track. EBU Tech 3381 says so for EBU-TT-D (only an excerpt was read, and ISO/IEC 14496-30 was not). They would be wrong after the move, without a word. Samples of other types can do the same. remux copies them, because nothing moves
- The codec is not examined. Samples are copied as they are, and the output keeps the container family of the input (§5.4), so an entry that is right in the input is right in the output
- Encrypted tracks (sample entries `encv`, `enca`, `encs`, `enct`) are unsupported_format / unsupported_combination. Their samples cannot be used without boxes that contain positions in the file and that are not rebuilt
- A track whose packets hold more than one frame (§3.3-8) is unsupported_format / unsupported_combination. The writer would state packets and their sizes, beside a sample entry that calls for frames, and it is not known how other readers take that
- A file in which no track has a sample is unsupported_format / no_samples. An initialization segment alone is such a file. A single track without samples is kept as it is
- A track that plays a part at another speed (§4.1-2) is unsupported_format / unsupported_edit_list wherever its edit list would have to be written anew. That is always the case for cut and join, and for remux and extract if the input is fragmented
- The other conditions are stated in the specification of each component

remux and extract play an input from its start to its end. If it is not fragmented, everything in it that refers to sample numbers or times stays valid. This case is called **verbatim** below.

### 5.2 Samples

1. The bytes of each sample are copied unchanged
2. Its size, duration, composition offset, sync flag, sample entry and `sdtp` byte stay the same, with three exceptions
   - The last sample of a part can last longer, so that the media of the next part does not overlap with it, or so that the media reaches the end of every piece. If the picture behind another one is not copied, that one is shown for longer than the durations state. A last picture without a duration that the output does not show gets one as well (§5.3)
   - A constant is added to all composition offsets of a track if its edit list would otherwise have to begin in front of the first decode time
   - The first and the last sample of a part of a **divisible** track last only as long as the output shows them. A track is divisible if each of its samples can be shown by itself and for any part of its time: its sample entries are `tx3g`, `text` or `wvtt`, all samples are sync samples, and none has a composition offset. That holds for most subtitles and chapters. It does not hold for a timecode, which counts from the start of its sample, nor for timed metadata, where one sample can contain several values, spread over its time. The first sample keeps its duration if its text states times of its own (`krok` in `tx3g` and `text`; `ctim` or a time in the text of a cue in `wvtt`), or if its content is not understood. Readers do not agree on an edit that begins inside such a sample (§2), and without this exception the edit list would need one. A sample lasts for at least one unit of the media timescale. In the verbatim case nothing is shortened
3. The tables are always written from the model. An input that states the same in another way, such as `stz2` instead of `stsz` or several runs of the same duration, gives the shortest tables. `ctts` is written if an offset is not 0. It has version 0 if none is negative or if the structures are those of QuickTime (§5.4), else version 1. `stss` is written unless all samples are sync samples. `sdtp` is written if one of its bytes is not 0. `co64` replaces `stco` if a position needs more than 32 bits
4. Where a part of another input follows, a decoder keeps the parameter sets of H.264 and HEVC that arrived with the pictures so far. If an earlier input has replaced a set of the sample entry in this way, the first sample of the next input **must** bring that set again. Otherwise its pictures would be decoded with the parameters of another file, and the result is invalid_argument / incompatible_streams with the field `parameter_sets`

### 5.3 Edit List and Timescale

- In the verbatim case, `elst` is copied byte by byte, and the movie timescale stays
- Otherwise the edit list is written from the pieces: an empty edit where a track has nothing to play, else the start within the media, rounded to the nearest unit of the media timescale. If the result is what the track plays without an edit list, none is written. A track with samples that plays nothing gets a single empty edit, since without one it would play everything
- **Timecodes.** A sample of a timecode track states the number of the frame with which it begins, and the frames in it are counted from there (Apple, QuickTime File Format, "Timecode sample data"). So a sample must not be shortened in front. The edit list begins inside it, and the counting goes on as in the input
- **A last picture without a duration** (§4.1). Readers differ if the last edit ends exactly when it appears (§2), so an output that leaves this open is never written. If the output is to show the picture, the last edit ends one unit of the movie timescale later than the picture appears. If it is not to show it, for example because the picture appears behind the range of cut, the picture gets a duration of one unit of the media timescale. It then appears in front of the end of the media, and every reader leaves it out like any other picture that appears behind the last edit
- **Where the sound begins.** Apple's software takes an edit list of AAC as it is only if the track has sample groups of the type `roll` as well. Otherwise it assumes that 2112 samples of the encoder follow the start of the edit list (§2). So what an input states has to be complete in the output, and what all inputs leave open has to stay open. An input states where the sound of a track begins if the track has such sample groups, if `iTunSMPB` applies to it (§4.1-6), or if its first piece begins behind the start of the media. If this holds for one of the inputs of a track of AAC, and the case is not verbatim, the output **must** have an edit list for this track, even if it plays the same without one, and sample groups of the type `roll` for all samples (§5.4)
- **Joints.** Two pieces that follow each other in time and in the media become one edit, so that a joined video is played without a seek. The joint then lies at a whole unit of the media timescale, at most half a unit from its exact place. This is counted from the start of the merged edit, so errors do not add up from joint to joint. It is done only if the joint is exact or half a unit is at most 1 ms (a timescale of at least 500)
- The movie timescale is the first of these that states the boundaries of all edits exactly: that of the first input, the least common multiple of the timescales of the tracks, that of the tracks and all inputs, the smallest multiple of the last one that is at least 500, each if it fits into 32 bits. If the output shows a last picture without a duration, only values of at least 500 are taken, so that the unit by which the last edit is longer is at most 2 ms. If none does, it is the greatest of all timescales, and each boundary is rounded to the nearest unit by itself
- `tkhd` states the length of the edit list, or of the media if there is none, `mvhd` the greatest length of all tracks, `mdhd` the sum of the durations. A box gets version 1 if one of its times needs more than 32 bits. All other fields of these boxes stay, among them creation and modification time

### 5.4 Boxes

Nothing is dropped without being named in the report (`not_carried_over`, §7).

| Box | Rule |
|---|---|
| `ftyp` | Copied. The output gets a new one if the input has none or is fragmented (brands such as `dash` and `cmfc` promise fragments), and always with extract: `isom`, with extract `M4A `, as major brand, version 512, and the brands `isom`, `iso2`, `avc1` with H.264, `av01` with AV1, `iso4` with negative composition offsets, `mp41` except for extract. A QuickTime file stays a QuickTime file (major brand `qt  `): its sample entries have a structure that an MP4 brand would misstate. Without `ftyp`, the structures are those of QuickTime if the `hdlr` of a track names the component type `mhlr` |
| `mvex`, `moof`, `styp`, `sidx`, `ssix`, `mfra`, `pdin`, `free`, `skip`, `wide`, `pnot` | Not written. They describe the layout of the input, not its content, and are not named in the report |
| Top-level `uuid` and `meta` | Copied behind `ftyp`. Cameras store shooting data there |
| Other boxes at the top level, such as `emsg` and `prft` | Not carried over. They refer to a place between fragments |
| `meta` that contains `iloc`, at any place | Not carried over. It states positions in the input |
| `stsd` | Copied byte by byte. For join, cut-extract-join-spec.md §6.1 permits different bit rates |
| `sbgp`, `sgpd` (sample groups) | Copied in the verbatim case. Otherwise the assignment is rebuilt for the samples of the output, if the descriptions of all inputs are identical and have version 0 or 1. Where §5.3 requires groups of the type `roll` and this does not give them for every input, new ones take the place of those of the inputs, which are then not named in the report: an `sgpd` of version 1 with one description, the greatest distance that an input states and at least 1, and an `sbgp` that assigns it to all samples |
| `cslg` | Copied in the verbatim case, else computed |
| `tref` | References to tracks that the output does not contain are removed |
| `saiz`, `saio` | Not carried over. They contain positions in the input |
| Other boxes in `stbl` | Copied in the verbatim case. Otherwise not carried over, since they refer to sample numbers |
| `chpl` (chapter marks), in `moov` or in `udta` of `moov` | Copied by remux and extract. In the outputs of cut and join the box of the first input has the marks of all parts, each at the time at which the output plays what it marks. A chapter that runs when a part begins, begins with this part. A chapter that would last for no time, in units of 100 ns, is left out. A part ends where the next one begins, in these units as well. If a part begins without a chapter, that of the part in front of it goes on. The box is not carried over if one of the inputs has marks of another version than 1, or marks out of order or beyond the end of the box, or if there would be more than 255 of them. If the first input has none, the marks of the others are not carried over. A second box `chpl` and one at another place are not carried over by cut and join |
| `iTunSMPB` (§4.1-6), in `udta` of the movie or of a track | Copied in the verbatim case if the output has as many sound tracks as the input. Otherwise not carried over: its numbers would be those of other samples. The items beside it are copied |
| All other boxes in `moov`, at any depth | Copied byte by byte. join takes them from the first input |

Tracks that extract does not select are not named one by one; the report states how many tracks the input has.

### 5.5 Layout

- The samples of all tracks are interleaved in the order of time. A chunk holds at most 0.5 seconds of one track, so a player finds the sound near the picture when it reads the file from the start
- With faststart the order is `ftyp`, copied top-level boxes, `moov`, `mdat`, otherwise `mdat` comes before `moov`. `mdat` contains the samples and nothing else, each one once, without gaps
- The media is copied in blocks. The memory needed **must not** grow with the size of the media data

### 5.6 Putting the File in Place

1. The output is written to a new file in the folder of the output path. Its name is the output path, the process number and `.part`, with a counter if this name exists. The next name is also tried if the system says that permission is missing, because Windows says so while a file with the name is being deleted ([DeleteFileW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-deletefilew)). An existing file is never overwritten or deleted for this
2. After the exit verification (§6) the file is flushed to the storage medium and gets the name of the output. With `--overwrite` it is renamed: an existing output is replaced by the renaming itself, so there is no moment without either file. Without `--overwrite` it gets the name only if nothing has this name by then, and the check and the naming **must** be one operation. An output that another program has created since the check before the work is io_error / output_exists, and is not touched. Of several programs that finish the same output at the same time, one reports success, and the output is its file
3. (behavior) Giving a file a second name (a hard link) is such an operation on Linux, macOS and Windows. Some file systems know no second names, for example exFAT, which is usual on USB sticks and memory cards. There an empty file takes the name, which fails if anything has it, and is then replaced by the renaming. What another program has put in its place by then is not replaced, and the result is io_error / output_exists. This check and the renaming are two operations, so a small gap remains towards a program that overwrites. For this moment the output is an empty file, and it stays if the process is stopped just then
4. (behavior) If the answer of a network drive is lost, the request for the second name can be repeated, and then fails although the first one has succeeded. On Linux and macOS the number of names of the file tells this case apart, as the manual of `open` advises for NFS
5. (behavior) A program that watches a folder on Linux usually waits until a file is renamed or closed after writing (`IN_MOVED_TO`, `IN_CLOSE_WRITE`). A second name is neither. The output is therefore opened for writing once more and closed. An empty file that has taken the name is closed only after it is replaced, so that nothing announces it
6. If anything fails before that, the new file is deleted, and an existing output stays as it was

Where another specification speaks of renaming the temporary file, it means this step.

## 6. Exit Verification

The written file is opened anew with the reader of §3 and compared with the inputs. If one check fails, or if the written file cannot be read, the result is verification_failed / mismatch, and no output is left behind. `details` lists the failed checks with the expected and the actual value. The checks run in the component itself, without another program, so probe_unavailable does not occur.

Per track:

| Check | Rule |
|---|---|
| `codec_type`, `codec_name`, and `width`, `height` or `sample_rate`, `channels` | Those of the input |
| `samples` or `sample_count` | The number of samples that were to be copied |
| `payload_digest` | The digest of the bytes of all samples, one after the other, read from the written file at the positions that its tables state, equals the digest of the bytes read from the input. `sample_table` compares the sizes, so that together the two checks compare every sample |
| `sample_table` | Every sample has the size, duration, composition offset, sync flag, sample entry, `sdtp` byte and sample groups of its original, with the exceptions of §5.2-2. In a divisible track, the first sample of a part may be shorter, and the last one may have any duration; `presentation` compares how long both are shown. New groups of the type `roll` (§5.4) apply to all samples. A `cslg` that is written anew states the range of the offsets and times of these samples |
| `presentation` | Every sample is played at the time at which the input plays it, shifted as the component's specification states. The input side is computed from the edit lists of the inputs, the output side from the edit list of the written file. If the last edit ends exactly when a last picture without a duration appears, the check fails, since readers differ there (§5.3). In the verbatim case the two edit lists are the same; otherwise all edits have the speed 1.0 and begin within the media, and there is an edit list where §5.3 requires one |
| `duration` | The time for which the track is to play media, within 0.05 seconds |
| `sample_entries` | `stsd` has the bytes that the inputs require |
| `starts_with_keyframe` (cut and join, video) | Whether the first copied sample is a sync sample in the input |

Per file:

| Check | Rule |
|---|---|
| `stream_count` | The number of tracks that were to be written |
| `format.duration` | The length that the output was to have, within 0.05 seconds |
| `header_times` | `mvhd`, `tkhd` and `mdhd` state the durations that follow from the samples and edit lists of the written file, and the movie timescale is one of those of §5.3 |
| `box_versions` | The versions of the headers and tables are those that their content requires (§5.2-3, §5.3), and the flags of the tables are 0. The reader of §3 accepts more than other readers do, so a wrong version would not show elsewhere |
| `file_type` | `ftyp` is as §5.4 states |
| `chapter_marks` (cut and join, if the output has `chpl`) | The marks are those of §5.4, and the box contains nothing else |
| `carried_boxes` | The boxes that §5.4 copies have the bytes of the input, no box is there that the input does not have, except for new groups of the type `roll`, and none is missing except those named in the report. A box that §5.4 does not carry over is not there, even if it is that of the input |
| `mdat_payload_size` | The payload of `mdat` equals the sum of all sample sizes |
| `faststart` (`output.faststart` in cut and join) | `moov` lies before `mdat` exactly if this was requested |
| `output_size` | The file has as many bytes as were written |

**Tolerance of `presentation`.** The times **must** be equal, except where the file cannot state them: where a boundary of an edit is no whole unit of the movie timescale, by one such unit; where the start within the media is no whole unit of the media timescale, or where a piece goes on with the media of the one in front of it and the joint is none, by half a unit of it. The tolerance of a track is the sum of the two.

- **Rounded edges.** A little of a neighboring sample can be missing at such an edge, or be there in addition. A sample that is shown for no longer than the tolerance may therefore be there on one side only. Between two samples that are alike, such samples may last for twice the tolerance in sum, on each side, since two rounded edges can meet
- **A last picture without a duration must not** be missing. It may end up to two units of the movie timescale later than in the input (§5.3)
- **One sample in two pieces.** If one side shows a sample in two pieces that follow each other without a gap, and the other side in one, it is compared as one

**What is certain.** For a small file with video and sound, and for its join with itself, every single byte of the output was changed in three ways. The verification **must** reject every one of these files (§10-3).

**What this verification cannot find:** a rule of the file format that reader and writer misread alike, and a sample that is damaged in the input. The first is the subject of the conformance tests with programs that do not derive from OMVA (§10-1).

## 7. Report

The reports of the four writers contain, in addition to the fields of their own specifications:

| Field | Meaning |
|---|---|
| `start_time` (per input) | The start time of §4.2 in seconds |
| `unreferenced_media_bytes` (per input) | Bytes in the `mdat` boxes of the input that belong to no sample of any track. Such bytes are not in the output |
| `not_carried_over` | Paths of the boxes of the input that are not in the output, such as `moov/trak[1]/mdia/minf/stbl/subs`. The number of a track is its index in the input, from 0. `uuid`, `sgpd` and `sbgp` are followed by the identifier or type in parentheses, and an item of iTunes with a name of its own is followed by that name: `----(iTunSMPB)`. Empty if there are none |

- XML: `start_time` and `unreferenced_media_bytes` are attributes of `input`; each path is an element `<not_carried_over path="…"/>`
- CSV: the two values follow at the end of the row `input`; each path is a row `not_carried_over,<path>`

## 8. Errors

Codes referenced from the OMVA Error Taxonomy Registry 0.8: `file_not_found`, `io_error`, `output_exists`, `write_failed` (§4.1); `unsupported_format`, `unsupported_track_type`, `unsupported_combination` (§4.3); `truncated`, `invalid_header`, `missing_required_box` (§4.4); `incompatible_streams` (§4.5); `mismatch` (§4.6). The conditions are those of §3 to §6.

- `io_error`: a failure to read an input or the written file
- `write_failed`: the output cannot be created, written, flushed or renamed
- `unsupported_format` also covers an output that needs a time or size which no field of the format can state

Codes that this specification introduces in the Registry, all unsupported_format: `external_media_data` (§3.2), `no_samples` and `unsupported_edit_list` (§5.1).

## 9. Comparison with ffmpeg

Measured with ffmpeg 9.1 on 2026-12-23 and 2026-12-24. The figures of the components are in stage2-spec.md §11 and cut-extract-join-spec.md §9.

- **Better:** the written file is read back and compared sample by sample; ffmpeg has no such check. Boxes and media data that are left behind are named. A second `moov`, a table that ends early and media in another file are refused instead of being read as far as possible
- **Better: samples of the encoder.** ffmpeg uses the numbers of `iTunSMPB` without a comparison with the media. In a file that states 5000 samples of padding instead of 264, it left out 4,736 samples of the recording without a message. It takes the priming off the length of an edit: one over the whole recording ends 2,112 samples early
- **Not better:** ffmpeg reads damaged files as far as they go, which helps when a recording broke off. OMVA refuses them (§12-2). ffmpeg reads many more containers
- **Slower:** the exit verification reads the output once more. A file of 4.4 GB took 7.8 seconds with remux and 4.0 seconds with ffmpeg (`-c copy -movflags +faststart`)

## 10. Conformance Testing

1. **Fragments equal the original.** A progressive file and fragmented files made from it by ffmpeg and by GPAC **must** give outputs with the same packets (bytes, decode and composition times), compared with ffprobe and with a second reader that does not derive from ffmpeg. The fragmented files cover: samples in the first fragment only and in `moov` as well, base data offset, default-base-is-moof, one track fragment per `moof`, one fragment per sample, omitted headers, negative composition offsets, and a start time later than 0
2. **Rules by hand.** For each rule of §3.3, §3.4 and §4.1, a file built byte by byte, with the expected positions and times written down in the test
3. **Planted writer defects.** Outputs with a wrong chunk position, duration, composition offset, sync sample, sample entry, edit list, timescale, header, brand or media byte **must** each fail the exit verification. In a small output, every single byte is changed
4. **Refusals.** For each refusal of §3 and §5.1, a file that triggers it
5. **Long durations.** A movie timescale and length whose product needs more than 32 bits, and an output of more than 4 GiB
6. **Damaged files.** Files with random damage outside of the media data **must** lead to a stated error or to an output that passes its verification, never to a crash, a hang, or memory beyond the size of the tables. The run for this version covered more than 5 million files
7. **Apple's software.** Files that `afconvert` writes on macOS, and the outputs of the components made from them, **must** play the same with AVFoundation and with decode, from the first sample to the last. The cases of §4.1-6 and §5.3 are among them. In the outputs made from files of ffmpeg, the sound **must** have the same length and place with both

8. **Random movies.** Small movies with random durations, composition offsets, edit lists and timescales go through remux, extract, cut and join. Nothing is wrong with these files, so none of the outputs **may** fail the exit verification: either the writer or the verification would be wrong

2 to 5 are unit tests of the library and `tests/writers.rs`, 8 is `tests/random_movies.rs`. They need no other program and run with `cargo test`. 7 is `tests/apple/run_tests.py`, which runs on macOS only.

## 11. Versioning

A change of a rule in §3 or §4 changes what the components return for the same file and raises the version of this document and of the components that use it.

## 12. Open Issues

1. **Three readers remain.** Resolved in v0.4: frame, black and analyze read with the model
2. **Recordings that broke off.** A fragmented recording is meant to be readable up to its last complete fragment. This version refuses it as truncated, like any other damaged file. Rescuing it belongs to branch 5 of stage2-spec.md §9 (repair)
3. **The text of the standard.** The rules marked "(behavior)" and the quotations are to be checked against ISO/IEC 14496-12 itself
4. **Sample groups in fragments.** If a track fragment brings its own `sgpd`, the sample groups of the track are not carried over but named in the report
5. **QuickTime input stays QuickTime.** remux of a MOV file gives a file with the brand `qt  ` and the sample entries of QuickTime, also under a name that ends in `.mp4`. ffmpeg rewrites the entries to those of MP4. Players that accept only MP4 can refuse the output of OMVA
6. **Samples of the encoder that no file states.** If a track of AAC has neither an edit list nor `iTunSMPB`, Apple's software leaves out 2112 samples. OMVA plays them. Other encoders put other numbers of samples in front, for example 1024 (ffmpeg) or 2048 (fdkaac), and nothing in the file says which encoder it was. decode says that the file states nothing (`trim_source`). Whether an option should choose a number is undecided. An edit list without sample groups is a similar case: Apple's software leaves out 2112 samples more than it states, while OMVA and ffmpeg follow it. ffmpeg 9.1 writes its fragmented files in this way, so Apple's software plays their sound 48 ms early at 44.1 kHz. In the output of remux it is at its place (§5.3)

## Change History

- v0.14 (2027-01-02): files in AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU are read (§3.6). Samples of equal size are written with one size for all of them in `stsz`
- v0.13 (2027-01-02): files in GIF, WebP and JPEG 2000 are read (§3.6)
- v0.12 (2027-01-02): files with a single picture in JPEG or PNG are read (§3.6)
- v0.11 (2027-01-02): files of frames of AC-3, E-AC-3 and AAC are read (§3.6)
- v0.10 (2027-01-01): FLAC files are read (§3.6)
- v0.9 (2027-01-01): MPEG transport streams are read (§3.6)
- v0.8 (2027-01-01): Matroska and WebM files are read (§3.6)
- v0.7 (2026-12-25): Subtitles, chapters, timecodes and timed metadata are copied, with the rules of §5.1, §5.2-2 and §5.3. cut and join still refuse subtitles whose samples state times from the start of the track (TTML). Until now a file with such a track was refused. The codec is not examined any more: remux had a list of combinations that it writes, and refused uncompressed sound and ProRes in QuickTime files, although cut and join copied them. cut and join move chapter marks (`chpl`) to their place in the output (§5.4). Until now cut left them out, and join kept those of the first input only. New check `chapter_marks`
- v0.6 (2026-12-25): The digest of the samples no longer contains their sizes, which `sample_table` compares anyway (§6). Samples that lie next to each other can therefore be read, copied and compared at once. For uncompressed sound, which has a sample per audio frame, cut needs about a thirteenth of the time. The files written are the same, the digests in the report are others
- v0.5 (2026-12-25): The check that the output does not exist and the naming are one operation (§5.6). Until now they were two, so that several programs that finished the same output at the same time could all report success although only the file of the last one was there. With four programs at a time this happened in 3 of 300 rounds in memory and in 91 of 300 on a volume with exFAT, and now in none
- v0.4 (2026-12-24): frame, black and the key frames of analyze read with the model (frame-extract-spec.md 0.3, black-spec.md 0.3, analyze-spec.md 0.5), so that no component has a reader of its own any more. New rule for components that go through all samples shown (§4.4); remux, cut, extract and join refuse such edit lists as well, which could keep them busy without end. New rule for a last picture without a duration (§4.1, §5.3): until now the model did not contain it, so that cut and join lost it without a word. The exit verification no longer refuses correct outputs of files whose edit list has several parts (§6)
- v0.3 (2026-12-24): `iTunSMPB` states which part of the media is the recording (§4.1-6). Until v0.2 it was not read: the sound of `.m4a` files that `afconvert` and fdkaac write began 2112 or 2048 samples (48 or 46 ms) late, and cut and join left an item in their output that described other samples. ffmpeg 9.1 therefore played 5,952 of 6,400 samples of a cut. An output of cut, join, or remux of a fragmented file states where AAC begins in the way that Apple's software requires (§5.3). Without that, this software leaves out the first 2112 samples of the recording
- v0.2 correction (2026-12-23): decode and the audio sections of analyze read with the model now (audio-decode-spec.md, version 0.4). §12-1 names the three readers that remain. No rule changed
- v0.2 (2026-12-23): probe reads with the model. Packets of compressed sound in old QuickTime files are samples of the model instead of an error (§3.3-8), but the writers refuse them (§5.1). If the sample entries of one track state different packets, the error is unsupported_format instead of unsupported_combination, which the registry defines for the container of an output. The times of a track without samples in its tables are not read (§3.3-1). Files with still images are unsupported_format (§3.1-3)
- v0.1 (2026-12-23): First version
