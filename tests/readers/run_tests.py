"""Generate signals, check sample contents and presentation clocks."""
import hashlib
import io
import json
import os
import subprocess
import tempfile
from pathlib import Path
from fractions import Fraction

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target/debug/examples'/('readers.exe' if os.name=='nt' else 'readers')


def run(*args):
    return subprocess.run(args,capture_output=True,check=True,timeout=45).stdout


def generate(directory,kind,i):
    path = directory/f'{kind}{i}'
    rate = [8000,16000,44100,48000,96000][i%5]
    ch = 1+i%2
    fps = [25,30,24][i%3]
    a = f'sine=frequency={237+17*i}:duration=0.{350+i}:sample_rate='
    v = f'testsrc2=s={160+(i%4)*16}x128:r={fps}:d=0.36'
    args = ['ffmpeg','-v','error','-y']
    def source(expr):
        args.extend(['-f','lavfi','-i',expr])
    mux = kind
    if kind in ('aiff','aifc','caf','au','rf64'):
        codecs = {
            'aiff':['s16be','s24be','s32be','s8'],
            'aifc':['f32be','f64be','s16le'],
            'caf':['s16be','s24le','s32le','f32be','f64le'],
            'au':['s16be','s24be','s32be','f32be','f64be'],
            'rf64':['u8','s16le','s24le','s32le','f32le','f64le']}
        source(a+str(rate))
        args += ['-ac',str(ch),'-c:a','pcm_'+codecs[kind][i%len(codecs[kind])]]
        if kind=='rf64':
            mux = 'wav'
            args += ['-rf64','always']
        elif kind=='aifc':
            mux = 'aiff'
    elif kind=='ogg':
        source(a+str([16000,24000,48000][i%3]))
        if i%4==3:
            source('sine=frequency=913:duration=0.41:sample_rate=48000')
            args += ['-map','0:a','-map','1:a','-c:a:1','libopus','-metadata:s:a:1','language=fra']
        args += ['-ac',str(ch),'-c:a:0',['libvorbis','flac','libopus'][i%3],'-metadata:s:a:0','language=eng']
    else:
        video = True
        audio = None
        if kind=='avi':
            codec = ['mpeg4','mjpeg','rawvideo','mpeg2video'][i%4]
            audio = [None,'pcm_s16le','mp3'][i%3]
        elif kind=='flv':
            codec = ['flv','libx264'][i%2]
            audio = [None,'aac','libmp3lame','pcm_s16le'][i%4]
        elif kind=='mpeg_ps':
            mux = ['mpeg','vob'][i%2]
            codec = ['mpeg1video','mpeg2video'][i%2]
            audio = [None,'mp2','ac3' if i%2 else 'mp2'][i%3]
        else:
            mux = 'mxf_opatom' if i%4>1 else 'mxf'
            codec = 'mpeg2video'
            video = i%4!=3
            audio = [None,'pcm_s24le',None,'pcm_s16le'][i%4]
        if video:
            source(v)
        if audio:
            source(a+('44100' if kind=='flv' else '48000'))
        if video:
            args += ['-c:v',codec,'-threads:v','1']
            if codec in ('mpeg1video','mpeg2video','libx264'):
                args += ['-bf',str(2 if i%5<2 else 0)]
            if codec=='rawvideo':
                args += ['-pix_fmt','bgr24']
            if kind=='mxf':
                args += ['-pix_fmt','yuv422p']
        if audio:
            args += ['-c:a',audio,'-ac',str(ch if video else 1)]
    args += ['-metadata','title=test','-f',mux,str(path)]
    run(*args)
    return path


def packets(fmt,path):
    f = io.BytesIO(run(BIN,fmt,path))
    head = f.readline().split()
    scale = int(head[2])
    tracks = []
    while line:=f.readline():
        fields = line.decode().split()
        if fields[0]=='T':
            _,idx,kind,codec,rate = fields
            rate = int(rate)
            edits,samples = [],[]
            tracks.append((kind,codec,rate,edits,samples))
            start = 0
        elif fields[0]=='E':
            length,media = map(int,fields[1:])
            if media>=0:
                edits.append((media,round(Fraction(start*rate,scale)),round(Fraction(length*rate,scale))))
            start += length
        else:
            assert fields[0]=='P'
            time,shift,duration,n = map(int,fields[1:])
            data = f.read(n)
            assert len(data)==n
            pts = time+shift
            if edits:
                media,begin,length = next((e for e in reversed(edits) if e[0]<=pts),edits[0])
                pts += begin-media
                time += begin-media
            samples.append((pts,time,duration,data))
    return tracks


