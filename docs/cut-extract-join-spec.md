# OMVA cut / extract / join Component Specification v0.6 Draft

Created 2026-12-23, revised 2026-12-25 (v0.4), 2027-01-01 (v0.5) and 2027-01-02 (v0.6). The three components of Stage 2 that copy samples without re-encoding, next to remux (stage2-spec.md). Until this version their behavior was described by their code alone. Reading, writing and the exit verification are stated in movie-model-spec.md; this document states what each component does with them. Error codes are those of the OMVA Error Taxonomy Registry 0.4.

Status: Draft. Reference implementation: `src/cut.rs`, `src/extract.rs`, `src/join.rs`.

## 1. Role and Responsibility

| Component | Responsibility |
|---|---|
| cut | Copies a range of time out of one file, with all tracks |
| extract | Copies one audio track into a file of its own |
| join | Plays several files one after another in one file |

None of them re-encodes. What this makes impossible is stated, not hidden: a cut that starts between two sync pictures contains pictures that it does not play (§4.2), and files with different encoder settings cannot be joined (§6.1).

## 2. Interface

```
cut     [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--lead-in hide|show] <input> --output <path> --start <seconds> [--end <seconds> | --duration <seconds>]
extract [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--track <n>] <input> --output <path>
join    [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> <input>... --output <path>
```

- `--format` selects the notation of the report (default json), `--no-faststart` places `moov` behind the media data, `--overwrite` permits replacing an existing output
- Times are decimal numbers of seconds that are not negative. `--track` counts the audio tracks from 1 (default 1)
- `--lead-in` decides about the pictures in front of the requested start that the decoder needs (§4.2, default `hide`)
- An argument that is missing, unknown or not a number, and `--end` together with `--duration`, are usage errors with exit code 2. A processing failure has exit code 1. Both are one line of JSON on stderr. The report goes to stdout with exit code 0

## 3. Checks Before Anything Is Written

In this order. The first one that fails ends the run.

1. (join) At least two inputs: invalid_argument / too_few_inputs
2. The output is not an input: io_error / output_is_input
3. The output does not exist, or `--overwrite` is given: io_error / output_exists
4. (extract) The output path does not end in `.wav`: unsupported_format / decode_required. The sound would have to be decoded first
5. The input is read by movie-model-spec.md §3, with the errors stated there
6. Every track is of a type that can be copied (movie-model-spec.md §5.1): unsupported_format / unsupported_track_type. `details` lists all tracks. extract examines audio tracks only
7. There is at least one track: unsupported_format / no_streams
8. The file is not encrypted and has samples (movie-model-spec.md §5.1)
9. The checks of §4.1, §5 and §6.1

What depends on the content of the samples or on the pieces to be written, such as another speed (movie-model-spec.md §5.1), an edit list that repeats the media too often (§4.4 there), a change of parameter sets (§5.2-4 there) and the exit verification, can fail only later. The output does not exist in that case either (§5.6 there).

Unlike remux, the three components do not limit the codecs (stage2-spec.md §4.1): they keep the type of the file, and with it the meaning of its sample entries.

## 4. cut

### 4.1 The Requested Range

- The **length of the input** is the latest time at which a track plays something
- An end that is not later than the start, and a duration of 0, are invalid_argument / invalid_range. A start that is not earlier than the length of the input is invalid_argument / range_out_of_bounds. An end behind the length of the input is moved to it
- A range that reaches the length of the input contains everything up to there, also a last picture without a duration, which appears exactly at the end (movie-model-spec.md §4.1)
- A requested time that differs by at most 0.5 microseconds from a time at which a picture appears or disappears is taken for that time. The report states times with six decimal places, so a time copied from a report means the picture it came from. The comparisons above are made with the times that result
- Requested times are compared to the nanosecond, even if the file counts time in much longer units. A requested time that lies further from a picture is never taken for it only because the file cannot state the difference

### 4.2 The Range That Is Cut

The first video track decides:

