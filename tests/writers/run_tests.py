"""Small generated movies for the file writers. Compare encoded access units."""
from pathlib import Path
from fractions import Fraction
import json
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target/debug/examples'/('writers.exe' if os.name=='nt' else 'writers')


def run(*args):
    return subprocess.run(args,capture_output=True,check=True,timeout=90).stdout


def ff(*args):
    run('ffmpeg','-v','error','-y',*args)


def fixtures(d):
    video = 'testsrc2=s=160x128:r=25:d=0.32'
    audio = 'sine=frequency=997:sample_rate=48000:duration=0.32'
    for name,codec,options in [('h264','libx264',['-x264-params','b-adapt=0']),
                               ('hevc','libx265',['-x265-params','pools=1:frame-threads=1:b-adapt=0:log-level=error','-tag:v','hvc1'])]:
        ff('-f','lavfi','-i',video,'-c:v',codec,'-threads','1','-bf','2',*options,d/(name+'.mp4'))
    ff('-f','lavfi','-i',audio,'-ac','2','-c:a','aac','-frames:a','15',d/'raw.aac')
    ff('-f','lavfi','-i',audio,'-ac','2','-c:a','ac3','-frames:a','10',d/'raw.ac3')
    ff('-f','lavfi','-i',audio,'-ac','2','-c:a','pcm_s16le',d/'pcm.mov')
    for codec in ('aac','ac3'):
        ff('-i',d/('raw.'+codec),'-c','copy','-frames:a','15' if codec=='aac' else '10',d/(codec+'.mp4'))
    tracks = {}
    for v in ('','h264','hevc'):
        for a in ('','aac','ac3','pcm'):
            if not (v or a):
                continue
            ext = '.mov' if a=='pcm' else '.mp4'
            if v and a:
                path = d/(v+'-'+a+ext)
                ff('-i',d/(v+'.mp4'),'-i',d/(a+ext),'-map','0:v','-map','1:a','-c','copy',path)
            else:
                path = d/((v or a)+ext)
            tracks[v,a] = path
    return tracks


def inspect(path):
    data = json.loads(run('ffprobe','-v','error','-show_data','-show_entries',
        'stream=index,codec_type,codec_name,time_base:packet=stream_index,pts,dts,size,duration,data',
        '-of','json',path))
    result = {}
    for s in data['streams']:
        if s['codec_type']=='data':
            continue
        kind = s['codec_type']
        assert kind not in result
        tb = Fraction(s['time_base'])
        packets = []
        for p in data['packets']:
            if s['index']!=p['stream_index']:
                continue
            payload = bytes.fromhex(''.join(line.split(': ',1)[1][:39]
                                for line in p['data'].splitlines() if ': ' in line))
            assert len(payload)==int(p['size'])
            pts = tb*p['pts'] if 'pts' in p else None
            dts = tb*p['dts'] if 'dts' in p else None
            packets.append((pts,dts,payload))
        assert packets
        result[kind] = (s.get('codec_name'),tb,packets)
    return result


def nal_units(data,codec,annex):
    import re
    if annex:
        units = re.split(b'\\x00\\x00+\\x01',data)[1:]
    else:
        units = []
        while data:
            n = int.from_bytes(data[:4],'big')
            assert n and n<=len(data)-4
            units.append(data[4:4+n])
            data = data[4+n:]
    if codec=='h264':
        return [p for p in units if p[0]&31 not in (7,8,9)]
    return [p for p in units if p[0]>>1&63 not in (32,33,34,35)]


def decode(path,kind,hevc=False):
    fmt = ['-map','0:a:0','-c:a','pcm_s16le','-f','s16le'] if kind=='audio' else [
        '-map','0:v:0','-fps_mode','passthrough','-pix_fmt','yuv420p','-f','rawvideo']
    return run('ffmpeg','-v','error','-xerror','-threads','1',*(['-c:v','hevc'] if hevc else []),'-i',path,*fmt,'-')


def sound_index(dst,ps,codec):
    # ST 381-4 section 11. Read the actual position table for every
    # sound element. Check each coded frame at the resulting sample time.
    import struct
    b = dst.read_bytes()
    rows = b.rindex(bytes.fromhex('3f0a00c00000000800000017'))+12
    at = 0
    frame = 1024 if codec=='aac' else 1536
    for i in range(8):
        num,den = struct.unpack_from('>ii',b,rows+i*23+15)
        assert den>0
        assert (i+Fraction(num,den))*1920==at*frame
        until = ((i+1)*1920)//frame
        while at<until:
            assert ps[at][0]==Fraction(at*frame,48000)
            at += 1
    assert at==len(ps)


