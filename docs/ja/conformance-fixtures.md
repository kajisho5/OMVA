# OMVA 適合フィクスチャ台帳

| 項目 | 内容 |
|---|---|
| 文書名 | OMVA 適合フィクスチャ台帳 |
| 版 | 0.1-draft 訂正（2026-12-24） |
| 状態 | ドラフト。本書の発行により台帳は本リポジトリ（docs/conformance-fixtures.md）で保守される。フィクスチャ zip は配布の便法にすぎない。Fable レビュー指摘 #7（適合フィクスチャが Google Drive の zip で配布されており、第三者が適合を判定できない）への対応文書 |
| 対象 | 参照実装 kajisho5/OMVA のテストスイートが使う固定入力メディア一式（zip 収録 16 件 + frame テスト用 8 件 = 24 件） |
| 再生成スクリプト | `tests/fixtures-regen.sh`（本リポジトリ内。生成と SHA-256 照合を一括で行う） |
| 前提環境 | ffmpeg 8.1.2（libavformat 62.12.102、libx264 core 164 r3108）。フィクスチャのバイト列はこの環境での生成結果として固定する |

## 1. この文書の位置づけ

- 各部品仕様の適合判定（例: probe 仕様 §10「フィクスチャ突合」）は、固定入力に対する期待出力との完全突合を前提とする。ところが固定入力そのものが Google Drive の zip でしか配布されておらず、zip を持たない第三者は適合判定を再現できなかった（Fable レビュー指摘 #7）。probe 仕様 §10 の「フィクスチャの保管: …Google Drive の「OMVA テストフィクスチャ.zip」に保管」という記述は、本書の発行をもって本書の方式（生成コマンド + SHA-256 による再現）に置き換える
- 本書は各フィクスチャについて「ファイル名」「生成コマンド」「SHA-256」「何の検証に使うか」を正本として定める。zip は配布の便法にすぎず、正本は本書である
- 規範表現: 本書で「**なければならない**」と書いた規定は、フィクスチャを適合判定に使うための必須条件である

## 2. 再現性の前提

- 生成コマンドはすべて決定的でなければならない。2026-12-07 に本書の全コマンドについて、同一環境での再実行で SHA-256 が一致することを実測で確認した（libx264 のエンコードを含む）
- フィクスチャのバイト列は生成環境に依存する。ffmpeg / libx264 のバージョンが変わればエンコード結果が変わりうるため、照合に失敗した場合はまず生成環境のバージョン差を疑うこと。本書の SHA-256 は前提環境（文書情報表）の値である
- MP4 フィクスチャの mvhd / tkhd / mdhd の作成時刻はすべて 0 であり、生成時刻に依存するフィールドは含まれない（実測で確認）
- x264 の設定は、各フィクスチャのビットストリーム内 SEI（`x264 - core 164 ... options:`）からも検証できる。再生成したファイルの SEI が本書のコマンドから導かれる設定と食い違う場合、その生成は本書の手順とは異なる

## 3. 台帳 A: zip 収録フィクスチャ（16 件）

配置は参照実装リポジトリの `tests/` からの相対パスである。サイズはバイト数。

### 3.1 tests/samples/

| ファイル | サイズ | 生成コマンド | 用途（対象部品と合格基準） |
|---|---|---|---|
| sample.mp4 | 198,589 | 下記 (A1) | probe 適合の主フィクスチャ（probe 仕様 §10 のフィクスチャ突合。tests/samples のゴールデン出力 JSON/XML/CSV の入力）。decode の AAC デコード検証（音声デコード仕様 §12: サンプル数完全一致、波形誤差 最大 64 LSB / RMS 2 LSB 以下）。extract の抽出検証（出力 432 パケットが入力とバイト単位で一致すること） |
| sample.mp3 | 160,958 | 下記 (A2) | probe 適合（MP3 のフィクスチャ突合）。decode の MP3 デコード検証（音声デコード仕様 §12 と同じ基準） |
| sample.wav | 882,078 | 下記 (A3) | probe 適合（WAV のフィクスチャ突合）。decode の参照 WAV（ffmpeg デコード結果との突合の基準） |
| broken.mp4 | 5,000 | 下記 (A4) | probe の壊れた入力の再現（probe 仕様 §10「再現」: corrupt_file 系のカテゴリ・コード・終了コードの確認） |

