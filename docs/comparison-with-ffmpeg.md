# OMVA Comparison with ffmpeg

| Item | Content |
|---|---|
| Document name | OMVA Comparison with ffmpeg |
| Version | 0.1-draft (2026-12-25) |
| Status | Draft |
| Scope | How every change of OMVA is compared with ffmpeg, and where OMVA is ahead and behind |

## 1. Decision

The owner decided on 2026-12-23 that OMVA is compared with the latest ffmpeg, and on 2026-12-24 that this happens with every change, to see whether OMVA is ahead. `tests/versus/run_tests.py` does it. CI runs it for every pull request (job `versus`) and shows the tables of §4 in the summary of the run.

## 2. Rules

1. **The same jobs.** Each component has questions with a known answer and one or two long jobs. OMVA and ffmpeg get the same files, and ffmpeg gets the command that is usual for the job.
2. **Neither of the two is the judge.** The right answer follows from how the material is made: pictures that show their number, a sound whose pitch tells the time, tones whose loudness can be calculated.
3. **Refusing** is the right answer to a job that cannot be done as asked, and a wrong one to every other.
4. **Time** is the best of three runs. **Memory** is the most that a program holds at one time. Linux counts the memory of the program that starts another one as memory of the other one, so that less than about 11 MB cannot be measured. The tables say "≤ 11" there.
5. **Level** means a difference of less than 20 percent or 0.02 s in time, and of less than 10 percent in memory.
6. **The latest stable ffmpeg** is used. Its version is in `.github/actions/ffmpeg/action.yml` and `.claude/skills/verify/check.py`.

## 3. When the comparison fails

`run_tests.py` lists where OMVA is known to be behind, each time with the reason. The comparison fails if OMVA

- answers a question wrongly that is not in the list
- answers a question of the list rightly. The entry has to go then
- needs more than 1.5 times the time or 1.1 times the memory of ffmpeg in a job that is not in the list
- needs more than the limit that the list sets for a job. The limits lie above what was measured, because times vary on the computers of the CI

A new entry and a higher limit need a reason in the pull request. A change that makes a component faster or smaller lowers the limit.

## 4. State

Measured on 2026-12-25 with ffmpeg 9.1 on Linux with 4 processors (Intel Xeon, 2.80 GHz). The summary of the latest run of the CI has the present figures.

| | OMVA | ffmpeg |
|---|---|---|
| Right answers to 60 questions | 53 | 37 |

| 15 jobs | OMVA ahead | Level | OMVA behind |
|---|---|---|---|
| Time | 8 | 1 | 6 |
| Memory | 10 | 0 | 5 |

| Right answers | OMVA | ffmpeg |
|---|---|---|
| probe | 8 of 8 | 3 of 8 |
| remux | 7 of 11 | 7 of 11 |
| cut | 5 of 6 | 4 of 6 |
| extract | 5 of 5 | 2 of 5 |
| join | 2 of 2 | 0 of 2 |
| decode | 5 of 5 | 3 of 5 |
| loudness | 6 of 7 | 6 of 7 |
| silence | 5 of 5 | 5 of 5 |
| black | 4 of 4 | 2 of 4 |
| frame | 3 of 4 | 2 of 4 |
| analyze | 3 of 3 | 3 of 3 |

| OMVA / ffmpeg | Time | Memory |
|---|---|---|
| probe: 1 min of 1080p | **≤ 0.01** / 0.06 s | **≤ 11** / 51 MB |
| probe: 5 min of MP3 without an index | **≤ 0.01** / 0.05 s | **≤ 11** / 44 MB |
| remux: 1 min of 1080p | **0.08** / 0.20 s | **≤ 11** / 52 MB |
| cut: 30 s out of 1 min of 1080p | **0.05** / 0.12 s | **≤ 11** / 52 MB |
| cut: 8 min out of 10 min of uncompressed sound | 1.74 / **0.44** s | **≤ 11** / 47 MB |
| extract: the sound of 1 min of 1080p | **0.01** / 0.13 s | **≤ 11** / 52 MB |
| join: three times 1 min of 1080p | **0.24** / 0.57 s | **≤ 11** / 61 MB |
| decode: 5 min of AAC | 2.20 / **0.86** s | **≤ 11** / 48 MB |
| decode: 5 min of MP3 | 1.71 / **1.06** s | **≤ 11** / 48 MB |
| loudness: measure 10 min of WAV | 6.25 / **3.67** s | 992 / **51** MB |
| loudness: make 1 min of WAV louder | **1.29** / 3.35 s | 238 / **91** MB |
| silence: 10 min of WAV | 0.67 / 0.66 s | 552 / **48** MB |
| black: 1 min of 1080p | 10.29 / **4.00** s | 130 / **110** MB |
| frame: a picture in 1 min of 1080p | 0.22 / **0.17** s | **42** / 120 MB |
| analyze: 1 min of 1080p | **0.91** / 1.10 s | 107 / **60** MB |

### 4.1 Where OMVA is behind

| Component | What is behind | Why |
|---|---|---|
| cut, extract, join, remux | Movies with subtitles, chapters or the timecode of a camera are refused | They take only pictures and sound |
| remux | A MOV file with uncompressed sound is refused | remux takes only what MP4 can hold (stage2-spec.md §4.1) |
| cut | A part begins at the key frame in front of the requested time, which the report states | cut-extract-join-spec.md §11-4 |
| loudness | More than two channels are refused | loudness-spec.md §3.1 |
| frame | A picture from a phone that was held upright lies on its side, without a word | The picture is written as it is stored |
| cut | 3.9 times the time for uncompressed sound | Every sample is copied and checked on its own, 48000 a second |
| decode | 2.6 times the time for AAC, 1.6 times for MP3 | No vector instructions of its own, and for AAC a transform for which there are faster ways. The output is read back and compared |
| loudness | 1.7 times the time for 10 minutes | The peaks between the samples are calculated even where they cannot be the highest |
| loudness, silence, analyze | 1.8 to 19 times the memory | The whole sound is held in memory |
| black, frame | 2.6 times and 1.3 times the time | The H.264 decoder has no vector instructions of its own, and checks its arithmetic for overflows |
| black | 1.2 times the memory | Pictures are decoded ahead on several threads |

### 4.2 Where ffmpeg answers wrongly

The right column says what else can be asked of ffmpeg 9.1, as tried on 2026-12-25. It avoids 10 of the 23 wrong answers. With OMVA, the caller does not have to know such things. That is its purpose.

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
- ffmpeg does many more jobs. Version 9.1 lists 372 formats to read and 187 to write, 542 decoders, 212 encoders and 536 filters. OMVA reads MP4, MOV, MP3 and WAV, decodes AAC-LC, MP3 and H.264 (progressive, 4:2:0, 8 bit), and has no encoder. A job that OMVA does not have is not in the tables.
- Time and memory were measured on Linux only. The answers are the same on macOS and Windows, because the components write the same bytes there (`tests/systems`).
- The material is encoded with x264, LAME and ffmpeg's AAC encoder, because OMVA has no encoder.

## 5. Change History

| Version | Date | Change |
|---|---|---|
| 0.1-draft | 2026-12-25 | First version, with ffmpeg 9.1 |
