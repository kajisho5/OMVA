# OMVA Specification for Pictures and Animations v0.4 Draft

Created 2027-01-02. This document states how the components read and write pictures in JPEG, PNG, GIF, WebP and JPEG 2000: files with a single picture, such as photos, also in 20 formats that only files have (§3.2), animations in GIF, PNG and WebP, and movies whose pictures are coded one by one (Motion JPEG, PNG, FFV1). Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/jpeg/`, `src/png/`, `src/gif/`, `src/webp/`, `src/jpeg2000/`, `src/ffv1/` and `src/image_formats/` (the formats), `src/images.rs` (pictures for the components) and `src/frame.rs` (writing).

## 1. The Design

**A file with a single picture is read as a movie that shows this picture and has no duration.** probe describes it with the same fields as a movie, and frame converts it, turns it and writes it with the rules it already has. Programs that work with time refuse it (§3).

What a picture file states about its appearance is either applied or named. A photo that lies on its side, or whose colours are wrong, without a word about it in the report, would be a wrong result that is reported as a success.

## 2. Evidence

| Question | Source |
|---|---|
| The coding of JPEG | [ITU-T T.81](https://www.w3.org/Graphics/JPEG/itu-t81.pdf) |
| What the samples of a JPEG mean | [ITU-T T.871](https://www.itu.int/rec/T-REC-T.871) (JFIF), and [ITU-T T.872](https://www.itu.int/rec/T-REC-T.872) §6.1 and §6.5.3 for files with the marker of Adobe |
| PNG | [PNG Specification (Third Edition)](https://www.w3.org/TR/png-3/), RFC 1950, RFC 1951 |
| GIF | The [GIF89a specification](https://www.w3.org/Graphics/GIF/spec-gif89a.txt). It does not describe the repetition, which the block `NETSCAPE2.0` states |
| WebP | [RFC 9649](https://www.rfc-editor.org/rfc/rfc9649), and RFC 6386 for its lossy pictures |
| JPEG 2000 | ITU-T T.800, Annex I of which describes the JP2 file |
| FFV1 | [RFC 9043](https://www.rfc-editor.org/rfc/rfc9043) |
| The orientation, several pictures in one file | Exif (CIPA DC-008, tag 0112) and the Multi-Picture Format (CIPA DC-007). Their texts were **not** opened. The values 1 to 8 are from general knowledge, and were compared with Pillow and with the turns of ffmpeg |
| The formats of §3.2 | The specifications that `docs/tasks/image-formats-full-progress.md` lists, such as [TIFF 6.0](https://www.itu.int/itudoc/itu-t/com16/tiff-fx/docs/tiff6.pdf), [OpenEXR File Layout](https://openexr.com/en/latest/OpenEXRFileLayout.html), [Radiance File Formats](https://floyd.lbl.gov/radiance/refer/filefmts.pdf), ITU-T T.87 and the pages of Netpbm, Adobe and Microsoft. The text of SMPTE ST 268 (DPX) was **not** opened; its fields are those of a description |
| The values of sRGB for amounts of light | IEC 61966-2-1, by its published formula |
| Real files | Files of ffmpeg 9.1, Pillow 13.0.0 and ImageMagick 6.9.12 (§7). No photos of cameras or telephones were available |

## 3. Files with a Single Picture

1. The first bytes decide: FF D8 FF is JPEG, 89 50 4E 47 0D 0A 1A 0A is PNG, "GIF8" is GIF, "RIFF" with "WEBP" at offset 8 is WebP, and the signature of JP2 with the brand `jp2 `, or FF 4F FF 51, is JPEG 2000 (probe-spec.md §3). The name does not count
2. The file is a movie with one video track, which has one sample and shows it from 0 on. The codec is `mjpeg`, `png`, `gif`, `webp` or `jpeg2000`. **Duration, bit rate and frame rate are omitted in every report**, because a picture has none
3. The Exif orientation of a JPEG, a WebP, or a PNG with an `eXIf` chunk, becomes the matrix of the track. So probe states `rotation`, `mirrored`, `display_width` and `display_height` for a photo as for a movie. Other values than 1 to 8, and damaged Exif data, mean 1. The standard of PNG advises not to rely on Exif data, because a program may have turned the pixels and left the data. ffmpeg and the browsers turn the picture all the same, and so does OMVA
4. Bytes behind the picture are not used, and count as `unrecognized_bytes`. Cameras put previews and films there. If the file says by the Multi-Picture Format that other pictures follow, the first one is used
5. `left_out` names what the file states and the components do not use: `Exif`, `XMP`, `ICC profile`, `comment` and `texts`, and for PNG `gamma` (`gAMA`) and `primaries` (`cHRM`), if they are not those of sRGB and no `cICP`, `iCCP` or `sRGB` stands above them. For GIF there are `comment` and `application data`. For JP2 there are `resolution`, `XML`, `UUID data`, `statement about rights`, `further statement about the colours` and `unknown boxes`. The comment in the codestream of JPEG 2000, in which encoders write their names, is not named. The report of every component that reads the file has this list. **An ICC profile is not applied.** The colours of a picture with one for a wide gamut are taken for those of the usual one
6. The numbers of pixels per length in the JFIF marker (T.871 §10.1) or in `pHYs` say which shape a pixel has: width : height is the number down : the number across. GIF states the shape itself: (value + 15) / 64. If it is not a square, the track gets a `pasp` box
7. Only probe, analyze and frame accept such a file. Every component that needs a time refuses it with unsupported_format / unsupported_format
8. Refused, with unsupported_format, are: an animated PNG, several JPEG pictures one behind the other without a statement that they belong together (a raw stream of Motion JPEG, which does not say when its pictures are shown), more than 65,535 pixels in a direction (dimensions_exceeded), and files of more than 1 GiB

### 3.1 Animations in GIF, PNG and WebP

1. A file with several pictures is a movie. Each picture is a sample that is shown for the duration in the file, and the components that decode pictures accept it
2. **Animated PNG** is the third edition of the PNG standard, §11.3.6 and §13.10. If the picture that programs without animation show is not a part of it, it is left out and named. probe calls the file `apng`. The numbers in its chunks have to follow each other without a gap, and there have to be as many pictures as it states
3. **A duration of 0.01 s or less counts as 0.1 s.** Browsers do the same with files that ask for more pictures than a screen shows (RFC 9649 §2.7.1.1 mentions it). ffmpeg 9.1 does so, too, except for pictures in GIF with exactly 0.01 s, which keep it. `left_out` then has an entry that says so
4. The repetition is not applied, because a movie has an end. `left_out` names it: `repetition without end`, `repetition (once)` or `repetition (5 times)`. GIF counts the repetitions, and PNG and WebP how often the pictures are shown in all
5. A sample is a part of a picture, which is drawn over the one before as the file says. What frame returns is the whole picture on the screen. Decoding can begin with a sample that covers everything, and such samples are the key frames
6. **The ground that no picture covers**: in PNG it is transparent. In WebP it is, too, and the background colour in the file is ignored, as RFC 9649 §2.7.1.1 allows and browsers and ffmpeg do. In GIF it has the background colour, if the file has a table of colours for all pictures. If the picture at the beginning or the one to be removed has a transparent colour, the ground is transparent. ffmpeg does the same. Browsers always show it transparent
7. No format for movies has samples in GIF, animated PNG or WebP, so such a track cannot be copied. remux, cut and join refuse it with unsupported_format / unsupported_codec. convert makes H.264 of it if nothing is transparent, and another animation in any case (convert-spec.md §11)

### 3.2 Formats That Only Files Have

| Name of the codec and of the format | What is read | What frame writes |
|---|---|---|
| `bmp` | All headers of OS/2 and Windows, 1 to 32 bits, palettes, run lengths, masks | 24 bits, or 32 with alpha |
| `tiff` | Strips and tiles, 1 to 16 bits and real numbers, palettes, alpha, YCbCr; LZW, DEFLATE, PackBits, Groups 3 and 4 | LZW |
| `targa` | Colours, gray, palettes, run lengths | Run lengths |
| `pbm`, `pgm`, `ppm`, `pam`, `pfm` | Text and bytes, up to 16 bits; real numbers | All but PFM, with bytes |
| `qoi` | All | All |
| `dpx` | One element of gray, RGB, RGBA or ABGR with 8 to 16 bits, or with real numbers of 32 | 8 bits |
| `exr` | One part with lines or tiles, half, real and whole numbers; RLE, ZIP, ZIPS, PIZ or no compression | Half numbers, ZIP |
| `hdr` | RGBE in all directions | Nothing: 8 bits of the picture would not come back |
| `dds` | The first picture: masks, DX10, BC1 to BC3 | 32 bits |
| `pcx`, `sgi` | Palettes and colours, with and without run lengths | Run lengths |
| `psd` | The picture that all layers make together: gray, palettes, RGB, 8 to 32 bits | PackBits |
| `jpegls` | Gray and RGB with 2 to 16 bits | Without loss |
| `ico` | The largest picture, as BMP or PNG | One picture of up to 256 x 256 |
| `xbm`, `xpm` | All | XBM for black and white alone; XPM without half transparent pixels |

1. The first bytes decide, as in §3. XBM has the three words `#define`, `_width` and `_height` in its first KiB. TGA has no signature: every field of its header has to make sense, and the file has to end with the signature of newer files, or, if nothing is compressed, where the picture does
2. The whole picture is decoded when the file is opened, so a damaged file is an error in probe, too
3. Values are those of sRGB unless the format says otherwise. **OpenEXR, Radiance and DPX with linear values state amounts of light**, which become values of sRGB (IEC 61966-2-1). What is darker than black or brighter than a screen's white counts as black or white, and `left_out` says so with the largest value. ffmpeg 9.1 takes the amounts for values, and its pictures are too dark
4. DPX with logarithms (printing density, or film) is unsupported_format, because there is more than one way to develop it. Real numbers in TIFF, PSD, PFM, DDS, and DPX that does not call them linear, are taken for values of sRGB, and `left_out` says that the file does not. The codes of black and white in DPX count if they are stated. 32 bits are real numbers there (SMPTE 268M), but whole ones in files of ImageMagick, and `left_out` says which were assumed. QOI can say that its values are amounts of light
5. Pixels that are not squares follow from `pixelAspectRatio` (OpenEXR), `PIXASPECT` (Radiance), the header (DPX) and the resolution (TIFF). The orientation of TIFF is applied. What is seen of OpenEXR is its display window: what the samples do not cover is black, or transparent if there is an alpha, and `left_out` names samples outside of it
6. `left_out` names `ICC profile`, `chromaticities`, `EXPOSURE`, `COLORCORR`, `PRIMARIES`, layers, further channels of PSD, the smaller copies in DDS and the smaller pictures of an icon, unless they are the usual ones or do not change anything
7. Pictures of more than 2²⁴ pixels are refused, and so are files with several pictures (TIFF, OpenEXR), TIFF with JPEG inside, CMYK and Lab, PSD with 1 bit or with a prediction in ZIP, OpenEXR with several resolutions, and its compressions with loss
8. **Alpha counts only where the file calls it that**: in PSD if the number of layers is negative, and in TGA if the header states bits for it. Otherwise the picture is opaque, and `left_out` names the channel. Gray TGA with 16 bits that does not say what the second byte is, is refused. OpenEXR has colours multiplied by their alpha, so they are divided by it when reading and multiplied when writing. A fully transparent pixel has no colour left then
9. Values of 8 bits stay as they are. All others get 16 bits for the components, which round them to 8 where they write 8