def reference(path):
    return json.loads(run('ffprobe','-v','error','-show_entries',
        'stream=codec_type,time_base,codec_name,index:packet=stream_index,pts,dts,duration,size,data_hash',
        '-show_data_hash','sha256','-of','json',path))


KINDS = ('avi','flv','mpeg_ps','mxf','ogg','aiff','aifc','caf','au','rf64')


def check(k,path):
    ref = reference(path)
    tracks = packets(k if k in KINDS[:5] else 'pcm_files',path)
    count = 0
    differences = {}
    # The clock of a program stream need not begin at 0. The movie begins with what is played first.
    bases = {s['index']:Fraction(s['time_base']) for s in ref['streams']}
    begin = min(p['pts']*bases[p['stream_index']] for p in ref['packets'] if 'pts' in p) if k=='mpeg_ps' else 0
    for stream in ref['streams']:
        if stream['codec_type']=='data':
            assert k=='mxf'
            continue
        idx = next(j for j,t in enumerate(tracks) if t[0]==stream['codec_type'])
        kind,codec,rate,edits,out = tracks.pop(idx)
        ps = [x for x in ref['packets'] if x['stream_index']==stream['index']]
        tb = Fraction(stream['time_base'])*rate
        for p in ps:
            for field in ('pts','dts'):
                if field in p:
                    p[field] -= round(begin/bases[stream['index']])
        if codec.startswith('pcm_'):
            # Each point in time is a sample, whatever the packets of ffmpeg are.
            count += len(ps)
            assert sum(int(p['size']) for p in ps)==sum(len(x[3]) for x in out)>0
            assert [x[1] for x in out]==list(range(out[0][1],out[0][1]+len(out)))
            assert abs(round(out[0][0]/tb)-ps[0]['pts'])<=(k=='flv')
            at,data = 0,b''.join(x[3] for x in out)
            for packet in ps:
                size = int(packet['size'])
                assert packet['data_hash']=='SHA256:'+hashlib.sha256(data[at:at+size]).hexdigest(), (path,codec,at)
                at += size
            continue
        assert len(ps)==len(out)>0, (path,codec,len(ps),len(out))
        count += len(ps)
        # AVI states no time of decoding. ffprobe takes the slots of the file for it, and with B pictures
        # the first one is then shown a slot later. OMVA shows it in the first slot, and decodes before that.
        lead = int(k=='avi' and codec=='mpeg2video' and any(x[0]!=x[1] for x in out))
        for j,(packet,(pts,dts,dur,data)) in enumerate(zip(ps,out)):
            for field in ('pts','dts'):
                if field in packet:
                    packet[field] -= lead
            assert packet['data_hash']=='SHA256:'+hashlib.sha256(data).hexdigest(), (path,codec,j,'payload')
            def ticks(n):
                return round(n/tb)
            # Sound of FLV follows without a gap, within the millisecond of its times.
            near = k=='flv' and kind=='audio'
            if 'pts' in packet:
                assert abs(ticks(pts)-packet['pts'])<=near, (path,codec,j,pts,tb,packet)
            if 'dts' in packet and abs(ticks(dts)-packet['dts'])>near:
                # ST 377-1 Table 28 has offsets, no absolute decoder lead.
                assert k=='mxf' and codec=='mpeg2video' and pts==dts and ticks(dts)==packet['dts']+1
                differences['decoder lead'] = 1
            if 'duration' not in packet or ticks(dur)==packet['duration']:
                continue
            if k=='avi' and kind=='video':
                # An empty AVI frame holds its predecessor until the next stamp.
                assert ticks(dur)>1 and ticks(dur)==ps[j+1]['dts']-lead-packet['dts']
                differences['held picture'] = 1
            elif k=='flv':
                # Annex E gives millisecond tag times, not individual durations.
                assert abs(ticks(dur)-packet['duration'])==1
                if j+1<len(ps) and not near:
                    assert ticks(dur)==ps[j+1]['dts']-packet['dts']
                differences['millisecond interval'] = 1
            elif k=='ogg' and codec=='opus':
                # RFC 7845 section 4.4. Keep the coded packet, trim via elst.
                assert j==len(ps)-1 and edits and pts+packet['duration']==edits[-1][2]
                assert packet['duration']<dur
                differences['trim edit'] = 1
            else:
                raise AssertionError((path,j,packet,dur,tb))
    assert not tracks
    return count,differences


