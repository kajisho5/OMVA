"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "pcm_files"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    raw,media,back = (folder/n for n in ("raw","media","back"))
    for container,formats in {
        "aiff":"s8be s16be s24be s32be",
        "aifc":"s16le s16be f32be f64be",
        "au":"s8be s16be s24be s32be f32be f64be",
        "caf":"s16le s16be s24be s32le f32le f64be",
        "rf64":"u8le s16le s24le s32le f32le f64le",
        "bw64":"u8le s16le s24le s32le f32le f64le",
    }.items():
        for fmt in formats.split():
            depth = int(fmt[1:-2])
            floating = fmt[0]=="f"
            codec = fmt[:2] if depth==8 else fmt
            if floating:
                endian = "<" if fmt.endswith("le") else ">"
                samples = struct.pack(endian+("3f" if depth==32 else "3d"),-0.5,0,0.5)
            else:
                samples = bytes(range(3*depth//8))
            raw.write_bytes(samples*64)
            run(BIN,raw,media,container,fmt,44100,2)
            info = run(BIN,media,back,"read")
            assert info.split()[:3]==[b"44100",b"2",str(depth).encode()]
            assert back.read_bytes()==raw.read_bytes()
            decoded = run("ffmpeg","-v","error","-xerror","-i",media,"-map","0:a:0","-f",codec,"pipe:1")
            assert decoded==raw.read_bytes(),(container,fmt,len(decoded))
            media.write_bytes(media.read_bytes()[:-1])
            run(BIN,media,back,"read",ok=False)
    run(BIN,raw,media,"au","u8be",44100,1,ok=False)
    for container in ("aiff","aifc","rf64","bw64"):
        wave = container.endswith("64")
        order = "little" if wave else "big"
        for bits in (1,4,8,12,16,20,24,28,32,64):
            if bits==64 and not wave:
                continue
            width = (bits+7)//8
            prefix = "u" if wave and bits<=8 else "s"
            endian = "le" if wave else "be"
            vector = [0,-1,1,4,2**(bits-1),-2]
            samples = b"".join(((v%(1<<bits))<<(width*8-bits)).to_bytes(width,order) for v in vector)
            raw.write_bytes(samples*100)
            fmt = f"{prefix}{bits}{endian}"
            run(BIN,raw,media,container,fmt,44100,6)
            assert run(BIN,media,back,"read").split()[:3]==[b"44100",b"6",str(bits).encode()]
            assert back.read_bytes()==raw.read_bytes()
            # There is no s64le raw muxer in the pinned build.
            codec = f"{prefix}{width*8}"+(endian if width>1 else "")
            output = ["-c:a","copy","-f","data"] if bits==64 else ["-f",codec]
            decoded = run("ffmpeg","-v","error","-xerror","-i",media,"-map","0:a:0",*output,"pipe:1")
            assert decoded==raw.read_bytes(),(container,fmt,len(decoded))
            if bits%8:
                broken = bytearray(samples)
                broken[0 if wave else width-1] |= 1
                raw.write_bytes(broken)
                run(BIN,raw,media,container,fmt,44100,6,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
