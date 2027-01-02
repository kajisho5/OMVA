# OMVA Roadmap

Rewritten on 2027-01-01. The roadmap of 2026-12-05 with its Stages 0 to 4 is in the history of this file; §6 says what became of them. This document is subordinate to the [overall design](design.md). If the two conflict, the design prevails and this document is corrected.

## 1. Goal

**Make ffmpeg a thing of the past.** Everything that ffmpeg does is to be done by programs of our own, which an AI can use without guesswork.

The final form (design.md §9):

- No dependence on ffmpeg: not to run anything, not as the judge of what is correct, not inside a program
- Each part can be used, replaced and improved on its own. Each operation measures its input, does its work and verifies its output. Errors state a code and a reason
- No silent failure: nothing is left out, moved or stopped without a message

## 2. Where OMVA Stands

ffmpeg 9.1 lists 1,930 functions: 378 demuxers, 193 muxers, 561 decoders, 231 encoders and 567 filters. **OMVA does the work of 154 of them, 8.0 percent.** The list is `COUNTERPARTS` in `tests/versus/run_tests.py`.

The number counts a format that everybody uses like one that hardly anybody does. So it says how far it is to the goal, and not how much of the daily work is possible. What OMVA does better and worse than ffmpeg is measured in [comparison-with-ffmpeg.md](comparison-with-ffmpeg.md).

## 3. When Something Is Done

A function counts when all of this holds:

1. Its specification is written, in `docs/` and in `docs/ja/`
2. Its results are right by the text of the standard, by signals that are known in advance, or by programs that do not derive from ours. That ffmpeg says the same is evidence and no proof
3. Damaged and hostile input ends in an error with a reason
4. The same input gives the same bytes on Linux, macOS and Windows
5. The comparison with ffmpeg 9.1 runs in `tests/versus`, and every point at which OMVA is behind is written down

A step is done when all of its functions are. Being faster and smaller than ffmpeg everywhere is the task of step 12. **Functions come first, speed later**: two rounds of tuning for each part cost more than one round for all.

## 4. The Steps

From top to bottom, what is used most comes first. "Functions" is the number of ffmpeg's functions that a step covers; together they are 1,930.

| Step | Functions | Done | State |
|---|---|---|---|
| 1. The foundation | 43 | 43 | Done |
| 2. Transport streams (TS) | 3 | 1 | **In progress** |
| 3. Read the formats in use today | 160 | 31 | **In progress** |
| 4. Common ways to change pictures and sound | 123 | 33 | **In progress** |
| 5. Images and subtitles | 154 | 15 | **In progress** |
| 6. Turn a wish into a plan | none in ffmpeg | | The division of subtitles among agents is done |
| 7. Write the formats in use today | 165 | 1 | |
| 8. Streaming and devices | 63 | 0 | |
| 9. Special filters and measurements | 337 | 29 | Begun with `faults`, because it is needed every day, and with the filters |
| 10. Old and rare formats | 744 | 1 | |
| 11. Graphics processors | 138 | 0 | Needs a decision (§5) |
| 12. Faster and smaller | none of its own | | |

### Step 1: The Foundation — Done

- **Possible now**: inspect, cut, join, measure and change movies from beginning to end without ffmpeg
- Reads MP4, MOV, MKV, WebM, MP3 and WAV. Decodes H.264 (progressive, 4:2:0, 8 bits), AAC-LC, MP3 and PCM
- `probe`, `remux`, `cut`, `extract`, `join`, `decode`, `loudness`, `silence`, `black`, `frame`, `analyze`, `faults`, and `convert` for size, part, direction, rate, volume and subtitles
- `share` divides the work on subtitles among several agents
- Still open in these parts: `analyze` does not read all kinds of chapters; statements about the origin of a file (C2PA) stay in it although the file was changed; `frame`, `black` and `convert` cannot start at a key frame of H.264 that is not an IDR picture (step 3)

### Step 2: Transport Streams — In Progress

