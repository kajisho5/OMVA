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
- 正規化モードでは、測定を先に済ませ、必要ゲインと適用後 True Peak の予測を計算する。**実行前にコストと到達可能性を返す**（全体設計 §2.2-10）: 目標 Integrated に必要なゲインを掛けると True Peak 天
...[truncated 5590 chars]