- (A1) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -c:a aac -b:a 96k sample.mp4`
  - SHA-256: `327658b60bd3046cddeedf4567b981b75dcab70e3028739467502a9a825db8c1`
  - base.mp4 (§3.2) との差は音声ビットレートの指定（`-b:a 96k`）だけである。映像パケット列は base.mp4 とバイト単位で一致する（実測）
- (A2) `ffmpeg -f lavfi -i sine=frequency=440:duration=10 -c:a libmp3lame -b:a 128k sample.mp3`
  - SHA-256: `5c2a79c7a153484f5a311be3389f69b7dc17e963b656a9b6c256f18f3cae0b93`
- (A3) `ffmpeg -f lavfi -i sine=frequency=440:duration=10 -c:a pcm_s16le sample.wav`
  - SHA-256: `90e0a44cc1a2bad27ab895b716cb56cb85cf00db048ead37f99eec510592b3f4`
- (A4) `head -c 5000 sample.mp4 > broken.mp4`（(A1) で生成した sample.mp4 の先頭 5,000 バイトを切り出したもの。実測で sample.mp4 の接頭辞と一致）
  - SHA-256: `0e2a44bd8ba4f6d8ec049e4b4d627f1218842bb1a394dacbc8437f92161c05a2`

### 3.2 tests/remux/

| ファイル | サイズ | 生成コマンド | 用途（対象部品と合格基準） |
|---|---|---|---|
| base.mp4 | 164,755 | 下記 (A5) | remux の主フィクスチャ（検証 16 項目すべて ok、ffmpeg `-c copy` 出力と全フィールド一致・サイズ一致が合格基準） |
| dual-audio.mp4 | 252,599 | 下記 (A6) | 複数音声トラックの検証（remux / extract の `--track` 選択 / decode のトラック選択 / cut の全ストリーム保持。extract では第 2 音声トラックの 432 パケットが ffmpeg `-map 0:a:1` 抽出とバイト単位で一致すること） |
| with-subs.mp4 | 165,335 | 下記 (A7) | 字幕トラック入力の再現（remux / cut / join / extract が `unsupported_format` / `unsupported_track_type` で弾くことの確認） |

- (A5) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -c:a aac base.mp4`
  - SHA-256: `079d08c1715315e75375ff63ba69efa8a1d3f2be3b18b9eb1690f72876cb97ff`
- (A6) `ffmpeg -f lavfi -i testsrc=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -f lavfi -i sine=frequency=880:duration=10 -map 0:v -map 1:a -map 2:a -pix_fmt yuv420p -c:v libx264 -c:a aac dual-audio.mp4`
  - SHA-256: `a3b3073e4354bbc908516268a21775219c0d0aeae91417bde1cf4c61a66b8f17`
- (A7) 字幕ソース `subs.srt`（内容は下記。リポジトリの tests/remux/subs.srt と同一、89 バイト）を用意し、`ffmpeg -i base.mp4 -i subs.srt -c copy -c:s mov_text with-subs.mp4`
  - SHA-256: `214143a54a2acc72c52c96f277002407f16a8b8c9e811de1269e2f6d71baa919`
  - subs.srt の内容（末尾の改行 1 つを含む）:
    ```
    1
    00:00:01,000 --> 00:00:04,000
    Hello world

    2
    00:00:05,000 --> 00:00:08,000
    Second line
    ```

### 3.3 tests/cut/

| ファイル | サイズ | 生成コマンド | 用途（対象部品と合格基準） |
|---|---|---|---|
| cut-src.mp4 | 1,333,530 | 下記 (A8) | cut の主フィクスチャ（開始 3.2 秒指定でキーフレームスナップが `actual_start = 3.000000` と報告されること、framemd5 で 120 フレーム完全一致が合格基準）。join の seg-a / seg-b の生成元、extract の入力でもある |
| cut-dual.mp4 | 1,421,374 | 下記 (A9) | cut の二重音声検証（全 3 ストリーム保持。ffmpeg-skill Issue #397 の再発防止） |

- (A8) `ffmpeg -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac cut-src.mp4`
  - SHA-256: `524c5d2092e539e1f56b3d5143ebf03629d5ddfd3f40b99bc8cb1818073af425`
  - `-g 30` だけでは SEI の `bframes=3` となり一致しない。`bframes=2` を含む形（`-g 30 -bf 2`）が正である（実測で切り分け）
- (A9) `ffmpeg -f lavfi -i testsrc2=duration=10:size=640x480:rate=30 -f lavfi -i sine=frequency=440:duration=10 -f lavfi -i sine=frequency=880:duration=10 -map 0:v -map 1:a -map 2:a -pix_fmt yuv420p -c:v libx264 -g 30 -bf 2 -c:a aac cut-dual.mp4`
  - SHA-256: `b0b94ae26b45e804be7db3038af13a4e6219fe6efbe34253018f537c4da1d0cf`
  - 映像パケット列と第 1 音声トラックは cut-src.mp4 とバイト単位で一致する（実測）

