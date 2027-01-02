"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "flv"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    path,back = folder/"source.flv",folder/"result.flv"
    raw = folder/"source"
    raw.write_bytes(bytes(range(256))*8)
    run(BIN,"pcm",raw,back)
    def decode(file,fmt):
        return run("ffmpeg","-v","error","-xerror","-i",file,"-f",fmt,"pipe:1")
    assert decode(back,"s16le")==raw.read_bytes()
    run("ffmpeg","-v","error","-f","lavfi","-i","color=gray:s=64x64:d=0.4",
        "-f","lavfi","-i","sine=frequency=440:d=0.4","-c:v","libx264","-c:a","aac",path)
    run(BIN,"remux",path,back)
    assert path.read_bytes()==back.read_bytes()
    for fmt in ("rawvideo","s16le"):
        assert decode(path,fmt)==decode(back,fmt)
    data = bytearray(path.read_bytes())
    data[14:17] = bytes([255])*3
    path.write_bytes(data)
    run(BIN,"remux",path,back,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
