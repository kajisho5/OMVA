# 第2段・最初の部品「remux」仕様たたき台（v0.10）

2026-12-05 作成、2026-12-07（v0.2）、2026-12-23（v0.3）、2026-12-24（v0.4）、2026-12-25（v0.5）、2027-01-01（v0.8）、2027-01-02（v0.10）に改訂。対象は棚卸し（『動画編集エンジン：操作の棚卸しと優先順位』）で第2段の1位候補とした **remux（ストリームコピー再多重化）**。本書は設計書レベルの仕様であり、実装は含まない。

## 1. 部品の目的と位置づけ

- 役割: 入力メディアの全ストリームを、デコードもエンコードもせずサンプル単位でコピーし、MP4 コンテナへ正しく包み直して書き出す
- 位置づけ: 全体設計の横断部品「書き出す（mux）」の最小実装であり、第2段（cut・抽出・連結）の土台。読み取り、書き出し、出口検証は remux・cut・extract・join が共有し、movie-model-spec.md に定める
- 既存対応物: ffmpeg-skill の `export.py --preset copy`（`--repair` を含む）
- 設計思想との対応: 入力は書き始める前に実測して検証し（思想1・2）、書いたファイルは読み返して入力と比べる（思想3）。失敗は分類して返す（思想4）

## 2. スコープ

### 対象（v1）

- 入力コンテナ: MP4 / MOV、Matroska、WebM（movie-model-spec.md §3.6）。サンプルがサンプルテーブルに書かれているものと、ムービーフラグメントに書かれているもの
- 出力コンテナ: MP4 のみ。QuickTime ファイル（MOV）の出力は、QuickTime のブランドとサンプルエントリのままになる（movie-model-spec.md §12-5）
- ストリーム: 映像、音声、字幕、チャプター、タイムコード、時刻つきメタデータの全トラックをコピーする（「黙って落とさない」を契約とする。落とす場合は必ずエラーにする）
- faststart（moov を mdat より前に配置）への対応
- 壊れた入力の修復的な読み飛ばしは対象に含めるか要判断（§9 の分岐5）

### 対象外（v1）

- 再エンコードを伴う一切の変換（第4段の領分）
- MP4、MOV、Matroska、WebM、MPEG トランスポートストリームと、containers-spec.md の形式のどれでもない入力と出力
- 時間範囲の切り出し（cut の領分。本部品は全区間コピーのみ）
- デコードが要る処理（WAV 抽出、フレーム抽出など）

## 3. 呼び口（CLI）

probe v1 の流儀（`probe [--format json|xml|csv] <file>`、エラーは構造化 JSON を stderr へ、終了コード 1）に揃える。

```
remux [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--without <track>[,<track>...]] [--input-rate <rate>] <input> --output <output>
```

| 引数 | 必須 | 説明 |
|---|---|---|
| `<input>` | ○ | 入力ファイルパス（MP4、MOV、MKV、WebM、MPEG-TS、containers-spec.md §3 の形式） |
| `--output <path>` | ○ | 出力ファイルパス。名前が .mkv、.mka、.mks、.mk3d、.webm で終われば Matroska または WebM のファイル（matroska-spec.md §8）、.ts、.avi、.h264 など containers-spec.md §8 と §9 の末尾ならその形式、それ以外は MP4 のファイルになる。入力と同一パスは常に拒否する |
| `--format json\|xml\|csv` | | 実行レポートの形式。デフォルト json（probe と同一） |
| `--faststart` | | moov を先頭に配置する。既定は faststart であり、指定しなくても先頭に配置する（§9 の分岐3 で確定） |
| `--no-faststart` | | moov を末尾に配置する |
| `--overwrite` | | 出力先が既存の場合に上書きを許可する。指定なしで既存なら失敗（§6） |
| `--without <track>[,<track>...]` | | 指定した番号のトラックを外す。番号は probe のレポートと同じく 0 から数える。この引数なしでトラックが外れることはない。外したのは指定によるものなので、レポートの `not_carried_over` には載せない。残った同じ種類のトラックがどれも有効でなければ、最初の1つを有効にする。そうしないと、プレーヤーはどれも再生しない |
| `--input-rate <rate>` | | コンテナの無いストリームが示していない、1秒あたりの画像の数。25、29.97、30000/1001 のように書く。23.976、29.97、59.94、119.88 は、分母が 1001 の分数を指す（containers-spec.md §9） |

