# OMVA convert Component Specification v0.17 Draft

Created 2026-12-25. The first component of Stage 4. It changes what the other components only copy: this version sets the volume of the sound, gives the pictures another size, part, direction, rate, quality or codec, and adds subtitles, as a track or drawn into the pictures. Reading and writing are stated in movie-model-spec.md, decoding in audio-decode-spec.md and video-decode-backend-spec.md, encoding in encode-spec.md, measuring in loudness-spec.md. Error codes are those of the OMVA Error Taxonomy Registry 0.13.

Status: Draft. Reference implementation: `src/convert.rs`, `src/convert_pictures.rs`, `src/picture_encode.rs`, `src/sound_encode.rs`, `src/presented.rs`, `src/scale.rs`, `src/reshape.rs`, `src/filters/recipe.rs`, `src/filters_sound/recipe.rs`, `src/mux/compose.rs`, `src/subtitles.rs`, `src/convert_drawn.rs`, `src/lettering.rs`, `src/font.rs`, `src/raster.rs`.

## 1. Role and Responsibility

- Input: an MP4 or MOV file, and a list of changes. Output: one file with all changes
- **Everything that the request does not mention is copied**, bit by bit, as remux does. The report states for each track whether it was `copied`, `encoded` or `added`
- All changes are stated in one request because each encoding costs quality. Someone who changes the volume and later something else about the same sound would encode it twice
- Not in this version: pictures that are not H.264, HEVC, AV1, VP9, VP8, MPEG-2, Motion JPEG, PNG, FFV1, Hap, H.261, Theora, uncompressed, GIF, APNG or WebP as the decoders accept them (video-decode-backend-spec.md §7.8 to §7.12 and §12), interlaced pictures, pictures with transparent pixels, files with a single picture, sound that is not AAC-LC. An input that needs them is refused with a reason

## 2. Interface

```
convert [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path>
        [--loudness <LUFS> | --gain <dB>] [--true-peak <dBTP> [--limiter <dB>]] [--track <n>]
        [--sound-codec <name>] [--sound-bit-rate <bits/s>] [--subtitles <path> [--language <code>]]
        [--draw-subtitles <path> --font <path> [--font-number <n>]]
        [--crop <W>x<H>+<X>+<Y>] [--turn 90|180|270] [--mirror] [--upright]
        [--size <W>x<H> | --size <W>x | --size x<H> | --fit <W>x<H> | --fill <W>x<H>]
        [--rate <N>[/<D>] | --rate <decimal>] [--picture-codec <name>] [--qp <n>] [--quality <1-100>] [--plays <n>]
        [--filter '<name> [<argument>=<value> ...]' ...] [--sound-filter '<name> [<argument>=<value> ...]' ...]
convert --list-filters
```

- `--loudness` is the integrated loudness that the sound is to have, `--gain` the change of its volume
- `--true-peak` is the highest true peak that the result may have, at most 0
- `--limiter` lets a limiter lower peaks that would be above `--true-peak`, by at most so many decibels (§4.6). Without it, a volume for which the peaks leave no room is refused
- `--track` counts the audio tracks from 1 (default 1). The other audio tracks are copied
- `--sound-codec` is the codec of the new sound (default AAC, §4.7), `--picture-codec` that of the new pictures (default H.264, §5.9). `--quality` belongs to Motion JPEG
- `--sound-bit-rate` is the average rate of all channels together (default §4.4)
- `--subtitles` is a SubRip (`.srt`) or WebVTT (`.vtt`) file. The content decides about the format, not the name. `--language` is its language, three lower-case letters of ISO 639-2 (default `und`, undetermined)
- `--draw-subtitles` is a file of the same kinds. Its text becomes a part of the pictures (§6.5 to §6.8), so every player shows it and nobody can switch it off. `--font` is the font file for it, `--font-number` the font in a file with several, counted from 1 (default 1)
- `--size` is the size of the pictures as they are shown, `--qp` how finely they are encoded (§5)
- `--crop` is the part of the pictures that remains, `--fit` and `--fill` are sizes of another shape, `--turn`, `--mirror` and `--upright` are about the direction (§5.7), `--rate` is the number of pictures in a second (§5.8)
- An output whose name ends with `.gif`, `.apng` or `.webp` is an animation (§11), and `--plays` says how often it is played
- `--filter` and `--sound-filter` change the samples: fades, a picture over the movie, colours, blurs, equalizers, a second sound and more. They can be given several times (filters-spec.md). `--list-filters` writes all of them with their arguments as JSON
- A request without `--loudness`, `--gain`, `--subtitles`, `--draw-subtitles`, `--filter`, `--sound-filter` and any of those about the pictures changes nothing and is a usage error, like an unknown or missing argument, `--loudness` together with `--gain`, two of `--size`, `--fit` and `--fill`, an option without the one to which it belongs, and a value that is not a number, with exit code 2. A processing failure has exit code 1. Both are one line of JSON on stderr. The report goes to stdout with exit code 0

## 3. Checks Before the Work

In this order. The first one that fails ends the run. Encoding begins only when all of them hold, so a request that cannot be fulfilled fails before the long work.

1. The output is neither the input nor a subtitle file nor the font nor a file that a filter reads: io_error / output_is_input
2. The output does not exist, or `--overwrite` is given: io_error / output_exists
3. A number is outside of its range (`--true-peak` above 0, `--limiter` below 0, `--qp` above 51 or for VP8 above 127, `--quality` outside of 1 to 100, `--rate` outside of §5.8, a value that is not finite): invalid_argument / invalid_range
4. The input is read by movie-model-spec.md §3, and its tracks can be copied (cut-extract-join-spec.md §3, 6 to 8)
5. (sound) The track exists: unsupported_format / no_audio_track, invalid_argument / track_out_of_range. It can be decoded, and its times agree with its sound (audio-decode-spec.md §3 to §5)
6. (sound, pictures) The codec is known: invalid_argument / invalid_request, with all names. The output has a place for it: unsupported_format / unsupported_codec, with the endings that do. The encoder can write the sound with the requested rate: invalid_argument / invalid_request, with the rates that are possible. `--qp` and `--quality` are only for codecs that have such a number
7. (pictures) The input has a video track that shows pictures (unsupported_format / no_video_track, no_samples), and they can be decoded (video-decode-backend-spec.md §4, and frame-extract-spec.md §3.3 for Dolby Vision), unless only the file turns them (§5.7). The size and the part are possible (§5.1, §5.7), and the encoder can write it: invalid_argument / invalid_request, unsupported_format / dimensions_exceeded. That a picture is damaged is found when its turn comes
8. (drawn subtitles) The font can be used and has every character of the text (§6.5), the text fits into the picture (§6.6), and each subtitle appears while the movie shows a picture (§6.7)
9. (subtitles) The file can be read (§6.1), the input has a video track (unsupported_format / no_video_track), and no subtitle begins behind the end of the movie (§6.3)
10. (filters) Names, arguments, times and files are right (filters-spec.md §6): invalid_argument / invalid_filter
11. (sound) The sound is measured, and the target can be reached (§4.2)

