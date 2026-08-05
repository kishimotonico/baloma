# CLI 設計と使用イメージ

コマンド名は `baloma` です。ここに載せるコマンド体系は仕様検討用のイメージであり、実装時に細部は変わり得ます。

## コマンド体系

```
baloma
├── auth        認証(login / logout / status)
├── issue       課題の読み書き
│   ├── list        課題の一覧・検索(単一プロジェクト内)
│   ├── view        課題の詳細表示
│   ├── create      課題の作成
│   ├── update      課題の更新
│   ├── comment     コメント(list / add)
│   ├── attach      添付ファイル(list / download / add)
│   └── export      課題の一括エクスポート
└── api         任意のエンドポイントを直接叩く
```

管理系(プロジェクト作成、ユーザー管理など)の専用コマンドは提供しません。

## 共通仕様

第一の利用者は AI エージェントです。人間が直接使うのは `auth` と設定ファイルの編集のみを想定します。

- `--json` で機械可読な JSON を出力する。既定はプレーンで grep しやすいテキスト(色付けや表の罫線などの装飾はしない)。エージェントには `--help` やスキルで「常に `--json` を付ける」よう案内する
- stdout には結果だけを出力し、診断情報(進捗・警告・エラー)は stderr に出す。`--json` 指定時も stdout に JSON 以外を混ぜない
- 課題は `PROJ-123` 形式の課題キーで指定する
- プロジェクトは `--project PROJ` で指定する。設定の既定プロジェクトがあれば省略できる
- 終了コードで成否を判別でき、エラー種別ごとにコードを分ける
- エラーメッセージは「何が足りず、どうすれば直るか」を含め、エージェントが自力で復旧判断できるようにする

## 認証

```bash
# 対話的にスペース URL と API キーを設定
baloma auth login

# 認証状態の確認
baloma auth status
```

環境変数でも設定できます(CI やエージェント環境向け)。

```bash
export BALOMA_SPACE_URL="https://example.backlog.com"
export BALOMA_API_KEY="xxxx"
```

## 課題を読む

```bash
# 一覧・検索(単一プロジェクト内)
baloma issue list --project PROJ
baloma issue list --project PROJ --status 未対応 --assignee @me
baloma issue list --project PROJ --keyword "ログイン" --json

# 詳細表示
baloma issue view PROJ-123
baloma issue view PROJ-123 --json

# コメント
baloma issue comment list PROJ-123
```

## 課題を書く

本文の長いテキストはファイルで渡せるようにします(`--body-file`)。エージェントが heredoc やエスケープに悩まなくて済むようにするためです。

```bash
# 作成
baloma issue create --project PROJ --type タスク --summary "新機能の実装"
baloma issue create --project PROJ --type バグ --summary "ログインできない" \
  --body-file ./draft.md --priority 高 --assignee @me

# 更新
baloma issue update PROJ-123 --status 処理中
baloma issue update PROJ-123 --summary "修正版タイトル" --body-file ./updated.md

# コメント追加
baloma issue comment add PROJ-123 --body "対応しました"
baloma issue comment add PROJ-123 --body-file ./reply.md
```

## 添付ファイル

添付ファイルの読み書きは本ツールの重点機能です。

```bash
# 一覧
baloma issue attach list PROJ-123

# ダウンロード(ID または名前で指定、-o で保存先)
baloma issue attach download PROJ-123 --all -o ./files/
baloma issue attach download PROJ-123 --name "design.png"

# アップロード(課題への添付)
baloma issue attach add PROJ-123 ./screenshot.png

# コメントと同時に添付
baloma issue comment add PROJ-123 --body "スクショ添付します" --attach ./screenshot.png
```

## 課題エクスポート

課題の本文・コメント・添付ファイルを一括でローカルに取得します。エージェントや人間が課題の全体像をまとめて読むための機能で、書き戻しはしません(書き込みは個別コマンドで行います)。

```bash
baloma issue export PROJ-123 -o ./work/
baloma issue export PROJ-123 --no-attachments
```

### 出力形式(検討中)

エクスポートの本質は「課題を丸ごとローカルで読める体験」であり、形式は実際の利用シーンを想定して決めます。候補:

1. 単一 Markdown ファイル(添付はリンクのみ、必要なら別途ダウンロード)
2. ディレクトリ形式(issue.md + 添付ファイル)
3. JSON + Markdown の併存(エージェントは JSON、人間は Markdown を読む)

## 汎用 api コマンド

ラッパーを提供しない操作の逃げ道です。`gh api` と同じ発想で、エンドポイントとパラメータを指定して任意の API を叩けます。

```bash
# GET
baloma api /users
baloma api /projects/PROJ/categories

# POST(-f でフォームパラメータ)
baloma api -X POST /projects/PROJ/versions -f name="v1.1.0"

# ページネーションの補助(検討中)
baloma api /projects/PROJ/issues --paginate
```

将来の権限制御では `api` コマンドも対象にする構想です([config.md](config.md) の検討事項を参照)。

## エラー出力

エラーは何が起きて、どうすれば直るかを1行で伝えます。診断情報なので stderr に出します。

```
$ baloma issue view PROJ-999
Error: issue not found: PROJ-999 (check the issue key, or run `baloma issue list` to see available issues)
```

`--json` 指定時はエラーも構造化して返し、エージェントがエラーコードで分岐できるようにします。

```json
{
  "error": {
    "code": "not_found",
    "message": "issue not found: PROJ-999",
    "hint": "check the issue key, or run `baloma issue list` to see available issues"
  }
}
```
