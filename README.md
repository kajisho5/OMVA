# OMVA (working name)

OMVA — Open Media Verification Architecture — is an AI-native media
processing engine being built to take over the role ffmpeg plays today,
with one long-term goal: zero dependency on ffmpeg.

Unlike ffmpeg, which assumes a human composes commands and checks the
result by eye, OMVA assumes an AI caller. Every operation measures the
input first (probe), executes from the measured values, then
re-measures the output and verifies it. On mismatch the output is
deleted and a structured error is returned instead. Failures are
classified, never silent.

## Status

Early. Fourteen components exist today as standalone Rust binaries with
zero external crates (std only). Every change is compared with the
latest ffmpeg in right answers, time and memory:
[Comparison with ffmpeg](docs/comparison-with-ffmpeg.md) shows where
OMVA is ahead and where it is behind.

| Component | What it does |
|---|---|
| `probe` | Read: inspect MP4/MOV/MKV/WebM/MPEG-TS/AVI/FLV/Ogg/MPEG-PS/MXF/MP3/FLAC/AC-3/AAC/WAV/AIFF/CAF/AU, [streams without a container](docs/containers-spec.md) such as H.264, IVF and YUV4MPEG2, and pictures in JPEG/PNG/GIF/WebP/JPEG 2000 and [20 further formats](docs/image-spec.md), report measured values as JSON / XML / CSV |
| `remux` | Stream-copy remux of MP4/MOV/MKV/WebM/MPEG-TS/AVI/FLV/Ogg/MPEG-PS/MXF/AIFF/CAF/AU and streams without a container to MP4, MKV, WebM (faststart by default), one of [12 further formats](docs/containers-spec.md) such as MPEG-TS, AVI, FLV and MXF, or a stream without a container, with built-in verification |
| `cut` | Stream-copy cutting that starts with the picture on the screen at the requested time; reports the actual start, and how much is still in the file but not played |
| `extract` | Extract one audio track to M4A; the chosen track is stated in the report |
| `join` | Stream-copy concatenation; refuses inputs whose stream parameters do not match |
| `convert` | Change the volume of the sound to a loudness or by a gain (encoded as AAC-LC, measured again on what a decoder plays), give the pictures another size, part, frame, direction or rate (encoded as H.264, every picture decoded again; a turn copies them), add subtitles from SubRip or WebVTT as a track or draw them into the pictures with a font of yours, apply 86 filters for pictures and sound (fades, a logo, colours, blurs, equalizers, a second sound and more), and copy everything else, in one run. Pictures are also encoded as VP8, FFV1, Motion JPEG, PNG, Hap or without compression, and sound as MP2, AC-3, FLAC, PCM, A-law, µ-law or ADPCM. Or make an animation of the pictures in GIF, APNG or WebP |
| `decode` | Decode AAC-LC audio (in MP4/M4A), MPEG audio (MP3, and MP1/MP2 from 16 kHz on), FLAC (every bit, compared with the checksum in the file), AC-3 and E-AC-3 (up to 5.1 channels), ADPCM, and uncompressed sound in movies and in AIFF, CAF and AU to WAV or FLAC, and WAV to FLAC, with self-contained codecs; the report includes measured peak/RMS statistics of the decoded audio |
| `loudness` | Measure loudness (ITU-R BS.1770 / EBU R128) and normalize by gain adjustment; the normalized output is re-measured and verified against the target |
| `silence` | Detect silent segments in PCM WAV audio; reports sample-exact segment boundaries with measured peaks, and verifies the detection with an independent second scan before reporting |
| `black` | Detect black segments in the video track (H.264, HEVC, AV1, VP9, VP8, MPEG-2, FFV1, Motion JPEG, PNG, Hap, H.261, Theora or uncompressed) of a movie, or an animation in GIF, PNG or WebP; every picture that the movie shows is decoded by an in-house backend and examined; reports picture-exact boundaries (positions, ticks, seconds) with the luma threshold it used, and verifies the detection with independent second counts and a second scan before reporting. Slower than ffmpeg's `blackdetect` |
| `faults` | Find what makes somebody send a finished movie back: a silent or clipped channel, channels with opposite phase or the same sound, a picture that stands still, uneven times of the pictures, and sound that is not as long as the pictures. States for each finding where it is, what was measured and the limit, and names everything that it could not examine |
| `frame` | Extract the picture that is on the screen at a specified time from a movie in H.264, HEVC, AV1, VP9, VP8, MPEG-2, FFV1, Motion JPEG, PNG, Hap, H.261, Theora or without compression, or from an animation in GIF, PNG or WebP, or convert a file with a single picture in JPEG, PNG, GIF, WebP, JPEG 2000 or [20 further formats](docs/image-spec.md) such as TIFF, OpenEXR, DPX and PSD (decoded by an in-house backend), and write it as PNG, JPEG, WebP, JPEG 2000 or one of 18 of those formats the way it is shown: upright, with the colours the file states, and with its transparency where the format has one; the report states when this picture appears and disappears, and whether it is interlaced |
| `share` | Divide the subtitling of one file among several agents (AIs, programs or people) that work at the same time: cuts the sound at pauses, gives each section to one agent at a time, takes sections back from agents that stopped, and puts the results together, stating where there is sound but no subtitle. It does not recognize speech itself |
| `analyze` | Cross-cutting "material map": in a single invocation, return a structured report bundling basic information (probe), silence intervals, loudness values, keyframe times, and chapters; produces no output media |

