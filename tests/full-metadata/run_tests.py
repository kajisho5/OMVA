"""Synthetic files and independently generated signatures. Never ship keys."""
import hashlib
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / "full_metadata"


def invoke(*args, ok=True):
    r = subprocess.run([EXE, *args], capture_output=True, timeout=30)
    if ok:
        assert not r.returncode, (args, r.stderr[:400])
    else:
        assert r.returncode == 1 and b"panicked" not in r.stderr, (args, r.returncode, r.stderr)
    return r.stdout.decode().strip()


def openssl(*args):
    subprocess.run(["openssl", *args], capture_output=True, check=True, timeout=90)


def head(tag, n):
    if n < 24:
        return bytes([tag*32+n])
    size = next(i for i in range(4) if n < 1 << (8 << i))
    return bytes([tag*32+24+size]) + n.to_bytes(1 << size, "big")


def cbor(v):
    if v is None:
        return b"\xf6"
    if isinstance(v, int):
        return head(0, v) if v >= 0 else head(1, -1-v)
    if isinstance(v, str):
        return head(3, len(v.encode()))+v.encode()
    if isinstance(v, bytes):
        return head(2, len(v))+v
    if isinstance(v, list):
        return head(4, len(v))+b"".join(map(cbor, v))
    return head(5, len(v))+b"".join(cbor(k)+cbor(x) for k, x in v.items())


def keypair(tmp, algo):
    key, cert = tmp/"key", tmp/"cert"
    openssl("genpkey", "-algorithm", *algo, "-out", key)
    openssl("req", "-x509", "-new", "-key", key, "-days", "1", "-subj", "/CN=Fixture",
            "-outform", "DER", "-out", cert)
    return key, cert.read_bytes()


def sign(tmp, key, algo, data):
    src, dest = tmp/"message", tmp/"signature"
    src.write_bytes(data)
    if algo == -8:
        openssl("pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", src, "-out", dest)
    else:
        params = ["-sigopt", "rsa_padding_mode:pss", "-sigopt", "rsa_pss_saltlen:32"] if algo == -37 else []
        openssl("dgst", "-sha256", "-sign", key, *params, "-out", dest, src)
    raw = dest.read_bytes()
    if algo == -7:
        # COSE stores two unsigned fixed-width integers.
        result = b""
        p = 2
        for _ in range(2):
            assert raw[p] == 2
            length = raw[p+1]
            result += int.from_bytes(raw[p+2:p+2+length], "big").to_bytes(32, "big")
            p += 2+length
        assert p == len(raw)
        return result
    return raw


