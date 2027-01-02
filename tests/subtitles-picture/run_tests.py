"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "subtitles_picture"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    src,media,out = folder/"input",folder/"sub",folder/"pixels"
    mask = bytes([0,1,1,0,1,0,1,0])
    src.write_bytes(mask)
    for fmt in ("dvd","dvb"):
        run(BIN,fmt,"write",src,media)
        run(BIN,fmt,"read",media,out)
        assert out.read_bytes()==b"".join(bytes([255*i])*4 for i in mask)
        data = media.read_bytes()
        if fmt=="dvd":
            assert data[4:8]==bytes.fromhex("45545454")
        media.write_bytes(data[:-1])
        run(BIN,fmt,"read",media,out,ok=False)
    run(BIN,"pgs","read",src,out,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