def check(fmt,src,dst):
    run(BIN,'write',fmt,src,dst)
    run(BIN,'check',fmt,src,dst)
    original,output = inspect(src),inspect(dst)
    assert original.keys()==output.keys(), (fmt,src,output.keys())
    start = min(p[1] for c,t,ps in original.values() for p in ps if p[1] is not None)
    for kind,(codec,tb,ps) in original.items():
        actual,tick,qs = output[kind]
        ctx = (fmt,src.name,kind)
        if codec.startswith('pcm_'):
            expected = decode(src,kind)
            assert decode(dst,kind)==expected, ctx
            at = 0
            hz = 44100 if fmt=='flv' else 48000
            for pts,dts,data in qs:
                assert pts is not None
                offset = Fraction(1,2)-start if fmt in ('ts','ps') else max(0,-start) if fmt=='flv' else 0
                assert abs(pts-Fraction(at,hz)-offset)<=tick/2, (ctx,at,pts,offset,tick)
                if actual=='s302m':
                    at += (len(data)-4)//5
                elif actual=='pcm_dvd':
                    at += (len(data)-3)//4
                else:
                    at += len(data)//4
            assert at*4==len(expected), ctx
            continue
        mxf = fmt in ('op1a','opatom')
        hevc = mxf and codec=='hevc'
        if hevc and actual is None:
            assert bytes.fromhex('060e2b340401010d0401020201411001') in dst.read_bytes()
            actual = 'hevc'
        indexed = fmt=='op1a' and 'video' in original and codec in ('aac','ac3')
        if indexed:
            sound_index(dst,ps,codec)
        if indexed and codec=='ac3':
            assert len(qs)==8 and len(ps)==10 and actual=='ac3'
            assert b''.join(p for _,_,p in ps)==b''.join(q for _,_,q in qs)
            assert decode(src,kind)==decode(dst,kind)
            continue
        assert actual==codec and len(ps)==len(qs), (ctx,actual,len(ps),len(qs))
        for i,((pts,dts,p),(shown,decoded,q)) in enumerate(zip(ps,qs)):
            if kind=='video' and (fmt in ('ts','ps','op1a','opatom') or fmt=='avi' and codec=='h264'):
                before,after = nal_units(p,codec,False),nal_units(q,codec,True)
                # HEVC prefix SEI carried out of hvcC at a sync point.
                if i==0 and codec=='hevc' and len(after)>len(before):
                    assert after[0][0]>>1&63==39 and after[0] in src.read_bytes()
                    after = after[1:]
                assert before==after, (ctx,i,'NAL')
            else:
                if codec=='aac' and q[:1]==b'\xff' and len(q)==len(p)+7:
                    q = q[7:]
                assert p==q, (ctx,i,len(p),len(q))
            # The clock of an MPEG stream begins at 0, and the first data is decoded half a second later.
            # The time of the sound in AVI counts from the picture that is shown first.
            offset = Fraction(1,2)-start if fmt in ('ts','ps') else max(0,-start) if fmt=='flv' or fmt=='avi' and kind=='video' else 0
            if indexed:
                # ffprobe timestamps from the edit unit, omitting PosTable.
                # The sample-accurate time is checked in sound_index.
                assert shown==decoded
                assert 0<=shown-pts<Fraction(1024,48000)
                continue
            if not (fmt=='avi' and kind=='video'):
                assert shown is not None and abs(pts+offset-shown)<=max(tb,tick)/2, (ctx,i,pts,offset,shown,tb,tick)
            if mxf and kind=='video':
                # AVC and HEVC subdescriptor decoding delay, ST 381-3/5.
                tag = 0x8002 if hevc else 0x8001
                assert tag.to_bytes(2,'big')+bytes([0,1,2]) in dst.read_bytes()
                assert dts==Fraction(i-2,25) and decoded in (dts,dts+tick,None)
                continue
            if decoded is not None and dts is not None:
                assert abs(dts+offset-decoded)<=max(tb,tick)/2, (ctx,i,dts,offset,decoded,tb,tick)
        if kind=='video':
            assert decode(src,kind)==decode(dst,kind,hevc), ctx
        else:
            assert decode(dst,kind), ctx


