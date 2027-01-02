"""Explicit second-track selection. Check subtitle payloads on remux."""
import concurrent.futures
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import wave

import numpy as np
from generate import recipe
from survey import BIN,ff,probe


def check(i):
    ext,_,a,*_,multi,sub=recipe(i)
    if not (multi or sub):
        return
    src=Path(sys.argv[1])/f'{i}.{ext}'
    with tempfile.TemporaryDirectory() as tmp:
        dest=Path(tmp)/'remux.mp4'
        subprocess.check_output([BIN/'remux',src,'--output',dest],timeout=20)
        obs=[]
        if multi:
            wavefile=Path(tmp)/'second.wav'
            report=json.loads(subprocess.check_output(
                [BIN/'decode',src,'--track','2','--output',wavefile],timeout=20))
            if report['decode']['selected_stream_index']!=2:
                obs.append('index')
            with wave.open(str(wavefile)) as f:
                samples=f.readframes(f.getnframes())
                width=f.getsampwidth()
            snd=ff(src,'-map','0:a:1','-f',f's{width*8}le')
            if a in ('pcm_s16le','flac'):
                if snd!=samples:
                    obs.append('second')
            else:
                assert width==2
                n=min(len(samples),len(snd))//2
                error=np.frombuffer(samples,'<i2',n).astype(float)-np.frombuffer(snd,'<i2',n)
                if np.mean(error**2)>100**2:
                    obs.append('second')
        if sub:
            records=probe(dest)
            if not any(s['codec_type']=='subtitle' for s in records['streams']):
                obs.append('missing subtitle')
            else:
                try:
                    left,right=[ff(p,'-map','0:s:0','-f','srt') for p in (src,dest)]
                    # Timed text introduces a default font wrapper on SRT export.
                    plain=lambda text: re.sub(b'</?font[^>]*>',b'',text)
                    if plain(left)!=plain(right):
                        obs.append('subtitle timing or text')
                except ValueError:
                    obs.append('subtitle reader')
        print(i,ext,multi,sub,obs,flush=True)


if __name__=='__main__':
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        list(pool.map(check,range(int(sys.argv[2]))))
