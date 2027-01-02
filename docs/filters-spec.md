# OMVA Filters Specification v0.1 Draft

Created 2027-01-02. Filters change the samples of the pictures and of the sound while convert encodes them (convert-spec.md). This document says how a request names them, what they mean for the samples of a movie, and where they begin and end. Error codes are those of the OMVA Error Taxonomy Registry 0.13.

Status: Draft. Reference implementation: `src/filters/recipe.rs` and `src/filters_sound/recipe.rs` (requests, times, colours), `src/filters/` and `src/filters_sound/` (the filters themselves).

## 1. Interface

```
convert <input> --output <path> [--filter "<name> [<argument>=<value> ...]" ...]
                                [--sound-filter "<name> [<argument>=<value> ...]" ...]
convert --list-filters
```

- Both options can be given up to 64 times. The filters work in the order in which they are written
- A value with spaces stands in double quotation marks: `--filter 'overlay input="my logo.png" x=20 y=20'`
- `from` and `to` are times of the movie in seconds. Every filter has them. It changes the pictures that are shown from `from` on and before `to` (default: all). For sound, see §5
- `--list-filters` writes JSON with the name, the description and the arguments of every filter, with their types, ranges and defaults. A program that makes requests needs nothing else
- Filters are a change by themselves: `--filter` alone is enough for a request. Pictures are encoded again with `--qp`, sound with `--sound-bit-rate`
- A wrong name, argument or value is invalid_argument / invalid_filter, before anything is written. The message names what would be right. A value is never moved into its range

## 2. Order of the Work

The pictures are decoded, turned upright, cut, scaled and placed as the request says (convert-spec.md §5), and then the filters see them. So places and sizes in a filter are those of the output as it is shown. Subtitles are drawn last and no filter changes them.

The sound is decoded, filtered, and then gets its volume. `--loudness` is about the sound behind the filters. `input_lufs` and `input_true_peak_dbtp` in the report are those in front of them.

## 3. Filters for Pictures

| Name | Arguments | What it does | In ffmpeg |
|---|---|---|---|
| **Over each other** | | | |
| `overlay` | `input` (required), `x`, `y`, `opacity`, `mode` | A picture from a file lies over the movie, with its transparency. `x` and `y` are where its upper left corner lies, and may be negative. `mode`: normal, multiply, screen, difference, darken, lighten | `overlay` |
| `chroma_key` | `input` (required), `red`, `green`, `blue`, `inner`, `outer`, `spill` | A picture from a file lies behind the movie, where the movie has the given colour (default green). It has the size of the movie | `chromakey`, `colorkey` |
| `despill` | `red`, `green`, `blue`, `spill` | Takes the reflection of the background's colour away | `despill` |
| `fade_in`, `fade_out` | `length` (required), `red`, `green`, `blue` | The movie comes out of a colour (default black), or goes into it. Before and behind, the colour stays | `fade` |
| `fade` | `amount`, `red`, `green`, `blue` | An even share of a colour |  |
| `grid`, `border` | `step_x`, `step_y`, `thickness`, `red`, `green`, `blue` | Lines at even distances, or around the picture (default white) | `drawgrid` |
| **Colours and brightness** | | | |
| `brightness`, `contrast`, `gamma`, `saturation` | `offset`, `factor`, `gamma`, `factor` | `brightness` adds, `contrast` stretches around the middle | `eq` |
| `levels`, `curve` | `black`, `white`, `low`, `high`; `points` | `points` are pairs such as `0:0,0.5:0.7,1:1`, with straight lines between them | `colorlevels`, `curves` |
| `mixer`, `balance` | `m00` to `m22`; `red`, `green`, `blue` | Each colour out of the three, or an offset for each | `colorchannelmixer` |
| `hue`, `vibrance`, `temperature`, `exposure` | `angle`; `amount`; `temperature` in kelvins; `stops` | Turn the colours, strengthen the weak ones, warmer or colder, lighter or darker | `hue`, `vibrance`, `colortemperature`, `exposure` |
| `lut` | `file` (required) | A colour table in the form of Adobe (`.cube`) with one or three dimensions, as cameras and grading programs write it. Three dimensions are interpolated in tetrahedra | `lut1d`, `lut3d` |
| `keep_hsv`, `keep_luma`, `monochrome`, `pseudocolor`, `stretch` |  | Only one colour or brightness keeps its colour, none does, brightness as colour, the full range for each colour | `hsvhold` |
| **Sharper, softer, cleaner** | | | |
| `box_blur`, `gaussian_blur`, `miniature` | `radius`; `radius`, `sigma`; `first`, `last`, `falloff`, `radius` | `miniature` keeps a band sharp | `avgblur`, `boxblur`, `gblur` |
| `sharpen`, `convolve`, `sobel`, `dilate`, `erode`, `median` | `radius`, `sigma`, `gain`; `kernel` of nine numbers | Edges, and the greatest, smallest and middle of nine samples | `unsharp`, `convolution`, `sobel`, `dilation`, `erosion`, `median` |
| `denoise`, `bilateral`, `non_local_means`, `bm3d`, `haar`, `dct`, `deband`, `deblock` | see the list | Less noise, smoother gradients, smaller block edges. `bm3d`, `haar` and `dct` work with very small blocks and remove only fine noise | `bilateral`, `nlmeans`, `deblock` |
| `remove_logo` | `x`, `y`, `width`, `height` | A rectangle is calculated from what surrounds it | `delogo` |
| `noise` | `amplitude` (0 to 255), `seed` | Other noise in each picture. The same `seed` gives the same movie | `noise` |
| **Shape** | | | |
| `rotate`, `zoom`, `shear`, `scroll`, `lens`, `perspective` | see the list | About the centre. `rotate` fills with a colour (default black), `perspective` as well, `scroll` comes in at the other side, the others repeat the edge | `rotate`, `shear`, `scroll`, `lenscorrection`, `perspective` |
| `vignette`, `mosaic` | `amount`, `red`, `green`, `blue`; `size` | Darker edges; squares of one colour | `vignette`, `pixelize` |