def cases(d,tracks):
    for fmt in ('avi','flv','ts','ps','op1a','opatom'):
        for (v,a),src in tracks.items():
            if fmt=='opatom' and v and a:
                continue
            if fmt=='flv' and a=='pcm':
                path = d/('44'+src.name)
                ff('-i',src,'-c:v','copy','-c:a','pcm_s16le','-ar','44100',path)
                src = path
            yield fmt,src
    for fmt in ('aiff','aifc','caf','au','rf64','bw64'):
        yield fmt,tracks['','pcm']
    for codec in ('libopus','flac','libvorbis'):
        path = d/(codec+('.mkv' if codec=='libvorbis' else '.mp4'))
        ff('-f','lavfi','-i','sine=sample_rate=48000:duration=0.32','-c:a',codec,'-strict','experimental',path)
        yield 'ogg',path


def aligned(d):
    # Choose a rational edit rate with a whole number of audio packets per
    # edit unit. This checks ffprobe's packet timestamps directly, too.
    for v in ('h264','hevc'):
        for a in ('aac','ac3'):
            rate = '375/16' if a=='aac' else '125/4'
            src = d/f'aligned-{v}-{a}.mp4'
            dst = d/f'aligned-{v}-{a}.mxf'
            opts = (['-x264-params','b-adapt=0','-bf','1'] if v=='h264' else
                    ['-x265-params','pools=1:frame-threads=1:b-adapt=0:log-level=error','-tag:v','hvc1','-bf','2'])
            ff('-f','lavfi','-i',f'testsrc2=s=160x128:r={rate}','-i',d/f'raw.{a}',
               '-c:a','copy','-c:v','libx264' if v=='h264' else 'libx265','-threads','1',*opts,
               '-frames:v','8','-frames:a','16' if a=='aac' else '8',src)
            run(BIN,'write','op1a',src,dst)
            run(BIN,'check','op1a',src,dst)
            before,after = inspect(src),inspect(dst)
            for k in ('video','audio'):
                stamps = lambda obj: [(p,t) for p,t,_ in obj[k][2]]
                assert stamps(before)==stamps(after)
                assert decode(src,k)==decode(dst,k,v=='hevc' and k=='video')


def damage(d,tracks):
    import random
    rng = random.Random(7344)
    source = d/'damaged.mov'
    dst = d/'damaged-output'
    tried = 0
    rejected = 0
    for i in range(2400):
        fmt = ('avi','flv','ts','ps','op1a','opatom','caf','ogg')[i%8]
        pair = ('','pcm') if fmt in ('opatom','caf','ogg') else ('h264','aac')
        data = bytearray(tracks[pair].read_bytes())
        if i%3==0:
            del data[rng.randrange(1,len(data)):]
        elif i%3==1:
            at = data.rindex(b'moov')
            j = rng.randrange(at,len(data)-4)
            data[j:j+4] = b'\xff'*4
        else:
            for _ in range(5):
                data[rng.randrange(len(data))] ^= 1<<rng.randrange(8)
        source.write_bytes(data)
        proc = subprocess.run([BIN,'write',fmt,source,dst],capture_output=True,timeout=8)
        assert proc.returncode in (0,1) and b'panicked' not in proc.stderr,(i,proc.stderr)
        if proc.returncode:
            rejected += 1
            assert proc.stderr.startswith(b'Error:') and len(proc.stderr)>10
        if dst.exists():
            tried += 1
            dst.unlink()
    print('2400 mutations,',tried,'reached output,',rejected,'rejected')


def pcm_widths(d):
    for codec in ('s16be','s24le','s24be','s32le','f32le','f64le'):
        src = d/(codec+'.mov')
        ff('-f','lavfi','-i','sine=sample_rate=48000:duration=0.2','-c:a','pcm_'+codec,'-ac','2',src)
        def readback(path):
            return run('ffmpeg','-v','error','-xerror','-i',path,'-c:a','pcm_'+codec,'-f',codec,'-')
        original = readback(src)
        for fmt in ('aiff','aifc','au','caf','rf64','bw64'):
            if fmt=='aiff' and codec.startswith('f'):
                continue
            dst = d/(codec+'.'+fmt)
            run(BIN,'write',fmt,src,dst)
            run(BIN,'check',fmt,src,dst)
            assert original==readback(dst), (fmt,codec)


def main():
    subprocess.run(['cargo','build','--example','writers'],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        tracks = fixtures(d)
        count = 0
        for fmt,src in cases(d,tracks):
            dst = d/('out-'+src.stem+'.'+fmt)
            check(fmt,src,dst)
            count += 1
        aligned(d)
        print(count+4,'movie cases passed')
        pcm_widths(d)
        damage(d,tracks)


if __name__=='__main__':
    main()