- **Possible then**: recordings of broadcasts, streams and camcorders are cut and put into MP4 without loss
- [x] Read TS and M2TS: times that wrap around, packets that are repeated, recordings that begin and end anywhere ([specification](mpegts-spec.md))
- [ ] Read files with several programs, and join recordings with gaps on request. Until then they are refused
- [ ] Write TS
- What is missing in a recording is reported and never skipped silently

### Step 3: Read the Formats in Use Today — In Progress

- **Possible then**: movies from iPhones, cameras, editing programs and the web open as they are
- [x] HEVC ([specification](video-decode-backend-spec.md), §7.8)
- [x] Interlaced H.264 ([specification](video-decode-backend-spec.md), §7.2 and §7.6)
- [ ] H.264 with 10 bits and 4:2:2, and starts at any key frame
- [ ] ProRes, DNxHD, DV
- [x] Motion JPEG, PNG and FFV1 in movies ([specification](image-spec.md))
- [x] AV1 and VP9 ([specification](video-decode-backend-spec.md), §7.9)
- [x] VP8 and MPEG-2, also interlaced ([specification](video-decode-backend-spec.md), §7.10 and §7.11)
- [x] FLAC ([specification](flac-spec.md))
- [x] AC-3 and E-AC-3 up to 5.1 channels ([specification](ac3-spec.md))
- [ ] Opus, Vorbis, ALAC, HE-AAC
- [x] PCM of every depth and byte order, also with decimals, A-law and µ-law ([specification](containers-spec.md))
- [ ] AAC with more than two channels
- [x] AVI, MXF, FLV, Ogg, MPEG program streams, AIFF, CAF and AU ([specification](containers-spec.md))

### Step 4: Common Ways to Change Pictures and Sound

- **Possible then**: ordinary editing: a logo on the picture, fades, colours, music under speech
- [ ] Lay pictures over and beside one another, fade, go from one scene to the next
- [ ] Brightness, colours, LUTs, HDR to SDR
- [ ] Another speed, backwards, pictures between two others
- [ ] Mix sounds, equalizer, compressor, removal of noise
- [ ] Text, blur, keying out a colour, deinterlacing
- [x] `frame` returns pictures the way they are shown ([specification](frame-extract-spec.md), §6.4)

### Step 5: Images and Subtitles — In Progress

- **Possible then**: images and movies turn into each other, and subtitles of broadcasts and discs are usable
- [x] JPEG and PNG, read and written with compression ([specification](image-spec.md))
- [x] GIF, WebP and JPEG 2000, read with their animations. WebP and JPEG 2000 are written without loss ([specification](image-spec.md))
- [x] TIFF, BMP, TGA, PNM, QOI, DPX, OpenEXR, DDS, PCX, SGI, PSD, JPEG-LS, ICO, XBM and XPM, read and written; PFM and Radiance, read ([specification](image-spec.md))
- [ ] Animated PNG, writing animations, and numbered series of images
- [ ] ASS with colours and places
- [ ] Subtitles of broadcasts, DVD and Blu-ray

### Step 6: Turn a Wish into a Plan

- **Possible then**: an agent states what it wants and gets the steps, with time and size, before anything runs
- [ ] From a wish to a combination of programs, testable without running it
- [ ] Time, size and whether something is encoded again, stated in advance and compared with what happened
- [ ] What does not fit together is refused before the work begins
- [ ] More kinds of work than subtitles can be divided among agents
- ffmpeg has nothing of this kind, so the step adds nothing to the 1,930

### Step 7: Write the Formats in Use Today

- **Possible then**: files for every receiver: HEVC, ProRes, MP3 and so on
- [ ] ProRes and DNxHD for editing
- [ ] HEVC, VP9, AV1 for small files
- [ ] MP3, Opus, FLAC, AC-3
- [x] AVI, MXF, FLV, Ogg, AIFF, CAF, AU, RF64, and MPEG transport and program streams ([specification](containers-spec.md))
- Patents cover H.264, AAC, HEVC and others in some countries. Before OMVA is sold, this has to be settled with a lawyer