v1 では部品ごとのバイナリとする（§9 の分岐1 で確定）。単一バイナリへの統合は将来の統合段で扱う。本書では `remux` を部品名として書く。

## 4. 入力の型（事前契約チェック）

書き始める前に、movie-model-spec.md §3 の規則で入力を読む。次の条件のどれかを満たさない場合は、何も書かずに失敗する。

| チェック | 条件 | 失敗時の分類 |
|---|---|---|
| ファイル存在 | 入力が存在し読み取れる | `io_error / file_not_found` |
| コンテナ判定 | §2 のコンテナのどれかである | `unsupported_format / unsupported_format` |
| 破損判定 | movie-model-spec.md §3 の条件を満たす。すべてのボックスがファイルの中で終わり、1トラックの全テーブルが同じサンプルを示し、すべてのサンプルがファイルの中にある | `corrupt_file / truncated`、`invalid_header`、`missing_required_box` のいずれか（本部品が返す corrupt_file はこの3コードに限る。§8） |
| ストリーム有無 | 映像または音声トラックが1本以上ある | `unsupported_format / no_streams`（新設） |
| メディアの場所 | メディアがそのファイル自身にある | `unsupported_format / external_media_data` |
| トラック種 | 全トラックが、コピーできる種別である（movie-model-spec.md §5.1） | `unsupported_format / unsupported_track_type` |
| サンプルの有無 | 1つ以上のトラックにサンプルがある（初期化セグメントにはない） | `unsupported_format / no_samples` |
| 格納可能性 | ファイルが暗号化されておらず、音声の1パケットが1フレームだけを持つ（§4.1） | `unsupported_format / unsupported_combination`（新設） |
| 再生速度 | 入力がフラグメント化されている場合、一部を別の速度で再生するトラックがない（movie-model-spec.md §5.1） | `unsupported_format / unsupported_edit_list` |
| 繰り返し | メディアを繰り返す回数が多すぎる編集リストがない（movie-model-spec.md §4.4） | `unsupported_format / unsupported_edit_list` |
| 出力先 | 出力パスが入力と異なる | `io_error / output_is_input`（新設） |
| | 出力が既存でないか、`--overwrite` がある | `io_error / output_exists`（新設） |

対応できないトラック種（ヒントトラック等）が入力に含まれる場合は、黙って落とさず `unsupported_track_type` で失敗する（§4。§9 の分岐2 で確定）。

### 4.1 格納できるもの

トラックのコーデックは調べない。サンプルを、サンプルエントリと一緒にバイト単位でコピーし、出力のコンテナの系統も入力と同じにする（movie-model-spec.md §5.4）。そのため、入力で正しいサンプルエントリは、本部品が知らないコーデックであっても、出力でも正しい。格納できないのは、書き出し処理が作り直さないものである（movie-model-spec.md §5.1）。

- 暗号化されたトラック（サンプルエントリ `encv`・`enca`・`encs`・`enct`）
- 1パケットが複数のフレームを持つ音声

どちらも `unsupported_format` / `unsupported_combination` で失敗する。

## 5. 処理仕様

1. **サンプルコピー**: 各トラックについて、サンプル（映像フレーム／音声フレーム）をバイト列のまま新しいチャンク配置へコピーする。サンプルの中身には一切触れない
2. **サンプルテーブルの再構築**: テーブルは、読み取ったサンプルから書く。どのサンプルにも、入力と同じサイズ、長さ、合成オフセット、同期フラグ、サンプルエントリを示す（movie-model-spec.md §5.2）
3. **タイミングの保持**: 出力は、すべてのサンプルを、入力と同じ時刻に再生する。入力がフラグメント化されていなければ、編集リストをバイト単位でコピーし、フラグメント化されていれば新しく書く（movie-model-spec.md §5.3）。トラックの duration はメディアを再生する時間の長さ、ファイルの duration はいずれかのトラックが何かを再生する最も遅い時刻である
4. **moov 配置**: 既定（faststart）では moov を mdat の前に置く。`--no-faststart` の場合のみ末尾に置く。サンプルサイズは事前に全て分かるため、moov のサイズを先に確定し、単一パスで書く
5. **アトミックな書き出し**: 出力は一時ファイルへ書き、検証（§7）を通過した後にだけ最終パスへ移動する。途中失敗で中途半端な出力ファイルを残さない（movie-model-spec.md §5.6）
6. **メタデータ**: タグとチャプタは入力から出力へ引き継ぐ（v1 の既定として確定。§9 の分岐4）。内容が有効なままのボックスは、ほかもすべて引き継ぐ。引き継がないものはレポートに書く（movie-model-spec.md §5.4）

