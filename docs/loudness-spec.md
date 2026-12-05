# OMVA loudness 部品仕様（第3段・初号部品）v0.1 ドラフト

2026-12-05 作成。全体設計 v0.3（video-editing-engine-overall-design.md）§4 の第3段「測る・整える」の初号部品 loudness の実装仕様。前提資料: 棚卸し（video-engine-tool-inventory.md）§2 第3段 loudness の項、既存部品（probe / remux / cut / extract / join）の CLI・レポート・エラー分類の実物。

状態: ドラフト。未実装。基盤デコード（decode v1、実装中）の完成後に着手する。

## 1. 役割と責任

- 音声の**測定**と**正規化**を行う。1部品＝1責任の原則（全体設計 §2.1-2）に照らし、loudness の責任は「音量に関する実測と、その実測に基づくゲイン調整」に限る。デコード・エンコード・コンテナの読み書きは loudness の責任ではない
- 測定の一次規格は **ITU-R BS.1770**（K 特性重み付けとゲーティングの定義）と **EBU R128 / EBU Tech 3342**（LRA の定義）。「正しさ」の最終根拠は ffmpeg の loudnorm ではなく一次規格の文面に置く（全体設計 §8「意味論の独立」）

## 2. 測定項目

| 項目 | 単位 | 定義 |
|---|---|---|
| Integrated Loudness | LUFS | BS.1770 のゲーテッド測定。K 特性重み付け → 400ms ブロック（75% オーバーラップ）→ 絶対ゲート -70 LUFS → 相対ゲート（無ゲート値 -10 LU）。チャンネル重みは BS.1770 の規定に従う（LFE は除外） |
| True Peak | dBTP | 4倍以上のオーバーサンプリングによるサンプル間ピーク |
| Sample Peak | dBFS | サンプル値そのものの最大値。True Peak と併記し、差が見えるようにする |
| LRA (Loudness Range) | LU | EBU Tech 3342。3秒ショートタームの分布（絶対＋相対ゲート後）の 10〜95 パーセンタイル |
| Momentary / Short-term Loudness | LUFS | 最大値のみを任意項目として返す（時系列そのものは返さない。v1 の範囲外） |

- 無音（全サンプルが 0、またはゲート後に残るブロックがない）入力の測定: Integrated は「測定不能」として `integrated_lufs: null` とし、理由を併記する。-∞ を数値として返さない

## 3. 入力インターフェース（decode v1 との接続）

- 入力は **PCM の WAV ファイル**に限る。loudness は圧縮音声を直接受けない
  - 想定する主経路: 基盤デコード（decode v1: AAC-LC in MP4/M4A → WAV 出力）の出力 WAV をそのまま入力にする。decode のレポート形式・構造化エラー・priming（elst）の presented 時刻の扱いは既存部品の流儀で統一されており、loudness はその WAV を「実測済みの PCM」として信頼してよいが、入口 probe での再確認は省略しない（§5）
  - 受け付ける PCM 形式: pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8（probe が WAV で返す codec_name の範囲）。float WAV は decode v1 の出力形式が確定してから判断する（未決事項）
  - サンプルレート: 任意。K 特性フィルタ係数はサンプルレートごとに導出する（48kHz 固定係数の流用はしない）。検証済みサンプルレートはテスト結果として明記する
  - チャンネル: モノラル／ステレオを v1 の必須範囲とする。5.1ch は BS.1770 のチャンネル重みを実装すれば測れるが、検証フィクスチャが揃うまで「対応」とは言わない（未決事項）
- MP4 や AAC を直接渡された場合は、黙って処理せず `unsupported_format / decode_required` で弾き、「先に decode を通す」ことをメッセージに含める（extract が WAV 出力要求に対して decode_required を返した前例に倣う）

## 4. CLI と動作モード

```
loudness [--format json|xml|csv] <input.wav>
loudness [--format json|xml|csv] <input.wav> --output <out.wav> --target <LUFS> [--true-peak <dBTP>] [--overwrite]
```

