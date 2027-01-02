"""Synthetic I/P picture sequences at the five H.263 source sizes."""
from pathlib import Path
import tempfile
import subprocess

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg","-v","error","-xerror","-nostdin","-y"]


def run(*args):
    return subprocess.check_output(args,timeout=45)


def verify(folder):
    src,out = folder/"test.263",folder/"out.yuv"
    count = 0
    for size in ["128x96","176x144","352x288","704x576","1408x1152"]:
        for signal, q, group in [("color=c=gray",4,1),("testsrc2",10,4),("smptebars",25,3)]:
            frames = 4 if size in ("128x96","176x144","352x288") else 2
            run(*FF,"-f","lavfi","-i",f"{signal}{':' if '=' in signal else '='}size={size}",
                "-frames:v",str(frames),"-pix_fmt","yuv420p","-c:v","h263","-g",str(group),
                "-q:v",str(q),"-f","h263",src)
            run(BIN/"h263_decode",src,out)
            ref = run(*FF,"-f","h263","-i",src,"-fps_mode","passthrough",
                      "-pix_fmt","yuv420p","-f","rawvideo","-")
            actual = out.read_bytes()
            w,h = map(int,size.split("x"))
            assert len(actual) == len(ref) == w*h*3//2*frames
            if actual != ref:
                diff = [abs(x-y) for x,y in zip(actual,ref) if x != y]
                assert max(diff) <= 4 and sum(d*d for d in diff) < len(ref)//20, (size,q,max(diff))
            count += 1
    src.write_bytes(src.read_bytes()[:-10])
    out.unlink()
    result = subprocess.run([BIN/"h263_decode",src,out],capture_output=True,timeout=10)
    assert result.returncode and b"invalid_bitstream" in result.stderr and not out.exists()
    print(count,"H.263 comparisons and truncated input passed")


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example","h263_decode"],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
