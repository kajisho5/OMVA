"""ADPCM interoperation with generated mono and stereo audio."""
from pathlib import Path
import random
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT/"target/release/examples/full_adpcm"


def run(*args):
    return subprocess.check_output([str(a) for a in args], timeout=45)


def ff(*args):
    return run("ffmpeg", "-nostdin", "-v", "error", "-xerror", *args)


def tone(ch, rate):
    source = f"aevalsrc=0.9*sin(2*PI*440*t)|0.4*sin(2*PI*525*t):s={rate}:d=0.5"
    return ff("-f", "lavfi", "-i", source, "-ac", ch, "-f", "s16le", "-")


def files(tmp, ch):
    src = tmp/f"{ch}.pcm"
    for i, data in enumerate([tone(ch, 22050)[:6616*ch], random.Random(ch).randbytes(7754*ch)]):
        src.write_bytes(data)
        for name, bits, size in [("ima", 4, 512), ("ima", 3, 100*ch), ("ms", 4, 256*ch),
                                 ("oki", 4, 1), ("yamaha", 4, 1), ("ima4", 4, 34*ch)]:
            key = f"{name}-{ch}-{bits}-{i}"
            file = tmp/(key+(".caf" if name == "ima4" else ".wav"))
            run(EXE, "write", src, file, name, ch, bits, 22050, size)
            raw, trim = tmp/(key+".raw"), tmp/(key+".trim")
            run(EXE, "read", file, raw, "padded")
            desc = run(EXE, "read", file, trim)
            assert f"22050 Hz {ch} channels {len(data)//(2*ch)} frames".encode() in desc
            assert trim.read_bytes() == raw.read_bytes()[:len(data)]
            assert len(trim.read_bytes()) == len(data)
            expected = ff("-i", file, "-f", "s16le", "-")
            assert expected == (trim if name == "ima4" else raw).read_bytes(), key

    for k in range(7):
        key = f"ms-{ch}-pair-{k}"
        file, pcm = tmp/(key+".wav"), tmp/key
        run(EXE, "write", src, file, "ms", ch, 4, 22050, 256, k, 6-k)
        wire = file.read_bytes()
        blocks = wire[wire.index(b"data")+8:]
        for j in range(0, len(blocks), 256):
            assert blocks[j:j+ch] == bytes([k, 6-k][:ch])
        run(EXE, "read", file, pcm, "padded")
        assert ff("-i", file, "-f", "s16le", "-") == pcm.read_bytes(), key

    src.write_bytes(tone(ch, 22050))
    for codec in ("ima_wav", "ms", "yamaha", "ima_qt"):
        key = f"external-{ch}-{codec}"
        file, pcm = tmp/(key+(".caf" if codec == "ima_qt" else ".wav")), tmp/key
        ff("-f", "s16le", "-ar", 22050, "-ac", ch, "-i", src, "-c:a", "adpcm_"+codec, file)
        run(EXE, "read", file, pcm, *([] if codec == "ima_qt" else ["padded"]))
        assert ff("-i", file, "-f", "s16le", "-") == pcm.read_bytes(), key


def custom(tmp):
    # Exercise all 256 predictor IDs in each channel, including a sum of
    # products equal to 2**31 before the division by 256.
    table = [(256, 0), (512, -256), (0, 0), (192, 64), (240, 0), (460, -208), (392, -232)]
    table.extend((i-93, 129-i) for i in range(7, 255))
    table.append((-32768, -32768))
    extra = struct.pack("<HH", 3, 256)+b"".join(struct.pack("<hh", *pair) for pair in table)
    fmt = struct.pack("<HHIIHHH", 2, 2, 22050, 110250, 15, 4, len(extra))+extra
    blocks = bytearray()
    samples = bytearray()
    for i in range(256):
        row = []
        for k, residual in [(i, 16), (255-i, -17)]:
            a, b = table[k]
            x, y = (-32768, -32768) if k == 255 else (127, -367)
            prediction = int((a*y+b*x)/256)
            row.append((x, y, max(-32768, min(32767, prediction+residual))))
        l, r = row
        blocks.extend(struct.pack("<BB6hB", i, 255-i, 16, 17, l[1], r[1], l[0], r[0], 0x1f))
        for pair in zip(l, r):
            samples.extend(struct.pack("<hh", *pair))

    def chunk(name, payload):
        return name+struct.pack("<I", len(payload))+payload

    wave = b"WAVE"+chunk(b"fmt ", fmt)+chunk(b"fact", struct.pack("<I", 768))+chunk(b"data", blocks)
    f, raw = tmp/"table.wav", tmp/"table.raw"
    f.write_bytes(chunk(b"RIFF", wave))
    run(EXE, "read", f, raw)
    assert raw.read_bytes() == samples


def eight_bit(data, ch):
    # Each column is one signed sound unit with its own filter and shift.
    samples = [[0, 0] for _ in range(ch)]
    for sector in range(0, len(data), 2352):
        for start in range(sector+24, sector+2328, 128):
            for k in range(4):
                h = data[start+4+k]
                a, b = [(0, 0), (60, 0), (115, -52), (98, -55)][h//16]
                p = samples[k % ch]
                for v in data[start+16+k:start+128:4]:
                    delta = (v if v < 128 else v-256)*256 // 2**(h % 16)
                    x = delta + (a*p[-1]+b*p[-2]+32)//64
                    p.append(max(-32768, min(32767, x)))
    return b"".join(struct.pack("<h", x) for frame in list(zip(*samples))[2:] for x in frame)


def sectors(tmp, ch):
    for rate in (18900, 37800):
        src = tmp/f"input-{ch}-{rate}"
        src.write_bytes(tone(ch, rate)[:16128])
        for bits in (4, 8):
            for wrap in ("raw", "riff"):
                for k in range(5):
                    key = f"xa-{ch}-{rate}-{bits}-{wrap}-{k}"
                    f, pcm = tmp/(key+".str"), tmp/key
                    choices = [k, 3-k] if k < 4 else []
                    run(EXE, "write", src, f, "xa", ch, bits, rate, wrap, *choices)
                    run(EXE, "disc", f, pcm, 0)
                    data = f.read_bytes()[44 if wrap == "riff" else 0:]
                    assert len(data) == bits//2*2352
                    assert data[19] == ch-1+4*(rate == 18900)+16*(bits == 8)
                    if choices:
                        for start in range(0, len(data), 2352):
                            for i in range(start+28, start+2328, 128):
                                assert all(data[i+j]//16 == choices[j % ch] for j in range(32//bits))
                    expected = eight_bit(data, ch) if bits == 8 else ff("-f", "psxstr", "-i", f, "-f", "s16le", "-")
                    assert len(expected) == 16128 and pcm.read_bytes() == expected, key


def test(tmp):
    custom(tmp)
    for ch in (1, 2):
        files(tmp, ch)
        print(f"{ch} channel WAVE and CAF passed including every MS pair", flush=True)
        sectors(tmp, ch)
        print(f"{ch} channel XA passed both rates, depths, envelopes and all filters", flush=True)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_adpcm"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as folder:
        test(Path(folder))