## 6. 出力仕様

### メディアファイル

- MP4 コンテナ、入力と同一のコーデック・解像度・fps・サンプルレート・チャンネル数を持つ全トラックを含む

### 実行レポート（stdout、形式は `--format` で切替）

probe の出力構造と同格の1文書で、少なくとも次を含む。

| フィールド | 内容 |
|---|---|
| `input` | 入力パス、format、duration、サイズ、ストリーム数、`start_time`、`unreferenced_media_bytes`（movie-model-spec.md §7） |
| `output` | 出力パス、ファイルサイズ、faststart の有無（moov 先頭かどうか） |
| `streams[]` | トラックごとのコピー結果（codec、サンプル数、duration） |
| `not_carried_over` | 入力にあり出力にないボックスのパス（movie-model-spec.md §7） |
| `verified` | 事後検証（§7）の合否（真偽値） |
| `checks[]` | 検証項目ごとの期待値・実測値・合否 |

人間向けの要約行（ffmpeg-skill の `wrote` 行のようなもの）は置かない（§9 の分岐6 で確定）。レポートは構造化データのみとし、人間向けの要約は呼び出し側の責務とする。

## 7. 出口検証

書いたファイルに出力の名前を付ける前に、ファイルを開き直し、入力と同じ規則で読んで、入力と比べる。1項目でも外れたら「検証不一致」として失敗扱いにする（§8）。検査の規則は movie-model-spec.md §6 に定める。レポートでの検査の名前は次のとおりで、i はトラックの番号である。

| 検査 | 規則 |
|---|---|
| `stream_count` | 完全一致 |
| `stream{i}.codec_type`、`stream{i}.codec_name` | 文字列の完全一致 |
| `stream{i}.width`、`stream{i}.height`（映像）、`stream{i}.sample_rate`、`stream{i}.channels`（音声） | 整数の完全一致。入力にない値は、出力にもあってはならない |
| `track{i}.sample_count` | 完全一致 |
| `track{i}.payload_digest` | 全サンプルに対するダイジェストの一致。出力のバイト列は、出力自身のテーブルが示す位置から読む |
| `track{i}.sample_table` | すべてのサンプルのサイズ、長さ、合成オフセット、同期フラグ、サンプルエントリ、`sdtp` のバイト、サンプルグループが入力と同じである |
| `track{i}.presentation` | すべてのサンプルが、入力と同じ時刻に再生される |
| `track{i}.sample_entries` | `stsd` のバイト列が入力と同じである |
| `stream{i}.duration`、`format.duration` | \|入力 − 出力\| ≤ 0.05秒。(a) を参照 |
| `header_times`、`box_versions`、`file_type`、`carried_boxes` | movie-model-spec.md §6 |
| `mdat_payload_size` | mdat の中身の大きさが、全サンプルのサイズの合計と同じである |
| `faststart` | 要求された場合に限り、moov が mdat より前にある。どちらのモードでも検査する |
| `output_size` | ファイルの大きさが、書いたバイト数と同じである |

(a) duration の許容差は絶対値であり、境界を含む。この許容差のために見逃すものはない。`presentation` は全サンプルの時刻を、`header_times` はヘッダの長さを、この許容差なしで比べる。

(b) avg_frame_rate と bit_rate は検証項目としない。どちらも、厳密に比べているサンプルの数、サイズ、長さから決まる値である。

