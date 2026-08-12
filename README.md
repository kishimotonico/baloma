# baloma

baloma: Backlog Mini Agent — a compact CLI for AI agents to work with Backlog issues.

[Backlog](https://backlog.com/ja/) の課題を読み書きする、コンパクトな非公式 CLI です。AI エージェントが開発フローの中で課題を扱えるようにすることを目的にしていて、人間がコマンドを打つのは初期セットアップと設定変更だけを想定しています。

## 特徴

- APIやMCP経由では扱いづらい添付ファイルを含めて、課題の本文・コメントを1コマンドでまとめて取得できます
- 状態・種別・担当者・カスタム属性は日本語の名前のまま(`--type バグ`, `--assignee @me`)指定できます
- 課題に関する以外の機能はありません
- Rust 製のシングルバイナリで、Windows を含むクロスプラットフォームで動きます

## インストール

現時点ではソースからビルドします(Rust 1.86 以上)。バイナリ配布は準備中です。

```bash
git clone https://github.com/kishimotonico/baloma.git
cd baloma
cargo install --path .
```

## セットアップ

対話形式でスペースURLとAPIキーを設定します。設定は `~/.config/baloma/config.toml` に保存されます。環境変数(`BALOMA_SPACE_URL` / `BALOMA_API_KEY`)でも設定できます。そのほかの設定項目は [config.md](docs/config.md) を参照してください。

```bash
baloma auth login
```

コマンドの一覧と詳細は `baloma --help` と [CLI 設計](docs/cli-design.md) を参照してください。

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

設計・開発に関するドキュメントは [docs/](docs/README.md) にあります。

## ステータス

v1 の機能(認証、課題の閲覧・検索・作成・更新、コメント、添付ファイル、エクスポート、汎用 `api` コマンド)は実装済みです。バイナリ配布と、エージェントの誤操作を防ぐプロジェクト単位の権限制御(構想)がこれからです。

## 免責事項

baloma は個人が開発している非公式ツールで、株式会社ヌーラボとは関係ありません。

Backlog は株式会社ヌーラボの商標または登録商標です。

## License

MIT
