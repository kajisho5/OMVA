# HLS and DASH

Based on main 11a58863 with reviewed 58fecfc2. Use the public Movie
sample API for H.264 and AAC. Generate each fragmented MP4 initialization
from its codec sample entry, dimensions, timescale and edit. The first
test signal has B-picture reordering, an initial video DTS of -1024 at
12800 Hz and an AAC priming sample at -1024 at 48000 Hz. Check all
packet bytes, PTS, DTS and durations independently on both manifests.

FFprobe 9.1 matched all 125 AVC and 236 AAC packets via the HLS master
and the MPD, including both encrypted modes. A second input using signed
ctts exposed a constant +1024 video offset on both manifests. Moving
the minimum offset into elst and biasing every trun by its opposite
restored all 361 packets. Keep both encodings as regression tests.

Readers now expose playlist variants, audio groups, keys, byte ranges,
initialization references, live state and expanded DASH timelines.
Their memory and repeat counts are bounded separately from input size.

## Using the example

Run `cargo run --release --example full_hls_dash -- out 1000 in.mp4`
to write master.m3u8, manifest.mpd, media playlists and separate
initialization and media fragments. The directory must be new. Append
one already encoded MP4 per additional quality. All audio tracks come
from the first movie. Synchronize input content and align video key
frames across renditions before packaging. There is no transcoding.

Append `--sample-aes keyfile media.key KID IV` or
`--aes-128 keyfile media.key KID IV`. Supply a 16-byte key file and
32 hex digits each for the KID and IV base. Use fresh key material and
nonce space for every presentation. Serve the key separately at the
relative URI. DASH always uses cbcs when encrypted. With AES-128 the
HLS copies use whole-segment CBC and a clear initialization. Otherwise
the two manifests share media. Key delivery and licensing belong to the
caller. CBC does not authenticate media.

Append `--live 2 3 2000-01-01T00:00:00Z 2000-01-01T00:00:04Z` to
publish segments 2 through 4. Bundle::update slides an existing window
and can close the stream as VOD. Publish the new manifests after the
fragments become available. The caller chooses UTC times and controls
publication. This is an in-memory packager for existing movies.

Use `--read out/master.m3u8 out/manifest.mpd` to list untrusted
references without opening them. The local example also accepts
`--open out/master.m3u8` or `--open out/manifest.mpd` to read every
sample of continuous clear fMP4 from sibling files through Movie. Do
not resolve untrusted references against privileged file or URL roots.

## Validation

The local sample counts and byte totals agree for OMVA and FFmpeg
manifests. Two video sizes plus two audio rates yielded 703 packets
per manifest. The 30000/1001 case with four AVC slices per frame and
44100 Hz AAC yielded 294. Debug and optimized builds emitted identical
files for both encrypted modes on Linux x86-64.

Both manifest readers processed 4096 damaged inputs each. Another
4096 mutated or truncated MP4 movie boxes ran through the public Movie
reader and packager with a 1200000 KiB virtual memory limit. Of these,
793 retained enough structure to package. These are safety checks,
not a claim that every changed byte is detectable.

Both a 400 ms audio delay and a 400 ms video delay also kept all
361 packets identical via both playlists. Nine deliberate errors were
detected, including incorrect composition, decode and edit times.
Linux cargo test passed 775 tests, cargo clippy passed, and
`python3 .claude/skills/verify/check.py full-hls-dash hls-dash`
passed 2/2. No macOS, Windows, browser or device run. See draft PR 240.