書き出し処理が、自分で `verified` を立てることはない。出力のために計算した値は、比較に使わない。検証と入力の読み取りは、同じ読み取り処理を使う。そのため、この読み取り処理が誤解しているファイル形式の規則は、ここでは見つからない。それは、独立した読み取り実装を使うテスト（§10）で見つける。
## 8. エラー分類

失敗は標準エラーに、次の形の JSON を1行（末尾に改行）で返す:

```
{"error":{"code":"<コード>","category":"<カテゴリ>","message":"<人間向けの説明>"}}
```

エラーは、オブジェクトのフィールド `details` を追加で持つことがある。`unsupported_track_type` では入力のトラック、`mismatch` では失敗した検査とその期待値・実際の値である。

- 契約に含まれるのは **category、code、終了コード** である。message は人間向けの説明であり、その文面は契約に含まれない（実装が変えてよい）
- OMVA 家族全体のエラーカテゴリ・コードは **OMVA Error Taxonomy Registry 0.4** が定める。同文書の §6 に従い、本節は (1) remux がレジストリから参照するコードとその remux における発生条件、(2) remux がレジストリに新規登録するコード、の二部構成とする

**1. レジストリから参照するコード。** remux が返すカテゴリとコードは以下に限る（OMVA Error Taxonomy Registry 0.4、§4.1、§4.3、§4.4、§4.6）。各コードの発生条件は、以下に、本部品の言葉で定義する

| category | code | 発生条件 |
|---|---|---|
| io_error | file_not_found | 入力が存在しない |
| io_error | io_error | 読み取り中に I/O 失敗が発生する |
| io_error | output_exists | 出力先が既存で `--overwrite` が指定されていない |
| io_error | output_is_input | 出力パスが入力パスと同一である |
| io_error | write_failed | 書き込み中に I/O 失敗が発生する |
| unsupported_format | unsupported_format | 入力が MP4/MOV でない、moov が圧縮されている、またはどのフィールドにも収まらない時刻が必要になる |
| unsupported_format | unsupported_track_type | 対応できない種別のトラック（ヒントトラック等）が含まれている |
| unsupported_format | unsupported_combination | ファイルが暗号化されているか、音声の1パケットが複数のフレームを持つ（§4.1）。Matroska のファイルに、ムービーで表せない部分がある（matroska-spec.md §3・§4・§6） |
| unsupported_format | unsupported_codec | Matroska のファイルに、MP4 のサンプルエントリが無いコーデックのトラックがあり（matroska-spec.md §5）、`--without` で外していない。外すための引数をメッセージに示す |
| invalid_argument | track_out_of_range | `--without` の番号のトラックが無い |
| invalid_argument | invalid_request | `--without` がすべてのトラックを外す。または、時刻を示しているファイルに `--input-rate` を指定した |
| unsupported_format | missing_frame_rate | コンテナの無いストリームが1秒あたりの画像の数を示しておらず、`--input-rate` の指定も無い |
| unsupported_format | no_streams | 映像・音声トラックが1つも無い |
| unsupported_format | no_samples | どのトラックにもサンプルが無い |
| unsupported_format | external_media_data | トラックのメディアが別のファイルにある |
| unsupported_format | unsupported_edit_list | 入力がフラグメント化されていて、トラックの一部を別の速度で再生する。または、編集リストがメディアを繰り返す回数が多すぎる |
| corrupt_file | truncated | 入力が途中で切れている、または宣言された範囲・長さが実データの終端を超えている |
| corrupt_file | invalid_header | ヘッダ・構造の前提が成り立っていない |
| corrupt_file | missing_required_box | 形式上必須のボックス（moov 等）が存在しない |
| verification_failed | mismatch | §7 の検査が1つでも外れたか、書いたファイルを読めない |

- 注意（規定）: 本部品が返す corrupt_file のコードは上記の3コード — `truncated` / `invalid_header` / `missing_required_box` — に限る。MP3 専用の `no_audio_frames` は返さない（OMVA Error Taxonomy Registry 0.4、§7 の移行作業による）
- 注意（規定）: 検証不一致の場合は `verification_failed` として終了コード 1 で失敗する（終了コードは 1 に統一する。レジストリの決定 D7）。出力は §5 の項目5の一時ファイル方式により、検証を通過したものだけが最終パスへ移動するため、不一致のときに中途半端な出力ファイルが最終パスに残ることはない（不一致時は一時ファイルを破棄する）

