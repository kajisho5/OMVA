import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
packet = subprocess.check_output(["cargo","run","--quiet","--example","vp8_encoder"],cwd=root)
tag = int.from_bytes(packet[:3],"little")
assert tag & 31 == 16
assert packet[3:10]==bytes.fromhex("9d012a21001100")
split = 10+(tag>>5)
assert 10 < split < len(packet)

# Independently locate the emitted fraction in each successive subinterval.
bits = iter(int(b) for byte in packet[split:] for b in f"{byte:08b}")
point = sum(next(bits)<<(7-i) for i in range(8))
span = 255
def check(bit,prob=128):
    global point,span
    bound = 1+(span-1)*prob//256
    assert (point>=bound)==bit
    if bit:
        point -= bound
        span -= bound
    else:
        span = bound
    while span<128:
        span *= 2
        point = 2*point+next(bits)

# First Y block is zero against (127+129)/2. Its DC magnitude is
# 256 (category 6, offset 189), followed by negative sign and EOB.
for _ in range(7):
    check(1)
for bit,p in zip(f"{189:011b}",[254,254,243,230,196,177,153,140,133,130,129]):
    check(int(bit),p)
check(1)
check(0)
print("PASS: raw key-frame fields and first residual")
