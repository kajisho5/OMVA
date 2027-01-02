"""Run in an empty temporary directory. Pass codec, decoder, encoder and one or more QPs."""
import json
from pathlib import Path
import re
import subprocess
import sys
import random

codec,decoder,encoder,*qs=sys.argv[1:]
hevc = codec=='hevc'
ext = '.hevc' if hevc else '.ivf'
w,h=256,144
n=16
raw=['-f','rawvideo','-pixel_format','yuv420p','-video_size',f'{w}x{h}','-framerate','25']
def run(*args):
    x=subprocess.run(args,capture_output=True,timeout=90)
    assert x.returncode==0,(args,x.stderr[-500:])
    return x.stderr.decode(errors='replace')
def ff(*args):
    return run('ffmpeg','-hide_banner','-nostdin','-threads','1',*args)

def source(scene):
    path=Path(scene+'.yuv')
    if path.exists():return path
    rng=random.Random(812)
    with path.open('wb') as f:
        for t in range(n):
            def pixel(x,y):
                if scene=='quiet':return 32+x//3+y//4+t
                if scene=='screen':
                    a,b=(x+7*t)%39,y%24
                    return 230 if (a<3 or 16<=a<20 or 4<=b<=6) and a<24 and b<19 else 24
                if scene=='grain':return 64+x//3+rng.randint(-18,18)
                if scene=='cuts':return 32+((x*(t//4+1)+y*(1+t//4))%176)
                if (x-32-8*t)**2+(y-72)**2<600:return 160+70*(y//3%2)
                return 24+((x+t*3)//3*17+(y+t)//5*11)%128
            f.write(bytes(pixel(x,y) for y in range(h) for x in range(w)))
            for c in (0,1):
                f.write(bytes(96+((x+2*c*y+(t*3 if scene=='motion' else 0))//8)%60 for y in range(h//2) for x in range(w//2)))
    return path

def score(scene,ref,q):
    name = scene+'-'+('ref' if q=='ref' else Path(encoder).name+'-'+q)
    bit=Path(name+ext)
    if q=='ref':
        options = ['-c:v','libx265','-preset','medium','-crf','28','-x265-params','pools=1:frame-threads=1'] if hevc else ['-c:v','libsvtav1','-preset','8','-crf','35','-svtav1-params','lp=2']
        ff(*raw,'-i',ref,*options,bit)
    else:
        run(encoder,str(w),str(h),'8','1',ref,bit,'--temporal' if q.startswith('t') else '--screen' if q.startswith('s') else '--qp',q.lstrip('ts'))
    decoded=Path(name+'.yuv')
    ff('-i',bit,'-pix_fmt','yuv420p','-f','rawvideo',decoded)
    assert decoded.stat().st_size==w*h*n*3//2
    if q!='ref':
        own=Path(name+'-own.yuv')
        run(decoder,bit,own)
        assert own.read_bytes()==decoded.read_bytes(),name
    log=ff(*raw,'-i',decoded,*raw,'-i',ref,'-filter_complex',
        '[0:v]split[a][b];[1:v]split[x][y];[a][x]ssim;[b][y]libvmaf=n_threads=1','-f','null','-')
    ssim=float(re.search(r'All:([0-9.]+)',log).group(1))
    vmaf=float(re.search(r'VMAF score: ([0-9.]+)',log).group(1))
    print(name,bit.stat().st_size,ssim,vmaf,flush=True)

for scene in ['motion','screen','quiet','cuts','grain']:
    ref=source(scene)
    for q in qs:
        score(scene,ref,q)