## 4. Decoding

1. In movies, the sample entry is `jpeg` or `png `, or `mp4v` with the object type 0x6C or 0x6D. Matroska has `V_MJPEG`, and for PNG only the codes of Windows (matroska-spec.md §5). JPEG 2000 has `mjp2` or `mp4v` with 0x6E, which are not decoded yet. Every sample of JPEG and PNG is a whole picture and a key frame, so the pictures are decoded side by side
2. **JPEG**: 8 bits, Huffman coding, baseline, extended and progressive, with one or three components and 4:2:0, 4:2:2, 4:4:0 or 4:4:4. Motion JPEG can leave out the Huffman tables, and then those of T.81 §K.3 hold
3. The colours of a JPEG are those of BT.601 with all values from 0 to 255 (T.871 §7), and the samples of colour lie in the middle of those of luma (T.871 §9). Three components are R, G and B if the marker of Adobe says so, or if they have these letters as names and there is no marker at all. If the picture has no marker of T.871, the matrix that the movie states counts
4. **PNG**: every combination of bits and kinds of colour of the standard, and interlacing. The planes are G, B and R with all values, unless `cICP` says that black is 16. Of `cICP`, `iCCP` and `sRGB` only the first one that is there counts (§4.3 of the standard)
5. 16 bits are rounded to 8 where a component works with 8: v × 255 / 65535, so that 200 × 257 is 200 again (video-decode-backend-spec.md §7.8)
6. **Transparency**: if at least one pixel is not opaque, frame writes a PNG or WebP with alpha. black and convert refuse the picture with unsupported_format / unsupported_format, because it depends on what is behind it. A picture whose pixels are all opaque counts as one without alpha
7. Damage is an error, and no picture is returned: a file that ends too early, a code that does not exist, a wrong CRC or Adler-32
8. **GIF**: every picture of the standard, also interlaced. A picture whose data lack the code for their end is accepted if all pixels are there. Text that the player would have to draw is refused
9. **WebP**: lossy and lossless pictures, with and without alpha. The planes of a lossy picture without transparent pixels are those of VP8: BT.601, and black is 16. All others are G, B and R
10. **JPEG 2000**: gray, sRGB and sYCC with 1 to 16 bits, without loss (5/3) and with loss (9/7), palettes, and alpha. 4:2:0, 4:2:2 and 4:4:0 are accepted. **sYCC has all values from 0 to 255** (IEC 61966-2-1, Amendment 1), although ffmpeg takes black for 16. A codestream without a file around it says nothing about its colours: three components of the same size count as R, G and B. A picture with more channels than colours is refused unless the file says that the further one is alpha
11. **FFV1**: versions 0, 1 and 3, with 8 to 16 bits, gray, 4:2:0, 4:2:2, 4:4:0, 4:4:4, and G, B and R, with and without alpha. The sample entry is `FFV1` with the configuration in `glbl`, and Matroska has `V_FFV1` (matroska-spec.md §5). Checksums are compared. The range of the samples is that of the container. Without a statement it is the limited one, and for gray the full one, because ffmpeg writes its gray pictures this way