**2. 本仕様で新規定義するコード。** 上記のコードのうち、以下は本仕様によって導入され、remux を利用部品として OMVA Error Taxonomy Registry 0.4 に登録されている: `output_exists`、`output_is_input`、`write_failed`（OMVA Error Taxonomy Registry 0.4、§4.1）；`unsupported_combination`、`no_streams`（§4.3）；`mismatch`（§4.6）。本仕様はこれら以外のコードを定義しない。上記に残る `file_not_found`、`io_error`（§4.1）、`unsupported_format`、`unsupported_track_type`、`no_samples`、`external_media_data`、`unsupported_edit_list`（§4.3）、`truncated`、`invalid_header`、`missing_required_box`（§4.4）は、OMVA 家族の他所で導入されたコードの参照である

- 注意: OMVA 家族の他部品は追加のカテゴリ・コードを用いる。これらは OMVA Error Taxonomy Registry 0.4 で定義されており、本仕様の契約の範囲外である
## 9. 判断の分岐と決定

分岐1〜4と6は v1 の規範として確定し、本文へ反映済みである（確定の根拠は実装の確定した挙動と、OMVA Error Taxonomy Registry (0.1) の決定）。分岐5のみ未決として残す。

1. **呼び口の形（確定）**: 部品ごとのバイナリ（`probe`、`remux`、…）とする。単一バイナリ＋サブコマンドへの統合は、プロダクト名の確定と合わせて将来の統合段で扱い、本書の範囲外とする
2. **対応できないトラック種の扱い（確定。v0.5 から字幕には対応）**: v1 では、対応できない種別のトラックが1つでも含まれる入力は `unsupported_track_type` で失敗する。黙って落とすことは禁止であり（既存スキルの #397 の教訓）、「コピーするが verified の対象外とする」ことも v1 では行わない
3. **faststart のデフォルト（確定）**: 既定は faststart（moov を mdat より前に配置）。`--no-faststart` を指定した場合のみ末尾に配置する
4. **メタデータ・チャプタの引き継ぎ範囲（確定）**: タグとチャプタは引き継ぐ。ボックスごとの規則は movie-model-spec.md §5.4 に定める
5. **修復（repair）の範囲（未決）**: `export.py --preset copy --repair` 相当の「壊れた入力の読み飛ばし救済」を v1 に含めるか。含める場合は、破損判定（§4）と矛盾しない設計（どこまで壊れていたら救済し、何を捨てたか報告する）が別途必要になる。本文（§2・§4）は修復を含めない前提で書かれており、この分岐が決まるまでは修復は行わない
6. **検証不一致時の振る舞い（確定）**: 終了コードは 1 に統一する（レジストリの決定 D7。失敗の種類の区別は category / code で行う）。出力ファイルは一時ファイル方式（§5 の項目5）により検証通過後にのみ最終パスへ移動するため、不一致時に出力ファイルが最終パスに残ることはない。レポートに人間向けの要約行は置かない（§6）

## 10. テスト観点（実装時に用いる受け入れ条件）

- probe で確立した突合方式を流用する: ffmpeg で生成したサンプル（B-frame あり H.264＋AAC、複数音声トラック、VFR 素材）について、§7 の検査がすべて合格すること
- 外部 Issue の再現ケースを回帰テストに含める: 複数音声トラックで第2トラックが落ちないこと（#397 の型）、faststart 指定で moov が先頭に来ること（#275 の型）
- 異常系: 存在しないファイル、MP4 でないファイル、途中で切れた MP4、出力先既存（`--overwrite` なし）が、§8 の分類どおりに返ること
- ffprobe との突合（自前 probe だけでなく ffprobe でも出力が読め、主要フィールドが一致すること）を合格条件に含める。入力と出力のパケット（バイト列、デコード時刻、表示時刻）は、ffmpeg から派生していない読み取り実装でも比べる
- フラグメント化された入力、書き出し処理に仕込んだ欠陥、壊れたファイル、長い収録: movie-model-spec.md §10
- §4.1: 非圧縮音声と ProRes の QuickTime ファイルと、字幕・チャプター・タイムコードのあるファイルが、変わらずにコピーされること。書き込みの前に、暗号化されたトラックが `unsupported_combination` で、ヒントトラックが `unsupported_track_type` で拒否されること

