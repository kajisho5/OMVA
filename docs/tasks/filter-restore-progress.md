# Restoration

Implemented integer registration, additive flicker compensation, field
selection, temporal mean and median, Haar and DCT shrinkage, two-stage paired
BM3D, boundary smoothing, debanding, bilateral and guided filtering.

Linux cargo clippy and python3 tests/filter-restore/run_tests.py passed with
CARGO_PROFILE_DEV_DEBUG=0. Lowering the BM3D threshold survived the initial
sigma 3 checkerboard because rounding concealed the residual. The sigma 2
case detected it. Wrong motion and flicker signs were caught too.

BM3D uses 2x2 pairs with radius two and a 4 Mi sample limit. The remaining
filters allow 32 Mi samples. No subpixel motion, cadence inference, paper
benchmark reproduction, cross-OS check or integration with the programs.
