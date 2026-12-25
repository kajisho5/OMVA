# OMVA convert Component Specification v0.2 Draft

Created 2026-12-25. The first component of Stage 4. It changes what the other components only copy: this version sets the volume of the sound and adds subtitles. Reading and writing are stated in movie-model-spec.md, decoding in audio-decode-spec.md, encoding in encode-spec.md, measuring in loudness-spec.md. Error codes are those of the OMVA Error Taxonomy Registry 0.9.

Status: Draft. Reference implementation: `src/convert.rs`, `src/mux/compose.rs`, `src/subtitles.rs`.

## 1. Role and Responsibility

- Input: an MP4 or MOV file, and a list of changes. Output: one file with all changes
- **Everything that the request does not mention is copied**, bit by bit, as remux does. The report states for each track whether it was `copied`, `encoded` or `added`
- All changes are stated in one request because each encoding costs quality. Someone who changes the volume and later something else about the same sound would encode it twice
- Not in this version: changing pictures (size, quality, subtitles drawn into the picture), sound that is not AAC-LC. An input that needs them is refused with a reason

## 2. Interface

```
convert [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path>
        [--loudness <LUFS> | --gain <dB>] [--true-peak <dBTP> [--limiter <dB>]] [--track <n>]
        [--sound-bit-rate <bits/s>] [--subtitles <path> [--language <code>]]
```

- `--loudness` is the integrated loudness that the sound is to have, `--gain` the change of its volume
- `--true-peak` is the highest true peak that the result may have, at most 0
- `--limiter` lets a limiter lower peaks that would be above `--true-peak`, by at most so many decibels (§4.6). Without it, a volume for which the peaks leave no room is refused
- `--track` counts the audio tracks from 1 (default 1). The other audio tracks are copied
- `--sound-bit-rate` is the average rate of all channels together (default §4.4)
- `--subtitles` is a SubRip (`.srt`) or WebVTT (`.vtt`) file. The content decides about the format, not the name. `--language` is its language, three lower-case letters of ISO 639-2 (default `und`, undetermined)
- A request without `--loudness`, `--gain` and `--subtitles` changes nothing and is a usage error, like an unknown or missing argument, `--loudness` together with `--gain`, an option without the one to which it belongs, and a value that is not a number: one line on stderr, exit code 2. A processing failure is one line of JSON on stderr with exit code 1. The report goes to stdout with exit code 0

## 3. Checks Before the Work

In this order. The first one that fails ends the run. Encoding begins only when all of them hold, so a request that cannot be fulfilled fails before the long work.

1. The output is neither the input nor the subtitle file: io_error / output_is_input
2. The output does not exist, or `--overwrite` is given: io_error / output_exists
3. A number is outside of its range (`--true-peak` above 0, `--limiter` below 0, a value that is not finite): invalid_argument / invalid_range
4. The input is read by movie-model-spec.md §3, and its tracks can be copied (cut-extract-join-spec.md §3, 6 to 8)
5. (sound) The track exists: unsupported_format / no_audio_track, invalid_argument / track_out_of_range. It can be decoded, and its times agree with its sound (audio-decode-spec.md §3 to §5)
6. (sound) The encoder can write the sound with the requested rate: invalid_argument / invalid_request, with the rates that are possible
7. (subtitles) The file can be read (§5.1), the input has a video track (unsupported_format / no_video_track), and no subtitle begins behind the end of the movie (§5.3)
8. (sound) The sound is measured, and the target can be reached (§4.2)

## 4. The Volume

### 4.1 Which Sound

The sound of a track is what the movie plays of it, with its pauses, from the first sample to the last one (audio-decode-spec.md §5). The new track plays it at the same time. What the movie does not play is not in the output.

### 4.2 The Gain

- With `--gain`, the gain is that value. With `--loudness`, it is the one with which the sound has the target as its integrated loudness (loudness-spec.md §5.1). If the sound has no loudness (silence, or nothing above −70 LUFS), the target is unreachable
- With `--true-peak`, the true peak of the sound plus the gain must not be above it
- Without `--true-peak`, a positive gain must not take a sample beyond full scale. Most players cut such samples off, which is heard as distortion. A sound that already has such samples can be copied or made quieter
- If one of these does not hold, the result is verification_failed / target_unreachable. The message states the highest possible gain and the loudness that it gives. More takes a limiter, and convert never uses one without being told: it changes the sound
- **If the loudness is within 0.1 LU of the target, or the gain is at most 0.1 dB, the track is copied**, unless `--sound-bit-rate` is given. 0.1 LU is the tolerance of the result (§4.5), so encoding would cost quality and gain nothing. Applying the same request to its own output therefore changes nothing. The report states the reason

### 4.3 Encoding