def signatures(tmp):
    body, env = tmp/"claim", tmp/"envelope"
    for n in [0, 1, 55, 56, 63, 64, 65, 111, 112, 128, 1048577]:
        data = bytes(range(256))*(n//256)+bytes(range(n%256))
        body.write_bytes(data)
        assert invoke("sha256", body) == hashlib.sha256(data).hexdigest()
    for alg, config in [(-7, ["EC", "-pkeyopt", "ec_paramgen_curve:P-256"]),
                        (-8, ["ED25519"]),
                        (-37, ["RSA", "-pkeyopt", "rsa_keygen_bits:2048"]),
                        (-37, ["RSA-PSS", "-pkeyopt", "rsa_keygen_bits:3072"])]:
        _, other = keypair(tmp, config)
        key, cert = keypair(tmp, config)
        for protected in [True, False]:
            data = cbor({"signature": "self#jumbf=c2pa.signature", "dc:title": "Test 例", "alg": "sha256"})
            hdr = cbor({1: alg, 33: [cert]} if protected else {1: alg})
            extra = {} if protected else {"x5chain": cert}
            sig = sign(tmp, key, alg, cbor(["Signature1", hdr, b"", data]))
            encoded = b"\xd2"+cbor([hdr, extra, None, sig])
            body.write_bytes(data)
            env.write_bytes(encoded)
            assert f"signature {alg} matches" in invoke("signature", body, env)
            body.write_bytes(data+b"!")
            invoke("signature", body, env, ok=False)
            body.write_bytes(data)
            for wrong in [encoded[:-1]+bytes([encoded[-1]^1]), encoded[:-1],
                          b"\xd2"+cbor([hdr, extra, data, sig]),
                          b"\xd2"+cbor([hdr, {**extra, 1: alg}, None, sig])]:
                env.write_bytes(wrong)
                invoke("signature", body, env, ok=False)
            if not protected:
                env.write_bytes(b"\xd2"+cbor([hdr, {"x5chain": other}, None, sig]))
                invoke("signature", body, env, ok=False)
        manifests(tmp, alg, key, cert)
        print("verified", config, flush=True)


def box(kind, data):
    return (len(data)+8).to_bytes(4, "big")+kind+data


def jumb(kind, label, children):
    uuid = kind+bytes.fromhex("00110010800000aa00389b71")
    return box(b"jumb", box(b"jumd", uuid+b"\x03"+label.encode()+b"\0")+children)


def manifests(tmp, alg, key, cert):
    data = b"header----payload"
    asset = tmp/"asset"
    asset.write_bytes(data)
    digest = hashlib.sha256(b"headerpayload").digest()
    assertion = jumb(b"cbor", "c2pa.hash.data", box(b"cbor", cbor({
        "alg": "sha256", "hash": digest, "pad": bytes(16), "exclusions": [{"start": 6, "length": 4}]})))
    assertions = jumb(b"c2as", "c2pa.assertions", assertion)
    label = "urn:c2pa:87dfa333-c2aa-4505-80cb-1234567890ab"
    body = cbor({"signature": "self#jumbf=/c2pa/"+label+"/c2pa.signature", "dc:title": "Example",
                 "alg": "sha256", "created_assertions": [{"url": "self#jumbf=c2pa.assertions/c2pa.hash.data",
                 "hash": hashlib.sha256(assertion[8:]).digest()}]})
    protected = cbor({1: alg, 33: cert})
    sig = sign(tmp, key, alg, cbor(["Signature1", protected, b"", body]))
    envelope = b"\xd2"+cbor([protected, {}, None, sig])
    inner = jumb(b"c2ma", label, assertions+jumb(b"c2cl", "c2pa.claim.v2", box(b"cbor", body))+
                 jumb(b"c2cs", "c2pa.signature", box(b"cbor", envelope)))
    store = jumb(b"c2pa", "c2pa", inner)
    path = tmp/"manifest.c2pa"
    path.write_bytes(store)
    assert "data hash matches" in invoke("manifest", path, asset)
    for embedded in [b"\x89PNG\r\n\x1a\n"+chunk(b"caBX", store)+chunk(b"IEND", b""),
                     b"\xff\xd8"+app(235, b"JP\0\1\0\0\0\1"+store[:500])+
                     app(235, b"JP\0\1\0\0\0\2"+store[:8]+store[500:])+b"\xff\xd9",
                     box(b"uuid", bytes.fromhex("d8fec3d61b0e483c92975828877ec481")+bytes(4)+b"manifest\0"+bytes(8)+store)]:
        path.write_bytes(embedded)
        assert "claim signature and assertions match" in invoke("stores", path)
    path.write_bytes(store)
    asset.write_bytes(b"header1234payload")
    invoke("manifest", path, asset)
    asset.write_bytes(data+b"!")
    invoke("manifest", path, asset, ok=False)
    for wrong in [store.replace(b"Example", b"Changed"), store.replace(digest, bytes(32)),
                  store[:-1], jumb(b"c2pa", "c2pa", inner+inner)]:
        path.write_bytes(wrong)
        invoke("manifest", path, ok=False)
    # RFC 7932 stream, 16-bit window, one uncompressed block and empty last block.
    plain = ((1 << 20) | ((len(inner)-1) << 4)).to_bytes(3, "little")+inner+b"\3"
    path.write_bytes(jumb(b"c2pa", "c2pa", jumb(b"c2cm", label, box(b"brob", plain))))
    assert "assertions=true" in invoke("manifest", path)


def sync(n, count=4):
    return bytes((n >> (7*i)) & 127 for i in reversed(range(count)))


def unsync(b):
    out = bytearray()
    for i, x in enumerate(b):
        out.append(x)
        if x == 255 and (i+1 == len(b) or b[i+1] == 0 or b[i+1] >= 224):
            out.append(0)
    return bytes(out)


def id3files(tmp):
    import zlib
    for version in [2, 3, 4]:
        for case, (marker, charset, bom) in enumerate([(0, "latin1", b""), (1, "utf-16-le", b"\xff\xfe"),
                    (1, "utf-16-be", b"\xfe\xff"), (2, "utf-16-be", b""), (3, "utf8", b"")]):
            if version < 4 and marker > 1:
                continue
            sample = "éÿ" if marker == 0 else "試験📷"
            title = bytes([marker])+bom+sample.encode(charset)
            picture = (b"\x00PNG" if version == 2 else b"\x00image/png\0")+b"\x03desc\0\xff\xe0\xff\0\x00"
            def frame(name, data, flag=0):
                if version == 2:
                    return name+len(data).to_bytes(3, "big")+data
                size = len(data).to_bytes(4, "big") if version == 3 else sync(len(data))
                return name+size+bytes([0, flag])+data
            first = frame(b"PIC" if version == 2 else b"APIC", unsync(picture) if version == 4 else picture,
                          2 if version == 4 else 0)
            last = frame(b"XXX" if version == 2 else b"PRIV", b"unnamed\0"+bytes(range(225)))
            if version == 2:
                mid = frame(b"TT2", title)
            elif version == 3:
                mid = frame(b"TIT2", len(title).to_bytes(4, "big")+b"\x07"+zlib.compress(title), 160)
            else:
                mid = frame(b"TIT2", b"\x07"+sync(len(title))+zlib.compress(title), 73)
            prefix = b"audio" if version == 4 else b""
            suffix = b"TAG"+bytes(125) if version == 4 else b"\xff\xfb"+bytes(range(256))
            def assemble(content):
                if version == 4:
                    data = sync(12)+b"\1\x20\5"+sync(zlib.crc32(content), 5)+content
                    flags = 80
                elif version == 3:
                    crc = zlib.crc32(content).to_bytes(4, "big")
                    data = unsync(bytes.fromhex("0000000a800000000005")+crc+content+bytes(5))
                    flags = 192
                else:
                    data = unsync(content)
                    flags = 128
                h = bytes([version, 0, flags])+sync(len(data))
                return prefix+b"ID3"+h+data+(b"3DI"+h if version == 4 else b"")+suffix
            src = tmp/"id3"
            dst = tmp/f"changed{version}.{case}"
            end = tmp/f"deleted{version}.{case}"
            src.write_bytes(assemble(first+mid+last))
            assert sample in invoke("id3", src)
            invoke("id3", src, "1", dst, "new-"+sample)
            assert "new-"+sample in invoke("id3", dst)
            invoke("id3", dst, "1", end)
            assert end.read_bytes() == assemble(first+last)
    for v in [3, 4]:
        src, dst, end = [tmp/(str(v)+name+".mp3") for name in ["src", "dst", "end"]]
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=640:duration=1",
                        "-id3v2_version", str(v), "-metadata", "title=Original 例", "-metadata", "artist=Synth",
                        "-metadata", "album=Collection", src], check=True)
        fields = invoke("id3", src).splitlines()
        index = next(row.split()[0] for row in fields if " TIT2 " in row)
        invoke("id3", src, index, dst, "changed 日本語")
        invoke("id3", dst, index, end)
        for path, expected in [(src, "Original 例"), (dst, "changed 日本語"), (end, "")]:
            title = subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "format_tags=title",
                                             "-of", "default=nw=1:nk=1", path]).decode().strip()
            assert title == expected, title
        def stream(path):
            b = path.read_bytes()
            n = sum(x << (7*i) for i, x in enumerate(reversed(b[6:10])))
            return b[10+n:]
        assert stream(src) == stream(dst) == stream(end)
        assert "Synth" in invoke("id3", end)
    print("ID3 version, encoding, CRC, compression, padding, picture and audio checks passed", flush=True)


