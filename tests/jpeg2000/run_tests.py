"""T.800 cross-decoder tests on synthetic grayscale and RGB planes."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg", "-v", "error", "-xerror", "-nostdin"]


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


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example","jpeg2000_encode",
                    "--example","jpeg2000_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