## 11. ffmpeg との比較

2026-12-23 に ffmpeg 9.1（`-map 0 -c copy -movflags +faststart`）で測定した。時刻は mp4box.js 2.6.0 と GStreamer 1.24.2 で、パケットはダイジェストで判定した。

- **優れる点: 複数の編集を持つ音声。** join の出力の音声トラックは、入力ごとに1つの編集を持つ。ffmpeg は、つなぎ目の前後のパケットを2回以上コピーする。20 本のクリップをつないだファイルでは、AAC の 2,620 パケットが 3,437 パケットになる。ffmpeg 自身でデコードすると、2,661,580 サンプルではなく 3,517,644 サンプルになり、19 秒長い。ffmpeg は警告を出すが、終了コードは 0 である。remux の出力は、入力と同じパケットと編集リストを持つ
- **優れる点: 負の合成オフセットを持つ、フラグメント化されたファイル**（ffmpeg が `-movflags cmaf` で書くもの）。ffmpeg の出力では、映像が音声に対して1枚分（33 ミリ秒）遅れて始まる。remux の出力では入力と同じになる
- **優れる点: 残さなかったもの。** ファイルに4つのボックスを加えて試した。`uuid`、`emsg`、`udta/XMP_`、`udta` の中の未知のボックスである。ffmpeg は、4つとも何も知らせずに落とした。remux は3つをコピーし、`emsg` をレポートに書いた
- **優れる点: 検証。** ffmpeg は、書いたファイルを読み返さない
- **優れる点: 既定で全トラックをコピーする**（2026-12-25 に測定）。ffmpeg は、`-map 0` がなければ、映像と音声を1本ずつしかコピーしない。2本目の音声トラックと字幕トラックは、何も知らせずに落とし、終了コード 0 で終わる。カメラのタイムコードトラックは、新しいものに置き換える
- **劣る点: 読めるもの。** ffmpeg は、はるかに多くのコンテナを読める
- **劣る点: MOV から MP4 への変換。** ffmpeg は、QuickTime のサンプルエントリを MP4 のものに書き換える。remux はそのまま残す（movie-model-spec.md §12-5）
- **遅い点:** 4.4 GB のファイルで 7.8 秒かかった。ffmpeg は 4.0 秒だった。出口検証が、すべてをもう一度読むためである

## 変更履歴

