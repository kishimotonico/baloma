# 設定と権限モデル

## 設定

設定は3つのファイルと環境変数で持ちます。Windows では `~/.config/baloma/` を `%APPDATA%\baloma\config\` に読み替えてください。

| ファイル | 中身 | 書くもの |
|---|---|---|
| `~/.config/baloma/credentials.toml` | スペースごとの API キーと使える場所 | `auth login` / `auth logout` |
| `~/.config/baloma/config.toml`(グローバル設定) | 既定プロジェクト・完了扱いの状態・権限 | `permission edit`、手書き |
| `.baloma.toml`(ローカル設定) | グローバル設定と同じ | `permission edit`、手書き(コミット可) |

```toml
# ~/.config/baloma/credentials.toml(所有者のみ読み書き可)
[spaces."acme.backlog.jp"]
api_key = "yyyy"
usable_in = ["/home/me/work/acme"]

[spaces."myco.backlog.com"]
api_key = "xxxx"
```

```toml
# ~/.config/baloma/config.toml と .baloma.toml(同じ構造)
default_project = "INTERNAL"
done_statuses = ["完了"]

[spaces."acme.backlog.jp"]
permissions = ["issue:read", "comment:read", "attachment:read", "api:read"]
done_statuses = ["処理済み", "完了"]
projects.CLIENT.permissions = ["issue:read", "comment:read", "comment:write", "attachment:read"]

[spaces."myco.backlog.com"]
projects.INTERNAL.permissions = ["issue:read", "issue:write", "comment:read", "comment:write", "attachment:read", "attachment:write"]
```

```bash
# 環境変数(CI やエージェント環境向け)
BALOMA_SPACE_URL="https://acme.backlog.jp"
BALOMA_API_KEY="yyyy"
BALOMA_DEFAULT_PROJECT="CLIENT"
```

- グローバル設定とローカル設定は適用範囲が違うだけで、書けるキーは同じです。トップレベルに `default_project`・`done_statuses`・`permissions`、`[spaces."<ホスト>"]` に `permissions`・`done_statuses`・`projects.<キー>.permissions` を書けます。`projects.CLIENT.permissions = ...` は TOML のドット付きキーで、`[spaces."acme.backlog.jp".projects.CLIENT]` と書いても同じ意味です
- 設定ファイルに `url` や `api_key` は書けません。秘密を持つのは `credentials.toml` だけです
- 知らないキーは、書いた場所によらず設定エラー(`config_invalid`)にします。古い書き方(`space_url` やトップレベルの `[permissions]` 表)を黙って無視すると、制限が知らないうちに外れるため
- 設定ファイルには、`credentials.toml` にないスペースを書いても構いません。logout したあとや、環境変数だけで動かす CI でも、書いてある意味は変わりません
- 環境変数 `BALOMA_SPACE_URL` と `BALOMA_API_KEY` は組で指定します(片方だけなら設定エラー、空文字は未指定と同じ)。指定すると `credentials.toml` の代わりに、そのスペース1つだけを使います(`usable_in` による制限もかかりません)。設定ファイルの `[spaces."<ホスト>"]` は URL のホストでそのまま当たるので、CI に `credentials.toml` は要りません
- `BALOMA_DEFAULT_PROJECT` は設定ファイルの `default_project` より優先します

このほか `BALOMA_LOG` でログレベルを変更できます(既定は `info`。詳細は [cli-design.md](cli-design.md) のログを参照)。

Windows PowerShell 5.1 で出力をパイプやファイルに渡して文字化けするときは、先に `[Console]::OutputEncoding = [Text.UTF8Encoding]::new()` を実行してください。

### スペースの書き方

スペースはホストで指します。小文字のホスト名で、443 以外のポートなら `host:port` と書きます(例: `acme.backlog.jp`、`backlog.example.com:8443`)。接続は https 固定で、`http://` の URL はエラーにします。

- `acme.backlog.jp` と `acme.backlog.com` のように TLD だけ違えば別のスペースです
- 設定ファイルのホストは正規化した形で書きます。大文字、`https://` 付き、明示した `:443`、末尾のドットなどは設定エラーにし、正規化した形を案内します。黙って同じスペースとみなすことはしません
- 入力として受け取る値(`auth login` の URL、環境変数の URL、`--space`)は、`https://Acme.backlog.jp/` のような URL の形でも受け付けて正規化します。`http://` はエラーです
- 正規化は1か所で行い、設定・キャッシュ・ログで同じ値を使います

対象スペースの決め方(プロジェクトキーからの探索と `--space`)は [cli-design.md](cli-design.md) の「スペースの決め方」を参照してください。

### 使える場所(usable_in)

