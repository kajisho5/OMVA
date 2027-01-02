"""Reconstruct native FLAC with two independent decoding paths and check STREAMINFO."""
import hashlib
import math
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"


def run(*args):
    return subprocess.check_output(args, timeout=30)


def verify(folder):
    raw, flac, decoded = folder/"input", folder/"encoded.flac", folder/"decoded"
    rng = random.Random(9639)
    cases = 0

    def check(samples, depth, channels, rate):
        nonlocal cases
        width = (depth+7)//8
        data = b"".join(x.to_bytes(width, "little", signed=True) for x in samples)
        raw.write_bytes(data)
        run(BIN/"flac_encode", raw, flac, str(rate), str(channels), str(depth))
        encoded = flac.read_bytes()
        assert encoded[:8] == b"fLaC\x80\0\0\x22"
        info = int.from_bytes(encoded[18:26], "big")
        assert (info >> 44, (info >> 41 & 7)+1, (info >> 36 & 31)+1,
                info & ((1<<36)-1)) == (rate, channels, depth, len(samples)//channels)
        assert encoded[26:42] == hashlib.md5(data).digest()
        run(BIN/"flac_decode", flac, decoded)
        assert decoded.read_bytes() == data, (depth,channels,rate)
        reference = run("ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", flac,
                        "-f", "s32le", "-")
        expected = b"".join((x << (32-depth)).to_bytes(4,"little",signed=True) for x in samples)
        assert reference == expected, (depth,channels,rate,"ffmpeg")
        cases += 1

    for depth in range(4,33):
        bound = 1<<(depth-1)
        check([-bound,bound-1,0,-1]*1025,depth,2,44100)
    for channels in range(1,9):
        for depth in (16,24,32):
            bound = 1<<(depth-1)
            rate = (8000,22050,44100,48000,96000,192000,37500,88010)[channels-1]
            for mode in range(4):
                def sample(i, ch):
                    if mode == 0:
                        return ch-3
                    if mode == 1:
                        return int((bound-1)*math.sin(i*.031+ch*.001))
                    if mode == 2:
                        return rng.randrange(-bound,bound)
                    return (((i+ch)%257)-128) << (depth-9)
                check([sample(i,ch) for i in range(8195) for ch in range(channels)],depth,channels,rate)
    for n in [1,2,15,16,17,255,256,257,4095,4096,4097,4096*129+1]:
        check([0]*n,16,1,32000)
    print(cases,"FLAC encodes reconstructed exactly with both decoders")


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example","flac_encode",
                    "--example","flac_decode"],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
