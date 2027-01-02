"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "avi"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    path = folder/"media.avi"
    def check():
        lines = run(BIN,"read",path).splitlines()
        assert lines == [b"4 4 4 1",b"48 0 0 0",b"640 1 1 1",b"48 64 64 64",b"640 1 1 1"]
    for version in ["avi1","dml"]:
        run(BIN,version,path)
        check()
        common = ["ffmpeg","-v","error","-xerror","-i",path]
        assert run(*common,"-map","0:v","-pix_fmt","bgr24","-f","rawvideo","pipe:1")==bytes(48)+bytes([64])*48
        assert run(*common,"-map","0:a","-f","s16le","pipe:1")==bytes([1])*1280
        data = bytearray(path.read_bytes())
        pos = data.index(b"idx1")
        data[pos+8:] = bytes([255])*(len(data)-pos-8)
        if version=="dml":
            i = data.index(b"ix00")
            data[i+32:i+40] = bytes([255])*8
        path.write_bytes(data)
        check()
        data = data[:pos]
        struct.pack_into("<I",data,4,len(data)-8)
        path.write_bytes(data)
        check()
        data[4:8] = bytes([255])*4
        path.write_bytes(data)
        run(BIN,"read",path,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
