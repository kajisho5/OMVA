#!/bin/sh
# Run in a clean scratch directory. Supply the root of a checkout with both objects.
set -eu
here=$(dirname "$0")
mkdir before after
git -C "$1" archive e7df6cc589ea19b71d25b702487e8690ff153eae src/mpeg2 src/math.rs | tar -x -C before
git -C "$1" archive 0450acfe0f78f753c75380e151803b4b704e53ea src/mpeg2 | tar -x -C after
git -C "$1" show e7df6cc:src/h264.rs | sed -n '95,104p;1952,1959p' > h264.rs
cp "$here/compare.rs" .
rustc --edition=2021 -O -C overflow-checks=yes compare.rs
