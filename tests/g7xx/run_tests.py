"""Mono telephony codewords and independent FFmpeg reconstructions."""
import array
import math
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg","-v","error","-nostdin","-xerror","-y"]


def run(*args):
    return subprocess.check_output(args,timeout=30)


def verify(folder):
    raw, coded, decoded = folder/"input", folder/"codes", folder/"decoded"
    rng = random.Random(726)
    for law in ["alaw","mulaw"]:
        coded.write_bytes(bytes(range(256)))
        run(BIN/"g7xx_decode",coded,decoded,law)
        assert decoded.read_bytes() == run(*FF,"-f",law,"-i",coded,"-f","s16le","-")
    for name in ["alaw","mulaw","g722-6","g722-7","g722-8","g726-2","g726-3","g726-4","g726-5"]:
        fmt = name.split("-")[0]
        bits = int(name[-1]) if "-" in name else 8
        rate = 16000 if fmt == "g722" else 8000
        read = ["-f",fmt]
        if fmt == "g722":
            read += ["-bits_per_codeword",str(bits)]
        if fmt == "g726":
            read += ["-code_size",str(bits)]
        # Multiples of 8160 give whole 1020-byte FFmpeg G.726 packets at every rate.
        for kind in range(3):
            values = ([0]*8160 if kind == 0 else
                      [int(11000*math.sin(0.15*i)) for i in range(8160)] if kind == 1 else
                      [rng.randrange(-20000,20000) for _ in range(8160)])
            pcm = array.array("h",values)
            raw.write_bytes(pcm.tobytes())
            run(BIN/"g7xx_encode",raw,coded,name)
            size = 4080 if fmt == "g722" else 8160*bits//8
            assert coded.stat().st_size == size
            run(BIN/"g7xx_decode",coded,decoded,name)
            ours = decoded.read_bytes()
            other = run(*FF,*read,"-i",coded,"-f","s16le","-")
            assert len(ours) == len(other) == 16320
            if fmt != "g726" or kind == 0:
                assert ours == other,(name,kind)
            elif kind == 1:
                # Check tone fidelity against the input. Also measure the
                # known divergence of FFmpeg 9.1 at 40 kbit/s separately.
                energy = sum(x*x for x in values[512:])
                for data in (ours,other):
                    output = array.array("h",data)
                    error = sum((x-y)**2 for x,y in zip(values[512:],output[512:]))
                    if data is ours:
                        assert error * 1000 < energy, (name,error)
                    elif bits < 5:
                        assert error * 250 < energy, (name,error)
                    else:
                        print("G.726 40 kbit/s to FFmpeg tone SNR (dB)",10*math.log10(energy/error))
                        assert error == 125121378723, "Review changed FFmpeg 9.1 interoperability"
            opts = ["-b:a",str(8000*bits)] if fmt == "g726" else []
            reference = run(*FF,"-f","s16le","-ar",str(rate),"-i",raw,*opts,"-f",fmt,"-")
            if fmt == "g722":
                mask = (255 << (8-bits)) & 255
                assert bytes(x & mask for x in reference) == coded.read_bytes()
            if fmt == "g726" and kind == 0:
                assert reference == coded.read_bytes()
            coded.write_bytes(reference)
            run(BIN/"g7xx_decode",coded,decoded,name)
            assert decoded.stat().st_size == 16320
    print("All G.711 octets and 27 telephony stream cases passed")


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example","g7xx_decode",
                    "--example","g7xx_encode"],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
