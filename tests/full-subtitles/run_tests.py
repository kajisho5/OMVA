"""Acceptance for file subtitles. Linux reference fonts and the pinned media binary."""
import os
from pathlib import Path
import shutil
import subprocess as sp
import tempfile

root = Path(__file__).resolve().parents[2]
font = Path(os.environ.get("SUBTITLE_FONT", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"))
cached = Path(os.environ.get("OMVA_VERIFY_CACHE", Path.home()/".cache/omva-verify"))/"media/bin/ffmpeg"
ff = str(cached) if cached.exists() else "ffmpeg"
w, h = 640, 360
def source(text,style="DejaVu Sans",size=40):
 return f"""[Script Info]
ScriptType: v4.00+
PlayResX: {w}
PlayResY: {h}
ScaledBorderAndShadow: yes
Kerning: yes
[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,{style},{size},&H00FFFFFF,&H0000FFFF,&H000000FF,&H00000000,0,0,0,0,100,100,0,0,1,0,0,2,20,20,20,1
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,{text}
"""
def bounds(p,t=16):
 a=[i for i,x in enumerate(p[3::4]) if x>=t]
 if a:return min(i%w for i in a),a[0]//w,max(i%w for i in a),a[-1]//w
cases = [
    'Test',
    'office',
    'AVATAR',
    'Hello\\NWorld',
    'שלום',
    'سلام',
    '{\\pos(300,190)}Jump',
    '{\\an7\\pos(100,100)}Hg',
    '{\\bord3\\shad4}Shadow',
    '{\\blur2}Blur',
    '{\\frz30}Orbit',
    '{\\frx30}Tilt',
    '{\\fry30}Turn',
    '{\\move(120,240,430,180)}Moving',
    '{\\t(0,2000,\\fs60)}Grow',
    '{\\fad(1500,300)}Fade',
    '{\\kf150}Sing',
    '{\\clip(300,300,350,350)}Clip',
    '{\\fscx150\\fscy125}Wide',
    '{\\fsp3}Space',
    '{\\fs60}Large',
    '{\\1c&HFF0000&}Color',
    '{\\an7\\pos(100,100)\\p1}m 0 0 b 30 90 80 10 120 30 l 0 0',
    '{\\an5\\pos(300,150)\\p1}m 0 0 l 120 0 120 80 0 80',
    '{\\an7\\pos(100,100)\\p1\\frx30}m 0 0 l 120 0 120 80 0 80',
    '{\\clip(m 270 310 l 340 310 340 330 270 330)}Mask',
    '{\\iclip(300,300,350,350)}Clip',
    '{\\bord2\\blur1}Soft',
    '{\\u1}Line',
    '{\\frz-15\\org(220,200)}Origin',
] + [r"{\an"+str(i)+"}Frame" for i in range(1, 10)]

def draw(directory, script, file=font, ms=1000, program=None):
    ass = directory/"case.ass"
    ass.write_text(script, encoding="utf-8")
    p = program or root/"target/debug/examples/full_subtitles"
    data = sp.check_output([str(p), str(ass), str(ms), str(w), str(h), str(file)], timeout=15)
    assert len(data) == w*h*4
    return data


def reference(directory):
    cmd = [ff, "-loglevel", "info", "-f", "lavfi", "-i",
           f"color=black@0:s={w}x{h},format=rgba,setpts=PTS+1/TB,ass=case.ass:alpha=1",
           "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]
    p = sp.run(cmd, cwd=directory, capture_output=True, check=True, timeout=30)
    selected = [line for line in p.stderr.splitlines() if b"fontselect:" in line and b" -> " in line]
    assert all(os.fsencode(font) in line for line in selected), selected
    assert len(p.stdout) == w*h*4
    return p.stdout, len(selected)


def independent(d, program=None):
    def render(text, ms=1000):
        return draw(d, source(text), ms=ms, program=program)
    box = r"{\an7\pos(100,100)\p1}m 0 0 l 120 0 120 80 0 80"
    assert bounds(render(box)) == (100,100,219,179)
    assert bounds(render(box, 2000)) is None
    assert bounds(render(box.replace(r"\pos(100,100)",r"\move(20,80,80,40)"))) == (50,60,169,139)
    assert bounds(render(box.replace(r"\p1",r"\t(0,2000,2,\fscx200)\p1"))) == (100,100,249,179)
    assert bounds(render(box.replace(r"\p1",r"\frz90\p1"))) == (100,0,179,99)
    assert bounds(render(box.replace(r"\p1",r"\clip(102,111,143,150)\p1"))) == (102,111,142,149)
    assert bounds(render(box.replace(r"\p1",r"\bord2\shad3\p1"))) == (98,98,224,184)
    assert render(box.replace(r"\p1",r"\fad(2000,0)\p1"))[4*(120*w+130)+3] == 128
    p = render(box.replace(r"\p1",r"\kf200\p1"))
    assert p[4*(110*w+112):4*(110*w+112)+4] == bytes([255]*4)
    assert p[4*(110*w+212):4*(110*w+212)+4] == bytes([255,255,0,255])
    red = box.replace(r"\p1",r"\c&H0000FF&\p1")
    layers = source(red).replace("Dialogue: 0", "Dialogue: 5")+source(box).split("\n")[-2]+"\n"
    p = draw(d,layers,program=program)
    assert p[4*(110*w+112):4*(110*w+112)+4] == bytes([255,0,0,255])
    spline = r"{\p1}m 0 0 s 0 50 100 50 100 0 p 60 0 c"
    assert bounds(render(spline))
    ssa = """[Script Info]
ScriptType: v4.00
PlayResX: 640
PlayResY: 360
[V4 Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding
Style: Default,DejaVu Sans,40,16777215,65535,0,0,0,0,1,0,0,5,20,20,20,0,1
[Events]
Format: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: Marked=0,0:00:00.00,0:00:02.00,Default,,0,0,0,,Frame
"""
    assert bounds(draw(d,ssa,program=program)) == (23,26,127,52)
    assert bounds(draw(d,ssa.replace("[V4 Styles]", "Kerning: yes\n[V4 Styles]"),program=program)) == bounds(render(r"{\an7}Frame"))


def additional_fonts(d):
    emoji = Path("/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf")
    jp = Path("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")
    if emoji.exists():
        p = draw(d, source("😀","Noto Color Emoji",60),emoji)
        assert len(set(zip(p[::4],p[1::4],p[2::4]))) > 20
    else:
        print("Noto Color Emoji not installed")
    if jp.exists():
        a,b,c,e = bounds(draw(d,source("縦書き。","@Noto Sans CJK JP",60),jp))
        assert e-b > 3*(c-a)
    else:
        print("Noto CJK not installed")
    var = os.environ.get("SUBTITLE_ROBOTO")
    if var:
        sums = [sum(draw(d,source("Weight","Roboto",60),var+"@wght="+str(weight))[3::4])
                for weight in [100,400,850]]
        assert sums[0]<sums[1]<sums[2], sums
        print("Variable weight alpha sums",sums)
    else:
        print("Set SUBTITLE_ROBOTO for the Roboto variable font check")


def main():
    assert b"n9.1-7-gb19b76de55" in sp.check_output([ff,"-version"])
    sp.run(["cargo","build","--quiet","--example","full_subtitles","--example","subtitle_damage"],
           cwd=root, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        d=Path(tmp)
        independent(d)
        additional_fonts(d)
        errors=[]
        exact=selected=0
        for text in cases:
            ours=draw(d,source(text))
            ref, fonts=reference(d)
            selected+=fonts
            a,b=bounds(ours),bounds(ref)
            assert a and b,(text,a,b)
            dist=max(abs(i-j) for i,j in zip(a,b))
            if dist>1:
                errors.append((text,a,b))
            exact+=int(dist==0)
            print(text, a, b, dist)
        assert selected>=30 and not errors, (selected,errors)
        print("PASS",len(cases),"ASS placements within one pixel,",exact,"identical boxes")
        (d/"case.ass").write_text(source(r"{\bord2\frz10}office AV"),encoding="utf-8")
        sp.run([root/"target/debug/examples/subtitle_damage",font,d/"case.ass"],check=True,timeout=120)

if __name__=="__main__":
    main()