The last column names the filters of ffmpeg with the same purpose. Their arguments have other names and sometimes other definitions.

## 4. The Samples of the Pictures

- Filters for colours and shapes work on R, G and B with 16 bits. 0 is black and the greatest value is the white of the movie. The matrix and the range are those that the movie states. Where the file (`colr`) and the stream disagree, the file counts, as in players. If neither states them, they are what convert assumes (convert-spec.md §5.3). Matrices other than those of BT.709, BT.601 and BT.2020 are unsupported_format / unsupported_color_matrix
- Filters against noise and for blocks, `median`, `monochrome` and `remove_logo` work on the samples of Y, Cb and Cr themselves
- **A sample that no filter changes stays as it was**, bit by bit. The way through R, G and B changes nothing by itself. Y belongs to its pixel, Cb and Cr to their four pixels: they are calculated again only if one of these changed
- Each pixel takes the Cb and Cr that lie nearest to it. When a filter makes the picture larger, edges of colour can show steps of two pixels
- Values above white and below black are cut off where a filter changes a pixel
- Movies with high dynamic range (PQ, HLG) are refused: the same numbers would mean something else there
- With `--rate`, a picture that is shown several times is filtered for each of these times, so that a fade goes on evenly

## 5. Filters for Sound

| Name | Arguments | What it does | In ffmpeg |
|---|---|---|---|
| `mix` | `input` (required), `gain` in dB | The sound of another file is added. It begins at the time `from` and ends with itself, with `to` or with the sound of the movie. Its rate is changed, one channel becomes two, two become their mean | `amix` |
| `fade_in`, `fade_out` | `length` (required) | Comes out of silence, or goes into it, evenly | `afade` |
| `highpass`, `lowpass`, `low_shelf`, `high_shelf`, `peak_eq`, `graphic`, `iir` | `hz`, `q`, `gain`; `bands`; `b0` to `a2` | Equalizers | `highpass`, `lowpass`, `bass`, `lowshelf`, `treble`, `highshelf`, `equalizer`, `biquad` |
| `compressor`, `gate`, `deesser`, `multiband`, `dynamic`, `auto_gain`, `soft_clip` | see the list | Loud parts softer, soft parts silent, less hiss of s, and so on | `acompressor`, `agate`, `deesser`, `asoftclip` |
| `tremolo`, `vibrato`, `chorus`, `flanger`, `phaser`, `echo`, `delay`, `excite`, `pitch` | `hz`, `depth`; `milliseconds` (required for `echo` and `delay`) | Effects. What `echo` and `delay` would add behind the end is left out | `tremolo`, `vibrato`, `chorus`, `flanger`, `aphaser` |
| `headphones`, `pan`, `width` | `mix`; `position`; `width` | For two channels | `crossfeed`, `extrastereo` |
| `declick`, `declip`, `deemphasis`, `fir` | `limit`, `max_run`; `taps` | Single wrong samples, short overloads, the curve of early CDs, own coefficients |  |

