"""Check elementary timestamps and round trips against generated signals."""
from fractions import Fraction as F
from pathlib import Path
from struct import pack, pack_into, unpack_from
import json
import subprocess
import sys
import tempfile

ROOT=Path(__file__).resolve().parents[2]
if len(sys.argv)<2:
    subprocess.run(['cargo','build','--release','--quiet','--example','elementary'],cwd=ROOT,check=True)
exe=Path(sys.argv[1]).resolve() if len(sys.argv)>1 else ROOT/'target/release/examples/elementary'
def run(*args):
    p=subprocess.run(args,capture_output=True,timeout=60)
    assert p.returncode==0,(args,p.stderr[-800:])
    return p.stdout

def ff(*args):
    return run('ffmpeg','-hide_banner','-v','error','-xerror',*args)

def unpack(data):
    scale,tick,n=unpack_from('<III',data,16)
    q=F(tick,scale)
    at=32
    pts=[]
    for _ in range(n):
        length,t=unpack_from('<IQ',data,at)
        pts.append(t*q)
        at+=length+12
    assert at==len(data)
    return pts

def compare(expected,actual):
    assert expected==actual,(expected,actual)

def plant(pts):
    for bad in [pts[:-1],pts[::-1],pts[1:]+pts[:1],[p-pts[0] for p in pts],
                [p*1000/1001 for p in pts],pts[:1]+pts[:1]+pts[2:]]:
        try:
            compare(pts,bad)
        except AssertionError:
            continue
        raise AssertionError('missed timing change')

def corrupt(d,data):
    batch=d/'bad'
    with batch.open('wb') as out:
        for i in range(2048):
            bad=bytearray(data)
            pack_into('<I',bad,32,0xffffffff-i)
            out.write(pack('<I',len(bad))+bad)
    assert int(run(exe,'reject','ivf-vp8',batch))==2048
    print('2048 invalid record lengths refused')

def test(d,fmt,enc,mux,opts,rate=None):
    src=d/'in'
    movie=d/'movie'
    dst=d/'out'
    audio=rate is not None
    if audio:
        ff('-f','lavfi','-i',f'sine=frequency=809:sample_rate={rate}:duration=0.37',
           '-ac','2','-c:a',enc,*opts,'-f',mux,src)
    else:
        ff('-f','lavfi','-i','testsrc2=s=128x96:r=25','-frames:v','13','-c:v',enc,
           '-threads','1',*opts,'-f',mux,src)
    ivf=mux=='ivf'
    if ivf:
        data=bytearray(src.read_bytes())
        pack_into('<III',data,16,30000,1001,13)
        at=32
        for t in (3,4,6,9,10,14,17,18,22,23,25,26,30):
            pack_into('<Q',data,at+4,t)
            at+=12+unpack_from('<I',data,at)[0]
        pts=unpack(data)
        if fmt=='ivf-vp8':
            plant(pts)
            corrupt(d,data)
        src.write_bytes(data)
    run(exe,'read',fmt,src,movie,*(() if audio or ivf else ('25/1',)))
    head,*rows=run(exe,'inspect',movie).decode().splitlines()
    scale=int(head.split()[3])
    rows=[list(map(int,s.split())) for s in rows]
    if audio:
        size=dict(adts=1024,ac3=1536,eac3=1536,mp3=1152)[fmt]
        compare([F(size,rate)]*len(rows),[F(s[2],scale) for s in rows])
    else:
        if not ivf:
            pts=[F(i,25) for i in range(13)]
        actual=sorted(F(s[1],scale) for s in rows)
        compare([p-pts[0] for p in pts],[p-actual[0] for p in actual])
        gaps=[b-a for a,b in zip(pts,pts[1:])]
        compare(gaps+gaps[-1:],[F(s[2],scale) for s in rows])
        if fmt in ('h264','hevc','vvc','mpeg1','mpeg2'):
            frames=json.loads(run('ffprobe','-v','error','-show_frames',
                                  '-show_entries','frame=pkt_pos','-of','json',src))['frames']
            locations=[int(f['pkt_pos']) for f in frames]
            assert len(set(locations))==13
            decode_order=sorted(range(13),key=locations.__getitem__)
            compare([pts[i] for i in decode_order],[F(s[1],scale)-actual[0] for s in rows])
    run(exe,'write',fmt,movie,dst)
    if ivf:
        compare(pts,unpack(dst.read_bytes()))
    if audio:
        assert src.read_bytes()==dst.read_bytes()
    else:
        def decode(f):
            return ff('-threads','1','-f',mux if not mux.startswith('mpeg') else 'mpegvideo',
                      '-i',f,'-fps_mode','passthrough','-pix_fmt','yuv420p','-f','rawvideo','-')
        before=decode(src)
        assert len(before)==13*128*96*3//2 and before==decode(dst)
    print(fmt,rate,len(rows),'OK',flush=True)

cases=[
    ('ivf-vp8','libvpx','ivf',[]),
    ('ivf-vp9','libvpx-vp9','ivf',['-lag-in-frames','0']),
    ('ivf-av1','libaom-av1','ivf',['-cpu-used','8','-lag-in-frames','0']),
    ('obu','libaom-av1','obu',['-cpu-used','8']),
    ('h264','libx264','h264',['-bf','3']),
    ('hevc','libx265','hevc',['-x265-params','pools=none:bframes=3']),
    ('vvc','libvvenc','vvc',['-preset','faster']),
    ('mpeg1','mpeg1video','mpeg1video',['-bf','2']),
    ('mpeg2','mpeg2video','mpeg2video',['-bf','2'])]
for rate in [32000,44100,48000]:
    for fmt,enc in [('adts','aac'),('mp3','libmp3lame'),('ac3','ac3'),('eac3','eac3')]:
        cases.append((fmt,enc,fmt,['-write_xing','0','-id3v2_version','0'] if fmt=='mp3' else [],rate))
errors=[]
for case in cases:
    with tempfile.TemporaryDirectory() as tmp:
        try:
            test(Path(tmp),*case)
        except Exception as error:
            print(case,'ERROR',repr(error),flush=True)
            errors.append(case[0])
assert not errors,errors
