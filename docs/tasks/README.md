# Tasks

Parts of OMVA that can be built on their own. Each file is one task for one agent: what to build, which files it may touch, and when it is done. The rules in `AGENTS.md` apply to all of them.

Tasks can be worked on at the same time. A long task has stages and a file with its progress, so that another agent can go on where the last one stopped. Commit with the address that the other commits on `main` have, not with a personal one.

| Task | State |
|---|---|
| [FLAC decoder](flac-decoder.md) | Done. Connecting it to the programs remains |
| [HEVC decoder](hevc-decoder.md) | [All nine stages complete](hevc-progress.md). In review |
| [AV1 decoder](av1-decoder.md) | Open. Long |
