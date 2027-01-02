"""Offline checks. Use vectors.py separately with the RFC 8251 files."""
import random
import subprocess
import tempfile
from pathlib import Path

subprocess.run(['cargo','test','--lib','opus::'],check=True)
subprocess.run(['cargo','build','--release','--example','opus_decode'],check=True)
subprocess.run(['cargo','build','--release','--lib'],check=True)
subprocess.run(['rustc','--edition=2021','-C','overflow-checks=yes','tests/opus-full/damage.rs','--extern','omva=target/release/libomva.rlib','-o','target/opus-damage'],check=True)
subprocess.run(['target/opus-damage'],check=True,timeout=30)
exe = Path('target/release/examples/opus_decode')
with tempfile.TemporaryDirectory() as root:
    tmp = Path(root)
    rng = random.Random(8251)
    for i in range(2048):
        packet = bytes([rng.randrange(64)*4+3,rng.choice([0,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63])])+rng.randbytes(i%256)
        src = tmp/'p'
        src.write_bytes(len(packet).to_bytes(4,'big')+packet)
        r = subprocess.run([exe,'--packets',src,tmp/str(i)],capture_output=True,timeout=5)
        assert r.returncode==1 and b'frame count' in r.stderr and (tmp/str(i)).stat().st_size==0