特定のリポジトリでしか扱わないスペースは、`credentials.toml` の `usable_in` に使える場所(ディレクトリ)を書きます。カレントディレクトリがどれかの配下にあるときだけ使えるスペースになり、外では未登録と同じ扱いです。`usable_in` がなければどこでも使えます。

- パスは絶対パスで書く。比べるときはカレントディレクトリと両方のシンボリックリンクを解決し、パスの要素単位で比べる。`/work/acme` を登録すると `/work/acme` と `/work/acme/web` は一致し、`/work/acme-other` は一致しない
- 存在しないパスは一致しないだけでエラーにしない(移動や削除したリポジトリのため)。それ以外の理由(権限やリンクの循環など)でパスを解決できないときと、カレントディレクトリが分からないときは、コマンドを失敗させる。黙って使えない扱いにすると、同じキーのプロジェクトを持つ別のスペースに送り先が変わりうるため
- 空の配列や相対パスは設定エラー(`config_invalid`)
- 使える範囲を決めるのはリポジトリの外のファイルだけで、ローカル設定では広げられない(権限と同じ考え方)

### 解決

設定は「層(グローバル・ローカル)× 範囲(全体・スペース・プロジェクト)」で解決します。

| 項目 | 範囲 | 解決 |
|---|---|---|
| `default_project` | 全体 | 環境変数 → ローカル → グローバル |
| `done_statuses` | 全体・スペース | ローカルに書いてあればローカルの中で範囲の狭い順(スペース → 全体)、なければグローバルの中で同じ順、なければ組み込みの既定 `["完了"]`。見つかった値を丸ごと使う |
| `permissions` | 全体・スペース・プロジェクト | 層ごとに範囲の狭い順で解決し、層の間は積集合(「権限制御」の解決を参照) |

値の設定は先に見つかったものを使い、権限だけは層の間で積集合を取ります。ローカル設定は権限を狭めることしかできません。

### 完了扱いの状態(done_statuses)

`issue list` の既定フィルタ(完了扱いの課題を除く)が参照する状態名のリストです。Backlog のプロジェクト設定「「処理済み」以降を「完了」とみなす」には自動追従しません([architecture.md](architecture.md) の実測仕様を参照)。運用に合わせたい場合はローカル設定で上書きします。

```toml
# .baloma.toml
done_statuses = ["処理済み", "完了"]
```

リスト中にプロジェクトに存在しない状態名があっても無視します(1つのリストを複数のプロジェクトやスペースで共有できるようにするため)。

### ローカル設定(.baloma.toml)

カレントディレクトリから親へ辿り、最初に見つかった1つだけを使います(親のファイルとは重ねません)。辿るのは `.git`(ディレクトリまたはファイル)を持つ最初の祖先までで、そのディレクトリも含みます。git 管理外ならホームディレクトリまで、ホーム配下でもなければカレントディレクトリだけを見ます。

## 権限制御

Backlog の API キーはユーザーの全権限を持ち、プロジェクトや操作を絞ったキーを発行できません。そこで、baloma 経由の操作をスペースとプロジェクトごとに許可・拒否できるようにします。目的はエージェントの誤操作防止で、セキュリティ境界ではありません。API キーに触れられる環境では baloma を迂回して直接 API を呼べます。

権限の上限はグローバル設定で決まり、ローカル設定はそれをさらに狭める補助です。ローカル設定はリポジトリの外で実行すれば読み込まれなくなりますが、エラーを受けたエージェントが自然に取る次の手ではないため許容します。権限は操作した先のスペースに結びつくので、`--space` を付け替えても制限は外れません。

### 権限

権限は `リソース:操作` の形式で、操作は現在 `read` と `write` の2つです。read と write は独立していて、write は read を含みません。

| 権限 | 許可するコマンド | 範囲 |
|---|---|---|
| `issue:read` | `issue list` / `issue view` | 対象プロジェクト |
| `issue:write` | `issue create` / `issue update`(`--comment` は `comment:write`、`--attach` は `attachment:write` も要る) | 対象プロジェクト |
| `comment:read` | `issue comment list` | 対象プロジェクト |
| `comment:write` | `issue comment add` / `edit`(`--attach` は `attachment:write` も要る) | 対象プロジェクト |
| `attachment:read` | `issue attach list` / `issue attach download` | 対象プロジェクト |
| `attachment:write` | `issue attach add` | 対象プロジェクト |
| `api:read` | `api`(GET) | 対象スペース全体 |
| `api:write` | `api`(GET 以外) | 対象スペース全体 |