Refused are arithmetic coding, lossless and hierarchical JPEG, 12 bits, CMYK, other subsampling such as 4:1:1, two JPEG pictures in one sample (the fields of an interlaced picture), also with zeros or FF bytes between them, a JPEG with half of the rows that the sample entry states (one field), and the entries `mjpa` and `mjpb` of QuickTime. The limits are 2²² blocks for a JPEG, which is about 178 million pixels in 4:2:0 and 89 million in 4:4:4, 2²¹ for a progressive one, whose coefficients are all needed until its end, and 256 MiB of pixels for a PNG, with 4 or 8 bytes each. A picture in GIF or WebP can have 2²⁶ pixels, one in JPEG 2000 2²⁶ samples in all its components, and one in FFV1 2²⁴ pixels. Extensions of JPEG 2000 (Parts 2 and 15), pictures that do not begin at the origin of the grid, several precincts, regions of interest, signed samples components with different numbers of bits, and R, G and B with different sizes are refused, and so are 4:1:0 and 4:1:1 in FFV1.

## 5. Writing

frame-extract-spec.md §7 states what frame writes. How the bytes come about:

- **PNG**: the filter of each row is the one with the smallest sum of absolute values. DEFLATE looks for repetitions within 32,768 bytes, and codes each block of up to 65,535 bytes in the smallest of the three ways
- **JPEG**: the tables for the quality 50 are those of T.81 §K.1. Below 50 the steps are multiplied by 50 / quality, above it by (100 − quality) / 50, and lie between 1 and 255. The Huffman tables are those of T.81 §K.3
- **The limit for the check of a JPEG** (frame-extract-spec.md §9): the transform keeps the sum of squares, and each coefficient is rounded by half a step at most. So the mean of the squared differences is at most the mean of a quarter of the squared steps. The rounding of samples adds 1 to its root
- **WebP**: the lossless kind, with alpha if the picture has it
- **JPEG 2000**: a JP2 file with R, G and B, without loss (5/3). It has no alpha, so transparent pictures are refused
- **The formats of §3.2**: as the table says. OpenEXR gets amounts of light, which the check turns back. A picture that the format cannot hold, such as a transparent one in PPM or a coloured one in PGM, is refused
- The same pixels give the same bytes on every system