The samples are multiplied by the gain and encoded as AAC-LC (encode-spec.md §11) with the sample rate and channels of the input. There is no conversion to integers in between, and no dithering.

### 4.4 The Bit Rate

If none is requested: the average rate of the input track, but at least 96,000 bits per second for each channel, and at most what AAC allows at the sample rate. A second encoding with a lower rate than the first would lose more than necessary.

### 4.5 What the Result Must Fulfil

Measured on the samples that a decoder plays for the new track:

- The integrated loudness differs from the target by at most 0.1 LU, as in loudness-spec.md §5.2. With `--gain`, the target is what the input has with that gain. Results up to −60 LUFS count as the same: near the gate at −70 LUFS the least difference decides which parts of a sound count
- The true peak is not above `--true-peak`. Encoding changes the peaks by some tenths of a decibel, so a sound that only just fulfils §4.2 can fail here

An encoder adds noise and leaves out what cannot be heard. With few bits this changes the loudness by more than 0.1 LU: pink noise in one channel at 80,000 bits per second became 0.35 LU louder. The sound is then encoded again with a gain that makes up for it. This happens at most eight times, and the rules of §4.2 apply to each gain. The loudness of white noise with few bits follows the gain in leaps. If one of them leads from one side of the target to the other, the target cannot be reached with this bit rate: 1 s of white noise in two channels at 96,000 bits per second had either −23.90 or −24.63 LUFS, and never −24. `gain_db` in the report is the gain that was applied in the end.

If the result still does not fulfil this: verification_failed / target_unreachable with the measured values.

### 4.6 The Limiter

With `--limiter`, peaks above the limit are lowered, and nothing else. Every sample is multiplied by the gain and by an envelope between 0 and 1, which is the same for all channels, so that nothing moves to the side.

- **What a position needs**: the largest absolute value of its samples in all channels and of the values between them and the next ones, interpolated four times as in the true peak (loudness-spec.md §2.2). If it is above the ceiling after the gain, the position needs the quotient of both, otherwise 1. It is rounded down to a multiple of 2⁻³⁰
- **The envelope**: `h` is the sample rate divided by 2000 and rounded down, at least 12. For each position the smallest need within `3h` positions to both sides is taken. The envelope is the mean of the means of the means of these, each over `h` positions to both sides
- **Why no peak is left**: the three means reach `3h` positions, and the smallest need within `3h` positions of each of these includes the need of the position itself. So the envelope is never above it. It moves slowly compared with the 32 samples of the interpolation, which is why `h` has a lower bound: in tests the true peak is not more than 0.001 dB above the ceiling
- **Where nothing happens**: a peak has an influence for `6h` positions, 3 ms, to both sides. Everywhere else the envelope is exactly 1. The sums are sums of integers, so they are the same in any order and on every system, and no error grows with the length

**How much it may do.** The largest reduction is known before the work: the true peak plus the gain, less the ceiling. If it is above `--limiter`, the request is refused with verification_failed / target_unreachable. The message states the reduction, and about what is possible: a gain and the loudness that the limited sound has with it. How far encoding raises the peaks is known only afterwards; 0.3 dB are left for that.

**The gain.** Limiting takes some of the loudness away. With `--loudness`, the gain is searched for which the limited sound has the target before it is encoded. With `--gain`, the target of §4.5 is the loudness of the limited sound.

**The ceiling.** Encoding raises the peaks of a limited sound by some tenths of a decibel. So the ceiling begins 0.3 dB below `--true-peak`, or as far as `--limiter` allows. If the encoded sound is still above `--true-peak`, it is encoded again with a ceiling that is lower by what was too much and 0.05 dB. This counts among the attempts of §4.5. A peak that needs no limiter is not lowered.

**Why this envelope.** 6 dB of reduction, on music, effects, and a bass with other tones above it. Zimtohrli 0.2.1 states a distance (less is better), ViSQOL 3.8.0 a quality (more is better). The second line of each pair is sound that was not used for the choice: two pieces of music, film sound and speech.

| Limiter | Zimtohrli | ViSQOL | True peak above the limit |
|---|---:|---:|---:|
| This one, 1.5 ms | 0.00025 | 4.70 | 0.00 dB |
| — other sound | 0.00030 | 4.65 | 0.00 dB |
| 5 ms instead | 0.00036 | 4.67 | 0.00 dB |
| A slow limiter in front of the fast one | 0.00030 to 0.00034 | 4.66 | 0.00 dB |
| `alimiter` of ffmpeg 9.1, attack 5, release 50 | 0.00041 | 4.66 | 0.55 dB |
| — other sound | 0.00046 | 4.60 | 0.56 dB |

`alimiter` limits the samples, not what lies between them. Nobody has listened to these results.

