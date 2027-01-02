"""Exercise native AV1 planes, frame order, packet boundaries and byte order."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples" / ("av1_decode.exe" if os.name == "nt" else "av1_decode")
FF = ["ffmpeg", "-v", "error", "-y"]


def run(*args, data=None):
    return subprocess.run(args, input=data, check=True, stdout=subprocess.PIPE, timeout=120).stdout


def check(work, depth, lossless, moving=(384, 216, 16)):
    source, out = work / "input.ivf", work / "out.yuv"
    fmt = "yuv420p" if depth == 8 else f"yuv420p{depth}le"
    width, height, count = (130, 118, 3) if lossless else moving
    size = f"{width}x{height}"
    samples = width*height + 2*((width+1)//2)*((height+1)//2)
    frame_size = samples*((depth+7)//8)
    if lossless:
        raw = b"".join(((j + t*53) % (1 << depth)).to_bytes((depth+7)//8, "little")
                       for t in range(count) for j in range(samples))
        run(*FF, "-f", "rawvideo", "-s", size, "-pix_fmt", fmt, "-i", "-",
            "-c:v", "libaom-av1", "-cpu-used", "6", "-threads", "2", "-crf", "0",
            "-b:v", "0", "-lag-in-frames", "0", source, data=raw)
    else:
        run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=30,format={fmt}",
            "-frames:v", str(count), "-c:v", "libaom-av1", "-cpu-used", "4",
            "-threads", "2", "-crf", "30", "-b:v", "0", "-g", "8", "-tiles", "2x2", source)
    reference = run(*FF, "-i", source, "-pix_fmt", fmt, "-f", "rawvideo", "-")
    if len(reference) != frame_size*count or (lossless and reference != raw):
        raise AssertionError((fmt, size, "fixture size or lossless input mismatch"))
    run(DEC, source, out)
    if out.read_bytes() != reference:
        raise AssertionError((fmt, size, "wrong planar bytes"))
    hashes = [hashlib.md5(reference[i:i+frame_size]).hexdigest()
              for i in range(0, len(reference), frame_size)]
    if [s.split()[0] for s in run(DEC, "--md5", source).decode().splitlines()] != hashes:
        raise AssertionError("display-order hash mismatch")
    out.unlink()
    source.write_bytes(source.read_bytes()[:-1])
    bad = subprocess.run([DEC, source, out], capture_output=True, timeout=30)
    if bad.returncode != 1 or out.exists() or b"invalid_bitstream" not in bad.stderr:
        raise AssertionError("truncated stream accepted or wrong error")
    print("OK", fmt, size, count, flush=True)


def damage(work):
    # Keep IVF lengths valid to exercise the decoder, including late errors
    # after an earlier reference picture has already been decoded.
    source, out = work / "damaged.ivf", work / "damaged.yuv"
    run(*FF, "-f", "lavfi", "-i", "testsrc2=size=96x80:rate=30", "-frames:v", "3",
        "-c:v", "libaom-av1", "-cpu-used", "6", "-threads", "1", "-lag-in-frames", "0", source)
    original = source.read_bytes()
    offsets = []
    at = 32
    while at < len(original):
        size = int.from_bytes(original[at:at+4], "little")
        offsets.extend(range(at+12, at+12+size))
        at += size+12
    assert at == len(original) and len(offsets) >= 256
    rejected = 0
    for i in range(2048):
        packet = bytearray(original)
        bit = i*len(offsets)*8//2048
        packet[offsets[bit//8]] ^= 1 << (bit%8)
        source.write_bytes(packet)
        out.unlink(missing_ok=True)
        result = subprocess.run([DEC, source, out], capture_output=True, timeout=10)
        assert result.returncode in (0,1), (i, result.stderr)
        if result.returncode == 1:
            assert not out.exists() and result.stderr, i
            rejected += 1
        else:
            assert out.stat().st_size > 0, i
    print("Damaged 2048, rejected", rejected, flush=True)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "av1_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as folder:
        for bits in (8, 10, 12):
            for exact in (True, False):
                check(Path(folder), bits, exact)
        check(Path(folder), 8, False, (646, 418, 4))
        damage(Path(folder))
