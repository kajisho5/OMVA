#!/bin/sh
# Run in a fresh scratch directory. Pass the repository as argument.
set -eu
mkdir before after
git -C "$1" archive e7df6cc589ea19b71d25b702487e8690ff153eae src/vp9 src/bits.rs | tar -x -C before
git -C "$1" archive f4bd6efcb3ef678c4bfbc89cf7450c11f485c8d8 src/vp9 | tar -x -C after
git -C "$1" show e7df6cc:src/h264.rs | sed -n '95,104p;1952,1959p' > h264.rs
cp "$(dirname "$0")/compare.rs" .
rustc --edition=2021 -O -C overflow-checks=yes compare.rs