def damage(directory):
    import random
    rng = random.Random(8445)
    path = directory/'damaged'
    rejected = 0
    for i in range(2400):
        k = KINDS[i%len(KINDS)]
        data = bytearray((directory/f'{k}{rng.randrange(20)}').read_bytes())
        if i%3==0:
            del data[rng.randrange(1,len(data)):]
        elif i%3==1:
            at = rng.randrange(4,min(len(data)-4,512))
            data[at:at+4] = b'\xff'*4
        else:
            for _ in range(5):
                data[rng.randrange(4,len(data))] ^= 1<<rng.randrange(8)
        path.write_bytes(data)
        p = subprocess.run([BIN,k if k in KINDS[:5] else 'pcm_files',path],
                           stdout=subprocess.DEVNULL,stderr=subprocess.PIPE,timeout=5)
        assert p.returncode in (0,1) and b'panicked' not in p.stderr, (k,i,p.stderr)
        if p.returncode:
            assert p.stderr.startswith(b'Error:') and len(p.stderr)>10
            rejected += 1
    print('2400 mutations,',rejected,'rejected, remaining inputs structurally readable')


def links(directory):
    first,second = (directory/'ogg3',directory/'ogg1')
    path = directory/'chain.ogg'
    # The parts of a chain are played one behind the other on the same track.
    path.write_bytes(second.read_bytes()*2)
    (b,),(joined,) = packets('ogg',second),packets('ogg',path)
    assert joined[1:3]==b[1:3] and [x[2:] for x in joined[4]]==[x[2:] for x in b[4]]*2
    # It needs the same streams in each of them.
    path.write_bytes(first.read_bytes()+second.read_bytes())
    p = subprocess.run([BIN,'ogg',path],capture_output=True)
    assert p.returncode==1 and b'fewer streams' in p.stderr or b'different formats' in p.stderr,p.stderr


def recovery(directory):
    original = directory/'avi0'
    avi = bytearray(original.read_bytes())
    at = avi.rindex(b'idx1')
    expected = packets('avi',original)
    path = directory/'index.avi'
    avi[at+16:at+20] = b'\xff'*4
    path.write_bytes(avi)
    assert packets('avi',path)==expected
    avi[4:8] = (at-8).to_bytes(4,'little')
    path.write_bytes(avi[:at])
    assert packets('avi',path)==expected


def continued_headers(directory):
    path = directory/'continued.ogg'
    tags = directory/'tags'
    tags.write_text(';FFMETADATA1\ntitle='+'X'*66000+'\n',encoding='ascii')
    for c in ('flac','libvorbis','libopus'):
        run('ffmpeg','-v','error','-f','lavfi','-i','sine=duration=2.69:sample_rate=48000',
            '-f','ffmetadata','-i',tags,'-map_metadata','1','-c:a',c,'-y',path)
        assert path.stat().st_size>66000
        check('ogg',path)


def main():
    subprocess.run(['cargo','build','--example','readers'],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as folder:
        directory = Path(folder)
        for k in KINDS:
            count = 0
            differences = {}
            for i in range(20):
                n,diff = check(k,generate(directory,k,i))
                count += n
                for key in diff:
                    differences[key] = differences.get(key,0)+1
            print(k,count,'packets',differences,flush=True)
        links(directory)
        recovery(directory)
        continued_headers(directory)
        damage(directory)


if __name__=='__main__':
    main()
