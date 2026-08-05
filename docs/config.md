# 設定と権限モデル

## 課題意識

Backlog の API キーはユーザーの全権限を持ち、GitHub の fine-grained token のようなきめ細かいアクセス制御ができません。AI エージェントに API キーを渡すと、意図しないプロジェクトへの書き込みや削除も技術的には可能になってしまいます。

そこで baloma は、CLI 側で「どのプロジェクトに対して何の操作を許可するか」を制御します。API 自体の権限は絞れないため、baloma を経由する操作に対する安全弁という位置づけです。

## 二層構造

設定はグローバルとリポジトリローカルの二層で持ちます。

1. グローバル設定 `~/.config/baloma/config.toml`
   - 認証情報(スペース URL、API キー)
   - 権限の既定値
2. リポジトリローカル設定 `.baloma.toml`(作業リポジトリにコミット可)
   - そのリポジトリで扱うプロジェクトと権限の宣言
   - 既定プロジェクト
   - 認証情報は置かない(秘密情報はグローバル設定と環境変数のみ)

実効権限は両方の積(AND)です。ローカル設定はグローバルで許可された範囲をさらに絞ることしかできず、拡張はできません。カレントディレクトリから上に辿って `.baloma.toml` を探します。

## 設定例

グローバル設定:

```toml
# ~/.config/baloma/config.toml
space_url = "https://example.backlog.com"
api_key = "xxxx"

# 権限の既定値(ローカル設定がない場合に適用)
[permissions]
default = ["issue:read", "comment:read", "attachment:read"]
```

リポジトリローカル設定:

```toml
# .baloma.toml(リポジトリにコミットする)
default_project = "MYAPP"

[[projects]]
key = "MYAPP"
permissions = [
  "issue:read", "issue:write", "issue:create",
  "comment:read", "comment:write",
  "attachment:read", "attachment:write",
]

[[projects]]
key = "INFRA"
permissions = ["issue:read", "comment:read"]
```

この例では、このリポジトリで作業するエージェントは MYAPP の課題を読み書きできますが、INFRA は読み取りだけです。宣言されていないプロジェクトへの操作はすべて拒否されます。

## 環境変数

CI やエージェント環境では環境変数で上書きできます。優先順位は「環境変数 > 設定ファイル」です。

```bash
BALOMA_SPACE_URL="https://example.backlog.com"
BALOMA_API_KEY="xxxx"
```

## 権限の粒度(案)

`リソース:操作` の形式で表します。粒度と名前は検討中です。

| 権限 | 許可される操作 |
|---|---|
| issue:read | 課題の閲覧・検索・エクスポート |
| issue:create | 課題の作成 |
| issue:write | 課題の更新 |
| issue:delete | 課題の削除 |
| comment:read | コメントの閲覧 |
| comment:write | コメントの追加 |
| attachment:read | 添付ファイルのダウンロード |
| attachment:write | 添付ファイルのアップロード |
| api:read | 汎用 api コマンドでの GET |
| api:write | 汎用 api コマンドでの POST / PATCH / DELETE |

`"*"` で全許可を表せます。汎用 api コマンドは課題以外のあらゆる操作に届いてしまうため、`api:write` は既定で許可しない方針です。

## 検討事項

- `issue:delete` を v1 で提供するかどうか(削除は破壊的なので、そもそもコマンド自体を持たない選択肢もある)
- `api` コマンドに対する権限を、メソッド単位(`api:read` / `api:write`)より細かくエンドポイント単位で絞れるようにするか
- ローカル設定がグローバルの `permissions.default` より広い権限を宣言していた場合の扱い(エラーにするか、黙って積を取るか)
- プロファイル機能(`--profile` で権限セットを切り替える)を入れるか。まずは二層の積だけで運用し、必要になってから検討する
