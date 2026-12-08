#!/usr/bin/env bash
# OMVA 適合フィクスチャ再生成・照合スクリプト
#
# 正本ドキュメント: docs/conformance-fixtures.md (0.1-draft)
#
# 使い方:
#   tests/fixtures-regen.sh [出力ディレクトリ] [フィクスチャ zip のパス]
#
#   出力ディレクトリ   省略時: ./omva-fixtures-regen-out
#                      リポジトリの tests/ と同じ相対配置で生成する。
#   フィクスチャ zip   省略時: ~/workspace/omva-test-fixtures.zip
#                      再生成できない3件 (join/diff-*) の代替取得に使う。
#                      zip が無い場合、その3件は SKIP として報告する。
#
# 環境変数:
#   OMVA_REPO   参照実装 (probe-tool) のパス。省略時: ~/workspace/probe-tool
#               seg-a / seg-b の生成に参照実装の cut 部品を使うため必要。
#               バイナリが無ければ cargo build --release を実行する。
#
# 前提: ffmpeg 8.1.2 (libx264 core 164) が PATH 上にあること。
#       バージョンが異なるとエンコード結果が変わり、照合に失敗する。
#
# 終了コード: 照合失敗が1件でもあれば 1、それ以外は 0。

set -u
export PATH="$HOME/.cargo/bin:$PATH"

OUTDIR="${1:-./omva-fixtures-regen-out}"
ZIP="${2:-$HOME/workspace/omva-test-fixtures.zip}"
REPO="${OMVA_REPO:-$HOME/workspace/probe-tool}"

FFMPEG="$(command -v ffmpeg || true)"
if [ -z "$FFMPEG" ]; then
  echo "ERROR: ffmpeg が見つかりません" >&2
  exit 2
fi
echo "ffmpeg: $("$FFMPEG" -version 2>/dev/null | head -1)"

OK=0; NG=0; SKIP=0
FAILED_LIST=""

# verify <file> <expected-sha256> <label>
verify() {
  local file="$1" expected="$2" label="$3"
  if [ ! -f "$file" ]; then
    echo "[NG] $label : ファイルが生成されませんでした"
    NG=$((NG+1)); FAILED_LIST="$FAILED_LIST $label"
    return
  fi
  local actual
  actual="$(sha256sum "$file" | awk '{print $1}')"
  if [ "$actual" = "$expected" ]; then
    echo "[OK] $label"
    OK=$((OK+1))
  else
    echo "[NG] $label : SHA-256 不一致 (expected $expected, got $actual)"
    NG=$((NG+1)); FAILED_LIST="$FAILED_LIST $label"
  fi
}

# run_ff <label> <args...>  (失敗したらその時点で分かるよう出力を残す)
run_ff() {
  local label="$1"; shift
  if ! "$FFMPEG" -y -v error "$@"; then
    echo "[NG] $label : ffmpeg が失敗しました"
    NG=$((NG+1)); FAILED_LIST="$FAILED_LIST $label"
    return 1
  fi
  return 0
}

mkdir -p "$OUTDIR/tests/samples" "$OUTDIR/tests/remux" "$OUTDIR/tests/cut" \
         "$OUTDIR/tests/extract" "$OUTDIR/tests/join" "$OUTDIR/tests/frame"
S="$OUTDIR/tests/samples"; R="$OUTDIR/tests/remux"; C="$OUTDIR/tests/cut"
E="$OUTDIR/tests/extract"; J="$OUTDIR/tests/join"; F="$OUTDIR/tests/frame"

echo "=== A. zip 収録フィクスチャ (再生成できるもの) ==="

# --- tests/samples ---
run_ff "samples/sample.mp4" \
  -f lavfi -i testsrc=duration=10:size=640x480:rate=30 \
  -f lavfi -i sine=frequency=440:duration=10 \
  -pix_fmt yuv420p -c:v libx264 -c:a aac -b:a 96k "$S/sample.mp4" &&
  verify "$S/sample.mp4" 327658b60bd3046cddeedf4567b981b75dcab70e3028739467502a9a825db8c1 "tests/samples/sample.mp4"