- **A filter never moves the sound against the pictures, and never changes its length or its channels.** A filter that would do so is not in the list
- A filter that does not work from the beginning to the end comes in and goes out within 5 ms, so that nothing clicks. `mix` and the fades begin and end exactly
- If the sound of the movie begins later than `mix`, the part of the second sound in front of it is left out, and the rest is heard at its time. Pauses in the second sound stay. `vibrato` delays the sound by up to 6 ms × `depth`
- `declip` refuses overloads that it cannot repair only within its times
- The sound behind the filters can be louder than full scale. That is refused with verification_failed / target_unreachable, unless `--gain`, `--loudness` or `--true-peak` with `--limiter` make room. Nothing is cut off without a word
- `mix` reads what loudness and decode read: WAV, MP3, FLAC, AAC and the sound of movies, with one or two channels

## 6. Checks Before the Work

- A filter whose times contain no picture or no sound is invalid_filter, and so is a fade that is longer than the movie, a picture that would lie completely beside the movie, a background of another size, and a place of `remove_logo`, a distortion of `perspective` or a picture for `bm3d` (more than 4 Mi pixels) that is impossible for this size. All of this is found before the first picture is encoded
- The files of `input` and `file` are read before the work. The output may not be one of them: io_error / output_is_input

## 7. Report

`filters` in the sections `pictures` and `sound` states the names in the order of the work, or `null`. The verification is the one of convert (convert-spec.md §8): what the encoder got is what the file shows. That a filter itself is right is a matter of §8, and not of the single run.

## 8. Conformance

- `tests/filters/run_tests.py` compares the results with values that follow from the definitions: colours of flat pictures for three matrices and both ranges, the numbers of the first and the last picture that a filter changes, the levels of tones behind equalizers and fades, the place of a click. Where ffmpeg 9.1 defines a filter in the same way, it is compared with it. Each listed filter runs once with the values that the list states
- `tests/filters-video`, `tests/filters-sound` and `tests/filter-*` test the filters themselves
- Unit tests show that samples stay as they are when nothing changes them, for four matrices, both ranges and odd sizes

## 9. Where OMVA Is Behind

1. Slower: for 1 s of 1080p, filters for colours and shapes take about 1.5 s more than no filter, where ffmpeg needs 0.1 s more (4 cores). `balance`, `brightness`, `contrast`, `curve`, `exposure`, `gamma` and `levels` take 0.2 s, and `non_local_means` is faster than `nlmeans` (20 s and 31 s)
2. No filters that change the time (speed, reverse, pictures in between, deinterlacing), that join two movies side by side or after each other with a transition, or that make pictures out of nothing
3. `overlay` and `chroma_key` take one picture, and not a second movie
4. `deband`, `declick`, `declip`, `bm3d` and `dct` have much smaller blocks or simpler methods than those of ffmpeg and do not replace them. They are not counted among the functions of ffmpeg that OMVA has
5. Arguments are fixed. ffmpeg can calculate them for each picture
6. Sound with more than two channels is refused by convert

## Change History

- v0.1 (2027-01-02): First version