### 3.4 tests/extract/

| ファイル | サイズ | 生成コマンド | 用途（対象部品と合格基準） |
|---|---|---|---|
| video-only.mp4 | 22,190 | 下記 (A10) | 音声トラックの無い入力の再現（extract / decode が `no_audio_track` で弾くことの確認） |

- (A10) `ffmpeg -f lavfi -i testsrc=duration=5:size=320x240:rate=15 -pix_fmt yuv420p -c:v libx264 video-only.mp4`
  - SHA-256: `b9554026d3c8d3ccb46cef93aaa09dadedeb4f8f36ae15a43e679dd81045bd67`

### 3.5 tests/join/

| ファイル | サイズ | 生成コマンド | 用途（対象部品と合格基準） |
|---|---|---|---|
| seg-a.mp4 | 670,418 | 下記 (A11) | join の結合検証（seg-b と再結合した出力が検証 16 項目 ok、framemd5 で原典 cut-src.mp4 と 300 フレーム一致が合格基準） |
| seg-b.mp4 | 664,448 | 下記 (A12) | 同上 |
| no-audio.mp4 | 387,714 | 下記 (A13) | join の映像のみ入力の互換性検証（音声の有無が互換性判定に影響しないことの確認材料） |
| diff-codec.mp4 | 277,507 | **再生成不可**（§5） | join の `incompatible_streams` 再現（コーデック相違: mpeg4 vs h264） |
| diff-rate.mp4 | 416,799 | **再生成不可**（§5） | join の `incompatible_streams` 再現（音声サンプルレート相違: 48000 vs 44100） |
| diff-res.mp4 | 88,433 | **再生成不可**（§5） | join の `incompatible_streams` 再現（解像度相違: 320x240 vs 640x480） |

- (A11) 参照実装の cut 部品で生成する: `cut cut-src.mp4 --start 0 --duration 5 --output seg-a.mp4`（cut-src.mp4 は (A8) で先に生成する。cut 部品はリポジトリを `cargo build --release` したものを使い、検証用の probe 部品が同じディレクトリに必要）
  - SHA-256: `9cb0b12448f6a1a3cfa2573f0bf9228367fa2ce1df669f4b472cd2d5a56472c0`
- (A12) `cut cut-src.mp4 --start 5 --duration 5 --output seg-b.mp4`
  - SHA-256: `7ffb70951eb16714ca2d9b2b6c32eb1733b1a49546b080566a1acc4c06f9dbe4`
  - seg-a と seg-b の映像パケット列を連結すると cut-src.mp4 の映像パケット列とバイト単位で一致する（実測）
- (A13) `ffmpeg -i cut-src.mp4 -t 3 -map 0:v -c copy no-audio.mp4`
  - SHA-256: `907a1bf5e5cdd0d04304fd15fc3cae9726fff3a67d49963db581821cf76da5c9`
  - 映像は cut-src.mp4 の先頭 92 パケット（デコード順）のストリームコピーである（実測）。3 秒指定で 92 フレームになるのは、B フレームのパケットが提示時刻ではなくデコード時刻の境界で含まれるためである

## 4. 台帳 B: frame テスト用フィクスチャ（8 件）

参照実装の tests/frame/run_tests.py が実行時に一時ディレクトリへ生成するフィクスチャである。生成手順は同スクリプトの `gen()` 関数が正本であり、本書にはその展開形を転記する。共通形は次のとおり:

```
ffmpeg -f lavfi -i <lavfi> -frames:v <フレーム数> -c:v libx264 -profile:v <プロファイル> -pix_fmt yuv420p -bf 0 <追加オプション> <ファイル>
```

合格基準は frame 仕様 §11（部品の出力 PNG の RGB が「ffmpeg のデコード YUV に frame 仕様 §6 の色変換を独立に適用したもの」と完全一致すること）。