- 対象プロジェクトは、一覧・作成なら `--project`(なければ `default_project`)、課題を指定する操作なら課題キーの先頭で決まる。`--parent` などで指定した別の課題は対象プロジェクトを変えない
- `issue export` は `issue:read`・`comment:read`・`attachment:read` のすべてを要求する(`--no-attachments` なら `attachment:read` は不要)。一部だけ出力することはしない。複数の課題を指定したときは、どれか1つでも権限が足りなければ課題の本文・コメント・添付を何も取得しない
- 書き込みに伴う内部の読み取り(名前の解決、親課題の参照など)や、書き込みの結果として返る内容に read 権限は要らない
- `auth` と `stats` は権限の対象外
- `api` は URL から対象プロジェクトを判定できないため、対象スペース全体が範囲になる。`api:read` があればプロジェクト単位の制限を読み取りで迂回できることは許容する

### 設定の書き方

権限は3つの範囲に書けます。

| 範囲 | 書く場所 | 意味 |
|---|---|---|
| 全体 | トップレベルの `permissions` | すべてのスペースの既定権限 |
| スペース | `[spaces."<ホスト>"]` の `permissions` | そのスペースの既定権限 |
| プロジェクト | `[spaces."<ホスト>"]` の `projects.<キー>.permissions` | そのプロジェクトの個別設定 |

```toml
# ~/.config/baloma/config.toml
# acme は読み取りだけ。報告に使う CLIENT だけコメントを書ける。myco は組み込みの初期値のまま
[spaces."acme.backlog.jp"]
permissions = ["issue:read", "comment:read", "attachment:read", "api:read"]
projects.CLIENT.permissions = ["issue:read", "comment:read", "comment:write", "attachment:read"]
```

```toml
# .baloma.toml(このリポジトリでは acme の CLIENT の読み取りだけ。ほかのプロジェクトと api は使えない)
permissions = []

[spaces."acme.backlog.jp"]
projects.CLIENT.permissions = ["issue:read", "comment:read", "attachment:read"]
```

- 範囲の狭い設定は、広い設定を丸ごと置き換える(足し引きではない)
- プロジェクトの個別設定はスペースの下にだけ書ける。スペースをまたぐ個別設定を許すと、別のスペースにできた同名のプロジェクトにも適用されてしまうため
- プロジェクトキーは Backlog のプロジェクトキーそのまま(英大文字で始まり、英大文字・数字・`_`)で書く。それ以外の綴りは設定エラー
- `api:*` はスペース全体の権限なので、全体とスペースの `permissions` にだけ書ける。プロジェクトに書いたり、未知の権限を書いたりすると設定エラー。同じ権限の重複は許し、`[]` はすべて拒否
- 組み込みの初期値は、課題・コメント・添付の読み書きと `api:read`。`api:write` だけを許さない。グローバル設定で対象について何も見つからなければこれを使う
- ローカル設定で対象について何も見つからなければ、ローカルでは制限しない(例えばローカルに acme の設定だけを書けば、myco はローカルでは制限されない)
- `permission edit` は対象のキーだけを書き換え、ほかの設定は保持する

### 解決

層ごとに、範囲の狭い順に最初に見つかった設定を使います。

| 対象 | 解決順 | 見つからなかったとき |
|---|---|---|
| スペース S のプロジェクト X | `spaces."S".projects.X` → `spaces."S"` → 全体 | グローバルは組み込みの初期値、ローカルは制限しない |
| スペース S の api | `spaces."S"` → 全体 | 同上 |

実効権限は、グローバルとローカルそれぞれで求めた権限の積集合です。ローカルの解決は層の中で完結するので、ローカルでスペースの既定権限を空にしたうえで特定のプロジェクトを使えるようにするには、そのプロジェクトの個別設定もローカルに書きます。

権限は対象のスペースとプロジェクトが決まった直後、それ以外の API を呼ぶ前(名前の解決も含む)に確かめます。スペースを決めるためのプロジェクト一覧の取得だけは権限の検査より前に行います(一覧の内容は結果として返しません)。設定だけで拒否が決まりそうなときも、この順序は変えません。拒否した場合は `permission_denied`(終了コード 5)を返します。message に足りない権限を示し、hint で利用者に許可を依頼するよう促します。設定ファイルの書き換えを誘わないよう、設定ファイルのパスは hint に出しません。

実効権限の確認は `baloma permission show`、編集は端末専用の対話コマンド `baloma permission edit` で行います(詳細は [cli-design.md](cli-design.md) の「権限の確認と編集」)。

プロファイル(`--profile` による権限セットの切り替え)は設けません。エラーを受けたエージェントが付け替えて制限を外せてしまうためで、作業ごとに変えたい場合はローカル設定を使います。環境変数による権限の指定も、ローカル設定をコミットすれば CI でも同じ制限になるため設けません(環境変数の URL のホストで `[spaces."<ホスト>"]` が当たるのは、権限の指定ではありません)。

将来、課題の削除コマンドを加えるときは操作 `delete` を加えて `issue:delete` とし、組み込みの初期値では許可しません。