## 5. The Subtitles

### 5.1 Reading the File

- The text is UTF-8, with or without a byte order mark, or UTF-16 with one. Anything else is unsupported_format / unsupported_text_encoding: the file does not state which encoding it has, and a guess can turn every character into another one
- A file that begins with `WEBVTT` is WebVTT, any other one is SubRip
- What cannot be understood is corrupt_file / invalid_subtitles with the number of the line. No line is left out silently
- **SubRip**: blocks, separated by empty lines. A block has a number, which can be missing, a line `H:MM:SS,mmm --> H:MM:SS,mmm`, and the lines of the text. A point is accepted instead of the comma, and positions behind the times are left out (§5.2). (behavior) No standard describes the format
- **WebVTT**: the blocks `NOTE`, `STYLE` and `REGION` are left out. A cue has an identifier, which can be missing, and a line `[H:]MM:SS.mmm --> [H:]MM:SS.mmm` with settings
- Where the empty line between two subtitles is missing, the next one begins with its number, or with its times. In SubRip a line counts as times if a digit and a colon are on both sides of `-->`, in WebVTT if it contains `-->`. A `NOTE`, `STYLE` or `REGION` block with such a line is an error: browsers show that subtitle, and whoever wrote it wanted to hide it
- A subtitle that ends before it begins is an error. One without text or without duration is never seen; the report counts them (`left_out`)

### 5.2 Style

- `<b>`, `<i>` and `<u>` are kept
- Everything else is removed and counted (`markup_removed`): in SubRip the tags `<font>` and `<s>`, `{\...}` and positions, in WebVTT all other tags, classes and settings. The text between tags stays. The names of speakers (`<v Name>`) are removed with their tags
- In SubRip `<` is text unless one of these tags follows. In WebVTT it always begins a tag
- In WebVTT a character can be stated as `&lt;` or, with its number, as `&#39;` or `&#x27;`. WebVTT allows all names of HTML, which are about two thousand. 29 usual ones are known, such as `&amp;`, `&quot;`, `&nbsp;` and `&hellip;`. Any other name or number is unsupported_format / unsupported_format with its line, because the player would show the name

### 5.3 Times

- The times count from the start of the movie as it is played
- The movie does not become longer. A subtitle that ends behind its end is shortened (`shortened` in the report). One that begins there or later is invalid_argument / range_out_of_bounds with its line: the file most likely belongs to another version of the movie
- Subtitles that overlap are shown together, the one that began first on top

### 5.4 The Track

