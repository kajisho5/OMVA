# OMVA Comparison with ffmpeg

| Item | Content |
|---|---|
| Document name | OMVA Comparison with ffmpeg |
| Version | 0.3-draft (2026-12-25) |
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

## 3. When the comparison fails

`run_tests.py` lists where OMVA is known to be behind, each time with the reason. The comparison fails if OMVA

- answers a question wrongly that is not in the list
- answers a question of the list rightly. The entry has to go then
- needs more than 1.5 times the time or 1.1 times the memory of ffmpeg in a job that is not in the list
- needs more than the limit that the list sets for a job. The limits come from the computers of the CI and lie above what was measured there, because times vary

A new entry and a higher limit need a reason in the pull request. A change that makes a component faster or smaller lowers the limit.

## 4. State

Measured on 2026-12-25 with ffmpeg 9.1 on Linux with 4 processors (Intel Xeon, 2.80 GHz). The summary of the latest run of the CI has the present figures. The computers of the CI are newer, and ffmpeg gains more from that: there OMVA was behind in time in 7 and in 9 of the 15 jobs (two runs of 2026-12-24).

| | OMVA | ffmpeg |
|---|---|---|
| Right answers to 60 questions | 53 | 37 |
| Wrong answers reported as success | 2 | 23 |
| Results in JSON, of 15 jobs | 15 | 2 |
| Commands for 15 jobs | 15 | 18 |

| 15 jobs | OMVA ahead | level | OMVA behind |
|---|---|---|---|
| time | 5 | 4 | 6 |
| memory | 10 | 0 | 5 |

| job | time | memory | time, OMVA / ffmpeg | memory, OMVA / ffmpeg |
|---|---|---|---|---|
| probe: 1 min of 1080p | level | **at least 3.6 times less** | ≤ 0.01 / 0.02 s | ≤ 11 / 39 MB |
| probe: 5 min of MP3 without an index | level | **at least 3.0 times less** | ≤ 0.01 / 0.02 s | ≤ 11 / 33 MB |
| remux: 1 min of 1080p | **2.1 times faster** | **at least 3.6 times less** | 0.06 / 0.12 s | ≤ 11 / 40 MB |
| cut: 30 s out of 1 min of 1080p | **2.4 times faster** | **at least 3.6 times less** | 0.03 / 0.07 s | ≤ 11 / 40 MB |
| cut: 8 min out of 10 min of uncompressed sound | 4.2 times slower | **at least 3.1 times less** | 1.55 / 0.37 s | ≤ 11 / 34 MB |
| extract: the sound of 1 min of 1080p | **at least 6.9 times faster** | **at least 3.7 times less** | ≤ 0.01 / 0.07 s | ≤ 11 / 40 MB |
| join: three times 1 min of 1080p | **2.4 times faster** | **at least 4.4 times less** | 0.16 / 0.40 s | ≤ 11 / 48 MB |
| decode: 5 min of AAC | 2.8 times slower | **at least 3.2 times less** | 2.01 / 0.71 s | ≤ 11 / 35 MB |
| decode: 5 min of MP3 | 2.0 times slower | **at least 3.1 times less** | 1.43 / 0.71 s | ≤ 11 / 34 MB |
| loudness: measure 10 min of WAV | 1.7 times slower | 26 times more | 5.80 / 3.49 s | 992 / 38 MB |
| loudness: make 1 min of WAV louder | **2.5 times faster** | 3.1 times more | 1.27 / 3.21 s | 238 / 78 MB |
| silence: 10 min of WAV | level | 16 times more | 0.67 / 0.73 s | 552 / 34 MB |
| black: 1 min of 1080p | 2.6 times slower | 1.4 times more | 9.16 / 3.52 s | 130 / 96 MB |
| frame: a picture in 1 min of 1080p | 1.4 times slower | **2.6 times less** | 0.19 / 0.13 s | 42 / 109 MB |
| analyze: 1 min of 1080p | level | 2.2 times more | 0.88 / 0.91 s | 107 / 48 MB |

| right answers | OMVA | ffmpeg | questions |
|---|---|---|---|
| probe | 8 | 3 | 8 |
| remux | 7 | 7 | 11 |
| cut | 5 | 4 | 6 |
| extract | 5 | 2 | 5 |
| join | 2 | 0 | 2 |
| decode | 5 | 3 | 5 |
| loudness | 6 | 6 | 7 |
| silence | 5 | 5 | 5 |
| black | 4 | 2 | 4 |
| frame | 3 | 2 | 4 |
| analyze | 3 | 3 | 3 |

| what ffmpeg lists | ffmpeg | OMVA can do it too |
|---|---|---|
| formats to read | 378 | 3 |
| formats to write | 193 | 4 |
| decoders | 561 | 7 |
| encoders | 231 | 5 |
| filters | 567 | 4 |

### 4.1 Where OMVA is behind