- **The lead-in.** Decoding can begin only at a sync picture. The output therefore contains the input from the time on at which the last sync picture at or before the requested start appears. Only pictures of the same piece count (movie-model-spec.md §4.1); if the piece has none before the requested start, it is the start of the piece. What lies between this time and the requested start is the lead-in
- **actual_start.** If the video plays something at the requested start, it is the time at which the picture that is on the screen then appears. If the video plays nothing at the requested start, because it begins later or pauses, it is the requested start, and there is no lead-in. With `--lead-in show`, actual_start is the beginning of the lead-in
- **actual_end** is the requested end. If a picture is shown at that time, it is the time at which this picture disappears: a picture that has appeared before the requested end is part of the result. So is a last picture without a duration, if it appears before the requested end or if the range reaches the length of the input. actual_end is never later than this length

Without video, both are the requested times.

The time of a picture is stated exactly. Any other time is rounded to the units that all timescales of the file have in common: 1/48000 s in a file with sound at 48 kHz and a movie timescale of 1000. If the start is then no longer earlier than the length of the input, or the end no longer later than the start, the errors of §4.1 follow.

With `--lead-in hide`, the edit lists of all tracks begin at actual_start. The lead-in is in the file, but not played. This has two consequences, which the caller has to know:

- **What was cut away is still in the file.** Whoever looks for it can see it, and a player that ignores edit lists plays it. The report states how much it is: `hidden_before`, `hidden_between` and `hidden_after` (§7). Something that must not be passed on is removed only by encoding again (§11-4)
- A player that starts the sound by its edit list and the pictures without theirs plays them apart by the length of the lead-in

With `--lead-in show`, no picture is hidden in front, and the result starts up to one interval of the sync pictures earlier than requested. That is the choice for players without edit lists.

### 4.3 What Each Track Gets

1. Every track plays in the output at time t exactly what it plays in the input at time actual_start + t, from 0 to actual_end − actual_start. A track that starts later than actual_start starts later in the output as well
2. The samples that are copied are those from the first to the last one played in the range or in the lead-in, in decoding order. In front of them come
   - for audio, the samples that the decoder needs to be in the right state: as many as the descriptions of the sample groups `roll` and `prol` state, otherwise 1; for MP3, as many as hold the 511 or 255 bytes of main data that a frame can reach back to, and two more (containers-spec.md §5); none for uncompressed sound
   - for every track, the samples from the last sync sample on
   - if a picture that is played appears in front of the sync picture it is decoded behind, the group of pictures before this one as well: such a picture can need it. That happens if the input begins with such a picture, as the output of a cut does that starts there
3. The samples in front, the lead-in, and pictures that are decoded in the range but shown behind it, are hidden by the edit list
4. If a picture would disappear earlier than in the input because the next one is not copied, the duration of the last sample is lengthened accordingly. This can be the last picture of the range or, if the edit list of the input has several parts, that of an earlier part
5. In subtitles and chapters, a sample whose time begins before the range or ends behind it is shown for the part of its time that lies within, and its duration says so (movie-model-spec.md §5.2-2). A subtitle that is on the screen at actual_start is there from the first picture on. No lead-in is copied for these tracks. Timecodes, timed metadata and texts that state times of their own, such as karaoke, go on as if they had not been cut: the sample is copied as it is, and the edit list begins inside it
6. The start within the media is a whole number of units of the track's timescale and is rounded to the nearest one. At 29.97 pictures per second the sound can shift by up to half an audio sample
7. A track that plays nothing in the range has no samples in the output. It stays in the file, so that the tracks keep their numbers and the output can be joined with others. If no track plays anything in the range, the result is invalid_argument / range_out_of_bounds

## 5. extract

- Without an audio track the result is unsupported_format / no_audio_track. A `--track` beyond the number of audio tracks, or 0, is invalid_argument / track_out_of_range. `details` lists the audio tracks
- A track without samples is unsupported_format / no_samples, even if other tracks have some
- All samples of the track are copied, with the edit list of the track. The other tracks are not examined, whatever their type is. A track that starts late in the input starts late in the output
- The output has the brand `M4A `; that of a QuickTime file stays a QuickTime file (movie-model-spec.md §5.4). The length in `mvhd` is the length of the track. The track is marked as enabled and as part of the movie in `tkhd`: some files switch off all audio tracks but one, and players skip a track that is switched off

## 6. join

### 6.1 Compatibility

