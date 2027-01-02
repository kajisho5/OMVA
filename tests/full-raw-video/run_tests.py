"""Synthetic video interop. Fixtures and expected values never require a network."""
from pathlib import Path
import json
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT/"target/release/examples/full_raw_video"


def run(*args):
    return subprocess.check_output([str(x) for x in args], timeout=90)


def ff(*args):
    return run("ffmpeg", "-nostdin", "-v", "error", "-xerror", *args)


def probe(path, fields):
    return json.loads(run("ffprobe", "-v", "error", "-show_entries", fields, "-of", "json", path))


def rows(tmp):
    w, h = 130, 26
    for fmt, active, pitch in [("v210", 348, 384), ("r210", 520, 768), ("r10k", 520, 520),
                              ("uyvy422", 260, 260), ("yuyv422", 260, 260), ("nv12", 130, 130),
                              ("p010le", 260, 260)]:
        planar = fmt in ("nv12", "p010le")
        args = ["-c:v", fmt] if fmt in ("v210", "r210", "r10k") else ["-pix_fmt", fmt]
        raw = ff("-f", "lavfi", "-i", f"testsrc2=s={w}x{h}", "-frames:v", 1, *args, "-f", "rawvideo", "-")
        assert len(raw) == pitch*(h+h//2 if planar else h)
        lines = [raw[i:i+active] for i in range(0, len(raw), pitch)]
        expected = b"".join(line.ljust(384, b"\0") if fmt == "v210" else line for line in lines)
        for orientation in ["top", "bottom"]:
            def pad(items, n):
                if orientation == "bottom":
                    items = items[::-1]
                return b"".join(line+bytes([0xd5])*n for line in items)
            src, dst = tmp/(fmt+orientation), tmp/(fmt+orientation+"-tight")
            src.write_bytes(pad(lines[:h], 13)+pad(lines[h:], 29))
            run(EXE, "rows", src, dst, w, h, fmt, active+13, orientation, active+29)
            assert dst.read_bytes() == expected, (fmt, orientation)
    print("Seven FFmpeg grids, both row orders and independent pitch passed", flush=True)


def y4m(tmp):
    formats = ["yuv420p", "yuv422p", "yuv444p", "yuv411p", "gray", "gray16le"]
    formats += [f"yuv{sub}p{depth}le" for sub in (420, 422, 444) for depth in (9, 10, 12, 14, 16)]
    for pix in formats:
        for mode, tag, flags in [("tff", "TopFirst", (1, 1)), ("bff", "BottomFirst", (1, 0)),
                                 ("prog", "Progressive", (0, 0))]:
            src = tmp/(pix+mode+".y4m")
            dst = tmp/("out"+src.name)
            ff("-f", "lavfi", "-i", "testsrc2=s=64x48:r=30000/1001", "-vf", "setfield="+mode,
               "-frames:v", 3, "-strict", "-1", "-pix_fmt", pix, "-f", "yuv4mpegpipe", src)
            assert tag in run(EXE, "y4m", src, dst).decode()
            assert src.read_bytes() == dst.read_bytes()
            frames = probe(dst, "frame=interlaced_frame,top_field_first")["frames"]
            assert len(frames) == 3 and all((f["interlaced_frame"], f["top_field_first"]) == flags for f in frames)
    for chroma, size in [("444alpha", 64), ("420paldv", 24), ("420mpeg2", 24), ("mono", 16)]:
        src = tmp/(chroma+"-mixed")
        dst = tmp/(src.name+"-output")
        data = f"YUV4MPEG2 W4 H4 F24000:1001 Im A1:1 C{chroma} Xtest Xtest2\n".encode()
        for tag in ["tii", "bii", "Tpp", "Bpp", "1pp", "2pp", "3pp"]:
            data += f"FRAME I{tag} Xseq={tag}\n".encode()+bytes(range(size))
        src.write_bytes(data)
        run(EXE, "y4m", src, dst)
        assert dst.read_bytes() == data
    print(len(formats)*3, "Y4M files, field order and four mixed streams passed", flush=True)


def hap(tmp):
    w, h = 128, 96
    n = w*h
    rgba = bytearray(ff("-f", "lavfi", "-i", f"testsrc2=s={w}x{h}:r=4:d=1", "-pix_fmt", "rgba", "-f", "rawvideo", "-"))
    rgba[3::4] = bytes((i*3+i//w)%256 for i in range(4*n))
    source = tmp/"source.rgba"
    source.write_bytes(rgba)

    def read(path):
        dst = tmp/(path.name+".decoded")
        run(EXE, "movie", path, dst)
        return dst.read_bytes()

    def reference(path):
        return ff("-i", path, "-pix_fmt", "rgba", "-f", "rawvideo", "-")

    for fmt in ["hap", "hap_alpha", "hap_q"]:
        for comp, count in [("none", 1), ("snappy", 1), ("snappy", 4), ("snappy", 64)]:
            src = tmp/f"ref-{fmt}-{comp}-{count}.mov"
            ff("-f", "rawvideo", "-s", f"{w}x{h}", "-pixel_format", "rgba", "-framerate", 4, "-i", source,
               "-c:v", "hap", "-format", fmt, "-compressor", comp, "-chunks", count, src)
            result = read(src)
            assert len(result) == len(rgba) and result == reference(src), src
    print("12 reference Hap movies matched exactly", flush=True)
    for fmt in ["Hap1", "Hap5", "HapY", "HapM", "HapA", "Hap7"]:
        first = None
        for mode in ["raw", "snappy", "4", "7+", "64"]:
            path = tmp/f"encoded-{fmt}-{mode}.mov"
            run(EXE, "make", source, path, w, h, fmt, mode, "30000:1001")
            result = read(path)
            if first is None:
                first = result
            assert len(result) == len(rgba) and result == first
            if fmt != "Hap7":
                if fmt == "HapA":
                    # FFmpeg presents an alpha-only texture as gray. OMVA
                    # exposes the same samples in A over neutral white RGB.
                    gray = ff("-i", path, "-pix_fmt", "gray", "-f", "rawvideo", "-")
                    assert gray == result[3::4]
                    assert all(result[c::4] == bytes([255])*len(gray) for c in range(3))
                    assert reference(path) == b"".join(bytes([a, a, a, 255]) for a in gray)
                else:
                    assert result == reference(path), path
                info = probe(path, "stream=codec_tag_string,nb_frames,r_frame_rate")["streams"][0]
                assert info == dict(codec_tag_string=fmt, nb_frames="4", r_frame_rate="30000/1001")
        channels = [3] if fmt == "HapA" else [0, 1, 2] if fmt in ("Hap1", "HapY") else range(4)
        mae = [sum(abs(a-b) for a, b in zip(first[c::4], rgba[c::4]))/(4*n) for c in channels]
        assert max(mae) < 18, (fmt, mae)
        print(fmt, "mean absolute errors", [round(x, 3) for x in mae], flush=True)
    for fmt in ["HapH", "HapH-signed"]:
        src, path = tmp/(fmt+".rgb"), tmp/(fmt+".mov")
        v = (0.5, 1., -2. if fmt.endswith("signed") else 2.)
        src.write_bytes(struct.pack("<eee", *v)*n)
        run(EXE, "make", src, path, w, h, fmt, "7+", "30:1")
        pixels = read(path)
        assert len(pixels) == 6*n
        for pixel in struct.iter_unpack("<eee", pixels):
            assert all(abs(x-y) < 0.05 for x, y in zip(v, pixel))
    print("Hap R and both HDR formats passed OMVA checks", flush=True)


def test(tmp):
    rows(tmp)
    y4m(tmp)
    hap(tmp)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_raw_video"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(tmp))
