"""FFV1 packets and configuration records, RFC 9043 sections 4.3.3.1 and 4.4."""
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
sys.path.insert(0, str(ROOT / "tests"))
import movies  # noqa: E402
FF = ["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-y"]


def run(*args):
    return subprocess.check_output(args, timeout=40)


def word(x):
    return struct.pack("<I", x)


def length(b, pos):
    return int.from_bytes(b[pos:pos+4], "little")


def split(avi):
    # The fixture is a single short video track with no interleaved audio.
    s = avi.index(b"strf")
    config = avi[s+48:s+8+length(avi, s+4)]
    start = avi.index(b"movi")+4
    end = start-4 + length(avi, start-8)
    packets = []
    while start < end:
        assert avi[start:start+4] == b"00dc"
        n = length(avi, start+4)
        packets.append(avi[start+8:start+8+n])
        start += 8+n+n%2
    assert start == end
    return config, packets


def replace(avi, config, packets):
    # Keep ffmpeg's generated headers and dimensions. Replace only the codec
    # data and sizes. Omit the optional index because packet offsets changed.
    start = avi.index(b"movi")+4
    s = avi.index(b"strf")
    n = length(avi, s+4)
    d = 40+len(config)
    header = bytearray(avi[:s+4] + word(d)*2 + avi[s+12:s+48] + config + bytes(d%2)
                       + avi[s+8+n+n%2:start])
    for name in [b"hdrl", b"strl"]:
        pos = header.index(name)-4
        header[pos:pos+4] = word(length(header,pos)+len(header)-start)
    flags = header.index(b"avih")+20
    header[flags:flags+4] = word(length(header,flags) & ~16)
    body = b"".join(b"00dc"+word(len(p))+p+bytes(len(p)%2) for p in packets)
    header[-8:-4] = word(4+len(body))
    header[4:8] = word(len(header)+len(body)-8)
    return header+body


def native(path, fmt, w, h):
    data = run(*FF, "-i", path, "-pix_fmt", fmt, "-f", "rawvideo", "-")
    if fmt in ("bgra", "bgr0", "ya8"):
        stride = 2 if fmt == "ya8" else 4
        order = {"bgra": [2,1,0,3], "bgr0": [2,1,0], "ya8": [0,1]}[fmt]
        n = w*h*stride
        return b"".join(data[j+i:j+n:stride] for j in range(0,len(data),n) for i in order)
    if fmt.startswith("gbr"):
        n = w*h*2
        order = [2,0,1,3] if fmt.startswith("gbra") else [2,0,1]
        return b"".join(data[j+i*n:j+(i+1)*n] for j in range(0,len(data),n*len(order)) for i in order)
    return data


def check(folder, fmt, layout, depth, version, coder, slices, ctx, ec, w=96, h=64):
    src, config, raw = folder/"source.avi", folder/"config", folder/"out"
    opts = ["-slices",str(slices),"-slicecrc",str(ec)] if version == 3 else []
    run(*FF, "-y", "-f", "lavfi", "-i", f"testsrc=s={w}x{h}:r=7", "-frames:v", "4",
        "-pix_fmt",fmt,"-c:v","ffv1","-level",str(version),"-coder",str(coder),"-context",str(ctx),
        "-g","3",*opts,src)
    template = src.read_bytes()
    record, payloads = split(template)
    config.write_bytes(record)
    assert len(payloads) == 4
    packets = [folder/f"in{i}" for i in range(4)]
    for path, packet in zip(packets, payloads):
        path.write_bytes(packet)
    expected = native(src,fmt,w,h)
    run(BIN/"ffv1_decode",str(w),str(h),config,raw,*packets)
    assert raw.read_bytes() == expected, ("decode",fmt,version,coder)
    raw.unlink()
    if version != 3:
        return
    source = folder/"samples"
    source.write_bytes(expected)
    out = folder/"encoded"
    run(BIN/"ffv1_encode",source,out,str(w),str(h),layout,str(depth),"rice" if coder == 0 else "range")
    files = [out/f"{i}.ffv1" for i in range(4)]
    run(BIN/"ffv1_decode",str(w),str(h),out/"config",raw,*files)
    assert raw.read_bytes() == expected
    raw.unlink()
    data = [x.read_bytes() for x in files]
    src.write_bytes(replace(template,(out/"config").read_bytes(),data))
    assert native(src,fmt,w,h) == expected, ("encode",fmt,version,coder)
    for damage in (data[0][:-1],data[0][:-4]+b"\0\0\0\0"):
        files[0].write_bytes(damage)
        p = subprocess.run([BIN/"ffv1_decode",str(w),str(h),out/"config",raw,files[0]],
                           capture_output=True,timeout=10)
        assert p.returncode == 1 and b"invalid_bitstream" in p.stderr and not raw.exists()
    shutil.rmtree(out)