As Apple describes it for [subtitle media](https://developer.apple.com/documentation/quicktime-file-format/subtitle_media):

- Handler `sbtl`, sample entry `tx3g`, media timescale 1000. Between two subtitles, and between the last one and the end of the movie, lies a sample without text. (behavior) ffmpeg 6.1 shows the last sample of a track up to the end of the movie, whatever its duration is
- The track is as wide as the picture as it is shown, 0.15 times as high, and lies at its bottom ([size and placement](https://developer.apple.com/documentation/quicktime-file-format/subtitle_track_header_size_and_placement)). The font size is 0.05 times the height of the picture, the text white. If the movie has a matrix of its own, which players apply to all tracks, the matrix of the track undoes it
- Styles are in `styl`. Their positions count characters. (behavior) A character is a code point of Unicode; Apple's text does not say what counts for those outside of the first 65,536
- All subtitle tracks have to be in one alternate group, and one of them is enabled ([alternate groups](https://developer.apple.com/documentation/quicktime-file-format/preparing_sound_and_subtitle_alternate_groups_for_use_with_apple_devices)). The new track gets the group of those that the input has. It is enabled if none of them is, and the report states it (`enabled`). It lies one layer in front of the picture
- It is the last track, with the next free track number

## 6. How the Output Is Put Together

### 6.1 One Input With All Tracks

The writer of movie-model-spec.md §5 copies tracks of a movie. So the new tracks become part of a movie first, which nobody has to write: it consists of the bytes of the input, whose `moov` counts as `free`, of a further `mdat` with the new samples, and of a new `moov`. The old positions stay valid, because nothing in front of them moves. The new samples lie in a temporary file next to the output, the rest in the input and in memory.

- A track that is encoded keeps its place among the tracks, its number, language, name and references. Its tables, sample entry and edit list are new
- This movie is written and verified like the input of remux. So the exit verification covers the new tracks as well
- A fragmented input is written as an ordinary file first, into a second temporary file. Its samples are described in fragments, which cannot be changed track by track. The same holds for an input whose last box does not state its size

### 6.2 The Sound Track

- Timescale: the sample rate. Every frame has 1024 samples, the last one ends with the sound
- The edit list states when the sound begins and that 1024 samples of the encoder lie in front of it; a sample group `roll` states that a decoder needs one frame more ([Apple](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly))
- `esds` states the buffer (6144 bits for each channel), the greatest rate within a second, and the average
- In QuickTime files the sample entry has version 1 and its description in `wave`, which is [required for MPEG-4 audio](https://developer.apple.com/documentation/quicktime-file-format/sidecompressionparam_atom) there

### 6.3 What No Longer Holds

These statements about the old sound are left out and listed in `not_carried_over`: `iTunSMPB` (gapless playback), `iTunNORM` and `replaygain_*` (volume) among the iTunes metadata, and `ludt` (loudness) in the track.

## 7. Verification

`verified` is true only if all checks hold. Otherwise there is no output (movie-model-spec.md §5.6).

- Each frame is decoded right after it was encoded. The encoder returns it only if the decoder gets the values that it meant (encode-spec.md §11)
- Before the output is written, the movie of §6.1 is read like any other file:
  - `copied_tracks`: every other track has the same samples at the same positions, tables, edit list and sample entries as in the input
  - `sound.samples`, `sound.start_time`: the new track plays exactly as many samples as were encoded, and begins when the old one did, to the unit of the movie timescale
  - `sound.payload_digest`, `subtitles.payload_digest`: the samples of the new tracks are those that were written, in the same order and with the same sizes
  - `sound.integrated_loudness`, `sound.true_peak`: §4.5
  - `sound.limiter`: the largest reduction in the envelope that was applied is not above `--limiter`. Volume and peak alone could also be right for a sound that was flattened as a whole
  - `subtitles.place`: the track lies where §5.4 puts it, with all matrices applied
  - `subtitles.cues`: the samples of the new track, read back, show the same texts and styles at the same times as the subtitle file
- The written file is compared with that movie by movie-model-spec.md §6

## 8. Report

As in movie-model-spec.md §7, with `action` for each stream and two more sections, which exist if the change was requested:

| Section | Fields |
|---|---|
| `sound` | `track`, `action`, `reason` (if it was copied), `input_lufs`, `input_true_peak_dbtp`, `gain_db`, `limiter_db` (the largest reduction), `limited_seconds` (for how long the sound was lowered by more than 0.1 dB), `output_lufs`, `output_true_peak_dbtp`, `samples`, `bit_rate` (requested or chosen), `average_bit_rate` |
| `subtitles` | `path`, `syntax` (`subrip` or `webvtt`), `language`, `enabled`, `cues`, `left_out`, `shortened`, `markup_removed` |

A value that cannot be measured is `null`, and so are `limiter_db` and `limited_seconds` if nothing was limited. `output_*` are those of the input if the track was copied.

## 9. Conformance

`tests/convert.rs` runs the component on files that are built box by box, `src/subtitles_tests.rs` reads thousands of damaged subtitle files, and `tests/convert/run_tests.py` lets ffmpeg 9.1 play what convert wrote: the loudness, the sound compared with the original times the gain, the packets of the copied tracks, and the subtitles. One of its cases is a whole job without ffmpeg: two ranges are cut out and joined, and get another volume and subtitles. `tests/systems` demands the same bytes on Linux, macOS and Windows, and `tests/apple` lets AVFoundation read the results.

Compared with ffmpeg 9.1, which does the same with `-af loudnorm` or `-af volume` and `-c:s mov_text`:

- Better: the loudness of the result is measured and guaranteed, a limiter works only if it is allowed, only around the peaks, and the report states how much it did (`loudnorm` decides by itself whether it processes the sound dynamically; for short peaks its result is right as well), one encoding is most often enough, peaks beyond full scale and an unreachable target are refused before the work, a request that is fulfilled already changes nothing, subtitles behind the end of the movie and lines that cannot be understood are errors, and statements about the old volume do not stay in the file
- Worse: no other target codec than AAC-LC, no text encodings other than UTF-8 and UTF-16, and two subtitle formats of many

## 10. Open Items

1. A listening test of the limiter. Low tones with 6 dB of reduction are where it is weakest by the two measures
2. The volume of AAC can be changed in steps of 1.5 dB without encoding it again. For which requests would that be good enough
3. Text encodings such as Shift_JIS, if the request states them
4. 3GPP TS 26.245 (`tx3g`) and the W3C recommendation of WebVTT were not opened. The first is stated by Apple's description, the second from general knowledge
5. Sections of the work for several workers at the same time. The parts exist (sound, subtitles and pictures do not depend on each other), the division belongs to the planning layer

## Change History

- v0.2 (2026-12-25): A limiter (§4.6), and the checks for it
- v0.1 (2026-12-25): First version, with volume and subtitle tracks
