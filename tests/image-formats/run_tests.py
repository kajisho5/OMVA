"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "image_formats"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    src,out = folder/"rgb",folder/"back"
    for fmt in "bmp tga tiff pbm pgm ppm pam pfm qoi hdr dpx".split():
        path = folder/("test."+fmt)
        data = bytes(255*(i%2) for i in range(15) for _ in range(3)) if fmt in ("pbm","pgm") else bytes([255,0,0,0,255,0,0,0,255])*5
        src.write_bytes(data)
        run(BIN,fmt,"write",src,path)
        run(BIN,fmt,"read",path,out)
        assert out.read_bytes()==data,fmt
        assert run("ffmpeg","-v","error","-i",path,"-pix_fmt","rgb24","-f","rawvideo","-")==data,fmt
        path.write_bytes(path.read_bytes()[:-1])
        run(BIN,fmt,"read",path,out,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
