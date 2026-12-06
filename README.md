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

Early. Eight components exist today as standalone Rust binaries with
zero external crates (std only). Each was checked field-by-field
against ffprobe / ffmpeg output, and frame-by-frame with framemd5
where applicable.

| Component | What it does |
|---|---|
| `probe` | Read: inspect MP4/MOV/MP3/WAV, report measured values as JSON / XML / CSV |
| `remux` | Stream-copy remux to MP4 (faststart by default), with built-in verification |
| `cut` | Stream-copy cutting; reports the actual keyframe-aligned start instead of silently shifting it |
| `extract` | Extract one audio track to M4A; the chosen track is stated in the report |
| `join` | Stream-copy concatenation; refuses inputs whose stream parameters do not match |
| `decode` | Decode AAC-LC audio (in MP4/M4A) and MP3 (MPEG-1/2/2.5 Layer III) to WAV with self-contained decoders; the report includes measured peak/RMS statistics of the decoded audio |
| `loudness` | Measure loudness (ITU-R BS.1770 / EBU R128) and normalize by gain adjustment; the normalized output is re-measured and verified against the target |
| `silence` | Detect silent segments in PCM WAV audio; reports sample-exact segment boundaries with measured peaks, and verifies the detection with an independent second scan before reporting |

`loudness` is the first component of Stage 3 (measure and adjust);
`silence` is the second.
Encode and conversion are not implemented yet. The staged plan is
in the design document.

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

### Aggregate view

`usage-report` reads the record and prints an aggregate view of it:
runs per tool, the completed/failed split, failure counts by
kind/reason, and the mean elapsed time per tool.

```sh
usage-report [--format json|xml|csv] [<usage.jsonl>]
```

Without a file argument it reads the path in `OMVA_USAGE_LOG`, or the
default path above. It is read-only: the record file is never modified,
and `usage-report` does not record its own runs. Lines that are not
valid records are counted and listed in the report, not dropped.

## Build

```sh
cargo build --release
```

Binaries are written to `target/release/`.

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
- [Probe component specification](docs/probe-spec.md)
- [Usage-report specification](docs/usage-report-spec.md)

## Tests

Acceptance tests live under `tests/`. The sample media files used as
fixtures (and the outputs the scripts generate, `out-*` / `ffmpeg-*`)
are not stored in this repository; the scripts regenerate their
outputs when run with the fixtures present.

## License

MIT — see [LICENSE](LICENSE).