Single pictures have no thumbnails, no Exif data and no statement about their colours.

## 6. Comparison with ffmpeg

ffmpeg 9.1, on 5 real movies, the first picture of each:

| | OMVA | ffmpeg 9.1 |
|---|---|---|
| The same pixels as PNG | 1.00, 1.05, 1.05, 1.06 times the bytes, and 0.98 times for one | 1 |
| JPEG with the same PSNR of luma | 0.93 to 1.56 times the bytes, 1.2 times in the middle | 1 |
| Time for a PNG | 0.02 to 0.33 s | 0.03 to 0.40 s |
| Time for a JPEG | 0.01 to 0.09 s | 0.02 to 0.06 s |
| A film of a telephone that was held upright | Upright | Upright |
| A picture with the name .webp | WebP without loss | WebP with loss |
| A JPEG 2000 picture in sYCC | The same colours as OpenJPEG | Paler or stronger colours, because black is taken for 16 |
| A GIF into MP4 | H.264, or an error if it has transparent pixels | H.264, and transparent pixels get a colour without a message |
| `--time` of a picture behind the last one | The last picture | No file, and exit code 0 |
| An animated PNG, a numbered series of pictures | Refused | Read |

OMVA is behind in the size of JPEG files. Huffman tables that are made for the picture would save a part of it.

