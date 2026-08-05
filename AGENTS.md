# AGENTS.md

Backlog の課題を読み書きする Rust 製 CLI。仕様は docs/ 配下(requirements → cli-design → architecture → config の順に読む)。`docs/references/backlog-api/` に API リファレンスあり。

## ルール

- 仕様にない機能を足さない。仕様の変更・追加はユーザーに相談する
- ドキュメントは追記より整理。冗長な文章や無意味な強調・装飾を書かない
- LICENSE ファイルは公開時まで置かない(MIT 予定)
- 実 API を叩くテストは書かない

## 開発フロー

- requirements.md の実装順(5フェーズ)に従う。フェーズごとに `feat/<名前>` ブランチを切り、master にローカルでマージする(GitHub の PR は使わない)
- コミットメッセージは日本語+プレフィックス(`feat:` `docs:` など)
- 仕様書で「実装時に詰める」とされた項目は案を作って進めてよい。architecture.md の「実装時の検証事項」は実際の Backlog 環境が必要なので、検証のタイミングをユーザーに相談する

## 参考

- resolver の実装時は `../bklg` の `src/bklg/resolver/` に類似実装がある