| ファイル | サイズ | SHA-256 | lavfi / プロファイル / 追加オプション / フレーム数 | 用途 |
|---|---|---|---|---|
| base_cavlc.mp4 | 42,136 | `f09b72fbf254b6932d9ba8a3a6426678aaba7b2f99f4baa717effba419d21166` | testsrc2=size=320x180:rate=10 / baseline / `-x264opts cabac=0 -g 10 -colorspace smpte170m` / 20 | Baseline・CAVLC の画素一致。--time による選択（ピクチャの間、ちょうどの時刻、最後のピクチャより後）の検証にも使う（0.1 秒ごとに 20 枚。サンプル 0 と 10 が IDR ピクチャ） |
| main_cavlc.mp4 | 2,882 | `e527d41fc6fd081c5fea1e8e65c117fa1aabe96fe45d4ae44aea2b3ac35d5941` | smptebars=size=640x360:rate=10 / main / `-x264opts cabac=0 -colorspace smpte170m` / 1 | Main・CAVLC の画素一致 |
| main_cabac.mp4 | 5,498 | `91fd7a067d82270e845191284bb0c34d51f7dfe573d770ac94bb45ce8f3cd6b0` | testsrc2=size=320x240:rate=10 / main / `-colorspace smpte170m` / 1 | Main・CABAC の画素一致 |
| high_854.mp4 | 14,354 | `0c0d8860175749c17e9508e63dddc0374d2de1282cfeae28a888f0d19bf6ec7e` | testsrc2=size=854x480:rate=10 / high / `-colorspace bt709` / 1 | High・CABAC の画素一致（BT.709 変換） |
| high_1080.mp4 | 49,608 | `63847cd407597bd6ea4e3af4439a890569eaea0a914ff78738549c6d381ff32f` | testsrc2=size=1920x1080:rate=10 / high / `-colorspace bt709` / 1 | High・CABAC の画素一致（1920x1080） |
| high_cavlc.mp4 | 11,245 | `7b81cd0706d5a521b265010e76751466f92ca9871d3fe13f137c6282c8cfb03d` | testsrc2=size=640x360:rate=10 / high / `-x264opts cabac=0 -colorspace bt709` / 1 | High・CAVLC の画素一致 |
| full_range.mp4 | 4,016 | `48743b0317be0a1d75d0683108c703310c6a5827e903ccb58935accfa1d8d020` | testsrc2=size=176x144:rate=10 / high / `-color_range pc -colorspace bt709` / 1 | フルレンジ（PC レンジ）の色変換の画素一致 |
| audio.m4a | 9,972 | `f84bcf9b73ca478671aa5b3b8cd6bdab67a571c52d1f78d897f90d68aa5cb7f9` | （映像フィクスチャの共通形ではなく）`ffmpeg -f lavfi -i sine=frequency=440:duration=1 -c:a aac audio.m4a` | 映像トラックの無い入力の再現（frame が `no_video_track` で弾くことの確認） |

注記: run_tests.py はこの他に、base_cavlc.mp4 の stss を書き換えて非 IDR サンプルを指すようにした crafted.mp4 を実行時に生成する（frame は、どちらのファイルからも同じピクチャを返さなければならない）。これは base_cavlc.mp4 からの決定的な加工（手順は run_tests.py 内に記載）であり、本書の台帳には含めない。選択の規則（frame 仕様 §4.3）を確かめるムービーも含めない。これらのピクチャが現れる時刻は run_tests.py のコマンドで決まるので、期待する結果はファイルのバイト列に左右されない。

## 5. 再生成できないフィクスチャ（3 件）と代替手順

tests/join/diff-codec.mp4、diff-rate.mp4、diff-res.mp4 の 3 件は、生成コマンドの記録が残っておらず、2026-12-07 の復元試行でもバイト単位の再生成に至らなかった。本書では、実測できた性質と復元できなかった箇所を記録し、代替取得手順を定める。

### 5.1 実測できた性質

| ファイル | SHA-256 | 実測した性質 |
|---|---|---|
| diff-codec.mp4 | `aae57695dbb1f0c53c7f44f3f9fe2bc0ff0f9e433d5bfaccbce21a906c4cd7c3` | 映像: ネイティブ mpeg4、640x480、30fps、90 フレーム（I 8 / P 82）、testsrc2 由来（復号フレームと testsrc2 の一致で確認）。音声: AAC-LC、44100 Hz モノラル、sine 440 Hz、131 パケット |
| diff-rate.mp4 | `c68c4ff8e78f90983e625dba85ea3c838d4bd42c22d6f7ab1932b91028c7faef` | 映像: cut-src.mp4 の先頭 92 パケット（デコード順）とバイト単位で一致するストリームコピー（§3.5 (A13) と同じ切り出し）。音声: AAC-LC、48000 Hz モノラル、sine 440 Hz、142 パケット |
| diff-res.mp4 | `bfb0ba478489e67b0fb00f52836ce410dc89c785740c85cc8f5221a348fb9913` | 映像: H.264 High、320x240、30fps、90 フレーム。SEI の x264 設定は preset veryfast 相当（ref=1、subme=2、trellis=0、rc_lookahead=10、keyint=250）。映像内容は testsrc2 由来。音声: diff-codec.mp4 と同一の音声パケット列 |

