import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
subprocess.run(["cargo","run","--quiet","--example","filter_geometry"],cwd=root,check=True)
