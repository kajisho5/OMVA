# OMVA cut / extract / join Component Specification v0.1 Draft

Created 2026-12-23. The three components of Stage 2 that copy samples without re-encoding, next to remux (stage2-spec.md). Until this version their behavior was described by their code alone. Reading, writing and the exit verification are stated in movie-model-spec.md; this document states what each component does with them. Error codes are those of the OMVA Error Taxonomy Registry 0.4.

Status: Draft. Reference implementation: `src/cut.rs`, `src/extract.rs`, `src/join.rs`.

## 1. Role and Responsibility

| Component | Responsibility |
|---|---|
| cut | Copies a range of time out of one file, with all tracks |
| extract | Copies one audio track into a file of its own |
| join | Plays several files one after another in one file |

None of them re-encodes. What this makes impossible is stated, not hidden: a cut starts at a sync picture (§4.2), and files with different encoder settings cannot be joined (§6.1).

## 2. Interface

```
cut     [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path> --start <seconds> [--end <seconds> | --duration <seconds>]
extract [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--track <n>] <input> --output <path>
join    [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> <input>... --output <path>
```

- `--format` selects the notation of the report (default json), `--no-faststart` places `moov` behind the media data, `--overwrite` permits replacing an existing output
- Times are decimal numbers of seconds that are not negative. `--track` counts the audio tracks from 1 (default 1)
- An argument that is missing, unknown or not a number, and `--end` together with `--duration`, are usage errors: one line on stderr, exit code 2. A processing failure is one line of JSON on stderr with exit code 1. The report goes to stdout with exit code 0

## 3. Checks Before Anything Is Written

In this order. The first one that fails ends the run.

1. (join) At least two inputs: invalid_argument / too_few_inputs
2. The output is not an input: io_error / output_is_input
3. The output does not exist, or `--overwrite` is given: io_error / output_exists
4. (extract) The output path does not end in `.wav`: unsupported_format / decode_required. The sound would have to be decoded first
5. The input is read by movie-model-spec.md §3, with the errors stated there
6. Every track is video or audio: unsupported_format / unsupported_track_type. `details` lists all tracks
7. There is at least one track: unsupported_format / no_streams
8. The input contract of movie-model-spec.md §5.1
9. The checks of §4.1, §5 and §6.1

Unlike remux, the three components do not limit the codecs (stage2-spec.md §4.1): they keep the type of the file, and with it the meaning of its sample entries.

## 4. cut

### 4.1 The Requested Range

- The **length of the input** is the latest time at which a track plays something
- An end that is not later than the start, and a duration of 0, are invalid_argument / invalid_range. A start that is not earlier than the length of the input is invalid_argument / range_out_of_bounds. An end behind the length of the input is moved to it
- A requested time that differs by at most 0.5 microseconds from a time at which a picture appears or disappears is taken for that time. The report states times with six decimal places, so a time copied from a report means the picture it came from

### 4.2 The Range That Is Cut

The first video track decides:

- **actual_start** is the time of the last sync picture that appears at or before the requested start. Decoding can begin only there. If there is none, because the video starts later, it is the requested start
- **actual_end** is the requested end. If a picture is shown at that time, it is the time at which this picture disappears: a picture that has appeared before the requested end is part of the result

Without video, both are exactly the requested times.

The samples between the sync picture and the requested start are played, and the report states actual_start. Hiding them by an edit list would be exact, but many players show hidden pictures, so the caller would not get what the report promises.

### 4.3 What Each Track Gets

1. Every track plays in the output at time t exactly what it plays in the input at time actual_start + t, from 0 to actual_end − actual_start. A track that starts later than actual_start starts later in the output as well
2. The samples that are copied are those from the first to the last one played in the range, in decoding order. In front of them come
   - for video, the samples from the last sync sample on
   - for audio, the samples that the decoder needs to be in the right state: as many as the sample group `roll` states, otherwise 1; for MP3, as many as hold 511 bytes (the reach of its bit reservoir) and one more
3. The samples in front, and pictures that are decoded in the range but shown behind it, are hidden by the edit list
4. If the last picture of the range would disappear earlier than in the input because the next one is not copied, the duration of the last sample is lengthened accordingly
5. The start within the media is a whole number of units of the track's timescale and is rounded to the nearest one. At 29.97 pictures per second the sound can shift by up to half an audio sample
6. If a track has samples but plays none of them in the range, the result is invalid_argument / range_out_of_bounds, with the track in `details`

## 5. extract

- Without an audio track the result is unsupported_format / no_audio_track. A `--track` beyond the number of audio tracks, or 0, is invalid_argument / track_out_of_range. `details` lists the audio tracks
- All samples of the track are copied, with the edit list of the track. A track that starts late in the input starts late in the output
- The output has the brand `M4A `. The length in `mvhd` is the length of the track

## 6. join

### 6.1 Compatibility

The inputs **must** have the same number of tracks, and each track the same type, codec, timescale and sample entries as the track with the same number in the first input. Otherwise the result is invalid_argument / incompatible_streams. `details` states the input, the track, the field and both values; for sample entries it names the boxes that differ (`differs_in`).

Statements about the bit rate do not count as a difference: the box `btrt`, and bufferSizeDB, maxBitrate and avgBitrate in `esds`. Encoders write the measured rates there, so they differ between any two recordings, and no decoder needs them. If they differ, the output states the greatest buffer size and the greatest maximum, and the average over the whole output.