`loudness` is the first component of Stage 3 (measure and adjust);
`silence` is the second and `black` is the third. `frame` is the first
consuming component of the in-house video decode backends for H.264,
HEVC, AV1, VP9, VP8, MPEG-2, FFV1, JPEG, PNG, GIF, WebP, JPEG 2000, Hap, H.261 and Theora. The one for H.264 decodes I, P and B
slices (any chroma format, 8 to 14 bit; a request must start at an IDR picture), the one
for HEVC the version 1 and range extension profiles, those for AV1, VP9
and VP8 all profiles. Those for H.264 and MPEG-2 also decode interlaced
pictures. `frame` hands it the pictures that one picture depends on, and
`black` all pictures one after the other. The inter-frame paths are
exercised by `tests/h264/run_tests.py`, `tests/frame/run_tests.py` and
`tests/black/run_tests.py`, and what is and is not verified is recorded
in §12 of `docs/video-decode-backend-spec.md`. `analyze` is a
cross-cutting component that bundles probe, silence, loudness, and
keyframe/chapter data into a single report. `faults` looks for what
quality control would find, and `share` is the first part of the
planning layer.
Stage 4 (encode and conversion) has begun: the library has encoders of
its own for H.264 and AAC, and `convert` uses both. With it, cutting,
joining, setting the volume, changing the size, and adding or drawing
subtitles work without ffmpeg. The [roadmap](docs/roadmap.md)
says what comes next.

## OMVA and ffmpeg

Measured on 2027-01-02 with ffmpeg 9.1 on Linux. The
[comparison](docs/comparison-with-ffmpeg.md) has the method, every job
and every case in which OMVA is behind, and CI repeats it for each pull
request.

| | OMVA | ffmpeg 9.1 |
|---|---|---|
| Functions (formats, codecs and filters) | 277 | 1,930 |
| Right answers to 151 questions about the jobs that both can do | 150 | 96 |
| Wrong answers reported as success | 0 | 55 |
| Jobs whose result is JSON, of 63 | 63 | 2 |
| Result | Verified before it is returned | The caller has to check it |
| Failure | One line of JSON with a registered code, no output left behind | Text in the log, often with exit code 0 |
| Faster, of 63 jobs (11 are level) | 20 | 32 |
| Less memory, of 63 jobs (2 are level) | 47 | 14 |
| Dependencies | The standard library of Rust | Optional libraries, dozens of them in the usual builds |
| License of the code (patents on codecs are a separate matter for both) | MIT | LGPL or GPL, depending on the build |

- **Take ffmpeg** for everything that OMVA does not do yet, which is
  most of it: ProRes, DNxHD and Opus cannot be decoded, sound
  with more than two channels cannot be changed, and there is no
  streaming and no hardware acceleration. ffmpeg is also faster if the
  pictures have to be encoded again
- **Take OMVA** if a program or an AI is the caller, nobody looks at
  the result, and the job is one of those above
- The questions were chosen from what went wrong in one of the two while
  OMVA was built. They do not tell how often either is wrong in everyday
  use

