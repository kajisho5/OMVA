"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "ts_writer"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    path = folder/"test.ts"
    src = folder/"elementary"
    for codec,encoder,fmt in [("h264","libx264","h264"),("hevc","libx265","hevc"),("aac","aac","adts"),("ac3","ac3","ac3")]:
        video = codec in ("h264","hevc")
        source = "color=white:size=64x64:rate=25:duration=0.2" if video else "sine=frequency=400:duration=0.2:sample_rate=48000"
        run("ffmpeg","-y","-v","error","-f","lavfi","-i",source,"-threads",1,"-c",encoder,"-f",fmt,src)
        run(BIN,codec,src,path)
        data = path.read_bytes()
        assert len(data)==188*200 and all(b==71 for b in data[::188])
        def decode(file):
            return run("ffmpeg","-v","error","-xerror","-i",file,"-f","rawvideo" if video else "s16le","pipe:1")
        ref = decode(src)
        assert ref and decode(path)==ref,codec
    src.write_bytes(b"")
    run(BIN,"aac",src,path,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
