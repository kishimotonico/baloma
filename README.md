# baloma

baloma: Backlog Mini Agent — a compact CLI for AI agents to work with Backlog issues.

[Backlog](https://backlog.com/ja/) の課題を読み書きする、コンパクトな非公式 CLI です。Claude Code や Codex などの AI エージェントが Backlog の課題を簡単に扱えるようにすることを目的にしています。

## 特徴

- API や MCP では扱いづらい添付ファイルを含め、課題を1コマンドでまとめて取得できます
- エージェントに許可する操作を、スペースやプロジェクトごとに制限できます
- Rust 製のシングルバイナリで、ミニマムでエージェントフレンドリーなツールです
- 課題の読み書き以外の機能はありません。必要なら `baloma api` や [nulab/bee](https://github.com/nulab/bee) を使います

## はじめかた

### 1. インストール

```bash
cargo install --locked --git https://github.com/kishimotonico/baloma
```

Rust 1.88 以上が必要です。Windows と Linux(x86_64)では、[最新リリース](https://github.com/kishimotonico/baloma/releases/latest)のビルド済みバイナリも使えます。

### 2. Backlog に接続

スペース URL と API キーを登録します。複数のスペースを使う場合は、スペースごとに繰り返します。

```bash
baloma auth login
```

環境変数でも設定できます。詳細は [config.md](docs/config.md) を参照してください。

### 3. AI エージェントにスキルを導入

```bash
npx skills add kishimotonico/baloma
```

手動で導入する場合は、`skills/using-baloma` を `.claude/skills/` や `.agents/skills/` にコピーします。

### 主なコマンド

```bash
# 自分が担当している未完了の課題
baloma issue list --project PROJ --assignee @me

# 本文・コメント・添付ファイルをまとめて書き出す
baloma issue export PROJ-123 -o ./work/

# 状態の変更とコメントを1回で行う
baloma issue update PROJ-123 --status 処理済み --comment "修正しました"
```

出力は JSON です。ほかのコマンドは `baloma --help` を参照してください。

## 権限制御

エージェントの誤操作を防ぐため、スペース・Backlog プロジェクト・操作ごとに許可する権限を設定できます。範囲の狭い設定は広い設定をまるごと置き換えるので、変更する際は必要な権限をすべて書いてください。

```toml
# ~/.config/baloma/config.toml
# acme は読み取りだけ。報告に使う CLIENT だけコメントを書ける
[spaces."acme.backlog.jp"]
permissions = ["issue:read", "comment:read", "attachment:read", "api:read"]
projects.CLIENT.permissions = ["issue:read", "comment:read", "comment:write", "attachment:read"]
```

確認は `baloma permission show`、編集は `baloma permission edit` で行います。詳細は [config.md](docs/config.md) の「権限制御」を参照してください。

## ドキュメント

設計・開発に関するドキュメントは [docs/](docs/README.md) にあります。

## 免責事項

baloma は個人が開発している非公式ツールで、株式会社ヌーラボとは関係ありません。

Backlog は株式会社ヌーラボの商標または登録商標です。

## License

MIT