run_ff "samples/sample.mp3" \
  -f lavfi -i sine=frequency=440:duration=10 \
  -c:a libmp3lame -b:a 128k "$S/sample.mp3" &&
  verify "$S/sample.mp3" 5c2a79c7a153484f5a311be3389f69b7dc17e963b656a9b6c256f18f3cae0b93 "tests/samples/sample.mp3"

run_ff "samples/sample.wav" \
  -f lavfi -i sine=frequency=440:duration=10 \
  -c:a pcm_s16le "$S/sample.wav" &&
  verify "$S/sample.wav" 90e0a44cc1a2bad27ab895b716cb56cb85cf00db048ead37f99eec510592b3f4 "tests/samples/sample.wav"

# broken.mp4 = sample.mp4 の先頭 5000 バイト
if [ -f "$S/sample.mp4" ]; then
  head -c 5000 "$S/sample.mp4" > "$S/broken.mp4"
  verify "$S/broken.mp4" 0e2a44bd8ba4f6d8ec049e4b4d627f1218842bb1a394dacbc8437f92161c05a2 "tests/samples/broken.mp4"
fi

# --- tests/remux ---
run_ff "remux/base.mp4" \
  -f lavfi -i testsrc=duration=10:size=640x480:rate=30 \
  -f lavfi -i sine=frequency=440:duration=10 \
  -pix_fmt yuv420p -c:v libx264 -c:a aac "$R/base.mp4" &&
  verify "$R/base.mp4" 079d08c1715315e75375ff63ba69efa8a1d3f2be3b18b9eb1690f72876cb97ff "tests/remux/base.mp4"

run_ff "remux/dual-audio.mp4" \
  -f lavfi -i testsrc=duration=10:size=640x480:rate=30 \
  -f lavfi -i sine=frequency=440:duration=10 \
  -f lavfi -i sine=frequency=880:duration=10 \
  -map 0:v -map 1:a -map 2:a \
  -pix_fmt yuv420p -c:v libx264 -c:a aac "$R/dual-audio.mp4" &&
  verify "$R/dual-audio.mp4" a3b3073e4354bbc908516268a21775219c0d0aeae91417bde1cf4c61a66b8f17 "tests/remux/dual-audio.mp4"

# with-subs.mp4: 字幕ソース subs.srt (リポジトリ tests/remux/subs.srt と同一内容)
cat > "$R/subs.srt" <<'EOF'
1
00:00:01,000 --> 00:00:04,000
Hello world

2
00:00:05,000 --> 00:00:08,000
Second line
EOF
if [ -f "$R/base.mp4" ]; then
  run_ff "remux/with-subs.mp4" \
    -i "$R/base.mp4" -i "$R/subs.srt" -c copy -c:s mov_text "$R/with-subs.mp4" &&
    verify "$R/with-subs.mp4" 214143a54a2acc72c52c96f277002407f16a8b8c9e811de1269e2f6d71baa919 "tests/remux/with-subs.mp4"
fi

# --- tests/cut ---
run_ff "cut/cut-src.mp4" \
  -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 \
  -f lavfi -i sine=frequency=440:duration=10 \
  -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac "$C/cut-src.mp4" &&
  verify "$C/cut-src.mp4" 524c5d2092e539e1f56b3d5143ebf03629d5ddfd3f40b99bc8cb1818073af425 "tests/cut/cut-src.mp4"

run_ff "cut/cut-dual.mp4" \
  -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 \
  -f lavfi -i sine=frequency=440:duration=10 \
  -f lavfi -i sine=frequency=880:duration=10 \
  -map 0:v -map 1:a -map 2:a \
  -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac "$C/cut-dual.mp4" &&
  verify "$C/cut-dual.mp4" b0b94ae26b45e804be7db3038af13a4e6219fe6efbe34253018f537c4da1d0cf "tests/cut/cut-dual.mp4"

