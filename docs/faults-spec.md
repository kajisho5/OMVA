# OMVA faults Component Specification v0.2 Draft

Created 2027-01-01. This document states what `faults` looks for in a movie or a sound file, and what it reports. Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/faults.rs` (the component) and `src/measure/faults.rs` (what is looked for).

## 1. Role

`faults` finds what makes somebody send a finished movie back: a channel without sound, clipped sound, channels with opposite phase, a picture that stands still, uneven times of the pictures, and sound that is shorter or longer than the pictures. It changes nothing and writes no media.

- It reports what it measured, where, and with which limit. Whether that is a fault of this movie is decided by whoever reads the report: a title card stands still on purpose
- **What was not examined is always named, with the reason** (`not_examined`). A report without findings says that there is nothing to find only if this list is empty
- Black pictures are found by black, and the loudness is measured by loudness. They are not repeated here

## 2. Interface

```
faults <file> [--threshold <dB>] [--min-duration <seconds>] [--still-difference <ratio>] [--length-difference <seconds>] [--format json|xml|csv]
```

| Option | Default | Meaning |
|---|---|---|
| `--threshold` | -60 | The level up to which a channel counts as silent, in dBFS (silence-spec.md §2.2) |
| `--min-duration` | 2 | The shortest part, in seconds, that is reported as silent, out of phase or still |
| `--still-difference` | 0.001 | How much a picture may differ from the first one of a still part (§4.1), from 0 to 1 |
| `--length-difference` | 0.1 | By how many seconds the sound may end before or behind the pictures |

An option that is not a number, or not from -200 to 0 (`--threshold`), 0 to 1 (`--still-difference`) or 0 to 1,000,000 (the others), is invalid_argument / invalid_range.

Input: MP4, MOV, MKV, WebM, MPEG-TS, FLAC, MP3, AC-3, E-AC-3, files of AAC frames, and PCM WAV of 8 to 32 bits. Exit codes and usage errors are those of the other components (error taxonomy registry, §2). **Findings are no error**: the exit code is 0, and `summary.fault_count` says how many there are. A damaged file is an error, as in every component, and so is a file that plays its sound or its pictures at other times than it states.

## 3. Sound

Every track of sound is examined, with the samples that it plays (audio-decode-spec.md §4), and with all its channels. Times are those of the movie. Sound that was coded without losses is examined with the bits that it has, and sound that was coded with losses as the 16-bit samples that decode writes.

### 3.1 `silence` and `silent_channel`

A run of a channel is a maximal sequence of its samples with |v| ≤ A, where A = 10^(T/20). `silence` is a part of at least the minimum duration in which all channels are silent. `silent_channel` is a run of one channel of at least the minimum duration, unless all other channels are silent during the whole of it. The minimum duration in samples is rounded up, and a product like 1.1 × 48,000 counts as the whole number that it is.

### 3.2 `clipping`

Three or more samples of a channel in a row whose amplitude is the largest that the format has, all with the same sign. For integers of n bits these are 2^(n−1) − 1 and above, and −2^(n−1) + 1 and below. If the header of a WAV file says that fewer bits count than are stored, n is their number, and the others are 0. Sound of 8 bits is counted without its offset. Runs of a channel with less than 0.1 s in between are one finding, which states how many samples it has (`samples`) and, in the message, how long the longest run is.

One or two samples are not reported. A sine whose peak is exactly full scale has them without being damaged.

### 3.3 `opposite_phase`

For sound with two channels L and R. The sound is divided into blocks of 0.1 s from its beginning; the last one can be shorter. For each block, c = Σ L·R / √(Σ L² · Σ R²). A block is opposite if c ≤ −0.9 and both channels have a mean square above A². A finding is a part of at least the minimum duration that consists of opposite blocks. It states the c of the whole part (`correlation`). In mono such sound nearly disappears.

### 3.4 `identical_channels`

A track with two channels whose samples are all the same, and not all silent (§3.1). It is mono sound in two channels, or one channel was copied over the other. It is one finding for the whole track.

## 4. Pictures

The first track of pictures is examined, with the pictures and times that the movie shows (black-spec.md §3.2). Others are named in `not_examined`. The pictures are decoded as for convert, so that what convert refuses is not examined (convert-spec.md). Their times are examined even if nothing can decode them.

### 4.1 `still_picture`

The difference of two pictures is the mean of |a − b| / 255 over all samples of luma. For pictures in G, B and R it is formed as `black` does (black-spec.md §5.1). Transparent pictures are not examined, and are named in `not_examined`, because what they look like depends on what is behind them. More than 8 bits are rounded to 8 first. A still part begins with a picture and goes on as long as the difference to **this first one** is at most the limit. The next part begins with the picture that ends it. A pause in which the movie shows nothing ends a part, too. Parts of at least the minimum duration are reported, with the largest difference in them (`difference`).

The first picture is the reference, not the one before, so that a slow movement is not taken for a still picture however slow it is.

Pictures that are black are still, too, and are reported as such.

### 4.2 `uneven_times`

The times at which the pictures begin, as the movie states them, within each part that is shown without a jump. A picture that the edit list cuts at its beginning does not count, nor does the length of the last one.

Such a part is even if all its pictures last equally long. It is even, too, if the differences can come from rounding. Let s be one tick of the track, or one millisecond and one tick if the tick is shorter than a millisecond, because Matroska states milliseconds, and files that were made from it keep them. At 30000/1001 pictures per second, pictures then last 33 and 34 ms. The part is even if

1. the durations differ by at most s,
2. the shortest one is longer than 3·s, and
3. picture k begins within 2·s of k·T after the first one, where T is the mean duration.

**A picture that is missing between two others is always noticed**: let m be the shortest duration that is left. The pictures of an even part differ by at most s, so each of them lasted at least m − s, and the one in front of the gap now lasts at least 2·(m − s). That is m − 2·s longer than m, which by 2 is more than s, and 1 does not allow it. 3 finds a rate that changes slowly.

If all parts are even, the T of every two of them must agree within the same 2·s over the shorter part.

Otherwise there is one finding. It is about the pictures whose duration differs from the most frequent one by more than s. If there are none, it is about those that 3 does not allow, and if there are none of them either, about those whose duration differs at all. It begins with the first of them, states how many they are (`pictures`), and in the message the most frequent, the shortest and the longest duration.

### 4.3 `length_difference`

For each track of sound: the time at which its sound begins minus the time at which the first picture begins, and the time at which it ends minus the time at which the last picture ends, if the amount is above the limit. `start` and `end` are the two times that were compared, and the message says which edge it is. Sound that is longer by less than one frame of its codec is normal, and the default limit allows for it.

## 5. Report

`input` has the path, `unrecognized_bytes` and `missing_frames` as in probe (an MP3 of which the end is missing states more frames than it has), and `left_out`: what of a file that is not MP4 or MOV no component uses. `parameters` has the limits in use.

`faults` is a list in the order of the tracks, then of the kinds as in this document, then of the times. In JSON, a field that says nothing is missing:

| Field | Meaning |
|---|---|
| `kind` | One of the names above |
| `track_index` | The track, counted as in probe |
| `channel` | The channel, from 0. Missing if it is about all |
| `start`, `end`, `duration` | In seconds. Missing if it is about the whole track |
| `measure`, `value` | What was measured, and how much: `peak_dbfs` (missing for digital silence), `samples`, `correlation`, `difference`, `pictures`, `seconds` |
| `limit` | The limit that it was compared with |
| `message` | The same in a sentence |

`not_examined` is a list of `kind`, `track_index` and `reason`. `kind` is one of the names above, or `sound` or `pictures` for everything about the track. An example is a codec that no decoder can read.

`summary` has `fault_count`, the number of findings of each kind, `not_examined_count`, the number of tracks of sound and pictures, and the numbers of samples (of all channels together) and pictures examined.

## 6. Verification

`checks` has what was compared. If one fails, there is no report but verification_failed / mismatch.

- `samples`: as many samples were examined as the movie plays
- `silence_rescan`: the silent parts are searched for twice, in two ways that share nothing but the samples (silence-spec.md §5.2). There is one check for all channels together, and one for each channel
- `pictures`: as many pictures were examined as the movie shows
- The checksums that a stream has (FLAC, HEVC) are compared while it is decoded

## 7. Limits

- Sound that was clipped and made quieter afterwards is not recognized, because its peaks are no longer at full scale
- A picture that stood still before it was encoded changes a little with each key picture. If the encoder had few bits, these changes can exceed the default limit, and the still part is reported as several shorter ones or, if they are below the minimum, not at all. A higher `--still-difference` finds them, and mistakes calm pictures for still ones sooner
- Only luma is compared. A picture of which nothing but the colours changes counts as still
- Sound with more than two channels is examined for everything but phase and equality
- Dropouts of a few samples, hum, flashes (Rec. ITU-R BT.1702), borders, colours outside of the legal range and lip sync are not looked for

## 8. Change History

- v0.2 (2027-01-02): **The luma of pictures in G, B and R is formed from all three planes**, as §3 says. Until now only G was used, so that a picture in which only red and blue moved was reported as still. Transparent pictures are refused
- v0.1 (2027-01-01): first version
