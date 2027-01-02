"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "subtitles_text"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    src,out = folder/"input",folder/"output"
    for fmt,data in {
        "ass":r"""[V4+ Styles]
Style: Base,Mono,18,&H0000FF00
[Events]
Dialogue: 0,0:00:00.00,0:00:01.00,Base,,0,0,0,,{\pos(4,6)\c&HFF0000&\i1}alpha""",
        "ssa":"[Events]\nDialogue: Marked=0,0:00:01.23,0:00:02.00,Base,,1,2,3,,alpha",
        "ttml":'<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="1s" end="00:00:02.000"><span>alpha</span></p></div></body></tt>',
        "scc":"Scenarist_SCC V1.0\n\n00:00:00:00\t9420 9420 c1c2 942f 942f",
        "sub":"{0}{24}{y:i}alpha|beta",
        "lrc":"[00:01.00]alpha",
        "smi":"<SAMI><BODY><SYNC Start=0><P Class=X>alpha<SYNC Start=10><P>&nbsp;</BODY></SAMI>",
    }.items():
        src.write_bytes((data+"\n").replace("\n","\r\n").encode())
        run(BIN,fmt,src,out)
        assert out.read_bytes()==src.read_bytes()
        before,after = ("c1c2","c2c1") if fmt=="scc" else ("alpha","γ")
        run(BIN,fmt,src,out,before,after)
        assert out.read_bytes()==src.read_bytes().replace(before.encode(),after.encode())
    src.write_bytes(b"{20}{1}text")
    run(BIN,"sub",src,out,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
