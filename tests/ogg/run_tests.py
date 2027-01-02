"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "ogg"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    src,out = folder/"source.ogg",folder/"result.ogg"
    pcm = struct.pack("<4h",0,8000,0,-8000)*2400
    raw = folder/"source.pcm"
    raw.write_bytes(pcm)
    for encoder,kind in [("libopus",b"Opus"),("libvorbis",b"Vorbis"),("flac",b"Flac")]:
        run("ffmpeg","-v","error","-y","-f","s16le","-ar",48000,"-ac",1,"-i",raw,"-c:a",encoder,src)
        assert run(BIN,src,out).split()[0]==kind
        def decode(path):
            return run("ffmpeg","-v","error","-xerror","-i",path,"-f","s16le","pipe:1")
        original = decode(src)
        assert original and decode(out)==original
        if kind==b"Flac":
            assert original==pcm
        page = bytearray(out.read_bytes())
        assert page[:6]==b"OggS\0\x02" and page[14:18]==struct.pack("<I",42)
        page[-1] ^= 1
        src.write_bytes(page)
        run(BIN,src,out,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
