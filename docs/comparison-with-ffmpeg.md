# OMVA Comparison with ffmpeg

| Item | Content |
|---|---|
| Document name | OMVA Comparison with ffmpeg |
| Version | 0.39-draft (2027-01-02) |
| Status | Draft |
| Scope | How every change of OMVA is compared with ffmpeg, and where OMVA is ahead and behind |

## 1. Decision

The owner decided on 2026-12-23 that OMVA is compared with the latest ffmpeg, and on 2026-12-24 that this happens with every change, to see whether OMVA is ahead. On 2026-12-25 the owner asked to see the figures each time, with how many times faster or slower OMVA is. `tests/versus/run_tests.py` does it. CI runs it for every pull request (job `versus`) and shows the tables of §4 in the summary of the run, in Japanese.

## 2. Rules

1. **The same jobs.** Each component has questions with a known answer and one or two long jobs. OMVA and ffmpeg get the same files, and ffmpeg gets the command that is usual for the job.
2. **Neither of the two is the judge.** The right answer follows from how the material is made: pictures that show their number, a sound whose pitch tells the time, tones whose loudness can be calculated.
3. **Refusing** is the right answer to a job that cannot be done as asked, and a wrong one to every other.
4. **For the caller.** OMVA is made for an AI as the caller, which cannot look at the result (design.md §1, §2.3). So it counts how many wrong answers are reported as success, that is with exit code 0, how many jobs give their result in JSON, and how many commands the jobs need.
5. **Time** is the best of three runs, or of up to ten if they are short. The files are in memory, so that the speed of a disk does not count. OMVA waits until its output is on the disk, and ffmpeg does not. What that costs is not in the tables. **Memory** is the most that a program holds at one time. Linux counts the memory of the program that starts another one as memory of the other one, so that less than about 11 MB cannot be measured. The tables say "≤ 11" there.
6. **Level** means a difference of less than 20 percent or 0.02 s in time, and of less than 10 percent in memory.
7. **The latest stable ffmpeg** is used, in the build that starts fastest of those that were tried. That of FFmpeg-Builds needs 13 ms to start. That of conda-forge, used until version 0.2, needs 52 ms, because it loads 105 shared libraries. For a short file this would be most of the time. The version is in `.github/actions/ffmpeg/action.yml` and `.claude/skills/verify/check.py`.
8. **Size at the same quality.** Both programs encode six movies of 90 pictures (640x360) in four qualities each, and the curves of size over quality are compared (Bjøntegaard's method). The figure says how many times as large OMVA's files are on average over the qualities that both reach. No single number is the eye, so there are three: PSNR and SSIM of the luma, and VMAF. ffmpeg uses libx264 with its default preset and `-crf`, and a key frame every 2 s as convert does. x264's defaults aim at what the eye sees, which costs PSNR and SSIM. How the encoders compare without that is in encode-spec.md §8. ffmpeg measures both files, and convert's own statement of the PSNR has to agree with that.

## 3. When the comparison fails

`run_tests.py` lists where OMVA is known to be behind, each time with the reason. The comparison fails if OMVA

- answers a question wrongly that is not in the list
- answers a question of the list rightly. The entry has to go then
- needs more than 1.5 times the time or 1.1 times the memory of ffmpeg in a job that is not in the list
- writes files that are larger at the same quality than the list accepts, by more than 0.02 times the size of ffmpeg's. These figures are the same in each run. If they become lower by as much, the entry has to be lowered, so that nothing of it is lost again unnoticed
- needs more than the limit that the list sets for a job. The limits come from the computers of the CI and lie above what was measured there, because times vary

A new entry and a higher limit need a reason in the pull request. A change that makes a component faster or smaller lowers the limit.

## 4. State

Measured on 2027-01-02 with ffmpeg 9.1 on Linux with 4 processors (Intel Xeon, 2.10 GHz). The summary of the latest run of the CI has the present figures. The computers of the CI are newer, and ffmpeg gains more from that. OMVA is ahead and behind in the same jobs there, but by other factors: 5.1 times faster instead of 8.3 for the loudness of 10 minutes (run of 2026-12-25).

| | OMVA | ffmpeg |
|---|---|---|
| Right answers to 131 questions | 130 | 83 |
| Wrong answers reported as success | 0 | 48 |
| Results in JSON, of 47 jobs | 47 | 2 |
| Commands for 47 jobs | 47 | 51 |

| 47 jobs | OMVA ahead | level | OMVA behind |
|---|---|---|---|
| time | 17 | 9 | 21 |
| memory | 37 | 2 | 8 |

| job | time | memory | time, OMVA / ffmpeg | memory, OMVA / ffmpeg |
|---|---|---|---|---|
| probe: 1 min of 1080p | level | **at least 3.4 times less** | ≤ 0.01 / 0.02 s | ≤ 11 / 37 MB |
| probe: 5 min of MP3 without an index | level | **at least 2.8 times less** | ≤ 0.01 / ≤ 0.01 s | ≤ 11 / 30 MB |
| remux: 1 min of 1080p | **2.2 times faster** | **at least 3.5 times less** | 0.05 / 0.11 s | ≤ 11 / 39 MB |
| remux: 1 min of 1080p from MKV | **1.7 times faster** | **at least 3.4 times less** | 0.06 / 0.11 s | ≤ 11 / 38 MB |
| remux: 1 min of 1080p from a transport stream | **1.5 times faster** | **at least 3.8 times less** | 0.10 / 0.14 s | ≤ 11 / 42 MB |
| remux: 1 min of 1080p from FLV | **1.5 times faster** | **at least 3.7 times less** | 0.07 / 0.11 s | ≤ 11 / 41 MB |
| remux: 1 min of 1080p to MKV | 1.3 times slower | **at least 3.5 times less** | 0.12 / 0.10 s | ≤ 11 / 38 MB |
| remux: 1 min of 1080p to a transport stream | 1.8 times slower | **at least 3.5 times less** | 0.18 / 0.10 s | ≤ 11 / 38 MB |
| cut: 30 s out of 1 min of 1080p | **2.3 times faster** | **at least 3.5 times less** | 0.03 / 0.06 s | ≤ 11 / 38 MB |
| cut: 8 min out of 10 min of uncompressed sound | **3.6 times faster** | **at least 2.9 times less** | 0.10 / 0.37 s | ≤ 11 / 33 MB |
| extract: the sound of 1 min of 1080p | **at least 5.8 times faster** | **at least 3.5 times less** | ≤ 0.01 / 0.06 s | ≤ 11 / 39 MB |
| join: three times 1 min of 1080p | **2.1 times faster** | **at least 4.2 times less** | 0.16 / 0.33 s | ≤ 11 / 46 MB |
| decode: 5 min of AAC | **2.6 times faster** | **at least 3.0 times less** | 0.18 / 0.47 s | ≤ 11 / 33 MB |
| decode: 5 min of MP3 | **2.6 times faster** | **2.7 times less** | 0.20 / 0.53 s | 12 / 33 MB |
| decode: 5 min of FLAC | level | **2.2 times less** | 0.43 / 0.51 s | 14 / 32 MB |
| decode: 5 min of AC-3 in 5.1 | level | **1.2 times less** | 0.59 / 0.61 s | 27 / 33 MB |
| loudness: measure 10 min of WAV | **9.6 times faster** | **at least 3.2 times less** | 0.24 / 2.27 s | ≤ 11 / 36 MB |
| loudness: make 1 min of WAV louder | **22 times faster** | **at least 6.9 times less** | 0.08 / 1.87 s | ≤ 11 / 77 MB |
| silence: 10 min of WAV | **5.9 times faster** | **at least 2.9 times less** | 0.05 / 0.32 s | ≤ 11 / 32 MB |
| black: 1 min of 1080p | level | **1.2 times less** | 2.19 / 2.34 s | 82 / 99 MB |
| black: 1 min of 1080p, parts of 2 s or more | **11 times faster** | **1.6 times less** | 0.21 / 2.36 s | 62 / 99 MB |
| black: 20 s of HEVC in 1080p | 11 times slower | 2.4 times more | 12.18 / 1.12 s | 237 / 97 MB |
| black: 20 s of AV1 in 1080p | 7.6 times slower | 5.4 times more | 12.01 / 1.59 s | 474 / 87 MB |
| black: 20 s of VP9 in 1080p | 6.2 times slower | 4.4 times more | 7.37 / 1.18 s | 312 / 70 MB |
| black: 20 s of VP8 in 1080p | 3.3 times slower | 1.6 times more | 2.81 / 0.86 s | 113 / 71 MB |
| black: 20 s of MPEG-2 in 1080p | 6.3 times slower | **2.0 times less** | 4.04 / 0.64 s | 26 / 51 MB |
| black: 20 s of interlaced 1080p | level | **1.4 times less** | 0.91 / 0.83 s | 73 / 101 MB |
| black: 20 s of 1080p with one key frame | 1.6 times slower | **1.9 times less** | 1.24 / 0.77 s | 52 / 99 MB |
| faults: 1 min of 1080p | 2.0 times slower | level | 4.85 / 2.42 s | 95 / 99 MB |
| frame: a picture in 1 min of 1080p | level | **1.5 times less** | 0.07 / 0.07 s | 72 / 107 MB |
| frame: a picture in 20 s of HEVC in 1080p | 2.3 times slower | 1.3 times more | 0.35 / 0.16 s | 152 / 117 MB |
| frame: a picture in 20 s of AV1 in 1080p | 9.6 times slower | level | 1.33 / 0.14 s | 93 / 99 MB |
| frame: a picture in 20 s of VP9 in 1080p | 4.0 times slower | **1.2 times less** | 0.55 / 0.14 s | 72 / 87 MB |
| frame: a picture in 20 s of VP8 in 1080p | 3.0 times slower | **2.2 times less** | 0.33 / 0.11 s | 37 / 80 MB |
| frame: a picture in 20 s of MPEG-2 in 1080p | level | **2.0 times less** | 0.09 / 0.08 s | 34 / 68 MB |
| frame: a picture in 20 s of interlaced 1080p | 1.2 times slower | **1.9 times less** | 0.15 / 0.13 s | 55 / 102 MB |
| frame: a picture 10 s behind the only key frame | 1.4 times slower | **1.6 times less** | 0.68 / 0.49 s | 68 / 107 MB |
| frame: a photo of 12 megapixels as PNG | 2.0 times slower | 1.7 times more | 0.58 / 0.29 s | 176 / 105 MB |
| frame: a photo of 12 megapixels as TIFF | 11 times slower | 2.4 times more | 1.73 / 0.15 s | 330 / 140 MB |
| frame: a PNG of 12 megapixels as JPEG | 3.2 times slower | 1.5 times more | 2.03 / 0.63 s | 186 / 125 MB |
| analyze: 1 min of 1080p | **8.3 times faster** | **at least 4.1 times less** | 0.07 / 0.57 s | ≤ 11 / 46 MB |
| convert: 5 s of 1080p with a fade and stronger colours | 4.2 times slower | **1.8 times less** | 11.89 / 2.85 s | 341 / 608 MB |
| convert: the sound of 1 min of 1080p through an equalizer and a compressor | level | **1.6 times less** | 1.28 / 1.43 s | 23 / 38 MB |
| convert: the sound of 1 min of 1080p at another loudness | **3.5 times faster** | **4.9 times less** | 0.70 / 2.42 s | 16 / 80 MB |
| convert: subtitles added to 1 min of 1080p | **2.0 times faster** | **at least 3.4 times less** | 0.05 / 0.10 s | ≤ 11 / 38 MB |
| convert: 5 s of 1080p as 720p | 2.2 times slower | **2.3 times less** | 2.77 / 1.26 s | 139 / 326 MB |
| convert: subtitles drawn into 5 s of 1080p | 1.8 times slower | **2.7 times less** | 4.57 / 2.52 s | 222 / 611 MB |

| size of a movie at the same quality, ffmpeg = 1 | PSNR | SSIM | VMAF |
|---|---|---|---|
| a camera that turns | 0.73 | 0.79 | 0.61 |
| things that pass each other | 0.96 | 1.06 | 0.99 |
| a grainy film | 0.76 | 0.74 | 0.98 |
| somebody in front of a camera that stands still | 0.83 | 0.90 | 0.74 |
| slides with text | 0.76 | 0.64 | 0.79 |
| a zoom into fine detail | 0.95 | 1.08 | 1.09 |

| right answers | OMVA | ffmpeg | questions |
|---|---|---|---|
| probe | 8 | 3 | 8 |
| remux | 21 | 14 | 21 |
| cut | 9 | 7 | 9 |
| extract | 5 | 2 | 5 |
| join | 2 | 0 | 2 |
| decode | 12 | 8 | 12 |
| loudness | 6 | 6 | 7 |
| silence | 5 | 5 | 5 |
| black | 4 | 2 | 4 |
| faults | 6 | 5 | 6 |
| frame | 20 | 13 | 20 |
| analyze | 3 | 3 | 3 |
| convert | 29 | 15 | 29 |

| what ffmpeg lists | ffmpeg | OMVA can do it too |
|---|---|---|
| formats to read | 378 | 44 |
| formats to write | 193 | 18 |
| decoders | 561 | 52 |
| encoders | 231 | 25 |
| filters | 567 | 76 |

### 4.1 Where OMVA is behind

| Component | What is behind | Why |
|---|---|---|
| loudness | More than two channels are refused | loudness-spec.md §3.1 |
| convert | No target codec for sound but AAC-LC, and more than two channels are refused | convert-spec.md §1 |
| convert | Drawn subtitles have one look, and variable fonts cannot be used. libass draws the styles of ASS and nearly every script, with any font | convert-spec.md §6.5, §11 |
| convert | Pictures in another size take 2.2 times the time, and drawing subtitles into them 1.8 times. Until version 0.21 it was 1.3 times and the same time. B pictures, a more thorough search for motion, and the choice of transforms and levels cost this time, and make files much smaller (next row) | The encoder has no vector instructions written by hand (encode-spec.md §8) |
| convert | Filters for pictures: a fade and stronger colours in 5 s of 1080p take 4.2 times the time. Most filters need about 1.5 s more for each second of 1080p, those that work by a table (brightness, gamma, curves and the like) about 0.2 s, and `non_local_means` about 18 s | The filters calculate in R, G and B with 16 bits and not in the samples themselves, and have no vector instructions written by hand |
| convert | Things that pass each other and a zoom into fine detail make files that are up to 1.1 times as large at the same quality by one or two of the three measures. Until version 0.21 all movies took 1.2 to 2.9 times as much, and slides with text 1.2 times until 0.24 | The encoder does not divide the bits within a picture (encode-spec.md §4) |
| remux | Writing an MKV file takes 1.1 to 1.3 times the time, depending on the run | The movie is verified in memory before it is written, and the whole file afterwards (matroska-spec.md §8). ffmpeg verifies neither |
| remux | Writing a transport stream takes 1.8 times the time | The finished file is read back and compared with the movie, packet by packet (containers-spec.md §8). ffmpeg does not do that |
| decode | If a computer has only one processor core, 1.4 times the time for AAC, 1.6 times for MP3, and 1.7 times for FLAC with 24 bits (1.4 times with 16 bits) (audio-decode-spec.md §11). With four cores FLAC took 1.1 to 2.3 times the time, depending on the processor, before its checksum got a thread of its own. That takes a fifth of the time away | The output is read back and compared, and the decoders have few vector instructions. With several cores the work is divided among them, except for the MD5 checksum of FLAC and the comparison, each of which one thread does |
| decode, black | AC-3 in 5.1 took 1.1 times the time here and 1.4 times on a computer of the CI, and black pictures in interlaced 1080p 1.0 and 1.5 times | The decoders have no vector instructions written by hand, and the ratio depends on the processor |
| black, frame | In movies with few key frames, 1.5 times the time for black if it has to find parts of 0.1 s, and 1.5 times for a picture 10 s behind the key frame (20 s of 1080p with one key frame). Two movies of 10 s and 15 s in 832x480, with one and two key frames, take 1.6 and 1.1 times the time in black (1.4 and 0.8 times for parts of 2 s or more), but only 0.6 and 0.5 times in frame | ffmpeg's H.264 decoder uses instructions that were written by hand for each kind of processor. Without them (`-cpuflags 0`) it needs about as long as OMVA's: 1.98, 1.47 and 2.48 s against 1.73, 1.37 and 2.44 s for three movies of 90 pictures in 1080p on one processor core, and with them 0.90, 0.62 and 1.32 s. The pictures between two key frames are decoded side by side, but each waits for parts of the ones it refers to |
| black, frame | HEVC takes much longer: 11 times the time if black has to decode every picture of 20 s of 1080p, 2.3 times for one picture in frame, and 2.4 and 1.3 times the memory. convert was not measured. The movie states a checksum for each picture, which OMVA compares and ffmpeg does not unless it is asked | ffmpeg's HEVC decoder uses instructions that were written by hand for each kind of processor, and begins a picture when the needed part of another one is ready. OMVA waits for the whole picture, so that two of the four processor cores stand idle, and keeps every sample in 16 bits |
| black, frame | AV1, VP9, VP8 and MPEG-2 take much longer: 7.6, 6.2, 3.3 and 6.3 times the time if black has to decode every picture of 20 s of 1080p. For one picture in frame it is 9.6, 4.0, 3.0 and 1.1 times. black needs 5.4, 4.4 and 1.6 times the memory for the first three. convert was not measured | The pictures are decoded one after the other, and OMVA divides the work only at key frames that nothing behind them looks back over. The usual streams of MPEG-2 have none, so one processor core does everything. ffmpeg works on several pictures or parts of a picture at once, with instructions that were written by hand for each kind of processor |
| faults | 1.9 to 2.2 times the time, depending on the run, for 1 min of 1080p. 2.4 to 3.1 times on the computers of the CI, depending on their processor | Unlike black, it has to decode every picture, and ffmpeg's H.264 decoder uses instructions that were written by hand for each kind of processor |
| frame | A photo of 12 megapixels takes 2.0 times the time and 1.7 times the memory as PNG, 11 and 2.4 times as TIFF, and a PNG of this size 3.2 and 1.5 times as JPEG. A picture of 1080p out of a movie takes 0.03 to 0.08 s longer than until 0.35, because it is compressed now | Pictures are decoded and written on one thread, and what was written is read back and compared |
| frame | A JPEG of the same quality has 0.93 to 1.56 times the bytes (5 pictures, 1.2 times in the middle) | The Huffman tables are those of the standard, and not made for the picture (image-spec.md §6) |

### 4.2 Where ffmpeg answers wrongly

The right column says what else can be asked of ffmpeg 9.1, as tried on 2026-12-25. It avoided 15 of the 31 wrong answers that were known then. All of them come with exit code 0. With OMVA, the caller does not have to know such things. That is its purpose. Of the questions that are asked here, it answers none wrongly since version 0.36.

| Job | What ffmpeg does | What helps |
|---|---|---|
| probe | The length of an MP3 with a variable bit rate and no index is 27.96 s instead of 30.04 s. A warning says that it is estimated | `-count_packets`, and calculating it from the number of packets |
| probe | The length of two MP3 files in a row is 55.94 s instead of 60 s, with the same warning | The same, to 0.11 s |
| probe | A mirrored picture is reported as turned by −180 degrees | The matrix that is printed beside the angle |
| probe | Layer II sound in MP4 is called `mp3` | Nothing found |
| probe | A ZIP archive with an MP3 in it is reported as an MP3 | Nothing found |
| remux, extract | A sound that begins late begins 21 ms early, with what the encoder has put in front of it. A pause of 1 s is filled with the second in front of it, which is heard twice. Where a part is to be played twice, the last 13 ms of the first time are missing | Nothing found |
| remux, decode | Half a file becomes a file, with exit code 0 and a message in the log | `-xerror` |
| remux | A movie with 29.97 pictures per second, copied from MKV, has pictures of 33 and 34 ms in turn, because MKV states whole milliseconds | Nothing found |
| remux | If a transport stream contains a packet twice, which its standard allows (H.222.0 §2.4.3.3), the packet is taken twice, and pictures are damaged, with exit code 0 | Nothing found |
| remux | Copied to AVI, a movie shows the pictures that it hides in front of its beginning, with exit code 0 | Nothing found |
| cut | The pictures end 0.13 s and 0.17 s later than requested | `-shortest` in the first case. In the second it leaves out the last picture |
| join | In every clip but the last, 5 ms or 9 ms of the sound are lost | Nothing found |
| decode | A FLAC file in which one byte was changed is decoded to other samples than were encoded, with exit code 0 and no message, although the file states a checksum of all samples | Comparing the output of `-f md5` with the checksum in the header |
| frame | A picture of HEVC in which one bit was changed is written damaged, with exit code 0, although the stream states a checksum for it | `-err_detect crccheck+explode -xerror` |
| frame | OpenEXR states amounts of light, and ffmpeg writes them into the picture as they are. Half of the light becomes a gray of 128 instead of 188, so that the picture is too dark | Nothing found |
| frame | White is 240 instead of 255 in a BMP picture with 4 bits for each colour | Nothing found |
| decode | A pause in AAC sound is left out | `aresample=async=1` puts it in, but then the sound behind it comes 5 ms early |
| loudness | If the peaks do not allow the loudness, the sound is changed by a factor that varies with time, with exit code 0 | Its report says `dynamic` |
| black | A black part at the end of the movie ends one picture early | `tpad=stop=1:color=white` in front of the filter |
| black | If a movie begins within a black picture, the rest of this picture is left out | Nothing found |
| frame | Between two changes, the next picture is written instead of the one on the screen | `select='lte(t,1.51)'` with `-update 1`, which decodes the movie from its beginning |
| frame | For the time of the last picture there is no file, with exit code 0 | The same |
| faults | `vfrdet` reports a variable rate for 29.97 pictures per second in MKV, because MKV states whole milliseconds | Nothing found |
| convert | Sound of 10 s with two levels gets 0.5 LU less than requested: `loudnorm` measures −21.5 LUFS, and `ebur128` of ffmpeg itself −22.0. With 40 s the difference is 0.1 LU | `ebur128`, and `volume` with the difference |
| convert | If the peaks do not allow the loudness, the factor varies with time, as in loudness. A gain that takes the samples beyond full scale is applied, and players cut them off | The report of `loudnorm` says `dynamic`; `volumedetect` before the gain |
| convert | Of two subtitles that overlap, the first one disappears when the second one begins | Nothing found |
| convert | A subtitle that ends 5 s behind the movie makes the movie 5 s longer | `-shortest` or `-t` |
| convert | If the time of a subtitle cannot be read, its lines are shown as text of the one before | Nothing found |
| convert | From the first subtitle on that is not UTF-8, all are missing, with exit code 0 and a message in the log | `-xerror`, or `-sub_charenc` if the encoding is known |
| convert | If a movie begins within a picture, its pictures in another size begin with the next one. All of them are shown up to one picture too early | Nothing found |
| convert | A subtitle drawn into a movie of slides, with one picture in 10 s, is missing if no picture begins while it is shown | The filter `fps` in front of `subtitles`, which makes many pictures of each |
| convert | A drawn character that the named font does not have is taken from another font of the computer, without a warning. So the result depends on the computer | `-v info` names each font that is used |
| convert | Drawn letters are as wide as samples that are not square make them | `original_size` of the filter, with the size in which the movie is shown |
| convert | `amix` mixes music into a movie, and both are half as loud afterwards | `normalize=0` |
| convert | An equalizer makes the sound louder than full scale. The peaks are cut off, with exit code 0 and no message | `volumedetect` behind it, with decimals in between |

Found outside the questions:

- If the inverse transform of a block exceeds 16 bits, which H.264 does not allow, the numbers wrap around in ffmpeg 9.1. A stream whose quantiser offset for Cr had been changed showed samples of 4 instead of 255 there, with exit code 0 and no message. Slices that end before the next one begins, or go on behind its beginning, can pass in the same way. OMVA refuses such streams (video-decode-backend-spec.md §7.6)
- H.264 can repeat a picture in a coarser version, for receivers that lost parts of the first one (redundant coded pictures, Baseline profile). For a stream of 12 pictures made in this way, ffmpeg 9.1 showed neither version for 10 of them. It wrote messages and ended with exit code 0. OMVA shows the first version of each
- If ffmpeg 9.1 writes a movie with B pictures with `-movflags frag_every_frame`, some pictures get wrong times. Of 200 pictures that were copied in this way, ffmpeg itself showed 196, with exit code 0. With `frag_keyframe` all 200 were right
- `-r 10` takes other pictures out of a movie with 30 per second than those that it shows at these times: at 2.5 s, number 71 and not 75. With `-vf select` the right ones come. Pillow reads the same numbers out of the files. `-ss 2.5` on an animated WebP ends with exit code 0 and without a picture
- Four runs at a time wrote the same output with ffmpeg 9.1, each with `-n`, which forbids overwriting. In 16 of 100 rounds more than one of them ended with exit code 0, and in 9 rounds the output was none of the four files. With OMVA one run reports success in every round, and the output is its file (movie-model-spec.md §5.6)

### 4.3 What the figures do not say

- The questions were chosen from what went wrong in OMVA or in ffmpeg while the components were examined. They do not tell how often either of them is wrong in everyday use.
- ffmpeg does many more jobs, as the last table shows. OMVA reads MP4, MOV, MKV, WebM, MPEG transport and program streams, AVI, FLV, MXF, Ogg, FLAC, MP3, AC-3, E-AC-3, ADTS, WAV, RF64, AIFF, CAF, AU, GIF, WebP, and single pictures in JPEG, PNG, JPEG 2000 and 20 further formats (image-spec.md §3.2), and writes MP4, MOV, M4A, MKV, WebM, WAV, and the 12 formats of containers-spec.md §8. It decodes AAC-LC, MP3, FLAC, AC-3, E-AC-3, H.264 (4:2:0, 8 bit), HEVC (progressive, up to 16 bits), AV1, VP9, VP8, MPEG-2, FFV1, JPEG, JPEG 2000, PNG, GIF, WebP and PCM of 8, 16, 24 and 32 bits, and encodes H.264 (High profile), AAC-LC, PCM, PNG, JPEG, WebP and JPEG 2000 (both without loss), and 18 further picture formats. It reads subtitles from SubRip and WebVTT files. Of the filters it has the loudness, measured and changed by one factor, a limiter, silence, black pictures, and another size, part, frame, direction and rate of the pictures, and 59 of those that `convert --filter` and `--sound-filter` offer (filters-spec.md). The counts do not tell how important an entry is. A job that OMVA does not have is not in the other tables.
- Time and memory were measured on Linux only. The answers are the same on macOS and Windows, because the components write the same bytes there (`tests/systems`).
- The material is encoded with x264, LAME and ffmpeg's AAC encoder, so that OMVA does not read its own files only.
- How good encoded sound is does not count here. encode-spec.md §11 compares the AAC encoders of both: which one is ahead depends on the bit rate, the sound and the measure.

## 5. Change History

| Version | Date | Change |
|---|---|---|
| 0.1-draft | 2026-12-25 | First version, with ffmpeg 9.1 |
| 0.2-draft | 2026-12-25 | black and frame measured again after the H.264 decoder became faster. Movies with few key frames added to §4.1 |
| 0.3-draft | 2026-12-25 | Measured again with a build of ffmpeg that starts four times as fast and needs less memory (§2-7). OMVA is no longer ahead in time for probe and analyze by the margin of §2-6 |
| 0.4-draft | 2026-12-25 | Measured again after loudness, silence and analyze have learned to read the sound part by part. OMVA is ahead in time and in memory in every job that measures sound |
| 0.5-draft | 2026-12-25 | Several runs that write the same output at the same time (§4.2). The figures of the CI in §4 corrected: they had been those from before 0.4-draft |
| 0.6-draft | 2026-12-25 | cut takes the samples of uncompressed sound together instead of one by one, and is ahead there now (§4) |
| 0.7-draft | 2026-12-25 | decode works on all processor cores, and with a faster transform. It is ahead for AAC and MP3 now, and OMVA in every job with sound. Measured again (§4) |
| 0.8-draft | 2026-12-25 | black examines only the pictures on which its report depends. A second job for it, with its default minimum duration, where it is ahead. Measured again (§4) |
| 0.9-draft | 2026-12-25 | The H.264 decoder reads and transforms the residual faster, and refuses streams that break the limits of the standard (§4.2). black and frame are less far behind. Measured again (§4) |
| 0.10-draft | 2026-12-25 | black decodes only the luma samples. It is level with ffmpeg now if it has to find parts of 0.1 s, in time and in memory. Measured again (§4) |
| 0.11-draft | 2026-12-25 | The pictures between two key frames are decoded on all processor cores. Two jobs with a movie that has only one key frame, in which OMVA is behind (§4.1). Measured again (§4) |
| 0.12-draft | 2026-12-25 | frame converts the colours and writes the PNG faster. It is ahead now for a picture near a key frame. Measured again (§4) |
| 0.13-draft | 2026-12-25 | cut begins with the picture on the screen at the requested time. One question more is answered rightly (§4). Measured again |
| 0.14-draft | 2026-12-25 | cut, join and remux copy subtitles, chapters and timecodes, and remux no longer refuses uncompressed sound. Both rows are gone from §4.1. Three new questions about a part with such tracks (§4). Measured again |
| 0.15-draft | 2026-12-25 | convert, with ten questions and two jobs. Measured again (§4) |
| 0.16-draft | 2026-12-25 | convert has a limiter. One question more, which both answer right. Measured again (§4) |
| 0.17-draft | 2026-12-25 | convert changes the size of the pictures. Seven questions and one job more. In the job OMVA is behind in time (§4.1). Measured again (§4) |
| 0.18-draft | 2026-12-25 | convert draws subtitles into the pictures. Six questions and one job more. The programs are built with optimization across all of the code. Measured again (§4) |
| 0.19-draft | 2026-12-25 | convert encodes pictures on all processor cores. Measured again (§4) |
| 0.20-draft | 2026-12-25 | The H.264 encoder compares and transforms 16 blocks at once. Drawn subtitles take about as long as with ffmpeg now. Measured again (§4) |
| 0.21-draft | 2026-12-26 | The size of movies at the same quality is compared, with limits (§2, §3). It shows that the encoder is much further behind than stated before (§4.1). Measured again (§4) |
| 0.22-draft | 2027-01-01 | The encoder uses B pictures and several reference pictures: smaller files, more time (§4.1). Measured again (§4) |
| 0.23-draft | 2027-01-01 | The encoder searches for motion more thoroughly: files of things that pass each other are 6 % smaller (§4.1). Measured again (§4) |
| 0.24-draft | 2027-01-01 | The encoder uses the 8x8 transform and chooses levels by their cost: smaller files, more time (§4.1). Measured again (§4) |
| 0.25-draft | 2027-01-01 | The encoder's groups follow cross-fades and cuts: files of slides with text are a third to a half smaller and no longer behind (§4.1). Measured again (§4) |
| 0.26-draft | 2027-01-01 | Parts, frames, directions and rates of the pictures: 14 filters of ffmpeg have a counterpart now (§4). Measured again |
| 0.27-draft | 2027-01-01 | OMVA reads Matroska and WebM: two questions and one job more (§4). Measured again |
| 0.28-draft | 2027-01-01 | OMVA writes Matroska and WebM: two questions and one job more (§4). Measured again |
| 0.29-draft | 2027-01-01 | OMVA reads MPEG transport streams: two questions and one job more (§4, §4.2). Measured again |
| 0.30-draft | 2027-01-01 | OMVA reads and decodes FLAC: two questions and one job more (§4, §4.2). Measured again |
| 0.31-draft | 2027-01-01 | OMVA decodes HEVC: two questions and two jobs more (§4, §4.1). Measured again |
| 0.32-draft | 2027-01-01 | The component faults: six questions and one job more (§4, §4.1, §4.2). Only these were measured; the other figures are those of 0.31. The checksum of FLAC has a thread of its own (§4.1) |
| 0.33-draft | 2027-01-01 | OMVA decodes AV1 and VP9: two questions and four jobs more (§4, §4.1). Measured again |
| 0.34-draft | 2027-01-02 | OMVA decodes VP8 and MPEG-2: two questions and four jobs more (§4, §4.1). Measured again |
| 0.35-draft | 2027-01-02 | OMVA decodes AC-3, E-AC-3 and interlaced H.264: three questions and three jobs more (§4). Measured again |
| 0.36-draft | 2027-01-02 | frame writes pictures upright, so that OMVA has no wrong answer of its own left. It reads JPEG and PNG: three questions and two jobs more (§4, §4.1). Measured again |
| 0.37-draft | 2027-01-02 | OMVA reads AVI, FLV, Ogg, MPEG program streams, MXF, AIFF, CAF, AU and RF64, and GIF, WebP, JPEG 2000 and FFV1: nine questions and one job more (§4, §4.2). Measured again |
| 0.38-draft | 2027-01-02 | convert has filters for pictures and for sound: five questions and two jobs more, and 59 filters of ffmpeg have a counterpart (§4, §4.1, §4.2). Measured again |
| 0.39-draft | 2027-01-02 | 12 more containers can be written, and 20 more formats of pictures read: four questions and two jobs more, and 61 functions of ffmpeg more have a counterpart (§4, §4.1, §4.2). Measured again |