## 4. The Volume

### 4.1 Which Sound

The sound of a track is what the movie plays of it, with its pauses, from the first sample to the last one (audio-decode-spec.md §5). The new track plays it at the same time. What the movie does not play is not in the output.

### 4.2 The Gain

- With `--gain`, the gain is that value. With `--loudness`, it is the one with which the sound has the target as its integrated loudness (loudness-spec.md §5.1). If the sound has no loudness (silence, or nothing above −70 LUFS), the target is unreachable
- With `--true-peak`, the true peak of the sound plus the gain must not be above it
- Without `--true-peak`, a positive gain must not take a sample beyond full scale. Most players cut such samples off, which is heard as distortion. A sound that already has such samples can be copied or made quieter
- If one of these does not hold, the result is verification_failed / target_unreachable. The message states the highest possible gain and the loudness that it gives. More takes a limiter, and convert never uses one without being told: it changes the sound
- **If the loudness is within 0.1 LU of the target, or the gain is at most 0.1 dB, the track is copied**, unless `--sound-bit-rate` or a codec that it does not have is given. 0.1 LU is the tolerance of the result (§4.5), so encoding would cost quality and gain nothing. Applying the same request to its own output therefore changes nothing. The report states the reason

### 4.3 Encoding

The samples are multiplied by the gain and encoded as AAC-LC (encode-spec.md §11), or with the codec of §4.7, with the sample rate and channels of the input. There is no conversion to integers in between, and no dithering.

### 4.4 The Bit Rate

If none is requested: the average rate of the input track, but at least 96,000 bits per second for each channel, and at most what AAC allows at the sample rate. A second encoding with a lower rate than the first would lose more than necessary. Sound without compression or from a codec that loses nothing has no such rate, and gets 128,000 for each channel.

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

### 4.7 Other Codecs for the Sound

`--sound-codec <name>` encodes the sound of the track with this codec. Alone, it leaves the volume as it is. If the track has this codec already and nothing else is requested, it is copied.

| Name | What is written | Files |
|---|---|---|
| `aac` | AAC-LC, the default | MP4, MOV, MKV, AVI, FLV, TS, MXF |
| `flac` | FLAC with 16 or 24 bits | MP4, MOV, MKV, FLV, Ogg |
| `mp2` | MPEG-1 and MPEG-2 Audio Layer II | MP4, MOV, MKV, AVI, MPEG-PS, TS |
| `ac3` | AC-3 | MP4, MOV, MKV, AVI, FLV, MPEG-PS, TS, MXF |
| `pcm_u8`, `pcm_s16le`, `pcm_s16be`, `pcm_s24le`, `pcm_s24be`, `pcm_s32le`, `pcm_s32be` | Whole numbers | MOV, MKV, AVI, sound files; MP4 except for `pcm_u8`; MXF except for `pcm_u8` |
| `pcm_f32le`, `pcm_f32be`, `pcm_f64le`, `pcm_f64be` | Real numbers | MP4, MOV, AVI and sound files; of these, MKV has the ones with the lowest byte in front |
| `alaw`, `mulaw` | 8 bits with the curves of ITU-T G.711 | MOV, MKV, AVI |
| `adpcm_ima_qt` | IMA ADPCM of QuickTime | MOV |
| `adpcm_ima_wav`, `adpcm_ms`, `adpcm_yamaha` | ADPCM of Windows. Apple's decoder of `adpcm_ms` rounds each prediction down and not toward zero, so its samples differ a little from those of other programs (72 of 32,768 at most in the test) | MOV, MKV, AVI |

1. The names are those that probe reports. An output that has no place for the codec is refused before the work, and the message names the endings that have one. An MP4 file has only codecs with a registered name; a `.mov` file becomes a QuickTime file if the codec has its name there. PCM is refused where the format has only the other order of the bytes: AVI, MXF, FLV and RF64 have the lowest byte in front, AIFF and AU the highest
2. The sample rate and the channels stay. Only one and two channels are encoded. Rates above 65,535 Hz are stated by version 2 of the sound description in QuickTime files
3. **Whole numbers:** a sample is multiplied by 2^(bits − 1) and rounded, without dither. So sound that had no more bits keeps its samples. The steps of real numbers are finer than those of 24 bits, and FLAC gets 24 bits from them. It gets the bits of the input if that had whole numbers, and 16 if it came from a codec that loses something
4. **What is beyond full scale** is cut off by the codecs with whole numbers and is counted in `clipped_samples`. §4.2 refuses a positive gain that leads there. If so much is cut off that the loudness changes by more than §4.5 allows, the request is refused with verification_failed / target_unreachable, and the message states the gain that is needed
5. `lossless` states whether the output plays exactly the samples of the input: no gain, no limiter, no filter, and a codec that has enough bits. It is false for sound from a codec with losses, whose exact samples depend on the decoder
6. The rate of `mp2` and `ac3` is one of a list. Without a request it is the first one that is not below the rule of §4.4 and not below 128,000 for each channel. Other codecs than `aac`, `mp2` and `ac3` refuse `--sound-bit-rate`
7. AAC, MPEG audio and AC-3 begin with samples of the encoder: 1024, 481 and 256. The edit list leaves them out, and `CodecDelay` does in Matroska. AVI, FLV and the formats of MPEG cannot say so. They are heard there, and this is named in `not_carried_over`
8. Everything is decoded again as the output describes it, and the digest of all samples of each channel has to be that of the encoder (`sound.played_digest`)

## 5. The Pictures

`--size` and `--qp` encode the pictures again, and so does what is stated in §5.7 and §5.8, except for a turn that the file can state. They are those of the first video track; the others are copied.

### 5.1 The Size

- `--size <W>x<H>` is the size of the pictures as they are shown. If the file turns them by 90 or 270 degrees, as phones do, the stored size has width and height exchanged. The turn stays
- With `<W>x` or `x<H>` the other one follows from the shape, rounded to an even number
- **The shape stays.** It is the width and the height of the stored picture, times the shape of a sample (`pasp`, or if there is none, the VUI of H.264 or HEVC). If neither states it, the shape is that of the track header with its matrix, which can make the pictures wider or higher. The pictures have this shape themselves then, and the matrix only turns, moves and scales them. A size with another shape is refused, and the message names sizes that keep it. Half a step of 2 in one of the numbers is no other shape: 854x480 fits 16:9
- With a new size, the samples are square. Without one, their shape stays
- Pictures can become larger. That adds no detail
- If the pictures have that size and square samples already, and there is no `--qp`, they are copied

