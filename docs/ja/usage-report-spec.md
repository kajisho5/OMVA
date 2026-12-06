# OMVA usage-report 仕様（利用記録の集計ビュー）v0.1

2026-12-06 作成。各部品が残せるローカルの利用記録（README「Usage recording」、src/usage.rs）を、読み取り専用で集計して表示する usage-report の仕様。ロードマップの第0段（「利用記録を収集し、操作別に集計できる」）に対応する。

状態: 実装済み（src/usage_report.rs）。受け入れテスト: tests/usage_report/run_tests.py。

## 1. 役割と責任

- **利用記録を読み、集計を報告する。** それ以外はしない。記録・編集・ローテーション・削除は行わない
- **読み取り専用。** 記録ファイルは読み取りでのみ開き、変更しない。usage-report はファイルを作らない
- **usage-report 自身の実行は記録しない**（`OMVA_USAGE_LOG` の値によらない）。記録を読むことで記録が変わることはない
- 記録ファイルの形式はこの部品では変えない。形式の定義は src/usage.rs の出力である

## 2. 入力

### 2.1 コマンドライン

`usage-report [--format json|xml|csv] [<usage.jsonl>]`

- `--format` はレポートの形式を選ぶ。既定は `json`
- `<usage.jsonl>` は読む記録ファイル。省略時は次の順で決める
  1. `OMVA_USAGE_LOG` が空・`0`・`1` 以外の値なら、その値をパスとする
  2. それ以外は、記録側が `OMVA_USAGE_LOG=1` のときに使う既定パス（`$XDG_STATE_HOME/omva/usage.jsonl`、または `~/.local/state/omva/usage.jsonl`。Windows は `%LOCALAPPDATA%\omva\usage.jsonl`）
- 読み取りに、記録が有効である必要はない

### 2.2 何をレコードと数えるか

ファイルは LF 区切りの行として読む。空白だけの行は空行とする。それ以外の行は、次の7つのメンバーをちょうど1回ずつ（順序は問わない）持つ単一の JSON オブジェクトであるときに限り、**レコード**である。

| メンバー | 必要な型 |
|---|---|
| `flags` | 文字列の配列 |
| `kind` | 文字列または null |
| `reason` | 文字列または null |
| `seconds` | 指数表記なしで書かれた0以上の数値（整数部は12桁以内） |
| `status` | 文字列 `completed` または文字列 `failed` |
| `tool` | 空でない文字列 |
| `version` | 文字列 |

それ以外の空行でない行（JSON でない、オブジェクトでない、メンバーの不足・余分、型の不一致、UTF-8 でない）は**無効行**である。無効行を黙って捨てることはしない。集計からは除外し、件数を数え、先頭20件の行番号（1始まり）をレポートに列挙し、列挙を打ち切ったかどうかも示す。

## 3. 集計

- **全体** — 全レコードの実行回数、成功数、失敗数、合計秒数、平均秒数
- **ツール別**（`tool` でまとめ、名前順）— 実行回数、成功数、失敗数、合計秒数、平均秒数、およびそのツールの失敗件数（`kind`・`reason` の組ごと）
- **失敗理由の全体集計** — 失敗レコードの件数（`kind`・`reason` の組ごと）

失敗の行は件数の多い順に並べる。件数が同じ場合は kind、次に reason の順で、null は文字列より前に置く。kind と reason がどちらも null の失敗レコードは、それだけで1つの行になる。

`flags` と `version` は検証するが、v0.1 では集計しない。

### 3.1 計算

秒数は、各レコードの10進表記の文字列から、マイクロ秒単位の整数として誤差なく合計する（小数第7位以降は記録側が書くことはないが、あれば四捨五入する）。平均は合計を実行回数で割り、マイクロ秒単位に四捨五入する。秒数は常に小数6桁で書く。実行回数が0のときの平均は null（JSON）、または欠落（XML は属性を省略、CSV は空欄）とする。

## 4. 組み込み検証

報告の前に、ツール別の集計を、同じバイト列に対する独立した2回目の走査（グループ分けをせず、通しのカウンタだけを持つ）と照合する。次のすべてが成り立たなければならず、それぞれがレポートの `checks` に列挙される。