- v0.10（2027-01-02）: コンテナの無いストリームを読み書きし、`--input-rate` でフレームレートを指定できる（containers-spec.md §9）
- v0.9（2027-01-02）: さらに12の形式で書き出す（containers-spec.md §8）
- v0.8（2027-01-01）: MPEG トランスポートストリームを読む（mpegts-spec.md）
- v0.7（2027-01-01）: 出力の名前によって、MP4、Matroska、WebM のどれを書くかが決まる
- v0.6（2027-01-01）: Matroska と WebM のファイルを読む（movie-model-spec.md v0.8）。`--without` で、指定したトラックを外せる
- v0.5（2026-12-25）: movie-model-spec.md v0.7 に合わせた。字幕、チャプター、タイムコード、時刻つきメタデータをコピーする。§4.1 の組み合わせのリストをなくした。このリストは、コンテナを別の系統に変える remux を想定していた。本部品はコンテナの系統を変えないので、入力で正しいものは出力でも正しい。リストは、QuickTime ファイルの非圧縮音声と ProRes、MP4 の Opus・FLAC・ALAC という正しいファイルを拒否するだけだった
- v0.4（2026-12-24）: movie-model-spec.md v0.4 に合わせた。メディアを何百万回も繰り返す編集リストを拒否する（同 §4.4）。フラグメント化された入力が AAC の始まりを示していれば、出力も、Apple のソフトウェアが必要とする方法でそれを示す（同 §5.3）。`iTunSMPB` のあるファイルでは、レポートの長さが収録の長さになる。フラグメント化されていない入力では、出力は1バイトも変わらない。例外は1つで、この項目と長さ 0 の編集が両方ある場合、`mvhd` と `tkhd` の長さが収録の長さになる
- v0.3（2026-12-23）: 読み取り、書き出し、出口検証を movie-model-spec.md に移し、cut・extract・join と共有した。フラグメント化されたファイルを読む（v0.2 までは出力が空になり、`verified` は true だった）。出口検証は、書いたファイルそのものを読む。v0.2 までは、ファイルへ書く途中のバイト列からペイロードのダイジェストを計算していたので、サンプルの位置が誤っていても合格した。検査 `sample_table`・`presentation`・`sample_entries`・`header_times`・`box_versions`・`file_type`・`carried_boxes` を加えた。`output_size` は書いたバイト数と比べる。レポートに `start_time`・`unreferenced_media_bytes`・`not_carried_over` を加えた。エラー `no_samples`・`external_media_data`・`unsupported_edit_list` と、フィールド `details` を加えた。§11 を加えた。レジストリのバージョンは 0.4 とした
- v0.2 correction (2026-12-09): §8をRegistry §6に定める二部構成へ再編成（第1部：remuxにおいて参照されるコードとその発生条件、第2部：本仕様が導入する6つのコード — output_exists, output_is_input, write_failed, unsupported_combination, no_streams, mismatch）。規範本文中のレジストリ名を「OMVA Error Taxonomy Registry」に統一（一部に「Error Classification Registry」という表記が残存していた）。コード・カテゴリ・発生条件の変更はなく、実装上の変更も不要。本仕様についてRegistry §7への移行を完了した。

- v0.2 訂正（2026-12-08）: §7（検証）を、すべての比較規則が規範的になるよう書き直した。完全一致項目を明示的に列挙（stream_count、ストリームごとの codec_type/codec_name、映像の width/height、音声の sample_rate/channels、トラックごとの sample_count・payload digest と合計の mdat_payload_size）。duration の許容誤差（ストリームごとの duration と format.duration）は、表示丸め前の解析値に対する絶対誤差 0.05秒に固定。欠損値の比較規則（両側欠損は合格、片側のみ欠損は不合格）を定義。avg_frame_rate と bit_rate は、既に完全一致または許容誤差で検証済みの量からの決定論的導出であることを理由に検証項目から除外。出力ファイルサイズの ±5% ガイドラインは、moov サイズがサンプルテーブル再構成により正当に変動し得る一方で構造的乖離はトラックごとのペイロード検査で既に厳密に検出されることを理由に、output_size > 0 の規則に置き換え。faststart の配置検査は faststart 指定時に限らず両モードで行うことを明記。実装の変更は不要であり、本仕様は verify() が既に実装している規則を記述したものである。
- v0.2 訂正（2026-12-08）: §4.1 の格納可能な組み合わせの規範リストを追加（issue #17）；§8 の `unsupported_combination` 行を §4.1 に整合；§10 に許可／非許可の組み合わせの再現ケースを追加；参照実装は、書き込み前の事前チェックにおいて（最初の stsd エントリだけでなく）リスト全体を強制するよう修正した。
- v0.2（2026-12-07）: Fable レビュー指摘 #12・#31 への対応と、OMVA エラー分類レジストリ (0.1) への移行。§9 の分岐2（トラック種は `unsupported_track_type` で弾く）・分岐3（faststart 既定 ON）・分岐4（タグ・チャプタを引き継ぐ）・分岐6（終了コードは 1 に統一し、一時ファイル方式により不一致時の出力は最終パスに残らない。要約行は置かない）を v1 の規範として確定し、本文（§2〜§6・§8）へ反映した。分岐1（部品ごとのバイナリ）も実装の確定した形として決定し、分岐5（repair）だけを未決として残した。§8 の corrupt_file を完全列挙（`truncated` / `invalid_header` / `missing_required_box`）に改め、`unsupported_track_type` を追加した
- v0.1（2026-12-05）: 初版（たたき台）