The inputs **must** have the same number of tracks, and each track the same type, codec, timescale and sample entries as the track with the same number in the first input, and video tracks the same size and matrix in `tkhd` (a rotated recording cannot follow one that is not). Otherwise the result is invalid_argument / incompatible_streams. `details` states the input, the track, the field (`track_count`, `codec_type`, `codec_name`, `timescale`, `stsd` or `display`) and both values; for sample entries it names the boxes that differ (`differs_in`). This also applies to subtitles and timecodes: two recordings whose timecode entries name different reels cannot be joined (§11-1).

The same error with the field `parameter_sets` occurs if the pictures of one input would be decoded with the parameter sets of another (movie-model-spec.md §5.2-4).

Statements about the bit rate do not count as a difference: the box `btrt`, and bufferSizeDB, maxBitrate and avgBitrate in `esds`. Encoders write the measured rates there, so they differ between any two recordings, and no decoder needs them. If they differ, the output states the greatest buffer size and the greatest maximum, and the average over the whole output.

### 6.2 The Timeline

- Input k starts at the time O(k). O(1) is 0, and O(k+1) is O(k) plus the length of input k (§4.1)
- Every track plays at O(k) + t exactly what it plays in input k at time t. In particular, the samples that an audio encoder puts in front of the sound (priming) and behind it (padding) stay hidden at every joint, so **the sound does not move against the picture, however many files are joined**
- If the video of an input ends before the input does and another input follows, its last picture stays until that input starts. If the sound ends earlier, there is silence
- A last picture without a duration (movie-model-spec.md §4.1) stays until the next input starts as well. If that input starts exactly when this picture appears, it is not seen. At the end of the last input it is
- Every audio track with hidden samples gets one edit per input for this. A player that ignores edit lists plays priming and padding as well, and the sound falls behind by typically 20 to 50 milliseconds per joint. The samples cannot be left out instead: the decoder needs them for the first sound behind the joint
- What an input hides stays in the output, also the lead-in of a cut (§4.2). It lies between the parts that are played
- The video usually is one single edit, since its last picture stays and nothing in it is hidden. A joint then lies at most half a unit of the media timescale from its exact place, without adding up (movie-model-spec.md §5.3)
- Where an input does not hide the priming of its sound, the first frame of this input overlaps with the last frame of the input before it, as every two frames of AAC do. About 1,000 samples right behind the joint differ from those of the single files. That is inherent to joining without re-encoding
- If MP3 was cut without the frames that it needs in front, its first frames are silent. Behind another input they take the data of that one, and about 0.1 seconds sound wrong. No container can prevent this. `not_carried_over` names it with the number of frames (`input[k]/stream[n]: the silence of …`)

### 6.3 Boxes

`ftyp` and all boxes that movie-model-spec.md §5.4 copies come from the first input. Chapter marks (`chpl`) are those of all inputs, each at its time in the output (movie-model-spec.md §5.4). `iTunSMPB` is not among them, as its numbers describe one input only. Boxes of the other inputs that differ from those of the first are named in the report. In join, each path in `not_carried_over` starts with `input[k]/`, with k from 0. Creation times, track numbers and the like always differ between recordings and are not named.

## 7. Report

Common to all three: `output` (`path`, `size`, `faststart`), `streams[]` (`index`, `codec_name`, `codec_type`, `samples`, `duration`), `verified`, `checks[]` (`name`, `expected`, `actual`, `ok`), and the fields of movie-model-spec.md §7. `input` (cut, extract) and each element of `inputs[]` (join) have `path`, `format_name`, `duration`, `size`, `streams`, `start_time` and `unreferenced_media_bytes`.

| Component | Section | Fields |
|---|---|---|
| cut | `cut` | `requested_start`, `requested_end`, `requested_duration` (null if not given), `actual_start`, `actual_end`, `actual_duration`, `keyframe_before`, `keyframe_after`: the sync pictures around the requested start, null if there is none. `hidden_before`, `hidden_between`, `hidden_after`: for how long the media would play that the output contains in front of what it plays, between two parts of it, and behind it. The track with the most counts, and the samples that only an audio decoder needs count as well |
| extract | `extract` | `audio_tracks`, `selected_audio_track` (from 1), `selected_stream_index` (from 0, over all tracks), `codec_name` |
| join | `join` | `input_count`, `total_duration`. Each element of `inputs[]` also has `offset`, the time O(k) at which the input starts |

