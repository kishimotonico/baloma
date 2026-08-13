---
key: DOGFOOD-17
summary: API リクエストログを JSON Lines 化し、stats コマンドで集計できるようにする
type: タスク
status: 未対応
url: https://baloma-dev.backlog.com/view/DOGFOOD-17
---

<!-- baloma:description -->

## 背景

無料プランのスペースでの動作確認を見据えて、API リクエスト数を抑える設計にしたい。その前提として、まずリクエスト数を人間が簡単に確認できる仕組みが要る。Web UI や常駐テレメトリ(metrics / opentelemetry 系)は短命 CLI には過剰なので採用しない。

baloma は既に全 HTTP リクエストを tracing でログファイルに1行ずつ記録している(method / path / status / elapsed_ms / 実行相関 ID / コマンド名)。足りないのは書式が機械可読でないことと、集計して見る道具だけ。

## 現状

- ログファイル(~/.local/state/baloma/logs/baloma-YYYY-MM-DD.log)は tracing-subscriber のテキスト書式で、集計・jq 処理に向かない
- リクエスト数を知るには人間がログを目視するしかない

## やること

- ログファイルの書式を JSON Lines に変える(tracing-subscriber は導入済みで、json フィーチャの有効化と fmt レイヤーの変更で済む見込み)。--verbose で stderr に出す診断出力は人間向けのテキストのまま変えない
- 集計用サブコマンド baloma stats を追加する
  - 既定: 直近24時間の総リクエスト数、コマンド別、HTTP ステータス別(429 は強調)の集計
  - --since で期間指定(例: 7d)。ログの保持期間は現行の14日ローテーションのまま
  - --json で機械可読出力(data / meta エンベロープは他コマンドに合わせる)
  - 読み取り専用。ログがなければ「データなし」を返し、本体の動作に影響しない
- docs/cli-design.md のログ仕様と、コマンド一覧に stats を反映する

## 実装時に詰める

- JSONL の具体的なフィールド構成(tracing の json 出力の既定形をそのまま使うか、フラットに整形するか)
- stats の集計軸の細部。v1 は上記の最小構成とし、パーセンタイル等は要望が出てから

## 受け入れ条件

- ログファイルが1行1 JSON になり、jq で直接集計できる
- baloma stats で直近のリクエスト数がコマンド別・ステータス別に見える
- 計測のための書き込み経路やフックを本体に追加していない(既存 tracing の書式変更のみ)
- cargo fmt / clippy -D warnings / test がすべて通る