def cases():
    for version in [0,1]:
        for coder in [0,-2,2]:
            yield "yuv420p","yuv420p",8,version,coder,1,0,0
    for fmt,layout,depth in [("gray","gray",8), ("yuv420p","yuv420p",8), ("yuv422p","yuv422p",8),
                             ("yuv444p","yuv444p",8), ("yuva420p","yuva420p",8),
                             ("bgr0","rgb",8), ("bgra","rgba",8), ("ya8","ya",8),
                             ("gray16le","gray",16), ("yuv420p10le","yuv420p",10),
                             ("yuv444p16le","yuv444p",16), ("gbrp10le","rgb",10),
                             ("gbrap12le","rgba",12), ("gbrp16le","rgb",16)]:
        for coder in ([0,-2,2] if depth == 8 else [-2,2]):
            yield fmt,layout,depth,3,coder,4 if coder else 1,int(coder == 2),int(coder != -2)


def programs(d):
    """Movies with FFV1."""
    w, h = movies.SIZE
    def make(name, fmt, *more):
        run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate={movies.RATE}:duration=1", "-pix_fmt", fmt, "-c:v", "ffv1", *more, d / name)
        return d / name
    # Without a statement about the colours, BT.709 or BT.601 is an assumption, and it is that of BT.601.
    movies.check({make("old.mkv", "yuv420p", "-level", "1", "-g", "8"): 8, make("new.mkv", "yuv420p", "-level", "3", "-g", "8"): 8,
                  make("a.mp4", "yuv420p"): 8, make("a.mov", "yuv420p"): 8, make("ten.mkv", "yuv420p10le", "-level", "3"): 10}, "ffv1", d)
    for fmt in ("yuv422p", "yuv444p", "yuv440p", "yuv422p10le", "yuv444p12le", "gbrp10le"):
        movies.check_colors(make("colors.mkv", fmt, "-level", "3"), d)
    times = [i / movies.RATE for i in range(movies.RATE + 1)]
    for fmt in ("bgr0", "bgra", "gbrp16le", "gray", "gray10le"):
        path = make("pixels.mkv", fmt, "-level", "3")
        wanted = run(*FF, "-i", path, "-vf", "scale=sws_dither=none", "-pix_fmt", "rgba", "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        if fmt in ("gbrp16le", "gray10le"):
            # The nearest of 255 parts, as for all samples that use every value. ffmpeg only takes the upper bits.
            wide, most = ("rgba64le", 65535) if fmt == "gbrp16le" else (fmt, 1023)
            data = run(*FF, "-i", path, "-pix_fmt", wide, "-fps_mode", "passthrough", "-f", "rawvideo", "-")
            wanted = bytes((2 * 255 * int.from_bytes(data[i:i + 2], "little") + most) // (2 * most) for i in range(0, len(data), 2))
            if fmt == "gray10le":
                wanted = b"".join(bytes((v, v, v, 255)) for v in wanted)
        # The times of Matroska are whole milliseconds.
        stream = movies.program("probe", path)["streams"][0]
        movies.check_pixels(path, "ffv1", d, (w, h), [*times[:-1], stream["duration"]], wanted)
    movies.check_transparent(make("clear.mkv", "bgra", "-vf", "format=bgra,colorchannelmixer=aa=0.5"), d)
    # A plane of opacity in which every sample is opaque changes nothing.
    movies.program("black", make("opaque.mkv", "bgra"))
    # The configuration goes along with the packets.
    for source in ("old.mkv", "new.mkv", "a.mp4"):
        for target in ("copy.mkv", "copy.mp4", "copy.mov"):
            movies.program("remux", d / source, "--output", d / target, "--overwrite")
            assert movies.decoded(d / target, "yuv420p") == movies.decoded(d / source, "yuv420p"), (source, target)
    movies.program("frame", make("coarse.mkv", "yuv410p"), "--output", d / "x.png", fails="unsupported_chroma_format")
    print("[OK] programs: FFV1 in MKV, MP4 and MOV, chroma formats, R, G and B, gray, and copies")


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--bins","--example","ffv1_encode",
                    "--example","ffv1_decode"], cwd=ROOT, check=True)
    for i, args in enumerate(cases()):
        with tempfile.TemporaryDirectory() as tmp:
            check(Path(tmp), *args)
    print(f"FFV1: {i+1} streams of four frames verified")
    with tempfile.TemporaryDirectory() as tmp:
        programs(Path(tmp))
