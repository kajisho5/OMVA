"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "mpeg_ps"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    video,back = folder/"video.m2v",folder/"back.m2v"
    raw = folder/"raw.yuv"
    raw.write_bytes(b"".join(bytes([v])*4096+bytes([128])*2048 for v in [16,65,128,200]*3))
    run("ffmpeg","-v","error","-f","rawvideo","-pix_fmt","yuv420p","-s","64x64","-r",25,"-i",raw,
        "-c:v","mpeg2video","-g",1,"-f","mpeg2video",video)
    def decode(path):
        return run("ffmpeg","-v","error","-xerror","-i",path,"-pix_fmt","yuv420p","-f","rawvideo","pipe:1")
    expected = decode(video)
    assert len(expected)==len(raw.read_bytes())
    for suffix in ("vob","mpg"):
        path = folder/("test."+suffix)
        run(BIN,"pack",video,path)
        data = path.read_bytes()
        assert len(data)%2048==0 and data[:4]==bytes.fromhex("000001ba")
        run(BIN,"extract",path,back)
        assert back.read_bytes()==video.read_bytes()
        assert decode(path)==expected
        path.write_bytes(data[:13])
        run(BIN,"extract",path,back,ok=False)
    ref = folder/"reference.vob"
    run("ffmpeg","-v","error","-i",video,"-c","copy","-f","vob",ref)
    run(BIN,"extract",ref,back)
    assert back.read_bytes()==video.read_bytes()


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
