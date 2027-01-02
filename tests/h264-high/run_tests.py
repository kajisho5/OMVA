"""ITU-T H.264 §§7.3, 8.1, 8.2.2.1 and 8.5. All media is generated here.

The first part is about the decoder alone. The second one is about the programs that show
or change the pictures of a movie."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
import movies
EXE = ROOT / "target" / "release" / "examples" / ("h264_high_decode.exe" if os.name == "nt" else "h264_high_decode")


def ue(n):
    return "0" * ((n + 1).bit_length() - 1) + bin(n + 1)[2:]


def pack(bits):
    bits += "0" * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, "big")


def nal(header, bits):
    data = bytearray((0, 0, 0, 1, header))
    for value in pack(bits + "1"):
        if value <= 3 and data[-2:] == b"\0\0":
            data.append(3)
        data.append(value)
    return bytes(data)


def pcm(fmt, depth, separate=False, groups=False, crop=False):
    # IDR, pic_order_cnt_type 2, frame_mbs_only_flag, no prediction
    # or filtering. Two slice groups alternate addresses in a single row.
    width = 4 if groups else 1
    sx, sy = [(1, 1), (2, 2), (2, 1), (1, 1)][fmt]
    profile = 44 if fmt == 3 else (122 if fmt == 2 else 110)
    sps = f"{profile:08b}" + "0001000000101000" + ue(0) + ue(fmt)
    if fmt == 3:
        sps += str(int(separate))
    sps += ue(depth - 8) * 2 + "00" + ue(0) + ue(2) + ue(0) + "0" + ue(width - 1) + ue(0) + "11"
    sps += ("1" + ue(1) + ue(0) + ue(0) + ue(1) if crop else "0") + "0"
    pps = "1100" + (ue(1) + "111" if groups else "1") + "11000111100"
    data = nal(0x67, sps) + nal(0x68, pps)
    samples = {}
    expected = bytearray()
    for p in range(3 if fmt else 1):
        w, h = (16 // sx, 16 // sy) if p else (16, 16)
        for mb in range(width):
            a = [(p * 307 + mb * 251 + x * 37 + y * 131) % (1 << depth) for y in range(h) for x in range(w)]
            a[0:4] = [0, 0, 1, (1 << depth) - 1]
            samples[p, mb] = a
        for y in range(h - (1 if p else sy) * crop):
            row = sum((samples[p, mb][y*w:(y+1)*w] for mb in range(width)), [])
            for value in row[(1 if p else sx) * crop:]:
                expected.extend(value.to_bytes(1 if depth == 8 else 2, "little"))
    # Deliberately interleave independent planes in a non-numeric order.
    for c in ([2, 0, 1] if separate else [0]):
        for start in range(2 if groups else 1):
            bits = ue(start) + ue(7) + "1" + (f"{c:02b}" if separate else "")
            bits += "00001001" + ue(1)
            for mb in range(start, width, 2 if groups else 1):
                bits += ue(25)
                bits += "0" * (-len(bits) % 8)
                for p in ([c] if separate or not fmt else [0, 1, 2]):
                    bits += "".join(f"{v:0{depth}b}" for v in samples[p, mb])
            data += nal(0x65, bits)
    return data, bytes(expected)


def check(folder, data, expected=None):
    src, dst = folder / "in.264", folder / "out.yuv"
    dst.unlink(missing_ok=True)
    src.write_bytes(data)
    r = subprocess.run([EXE, src, dst], capture_output=True, timeout=5)
    if expected is None:
        assert r.returncode == 1 and b"PErr" in r.stderr and b"panicked" not in r.stderr, r.stderr
    else:
        assert r.returncode == 0, r.stderr
        assert dst.read_bytes() == expected, (len(expected), dst.stat().st_size)


def compare(folder, fmt, depth, coder, lossless):
    name = ("gray" if fmt == 0 else f"yuv{fmt}p") + ("10le" if depth == 10 else "")
    source = bytearray()
    for f in range(9):
        for plane in range(3 if fmt else 1):
            w = 64 if not plane or fmt == 444 else 32
            h = 24 if plane and fmt == 420 else 48
            for y in range(h):
                for x in range(w):
                    value = ((x + 9 * f) % 144 + 12 + y // 3 if not plane else 50 * (plane + 1) + f)
                    if not lossless:
                        value = (value * 13 + x * 3 + y * 5 + plane * x * y) % 256
                    source.extend((value << (depth - 8)).to_bytes(1 if depth == 8 else 2, "little"))
    ff = ["ffmpeg", "-v", "error", "-threads", "1"]
    data = subprocess.check_output(ff + ["-f", "rawvideo", "-pixel_format", name, "-video_size", "64x48",
        "-i", "-", "-threads", "1", "-c:v", "libx264", "-coder", coder, "-qp", "0" if lossless else "26",
        "-bf", "0" if lossless else "3", "-sc_threshold", "0", "-f", "h264", "-"], input=source)
    video = [] if fmt else ["-vf", "extractplanes=y"]
    reference = subprocess.check_output(ff + ["-f", "h264", "-i", "-", *video,
        "-threads", "1", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], input=data)
    if lossless:
        assert reference == source
    check(folder, data, source if lossless else reference)


def programs(folder):
    moving = "testsrc2=size=%dx%d:rate=%d:duration=2" % (*movies.SIZE, movies.RATE)

    def make(name, source, fmt, *options):
        encoder = "libx264rgb" if fmt == "rgb24" else "libx264"
        movies.run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", source, "-pix_fmt", fmt, "-c:v", encoder, *options, folder / name)
        return folder / name

    usual = ["-g", "20", "-bf", "3", "-qp", "20"]
    ten = make("ten.mp4", moving, "yuv420p10le", *usual)
    movies.check({ten: 10, make("one.mkv", moving, "yuv420p10le", "-g", "60", "-refs", "4", "-x264-params", "slices=3"): 10}, "h264", folder)
    for fmt in ("yuv422p", "yuv422p10le", "yuv444p", "yuv444p10le"):
        movies.check_colors(make("rich.mp4", moving, fmt, *usual), folder)
    movies.check_colors(make("rich.mp4", moving, "rgb24", "-g", "20", "-qp", "0"), folder)
    print("[OK] programs: more samples of colour, and R, G and B")
    movies.check_gray(make("gray.mp4", moving, "gray", *usual), folder)
    print("[OK] programs: gray")
    movies.check_black(lambda source: make("dark.mp4", source, "yuv420p10le", "-qp", "0", "-g", "30"))

    # Fields and pictures whose blocks are divided into fields have rows of colour that belong
    # to the fields in turn. This is not for convert.
    fields = make("fields.mp4", moving, "yuv420p10le", "-flags", "+ilme+ildct", "-x264-params", "tff=1", *usual)
    size = movies.SIZE[0] * movies.SIZE[1] * 3
    pictures = movies.decoded(fields, "yuv420p10le")
    report = movies.program("frame", fields, "--time", f"{13.5 / movies.RATE:.6f}", "--output", folder / "f.png", "--overwrite")["frame"]
    assert report["is_interlaced"], report
    assert movies.decoded(folder / "f.png", "rgb24") == movies.shown(pictures[13 * size:][:size], 10, movies.BT601, True)
    movies.check_refused(fields, "interlaced_not_supported", folder, "convert")
    assert not movies.program("faults", fields)["not_examined"]
    print("[OK] programs: interlaced pictures with 10 bits")

    # A changed bit within the pictures is an error or changes a picture, and never ends the
    # program in another way.
    whole = ten.read_bytes()
    at = whole.index(b"mdat") + 4
    for i in range(24):
        data = bytearray(whole)
        data[at + (i * 2 + 1) * (len(data) - at) // 48] ^= 1 << i % 8
        (folder / "bad.mp4").write_bytes(data)
        r = subprocess.run([ROOT / "target/release/black", folder / "bad.mp4"], capture_output=True, text=True, timeout=20)
        assert r.returncode == 0 or (r.returncode == 1 and r.stderr.startswith('{"error"')), (i, r)
    print("[OK] programs: 24 damaged movies")


def main():
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "h264_high_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for fmt in range(4):
            for depth in (8, 10, 12, 14):
                for crop in (False, True):
                    check(folder, *pcm(fmt, depth, crop=crop))
        for groups in (False, True):
            check(folder, *pcm(3, 14, True, groups))
        print("34 PCM layouts, crops, independent planes and interleaved groups matched")
        for fmt in (0, 420, 422, 444):
            for depth in (8, 10):
                for coder in ("cabac", "cavlc"):
                    for lossless in (True, False):
                        compare(folder, fmt, depth, coder, lossless)
        print("16 lossless sources and 16 inter-picture comparisons matched")
        data, _ = pcm(3, 14, True, True)
        # Truncate at different positions inside the three planes. A partial
        # picture must never be published as a successfully decoded frame.
        for i in range(2048):
            check(folder, data[:1 + i * (len(data) - 8) // 2048])
        print("2048 distinct damaged streams rejected")
        programs(folder)


if __name__ == "__main__":
    main()