# --- tests/extract ---
run_ff "extract/video-only.mp4" \
  -f lavfi -i testsrc=duration=5:size=320x240:rate=15 \
  -pix_fmt yuv420p -c:v libx264 "$E/video-only.mp4" &&
  verify "$E/video-only.mp4" b9554026d3c8d3ccb46cef93aaa09dadedeb4f8f36ae15a43e679dd81045bd67 "tests/extract/video-only.mp4"

# --- tests/join: seg-a / seg-b (参照実装の cut 部品で生成) ---
CUTBIN="$REPO/target/release/cut"
if [ ! -x "$CUTBIN" ]; then
  echo "cut 部品をビルドします (cargo build --release: $REPO)"
  (cd "$REPO" && cargo build --release --bin cut --bin probe) || {
    echo "[NG] seg-a/seg-b : cargo build に失敗しました"
    NG=$((NG+2)); FAILED_LIST="$FAILED_LIST tests/join/seg-a.mp4 tests/join/seg-b.mp4"
  }
fi
if [ -x "$CUTBIN" ] && [ -f "$C/cut-src.mp4" ]; then
  "$CUTBIN" "$C/cut-src.mp4" --start 0 --duration 5 --output "$J/seg-a.mp4" >/dev/null &&
    verify "$J/seg-a.mp4" 9cb0b12448f6a1a3cfa2573f0bf9228367fa2ce1df669f4b472cd2d5a56472c0 "tests/join/seg-a.mp4"
  "$CUTBIN" "$C/cut-src.mp4" --start 5 --duration 5 --output "$J/seg-b.mp4" >/dev/null &&
    verify "$J/seg-b.mp4" 7ffb70951eb16714ca2d9b2b6c32eb1733b1a49546b080566a1acc4c06f9dbe4 "tests/join/seg-b.mp4"
fi

# --- tests/join: no-audio.mp4 (cut-src.mp4 からのストリームコピー) ---
if [ -f "$C/cut-src.mp4" ]; then
  run_ff "join/no-audio.mp4" \
    -i "$C/cut-src.mp4" -t 3 -map 0:v -c copy "$J/no-audio.mp4" &&
    verify "$J/no-audio.mp4" 907a1bf5e5cdd0d04304fd15fc3cae9726fff3a67d49963db581821cf76da5c9 "tests/join/no-audio.mp4"
fi

echo "=== B. frame テスト用フィクスチャ (tests/frame/run_tests.py の生成手順) ==="

# 共通形: ffmpeg -f lavfi -i <lavfi> -frames:v <n> -c:v libx264 -profile:v <p> -pix_fmt yuv420p -bf 0 <extra>
run_ff "frame/base_cavlc.mp4" \
  -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 20 \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p -bf 0 \
  -x264opts cabac=0 -g 10 -colorspace smpte170m "$F/base_cavlc.mp4" &&
  verify "$F/base_cavlc.mp4" f09b72fbf254b6932d9ba8a3a6426678aaba7b2f99f4baa717effba419d21166 "tests/frame/base_cavlc.mp4"

run_ff "frame/main_cavlc.mp4" \
  -f lavfi -i smptebars=size=640x360:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v main -pix_fmt yuv420p -bf 0 \
  -x264opts cabac=0 -colorspace smpte170m "$F/main_cavlc.mp4" &&
  verify "$F/main_cavlc.mp4" e527d41fc6fd081c5fea1e8e65c117fa1aabe96fe45d4ae44aea2b3ac35d5941 "tests/frame/main_cavlc.mp4"

run_ff "frame/main_cabac.mp4" \
  -f lavfi -i testsrc2=size=320x240:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v main -pix_fmt yuv420p -bf 0 \
  -colorspace smpte170m "$F/main_cabac.mp4" &&
  verify "$F/main_cabac.mp4" 91fd7a067d82270e845191284bb0c34d51f7dfe573d770ac94bb45ce8f3cd6b0 "tests/frame/main_cabac.mp4"