- **測定モード**（--output なし）: 測定のみを行い、ファイルは一切書き換えない・作らない
- **正規化モード**（--output あり）: 測定 → ゲイン計算 → 適用 → 出力 WAV 書き出し → 再測定と突合（§5）。ゲインは**線形ゲインのみ**（リミッタ・コンプレッサによる動的処理は v1 の範囲外）
- 目標値（--target、--true-peak）は宣言として受ける。プリセット（EBU R128 の -23 LUFS / -1 dBTP、ATSC A/85 の -24、ポッドキャストの -16 等）はエンジンに焼き込まない。全体設計 §6-6 の方針どおり、納品仕様は「仕様データを供給するインターフェース」経由で外から渡すものであり、loudness 本体は目標値を引数で受けるだけにする
- 終了コードと入出力の流儀は既存部品に統一する: 成功 0 ／ 構造化エラー 1（stderr に JSON）／ 引数の構文ミスは usage 表示で 2

## 5. 検証設計（共通フロー: 入口 probe → 実行 → 出口 probe で突合）

### 5.1 入口（実行前）

- 自前 probe で入力を実測し、WAV/PCM であること、sample_rate・channels・duration・サンプル数を取得する。宣言（呼び出し側が持つ想定値）がある場合はここで突合し、合わなければ実行前に弾く
- 正規化モードでは、測定を先に済ませ、必要ゲインと適用後 True Peak の予測を計算する。**実行前にコストと到達可能性を返す**（全体設計 §2.2-10）: 目標 Integrated に必要なゲインを掛けると True Peak 天井（--true-peak で宣言された上限）を超える場合は、両立しないことを実行前に返す。v0.1 ではこの時点で `verification_failed / target_unreachable` として止め、出力を作らない（暫定採用。最終挙動は未決事項 §9-1）
- 入力の測定値そのものが取れない場合（無音で Integrated が測定不能、等）は、推測で補わず、その事実を実行前に返す

### 5.2 出口（実行後、正規化モード）

- 出力 WAV を自前 probe で再測定し、次を `checks`（name / expected / actual / ok）として突合する。形式は remux 等の既存部品と同一とする
  - `integrated_loudness`: expected = --target、actual = 出力の再測定値。ok は |actual − expected| ≤ 0.1 LU
  - `true_peak`: expected = --true-peak 天井以下、actual = 出力の再測定値。ok は actual ≤ 天井（--true-peak 未指定時はこの check を作らない）
  - `sample_count`: expected = 入力のサンプル数、actual = 出力のサンプル数。ok は完全一致（線形ゲインはサンプル数を変えない）
  - `sample_rate` / `channels`: 入力と出力で一致すること
- 全 check が ok のときのみ `verified: true` として成功を返す。1つでも不一致なら、出力を削除し `verification_failed` で失敗を返す（全体設計 §2.2-8「検証に失敗した出力は残さない」）。コードは、目標値に届かなかった場合は `target_unreachable`、それ以外の突合不一致は既存部品と同じ `mismatch` とする

### 5.3 測定モードの検証

- 測定モードは出力ファイルを作らないため §5.2 の突合は行わない。代わりに、入口 probe の実測（sample_rate・channels・サンプル数）と、測定のために実際に読み取ったサンプル数が一致することを確認する。不一致なら `verification_failed / mismatch` とする（黙って部分的な測定値を返さない）

## 6. レポート形式

- 形式は既存部品に統一する: `--format json|xml|csv`、成功時は stdout にレポート、数値の表記（duration は小数第6位まで等）も probe 仕様の流儀に従う
- JSON の骨格（正規化モード）:

```json
{
  "input": { "path": "...", "format_name": "wav", "sample_rate": 48000, "channels": 2, "samples": 480000, "duration": 10.000000 },
  "measurement": { "integrated_lufs": -23.04, "true_peak_dbtp": -1.20, "sample_peak_dbfs": -1.31, "lra_lu": 6.2 },
  "target": { "integrated_lufs": -16.0, "true_peak_dbtp": -1.0 },
  "applied_gain_db": 7.04,
  "output": { "path": "...", "size": 960044 },
  "verified": true,
  "checks": [
    { "name": "integrated_loudness", "expected": "-16.0", "actual": "-16.03", "ok": true }
  ]
}
```