A file can contradict itself. If the shape by the samples and the one by the track header differ by more than 1 %, players show different pictures, and convert does not choose: unsupported_format. One case is no contradiction: a header that repeats the stored size says nothing about the shape. (behavior) ffmpeg 9.1 writes QuickTime files like that, also if their samples are not square.

Matrices that do more than turn by right angles, mirror, move or scale are refused with a new size, because the size as it is shown has no meaning then.

### 5.2 Scaling

Each plane is scaled on its own, first down the columns and then along the rows. Nothing in it depends on the system.

- The place of a sample: with r = old size / new size, the sample i of the new luma row lies at r·(i + ½) − ½ of the old one. For colour, with a sample every 2 of luma and the first one at o (0, ½ or 1, by `chroma_sample_loc_type`; without a statement 0 across and ½ down), it is (r·(2i + o + ½) − o − ½) / 2. So colours stay where they belong
- The weight of an old sample at the distance d is L(d / max(r, 1)), with L(x) = 3·sin(πx)·sin(πx/3) / (πx)² for |x| < 3, and 0 elsewhere (Lanczos). If the picture becomes smaller, the filter becomes wider and takes away what the new size cannot show. Otherwise fine patterns would turn into coarse ones that are not there
- Outside the picture, its first or last sample counts
- The weights are integers with the sum 16384. They are the differences of the rounded running sums, so that an even area keeps its value exactly
- The columns give values with 6 more bits, (sum + 128) >> 8. The rows give (sum + 2^19) >> 20, limited to 0 to 255
- The samples are weighted as they are stored, and not as light. This is what players do as well when they scale

### 5.3 Meaning of the Samples

The stream states the colours, the range and the place of the colour samples as the input did, and `colr` and the boxes about brightness (`mdcv`, `clli`, `amve`, `gama`) are copied.

The encoder writes 4:2:0. Pictures with more chroma samples (4:2:2, 4:4:4, 4:4:0) lose them before everything else: each chroma plane is scaled to half the width, the height or both by the filter of §5.2. The new samples lie where the stream says that those of 4:2:0 lie (`chroma_sample_loc_type`, §5.2). Pictures whose planes are G, B and R (matrix 0) become Y, Cb and Cr of BT.709 with the limited range first:

- Values of the limited range are widened: v' = clip((298 (v − 16) + 128) >> 8)
- Y = 16 + ((11966 R + 40254 G + 4064 B + 2^15) >> 16)
- Cb = 128 + ((−6596 R − 22189 G + 28785 B + 2^15) >> 16)
- Cr = 128 + ((28784 R − 26145 G − 2639 B + 2^15) >> 16)

The stream then states the matrix 1 and the limited range, and so does a `colr` of the kind `nclx` or `nclc`. Primaries and transfer stay. The same holds for JPEG, PNG, GIF and WebP, whose pictures say themselves what their samples are (image-spec.md §4): whatever `colr` the file had around them, the new one states the matrix of the stream, and `nclx` its range. `nclc`, the kind of QuickTime, has no field for the range.

If the input does not state its matrix, players guess it from the size: BT.709 from 1280 samples across or more than 576 down, else BT.601. A new size would change the guess and with it the colours. In this case the new stream states what the old size meant.

### 5.4 Times

- The new track has exactly the pictures that the movie shows, in this order. What an edit list hides is not encoded
- Each picture appears and disappears when it did, also if they do not all last equally long. A pause stays a pause
- The encoder returns the pictures in another order than they are shown (encode-spec.md §4.1). The first sample in decoding order gets the decode time 0, and each later one follows when the next picture is shown. The composition offset leads from there to the time at which the picture is shown. All offsets are raised by the same amount so that none is negative, because not every player knows negative ones. The edit list makes up for it: it begins with the first picture. **A player that ignores edit lists shows the pictures late**, by at most the time of 15 pictures, and mostly by 3 or 4
- A player shows the last picture for the time that the file states for its sample, but any other one until the next picture comes. If one of the last 16 pictures lasts another time than the last one, the last picture is therefore encoded behind all others
- A picture that the movie shows twice is encoded twice

### 5.5 Encoding

- The encoder is the one of encode-spec.md. `--qp` is its quantisation parameter, from 0 (finest) to 51, default 22. Six more make about half as many bits. It applies to the pictures at the ends of the groups. The ones between them are coarser, and key frames are finer (encode-spec.md §4.1)
- The first picture that begins 2 seconds or more after a key frame is one again, so that a player can jump. What counts is the time and not the number of pictures. The encoder adds key frames where a new scene begins (encode-spec.md §4.1), and the 2 seconds count from there
- One size, one set of colours and one shape of samples for all pictures. A movie that changes them on the way is refused
- The pictures are decoded, scaled and encoded on all processor cores. The output does not depend on the number of cores

### 5.6 What Is Around

- The track header states the new size. The place of everything else that lies on the picture, such as existing subtitles, is scaled with it
- `btrt` states something about the old stream. It is left out, as is every box of the sample entry that §5.3 does not name, and listed in `not_carried_over`. With a new size, the same holds for `pasp`, `clap` and `tapt`, and a `clap` that shows only a part of the picture is refused. Without one, all three stay

### 5.7 Part, Frame and Direction

The steps come in this order, whatever the order of the options: the part, the turn, the mirroring, the size, the rate, the drawn subtitles.

- `--crop <W>x<H>+<X>+<Y>` keeps this part. The numbers count samples of the picture **as the file shows it**: turned, and with square samples. So they are those that one reads from a screenshot. All four are even, because a colour sample belongs to 2x2 samples. A part that goes beyond the picture is refused, and the message states the size of the picture. If the samples are not square, the part begins and ends at the nearest even one
- `--turn` turns what is shown clockwise, `--mirror` exchanges left and right after that. **The samples are copied**: only the matrix of the track header changes, which every player follows that shows the movies of phones correctly. Nothing is lost, it takes no longer than copying the file, and it does not matter how the pictures are encoded
- `--upright` turns the samples, so that the file does not have to do it. It is for players and programs that ignore the matrix. It works with and without `--turn`, and makes the samples square
- `--fit <W>x<H>` makes the pictures as large as they can be within this size, and puts black (luma 16 or 0 by the stated range, chroma 128) beside or above and below them. They lie in the middle, at an even place. `--fill <W>x<H>` covers the whole size, and cuts off what goes beyond it, the same on both sides. Both numbers are those of the picture as it is shown in the end
- The scaler sees only the part that remains, so nothing from beside it gets in, and the black does not mix with the picture. If a turn exchanges the directions, the place of the colour samples (§5.3) is considered, so that the colours do not move
- What else lies on the picture is moved and scaled with the whole picture as it is shown, as in §5.6. For a part and for a frame, that keeps its place relative to the edges and not to what is seen. If the shape changes, the boxes of texts get the new one, but the letters do not: they are scaled by one factor, that of the height or of three quarters of the width, whichever is less. If no other track has a place on the screen, the picture begins at 0, 0
- A second track with pictures would be distorted by another shape, and would not follow a turn or a part. Such a movie is refused: unsupported_format. So is a matrix that turns by another angle than a right one
- Which part of a picture is for which eye (`st3d`), and where it lies on a sphere (`sv3d`), is no longer true if the samples get other places. Then both boxes are left out and listed in `not_carried_over`