run_ff "frame/high_854.mp4" \
  -f lavfi -i testsrc2=size=854x480:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v high -pix_fmt yuv420p -bf 0 \
  -colorspace bt709 "$F/high_854.mp4" &&
  verify "$F/high_854.mp4" 0c0d8860175749c17e9508e63dddc0374d2de1282cfeae28a888f0d19bf6ec7e "tests/frame/high_854.mp4"

run_ff "frame/high_1080.mp4" \
  -f lavfi -i testsrc2=size=1920x1080:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v high -pix_fmt yuv420p -bf 0 \
  -colorspace bt709 "$F/high_1080.mp4" &&
  verify "$F/high_1080.mp4" 63847cd407597bd6ea4e3af4439a890569eaea0a914ff78738549c6d381ff32f "tests/frame/high_1080.mp4"

run_ff "frame/high_cavlc.mp4" \
  -f lavfi -i testsrc2=size=640x360:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v high -pix_fmt yuv420p -bf 0 \
  -x264opts cabac=0 -colorspace bt709 "$F/high_cavlc.mp4" &&
  verify "$F/high_cavlc.mp4" 7b81cd0706d5a521b265010e76751466f92ca9871d3fe13f137c6282c8cfb03d "tests/frame/high_cavlc.mp4"

run_ff "frame/full_range.mp4" \
  -f lavfi -i testsrc2=size=176x144:rate=10 -frames:v 1 \
  -c:v libx264 -profile:v high -pix_fmt yuv420p -bf 0 \
  -color_range pc -colorspace bt709 "$F/full_range.mp4" &&
  verify "$F/full_range.mp4" 48743b0317be0a1d75d0683108c703310c6a5827e903ccb58935accfa1d8d020 "tests/frame/full_range.mp4"

run_ff "frame/audio.m4a" \
  -f lavfi -i sine=frequency=440:duration=1 -c:a aac "$F/audio.m4a" &&
  verify "$F/audio.m4a" f84bcf9b73ca478671aa5b3b8cd6bdab67a571c52d1f78d897f90d68aa5cb7f9 "tests/frame/audio.m4a"

echo "=== C. 再生成できないフィクスチャ (zip からの代替取得 + 照合) ==="
# join/diff-codec.mp4 / join/diff-rate.mp4 / join/diff-res.mp4
# 理由は正本ドキュメント §5 を参照。zip があれば展開して SHA-256 を照合する。
extract_from_zip() {
  local relpath="$1" expected="$2" label="$3"
  if [ -f "$ZIP" ]; then
    (cd "$OUTDIR" && unzip -o -q "$ZIP" "$relpath")
    verify "$OUTDIR/$relpath" "$expected" "$label (zip)"
  else
    echo "[SKIP] $label : zip が無いため代替取得できません ($ZIP)"
    SKIP=$((SKIP+1))
  fi
}
extract_from_zip "tests/join/diff-codec.mp4" aae57695dbb1f0c53c7f44f3f9fe2bc0ff0f9e433d5bfaccbce21a906c4cd7c3 "tests/join/diff-codec.mp4"
extract_from_zip "tests/join/diff-rate.mp4"  c68c4ff8e78f90983e625dba85ea3c838d4bd42c22d6f7ab1932b91028c7faef "tests/join/diff-rate.mp4"
extract_from_zip "tests/join/diff-res.mp4"   bfb0ba478489e67b0fb00f52836ce410dc89c785740c85cc8f5221a348fb9913 "tests/join/diff-res.mp4"

echo
echo "結果: OK=$OK NG=$NG SKIP=$SKIP"
if [ "$NG" -gt 0 ]; then
  echo "失敗:$FAILED_LIST"
  exit 1
fi
exit 0
