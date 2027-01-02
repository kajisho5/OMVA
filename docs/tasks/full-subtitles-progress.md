# File subtitles

Base 1c541e5 with checked text shaping 78470f4 and subtitle rendering 2e4d717.
The checked shaping review outside the requested paths is excluded. Both library exports share one added line.

Work in progress. Implement file parsing, font shaping and time-based RGBA rendering, then measure placement against the pinned ASS filter, run damaged inputs, mutations and the repository tests. Do not start the next component before acceptance.

OpenType layout now reads a selected face, maps script features and applies GSUB, pair positioning and mark anchors. A local probe using DejaVu Sans reduced office to four glyphs and Arabic salaam to three. TTC outlines and Noto Color Emoji cmap checked. Remaining work includes variable outlines, bitmap decoding, script interpretation and raster comparison.

Script::parse and frame now take actual UTF-8 ASS/SSA, a font list, output size and time. Rasterizer, override transforms, clipping, karaoke and curve drawing connected. First 39 pinned executable comparisons found one failure. An underline using a fixed offset ends three pixels too low. Use the font post metrics and repeat. Bitmap colors and gvar still pending.