### 6.2 The Timeline

- Input k starts at the time O(k). O(1) is 0, and O(k+1) is O(k) plus the length of input k (§4.1)
- Every track plays at O(k) + t exactly what it plays in input k at time t. In particular, the samples that an audio encoder puts in front of the sound (priming) and behind it (padding) stay hidden at every joint, so **the sound does not move against the picture, however many files are joined**
- If the video of an input ends before the input does and another input follows, its last picture stays until that input starts. If the sound ends earlier, there is silence
- Every audio track gets one edit per input for this. A player that ignores edit lists plays priming and padding as well, and the sound falls behind by typically 20 to 50 milliseconds per joint. The samples cannot be left out instead: the decoder needs them for the first sound behind the joint

### 6.3 Boxes

`ftyp` and all boxes that movie-model-spec.md §5.4 copies come from the first input. Boxes of the other inputs that differ from those of the first are named in the report (`not_carried_over`, with `input[k]/` in front).

## 7. Report

Common to all three: `output` (`path`, `size`, `faststart`), `streams[]` (`index`, `codec_name`, `codec_type`, `samples`, `duration`), `verified`, `checks[]` (`name`, `expected`, `actual`, `ok`), and the fields of movie-model-spec.md §7. `input` (cut, extract) and each element of `inputs[]` (join) have `path`, `format_name`, `duration`, `size`, `streams`, `start_time` and `unreferenced_media_bytes`.

| Component | Section | Fields |
|---|---|---|
| cut | `cut` | `requested_start`, `requested_end`, `requested_duration` (null if not given), `actual_start`, `actual_end`, `actual_duration`, `keyframe_before`, `keyframe_after`: the sync pictures around the requested start, null if there is none |
| extract | `extract` | `audio_tracks`, `selected_audio_track` (from 1), `selected_stream_index` (from 0, over all tracks), `codec_name` |
| join | `join` | `input_count`, `total_duration`. Each element of `inputs[]` also has `offset`, the time O(k) at which the input starts |

- `duration` of a stream is the time for which the track plays media. Times are in seconds with six decimal places
- XML: root element `cut_report`, `extract` or `join_report`, the section as the element `cut`, `selection` or `join`
- CSV: rows with a key in the first column (`input`, `output`, `cut.<field>`, `extract`, `join.<field>`, `stream`, `not_carried_over`, `check`, `verified`). New columns are added at the end of a row only

## 8. Exit Verification

The checks of movie-model-spec.md §6, and:

| Check | Expected value |
|---|---|
| `stream_count` | The number of tracks that were to be written |
| `codec_type`, `codec_name`, and `width`, `height` or `sample_rate`, `channels` (per track) | Those of the input |
| `samples` or `sample_count` (per track) | The number of samples that were to be copied |
| `duration` (per track) | The time for which the track was to play media, within 0.05 seconds |
| `starts_with_keyframe` (cut and join, per video track) | Whether the first copied sample is a sync sample in the input |
| `format.duration` | The length that the output was to have, within 0.05 seconds |

The names of the checks per track start with `stream[i].` in cut and join. In extract, `sample_count`, `payload_digest`, `sample_table`, `presentation` and `sample_entries` start with `track0.`, the others with `stream0.`.

## 9. Comparison with ffmpeg

(Filled in with measurements.)

## 10. Conformance Testing

1. **Cut at every picture.** For a video with B pictures and for every number n of pictures, the output of a cut that ends between the pictures n and n + 1 decodes to exactly the first n pictures
2. **Start positions.** The first picture is the sync picture that the report names; the decoded pictures equal those of the input from there on
3. **Sound after a cut.** The decoded sound of the output equals the decoded sound of the input between actual_start and actual_end, sample by sample. Without the samples in front (§4.3-2) the first 1024 samples of AAC would differ
4. **Late tracks.** A track that starts 0.48 seconds late does so in the outputs of cut, extract and join
5. **No drift.** In the output of a join of 20 clips with a tone at the same place in each, the distance of the tones equals the length of the clips, sample by sample
6. **Joined twice, cut from a join.** The outputs of join are valid inputs of cut and join and give the same pictures and sounds
7. **Bit rates.** Two files with the same encoder settings and different content can be joined; files whose sample entries differ in any other field cannot
8. Refusals: every check of §3, §4.1, §5 and §6.1
9. The points of movie-model-spec.md §10, for all three components

## 11. Open Issues

1. **Other tracks.** A file with a timecode, metadata or subtitle track is refused (unsupported_track_type). Many cameras and phones write such tracks. The model could copy them; what a cut and a join mean for each kind has to be stated first
2. **A track that plays nothing in the range of a cut** is refused (§4.3-6). The alternatives, an empty track or leaving the track out, are not decided
3. **Joining files with different settings.** The file format permits several sample entries per track. Many players do not support a change of the entry, so this is not done
4. **Exact start.** A start between sync pictures needs the re-encoding of the pictures up to the next sync picture (Stage 4)

## Change History

- v0.1 (2026-12-23): First version. Compared with the behavior of the code until 2026-12-22: tracks keep their late start in cut; the last picture of a cut is no longer lost in videos with B pictures; sound does not drift in join; the last picture of an input is held in join; bit rates no longer prevent joining; without video, cut is exact instead of starting at an audio frame; inputs with several edits are accepted