- `duration` of a stream is the time for which the track plays media. Times are in seconds with six decimal places
- XML: root element `cut_report`, `extract` or `join_report`, the section as the element `cut`, `selection` or `join`
- CSV: rows with a key in the first column (`input`, `output`, `cut.<field>`, `extract`, `join.<field>`, `stream`, `not_carried_over`, `check`, `verified`). New columns are added at the end of a row only

## 8. Exit Verification

The checks are those of movie-model-spec.md §6. The names of the checks per track start with `stream[i].` in cut and join. In extract, `sample_count`, `payload_digest`, `sample_table`, `presentation` and `sample_entries` start with `track0.`, the others with `stream0.`.

## 9. Comparison with ffmpeg

Measured with ffmpeg 9.1 from 2026-12-23 to 2026-12-25. The expected values are those of the input: the time at which each picture and sound sample is played there.

**cut.** 15 random ranges from three files with B pictures and AAC sound (H.264 at 29.97 and 60 pictures per second, HEVC at 25), one key frame every 2 seconds. ffmpeg with `-c copy`, the start in front of the input (`-ss` before `-i`) and behind it:

| | OMVA, `--lead-in show` | ffmpeg, `-ss` before `-i` | ffmpeg, `-ss` after `-i` |
|---|---|---|---|
| First picture, compared with the requested start | 0.009 to 1.749 s earlier, stated as `actual_start` | 0 to 0.031 s later | 0.253 to 1.841 s later; no picture at all in 6 of 15 |
| Cuts that lack pictures near the end | 0 of 15 | 7 of 15 (1 to 3 pictures each) | 6 of the other 9 |
| Sound against the picture | 0.00 ms | right in the tables; −31 to 0 ms as ffmpeg reads its own file | within 0.04 ms |

With `--lead-in hide`, the default since v0.3, 20 files were cut at 12 random times each: H.264, HEVC, AV1, VP9, MPEG-4, Motion JPEG and ProRes, among them files with open groups of pictures, a variable frame rate, negative composition offsets, fragments and one key frame in 10 seconds. ffmpeg 9.1 played each of the 240 results like the original from actual_start on, picture by picture and at the same times. The sound was the same sample by sample in all 90 cuts that were compared.

- **Better:** the first picture is the one on the screen at the requested time, no picture is lost at the end, the sound stays exactly where it was, and the report states what was cut and how much is hidden. ffmpeg leaves out the picture within which the range begins, and does not say that the file contains more than it plays
- **Level:** in both, what was cut away in front stays in the file up to the key frame

**Subtitles, chapters and timecodes.** A part of 3.0 to 9.0 s and one that begins inside a subtitle or chapter, cut by ffmpeg with `-ss` before `-i` and `-map 0 -c copy`. By the definition of the tables, both files state the beginnings that the input has.

- **Better:** in the output of OMVA, a subtitle that runs when the part begins is read with the time that is left by ffmpeg, MP4Box and AVFoundation alike. ffmpeg does not shorten the sample but begins an edit inside it. When ffmpeg reads this file, it shows the subtitle for 0.5 s instead of 1.8 s. The last subtitle stays in the file of ffmpeg for up to 2.3 s longer than in the input
- **Better:** without `-map 0`, ffmpeg does not copy the timecode of a camera, but writes a new one that begins where the first one began, so that every picture of the part has the timecode of another one. It says nothing about it. OMVA copies all tracks

**extract.** With `-vn -c copy`, both keep the late start of a sound track (0.348667 s in the test file). The sound ends at 2.670 s in the input and in the output of OMVA, and at 2.674 s in that of ffmpeg.

**join.** Compared with the concat demuxer (`-f concat -c copy`):