| Component | What is behind | Why |
|---|---|---|
| cut, extract, join, remux | Movies with subtitles, chapters or the timecode of a camera are refused | They take only pictures and sound |
| remux | A MOV file with uncompressed sound is refused | remux takes only what MP4 can hold (stage2-spec.md §4.1) |
| cut | A part begins at the key frame in front of the requested time, which the report states | cut-extract-join-spec.md §11-4 |
| loudness | More than two channels are refused | loudness-spec.md §3.1 |
| frame | A picture from a phone that was held upright lies on its side, without a word | The picture is written as it is stored |
| cut | 4.2 times the time for uncompressed sound | Every sample is copied and checked on its own, 48000 a second |
| decode | 2.8 times the time for AAC, 2.0 times for MP3 | No vector instructions of its own, and for AAC a transform for which there are faster ways. The output is read back and compared |
| loudness | 1.7 times the time for 10 minutes | The peaks between the samples are calculated even where they cannot be the highest |
| silence | On the CI 1.3 and 1.8 times the time for 10 minutes | Two scans that share no code go through the sound sample by sample |
| loudness, silence, analyze | 2.2 to 26 times the memory | The whole sound is held in memory |
| black, frame | 2.6 times the time for black, 1.4 times for frame | The H.264 decoder reads and transforms the coefficients one by one, and checks its arithmetic for overflows |
| black, frame | More for movies with few key frames. Two movies of 10 s and 15 s in 832x480, with one and two key frames, take 5.0 and 2.8 times the time in black, 1.8 and 1.3 times in frame | The work is divided among threads at key frames. Between them only pictures that no other picture needs are decoded side by side, and frame decodes on one thread |
| black | 1.4 times the memory | Pictures are decoded ahead on several threads |

### 4.2 Where ffmpeg answers wrongly

The right column says what else can be asked of ffmpeg 9.1, as tried on 2026-12-25. It avoids 10 of the 23 wrong answers. All 23 come with exit code 0. With OMVA, the caller does not have to know such things. That is its purpose. Of its own two, `cut` states the time at which the part really begins, and only `frame` says nothing (§4.1).

| Job | What ffmpeg does | What helps |
|---|---|---|
| probe | The length of an MP3 with a variable bit rate and no index is 27.96 s instead of 30.04 s. A warning says that it is estimated | `-count_packets`, and calculating it from the number of packets |
| probe | The length of two MP3 files in a row is 55.94 s instead of 60 s, with the same warning | The same, to 0.11 s |
| probe | A mirrored picture is reported as turned by −180 degrees | The matrix that is printed beside the angle |
| probe | Layer II sound in MP4 is called `mp3` | Nothing found |
| probe | A ZIP archive with an MP3 in it is reported as an MP3 | Nothing found |
| remux, extract | A sound that begins late begins 21 ms early, with what the encoder has put in front of it. A pause of 1 s is filled with the second in front of it, which is heard twice. Where a part is to be played twice, the last 13 ms of the first time are missing | Nothing found |
| remux, decode | Half a file becomes a file, with exit code 0 and a message in the log | `-xerror` |
| cut | The pictures end 0.13 s and 0.17 s later than requested | `-shortest` in the first case. In the second it leaves out the last picture |
| join | In every clip but the last, 5 ms or 9 ms of the sound are lost | Nothing found |
| decode | A pause in AAC sound is left out | `aresample=async=1` puts it in, but then the sound behind it comes 5 ms early |
| loudness | If the peaks do not allow the loudness, the sound is changed by a factor that varies with time, with exit code 0 | Its report says `dynamic` |
| black | A black part at the end of the movie ends one picture early | `tpad=stop=1:color=white` in front of the filter |
| black | If a movie begins within a black picture, the rest of this picture is left out | Nothing found |
| frame | Between two changes, the next picture is written instead of the one on the screen | `select='lte(t,1.51)'` with `-update 1`, which decodes the movie from its beginning |
| frame | For the time of the last picture there is no file, with exit code 0 | The same |

### 4.3 What the figures do not say

- The questions were chosen from what went wrong in OMVA or in ffmpeg while the components were examined. They do not tell how often either of them is wrong in everyday use.
- ffmpeg does many more jobs, as the last table shows. OMVA reads MP4 and MOV, MP3 and WAV, and writes MP4, MOV, M4A and WAV. It decodes AAC-LC, MP3, H.264 (progressive, 4:2:0, 8 bit) and PCM of 8, 16, 24 and 32 bits, and encodes nothing but PCM and PNG. Of the filters it has the loudness, measured and changed by one factor, silence, and black pictures. The counts do not tell how important an entry is. A job that OMVA does not have is not in the other tables.
- Time and memory were measured on Linux only. The answers are the same on macOS and Windows, because the components write the same bytes there (`tests/systems`).
- The material is encoded with x264, LAME and ffmpeg's AAC encoder, because OMVA has no encoder.

## 5. Change History

| Version | Date | Change |
|---|---|---|
| 0.1-draft | 2026-12-25 | First version, with ffmpeg 9.1 |
| 0.2-draft | 2026-12-25 | black and frame measured again after the H.264 decoder became faster. Movies with few key frames added to §4.1 |
| 0.3-draft | 2026-12-25 | Measured again with a build of ffmpeg that starts four times as fast and needs less memory (§2-7). OMVA is no longer ahead in time for probe and analyze by the margin of §2-6 |
