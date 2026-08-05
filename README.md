# baloma

Backlog の課題を読み書きするための、コンパクトな非公式 CLI。

人間と AI エージェントの両方が、実際の開発フローの中で Backlog の課題を扱えるようにすることを目的とします。Backlog API 全体のラッパーは目指しません。課題の読み書きに必要な機能だけを提供し、それ以外は汎用 `api` コマンドか他ツール([bee](https://github.com/nulab/bee) など)に譲ります。

## ステータス

仕様策定中。まだコードはありません。

## ドキュメント

- [要件と設計方針](docs/requirements.md)
- [CLI 設計と使用イメージ](docs/cli-design.md)
- [設定と権限モデル](docs/config.md)
- [アーキテクチャ](docs/architecture.md)

## 技術方針(概要)

- Rust で実装し、シングルバイナリで配布する
- Windows を含むクロスプラットフォームのビルドを前提にする
- 詳細は [アーキテクチャ](docs/architecture.md) を参照