- 20 times the same clip of 3 seconds: the tone in each clip is at the exact place in the output of OMVA, sample by sample, and the length is 60.000 s. The output of ffmpeg is 60.023 s long, since the priming of the first clip is played. In both files the sound is at the right place relative to the picture
- Two clips that do not fit together (320×180 with 48 kHz stereo and 640×360 with 44.1 kHz mono): ffmpeg writes a file that declares the parameters of the first clip for everything and ends with exit code 0. OMVA refuses with incompatible_streams and names what differs
- Clips whose parameter sets change within the stream (§6.1): OMVA refuses them. ffmpeg repeats the sets in front of each IDR picture and joins them. This is a gap of OMVA (§11-3)
- Three times the same `.m4a` file of Apple's `afconvert`, 1.2 seconds long, which states the samples of the encoder in `iTunSMPB`: the output of OMVA has 158,760 samples, and every sound is at its exact place. ffmpeg plays the samples of the encoder at each joint. Its output has 165,624 samples, and the third clip is 6,864 samples (0.16 s) late

**Reading the results.** ffmpeg plays the rest of the last frame of an edit, although the edit ends earlier. With its decoder, a join of 20 clips therefore gives 2,661,580 samples instead of 2,646,000, with every clip at its right place. With several threads, ffmpeg 9.1 also gives wrong FLAC and ALAC samples behind an edit that starts inside a frame (4,096 and 16,384 samples; none with `-threads 1`). Neither is a property of the file. If an edit behind the first one begins inside a frame, ffmpeg leaves out this frame and plays the next one in its place. In joined files with sound of Apple's encoder, whose 2,112 samples of priming are no whole number of frames, it therefore plays every clip but the first 960 samples (22 ms) early. The distance does not add up as long as a player follows the times of the packets. AVFoundation, the framework behind Apple's players, plays such files correctly. Apple's `afconvert` plays only the first edit of a file, so only the first clip

If the parts of a joined file begin behind hidden pictures, as cuts with a lead-in do, and the video has B pictures, ffmpeg 9.1 shows the parts late. In 80 joins of three random cuts each, 22 were shown exactly (those without B pictures), 53 up to 0.12 s late, once 1.93 s in a file with a variable frame rate, and in 5 files with HEVC pictures were missing. AVFoundation reads the same kind of files, with H.264 and with HEVC, picture by picture at the right times (`tests/apple`). So the files are right, and it is ffmpeg that does not follow them. If the result of a join is to be processed with ffmpeg, cut the parts with `--lead-in show`

## 10. Conformance Testing

1. **Cut at every picture.** For a video with B pictures and for every number n of pictures, the output of a cut that ends between the pictures n and n + 1 decodes to exactly the first n pictures
2. **Start positions.** For every picture of the input and three times within each, the output plays from actual_start on what the input plays, and contains the samples from the sync picture on. With `--lead-in show` it plays from the sync picture on
3. **Sound after a cut.** The decoded sound of the output equals the decoded sound of the input between actual_start and actual_end, sample by sample. Without the samples in front (§4.3-2) the first 1024 samples of AAC would differ
4. **Late tracks.** A track that starts 0.48 seconds late does so in the outputs of cut, extract and join
5. **No drift.** In the output of a join of 20 clips with a tone at the same place in each, the distance of the tones equals the length of the clips, sample by sample
6. **Joined twice, cut from a join.** The outputs of join are valid inputs of cut and join and give the same pictures and sounds
7. **Bit rates.** Two files with the same encoder settings and different content can be joined; files whose sample entries differ in any other field cannot
8. **Parameter sets.** Files whose first picture would be decoded with the sets of another file are refused; files that bring their sets again are not
9. **Times between the units of the file.** With pictures at multiples of 1/30 s, a start 0.8 microseconds before a sync picture begins with the preceding one, and an end 0.8 microseconds after a picture has appeared includes it. At 0.4 microseconds, both mean the time of the picture. The sum of start and duration is not rounded before it is compared
10. **Other tracks.** Subtitles and chapters that begin before a part, end behind it, or lie outside, the timecode of a picture behind a cut, and chapter marks behind a cut and in a join. A hint track is refused
11. Refusals: every check of §3, §4.1, §5 and §6.1
12. The points of movie-model-spec.md §10, for all three components

`tests/writers.rs` runs the programs on files that are built byte by byte and needs no other program. `tests/apple` compares the pictures of cut and joined files with those of their inputs as AVFoundation, the framework behind Apple's players, reads and shows them, and what it reads as subtitles, chapters and timecodes. The suites in `tests/cut`, `tests/extract` and `tests/join` use ffmpeg.

## 11. Open Issues

