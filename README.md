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

Early. Five components exist today as standalone Rust binaries with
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

Decode/encode, measurement (loudness and similar) and conversion are
not implemented yet. The staged plan is in the design document.

## Build

```sh
cargo build --release
```

Binaries are written to `target/release/`.

## Documentation

- [Overall design (Japanese)](docs/design.md)
- [Tool inventory and prioritisation (Japanese)](docs/tool-inventory.md)
- [Independent design review (Japanese)](docs/fable-review.md)

## Tests

Acceptance tests live under `tests/`. The sample media files used as
fixtures (and the outputs the scripts generate, `out-*` / `ffmpeg-*`)
are not stored in this repository; the scripts regenerate their
outputs when run with the fixtures present.

## License

MIT — see [LICENSE](LICENSE).
