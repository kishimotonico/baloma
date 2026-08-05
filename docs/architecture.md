# アーキテクチャ

実装言語は Rust です(2026-08-05 決定)。この文書は実装の大枠を定めるもので、細部は実装しながら決めます。

## 設計原則

- 層をきれいに分ける。ドメインロジック(権限判定、エクスポートの組み立てなど)を CLI や HTTP の詳細から独立させ、将来別言語(TypeScript など)へ移植する場合も構造ごと写せるようにする
- async ファーストで組む。実装は AI エージェントが担当するため async の学習コストは論点にならず、後から blocking → async へ移行する大規模な書き換えを避ける。エクスポート時の並行ダウンロードなど、現行スコープでも恩恵がある
- 型で守る。権限チェックを通らないと API クライアントに触れない、といった制約をコンパイラに保証させる

## プロジェクト構成

単一のバイナリクレートで、モジュール分割で構造化します。

```
baloma/
├── Cargo.toml
└── src/
    ├── main.rs         # エントリポイント。clap で引数解釈しサブコマンドへ振り分け
    ├── cli/            # サブコマンドの定義と各コマンドのハンドラ
    │   ├── issue.rs    #   issue list / view / create / update / comment / attach / export
    │   ├── api.rs      #   汎用 api コマンド
    │   └── auth.rs     #   auth login / logout / status
    ├── config.rs       # 設定の読込とマージ
    ├── permissions.rs  # 権限モデル(二層の積、操作前チェック)
    ├── client.rs       # Backlog API クライアント
    ├── models.rs       # Issue / Comment / Attachment などの型定義
    ├── output.rs       # 人間向けテキストと --json の出し分け
    └── export.rs       # エクスポート処理
```

## 処理の流れ

どのコマンドも同じ一本道を通ります。

```
引数解釈 (cli)
  → 設定読込 (config)      グローバル設定 + .baloma.toml + 環境変数をマージ
  → 権限チェック (permissions) 実効権限になければここで拒否(専用終了コード)
  → API 呼び出し (client)
  → 出力整形 (output)       テキスト or JSON
```

権限チェックは client を呼ぶ前の関所として一箇所に集約します。設計上は「権限チェック済みであることを示す型を受け取らないと client のメソッドを呼べない」形にして、チェック漏れをコンパイルエラーにする方針です。

## 主要な依存クレート

| 役割 | クレート | 備考 |
|---|---|---|
| CLI 定義 | clap(derive) | サブコマンド・ヘルプの自動生成 |
| 非同期ランタイム | tokio | `#[tokio::main]` |
| HTTP | reqwest | json / multipart フィーチャーを使用 |
| シリアライズ | serde + serde_json | API レスポンスと `--json` 出力 |
| TOML | toml | 設定ファイルの読込 |
| エラー | anyhow + thiserror | アプリ全体は anyhow、権限エラー等の型付きエラーは thiserror |

バージョンや細かい選定(カラー出力、パス解決など)は実装時に決めます。

## 各モジュールの責務

### config

- グローバル設定 `~/.config/baloma/config.toml`、リポジトリローカル設定 `.baloma.toml`(カレントから上方向へ探索)、環境変数 `BALOMA_*` を読み、優先順位に従ってマージした `Config` を返す
- 秘密情報(API キー)はグローバル設定と環境変数のみ。詳細は [config.md](config.md)

### permissions

- `リソース:操作` 形式の権限トークンと、グローバル×ローカルの積を取る実効権限の計算
- 「プロジェクト P に対して操作 A は許可されているか」を判定する関数を提供し、拒否時は不足している権限を含むエラーを返す

### client

- reqwest の薄いラッパー。認証(API キーのクエリパラメータ付与)、レートリミット対応(429 時のリトライまたは明確なエラー)、エラーレスポンスの型付け
- 提供するエンドポイントは課題・コメント・添付ファイル関連の10個前後のみ。それ以外は汎用リクエストメソッド(`api` コマンド用)で叩く
- 添付ファイルのダウンロードでは Content-Disposition の RFC 5987 形式をパースし、パストラバーサルを防いだファイル名で保存する(bklg で踏んだ問題の再発防止)

### models

- serde でデシリアライズする Backlog API のレスポンス型。使うフィールドだけを定義し、API 全体のミラーは作らない

### output

- 各コマンドの結果を人間向けテキストまたは JSON で出力する。データ構造(models)と表示の分離を保つ

### export

- 課題本文・コメント・添付の取得を tokio で並行実行し、ローカルファイルに書き出す
- 出力形式は未決([cli-design.md](cli-design.md) の検討事項)。形式が決まっても、取得と整形を分離して形式の差し替えを容易にしておく

## テスト

- ユニットテスト: 各モジュール内に `#[cfg(test)]` で書く(Rust の流儀)。特に permissions(積の計算)、config(マージの優先順位)、client のファイル名パースは重点的に
- 統合テスト: `tests/` に配置し、httpmock などのモックサーバーで API クライアントとコマンド全体の動作を検証する。実 API を叩くテストは作らない

## ビルドと配布

- 開発: `cargo build` / `cargo test`
- 配布: GitHub Releases へのバイナリ配布。cargo-dist を使い、タグを打つと Windows / macOS / Linux 向けバイナリの生成とリリース作成を自動化する方針
- ターゲットは x86_64 の Windows / Linux / macOS と arm64 の macOS / Linux を想定(実際に配る先が決まってから絞る)
