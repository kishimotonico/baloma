# baloma

baloma: Backlog Mini Agent — a compact CLI for AI agents to work with Backlog issues.

[Backlog](https://backlog.com/ja/) の課題を読み書きする、コンパクトな非公式 CLI です。AI エージェントが開発フローの中で課題を扱えるようにすることを目的にしていて、人間がコマンドを打つのは初期セットアップと設定変更だけを想定しています。

## 特徴

- 課題の読み書きに特化。Wiki・プルリクエスト・通知は対象外で、専用コマンドのない操作は汎用 `api` コマンドで直接叩けます
- 状態・種別・優先度・担当者・カスタム属性は日本語の名前のまま指定できます(`--type バグ` `--status 処理中` `--assignee @me`)。ID への解決は内部で行い、名前を外してもエラーがそのプロジェクトの有効な候補を列挙します
- `--json` で機械可読な出力になります。エラーも `code` と復旧ヒント付きの JSON で返り、終了コードでエラー種別を判定できます
- 添付ファイルとエクスポートを作り込んでいます。本文・コメント・添付を1コマンドでまとめてローカルに取得できます
- Rust 製のシングルバイナリで、Windows を含むクロスプラットフォームで動きます

## インストール

現時点ではソースからビルドします(Rust 1.86 以上)。バイナリ配布は準備中です。

```bash
git clone https://github.com/kishimotonico/baloma.git
cd baloma
cargo install --path .
```

## セットアップ

スペース URL と API キーを設定します。環境変数(`BALOMA_SPACE_URL` / `BALOMA_API_KEY`)でも設定できます。設定の詳細は [config.md](docs/config.md) を参照してください。

```bash
baloma auth login
```

人間が打つコマンドはここまでです。課題の読み書きはエージェントに任せます。コマンドの一覧と詳細が必要なときは `baloma --help` と [CLI 設計](docs/cli-design.md) を参照してください。

## AI エージェントから使う

エージェントには、常に `--json` を付けるよう指示してください。結果が `data` と `meta` のエンベロープで返り、エラーも `code` と復旧ヒント付きの JSON になるので、エージェントがエラーコードで分岐できます。

Claude Code 向けには、使い方を覚えさせるスキルをこのリポジトリに同梱しています。コピーするだけで、課題の話題が出たときにエージェントが baloma を適切に使うようになります。

```bash
cp -r skills/using-baloma ~/.claude/skills/         # ユーザー全体で使う
cp -r skills/using-baloma <repo>/.claude/skills/    # プロジェクト単位で使う
```

Codex などスキル機構のないエージェントでも、AGENTS.md や CLAUDE.md に一行あれば十分使えます。

```markdown
Backlog の課題操作には baloma CLI を使う(常に --json を付ける)。使い方は baloma --help を参照。
```

## ドキュメント

使う人向け:

- [CLI 設計と使用イメージ](docs/cli-design.md)
- [設定と権限モデル](docs/config.md)

開発する人向け:

- [要件と設計方針](docs/requirements.md)
- [アーキテクチャ](docs/architecture.md)
- [意思決定の記録](docs/decisions/)

エージェントで開発する場合のルールは [AGENTS.md](AGENTS.md) にあります。

## ステータス

v1 の機能(認証、課題の閲覧・検索・作成・更新、コメント、添付ファイル、エクスポート、汎用 `api` コマンド)は実装済みです。バイナリ配布と、エージェントの誤操作を防ぐプロジェクト単位の権限制御(構想)がこれからです。

## 免責事項

baloma は非公式ツールです。Backlog は株式会社ヌーラボの商標です。

## License

MIT
