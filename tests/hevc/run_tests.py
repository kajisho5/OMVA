#!/usr/bin/env python3
"""Check HEVC output bytes and hashes with streams generated in a temporary directory."""
import hashlib
import json
import random
import re
import time
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples/hevc_decode"


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=30).stdout


def compare(work, size, fmt, options, count, method):
    src, dst = work / "input.bit", work / "decoded.yuv"
    ff = ["ffmpeg", "-v", "error", "-y"]
    pools = "2" if "wpp=1" in options else "none"
    params = f"log-level=error:pools={pools}:frame-threads=1:hash={method}:{options}"
    run(*ff, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=25,format={fmt}",
        "-frames:v", str(count), "-c:v", "libx265", "-x265-params", params, "-f", "hevc", src)
    expected = run(*ff, "-f", "hevc", "-i", src, "-pix_fmt", fmt, "-f", "rawvideo", "-")
    run(DEC, src, dst)
    actual = dst.read_bytes()
    if not expected or actual != expected:
        first = next((i for i, (x, y) in enumerate(zip(actual, expected)) if x != y), min(len(actual), len(expected)))
        raise AssertionError((size, fmt, options, "first differing byte", first, len(actual), len(expected)))
    if method:
        run(DEC, "--check", src)
    print("[OK]", size, fmt, options, count, "pictures")


def crc_picture(work):
    # Multi-row x265 streams can signal the CRC of just the final
    # chroma CTU row. Compute all three CRCs independently (D-24).
    src = work / "input.bit"
    ff = ["ffmpeg", "-v", "error", "-y"]
    run(*ff, "-f", "lavfi", "-i", "testsrc2=size=146x114", "-frames:v", "1", "-c:v", "libx265",
        "-x265-params", "log-level=error:pools=none:wpp=0:no-sao=1:no-deblock=1:lossless=1:hash=2",
        "-f", "hevc", src)
    raw = run(*ff, "-apply_cropping", "0", "-i", src, "-f", "rawvideo", "-")
    n = len(raw) // 6
    payload = bytearray([132, 7, 1])
    for data in (raw[:4*n], raw[4*n:5*n], raw[5*n:]):
        crc = 65535
        for byte in data + bytes(2):
            for i in reversed(range(8)):
                bit = (byte >> i) & 1
                crc = ((crc * 2 + bit) & 65535) ^ ((crc >> 15) * 0x1021)
        payload.extend(crc.to_bytes(2, "big"))
    stream = src.read_bytes()
    start = stream.rindex(b"\x00\x00\x01\x50\x01") + 5
    if stream[start:] != payload + b"\x80":
        bad = subprocess.run([DEC, "--check", src], capture_output=True, timeout=10)
        if bad.returncode != 1 or b"picture 0, plane Cb" not in bad.stderr:
            raise AssertionError(("unexpected chroma CRC result", bad.stderr))
    src.write_bytes(stream[:start] + payload + b"\x80")
    run(DEC, "--check", src)
    payload[-1] ^= 1
    src.write_bytes(stream[:start] + payload + b"\x80")
    bad = subprocess.run([DEC, "--check", src], capture_output=True, timeout=10)
    if bad.returncode != 1 or b"picture 0, plane Cr" not in bad.stderr:
        raise AssertionError(("changed Cr CRC accepted or mislocated", bad.stderr))