## 7. Verification

- JPEG: 400 random files of Pillow with all kinds of subsampling, baseline and progressive, differ from the decoder of Pillow (libjpeg-turbo) by 1 at most in a sample. T.81 allows this
- PNG: 1,200 random files with all kinds of colours, bits, filters and interlacing are the same as with Pillow
- GIF: 270 random animations with all ways of drawing over one another, transparent pixels and durations give the same pictures and times as ffmpeg and Pillow
- WebP, JPEG 2000 and FFV1: files of ffmpeg and Pillow with every kind of picture that §4 lists. Without loss they are the same, and with loss they differ by what the conversion of colours rounds
- The formats of §3.2: `tests/picture-files/run_tests.py` reads 112 files of ffmpeg with all layouts of pixels that it writes and compares all pixels with what ffmpeg decodes, and ffmpeg reads 15 formats that frame has written. Of 409 further files of ffmpeg, Pillow and ImageMagick in 21 formats 396 were read and 13 refused. 390 agree with at least one of the three programs within 2 of 255. The others are TIFF with fewer samples of chroma, within 4 of Pillow (ffmpeg is up to 149 away), and BMP with 4 bits, whose white is 255 here and 240 in ffmpeg and ImageMagick. 9,000 damaged files led to no crash
- 9,500 damaged GIF, WebP, JPEG 2000 and FFV1 files led to a picture or to an error, and never to a crash
- `tests/frame/images.py` puts PNG and Exif data together itself, and compares with the pixels that went in. JPEG is compared with ffmpeg in both directions
- **Not verified**: the official conformance data for JPEG (ITU-T T.83), which has to be bought, and photos of real cameras. Of the 101 files for JPEG 2000 (ITU-T T.803) 40 are the same as the reference data, 8 differ by no more than the standard allows, and 53 are refused, most of them for what §4 names (`docs/tasks/jpeg2000-check-2.md`; this run was not repeated for v0.3). No camera, scanner or film recorder has written any of the files for §3.2

## 8. Open Issues

- Several pictures in a TIFF
- Motion JPEG 2000
- ICC profiles, and pictures with a high dynamic range
- A numbered series of pictures as the input of convert, and a picture as a part of a film. Both need a duration that the user states
- Several pictures in one file (Multi-Picture Format), and gain maps of telephones

## Change History

- v0.4 (2027-01-02): animated PNG is read (§3.1). convert writes animations (convert-spec.md §11)
- v0.3 (2027-01-02): 20 further formats of files (§3.2). JPEG 2000 reads more kinds of files. Corrected: 16 bits with all values, such as those of PNG, came out one too high from the middle of the range on when they were rounded to 8
- v0.2 (2027-01-02): GIF, WebP, JPEG 2000 and FFV1
- v0.1 (2027-01-02): first version
