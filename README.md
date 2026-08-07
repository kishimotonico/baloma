# baloma

Backlog の課題を読み書きするための、コンパクトな非公式 CLI。

AI エージェントが実際の開発フローの中で Backlog の課題を扱えるようにすることを目的とします。人間が直接コマンドを打つのは初期セットアップや設定変更のみを想定します。Backlog API 全体のラッパーは目指しません。課題の読み書きに必要な機能だけを提供し、それ以外は汎用 `api` コマンドか他ツールに譲ります。

## ステータス

v1 の機能(認証、課題の閲覧・検索・作成・更新、コメント、添付ファイル、エクスポート、汎用 `api` コマンド)は実装済みです。バイナリ配布の整備と、プロジェクト単位の権限制御(構想)はこれからです。

## インストール

現時点ではソースからビルドします。

```bash
cargo build --release
# target/release/baloma
```

## 使い方

```bash
# 認証(対話的に設定。環境変数 BALOMA_SPACE_URL / BALOMA_API_KEY でも可)
baloma auth login

# 課題を読む
baloma issue list --project PROJ --status 未対応
baloma issue view PROJ-123
baloma issue comment list PROJ-123

# 課題を書く
baloma issue create --project PROJ --type タスク --summary "新機能の実装"
baloma issue update PROJ-123 --status 処理中
baloma issue comment add PROJ-123 --body "対応しました" --attach ./screenshot.png

# 課題を丸ごとローカルに取得(本文 + コメント + 添付)
baloma issue export PROJ-123

# ラッパーのない操作は任意のエンドポイントを直接叩く
baloma api /space
```

AI エージェントから使う場合は常に `--json` を付けてください。結果は stdout に JSON だけが出力され、エラーもエラーコードと復旧ヒント付きの JSON で返ります。

コマンドの詳細は `baloma --help` と [CLI 設計](docs/cli-design.md) を参照してください。

## ドキュメント

- [要件と設計方針](docs/requirements.md)
- [CLI 設計と使用イメージ](docs/cli-design.md)
- [設定と権限モデル](docs/config.md)
- [アーキテクチャ](docs/architecture.md)
- [意思決定の記録](docs/decisions/)

## 技術

Rust 製のシングルバイナリで、Windows を含むクロスプラットフォームのビルドを前提にしています。詳細は [アーキテクチャ](docs/architecture.md) を参照してください。