### Step 8: Streaming and Devices

- **Possible then**: live streams are received and sent, cameras and screens recorded
- [ ] HLS and DASH
- [ ] RTMP, RTSP, RTP
- [ ] Cameras, microphones, screens
- [ ] Several outputs at once, and outputs in segments

### Step 9: Special Filters and Measurements

- **Possible then**: what broadcasters, quality control and research need
- [x] Find silent and clipped channels, opposite phase, still pictures, uneven times, and sound that is not as long as the pictures ([specification](faults-spec.md))
- [ ] Waveform monitor, vectorscope and other displays
- [ ] PSNR, SSIM, VMAF
- [ ] Removal of noise, stabilization, 360 degrees
- [ ] Effects and analysis of sound

### Step 10: Old and Rare Formats

- **Possible then**: movies from old games, telephones and surveillance cameras open
- [ ] Consoles and games
- [ ] RealMedia, Windows Media and other formats of the past
- [ ] Sound of telephones and radio
- This is the largest step. Some formats have no public specification. For each of them it has to be found out whether it can be written without copying

### Step 11: Graphics Processors

- **Possible then**: computers with a suitable graphics processor encode and filter faster
- [ ] Encoders and decoders of NVIDIA, Intel and AMD
- [ ] Filters on the graphics processor

### Step 12: Faster and Smaller

- **Possible then**: OMVA is ahead also where it is behind today
- [ ] Encoding takes 1.9 to 2.1 times as long as with ffmpeg
- [ ] Movies with few key frames take 1.3 to 1.6 times as long
- [ ] Smaller files at the same quality
- [ ] For every part, four variants are measured: plain Rust, data arranged for the processor, checks removed that are proven unnecessary, and both

## 5. Open Decisions and Risks

| Matter | State |
|---|---|
| The name (OMVA is provisional) | To be decided by the owner before the first release |
| One program with subcommands instead of 14 programs | After the name |
| Publication of the specifications | After the name. They need a licence, versions and a test suite for others |
| Graphics processors | With the standard library alone and without `unsafe`, no graphics processor can be called. To be decided when step 11 is reached |
| Patents | See step 7 |
| A rule of a format that reader and writer misunderstand in the same way | The verification of a program cannot find it. Independent readers do, in the tests |
| Work divided at times or among agents | The places where the parts meet are verified. What cannot be verified is not divided |
| A representative set of editing tasks, to measure success as a whole | Not defined. It needs records of real use |

## 6. What Became of the Stages

Other documents and the history speak of stages. They correspond to the steps as follows.

| Stage | Now |
|---|---|
| Stage 0, records of real use | Recording exists (`OMVA_USAGE_LOG`). The order of the steps follows what is used most by judgement, not by data |
| Stage 1, reading | Step 1, continued in steps 2, 3, 5 and 10 |
| Stage 2, cutting and extracting | Step 1 |
| Foundation: decoding | Step 1, continued in step 3. All decoders are our own work |
| Stage 3, measuring and adjusting | Step 1, continued in step 9. Its completion condition on planted defects is met for silence, black and loudness ([results](stage3-detection-probe.md)). `convert` measures its own output with the code of `loudness` |
| Stage 4, converting | Steps 4, 5 and 7. The first part is in step 1 |
| Planning | Step 6 |
| Writing out (mux), verification | Part of every step (§3) |

## 7. Who Works on What

Parts that can be built on their own are tasks in [docs/tasks/](tasks/README.md), for any agent. The rules are in `AGENTS.md`. What several programs share, and the connection of new parts to the programs, stays with the maintainer.

Whoever finishes a function adds it to `COUNTERPARTS` in `tests/versus/run_tests.py`, and corrects the numbers in §2 and §4 and the boxes of its step, here and in `docs/ja/roadmap.md`.