### 5.2 復元できなかった箇所と試行の記録

- 3 件に共通する音声トラックは、sine 440 Hz を ffmpeg の AAC エンコーダ（ネイティブ）で符号化したものと波形レベルでは一致するが、パケット列が本書の他のフィクスチャの生成方法（lavfi の sine を直接符号化）とは一致しない。試行した方法: sine の直接符号化（サンプルレート 44100 / 48000、長さの指定方法の変更、入力順序の変更、WAV 経由、MP3 経由、再サンプリング（swr / soxr）、aevalsrc による生成、NumPy 生成 WAV 経由、`-aac_coder fast`。いずれもパケット列が一致しなかった。生成時に音声へ施された処理（フィルタ経由の有無等）が記録に残っていないため、現時点では復元不能と判断する
- diff-res.mp4 の映像は、testsrc2 を 320x240 で直接符号化する方法でも、640x480 から scale する方法（フィルタの種類と元解像度を変えて試行）でもパケット列が一致しなかった
- diff-codec.mp4 の映像は、ネイティブ mpeg4 の既定設定での符号化とパケット列が一致しなかった（フレーム種別の分布 I 8 / P 82 は一致するが、サイズ列が異なる）

### 5.3 代替手順（規範）

- この 3 件を適合判定に使う場合は、zip（「OMVA テストフィクスチャ.zip」）から取得し、使用前に SHA-256 が §5.1 の値と一致することを確認しなければならない。ハッシュが一致しないファイルはフィクスチャとして使ってはならない
- 再生成スクリプト（§6）は、この 3 件については zip が指定された場合に展開と照合を行い、zip が無い場合は SKIP として報告する

## 6. 再生成スクリプト

- スクリプト名: `fixtures-regen.sh`（本リポジトリの `tests/fixtures-regen.sh` に置く）
- 使い方: `tests/fixtures-regen.sh [出力ディレクトリ] [フィクスチャ zip のパス]`。出力ディレクトリの省略時は `./omva-fixtures-regen-out`、zip の省略時は `~/workspace/omva-test-fixtures.zip`。seg-a / seg-b の生成に使う参照実装のパスは環境変数 `OMVA_REPO`（省略時 `~/workspace/probe-tool`）で指定する
- スクリプトは §3・§4 の全フィクスチャを生成し、§5 の 3 件は zip から取得して、合計 24 件すべての SHA-256 を本書の値と照合する。結果は `[OK]` / `[NG]` / `[SKIP]` で 1 件ずつ表示し、失敗が 1 件でもあれば終了コード 1 を返す
- 2026-12-07 の実行結果（前提環境）: 24 件すべて `[OK]`（再生成 21 件 + zip 照合 3 件）、終了コード 0

## 7. 範囲外と未決事項

- 範囲外: decode / loudness / silence / analyze / probe の各テストスイートは、フィクスチャの多くを各 run_tests.py の実行時に生成する（手順はリポジトリ内のコードそのものが正本）。本書の台帳は「固定ファイルとして配布・保管されるフィクスチャ」に限る
- 未決事項:
  1. §5 の 3 件の生成条件の特定（音声への処理と映像の生成経路）。特定できた時点で本書を改版し、台帳 A へ移す
  2. フィクスチャの正式な配布形態。本書とスクリプトは本リポジトリ（docs/conformance-fixtures.md と tests/fixtures-regen.sh）に収録され、この点は部分的に解決した。残る未決は適合試験スイート自体の正式な置き場・運用であり、probe 仕様 §13 と共通の未決
  3. ffmpeg / libx264 のバージョンが上がった場合の SHA-256 の更新手続き（前提環境の変更として改版する）

## 変更履歴

| 版 | 日付 | 内容 |
|---|---|---|
| 0.1-draft | 2026-12-07 | 初版。zip 収録 16 件中 13 件と frame 用 8 件の生成コマンドを実測で確定し台帳化。残り 3 件（join/diff-*）は再生成不可として実測した性質と代替手順を記録。再生成スクリプト omva-fixtures-regen.sh を併せて作成し、全 24 件の照合通過を確認 |
| 0.1-draft 訂正 | 2026-12-24 | §4: frame は、画面に映っているピクチャを選ぶ（frame 仕様 0.3-draft）。base_cavlc.mp4 と crafted.mp4 の用途を改めた。フィクスチャ自体は変わらない |
