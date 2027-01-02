"""Independent syntax, buffer and cross-decoder checks for H.261."""
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT/"target/release/examples/full_h261"


def run(*args):
    return subprocess.check_output([str(x) for x in args], timeout=180)


def ff(*args):
    return run("ffmpeg", "-v", "error", "-nostdin", "-xerror", *args)


def decode(path):
    return ff("-f", "h261", "-i", path, "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")


def compare(a, b):
    assert len(a) == len(b) and a
    diffs = [abs(x-y) for x, y in zip(a, b)]
    mse = sum(x*x for x in diffs)/len(a)
    assert max(diffs) <= 6 and mse < 0.2, (max(diffs), mse)
    return max(diffs), round(mse, 5)


def picture(picture_no, spares=False):
    # Reproduce the tables directly for a known uniform QCIF reference
    # and then a row carrying every Table 2 macroblock type.
    extra = "1101001011001100110" if spares else "0"
    bits = f"{16:020b}{picture_no:05b}000011"+extra
    for g in (1, 3, 5):
        bits += f"{1:016b}{g:04b}00110"+extra
        if picture_no == 0:
            bits += ("10001"+"1111111110"*6)*33
        elif g == 1:
            for kind in range(1, 11):
                bits += "1"+"0"*(kind-1)+"1"
                if kind in (5, 6, 7, 10):
                    bits += f"{kind:05b}"
                if kind in (2, 3, 6, 8, 9, 10):
                    bits += "11"
                if kind in (4, 7):
                    bits += "0100000010"*6
                elif kind not in (3, 9):
                    # Pattern 32, first coefficient +1, EOB.
                    bits += "10101010"
    return bits


def known(tmp):
    def pack(s):
        return int(s, 2).to_bytes(len(s)//8, "big")

    def align(s):
        while len(s) % 8:
            s += "00000001111"
        return s

    expected = bytearray([128])*(38016*2)
    for i, value in enumerate((130, 130, 128, 64, 130, 130, 64, 131, 128, 132)):
        size = 16 if value == 64 else 8
        for y in range(size):
            at = 38016+176*y+16*i
            expected[at:at+size] = bytes([value])*size
        if size == 16:
            for plane in (0, 1):
                for y in range(8):
                    at = 38016+25344+plane*6336+y*88+i*8
                    expected[at:at+8] = bytes([64])*8
    for mode in ("aligned", "continuous", "spare"):
        a, b = (picture(n, mode == "spare") for n in (0, 1))
        encoded = align(a)+align(b) if mode == "aligned" else align(a+b)
        src, dst = tmp/(mode+".h261"), tmp/mode
        src.write_bytes(pack(encoded))
        run(EXE, "decode", src, dst)
        assert dst.read_bytes() == expected, mode
        if mode == "aligned":
            assert decode(src) == expected
    print("All ten MTYPEs, spare fields, non-byte PSC and stuffing passed", flush=True)


def vectors(tmp):
    # A luma and chroma staircase. The second picture alternates
    # +15, -1, +15, -15 and +15. Both signs of 16 use the same MVD.
    def packed(s):
        while len(s) % 8:
            s += "00000001111"
        return int(s, 2).to_bytes(len(s)//8, "big")

    def group(g):
        return f"{1:016b}{g:04b}000010"

    a = f"{16:020b}000000000110"
    b = f"{16:020b}000010000110"
    for g in (1, 3, 5):
        a += group(g)
        b += group(g)
        for i in range(33):
            a += "10001"
            for k in range(6):
                dc = 24+16*(i % 11)+(k % 2)*8 if k < 4 else 36+16*(i % 11)
                a += f"{255 if dc == 128 else dc:08b}10"
        if g == 1:
            for code in ("00000011010", "00000011001", "00000011001", "0010", "0011"):
                b += "1000000001"+code+"1"

    src, dst = tmp/"vectors.261", tmp/"vectors.raw"
    src.write_bytes(packed(a)+packed(b))
    run(EXE, "decode", src, dst)
    both = dst.read_bytes()
    assert len(both) == 76032
    expected = bytearray(both[:38016])
    for mb, dx in enumerate((15, -1, 15, -15, 15)):
        for base, stride in ((0, 176), (25344, 88), (31680, 88)):
            width = 16 if base == 0 else 8
            displacement = dx if base == 0 else int(dx/2)
            for y in range(width):
                at = base+y*stride+mb*width
                start = at+displacement
                expected[at:at+width] = both[start:start+width]
    assert expected == both[38016:]
    assert decode(src) == both
    print("Modulo 32 vectors and signed chroma truncation passed", flush=True)


def hrd(sizes, rate):
    # Annex B. Accumulate 1/30000-bit units. At most one complete
    # picture drains on each tick. Zero initial occupancy.
    buffered, tick, peak = 0, 1001*rate, 0
    for bits in sizes:
        while True:
            buffered += tick
            assert buffered <= 4*tick+256000*30000
            if buffered >= bits*30000:
                buffered -= bits*30000
                break
        peak = max(peak, buffered)
        assert buffered < 4*tick
    return round(peak/tick, 5)


def streams(tmp, width):
    h = width*9//11
    length = width*h*3//2
    signal = f"testsrc2=s={width}x{h}:r=30000/1001"
    for q in (2, 9, 31):
        file = tmp/f"ff-{width}-{q}.h261"
        raw = file.with_suffix(".raw")
        ff("-f", "lavfi", "-i", signal, "-frames:v", 12, "-c:v", "h261",
           "-flags", "+loop", "-q:v", q, "-f", "h261", file)
        run(EXE, "decode", file, raw)
        assert raw.stat().st_size == length*12
        print("external", width, q, compare(raw.read_bytes(), decode(file)), flush=True)

    for mode, value, count, stride in [("q", 6, 18, 1), ("q", 31, 12, 3),
                                       ("bps", 64000, 140, 1), ("bps", 384000, 65, 1)]:
        file = tmp/f"own-{width}-{mode}-{value}.h261"
        src, raw, loop = (file.with_suffix(ext) for ext in (".src", ".raw", ".loop"))
        ff("-f", "lavfi", "-i", signal, "-frames:v", count, "-pix_fmt", "yuv420p", "-f", "rawvideo", src)
        log = run(EXE, "encode", src, file, width, mode, value, stride, loop)
        assert run(EXE, "decode", file, raw).splitlines() == [
            str(width).encode()+b" "+line.split(b" ", 1)[1] for line in log.splitlines()]
        assert raw.read_bytes() == loop.read_bytes()
        lines = log.splitlines()
        assert len(lines) == count
        assert [int(line.split()[1]) for line in lines] == [i*stride % 32 for i in range(count)]
        sizes = [8*int(line.split()[0]) for line in lines]
        assert max(sizes) <= (64000 if width == 176 else 256000)
        assert sum(sizes) == file.stat().st_size*8
        reference = decode(file)
        assert len(reference) == count*length
        if mode == "q":
            assert all(re.search(key+rb": [1-9]", log) for key in (b"motion", b"ac", b"filtered", b"skipped"))
            print("OMVA", width, value, compare(raw.read_bytes(), reference), flush=True)
        else:
            # Amortize the initial full refresh separately at low rates.
            steady = sum(sizes[-40:])*30000/1001/40
            assert abs(steady-value) < value*0.02
            print("rate", width, value, round(steady), hrd(sizes, value), flush=True)


def test(tmp):
    known(tmp)
    vectors(tmp)
    for width in (176, 352):
        streams(tmp, width)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_h261"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory))
