# baloma

baloma: Backlog Mini Agent — a compact CLI for AI agents to work with Backlog issues.

[Backlog](https://backlog.com/ja/) の課題を読み書きする、コンパクトな非公式 CLI です。Claude Code や Codex などの AI エージェントが Backlog の課題を簡単に扱えるようにすることを目的にしています。

## 特徴

- API や MCP では扱いづらい添付ファイルを含め、課題を1コマンドでまとめて取得できます
- 状態・種別・担当者・カスタム属性は日本語の名前のまま(`--type バグ`, `--assignee @me`)指定できます
- Rust 製のシングルバイナリで、Linux と Windows で動作を確認しています
- 課題の読み書き以外の機能はありません(必要なら `baloma api` で API を直接使うか、[nulab/bee](https://github.com/nulab/bee) を使うなどしてください)

## インストール

### Windows(x86_64)

[最新リリース](https://github.com/kishimotonico/baloma/releases/latest)から `baloma-x86_64-pc-windows-msvc.zip` をダウンロードして展開し、`baloma.exe` を PATH の通ったフォルダーに置きます。

### Linux(x86_64)

```bash
mkdir -p ~/.local/bin
curl -fsSL https://github.com/kishimotonico/baloma/releases/latest/download/baloma-x86_64-unknown-linux-musl.tar.gz | tar xz -C ~/.local/bin baloma
```

### そのほかの環境

ソースからビルドします(Rust 1.88 以上)。

```bash
cargo install --locked --git https://github.com/kishimotonico/baloma
```

## セットアップ

対話形式でスペース URL と API キーを登録します。API キーは `~/.config/baloma/credentials.toml`(Windows では `%APPDATA%\baloma\config\credentials.toml`)に保存されます。環境変数(`BALOMA_SPACE_URL` / `BALOMA_API_KEY`)でも設定できます。そのほかの設定項目は [config.md](docs/config.md) を参照してください。

```bash
baloma auth login
```

複数のスペースを使うときは、スペースごとに `auth login` を繰り返します。対象のスペースはプロジェクトキーから自動で決まり、複数のスペースに同じキーがあって決まらないときだけ `--space <ホスト>` で指定します。特定のリポジトリでだけ使うスペースは、そのリポジトリの中で `baloma auth login --here` で登録します。

Windows PowerShell 5.1 で出力をパイプやファイルに渡すと、既定の設定では日本語が文字化けします。先に次を実行してください。

```powershell
[Console]::OutputEncoding = [Text.UTF8Encoding]::new()
```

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

## AI エージェントから使う

AI エージェントに baloma を使ってもらうためのスキルを用意しています。導入すると、「課題」や「チケット」の話題が出たときにエージェントが baloma を使うようになります。[skills CLI](https://github.com/vercel-labs/skills) を使って次のコマンドで導入できます。

```bash
npx skills add kishimotonico/baloma
```

手動で導入する場合は、このリポジトリに同梱している `skills/using-baloma` を `.claude/skills/` や `.agents/skills/` にコピーしてください。

スキルを使わない場合も、AGENTS.md や CLAUDE.md に一行あれば使えます。

```markdown
Backlog の課題操作には baloma CLI を使う。使い方は baloma --help を参照。
```

## ドキュメント

設計・開発に関するドキュメントは [docs/](docs/README.md) にあります。

## ステータス

v1 の機能(認証、課題の閲覧・検索・作成・更新、コメント、添付ファイル、エクスポート、汎用 `api` コマンド、権限制御)は実装済みです。

## 免責事項

baloma は個人が開発している非公式ツールで、株式会社ヌーラボとは関係ありません。

Backlog は株式会社ヌーラボの商標または登録商標です。

## License

MIT