### 5.8 The Rate

- `--rate` is the number of pictures in a second: a whole number, a fraction such as `30000/1001`, or a decimal number. `23.976`, `23.98`, `29.97`, `47.95`, `47.952`, `59.94`, `119.88` and `239.76` mean the fractions with the divisor 1001 that television uses, every other decimal number exactly what it says. The report states the fraction. Possible is 1/1000 to 1000, with a numerator of at most 1,000,000: invalid_range
- The picture k of the new movie begins at k / rate and is **the one that the movie shows at this time**. So pictures are repeated or left out, and none is calculated from its neighbours. One that begins at most 1 ms later (or a quarter of the new distance, if that is less) is meant as well, because many programs round times to milliseconds
- Each stretch without a pause is divided for itself, from its beginning. Pauses, the beginning and the end stay where they are, and the sound with them. The last picture of a stretch lasts until its end, half a distance to one and a half
- Pictures that have this rate already, up to and including the last one, are copied, unless something else is requested
- `repeated` counts the pictures that are shown again, `dropped` those of the input that are not shown at all

### 5.9 Other Codecs for the Pictures

`--picture-codec <name>` encodes the pictures with this codec. If they have it already and nothing else is requested, they are copied. All other requests for the pictures can be combined with it.

| Name | Samples | Loses | Files |
|---|---|---|---|
| `h264` | 4:2:0, 8 bits | by `--qp`, 0 to 51 (22) | MP4, MOV, MKV, AVI, FLV, TS, MXF |
| `vp8` | 4:2:0, 8 bits, BT.601 | by `--qp`, 0 to 127 (22) | MP4, MOV, MKV, WebM, AVI, IVF |
| `ffv1` | as they are, 8 to 16 bits, also with opacity | nothing | MOV, MKV, AVI |
| `png` | R, G, B, 8 or 16 bits, also with opacity | nothing but by the conversion | MP4, MOV, MKV, AVI |
| `mjpeg` | the chroma samples of the input, 8 bits, BT.601 with the full range | by `--quality`, 1 to 100 (90) | MP4, MOV, MKV, AVI |
| `hap`, `hap_alpha`, `hap_q` | R, G, B, 8 bits; `hap_alpha` with opacity | by its blocks | MOV, MKV, AVI |
| `rawvideo` | `2vuy`, 4:2:2 with 8 bits; for pictures in R, G and B `raw `, also with opacity | nothing but by the conversion | MOV, MKV, AVI (`2vuy` only) |
| `v210` | 4:2:2, 10 bits | nothing but by the conversion | MOV, MKV, AVI |
| `v308`, `v408`, `v410` | 4:4:4, 8 bits, 8 bits with opacity, 10 bits | nothing but by the conversion | MOV, MKV, AVI |
| `r210`, `r10k` | R, G, B, 10 bits | nothing but by the conversion | MOV, MKV, AVI |