def profiles(tmp):
    def be(n):
        return n.to_bytes(4, "big")
    def identify(data):
        p = bytearray(data)
        for k, n in [(44, 4), (64, 4), (84, 16)]:
            p[k:k+n] = bytes(n)
        return hashlib.md5(p).digest()
    header = bytearray(128)
    header[8] = 4
    header[36:40] = b"acsp"
    header[47], header[67] = 1, 2
    value = "Synthetic".encode("utf-16-be")
    mluc = b"mluc"+bytes(4)+be(2)+be(12)+b"enUS"+be(len(value))+be(40)+b"frFR"+be(len(value))+be(40)+value
    text = b"text"+bytes(4)+b"unchanged\0"
    tags = be(3)+b"desc"+be(168)+be(len(mluc))+b"dmnd"+be(168)+be(len(mluc))+b"cprt"+be(228)+be(len(text))
    data = header+tags+mluc+bytes(2)+text+bytes(2)
    data[:4] = be(len(data))
    data[84:100] = identify(data)
    src, dst, end = [tmp/(n+".icc") for n in ["profile", "changed", "deleted"]]
    src.write_bytes(data)
    assert "Some(true)" in invoke("icc", src)
    invoke("icc", src, "desc", dst, "enUS", "Example 例")
    assert "Example 例" in invoke("icc", dst)
    invoke("icc", dst, "desc", end)
    for p in [dst, end]:
        b = p.read_bytes()
        assert b[84:100] == identify(b)
        fields = {}
        for i in range(int.from_bytes(b[128:132], "big")):
            j = 132+12*i
            at = int.from_bytes(b[j+4:j+8], "big")
            n = int.from_bytes(b[j+8:j+12], "big")
            fields[b[j:j+4]] = b[at:at+n]
        assert fields[b"dmnd"] == mluc and fields[b"cprt"] == text
        if p == dst:
            assert value in fields[b"desc"]
        else:
            assert b"desc" not in fields
    print("ICC shared elements, localized strings and profile IDs passed", flush=True)