- 測定モードでは `target` / `applied_gain_db` / `output` / `checks` を出さず、`measurement` までを返す。Integrated が測定不能な入力では `integrated_lufs: null` とし、理由を `measurement.note` に併記する（§2）
- XML はルート要素を部品名（`loudness`）とし、同内容を属性と要素で表す（remux の流儀）。CSV は probe と同じくヘッダなしの固定列順で、`measurement, integrated_lufs, true_peak_dbtp, sample_peak_dbfs, lra_lu` の行を基本とする

## 7. エラー分類

分類体系は既存部品と共通（probe 仕様 §6 の体系）。loudness が返すのは以下に限る:

| category | code | 意味 |
|---|---|---|
| io_error | file_not_found | 入力ファイルが存在しない |
| io_error | io_error | その他の入出力エラー |
| io_error | output_exists | 出力先が既にあり --overwrite が無い |
| io_error | output_is_input | 出力先が入力と同一 |
| unsupported_format | unsupported_format | WAV/PCM でない、対応 PCM 形式の範囲外 |
| unsupported_format | decode_required | 圧縮音声（MP4/AAC 等）が直接渡された。先に decode を通す |
| corrupt_file | invalid_header | WAV ヘッダの値が不正 |
| corrupt_file | truncated | ファイルが途中で切れている |
| invalid_argument | invalid_range | 目標値が不正（--target が数値でない、--true-peak が正の値、等） |
| verification_failed | mismatch | 出口突合の不一致（§5.2・§5.3） |
| verification_failed | target_unreachable | 目標 Integrated と True Peak 天井が両立せず、到達できなかった |
| verification_failed | probe_unavailable | 出口の再測定（probe）が実行できなかった |

- 本仕様で新規に定義するコードは `target_unreachable` のみとし、置き場所は `verification_failed` 配下とする。それ以外は既存部品のコードを再利用する

## 8. ffmpeg（loudnorm）より良い点

原則6（全体設計 §2.1-6）の申告。この部品が上回る軸は次のとおり:

1. **測定と正規化の分離**: 測定だけでも機械可読なレポートが返る。loudnorm は正規化フィルタの副産物として測定値を出す形で、測定単体の一級のインターフェースになっていない
2. **到達の保証**: 正規化後に再測定し、目標 ±0.1 LU・True Peak 天井・サンプル数不変を突合してから成功を返す。loudnorm は目標を宣言しても到達を検証しない
3. **未達を成功にしない**: 天井と目標が両立しなければ、実行前または出口で `target_unreachable` として失敗を返す。黙って「近い値」で成功扱いにしない
4. **入力前提の実測**: 入口 probe の実測で入力形式・サンプル数を確認してから処理する。宣言と実測が合わなければ実行前に弾く
5. **構造化レポートが第一級**: 測定値・適用ゲイン・検証結果（checks / verified）が常に構造化されて stdout に返る

## 9. 未決事項

1. True Peak 天井で目標未達の場合の最終挙動: A（エラーで止める。v0.1 は暫定採用）／ B（天井内の最大ゲインを適用し、未達であることを明示して返す）
2. 5.1ch の対応範囲: チャンネル重みの実装は可能だが、検証フィクスチャが揃うまで「対応」とは言わない（§3）
3. float WAV の可否: decode v1 の出力形式の確定待ち（§3）
4. LRA と Momentary / Short-term 最大値を必須項目にするか任意のままにするか（§2）
5. 検証フィクスチャの整備: 既知信号（正弦波・既知ゲインの合成音声等）で期待値を手計算できる入力一式を用意する
6. 適用ゲインの小数精度と丸め: レポートの `applied_gain_db` の桁数と、サンプル適用時の丸め規則

## 変更履歴

- v0.1 ドラフト（2026-12-05）: 初版。第3段の初号部品として起草
