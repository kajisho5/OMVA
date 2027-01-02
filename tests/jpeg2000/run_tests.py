"""T.800 cross-decoder tests on synthetic grayscale and RGB planes."""
import random
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
sys.path.insert(0, str(ROOT / "tests"))
import movies  # noqa: E402
FF = ["ffmpeg", "-v", "error", "-xerror", "-nostdin", "-y"]


def run(*args):
    return subprocess.check_output(args, timeout=40)


def planar(data, count):
    return b"".join(data[i::count] for i in range(count))


def verify(folder):
    src, raw, inp = folder / "sample.j2k", folder / "out", folder / "in"
    rng = random.Random(800)
    count = 0

    def decode():
        run(BIN / "jpeg2000_decode", src, raw)
        data = raw.read_bytes()
        raw.unlink()
        return data

    for fmt, n, d in [("gray",1,8), ("gray16le",1,16), ("rgb24",3,8)]:
        for w,h,kind in [(1,1,"j2k"), (67,53,"jp2"), (515,79,"j2k"), (96,64,"jp2")]:
            source = rng.randbytes(w*h*n*(d//8)) if w != 96 else bytes([128])*(w*h*n*(d//8))
            inp.write_bytes(planar(source,n))
            run(BIN / "jpeg2000_encode",inp,src,str(w),str(h),str(d),kind)
            assert decode() == inp.read_bytes(), (fmt,w,"native")
            ff = run(*FF,"-i",src,"-pix_fmt",fmt,"-f","rawvideo","-")
            assert ff == source, (fmt,w,"ffmpeg")
            count += 1
            src.unlink()
        for order in range(5):
            run(*FF,"-f","lavfi","-i","testsrc=s=297x85","-frames:v","1","-pix_fmt",fmt,
                "-c:v","jpeg2000","-pred","1","-sop",str(order%2),"-eph",str(order//2%2),
                "-prog",str(order),"-format","j2k" if order%2 else "jp2","-f","image2",src)
            ff = run(*FF,"-i",src,"-pix_fmt",fmt,"-f","rawvideo","-")
            assert decode() == planar(ff,n), (fmt,order)
            count += 1
            src.unlink()
    run(*FF,"-f","lavfi","-i","testsrc2=s=128x96","-frames:v","1","-pix_fmt","gray",
        "-c:v","jpeg2000","-pred","0","-f","image2",src)
    ff = run(*FF,"-i",src,"-pix_fmt","gray","-f","rawvideo","-")
    ours = decode()
    assert len(ours) == len(ff) == 128*96
    worst = max(abs(x-y) for x,y in zip(ours,ff))
    assert worst <= 1, worst
    src.write_bytes(src.read_bytes()[:-2])
    result = subprocess.run([BIN/"jpeg2000_decode",src,raw],capture_output=True,timeout=10)
    assert result.returncode == 1 and b"invalid_bitstream" in result.stderr and not raw.exists()
    print(f"JPEG 2000: {count} exact lossless, 9/7 max difference {worst}, missing EOC rejected")


def programs(d):
    """Files of JPEG 2000 as pictures of frame."""
    source = ["-f", "lavfi", "-i", "testsrc=size=64x48", "-frames:v", "1"]
    lossless = ["-c:v", "jpeg2000", "-pred", "1"]
    for fmt in ("rgb24", "gray", "rgb48le"):
        for name, more in (("a.jp2", []), ("a.j2k", ["-format", "j2k"])):
            run(*FF, *source, "-pix_fmt", fmt, *lossless, *more, d / name)
            wanted = run(*FF, "-i", d / name, "-pix_fmt", "rgba", "-vf", "scale=sws_dither=none", "-f", "rawvideo", "-")
            if fmt == "rgb48le":
                # ffmpeg only takes the upper 8 bits. The nearest value is that of 255 parts.
                wide = memoryview(run(*FF, "-i", d / name, "-pix_fmt", "rgba64le", "-f", "rawvideo", "-")).cast("H")
                wanted = bytes((2 * 255 * (v if sys.byteorder == "little" else v >> 8 | (v & 255) << 8) + 65535) // (2 * 65535) for v in wide)
            report = movies.check_pixels(d / name, "jpeg2000", d, (64, 48), None, wanted)
            assert report["format"]["format_name"] == "jpeg2000"
    # sYCC has all values (IEC 61966-2-1, Amendment 1), which ffmpeg does not do. The planes
    # come from ffmpeg, and the formula from ITU-T T.871.
    for fmt, across, down in (("yuv444p", 1, 1), ("yuv422p", 2, 1), ("yuv420p", 2, 2)):
        run(*FF, *source, "-pix_fmt", fmt, *lossless, d / "a.jp2")
        planes = run(*FF, "-i", d / "a.jp2", "-f", "rawvideo", "-")
        movies.program("frame", d / "a.jp2", "--output", d / "a.png", "--overwrite")
        found, size = movies.decoded(d / "a.png", "rgb24"), 64 * 48 // across // down
        for i, y in enumerate(planes[:64 * 48]):
            at = 64 * 48 + i // 64 // down * (64 // across) + i % 64 // across
            cb, cr = planes[at] - 128, planes[at + size] - 128
            wanted = y + 1.402 * cr, y - 0.344136 * cb - 0.714136 * cr, y + 1.772 * cb
            assert all(abs(min(255, max(0, a)) - b) <= 2 for a, b in zip(wanted, found[3 * i:3 * i + 3])), (fmt, i)
    # Smaller planes cannot be green and blue.
    data = bytearray((d / "a.jp2").read_bytes())
    data[data.index(b"colr") + 10] = 16
    (d / "a.jp2").write_bytes(data)
    movies.program("frame", d / "a.jp2", "--output", d / "a.png", "--overwrite", fails="unsupported_chroma_format")
    box = lambda kind, content: (len(content) + 8).to_bytes(4, "big") + kind + content
    def more_in_header(data, more):
        head = data.index(b"jp2h") - 4
        end = head + int.from_bytes(data[head:head + 4], "big")
        return data[:head] + box(b"jp2h", data[head + 8:end] + more) + data[end:]
    # ffmpeg does not say that the fourth channel is alpha. The second box puts red and blue the other way round.
    clear = ["-vf", "format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a=4*X"]
    run(*FF, *source, *clear, "-pix_fmt", "rgba", *lossless, d / "a.jp2")
    data = (d / "a.jp2").read_bytes()
    wanted = run(*FF, *source, *clear, "-pix_fmt", "rgba", "-f", "rawvideo", "-")
    for first, last in ((1, 3), (3, 1)):
        channels = [(0, 0, first), (1, 0, 2), (2, 0, last), (3, 1, 0)]
        more = b"\0\4" + b"".join(value.to_bytes(2, "big") for channel in channels for value in channel)
        (d / "a.jp2").write_bytes(more_in_header(data, box(b"cdef", more)))
        pixels = wanted if first == 1 else bytes(wanted[i // 4 * 4 + (2, 1, 0, 3)[i % 4]] for i in range(len(wanted)))
        movies.check_pixels(d / "a.jp2", "jpeg2000", d, (64, 48), None, pixels)
    # What a file says besides, in boxes that are put in by hand: behind the colours, and at the end.
    run(*FF, *source, "-pix_fmt", "rgb24", *lossless, d / "a.jp2")
    data = (d / "a.jp2").read_bytes()
    wanted = run(*FF, "-i", d / "a.jp2", "-pix_fmt", "rgba", "-f", "rawvideo", "-")
    resolution = box(b"res ", box(b"resd", bytes([0, 200, 0, 1, 0, 100, 0, 1, 0, 0])))
    more = box(b"xml ", b"<a/>") + box(b"uuid", bytes(20)) + box(b"abcd", b"")
    (d / "a.jp2").write_bytes(more_in_header(data, resolution) + more)
    report = movies.check_pixels(d / "a.jp2", "jpeg2000", d, (64, 48), None, wanted)
    assert report["format"]["left_out"] == ["resolution", "XML", "UUID data", "unknown boxes"], report
    run(*FF, *source, d / "a.png")
    report = movies.program("frame", d / "a.png", "--output", d / "b.jp2", "--overwrite")["frame"]
    assert report["output_format"] == "jpeg2000" and movies.decoded(d / "b.jp2", "rgb24") == movies.decoded(d / "a.png", "rgb24")
    (d / "b.jp2").unlink()
    run(*FF, *source, "-vf", "format=rgba,colorchannelmixer=aa=0.5", d / "a.png", "-y")
    movies.program("frame", d / "a.png", "--output", d / "b.jp2", fails="unsupported_output")
    assert not (d / "b.jp2").exists()
    print("[OK] programs: R, G and B, gray, sYCC, files and codestreams, and writing")


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--bins","--example","jpeg2000_encode",
                    "--example","jpeg2000_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
        programs(Path(tmp))
