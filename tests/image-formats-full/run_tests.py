import subprocess
import struct
import tempfile
from pathlib import Path
from itertools import product

FORMATS = "bmp tiff tga pbm pgm ppm pam pfm hdr qoi dpx exr dds sgi pcx psd jls ico xbm xpm".split()
W,H = 19,13

def run(*args,data=None):
    p = subprocess.run(list(map(str,args)),input=data,capture_output=True,timeout=30)
    if p.returncode:
        raise AssertionError((args,p.stderr[:250]))
    return p.stdout

def pixels(mode):
    for y in range(H):
        for x in range(W):
            k = (y//2*3+x//4)%8
            rgb = ((k&1)*255,(k>>1&1)*255,(k>>2)*255)
            if mode=="mono":
                yield (255*(k%2),)*3+(255,)
            elif mode=="alpha" and k==0:
                yield (0,0,0,0)
            elif mode=="ramp":
                yield ((11*x+y)%256,(19*y+x)%256,(13*x*y)%256,255)
            elif mode=="gray":
                yield ((11*x+y)%256,)*3+(255,)
            else:
                yield rgb+(255,)

def raw_file(path,fmt,exe,out):
    run(exe,fmt,"read",path,out)
    data = out.read_bytes()
    assert struct.unpack_from("<II",data)==(W,H)
    return list(struct.unpack_from("<%df"%(4*W*H),data,8))

def magick_cases():
    for fmt in "BMP BMP2 BMP3 TGA PCX SGI TIFF".split():
        for mode in ("mono","rgb","alpha","ramp"):
            for compression in ("None","RLE"):
                yield fmt,mode,8,"-compress "+compression
    for mode in ("rgb","alpha","gray","mono"):
        for bits in (8,10,12,16,32):
            for endian in ("MSB","LSB"):
                yield "DPX",mode,bits,"-endian "+endian
    for mode in ("rgb","gray","alpha","mono"):
        for depth,comp in product((8,16),("None","RLE","Zip")):
            yield "PSD",mode,depth,"-compress "+comp
        for comp in ("none","dxt1","dxt5"):
            yield "DDS",mode,8,"-define dds:compression="+comp
        for comp in ("None","Zip"):
            yield "ICO",mode,8,"-compress "+comp
        for depth in (8,16):
            yield "XPM",mode,depth,""
            yield "SGI",mode,depth,"-compress RLE"
        for fmt in ("TGA","BMP","PCX","TIFF"):
            yield fmt,mode,8,"-type Palette"
        for depth,comp in product((8,10,12,16,32),("None","Zip","LZW","RLE")):
            for layout in ("","-define tiff:tile-geometry=16x16"):
                yield "TIFF",mode,depth,"-compress "+comp+" "+layout
    for depth in (1,2,4,8):
        yield "TIFF","mono",depth,"-type Palette"
        yield "BMP","mono",depth,"-type Palette"
    for comp in ("Fax","Group4"):
        yield "TIFF","mono",1,"-type bilevel -compress "+comp
    for comp in ("LZW","Zip","None"):
        yield "TIFF","rgb",32,"-define quantum:format=floating-point -compress "+comp
    for fmt in ("PAM","PBM","PGM","PPM","PFM","QOI","HDR","XBM"):
        for mode in ("mono","rgb" if fmt not in ("PGM","PBM","XBM") else "mono"):
            for depth,comp in product((8,16),("None","RLE")):
                yield fmt,mode,depth,"-compress "+comp

def magick_tests(folder,exe):
    count = 0
    out = folder/"decoded"
    for name,mode,depth,options in dict.fromkeys(magick_cases()):
        fmt = name.lower().rstrip("23")
        path = folder/("sample."+fmt)
        source = bytes(v for p in pixels(mode) for v in p)
        args = ["magick","-size",f"{W}x{H}","-depth","8","rgba:-"]
        if mode!="alpha":
            args += ["-alpha","off"]
        args += ["-depth",str(depth),*options.split(),name+":"+str(path)]
        run(*args,data=source)
        decoded = raw_file(path,fmt,exe,out)
        # Check the declared filled 10-bit words directly. ImageMagick's
        # one-channel unpacker reverses some triples and drops the tail.
        if fmt=="dpx" and depth==10 and mode in ("mono","gray"):
            b = path.read_bytes()
            order = ">" if b[:4]==b"SDPX" else "<"
            start = struct.unpack_from(order+"I",b,4)[0]
            stride = ((W+2)//3)*4
            for y,x in product(range(H),range(W)):
                word = struct.unpack_from(order+"I",b,start+y*stride+4*(x//3))[0]
                v = ((word>>(22-x%3*10))&1023)/1023
                i = (y*W+x)*4
                assert struct.pack("<4f",*decoded[i:i+4])==struct.pack("<4f",v,v,v,1)
        else:
            if fmt=="sgi" and mode=="mono" and depth==16:
                # The 16-bit one-plane SGI is read as bytes by this Q16 build.
                reference = source
            elif fmt=="pcx" and mode=="mono" and "-type" in options:
                # Honor the actual palette even for one-bit black/white files.
                reference = run("ffmpeg","-v","error","-i",path,"-f","rawvideo","-pix_fmt","rgba","-")
            else:
                reference = run("magick",name+":"+str(path)+"[0]","-depth","8","rgba:-")
            got = [int(x*255+0.5) for x in decoded]
            assert len(reference)==len(got)
            # Q16 to Q8 truncation and DXT integer interpolation can differ
            # by one. Compare full native precision separately on known data.
            tolerance = int(fmt=="dds" or fmt in ("tiff","dpx") and depth in (10,12))
            diff = max(abs(a-b) for a,b in zip(got,reference))
            assert diff<=tolerance,(name,mode,depth,options,diff)
        count += 1
    return count

def profiles():
    for fmt in FORMATS:
        yield fmt,("mono" if fmt in ("xbm","pgm","pbm") else "rgb"),""
    for fmt in "bmp tiff tga pam dpx exr dds sgi psd qoi ico xpm".split():
        yield fmt,"alpha",""
    for f in ("tiff","jls","ppm","pgm","pam","dpx"):
        for depth in (8,10,12,16):
            yield f,"gray" if f=="pgm" else "rgb",f"bits={depth}"
    for comp,layout,depth in product(("none","rle","zip","zips","piz"),("","tile=9x8"),("16","32","32 uint")):
        yield "exr","alpha",f"{comp} {layout} bits={depth}"
    for comp,layout,depth in product(("none","lzw","deflate","packbits"),("","tile=16x16","planar","tile=16x16 planar"),(8,10,12,16,32)):
        yield "tiff","alpha",f"{comp} {layout} bits={depth}"
    for comp,layout in product(("g3","g4","ccitt"),("","tile=16x16")):
        yield "tiff","mono",f"{comp} {layout} bits=1"
    for comp,bits in product(("none","rle","zip"),(8,16,32)):
        yield "psd","alpha",f"{comp} bits={bits}"
    for fmt in ("bmp","tga","tiff","pcx","psd","ico"):
        yield fmt,"rgb","palette"
    for bits in (1,2,4,8):
        for fmt in ("bmp","tiff","pcx"):
            yield fmt,"mono",f"palette bits={bits}"
    for opt in ("bits=4 palette rle","bits=8 palette rle","bits=5"):
        yield "bmp","rgb",opt
    for opt in ("rle","palette rle","bits=5 rle"):
        yield "tga","alpha",opt
    for opt in ("deflate","deflate palette","deflate bits=16","palette bits=4"):
        yield "ico","alpha",opt
    for opt in ("bits=16","bits=16 uint","bits=32","bits=32 uint"):
        yield "dds","alpha",opt
    for fmt in ("sgi","xpm"):
        yield fmt,"alpha","bits=16"
    yield "hdr","rgb","rle"
    yield "sgi","alpha","rle bits=16"
    yield "jls","rgb","planar bits=12"

def self_tests(folder,exe):
    count = damaged = rejected = 0
    seen = set()
    for fmt,mode,options in dict.fromkeys(profiles()):
        src = folder/"raw"
        path = folder/("written."+fmt)
        expected = [x/255 for p in pixels(mode) for x in p]
        src.write_bytes(struct.pack("<II%df"%len(expected),W,H,*expected))
        run(exe,fmt,"write",src,path,*options.split())
        got = raw_file(path,fmt,exe,folder/"back")
        if mode=="gray":
            peak = (1<<int(options.split("=")[1]))-1
            expected = [round(v*peak)/peak for v in expected]
        assert struct.pack("<%df"%len(expected),*expected)==struct.pack("<%df"%len(got),*got),(fmt,mode,options)
        if fmt not in seen:
            n,m = map(int,run(exe,fmt,"damage",path,"-").split())
            damaged += n
            rejected += m
            seen.add(fmt)
        count += 1
    return count,damaged,rejected

def compressed_blocks(folder,exe):
    # BC1/2/3 quantize endpoint colors. A constant 4x4 block of primaries
    # with binary alpha can be represented exactly in all three formats.
    target = folder/"blocks.dds"
    samples = []
    for y,x in product(range(H),range(W)):
        i = (x//4+3*(y//4))%8
        samples.extend((i&1,(i>>1)&1,i>>2,int(i!=0)))
    src = folder/"block-input"
    src.write_bytes(struct.pack("<II%df"%len(samples),W,H,*samples))
    for codec in ("dxt1","dxt3","dxt5"):
        run(exe,"dds","write",src,target,codec)
        got = raw_file(target,"dds",exe,folder/"decoded")
        assert got==samples,(codec,next((i,a,b) for i,(a,b) in enumerate(zip(got,samples)) if a!=b))
        expected = bytes(x*255 for x in samples)
        assert run("magick",target,"-depth","8","rgba:-")==expected,codec
        assert run("ffmpeg","-v","error","-i",target,"-f","rawvideo","-pix_fmt","rgba","-")==expected,codec

def corruption(folder,exe):
    total = rejected = 0
    for fmt,settings,mode in [
        ("tiff","g4 bits=1","mono"),("tiff","g3 bits=1","mono"),("tiff","ccitt bits=1","mono"),
        ("tiff","lzw tile=16x16","ramp"),("tiff","deflate planar","ramp"),("tiff","packbits","ramp"),
        ("exr","piz tile=16x16","ramp"),("exr","zip","ramp"),("exr","zips","ramp"),
        ("bmp","bits=4 palette rle","rgb"),("ico","deflate palette","alpha"),
        ("dds","dxt5","alpha"),("psd","zip","alpha"),("psd","rle","alpha"),
        ("jls","bits=16","ramp"),("sgi","rle bits=16","alpha"),("tga","rle palette","alpha"),
        ("hdr","rle","ramp"),
    ]:
        src = folder/"raw"
        path = folder/("mutated."+fmt)
        data = [x/255 for p in pixels(mode) for x in p]
        src.write_bytes(struct.pack("<II%df"%len(data),W,H,*data))
        run(exe,fmt,"write",src,path,*settings.split())
        n,m = map(int,run(exe,fmt,"damage",path,"-").split())
        total += n
        rejected += m
    return total,rejected
def high_depth(folder,exe):
    # Exact integer ramps with varying low bits, independent of any 8-bit conversion.
    count = 0
    for fmt in "tiff dpx pgm ppm pam jls sgi xpm psd".split():
        for bits in ((8,10,12,16) if fmt in ("tiff","dpx","pgm","ppm","pam","jls") else (8,16)):
            peak = (1<<bits)-1
            samples = []
            for i in range(W*H):
                r,g,b,a = ((193*i+8371*k+11*i*k)&peak for k in range(4))
                if fmt=="pgm":
                    g = b = r
                if fmt not in ("pam","tiff","sgi","psd"):
                    a = peak
                samples.extend((r,g,b,a))
            expected = struct.pack("<II%df"%len(samples),W,H,*(x/peak for x in samples))
            src = folder/"deep"
            encoded = folder/("deep."+fmt)
            out = folder/"deep-out"
            src.write_bytes(expected)
            run(exe,fmt,"write",src,encoded,f"bits={bits}")
            run(exe,fmt,"read",encoded,out)
            assert out.read_bytes()==expected,(fmt,bits)
            if fmt in ("ppm","pgm","pam"):
                raster = encoded.read_bytes()
                code = "B" if bits==8 else "H"
                step = {"pgm":1,"ppm":3,"pam":4}[fmt]
                values = [v for i,v in enumerate(samples) if i%4<step]
                assert raster.endswith(struct.pack(">"+str(len(values))+code,*values))
            count += 1
    return count

def icon_passes(folder,exe):
    # ICO can carry PNG at small sizes too, with or without Adam7.
    raw = bytes(x for p in pixels("alpha") for x in p)
    for bits in (1,2,4,8,16):
        for interlace in ("none","PNG"):
            png = run("magick","-size",f"{W}x{H}","-depth",8,"rgba:-","-interlace",interlace,
                "-depth",bits,"-define",f"png:bit-depth={bits}","PNG:-",data=raw)
            path = folder/"interlaced.ico"
            path.write_bytes(struct.pack("<HHHBBBBHHII",0,1,1,W,H,0,0,1,32,len(png),22)+png)
            got = raw_file(path,"ico",exe,folder/"decoded")
            reference = run("magick","png:-","-depth",8,"rgba:-",data=png)
            assert bytes(round(v*255) for v in got)==reference,(bits,interlace)

def ff_tests(folder, exe):
    """Generate each native input layout from samples, with no pixel-format conversion."""
    import itertools
    import struct
    import subprocess

    def checked(args, data=None):
        proc = subprocess.run(args, input=data, capture_output=True, timeout=30)
        if proc.returncode:
            raise AssertionError((args, proc.stderr.decode(errors="replace")[:400]))
        return proc.stdout

    def cases():
        codecs = "bmp targa sgi tiff pcx jpegls hdr pfm pbm pgm ppm pam qoi xbm dpx exr"
        for codec in codecs.split():
            info = checked(["ffmpeg", "-hide_banner", "-h", "encoder=" + codec]).decode()
            formats = info.split("Supported pixel formats:")[1].splitlines()[0].split()
            fmt = {"targa": "tga", "jpegls": "jls"}.get(codec, codec)
            if codec in ("targa", "sgi"):
                options = [("-rle", m) for m in ("0", "1")]
            elif codec == "tiff":
                options = [("-compression_algo", m) for m in ("raw", "packbits", "lzw", "deflate")]
            elif codec == "exr":
                options = [("-compression", m, "-format", d) for m, d in itertools.product(
                    ("none", "rle", "zip1", "zip16"), ("half", "float"))]
            elif codec == "jpegls":
                options = [("-pred", str(m)) for m in range(3)]
            else:
                options = [()]
            for pix, opts in itertools.product(formats, options):
                yield fmt, codec, pix, opts
        for pix in ("bgra", "bgr24", "rgb555le", "pal8"):
            yield "ico", "bmp", pix, ()
        for pred in ("none", "sub", "up", "avg", "paeth", "mixed"):
            yield "ico", "png", "rgba", ("-pred", pred)

    def raster(pix, w, h, codec, half):
        # The same signal has long runs, abrupt color changes and distinct low bits.
        n = w * h
        def signal(i, c=0):
            x, y = i % w, i // w
            return (y * 2447 + (x if x >= 7 else 0) * 4129 + 17239 * c + c * x * y * 577) & 65535

        if pix in ("monob", "monow"):
            rows = bytearray(h * ((w + 7) // 8))
            expected = []
            for i in range(n):
                v = (i // w + (i % w) // 3) % 2
                expected.append((v, v, v, 1))
                if v ^ (pix == "monow"):
                    rows[i // w * ((w + 7) // 8) + (i % w) // 8] |= 128 >> (i % w % 8)
            return rows, expected

        if pix in ("pal8", "rgb8", "bgr8", "rgb4_byte", "bgr4_byte"):
            indices = bytes(signal(i) % (16 if "4" in pix else 256) for i in range(n))
            palette = []
            for i in range(256):
                if pix == "pal8":
                    rgb = i, i ^ 151, (i * 61) % 256
                elif pix == "rgb8":
                    rgb = (i >> 5) * 36, (i >> 2 & 7) * 36, (i & 3) * 85
                elif pix == "bgr8":
                    rgb = (i & 7) * 36, (i >> 3 & 7) * 36, (i >> 6) * 85
                else:
                    rgb = (i >> 3 & 1) * 255, (i >> 1 & 3) * 85, (i & 1) * 255
                    if pix.startswith("b"):
                        rgb = rgb[::-1]
                palette.append(rgb)
            raw = indices
            if pix == "pal8":
                raw += bytes(v for rgb in palette for v in (*rgb[::-1], 255))
            return raw, [tuple(v / 255 for v in palette[i]) + (1,) for i in indices]

        if pix in ("rgb444le", "rgb555le", "rgb565le"):
            r, g, b = map(int, pix[3:6])
            top = [(1 << k) - 1 for k in (r, g, b)]
            raw = bytearray()
            expected = []
            for i in range(n):
                rgb = [signal(i, c) & top[c] for c in range(3)]
                raw.extend(struct.pack("<H", rgb[0] << (g+b) | rgb[1] << b | rgb[2]))
                expected.append(tuple(v / m for v, m in zip(rgb, top)) + (1,))
            return raw, expected

        if pix.startswith("yuv"):
            sx, sy = {"410": (4, 4), "411": (4, 1), "420": (2, 2), "422": (2, 1),
                      "440": (1, 2), "444": (1, 1)}[pix[3:6]]
            y = bytes(16 + signal(i) % 220 for i in range(n))
            u, v = [bytes(40 + signal(i, c) % 177 for i in range(n // (sx * sy))) for c in (1, 2)]
            expected = []
            for i in range(n):
                j = i // w // sy * (w // sx) + (i % w) // sx
                # TIFF 6.0 §21, with the pinned encoder's ReferenceBlackWhite
                # tag (15,235,128,240,128,240) and default YCbCr coefficients.
                luma = (y[i] - 15) / 220
                red = luma + (v[j] - 128) * (127 / 255) * 1.402 / 112
                blue = luma + (u[j] - 128) * (127 / 255) * 1.772 / 112
                green = (luma - .299 * red - .114 * blue) / .587
                expected.append(tuple(max(0, min(1, c)) for c in (red, green, blue)) + (1,))
            return y + u + v, expected

        endian = ">" if pix.endswith("be") else "<"
        floating = "f32" in pix
        planar = pix.startswith("gbr")
        if planar:
            order = "gbra" if pix.startswith("gbrap") else "gbr"
        elif pix.startswith("gray"):
            order = "y"
        elif pix.startswith("ya"):
            order = "ya"
        elif pix.startswith(("rgba", "bgra", "abgr")):
            order = pix[:4]
        else:
            order = pix[:3]
        if floating:
            bits = 32
        elif planar:
            bits = int(pix[4:6])
        else:
            bits = 16 if "16" in pix or "48" in pix or "64" in pix else 8
        top = (1 << bits) - 1
        raw = bytearray()
        expected = []
        samples = []
        for i in range(n):
            def value(c):
                s = signal(i, c)
                if not floating:
                    return s & top
                if codec == "exr":
                    if c == 3:
                        return (1 + i % 4) / 4
                    val = (s - 8192) * (1 + i % 4) / 65536
                    # Use half-representable inputs to avoid relying on the
                    # external encoder's float-to-half rounding policy.
                    return struct.unpack("<e", struct.pack("<e", val))[0] if half else val
                # Binary fractions with a shared exponent survive RGBE exactly.
                if c == 3:
                    return (s % 129) / 128
                return (s % 256) / 64
            r, g, b, a = [value(c) for c in range(4)]
            channels = dict(r=r, g=g, b=b, y=r, a=a)
            samples.append([channels[c] for c in order])
            if "y" in order:
                g = b = r
            if "a" not in order:
                a = 1 if floating else top
            if not floating:
                expected.append(tuple(v / top for v in (r, g, b, a)))
            else:
                expected.append((r, g, b, a))
        for row in (zip(*samples) if planar else samples):
            kind = "f" if floating else "H" if bits > 8 else "B"
            raw.extend(struct.pack(endian + str(len(row)) + kind, *row))
        return raw, expected

    total = 0
    output = folder / "ff-decoded.rgba"
    for fmt, codec, pix, opts in cases():
        w, h = (24, 20) if pix.startswith("yuv") else (19, 17)
        raw, expected = raster(pix, w, h, codec, "half" in opts)
        image = folder / ("ff-source." + fmt)
        mux = "ico" if fmt == "ico" else "image2"
        alpha = ["-alpha_mode", "premultiplied"] if pix == "gbrapf32le" else []
        args = ["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", pix,
                "-s", f"{w}x{h}", *alpha, "-i", "pipe:0", "-frames:v", "1", "-c:v", codec, "-pix_fmt",
                "+" + pix, *opts, "-f", mux, str(image)]
        try:
            checked(args, raw)
            checked([str(exe), fmt, "read", str(image), str(output)])
            got = output.read_bytes()
            assert got[:8] == struct.pack("<II", w, h) and len(got) == 8 + 16 * w * h
            near = int(opts[1]) if codec == "jpegls" else 0
            for i, (pixel, ref) in enumerate(zip(struct.iter_unpack("<4f", got[8:]), expected)):
                if near:
                    peak = 65535 if pix == "gray16le" else 255
                    assert pixel[3] == 1 and all(abs(round(a * peak) - round(b * peak)) <= near
                        for a, b in zip(pixel, ref)), (i, pixel, ref)
                elif pix.startswith("yuv"):
                    assert max(abs(a - b) for a, b in zip(pixel, ref)) < 1e-7, (i, pixel, ref)
                else:
                    assert struct.pack("<4f", *pixel) == struct.pack("<4f", *ref), (i, pixel, ref)
            total += 1
        except AssertionError as error:
            raise AssertionError((fmt, codec, pix, opts, error)) from error
    return total

if __name__=="__main__":
    root = Path(__file__).resolve().parents[2]
    subprocess.run(["cargo","build","--release","--example","image_formats_full"],cwd=root,check=True)
    exe = root/"target"/"release"/"examples"/"image_formats_full"
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        print("Round trips, damaged, rejected",self_tests(folder,exe))
        compressed_blocks(folder,exe)
        print("Native ramps",high_depth(folder,exe))
        icon_passes(folder,exe)
        print("Compressed damaged, rejected",corruption(folder,exe))
        print("FFmpeg input layouts",ff_tests(folder,exe))
        print("ImageMagick input layouts",magick_tests(folder,exe))