1. **Other tracks.** Settled in v0.4 (§4.3-5). Two things stay open. A reader that ignores edit lists shows the timecode of the beginning of the sample behind a cut; to state the number of the first frame shown instead, the content of the sample would have to be changed. And files whose timecode or subtitle entries differ are not joined; a track can have several entries, but many readers use only the first one
2. Settled in v0.3: a track that plays nothing in the range of a cut stays as a track without samples (§4.3-7)
3. **Joining files with different settings.** The file format permits several sample entries per track. Many players do not support a change of the entry, so this is not done. For parameter sets alone (§6.1), a second sample entry or repeated sets in front of the first picture would be possible. Different timescales could be converted, with rounding
4. **An exact start without a lead-in.** Settled in v0.3 for players that follow edit lists (§4.2). An exact start for every player, and a file that no longer contains what was cut away, need the re-encoding of the pictures up to the next sync picture (Stage 4)
5. **Parameter sets in front of a cut.** If a stream changes its parameter sets between two sync pictures without repeating them at the next one, a cut from there lacks the new sets. cut does not examine this. None of the test files is of this kind
6. Settled in v0.4: cut and join move chapter marks to their place in the output (§6.3)

## Change History

- v0.6 (2027-01-02): the frames in front of MP3 sound are counted by their main data, and one more of them is kept. Until now, a part that began within MP3 sound of small frames, such as 32 kHz at a low variable bit rate, could begin with up to 23 ms of wrong sound. A part behind the end of MPEG audio is written to MP4 and MOV now; until now it was refused with mismatch. In Matroska it is still refused, because no frame states the layer. AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU files are read (containers-spec.md). join names MP3 frames without their data
- v0.5 (2027-01-01): the name of the output can lead to a Matroska or WebM file (matroska-spec.md §8)
- v0.4 (2026-12-25): subtitles, chapters, timecodes and timed metadata are copied, and subtitles and chapters are shortened to what the range shows (§4.3-5; movie-model-spec.md v0.7). Until now cut and join refused files with such tracks, and extract as well. cut and join move chapter marks (`chpl`). §4.3-5 and §4.3-6 are §4.3-6 and §4.3-7 now
- v0.3 (2026-12-25): cut starts with the picture that is on the screen at the requested time instead of the sync picture in front of it (§4.2). What only the decoder needs is hidden, and the report states how much that is (`hidden_before`, `hidden_between`, `hidden_after`). `--lead-in show` keeps the behavior until now. A track that plays nothing in the range no longer prevents the cut (§4.3-6): until now, a file whose sound ends before the picture could not be cut behind the end of the sound. If the input begins with a picture that appears in front of the sync picture it is decoded behind, the group before is copied as well (§4.3-2). Until now such a picture was lost
- v0.2 correction (2026-12-24): requested times are compared to the nanosecond (§4.1). Until now they were first rounded to the units of the file. In a file that counts time in milliseconds, a start 0.4 ms before a sync picture was taken for the time of this picture, and an end 0.4 ms after a picture had appeared left it out. The start and the duration were rounded one by one, so that an end could be off by one unit. A last picture without a duration is part of the output (§4.1, §4.2, §6.2; movie-model-spec.md §4.1). Until now cut and join lost it without a word, and joining files that show nothing but one such picture gave a file without any picture. Files whose edit list has several parts are no longer refused with verification_failed / mismatch, which happened if a picture in one of these parts stays longer than its duration states (§4.3-4), or if a joint lies within a unit
- v0.2 (2026-12-24): follows movie-model-spec.md v0.4. An edit list that repeats the media millions of times is refused (§4.4 there). If a file states only in `iTunSMPB` which part of its sound is the recording, cut and join take only that part, and the item is not copied. Until v0.1, the samples of the encoder were played, and the item stayed in the output with numbers that did not fit. An output whose inputs state where AAC begins has an edit list and sample groups that state it as well
- v0.1 (2026-12-23): First version. Compared with the behavior of the code until 2026-12-22: tracks keep their late start in cut; the last picture of a cut is no longer lost in videos with B pictures; sound does not drift in join; the last picture of an input is held in join; bit rates no longer prevent joining; without video, cut is exact instead of starting at an audio frame; inputs with several edits are accepted