def damaged(work):
    # Keep the seeds small enough to run the entire campaign with a
    # separate process and an independent timeout for each stream.
    seeds = []
    src = work / "damaged.bit"
    dst = work / "damaged.yuv"
    for fmt, opt in [("yuv420p", "bframes=0"), ("yuv420p10le", "bframes=2"),
                     ("yuv422p", "lossless=1"), ("yuv444p12le", "tskip=1")]:
        params = "log-level=error:pools=none:frame-threads=1:hash=1:wpp=0:" + opt
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size=64x64,format={fmt}",
            "-frames:v", "3", "-c:v", "libx265", "-x265-params", params, "-f", "hevc", src)
        # The encoder's version message would otherwise take most of the mutations.
        nals = re.split(b"\x00\x00+\x01", src.read_bytes())[1:]
        seed = b"".join(b"\x00\x00\x01" + n for n in nals if n[0] >> 1 != 39)
        src.write_bytes(seed)
        run(DEC, "--check", src)
        seeds.append(seed)

    rng = random.Random(265)
    seen = set()
    pictures = 0
    worst = 0
    while len(seen) < 20000:
        original = rng.choice(seeds)
        i, j, k, m = sorted(rng.sample(range(len(original)+1), 4))
        mode = len(seen) % 4
        if mode == 0:
            stream = bytearray(original)
            for _ in range(rng.randrange(1, 6)):
                stream[rng.randrange(len(stream))] ^= rng.randrange(1, 256)
        elif mode == 1:
            stream = original[:i] + original[j:]
        elif mode == 2:
            stream = original[:j] + original[i:j] + original[j:]
        else:
            stream = original[:i] + original[k:m] + original[j:k] + original[i:j] + original[m:]
        key = hashlib.sha256(stream).digest()
        if key in seen or stream == original:
            continue
        seen.add(key)
        src.write_bytes(stream)
        dst.unlink(missing_ok=True)
        start = time.monotonic()
        result = subprocess.run([DEC, src, dst], capture_output=True, timeout=10)
        worst = max(worst, time.monotonic() - start)
        if result.returncode == 0 and dst.stat().st_size > 0:
            pictures += 1
        elif result.returncode == 1 and not dst.exists():
            err = json.loads(result.stderr)["error"]
            if err["category"] == "unsupported_format" or err["code"] == "invalid_bitstream":
                continue
            raise AssertionError((len(seen), err))
        else:
            raise AssertionError((len(seen), result.returncode, result.stderr[:500]))
    print("[OK]", len(seen), "damaged streams,", pictures, "with output, longest", round(worst, 3), "s")


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "hevc_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        damaged(Path(tmp))
        crc_picture(Path(tmp))
        for fmt in ("gray12le", "yuv422p12le", "yuv444p12le"):
            compare(Path(tmp), "146x114", fmt, "wpp=0:bframes=3:tskip=1", 8, 1)
        for fmt, opt in [
            ("yuv420p", "slices=1"),
            ("yuv420p10le", "slices=2"),
            ("yuv444p", "slices=3:lossless=1"),
            ("yuv420p", "slices=4:bframes=0"),
        ]:
            compare(Path(tmp), "386x258", fmt, "wpp=1:" + opt, 6, 1)
        for fmt, opt in [
            ("yuv420p", "no-sao=1"),
            ("yuv420p", "no-deblock=1"),
            ("yuv420p10le", "bframes=0:deblock=-2,3"),
            ("yuv422p", "bframes=3"),
            ("yuv444p", "bframes=3"),
        ]:
            compare(Path(tmp), "246x186", fmt, "wpp=0:" + opt, 8, 1)
        for fmt, size, opt in [
            ("yuv420p", "128x96", "bframes=0"),
            ("yuv420p", "128x96", "bframes=4"),
            ("yuv420p", "246x186", "bframes=4:amp=1:rect=1"),
            ("yuv420p10le", "144x128", "bframes=4:weightb=1:weightp=1:ref=6"),
            ("yuv422p10le", "146x114", "bframes=3:amp=1:rect=1"),
            ("yuv444p", "128x96", "bframes=2:lossless=1"),
        ]:
            compare(Path(tmp), size, fmt, "no-sao=1:no-deblock=1:wpp=0:" + opt, 12, 1)
        for fmt in ("yuv420p", "yuv422p", "yuv444p", "yuv420p10le", "yuv422p10le", "yuv444p10le", "gray"):
            # Multiple CTU rows exercise unavailable bottom-left reference samples.
            for i, opt in enumerate(("crf=18:tskip=1", "lossless=1", "qp=27:scaling-list=default")):
                params = "no-sao=1:no-deblock=1:wpp=0:keyint=1:" + opt
                compare(Path(tmp), "146x114", fmt, params, 2, [1, 1, 3][i])


if __name__ == "__main__":
    main()
