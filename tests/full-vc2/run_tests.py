"""Exercise both directions and independently construct Simple pictures."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT/"target/release/examples/full_vc2"
PROFILES = ("simple", "main", "ld", "hq")


def run(*args):
    return subprocess.check_output([str(x) for x in args], timeout=180)


def ff(*args):
    return run("ffmpeg", "-nostdin", "-v", "error", "-xerror", *args)


def sample(path, fmt):
    return ff("-f", "dirac", "-i", path, "-pix_fmt", fmt, "-f", "rawvideo", "-")


def source(fmt, count):
    return ff("-f", "lavfi", "-i", "testsrc2=s=192x128:r=25",
              "-pix_fmt", fmt, "-frames:v", count, "-f", "rawvideo", "-")


def decode(path):
    out = path.with_suffix(".decoded")
    run(EXE, "decode", path, out)
    return out.read_bytes()


def external(d):
    for fmt in ("yuv420p", "yuv422p10le", "yuv444p12le"):
        for wave in (0, 1, 3, 4):
            for depth in (1, 3, 4, 5):
                path = d/f"input-{fmt}-{wave}-{depth}.vc2"
                ff("-f", "lavfi", "-i", "testsrc2=s=384x256:r=25", "-frames:v", 1,
                   "-pix_fmt", fmt, "-c:v", "vc2", "-b:v", "12M", "-slice_width", 64,
                   "-slice_height", 64, "-wavelet_type", wave, "-wavelet_depth", depth,
                   "-f", "dirac", path)
                pixels = decode(path)
                assert pixels and pixels == sample(path, fmt), path


def output(d):
    for fmt, chroma, bits in (("yuv420p", 420, 8), ("yuv422p10le", 422, 10)):
        raw = d/f"source-{fmt}"
        raw.write_bytes(source(fmt, 2))
        for mode in PROFILES:
            for q in (0, 21):
                path = d/f"output-{mode}-{chroma}-{q}.vc2"
                run(EXE, "encode", raw, path, mode, 192, 128, chroma, bits, 1, 3, q, 6, 4)
                pixels = decode(path)
                assert pixels and pixels == sample(path, fmt), path
                if not q:
                    assert pixels == raw.read_bytes(), path
    for bits in (10, 12):
        raw = d/f"neutral-{bits}"
        raw.write_bytes((1 << (bits-1)).to_bytes(2, "little") * (64*64*3))
        for wave in (1, 4, 5):
            path = d/f"zero-{bits}-{wave}.vc2"
            run(EXE, "encode", raw, path, "hq", 64, 64, 444, bits, wave, 3, 0, 2, 2)
            assert raw.read_bytes() == decode(path) == sample(path, f"yuv444p{bits}le"), path


def controls(d):
    fmt = "yuv420p"
    raw = d/"input"
    raw.write_bytes(source(fmt, 4))
    for mode in PROFILES:
        options = [("fields",), ("bottom",)]
        if mode in ("simple", "main"):
            options.append(("differential",))
        else:
            options.extend([("flat",), ("extra=1", "fragment=3"), ("horizontal=0", "flat")])
        for i, opts in enumerate(options):
            path = d/f"control-{mode}-{i}.vc2"
            run(EXE, "encode", raw, path, mode, 192, 128, 420, 8, 1, 3, 0, 6, 4, *opts)
            assert decode(path) == raw.read_bytes(), path
        for bps in (2000000, 4000000):
            path = d/f"rate-{mode}-{bps}.vc2"
            run(EXE, "encode", raw, path, mode, 192, 128, 420, 8, 1, 3, 0, 6, 4, f"bps={bps}")
            assert path.stat().st_size == bps*4//200+13, path
            assert decode(path) == sample(path, fmt), path
    for mode, opts in (("ld", ["bytes=4201/6"]), ("hq", ["prefix=7", "scale=9"]),
                       ("main", ["differential"]), ("simple", ["differential"])):
        path = d/f"grid-{mode}.vc2"
        run(EXE, "encode", raw, path, mode, 192, 128, 420, 8, 1, 3, 16, 6, 4, *opts)
        assert decode(path) == sample(path, fmt), path


def uint(n):
    return "".join("0"+s for s in bin(n+1)[3:])+"1"


def pack(s):
    size = (len(s)+7)//8
    return int(s.ljust(size*8, "1"), 2).to_bytes(size, "big")


def unit(code, previous, body):
    size = 0 if code == 16 else len(body)+13
    return b"BBCD"+bytes([code])+size.to_bytes(4, "big")+previous.to_bytes(4, "big")+body


def inverse(x, y):
    # Table 22 on a constant band, both taps see the same value.
    x -= (3634*y+2048)//4096
    y -= (7232*x+2048)//4096
    x += (434*y+2048)//4096
    y += (12994*x+2048)//4096
    return x, y


def plane_test(d):
    raw = d/"base"
    raw.write_bytes(bytes([128])*(64*64*3))
    base = d/"base.vc2"
    run(EXE, "encode", raw, base, "simple", 64, 64, 444, 8, 6, 1, 0, 1, 1)
    data = bytearray(base.read_bytes())
    previous = int.from_bytes(data[5:9], "big")
    del data[previous:]
    expected = bytearray()
    for k, level in enumerate(range(-128, 129)):
        # A single nonzero residual fills the entire predicted LL band.
        dc = pack(uint(0))
        if level:
            bits = pack(uint(abs(level))+str(int(level<0))+"1"*1023)
            dc = pack(uint(len(bits))+uint(0))+bits
        body = k.to_bytes(4, "big")+pack(uint(6)+uint(1)+"0")+dc+b"\xff"*11
        packet = unit(0x48, previous, body)
        data.extend(packet)
        previous = len(packet)
        pair = bytearray()
        for value in inverse(level, 0):
            pair.extend(bytes(128+(x+1)//2 for x in inverse(value, 0))*32)
        expected.extend(pair*32+bytes([128])*8192)
    path = d/"isolated.vc2"
    path.write_bytes(data+unit(16, previous, b""))
    assert decode(path) == expected


def high_depth(d):
    # Each LL coefficient covers an 8 by 8 region at depth 3.
    # Haar with shift divides by 2 at every synthesis level. For
    # constant Fidelity, the Table 21 lifts divide by 2 on each axis.
    raw = d/"neutral"
    raw.write_bytes(bytes(64*64*3*2))
    base = d/"header.vc2"
    run(EXE, "encode", raw, base, "simple", 64, 64, 444, 12, 4, 3, 0, 1, 1)
    stream = base.read_bytes()
    previous = int.from_bytes(stream[5:9], "big")
    data = bytearray(stream[:previous])
    expected = bytearray()
    levels = [1, 511, 512, 513, 1023, 1536, 2047]
    for k, n in enumerate(levels*2):
        wave = 4 if k < len(levels) else 5
        grid = [[(137*x+467*y+421*x*y) % (2*n+1)-n if wave == 4 else n
                 for x in range(8)] for y in range(8)]
        codes = []
        for y, row in enumerate(grid):
            expected.extend(b"".join((2048+v).to_bytes(2, "little")*8 for v in row)*8)
            for x, v in enumerate(row):
                scale = 8 if wave == 4 else 64
                if not y:
                    pred = row[x-1]*scale if x else 0
                elif not x:
                    pred = grid[y-1][x]*scale
                else:
                    pred = ((row[x-1]+grid[y-1][x]+grid[y-1][x-1])*scale+1)//3
                r = v*scale-pred
                codes.append(uint(abs(r))+("1" if r < 0 else "0" if r else ""))
        expected.extend(b"\x00\x08"*8192)
        sub = pack("".join(codes))
        body = k.to_bytes(4, "big")+pack(uint(wave)+uint(3)+"0")
        packet = unit(0x48, previous, body+pack(uint(len(sub))+uint(0))+sub+b"\xff"*29)
        data.extend(packet)
        previous = len(packet)
    path = d/"high.vc2"
    path.write_bytes(data+unit(16, previous, b""))
    assert decode(path) == expected


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_vc2"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        for check in (plane_test, high_depth, output, controls, external):
            check(Path(tmp))
            print(check.__name__, "passed")
