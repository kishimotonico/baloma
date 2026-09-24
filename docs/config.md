# 設定と権限モデル

## 設定

設定は認証情報・既定プロジェクト・完了扱いの状態・権限です。グローバル設定ファイルと環境変数の二つの経路があり、環境変数が優先されます。

```toml
# ~/.config/baloma/config.toml
space_url = "https://example.backlog.com"
api_key = "xxxx"
default_project = "MYAPP"        # 任意
done_statuses = ["完了"]         # 任意(既定値)
```

```bash
# 環境変数(CI やエージェント環境向け)
BALOMA_SPACE_URL="https://example.backlog.com"
BALOMA_API_KEY="xxxx"
BALOMA_DEFAULT_PROJECT="MYAPP"
```

このほか `BALOMA_LOG` でログレベルを変更できます(既定は `info`。詳細は [cli-design.md](cli-design.md) のログを参照)。

### 完了扱いの状態(done_statuses)

`issue list` の既定フィルタ(完了扱いの課題を除く)が参照する状態名のリストです。Backlog のプロジェクト設定「「処理済み」以降を「完了」とみなす」には自動追従しません([architecture.md](architecture.md) の実測仕様を参照)。運用に合わせたい場合はローカル設定 `.baloma.toml`(コミット可)で上書きします。

```toml
# .baloma.toml
done_statuses = ["処理済み", "完了"]
```

解決順は「組み込みの既定 `["完了"]` → グローバル設定 → `.baloma.toml`」で、後のものが丸ごと置き換えます。リスト中にプロジェクトに存在しない状態名があっても無視します(グローバル設定を複数プロジェクトで共有できるようにするため)。

### ローカル設定(.baloma.toml)

カレントディレクトリから親へ辿り、最初に見つかった1つだけを使います(親のファイルとは重ねません)。辿るのは git リポジトリのルートまでで、リポジトリ外ではホームディレクトリまでです。認証情報は置けません。

## 権限制御

Backlog の API キーはユーザーの全権限を持ち、プロジェクトや操作を絞ったキーを発行できません。そこで、baloma 経由の操作をプロジェクトごとに許可・拒否できるようにします。目的はエージェントの誤操作防止で、セキュリティ境界ではありません。API キーに触れられる環境では baloma を迂回して直接 API を呼べます。

### 権限

権限は `リソース:操作` の形式で、操作は `read` と `write` の2つです。read と write は独立していて、write は read を含みません。

| 権限 | 許可するコマンド | 効く範囲 |
|---|---|---|
| `issue:read` | `issue list` / `issue view` | 対象プロジェクト |
| `issue:write` | `issue create` / `issue update` | 対象プロジェクト |
| `comment:read` | `issue comment list` | 対象プロジェクト |
| `comment:write` | `issue comment add` | 対象プロジェクト |
| `attachment:read` | `issue attach list` / `issue attach download` | 対象プロジェクト |
| `attachment:write` | `issue attach add` | 対象プロジェクト |
| `api:read` | `api`(GET) | スペース全体 |
| `api:write` | `api`(GET 以外) | スペース全体 |

- 対象プロジェクトは、一覧・作成なら `--project`(なければ `default_project`)、課題を指定する操作なら課題キーの先頭で決まる
- `issue export` は `issue:read`・`comment:read`・`attachment:read` のすべてを要求する。一部だけ出力することはしない
- 書き込みに伴う内部の読み取り(名前の解決、親課題の参照など)に read 権限は要らない
- `auth` と `stats` は権限の対象外
- `api` は URL から対象プロジェクトを判定できないため、スペース全体に効く。`api:read` があればプロジェクト単位の制限を読み取りで迂回できることは許容する

### 設定の書き方

グローバル設定とローカル設定は同じ書き方です。`default` が既定権限、プロジェクトキーが個別設定です。個別設定は既定権限を丸ごと置き換えます(足し引きではない)。

```toml
# ~/.config/baloma/config.toml
[permissions]
default = ["issue:read", "comment:read", "comment:write", "attachment:read", "api:read"]
MYAPP = ["issue:read", "issue:write", "comment:read", "comment:write", "attachment:read", "attachment:write"]
```

```toml
# .baloma.toml(このリポジトリでは MYAPP だけ、読み取りのみ)
[permissions]
default = []
MYAPP = ["issue:read", "comment:read", "attachment:read"]
```

- `api:*` はスペース全体の権限なので `default` にだけ書ける。個別設定に書いたり、未知の権限を書いたりすると設定エラー(`config_invalid`)
- 組み込みの初期値は、課題・コメント・添付の読み書きと `api:read`。`api:write` だけを許さない。グローバル設定の `default` はこれを置き換える
- ローカル設定で `default` を省略した場合、個別設定のないプロジェクトはローカルでは制限しない。`[permissions]` がなければローカル設定は権限に影響しない

### 解決

あるプロジェクトへの実効権限は、グローバルとローカルそれぞれで求めた権限の積集合です。ローカル設定は権限を狭めることしかできません。

例えばグローバルが `INFRA = ["issue:read"]`、ローカルが課題まわりすべてを許す `default` なら、そのフォルダでの INFRA は `issue:read` だけです。

拒否した操作は API を呼ぶ前に失敗させ、`permission_denied`(終了コード 5)を返します。hint には足りない権限と、効いている設定ファイルを示します。`baloma auth status` は、効いている設定ファイルと、既定権限・個別設定の実効権限を表示します。

プロファイル(`--profile` による権限セットの切り替え)は設けません。エージェント自身が付け替えて制限を外せてしまうためで、作業ごとに変えたい場合はローカル設定を使います。環境変数による権限の指定も、ローカル設定をコミットすれば CI でも効くため設けません。

将来、課題の削除コマンドを加えるときは `issue:delete` を足し、組み込みの初期値では許可しません。
