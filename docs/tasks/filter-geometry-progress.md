# Geometry filters

Implemented checked native-plane remaps, equirectangular to perspective
views, radial lens correction, zoom and pan, circular scrolling, sequential
shears, signed displacement, variable-radius box blur, integer pixel scaling
and stereo packing. Coordinate offsets are per component. Stereo input is
two separate eyes and each eye has its own chroma grid. Nearest-neighbor
sampling extends borders except at scroll and panorama seams.

Run python3 tests/filter-geometry/run_tests.py. Reversing the scroll, shear
or yaw sign caused three distinct failures. No other projection pair, lens
calibration, stereo decoding, system comparison or CLI integration tested.
