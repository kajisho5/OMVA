# OMVA Specification for Pictures in JPEG and PNG v0.1 Draft

Created 2027-01-02. This document states how the components read and write JPEG and PNG: files with a single picture, such as photos, and movies whose pictures are coded one by one (Motion JPEG, PNG). Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/jpeg/` and `src/png/` (the formats), `src/images.rs` (pictures for the components) and `src/frame.rs` (writing).

## 1. The Design

**A file with a single picture is read as a movie that shows this picture and has no duration.** probe describes it with the same fields as a movie, and frame converts it, turns it and writes it with the rules it already has. Programs that work with time refuse it (§3).

What a picture file states about its appearance is either applied or named. A photo that lies on its side, or whose colours are wrong, without a word about it in the report, would be a wrong result that is reported as a success.

## 2. Evidence

| Question | Source |
|---|---|
| The coding of JPEG | [ITU-T T.81](https://www.w3.org/Graphics/JPEG/itu-t81.pdf) |
| What the samples of a JPEG mean | [ITU-T T.871](https://www.itu.int/rec/T-REC-T.871) (JFIF), and [ITU-T T.872](https://www.itu.int/rec/T-REC-T.872) §6.1 and §6.5.3 for files with the marker of Adobe |
| PNG | [PNG Specification (Third Edition)](https://www.w3.org/TR/png-3/), RFC 1950, RFC 1951 |
| The orientation, several pictures in one file | Exif (CIPA DC-008, tag 0112) and the Multi-Picture Format (CIPA DC-007). Their texts were **not** opened. The values 1 to 8 are from general knowledge, and were compared with Pillow and with the turns of ffmpeg |
| Real files | Files of ffmpeg 9.1, Pillow 13.0.0 and ImageMagick 6.9.12 (§7). No photos of cameras or telephones were available |

## 3. Files with a Single Picture

1. The first bytes decide: FF D8 FF is JPEG, and 89 50 4E 47 0D 0A 1A 0A is PNG (probe-spec.md §3). The name does not count
2. The file is a movie with one video track, which has one sample and shows it from 0 on. The codec is `mjpeg` or `png`. **Duration, bit rate and frame rate are omitted in every report**, because a picture has none
3. The Exif orientation of a JPEG, or of a PNG with an `eXIf` chunk, becomes the matrix of the track. So probe states `rotation`, `mirrored`, `display_width` and `display_height` for a photo as for a movie. Other values than 1 to 8, and damaged Exif data, mean 1. The standard of PNG advises not to rely on Exif data, because a program may have turned the pixels and left the data. ffmpeg and the browsers turn the picture all the same, and so does OMVA
4. Bytes behind the picture are not used, and count as `unrecognized_bytes`. Cameras put previews and films there. If the file says by the Multi-Picture Format that other pictures follow, the first one is used
5. `left_out` names what the file states and the components do not use: `Exif`, `XMP`, `ICC profile`, `comment` and `texts`, and for PNG `gamma` (`gAMA`) and `primaries` (`cHRM`), if they are not those of sRGB and no `cICP`, `iCCP` or `sRGB` stands above them. The report of every component that reads the file has this list. **An ICC profile is not applied.** The colours of a picture with one for a wide gamut are taken for those of the usual one
6. The numbers of pixels per length in the JFIF marker (T.871 §10.1) or in `pHYs` say which shape a pixel has: width : height is the number down : the number across. If it is not a square, the track gets a `pasp` box
7. Only probe, analyze and frame accept such a file. Every component that needs a time refuses it with unsupported_format / unsupported_format
8. Refused, with unsupported_format, are: an animated PNG, several JPEG pictures one behind the other without a statement that they belong together (a raw stream of Motion JPEG, which does not say when its pictures are shown), more than 65,535 pixels in a direction (dimensions_exceeded), and files of more than 1 GiB

## 4. Decoding

1. In movies, the sample entry is `jpeg` or `png `, or `mp4v` with the object type 0x6C or 0x6D. Matroska has `V_MJPEG`, and for PNG only the codes of Windows (matroska-spec.md §5). Every sample is a whole picture and a key frame, so the pictures are decoded side by side
2. **JPEG**: 8 bits, Huffman coding, baseline, extended and progressive, with one or three components and 4:2:0, 4:2:2, 4:4:0 or 4:4:4. Motion JPEG can leave out the Huffman tables, and then those of T.81 §K.3 hold
3. The colours of a JPEG are those of BT.601 with all values from 0 to 255 (T.871 §7), and the samples of colour lie in the middle of those of luma (T.871 §9). Three components are R, G and B if the marker of Adobe says so, or if they have these letters as names and there is no marker at all. If the picture has no marker of T.871, the matrix that the movie states counts
4. **PNG**: every combination of bits and kinds of colour of the standard, and interlacing. The planes are G, B and R with all values, unless `cICP` says that black is 16. Of `cICP`, `iCCP` and `sRGB` only the first one that is there counts (§4.3 of the standard)
5. 16 bits are rounded to 8 where a component works with 8
6. **Transparency**: if at least one pixel is not opaque, frame writes a PNG with alpha. black and convert refuse the picture with unsupported_format / unsupported_format, because it depends on what is behind it. A picture whose pixels are all opaque counts as one without alpha
7. Damage is an error, and no picture is returned: a file that ends too early, a code that does not exist, a wrong CRC or Adler-32

Refused are arithmetic coding, lossless and hierarchical JPEG, 12 bits, CMYK, other subsampling such as 4:1:1, two JPEG pictures in one sample (the fields of an interlaced picture), also with zeros or FF bytes between them, a JPEG with half of the rows that the sample entry states (one field), and the entries `mjpa` and `mjpb` of QuickTime. The limits are 2²² blocks for a JPEG, which is about 178 million pixels in 4:2:0 and 89 million in 4:4:4, 2²¹ for a progressive one, whose coefficients are all needed until its end, and 256 MiB of pixels for a PNG, with 4 or 8 bytes each.

## 5. Writing

frame-extract-spec.md §7 states what frame writes. How the bytes come about:

- **PNG**: the filter of each row is the one with the smallest sum of absolute values. DEFLATE looks for repetitions within 32,768 bytes, and codes each block of up to 65,535 bytes in the smallest of the three ways
- **JPEG**: the tables for the quality 50 are those of T.81 §K.1. Below 50 the steps are multiplied by 50 / quality, above it by (100 − quality) / 50, and lie between 1 and 255. The Huffman tables are those of T.81 §K.3
- **The limit for the check of a JPEG** (frame-extract-spec.md §9): the transform keeps the sum of squares, and each coefficient is rounded by half a step at most. So the mean of the squared differences is at most the mean of a quarter of the squared steps. The rounding of samples adds 1 to its root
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
| A picture with the name .webp | Refused, as it cannot be written yet | WebP |
| `--time` of a picture behind the last one | The last picture | No file, and exit code 0 |
| An animated PNG, a numbered series of pictures | Refused | Read |

OMVA is behind in the size of JPEG files. Huffman tables that are made for the picture would save a part of it.

## 7. Verification

- JPEG: 400 random files of Pillow with all kinds of subsampling, baseline and progressive, differ from the decoder of Pillow (libjpeg-turbo) by 1 at most in a sample. T.81 allows this
- PNG: 1,200 random files with all kinds of colours, bits, filters and interlacing are the same as with Pillow
- `tests/frame/images.py` puts PNG and Exif data together itself, and compares with the pixels that went in. JPEG is compared with ffmpeg in both directions
- **Not verified**: the official conformance data for JPEG (ITU-T T.83), which has to be bought, and photos of real cameras

## 8. Open Issues

- Other formats: GIF, WebP, JPEG 2000, and animated PNG
- ICC profiles, and pictures with a high dynamic range
- A numbered series of pictures as the input of convert, and a picture as a part of a film. Both need a duration that the user states
- Several pictures in one file (Multi-Picture Format), and gain maps of telephones

## Change History

- v0.1 (2027-01-02): first version