`lines`、`lines_accounted`（レコード＋無効行＋空行＝行数）、`blank_lines`、`records`、`invalid_lines`、`runs_sum_over_tools`、`completed_sum_over_tools`、`failed_sum_over_tools`、`completed_plus_failed`、`failure_counts_sum_over_tools`、`failure_counts_sum_overall`、`total_seconds_sum_over_tools`。

1つでも成り立たない場合はレポートを出力せず、構造化エラー `verification_failed` / `aggregate_mismatch` で終了する。

## 5. レポート

成功時はレポートを標準出力に書き、終了コードは 0。

### 5.1 JSON

```json
{
  "input": { "path": "...", "lines": 3, "records": 2, "invalid_lines": 1, "blank_lines": 0, "invalid_line_numbers": [3], "invalid_line_numbers_truncated": false },
  "totals": { "runs": 2, "completed": 1, "failed": 1, "total_seconds": 0.020000, "mean_seconds": 0.010000 },
  "tools": [
    { "tool": "cut", "runs": 1, "completed": 0, "failed": 1, "total_seconds": 0.000000, "mean_seconds": 0.000000, "failures": [{ "kind": "io_error", "reason": "file_not_found", "count": 1 }] },
    { "tool": "probe", "runs": 1, "completed": 1, "failed": 0, "total_seconds": 0.020000, "mean_seconds": 0.020000, "failures": [] }
  ],
  "failures": [
    { "kind": "io_error", "reason": "file_not_found", "count": 1 }
  ],
  "verified": true,
  "checks": [
    { "name": "lines", "expected": "3", "actual": "3", "ok": true }
  ]
}
```

（`checks` はここでは省略している。レポートには12項目すべてが並ぶ。）

### 5.2 XML

ルート要素は `usage-report` で、属性 `verified` を持つ。子要素は順に、`input`（属性は JSON と同じ。列挙された行ごとに子要素 `invalid_line number="…"`）、`totals`、`tools`（ツールごとに `tool name="…"`、その子に `failure`）、`failures`（子に `failure`）、`checks`（子に `check`）。kind・reason・平均が null のときは属性を省略する。

### 5.3 CSV

ヘッダー行はない。各行の先頭フィールドが行の種類で、行は次の順に並ぶ。

| 行 | 行の種類に続くフィールド |
|---|---|
| `input` | path, lines, records, invalid_lines, blank_lines, invalid_line_numbers_truncated |
| `invalid_line` | 行番号（列挙された行ごとに1行） |
| `totals` | runs, completed, failed, total_seconds, mean_seconds |
| `tool` | tool, runs, completed, failed, total_seconds, mean_seconds |
| `tool_failure` | tool, kind, reason, count |
| `failure` | kind, reason, count |
| `check` | name, expected, actual, ok |
| `verified` | `true` |

kind・reason・平均が null のときは空欄とする。

## 6. エラー

終了コードと入出力の作法は既存部品と統一する: 成功 0 / 構造化エラー 1（stderr に JSON、stdout には何も書かない）/ 引数の構文エラーは usage 行を表示して 2。

| 分類 | コード | 条件 |
|---|---|---|
| `io_error` | `file_not_found` | 記録ファイルが存在しない |
| `io_error` | `not_a_regular_file` | パスが通常のファイルではない（ディレクトリなど） |
| `io_error` | `io_error` | ファイルを開けない、または読めない |
| `invalid_argument` | `no_default_path` | ファイルの指定がなく、既定の場所も決められない |
| `verification_failed` | `aggregate_mismatch` | §4 の検証が成り立たない |

usage エラー（終了コード 2、stderr に `Usage: usage-report [--format json|xml|csv] [<usage.jsonl>]` の1行のみ）: `--format` の値が未知、`--format` に値がない、`--` で始まるその他のオプション、入力ファイルが2つ以上。

空の記録ファイルはエラーではない。実行回数0のレポートを返す。

## 7. 未決事項

v0.1 では決めていない。失われないようここに記録する。

1. `flags` 別（どのオプションがどれだけ使われたか）と `version` 別の集計
2. 絞り込み（特定のツールだけ、など）と、複数の記録ファイルの合算
3. 将来、記録形式にフィールドが増えたとき、未知の余分なメンバーを持つレコードを受け入れるかどうか（v0.1 は無効行として数える）
4. 平均以外の実行時間の統計（中央値、最大値）
