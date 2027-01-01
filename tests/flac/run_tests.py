#!/usr/bin/env python3
"""Compare decoded PCM with the encoder input and the STREAMINFO digest."""
import hashlib
import itertools
import math
from pathlib import Path
import random
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples/flac_decode"


def signal(kind, channels, depth, rate):
    rng = random.Random(9639)
    scale = 1 << (depth - 1)
    pcm = bytearray()
    for i in range(5003):
        t = i / rate
        for ch in range(channels):
            if kind == "silence":
                x = 0
            elif kind == "noise":
                x = rng.randrange(-scale, scale)
            elif kind == "sine":
                x = round((scale - 1) * math.sin(math.tau * (440 + ch * 23) * t))
            else:
                tone = math.sin(math.tau * (220 * t + 75 * t * t) + ch / 16)
                harmonic = math.sin(math.tau * (660 + ch) * t)
                attack = math.exp(-40 * (t % 0.047))
                x = round(scale * ((0.35 + attack * 0.3) * tone + 0.2 * harmonic
                                   + rng.uniform(-0.04, 0.04)))
            pcm.extend(x.to_bytes(depth // 8, "little", signed=True))
    return pcm


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "flac_decode"], cwd=ROOT, check=True)
    cases = itertools.product([1, 2, 6, 8], [16, 24], [8000, 44100, 48000, 96000, 192000],
                              ["silence", "sine", "noise", "mixture"])
    passed = 0
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / "input.flac"
        dst = Path(tmp) / "output.raw"
        for channels, depth, rate, kind in cases:
            pcm = signal(kind, channels, depth, rate)
            for level in (0, 5, 8, 12):
                case = (channels, depth, rate, kind, level)
                subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", f"s{depth}le",
                                "-ar", str(rate), "-ac", str(channels), "-i", "pipe:0",
                                "-c:a", "flac", "-compression_level", str(level), src],
                               input=pcm, check=True, timeout=30)
                subprocess.run([DEC, src, dst], check=True, timeout=10)
                data = dst.read_bytes()
                header = src.read_bytes()[:42]
                if header[:4] != b"fLaC" or (header[20] >> 1 & 7) + 1 != channels:
                    raise AssertionError((case, "wrong stream or channels"))
                if ((header[20] & 1) << 4 | header[21] >> 4) + 1 != depth:
                    raise AssertionError((case, "wrong bit depth"))
                if int.from_bytes(header[18:21], "big") >> 4 != rate:
                    raise AssertionError((case, "wrong sample rate"))
                if data != pcm or hashlib.md5(data).digest() != header[26:42]:
                    raise AssertionError((case, "PCM or MD5 mismatch"))
                passed += 1
    print(f"[OK] {passed} FLAC files matched the input bytes and STREAMINFO MD5")


if __name__ == "__main__":
    main()