### Why there are no dependencies

- A result can be verified only as far as the code behind it is
  understood. All of it is in this repository
- The same input gives the same bytes on Linux, macOS and Windows.
  Libraries with code for each processor rarely promise that
- Nothing has to be installed, updated or trusted besides the compiler

The price is time: every codec has to be written anew, and they have no
instructions written by hand for particular processors.

### What a result looks like

Every report begins with what wrote it, and ends with what was verified.
Errors come on standard error in the same way, with exit code 1, or 2
if the arguments are wrong.

```json
{
  "omva": { "component": "cut", "version": "0.1.0", "output_version": 1 },
  ...
  "verified": true,
  "checks": [
    { "name": "...", "expected": "...", "actual": "...", "ok": true }
  ]
}
```

`output_version` changes only if a field is removed, renamed or gets
another meaning ([registry, §2.5](docs/error-taxonomy.md)).

## Usage recording (opt-in)

Every component can keep a local usage record, off by default. Set the
environment variable `OMVA_USAGE_LOG` to enable it:

- unset, empty, or `0` — disabled; nothing is written
- `1` — record to the default path (`$XDG_STATE_HOME/omva/usage.jsonl`,
  or `~/.local/state/omva/usage.jsonl`; on Windows
  `%LOCALAPPDATA%\omva\usage.jsonl`)
- any other value — treated as the path of the record file

Each run appends one JSON line with only the component name, version,
outcome (status and the structured error's category/code), the option
names used, and the elapsed seconds. File paths, file names, argument
values, free text, and the time of day are never recorded, and nothing
is sent anywhere. If the record cannot be written, the run itself is
unaffected.

## Build

```sh
cargo build --release
```

Binaries are written to `target/release/`. They run on Linux, macOS and
Windows, and write the same bytes on each of them.

## Documentation

English is the primary language of these documents. Japanese versions
of the same documents are kept under [docs/ja/](docs/ja/).

- [Overall design](docs/design.md)
- [Roadmap](docs/roadmap.md)
- [Handover](docs/handover.md)
- [Tool inventory and prioritisation](docs/tool-inventory.md)
- [Independent design review](docs/fable-review.md)
- [Loudness component specification](docs/loudness-spec.md)
- [Silence component specification](docs/silence-spec.md)
- [Black frame detection component specification](docs/black-spec.md)
- [Faults component specification](docs/faults-spec.md)
- [Stage 3 seeded-defect probe: method and recorded detection rates](docs/stage3-detection-probe.md)
- [Specification for Matroska and WebM](docs/matroska-spec.md): every component that reads or writes MP4 reads or writes these too
- [Specification for MPEG transport streams](docs/mpegts-spec.md): every component that reads MP4 reads these too
- [Specification for AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU](docs/containers-spec.md): every component that reads MP4 reads these too
- [Probe component specification](docs/probe-spec.md)
- [Video decode backend contract specification](docs/video-decode-backend-spec.md)
- [Filters specification](docs/filters-spec.md)
- [Encode backend contract specification](docs/encode-spec.md)
- [Convert component specification](docs/convert-spec.md)
- [Share component specification](docs/share-spec.md)
- [Frame extraction component specification](docs/frame-extract-spec.md)
- [Analyze component specification](docs/analyze-spec.md)
- [Error taxonomy registry](docs/error-taxonomy.md)
- [Stage-2 components specification](docs/stage2-spec.md)
- [Audio decode component specification](docs/audio-decode-spec.md)
- [Contracts and proofs](docs/contracts-and-proofs.md)
- [Comparison with ffmpeg](docs/comparison-with-ffmpeg.md)

## Tests

Acceptance tests live under `tests/`. The sample media files used as
fixtures (and the outputs the scripts generate, `out-*` / `ffmpeg-*`)
are not stored in this repository; the scripts regenerate their
outputs when run with the fixtures present.

On Linux, `python3 .claude/skills/verify/check.py` writes the fixtures,
gets the ffmpeg version they need and runs all of these scripts but
`tests/versus/run_tests.py`, which compares the components with ffmpeg.

## Security

[SECURITY.md](SECURITY.md) says how to report a defect privately, and what
OMVA does and does not do against hostile files.

## License

MIT — see [LICENSE](LICENSE).
