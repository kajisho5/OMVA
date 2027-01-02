"""Survey the CLI surface. An observation requires review against each contract."""
import concurrent.futures
import json
import math
from pathlib import Path
import subprocess
import sys
import tempfile
import wave

import numpy as np
from generate import recipe

BIN = Path(__file__).resolve().parents[2]/'target/release'


def ff(path,*args):
    p = subprocess.run(['ffmpeg','-v','error','-threads','1','-filter_threads','1','-i',path,
                        *args,'-'],capture_output=True,timeout=30)
    if p.returncode or p.stderr:
        raise ValueError(p.stderr[:140])
    return p.stdout


def video(path):
    return ff(path,'-map','0:v:0','-fps_mode','passthrough','-enc_time_base','demux','-pix_fmt','gray','-f','rawvideo')


def audio(path):
    return ff(path,'-map','0:a:0','-f','s16le')


def probe(path):
    args = ['ffprobe','-v','error','-show_entries',
            'stream=codec_type,width,height,start_time:packet=stream_index,pts_time,flags',
            '-of','json',path]
    return json.loads(subprocess.check_output(args,timeout=30))


def sample(i,folder,work):
    ext,v,a,w,h,hz,ticks,delay,angle,multi,sub = recipe(i)
    source = folder/f'{i}.{ext}'
    results = {}
    alerts = []
    def check(ok,label):
        if not ok:
            alerts.append(label)

    def cli(name,*args):
        p = subprocess.run([BIN/name,*args],capture_output=True,timeout=30)
        if p.returncode:
            results[name]=json.loads(p.stderr)['error']['code']
            return
        results[name]='ok'
        return json.loads(p.stdout)

    times = [k/hz for k in ticks]
    W,H = (w,h) if angle%180==0 else (h,w)
    info=probe(source)
    streams=info['streams']
    packets=[p for p in info['packets'] if p['stream_index']==0]
    pts=sorted(float(p['pts_time']) for p in packets if 'pts_time' in p)
    keys=sorted(float(p['pts_time']) for p in packets if 'K' in p['flags'] and 'pts_time' in p)
    raw=video(source)
    snd=audio(source)
    ref=np.frombuffer(raw,np.uint8).reshape(-1,H,W)
    check(len(ref)==len(times),'source.frames')
    check(len(pts)==len(times) and np.allclose(pts,times,atol=0.001),'source.pts')
    for name in ['probe','analyze']:
        j=cli(name,source)
        if not j:
            continue
        r=j if name=='probe' else j['info']
        check(len(r['streams'])==len(streams),name+'.streams')
        t=r['streams'][0]
        check((t.get('width'),t.get('height'))==(w,h),name+'.coded')
        check((t.get('display_width',w),t.get('display_height',h))==(W,H),name+'.display')
        if name=='analyze' and j['keyframes']['status']=='ok' and pts==times:
            check(j['keyframes']['tracks'][0]['times']==keys,'analyze.keyframes')
    j=cli('faults',source,'--min-duration','0.06')
    if j:
        check(len(j['faults'])==j['summary']['fault_count'],'faults.count')
        if a.startswith('pcm') or a=='flac':
            check(any(x['kind']=='silence' and x['track_index']==1 and abs(x['duration']-0.1)<0.001
                      for x in j['faults']) or bool(j['not_examined']),'faults.silence')
    j=cli('black',source,'--min-duration','0.01')
    if j:
        check(j['input']['frames']==len(ref),'black.frames')
        check(j['summary']['black_frames']==2,'black.count')
        if pts==times:
            check(j['segments'] and j['segments'][0]['end']==times[2],'black.end')
    k=2+i%(len(times)-2)
    out=work/'frame.png'
    j=cli('frame',source,'--time',f'{times[k]+0.25/hz:.6f}','--output',out)
    if j:
        check((j['frame']['width'],j['frame']['height'])==(W,H),'frame.size')
        if pts==times:
            check(j['frame']['actual_time']==times[k],'frame.time')
        if k<len(ref):
            image=np.frombuffer(video(out),np.uint8)
            check(image.size==w*h and abs(image.astype(int)-ref[k].ravel()).max()<=2,'frame.pixels')

    wav=work/'audio.wav'
    j=cli('decode',source,'--output',wav)
    if j:
        with wave.open(str(wav)) as f:
            samples=f.readframes(f.getnframes())
        check(len(samples)==2*j['decode']['samples_per_channel'],'decode.count')
        if a=='flac' or a.startswith('pcm'):
            check(samples==snd,'decode.lossless')
        elif a=='aac':
            n=min(len(samples),len(snd))//2
            err=np.frombuffer(samples,'<i2',n).astype(float)-np.frombuffer(snd,'<i2',n)
            check(np.mean(err**2)<100**2,'decode.aac')
    else:
        samples=snd
        wav=work/'source.wav'
        with wave.open(str(wav),'w') as f:
            f.setparams((1,2,48000,0,'NONE',''))
            f.writeframes(samples)
    x=abs(np.frombuffer(samples,'<i2').astype(int))
    j=cli('silence',wav,'--min-duration','0.01')
    if j:
        runs=np.flatnonzero(np.diff(np.r_[False,x<=32,False])).reshape(-1,2)
        check([(s['start_sample'],s['end_sample']) for s in j['segments']]==
              [(l,r) for l,r in runs if r-l>=480],'silence.ranges')
    j=cli('loudness',wav)
    if j:
        check(j['input']['samples']==len(x),'loudness.length')
        check(abs(j['measurement']['sample_peak_dbfs']-20*math.log10(max(x.max(),1)/32768))<0.011,'loudness.peak')
    job=work/'job'
    j=cli('share','plan',source,'--job',job)
    if j:
        check(abs(j['duration']-len(samples)/96000)<0.001,'share.duration')
        files=sorted((job/'sounds').glob('*.wav'))
        if len(files)==1:
            with wave.open(str(files[0])) as f:
                check(f.readframes(f.getnframes())==samples,'share.samples')

    for name,args in [('extract',['--track','1']),('remux',[]),('cut',['--start',str(times[2])]),
                      ('join',[source]),('convert',['--qp','12'])]:
        dest=work/(name+('.m4a' if name=='extract' else '.mp4'))
        j=cli(name,source,*args,'--output',dest)
        if not j:
            continue
        try:
            if name in ('extract','remux'):
                check(audio(dest)==snd,name+'.audio')
            if name=='extract':
                continue
            pv=video(dest)
            if name=='convert':
                delta=np.frombuffer(pv,np.uint8).astype(float)
                check(delta.size==ref.size and np.mean((delta-ref.ravel())**2)<9,'convert.pixels')
            elif name=='cut':
                check(pv==ref[2:].tobytes(),'cut.pixels')
            else:
                check(pv==raw*(2 if name=='join' else 1),name+'.pixels')
            if name in ('convert','remux') and pts==times:
                t=probe(dest)
                destpts=sorted(float(p['pts_time']) for p in t['packets'] if p['stream_index']==0)
                check(len(destpts)==len(pts) and np.allclose(destpts,pts,atol=0.001),name+'.pts')
        except (ValueError,KeyError):
            alerts.append(name+'.reader')
    damage=work/('short.'+ext)
    b=source.read_bytes()
    damage.write_bytes(b[:1+(i*4919)%(len(b)-1)])
    p=subprocess.run([BIN/'probe',damage],capture_output=True,timeout=15)
    check(p.returncode in (0,1,2) and b'panicked' not in p.stderr,'damaged.crash')
    results['short']=p.returncode
    return [i,results,alerts]


def one(i):
    try:
        with tempfile.TemporaryDirectory() as tmp:
            row=sample(i,Path(sys.argv[1]),Path(tmp))
    except Exception as e:
        row=[i,{},['driver '+repr(e)]]
    print(json.dumps(row),flush=True)


if __name__=='__main__':
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        list(pool.map(one,range(int(sys.argv[2]))))