def packets(tmp):
    xml = """\ufeff<?xpacket begin="\ufeff"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<r:Description xmlns:d='http://purl.org/dc/elements/1.1/' xmlns:m="http://ns.adobe.com/xap/1.0/" m:Rating='3'>
<!-- leave untouched --><d:title><r:Alt><r:li xml:lang='x-default'>A &#x26; B</r:li>
<r:li xml:lang="ja"><![CDATA[字幕 <>]]></r:li></r:Alt></d:title>
<d:source r:resource="urn:original" /><d:format/></r:Description>
</r:RDF></x:xmpmeta>   <?xpacket end="w"?>"""
    for enc in ["utf8", "utf-16le", "utf-16be", "utf-32le", "utf-32be"]:
        src = tmp/"meta.xmp"
        src.write_bytes(xml.encode(enc))
        lines = invoke("xmp", src)
        assert "A & B" in lines and "字幕 <>" in lines
        for i, old, new, val in [(0, "m:Rating='3'", "m:Rating='5'", "5"),
                                 (3, "<![CDATA[字幕 <>]]>", "変更 &amp; &lt;", "変更 & <"),
                                 (4, "urn:original", "urn:updated", "urn:updated"),
                                 (5, "<d:format/>", "<d:format>image/png</d:format>", "image/png")]:
            dst = tmp/f"x{i}-{enc}"
            invoke("xmp", src, str(i), dst, val)
            assert dst.read_bytes() == xml.replace(old, new).encode(enc)
        remove = tmp/("delete-"+enc)
        invoke("xmp", src, "3", remove)
        assert remove.read_bytes() == xml.replace('<r:li xml:lang="ja"><![CDATA[字幕 <>]]></r:li>', '').encode(enc)
    print("XMP lexical preservation in five byte encodings passed", flush=True)


def chunk(name, data):
    import zlib
    return len(data).to_bytes(4, "big")+name+data+zlib.crc32(name+data).to_bytes(4, "big")


def app(code, data):
    return bytes([255, code])+(len(data)+2).to_bytes(2, "big")+data


