"""Build isolated copies of the subtitle modules with one fault per executable."""
from pathlib import Path
import shutil
import tempfile
import subprocess as sp
from run_tests import root, independent

faults = [
    ("script.rs", "ms<x.end", "ms<=x.end"),
    ("script.rs", "t/dur", "t/(2.*dur)"),
    ("script.rs", "let d=number(v)?*10.", "let d=number(v)?*5."),
    ("canvas.rs", "cz*u+sz*v,cz*v-sz*u", "cz*u-sz*v,cz*v+sz*u"),
    ("canvas.rs", "line.fade).round()", "line.fade*0.5).round()"),
    ("canvas.rs", "r[2]-r[0],r[3]-r[1]", "r[2]-r[0]+1.,r[3]-r[1]"),
    ("canvas.rs", "dx.round() as i32", "0_i32"),
]


def main():
    sp.run(["cargo","build","--lib","--quiet"],cwd=root,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        d=Path(tmp)
        shutil.copytree(root/"src/subtitle_render", d/"subtitle_render")
        shutil.copyfile(root/"src/subtitle_render.rs",d/"subtitle_render.rs")
        cli=(root/"examples/full_subtitles.rs").read_text().replace("use omva::{subtitle_render::Script,text_shaping::Face};",
            """use omva::{font,math,unsupported,PErr,R,text_shaping};
fn corrupt(code:&str,msg:&str)->PErr { PErr::new("corrupt_file",code,msg) }
mod subtitle_render;
use subtitle_render::Script;
use text_shaping::Face;""")
        (d/"main.rs").write_text(cli)
        for index, (file,old,new) in enumerate([("script.rs","","")]+faults):
            target=d/"subtitle_render"/file
            source=target.read_text()
            assert old in source
            target.write_text(source.replace(old,new,1))
            program=d/"exercise"
            sp.run(["rustc","--edition=2021","-Adead_code","--extern",
                    "omva="+str(root/"target/debug/libomva.rlib"),str(d/"main.rs"),"-o",program],check=True)
            target.write_text(source)
            try:
                independent(d,program)
            except AssertionError:
                if index==0:
                    raise
                print("Caught",file,old)
            else:
                assert index==0, ("mutant survived",file,old)
        print("PASS clean control and",len(faults),"detected mutations")

if __name__=="__main__":
    main()
