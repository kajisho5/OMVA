import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
for mode in ([],["fields"]):
    for rate in ([],["fixed"]):
        b = subprocess.check_output(["cargo","run","--quiet","--example","mpeg2_encoder","--",*mode,*rate],cwd=root)
        assert b[:8] == bytes.fromhex("000001b302002013")
        assert b[12:17] == bytes.fromhex("000001b518")
        assert b[17] == (0x54 if mode else 0x5c)
        assert b[-4:] == bytes.fromhex("000001b7")
        pics = [i for i in range(len(b)-4) if b[i:i+4]==bytes.fromhex("00000100")]
        types = [(b[i+5]>>3)&7 for i in pics]
        times = [int.from_bytes(b[i+4:i+6],"big")>>6 for i in pics]
        assert types == [1,2,3,3,2] and times == [0,3,1,2,4]
        if not rate and not mode:
            ramp = subprocess.check_output(["cargo","run","--quiet","--example","mpeg2_encoder","--","ramp"],cwd=root)
            assert len(ramp)>len(b)
        if rate:
            assert pics == [22+10000*i for i in range(5)]
        else:
            assert len(b)<10000
print("PASS: 422 headers, temporal order, field flags and rate budgets")
