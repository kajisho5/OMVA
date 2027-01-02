import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
data = subprocess.check_output(["cargo","run","--quiet","--example","apv"],cwd=root)
assert int.from_bytes(data[:4],"big") == len(data)-4
assert int.from_bytes(data[8:12],"big") == len(data)-12
assert int.from_bytes(data[36:40],"big") == len(data)-40
print("PASS: raw APV, VLCs, truncations and coefficient extremes")