1. **If nothing else changes the pictures, they come from the decoder with all their bits and chroma samples.** With a new size, a part, a frame, a filter or a drawn subtitle, they are 4:2:0 with 8 bits before they are encoded (§5.3)
2. **The conversion** is done only where the codec needs it:
   - Another number of chroma samples: each new one is the mean of the old ones around its place, weighted by 1 − d / r, with their distance r or that of the new ones, whichever is greater. So even slopes stay what they are. The old ones lie where the stream says (without a statement as in §5.2), the new ones at the left and in the middle of the rows, and for JPEG in the middle (ITU-T T.871)
   - Between R, G, B and Y, Cb, Cr by the matrices of BT.601, BT.709 and BT.2020 (1, 5, 6, 9 of ITU-T H.273). Pictures that were R, G and B become BT.709. Without a statement the size decides (§5.3). Another matrix is refused
   - Another range or number of bits: black, white and the middle of the colour differences stay where they belong, and everything is rounded once
   - The formats of [Apple's TN2162](https://developer.apple.com/library/archive/technotes/tn2162/_index.html) have the limited range, and 0 to 3 and 1020 to 1023 (0 and 255 of 8 bits) must not appear in them
3. **VP8 has no colours but those of BT.601** (RFC 6386 §9.2), so the pictures get them. **Gray pictures in FFV1** have the full range, because programs take them so whatever the file says
4. Pictures that are transparent somewhere need a codec with opacity. Without one they are refused, as are interlaced pictures
5. High dynamic range (PQ and HLG) is refused for `vp8`, `png`, `mjpeg` and Hap, whose players do not expect it
6. 4:2:2 needs an even width. Rows of `r210` are filled up to a multiple of 64 pixels, as programs expect
7. Each picture of all codecs but `h264` and `vp8` stands alone and is a key frame. VP8 has one every two seconds
8. **What the file says about the pictures:** `colr` has the primaries, the transfer, the matrix and, as `nclx`, the range of the new samples; `pasp` the shape that was stated in the old stream alone. An ICC profile in the old entry stays. AVI has no place for both, so they are named in `not_carried_over`. FFV1 cannot say where the chroma samples lie; if it is not the usual place, this is named, too
9. In Matroska, the formats of QuickTime are `V_QUICKTIME` with their whole sample entry. macOS has no decoder for PNG in a movie
10. `lossless` states whether every sample of the input is unchanged, and none was left out by `--rate`. Everything that is in the file is decoded again: `pictures.decoded` is the digest of all samples in their full depth, and `pictures.colors` compares what the file says about them with what they are

## 6. The Subtitles

### 6.1 Reading the File

- The text is UTF-8, with or without a byte order mark, or UTF-16 with one. Anything else is unsupported_format / unsupported_text_encoding: the file does not state which encoding it has, and a guess can turn every character into another one
- A file that begins with `WEBVTT` is WebVTT, any other one is SubRip
- What cannot be understood is corrupt_file / invalid_subtitles with the number of the line. No line is left out silently
- **SubRip**: blocks, separated by empty lines. A block has a number, which can be missing, a line `H:MM:SS,mmm --> H:MM:SS,mmm`, and the lines of the text. A point is accepted instead of the comma, and positions behind the times are left out (§5.2). (behavior) No standard describes the format
- **WebVTT**: the blocks `NOTE`, `STYLE` and `REGION` are left out. A cue has an identifier, which can be missing, and a line `[H:]MM:SS.mmm --> [H:]MM:SS.mmm` with settings
- Where the empty line between two subtitles is missing, the next one begins with its number, or with its times. In SubRip a line counts as times if a digit and a colon are on both sides of `-->`, in WebVTT if it contains `-->`. A `NOTE`, `STYLE` or `REGION` block with such a line is an error: browsers show that subtitle, and whoever wrote it wanted to hide it
- A subtitle that ends before it begins is an error. One without text or without duration is never seen; the report counts them (`left_out`)

### 6.2 Style

- `<b>`, `<i>` and `<u>` are kept
- Everything else is removed and counted (`markup_removed`): in SubRip the tags `<font>` and `<s>`, `{\...}` and positions, in WebVTT all other tags, classes and settings. The text between tags stays. The names of speakers (`<v Name>`) are removed with their tags
- In SubRip `<` is text unless one of these tags follows. In WebVTT it always begins a tag
- In WebVTT a character can be stated as `&lt;` or, with its number, as `&#39;` or `&#x27;`. WebVTT allows all names of HTML, which are about two thousand. 29 usual ones are known, such as `&amp;`, `&quot;`, `&nbsp;` and `&hellip;`. Any other name or number is unsupported_format / unsupported_format with its line, because the player would show the name

### 6.3 Times

- The times count from the start of the movie as it is played
- The movie does not become longer. A subtitle that ends behind its end is shortened (`shortened` in the report). One that begins there or later is invalid_argument / range_out_of_bounds with its line: the file most likely belongs to another version of the movie
- Subtitles that overlap are shown together, the one that began first on top

### 6.4 The Track

As Apple describes it for [subtitle media](https://developer.apple.com/documentation/quicktime-file-format/subtitle_media):

- Handler `sbtl`, sample entry `tx3g`, media timescale 1000. Between two subtitles, and between the last one and the end of the movie, lies a sample without text. (behavior) ffmpeg 6.1 shows the last sample of a track up to the end of the movie, whatever its duration is
- The track is as wide as the picture as it is shown, 0.15 times as high, and lies at its bottom ([size and placement](https://developer.apple.com/documentation/quicktime-file-format/subtitle_track_header_size_and_placement)). The font size is 0.05 times the height of the picture, the text white. If the movie has a matrix of its own, which players apply to all tracks, the matrix of the track undoes it
- Styles are in `styl`. Their positions count characters. (behavior) A character is a code point of Unicode; Apple's text does not say what counts for those outside of the first 65,536
- All subtitle tracks have to be in one alternate group, and one of them is enabled ([alternate groups](https://developer.apple.com/documentation/quicktime-file-format/preparing_sound_and_subtitle_alternate_groups_for_use_with_apple_devices)). The new track gets the group of those that the input has. It is enabled if none of them is, and the report states it (`enabled`). It lies one layer in front of the picture
- It is the last track, with the next free track number

### 6.5 Drawn Subtitles: The Font

With `--draw-subtitles` the subtitles are read by §6.1 and §6.2 and become a part of the pictures, which are encoded again (§5.5). A track of its own is better wherever players show it: it can be switched off, searched and translated, and the pictures stay as they are.

**The request names a font file.** OMVA neither searches for fonts nor takes another one in place of a missing one. The fonts of a computer differ, so the same request would give different pictures on each.

- Fonts as [OpenType](https://learn.microsoft.com/en-us/typography/opentype/spec/otff) describes them, in a file of their own or in a collection (`ttcf`), with outlines in one of two tables: `glyf` (TrueType) or `CFF `, which most Japanese `.otf` fonts have. Outlines in `CFF2`, fonts that consist of bitmaps, and other kinds of files are unsupported_format / unsupported_font. A number beyond the fonts of the file is invalid_argument / invalid_range
- `CFF ` is read as Adobe's [Technical Notes](https://github.com/adobe-type-tools/font-tech-notes) 5176 and 5177 describe it, with the conditions of [OpenType](https://learn.microsoft.com/en-us/typography/opentype/spec/cff): one font in the table, version 2 of the descriptions, as many outlines as glyphs. A glyph is a small program. The limits of 5177, appendix B, apply to it: 48 numbers in front of an operator, ten subroutines in each other. At most 65,536 operators and pieces of outlines together are the limit of OMVA, because a damaged file can call the same subroutines again and again. The distance to the next letter comes from `hmtx` for both kinds
- What is allowed in `CFF ` but not drawn is unsupported_font: outlines that are to be drawn as strokes, slanted, or in another size than `head` states, glyphs that calculate (`add`, `random` and so on), and glyphs that are put together in the way of Type 1 (four numbers in front of `endchar`). None of the fonts in §8 needs any of this
- A few kilobytes of a damaged font can demand hours of work and any amount of memory. So a dictionary in `CFF ` may have 16,384 bytes, a font 256 parts, and an outline 65,536 straight pieces. The sides of all shapes of a text may be 400,000 times as long as the font is large, and 130 million samples. A picture full of the most complicated characters in Noto Serif CJK needs half of the first number and, in 7680x4320, two fifths of the second. Beyond these limits the font is corrupt_file / invalid_font
- A variable font (`fvar`) is refused as well. Without its variations it would be drawn in the default weight, which is the thinnest one in some widely used fonts, and nobody would be told. The message says that a file with a fixed weight is needed
- What contradicts itself or ends too early is corrupt_file / invalid_font
- Characters are found through a Unicode table of `cmap`, in format 12 or 4. A character without a glyph, or with one that has no outline, is invalid_argument / missing_characters. The message lists all of them with the line in which each of them appears first. Nothing is drawn as an empty box, and nothing is left out. Only characters that are blank by their meaning may have no outline. They leave their place free, also if the font does not have them: the ideographic space as much as the size, others as much as the space of the font. Characters that nobody sees, such as the soft hyphen, the zero width space and the left-to-right mark, are not drawn
- **One character is one glyph, from left to right.** That is right for Japanese, Chinese, Korean syllables, and for Latin, Greek, Cyrillic, Armenian and Georgian letters. Scripts whose letters change their form or order, run from right to left or carry marks (such as Arabic, Hebrew, Devanagari and Thai) need rules that this version does not know. A character outside of the known ranges is unsupported_format / unsupported_script with its line. (behavior) Text from macOS can hold Japanese letters and their voicing marks apart (`か` and U+3099). They are put together before
- Not applied: hinting, which is made for coarse screens, and kerning (`kern`, `GPOS`). The distance of some pairs of Latin letters is therefore a little larger than in a word processor

### 6.6 Drawn Subtitles: Size and Place

All of this is measured in the picture as it is shown. A picture that is stored turned, mirrored, or with samples that are not square gets letters that are upright and in proportion when it is played. The conditions of §5.1 for the shape and the matrix of the picture apply to drawing as well.

- The size of the font (its em) is 0.055 times the height of the picture, or of three quarters of the width if that is less. In 1920x1080 that is 59.4 samples, and 29 Japanese characters fit into a line; in 1080x1920 it is 44.6 and 21
- The text lies in the middle within 90 % of the width, and its last line ends 5 % of the height above the bottom. The baseline is 0.22 of the size above that, the distance of lines is 1.3 times the size
- The lines of the file are kept. A line that is too long is divided into as few lines as possible, and then so that the longest of them is as short as possible. It can be divided at a space and next to a Japanese or Chinese character. As in Japanese typesetting, a line does not begin with a closing bracket, a full stop, a comma, a small kana or the like, does not end with an opening bracket, and `……` and `――` stay together (general knowledge; JIS X 4051 was not opened). A word that is longer than a line is divided anywhere
- Subtitles that overlap in time lie on top of each other (§6.3)
- Text that is higher than 90 % of the picture is invalid_argument / text_too_long with its line
- Letters are white with a black border of 0.07 times the size, with round corners. `<b>` makes the strokes wider by 0.03 times the size, `<i>` slants them by 1 : 5, `<u>` draws a line below the baseline

### 6.7 Drawn Subtitles: Times

A subtitle can appear only when a picture does.

- It appears and disappears with the picture whose start is nearest to the time that the file states. In a movie with 24 pictures or more in a second that is at most 21 ms off
- **If the nearest start is more than 50 ms away, the picture is divided**: it is encoded twice, once without and once with the subtitle, and both together last as long as it did. A recording of slides can show one picture for minutes. Without this, a subtitle would appear with the next slide
- Each subtitle is shown for at least one picture. If it lasts no longer than 100 ms, its start and its end can be nearest to the same picture. Then that picture shows it, and one that lasts longer than 100 ms is divided for it
- One that lasts less than 12 ms in the file is taken as one of 12 ms, and no picture is divided into parts that last less than 6 ms. What changes so shortly after another change does so together with it: if a subtitle begins 1 ms after another one has ended, there is no picture without text in between
- The new track counts time in units of 1 ms or less. If the timescale of the old one is below 1000, it is multiplied by a whole number, so that no time changes
- During a pause (an empty edit) the movie shows no picture, and the time in it does not count: the nearest picture is the one that is shown next to it. A subtitle that ends in a pause is not shown behind it, and one that begins in a pause is not shown in front of it
- One that would appear only while the movie shows no picture is invalid_argument / range_out_of_bounds with its line, as is one that begins behind the end
- The report states how many pictures were divided and by how much the times differ from the file at most. That is 50 ms, or up to 112 ms for a subtitle that itself lasts no longer than 100 ms

### 6.8 Drawn Subtitles: The Samples

- Curves are divided into straight pieces that are at most 1/32 of a sample away from them. Each line of samples is cut 16 times. Along each cut the parts inside of the outline are added up to 1/256 of a sample, where inside means that the outline winds around a point (nonzero). So overlapping strokes do not leave gaps. The sum is how much of the sample is covered, from 0 to 256
- The border is everything that is nearer to the letters than its width. It lies behind the letters
- `out = (in × (256 − border) + black × (border − letters) + white × letters + 128) >> 8`, where white is 235 and black 16, or 255 and 0 if the stream states the full range
- Colour samples go to 128 by the mean of the covers around their place (`chroma_sample_loc_type`, §5.3), so colour does not shine through white letters
- `letters` is never more than `border`, so no step of the mixture needs more than 16 bits (contracts-and-proofs.md §3.1)
- The calculation uses only the basic arithmetic of IEEE 754, so the letters are the same on every system

## 7. How the Output Is Put Together

### 7.1 One Input With All Tracks

The writer of movie-model-spec.md §5 copies tracks of a movie. So the new tracks become part of a movie first, which nobody has to write: it consists of the bytes of the input, whose `moov` counts as `free`, of a further `mdat` with the new samples, and of a new `moov`. The old positions stay valid, because nothing in front of them moves. The new samples lie in a temporary file next to the output, the rest in the input and in memory.

- A track that is encoded keeps its place among the tracks, its number, language, name and references. Its tables, sample entry and edit list are new
- This movie is written and verified like the input of remux. So the exit verification covers the new tracks as well
- A fragmented input is written as an ordinary file first, into a second temporary file. Its samples are described in fragments, which cannot be changed track by track. The same holds for an input whose last box does not state its size

### 7.2 The Sound Track

- Timescale: the sample rate. Every frame has 1024 samples, the last one ends with the sound
- The edit list states when the sound begins and that 1024 samples of the encoder lie in front of it; a sample group `roll` states that a decoder needs one frame more ([Apple](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly))
- `esds` states the buffer (6144 bits for each channel), the greatest rate within a second, and the average
- In QuickTime files the sample entry has version 1 and its description in `wave`, which is [required for MPEG-4 audio](https://developer.apple.com/documentation/quicktime-file-format/sidecompressionparam_atom) there

### 7.3 What No Longer Holds

These statements about the old sound are left out and listed in `not_carried_over`: `iTunSMPB` (gapless playback), `iTunNORM` and `replaygain_*` (volume) among the iTunes metadata, and `ludt` (loudness) in the track.

## 8. Verification

`verified` is true only if all checks hold. Otherwise there is no output (movie-model-spec.md §5.6).

- Each frame is decoded right after it was encoded. The encoder returns it only if the decoder gets the values that it meant (encode-spec.md §11)
- Before the output is written, the movie of §7.1 is read like any other file:
  - `copied_tracks`: every other track has the same samples at the same positions, tables, edit list and sample entries as in the input
  - `sound.samples`, `sound.start_time`: the new track plays exactly as many samples as were encoded, and begins when the old one did, to the unit of the movie timescale
  - `pictures.times`: the new track shows as many pictures as the old one, and each of them appears and disappears when it did, to the unit of the movie timescale. A picture that was divided (§6.7) counts as two
  - `pictures.decoded`: the pictures are decoded once more, from the first to the last one. Every sample has to be the one that the encoder states. So neither the encoder nor the writing can have damaged a picture without being noticed
  - `pictures.place`: everything that is on the screen lies where it did, scaled with the pictures (§5.6). The pictures themselves are shown in the shape of their new size
  - `pictures.orientation`, `pictures.area`: the file turns the pictures as it should, and shows them at the place that follows from §5.7
  - `sound.payload_digest`, `pictures.payload_digest`, `subtitles.payload_digest`: the samples of the new tracks are those that were written, in the same order and with the same sizes
  - `sound.integrated_loudness`, `sound.true_peak`: §4.5
  - `sound.limiter`: the largest reduction in the envelope that was applied is not above `--limiter`. Volume and peak alone could also be right for a sound that was flattened as a whole
  - `drawn_subtitles.visible`: every subtitle of the file can be seen. For each of them, one picture is looked at while the pictures are decoded once more: the one in the middle of the time that the file states, or its neighbour if that is at most 50 ms away and no pause lies between them. It has to be one into which this text was drawn. The mean brightness where the letters are, less that of the border, has to be as it was right after drawing. It may differ by half of what drawing has changed, and by 10 steps of 255 in any case. So neither a missing text nor one in the wrong pictures can pass. Coarse encoding can destroy small letters. The same comparison is made right after such a picture has been encoded, and the run ends there with verification_failed / target_unreachable, the line and the `--qp`
  - `subtitles.place`: the track lies where §6.4 puts it, with all matrices applied
  - `subtitles.cues`: the samples of the new track, read back, show the same texts and styles at the same times as the subtitle file
- The written file is compared with that movie by movie-model-spec.md §6

## 9. Report

As in movie-model-spec.md §7, with `action` for each stream and up to four more sections, which exist if the change was requested:

| Section | Fields |
|---|---|
| `sound` | `track`, `action`, `reason` (if it was copied), `input_lufs`, `input_true_peak_dbtp`, `gain_db`, `limiter_db` (the largest reduction), `limited_seconds` (for how long the sound was lowered by more than 0.1 dB), `output_lufs`, `output_true_peak_dbtp`, `samples`, `codec`, `lossless`, `clipped_samples`, `bit_rate` (requested or chosen), `average_bit_rate`, `filters` |
| `pictures` | `track`, `action`, `reason` (if they were not encoded), `input_size`, `size` (both as shown), `codec`, `chroma` (`gray`, `4:2:0`, `4:2:2`, `4:4:0`, `4:4:4` or `rgb`), `bits`, `lossless`, `qp`, `quality`, `pictures`, `key_frames`, `psnr_db` and `lowest_psnr_db` (how far the brightness is from what was encoded, over all pictures and in the worst one), `input_bytes`, `bytes`, `average_bit_rate`, `used_part` (of the input) and `filled_part` (of the output, as `<W>x<H>+<X>+<Y>` and as they are shown), `orientation` (how the file turns the pictures now), `rate`, `repeated`, `dropped`, `filters` |
| `drawn_subtitles` | `path`, `syntax`, `cues`, `left_out`, `shortened`, `markup_removed`, `font` (its full name, from `name`), `fonts` (how many the file has), `font_size` (in samples of the picture as it is shown), `most_lines`, `pictures` (with text), `divided` (pictures, §6.7), `largest_shift_ms` |
| `subtitles` | `path`, `syntax` (`subrip` or `webvtt`), `language`, `enabled`, `cues`, `left_out`, `shortened`, `markup_removed` |

The `action` of the pictures is `turned` if only the track header changed. `psnr_db` compares the encoded pictures with the scaled ones. It does not say what scaling or a conversion (§5.9) has taken away. For R, G and B it is the mean of the three, and it is `null` if the codec lost nothing.

A value that cannot be measured is `null`, and so are `limiter_db` and `limited_seconds` if nothing was limited. `output_*` are those of the input if the track was copied.

## 10. Conformance

`tests/convert.rs` runs the component on files that are built box by box, `src/subtitles_tests.rs` reads thousands of damaged subtitle files, `src/font.rs` thousands of damaged fonts, and `tests/convert/run_tests.py` lets ffmpeg 9.1 play what convert wrote: the loudness, the sound compared with the original times the gain, the packets of the copied tracks, and the subtitles. Pictures of another size are compared with ones that ffmpeg calculates in that size from the formula of the movie, and not with scaled ones. For parts, frames, turns and rates, ffmpeg does the same with the same movie (`crop`, `pad`, `transpose`, `hflip`, `vflip`, `fps=round=up`), and every picture is compared. Subtitles are drawn with a font that has only squares. Their number, size and shape are known for every picture. One of its cases is a whole job without ffmpeg: two ranges are cut out and joined, and get another volume and subtitles. `tests/systems` demands the same bytes on Linux, macOS and Windows, and `tests/apple` lets AVFoundation read the results: Apple's H.264 decoder has to give the same samples as OMVA's, and the pictures have to have the same shape and times as before. Both also draw a text with the fonts of the system on which they run.

`src/cff.rs` tests each operator against what it stands for by 5177. Beside other programs: of nine fonts with `CFF ` outlines (Noto Sans CJK, Noto Serif CJK, Inter, Loma, Unifont), 27,539 glyphs have the same points as in [fontTools](https://github.com/fonttools/fonttools) 4.69.1, without any difference. Every character of 77 such fonts can be read. In a picture of 1280x720, the samples at the edges of the letters differ by 1.0 to 1.4 % on average from what FreeType draws in 24 times the size.

`src/reshape.rs` tests its steps with hundreds of random sizes, parts, turns and places: each sample has to lie where a calculation for this sample alone puts it.

`src/scale.rs` holds the scaler and its plain form, which adds up what §5.2 defines. A test demands the same samples from both for hundreds of sizes, and Kani proves that no sum overflows (contracts-and-proofs.md §3.1).

`src/raster.rs` calculates the covers of §6.8 with sums of differences. The assignment of texts to pictures is tested with thousands of random combinations of pictures, pauses and texts. A test compares the covers with the plain form, which goes through every unit of each cut, and another one with the winding number of single points.

Compared with ffmpeg 9.1, which does the same with `-af loudnorm` or `-af volume`, `-vf scale` with `-c:v libx264`, `-c:s mov_text`, and `-vf subtitles`, which calls libass:

- Better: the loudness of the result is measured and guaranteed, a limiter works only if it is allowed, only around the peaks, and the report states how much it did (`loudnorm` decides by itself whether it processes the sound dynamically; for short peaks its result is right as well), one encoding is most often enough, peaks beyond full scale and an unreachable target are refused before the work, a request that is fulfilled already changes nothing, subtitles behind the end of the movie and lines that cannot be understood are errors, and statements about the old volume do not stay in the file. Every written picture is read back, a damaged one ends the work with an error, and a movie that begins within a picture keeps that picture and its times. Subtitles are drawn at their time even if one picture lasts for minutes, with the font that was named and no other, and in proportion on samples that are not square
- Better: a turn costs no quality and no time, where `transpose` encodes again. `-vf fps` takes the nearest picture by default, which can be one that the movie does not show yet; the request here has one meaning
- Worse: a new size takes about twice as long (comparison-with-ffmpeg.md §4.1). Pictures between two others are not calculated (`minterpolate`, `framerate`), and the colour beside a picture is always black. Of the codecs that ffmpeg writes, 15 for pictures and 21 for sound, and no HEVC, AV1 or VP9 among them; no text encodings other than UTF-8 and UTF-16, and two subtitle formats of many. Drawn subtitles have one look: no choice of size, colour and place, no styles of ASS, no scripts that need rules for their letters, no kerning, and no variable fonts

## 11. Animations

1. **The end of the output's name decides:** `.gif`, `.apng` and `.webp` in any case. `.png` stays what it is, the name of a single picture, and is refused here. All other requests for the pictures apply first: part, size, direction, rate, filters and drawn subtitles. No other request is needed
2. The pictures are those that the movie shows, with the colours of the file converted to sRGB as frame does it (frame-extract-spec.md). If the movie states no matrix, the size of the picture decides, as for the filters
3. **APNG and WebP lose nothing.** GIF has 256 colours for each picture, chosen for it, and the error is spread to the neighbours (dithering). The report states `is_lossless`, `psnr_db` and `lowest_psnr_db`, and a picture below 15 dB is an error
4. **Times:** GIF counts hundredths of a second, WebP thousandths, and APNG can state the exact fractions of most movies. Each moment is rounded for itself, so the error does not grow. `moved_by_at_most` is the greatest distance in seconds
5. **Pictures of 0.01 s or less are unsupported_format.** Browsers show such a picture for 0.1 s (image-spec.md §3.1-2), and the animation would be up to ten times too slow there. The message names a `--rate` that works. ffmpeg 9.1 writes such files without a word
6. `--plays` is a number from 0 to 65,535, and 0, the default, means without end. Another number is invalid_argument / invalid_range, and `--plays` for another output is invalid_argument / invalid_request
7. The sound, all other tracks, the time before the first picture and boxes outside of the movie have no place and are named in `not_carried_over`. In a pause, the picture before it stays, which is named, too. Options for the sound and for a subtitle track are invalid_argument / invalid_request
8. An animation has at most 65,536 pictures, and 64 Mi pixels in all of them together (100 pictures of 1280x720 have 92 million and need a smaller `--size` or `--rate`). More is unsupported_format, and the message names the options that help
9. **The file is read again**, and the size, the number of pictures, each time, the number of plays and every pixel are compared with the pictures, which are made a second time for it
10. The section `animation` of the report has `format`, `size`, `pictures`, `plays` (`null` without end), `is_endless`, `is_lossless`, `psnr_db`, `lowest_psnr_db` (`null` if nothing was lost) and `moved_by_at_most`

## 12. Open Items

1. A listening test of the limiter. Low tones with 6 dB of reduction are where it is weakest by the two measures
2. The volume of AAC can be changed in steps of 1.5 dB without encoding it again. For which requests would that be good enough
3. Text encodings such as Shift_JIS, if the request states them
4. 3GPP TS 26.245 (`tx3g`) and the W3C recommendation of WebVTT were not opened. The first is stated by Apple's description, the second from general knowledge
5. Where the place of the colour samples and the guess of the players (§5.3) are stated. The text of H.264 was not opened, and the guess is what players do as far as is generally known (behavior)
6. A movie cut from one with open groups begins at a key frame that is no IDR picture. The decoder refuses it, and so does convert whenever it has to encode the pictures
7. Sections of the work for several workers at the same time. The parts exist (sound, subtitles and pictures do not depend on each other), the division belongs to the planning layer
8. Variable fonts, and with them outlines in `CFF2`
9. A choice of size, colour and place of drawn subtitles
10. `raw ` in AVI needs rows from the bottom to the top. It is refused
11. The opacity of `v408` is written by TN2162, from 16 to 235. ffmpeg 9.1 reads it as 0 to 255

## Change History

- v0.17 (2027-01-02): Other codecs for the sound (§4.7) and the pictures (§5.9). AAC from sound that had lost nothing gets 128,000 bits per second for each channel (§4.4). Filters accept pictures in R, G and B whose file states that in `colr`
- v0.16 (2027-01-02): Animations in GIF, APNG and WebP are written (§11). Movies with uncompressed pictures, Hap, H.261 and Theora, and animated PNG, can be changed
- v0.15 (2027-01-02): Filters for pictures and sound (filters-spec.md)
- v0.14 (2027-01-02): Animations in GIF and WebP, and movies in FFV1, can be changed. The codec of a track is checked only if the track is copied
- v0.13 (2027-01-02): Movies in Motion JPEG and PNG can be changed
- v0.12 (2027-01-02): Pictures with more chroma samples than 4:2:0, and pictures in G, B and R, can be changed (§5.3)
- v0.11 (2027-01-02): Pictures in VP8 and MPEG-2 can be changed. Interlaced ones are refused
- v0.10 (2027-01-01): Pictures in AV1 and VP9 can be changed. The result is H.264 with 8 bits, in which the film grain of AV1 is part of the pictures
- v0.9 (2027-01-01): Pictures in HEVC can be changed. The result is H.264 with 8 bits. Colour boxes stay, also those of high dynamic range, and what the output does not have any more, such as a second layer, is in `not_carried_over`
- v0.8 (2027-01-01): the name of the output can lead to a Matroska or WebM file (matroska-spec.md §8)
- v0.7 (2027-01-01): Parts, frames, directions and rates (§5.7, §5.8)
- v0.6 (2027-01-01): The encoder uses B pictures. So there are composition offsets, and an edit list wherever pictures are encoded (§5.4)
- v0.5 (2026-12-26): Fonts with outlines in `CFF ` (§6.5)
- v0.4 (2026-12-25): Subtitles drawn into the pictures (§6.5 to §6.8)
- v0.3 (2026-12-25): Another size and quality of the pictures (§5). The former sections 5 to 10 are 6 to 11 now
- v0.2 (2026-12-25): A limiter (§4.6), and the checks for it
- v0.1 (2026-12-25): First version, with volume and subtitle tracks