def pictures(tmp):
    import zlib
    def riff(code, b):
        return code+len(b).to_bytes(4, "little")+b+bytes(len(b)%2)
    def pixels(p):
        return subprocess.check_output(["ffmpeg", "-v", "error", "-i", p, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
    icc = (tmp/"profile.icc").read_bytes()
    xml = (tmp/"meta.xmp").read_bytes().decode("utf-32be").encode()
    exif = bytes.fromhex("49492a000800000001000e010200060000001a00000000000000")+b"Hello\0"
    for ext in ["jpg", "png", "webp"]:
        base, src, dst, end, meta, geo, changed = [tmp/(n+"."+ext) for n in
            ["base", "embedded", "replace", "removed", "tiff", "geotag", "changed"]]
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=124x80:duration=1",
                        "-frames:v", "1", base], check=True)
        raw = base.read_bytes()
        if ext == "jpg":
            part = lambda n, b: app(226, b"ICC_PROFILE\0"+bytes([n, 2])+b)
            x = app(225, b"http://ns.adobe.com/xap/1.0/\0"+xml)
            other = part(2, icc[120:])+x+part(1, icc[:120])
            def build(tiff):
                return raw[:2]+(app(225, b"Exif\0\0"+tiff) if tiff else b"")+other+raw[2:]
        elif ext == "png":
            other = chunk(b"iCCP", b"ICC\0\0"+zlib.compress(icc))+chunk(b"iTXt",
                     b"XML:com.adobe.xmp\0\1\0\0\0"+zlib.compress(xml))
            def build(tiff):
                return raw[:33]+(chunk(b"eXIf", tiff) if tiff else b"")+other+raw[33:]
        else:
            def build(tiff):
                header = bytes([44 if tiff else 36, 0, 0, 0, 123, 0, 0, 79, 0, 0])
                return riff(b"RIFF", b"WEBP"+riff(b"VP8X", header)+riff(b"ICCP", icc)+raw[12:]+
                            (riff(b"EXIF", tiff) if tiff else b"")+riff(b"XMP ", xml))
        src.write_bytes(build(exif))
        ids = {row.split()[1]: row.split()[0] for row in invoke("image", src).splitlines()}
        invoke("extract", src, ids["Exif"], meta)
        assert "Hello" in invoke("exif", meta)
        invoke("gps", meta, geo, "-12123456", "170999999")
        assert "-12.123456" in invoke("gps", geo)
        invoke("exif", geo, "0", "010e", changed, "Longer replacement text")
        assert "Longer replacement text" in invoke("exif", changed)
        invoke("image", src, ids["Exif"], dst, changed)
        assert dst.read_bytes() == build(changed.read_bytes().removeprefix(b"Exif\0\0"))
        for name, expected in [("Xmp", xml), ("Icc", icc)]:
            path = tmp/(name+ext)
            invoke("extract", dst, ids[name], path)
            assert path.read_bytes() == expected
        invoke("image", dst, ids["Exif"], end)
        assert end.read_bytes() == build(None)
        assert pixels(src) == pixels(dst) == pixels(end)
        if ext == "jpg":
            current = end
            for i in range(1, 4):
                path, record, extracted = [tmp/(n+str(i)) for n in ("stage", "large", "extracted")]
                packet = xml.replace(b"urn:original", b"urn:"+bytes([96+i])*(70000*i))
                record.write_bytes(packet)
                fields = {r.split()[1]: r.split()[0] for r in invoke("image", current).splitlines()}
                index = fields["Xmp" if i == 1 else "ExtendedXmp"]
                invoke("image", current, index, path, record)
                fields = {r.split()[1]: r.split()[0] for r in invoke("image", path).splitlines()}
                invoke("extract", path, fields["ExtendedXmp"], extracted)
                assert extracted.read_bytes() == packet
                guid = hashlib.md5(packet).hexdigest().upper().encode()
                assert path.read_bytes().count(guid) == 1+(len(packet)+65457)//65458
                assert pixels(path) == pixels(src)
                current = path
            invoke("image", current, fields["Xmp"], tmp/"without.jpg")
            assert (tmp/"without.jpg").read_bytes() == build(None).replace(x, b"")
    print("JPEG, PNG and WebP exact metadata and pixel tests passed", flush=True)


def seek_targets(data):
    # Inspect every FFmpeg SeekHead entry independently, including Cues.
    def extent(at):
        width = 9-data[at].bit_length()
        n = int.from_bytes(data[at:at+width], "big")-(1 << (7*width))
        return at+width, at+width+n

    origin, _ = extent(data.index(bytes.fromhex("18538067"))+4)
    pos, end = extent(data.index(bytes.fromhex("114d9b74"), origin)+4)
    targets = {}
    while pos < end:
        if data[pos] == 191:
            _, pos = extent(pos+1)
            continue
        assert data[pos:pos+2] == bytes.fromhex("4dbb")
        at, pos = extent(pos+2)
        first, last = extent(at+2)
        key = data[first:last]
        start, stop = extent(last+2)
        address = origin+int.from_bytes(data[start:stop], "big")
        assert data[address:address+len(key)] == key
        targets[key.hex()] = address
    return targets


def movies(tmp):
    import json

    def ff(*args):
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", *args], check=True, timeout=40)

    def probe(path, title, seek=False):
        args = ["-read_intervals", "1%"] if seek else []
        out = subprocess.check_output(["ffprobe", "-v", "error", *args, "-show_data_hash", "sha256",
            "-show_packets", "-show_entries", "format_tags=title,artist:packet=stream_index,pts,dts,duration,data_hash",
            "-of", "json", path], timeout=30)
        obj = json.loads(out)
        tags = {k.lower(): v for k, v in obj["format"]["tags"].items()}
        assert tags.get("title") == title and tags["artist"] == "Synthetic", (path, tags)
        packets = [(p["stream_index"], p.get("pts"), p.get("dts"), p.get("duration"), p["data_hash"])
                   for p in obj["packets"] if p["stream_index"] < 2]
        assert len(packets) > 10
        return packets

    base, front, back = [tmp/f for f in ("av.mp4", "front.png", "back.png")]
    ff("-f", "lavfi", "-i", "testsrc2=s=96x64:r=12:d=2", "-f", "lavfi", "-i", "sine=d=2",
       "-c:v", "libx264", "-bf", "2", "-g", "6", "-c:a", "aac", base)
    for f, size in [(front, "30x18"), (back, "128x94")]:
        ff("-f", "lavfi", "-i", "testsrc2=s="+size, "-frames:v", "1", f)
    for name, options in [
        ("fast.mp4", ["-movflags", "+faststart"]), ("classic.mov", []),
        ("indexed.mov", ["-movflags", "+use_metadata_tags"]),
        ("frag.mp4", ["-movflags", "+empty_moov+frag_keyframe+default_base_moof"]),
        ("base.mp4", ["-movflags", "+empty_moov+frag_keyframe"]),
        ("picture.mp4", ["-disposition:v:1", "attached_pic"]),
        ("test.mkv", ["-attach", front, "-metadata:s:t", "mimetype=image/png", "-metadata:s:t", "filename=cover.png"]),
    ]:
        src, dst, end, pic, last = [tmp/(s+name) for s in ["source", "changed", "removed", "new", "last"]]
        extra = ["-i", front, "-map", "0", "-map", "1"] if name == "picture.mp4" else []
        title, replacement = "Movie 例", "Longer 字幕"*42
        ff("-i", base, *extra, "-c", "copy", "-metadata", "title="+title, "-metadata", "artist=Synthetic",
           *options, src)
        entries = invoke("movie", src)
        assert "0 title "+title in entries, entries
        invoke("movie", src, "0", dst, replacement)
        assert replacement in invoke("movie", dst)
        invoke("movie", dst, "0", end)
        assert " title " not in invoke("movie", end)
        checks = [(dst, replacement), (end, None)]
        if name in ["picture.mp4", "test.mkv"]:
            for f in [src, dst, end]:
                assert "image/png" in invoke("movie", f) and front.read_bytes() in f.read_bytes()
            invoke("movie", end, "0", pic, back)
            assert back.read_bytes() in pic.read_bytes() and front.read_bytes() not in pic.read_bytes()
            invoke("movie", pic, "0", last)
            assert invoke("movie", last) == "" and back.read_bytes() not in last.read_bytes()
            checks += [(pic, None), (last, None)]
        if name == "test.mkv":
            big, expanded = tmp/"large.png", tmp/"large.mkv"
            ff("-f", "lavfi", "-i", "testsrc2=s=320x240", "-frames:v", "1", "-compression_level", "0", big)
            invoke("movie", src, "1", expanded, big)
            assert seek_targets(src.read_bytes())["1c53bb6b"] < 65536
            assert seek_targets(expanded.read_bytes())["1c53bb6b"] > 131072
            assert "1941a469" not in seek_targets(last.read_bytes())
            checks.append((expanded, title))
            multiple, single = tmp/"two.mkv", tmp/"one.mkv"
            ff("-i", base, "-c", "copy", "-metadata", "title="+title, "-metadata", "artist=Synthetic",
               "-attach", front, "-attach", back,
               "-metadata:s:t:0", "mimetype=image/png", "-metadata:s:t:0", "filename=cover.png",
               "-metadata:s:t:1", "mimetype=image/png", "-metadata:s:t:1", "filename=cover_small.png", multiple)
            assert invoke("movie", multiple).count("image/png") == 2
            invoke("movie", multiple, "1", single)
            assert invoke("movie", single).count("image/png") == 1
            assert front.read_bytes() not in single.read_bytes() and back.read_bytes() in single.read_bytes()
            assert probe(multiple, title) == probe(single, title)
        for seek in [False, True]:
            expected = probe(src, title, seek)
            for f, wanted in checks:
                assert probe(f, wanted, seek) == expected, (name, f, seek)
        print(name, "title, artwork, packet hashes, timestamps and seek passed", flush=True)


def test(tmp):
    movies(tmp)
    packets(tmp)
    profiles(tmp)
    pictures(tmp)
    id3files(tmp)
    signatures(tmp)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_metadata"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory))
