# CLI 設計と使用イメージ

コマンド名は `baloma` です。

## コマンド体系

```
baloma
├── auth        認証(login / logout / status)
├── permission  権限の確認と編集(show / edit)
├── issue       課題の読み書き
│   ├── list        課題の一覧・検索(単一プロジェクト内)
│   ├── view        課題の詳細表示
│   ├── create      課題の作成
│   ├── update      課題の更新
│   ├── comment     コメント(list / add / edit)
│   ├── attach      添付ファイル(list / download / add)
│   └── export      課題の一括エクスポート
├── api         任意のエンドポイントを直接叩く
└── stats       API リクエストログの集計
```

管理系(プロジェクト作成、ユーザー管理など)の専用コマンドは提供しません。

## 共通仕様

第一の利用者は AI エージェントです。人間が直接使うのは `auth` と `permission` のみを想定します。

- 出力・`--help`・エラーメッセージは日本語(JSON のキーやエラーコードは英語)
- `--json` で機械可読な JSON を出力する。既定はプレーンで grep しやすいテキスト(色付けや表の罫線などの装飾はしない。人間向けの `permission` は例外)。エージェントには `--help` やスキルで「常に `--json` を付ける」よう案内する
- stdout には結果だけを出力し、診断情報(進捗・警告・エラー)は stderr に出す。`--json` 指定時も stdout に JSON 以外を混ぜない
- 課題は `PROJ-123` 形式の課題キーで指定する
- プロジェクトは `--project PROJ` で指定する。設定の既定プロジェクトがあれば省略できる
- スペースは通常プロジェクトキーから自動で決まる。決まらないときだけ `--space <ホスト>` で指定する(後述のスペースの決め方を参照)
- ステータス・種別・優先度・担当者・カスタム属性は名前で指定でき、API が要求する ID には内部で解決する。担当者は名前のほか、ログイン ID(`userId`)、Nulab アカウントの `uniqueId`、数値のユーザー ID(JSON 出力の `id`)でも指定できる。数字だけの値はこれらすべてと照合し、別々のユーザーに一致したら曖昧さのエラーにする
- 終了コードで成否を判別でき、エラー種別ごとにコードを分ける
- エラーメッセージは「何が足りず、どうすれば直るか」を含め、エージェントが自力で復旧判断できるようにする。名前で指定する項目は誤った名前に有効な候補を列挙し、`--help` でもその旨を案内する(選択肢の事前調査を不要にするため)。候補は指定した文字列を含むものを先に並べ、多すぎるときは先頭の20件に絞る。担当者・通知先の候補を絞ったときは、全員を見る `baloma api` のコマンドを `--space` 付きで添える。部分一致でも自動では決めない
- `--verbose` で詳細な診断ログを stderr に出す。通常時もファイルへのログは常時記録する(後述のログを参照)

## 認証

```bash
# 対話的にスペース URL と API キーを登録(スペースごとに繰り返す)
baloma auth login

# この場所(git のルート)でだけ使うスペースとして登録
baloma auth login --here https://acme.backlog.jp

# 認証状態の確認
baloma auth status

# スペースの登録を消す
baloma auth logout
```

環境変数でも設定できます(CI やエージェント環境向け)。指定すると、登録済みのスペースの代わりにそのスペース1つだけを使います。

```bash
export BALOMA_SPACE_URL="https://acme.backlog.jp"
export BALOMA_API_KEY="xxxx"
```

gh CLI のホストの扱いと同じく、スペースはホストごとに `credentials.toml` に登録します。

- `auth login` は URL(引数で渡さなければ質問する)と API キーを聞き、`credentials.toml` だけを書く。登録済みのホストなら API キーを上書きし、空のまま確定すれば今のキーを使う。権限は聞かず、最後に「権限を絞るには `baloma permission edit`」と案内する。新しいスペースは組み込みの初期値の権限で始まる
- 使える場所は質問せず、`--here` で決める。`--here` なしなら、新しいホストはどこでも使え、登録済みのホストは場所を変えない。`--here` を付けると、この場所(git のルート、git 管理外ならカレントディレクトリ)を `usable_in` に加え(登録済みなら重複させない)、その場所を表示する。どこでも使えるホストでは場所を変えず、その旨を表示する。どこでも使えるホストを場所限定にするとき、またはその逆は、logout してから login し直す
- 書き込みはキーの確認が済んでから1回で行い、途中で中断したときはファイルを変えない
- `auth logout` はスペースが複数あれば消すものを選ばせ、`credentials.toml` からその項目を消す。設定ファイルの権限は残るので、再び login したり環境変数で同じホストを使ったりすれば、同じ権限が当たる
- `auth status` は登録したスペース(環境変数があればそのスペース)ごとに、ホスト・API キーの出どころ(ファイルか環境変数か)・使える場所・この場所で使えるか・ユーザーを表示する。使える場所の外のスペースも表示し、ユーザーも取得する。`--json` では `data` がスペースごとの配列で、`{"space", "apiKeySource"("file" か "env"), "usableIn"(`usable_in` がなければ `null`), "usableHere", "user", "error"}` を持つ。ユーザーを取得できたスペースは `error` が `null`、できなかったスペースは `user` が `null` で `error` に `{"code", "message"}` が入る。失敗したスペースがあっても全スペースの結果を出し、最初に失敗したスペースのエラーで終了する
- `auth` のコマンドは `credentials.toml` と環境変数だけを読み、設定ファイルは読まない。設定ファイルに誤りがあっても login と logout はできる
- `auth login` の URL は `https://Acme.backlog.jp/` のような形でもよく、正規化したホストで登録する。`http://` の URL はエラー

## スペースの決め方

操作の対象スペースは、プロジェクトキー(`--project`、`default_project`、課題キーの先頭)から自動で決まります。

- 使えるスペース(`credentials.toml` に API キーがあり、`usable_in` がないかカレントディレクトリがその配下にあるスペース。環境変数があればそのスペースだけ)が1つなら、それを使う。探索はしない。1つもなければ `config_missing`(登録はあるがすべて場所の外なら、メッセージで「この場所で使えるスペースがありません」と伝える)
- 複数あるときは、スペースごとのプロジェクト一覧(キャッシュ)からキーを探す。1つのスペースで見つかればそれを使う。どこにもなければ一覧を取り直して探し直し、それでもなければエラー
- 2つ以上のスペースで見つかったら `space_ambiguous` で止め、見つかったスペースを示して `--space` を求める。どれかを優先して選ぶことはしない
- 一覧の取得に失敗したスペースが1つでもあれば、探索全体を失敗させて `--space` を案内する(認証の失効で送り先が変わらないように)
- 一覧は TTL 付きでキャッシュし、読み取りでも書き込みでも使う。キャッシュの後で別のスペースにできた同名のプロジェクトは見落としうるので、厳密にしたい作業では `--space` を付ける。誤った送り先に決まっても、権限は送り先の設定で検査される
- logout したスペースと、`usable_in` の外にいるときのそのスペースは、探索の対象から外れる(プロジェクト一覧も取らない)。両方のスペースに同じキーがあって片方が外れると、残った方に決まる
- 複数の課題を受け取るコマンド(`issue export`)は、スペースが混ざってもよい。すべての課題のスペースを先に決め、権限を確かめてから取得する。`--space` を付けたときはすべての課題に同じスペースを使う
- 探索は権限の検査より前に必ず行う。設定だけで拒否が決まりそうでも、探索を省く経路は設けない(規則を1つに保つため)
- `--parent`・担当者・通知先などは、対象スペースの中で解決する

`--space <ホスト>`(`issue` の各コマンド・`api`・`permission show` / `edit` が受ける)を付けると探索せず、そのスペースを使います。値はホストのほか `https://` 付きの URL でもよく、正規化して扱います。`issue` と `api` では、使えるスペースにないホストなら `space_not_found` です(`permission` は設定だけを扱うので、未認証のスペースも指定できます)。環境変数と併せて使うときは、環境変数のホストと一致しなければ同じエラーです。指定したスペースにプロジェクトがなければ、通常の見つからないエラーになります。

`api` はプロジェクトを決めないので探索しません。使えるスペースが複数あるときは `--space` が必須で、なければ `space_required` です。

## 権限の確認と編集

権限の仕組みは [config.md](config.md) の「権限制御」を参照してください。

```bash
baloma permission show                                    # 読み込んだ設定ファイルと、対象ごとの権限
baloma permission show --space acme.backlog.jp            # 1つのスペースに絞る
baloma permission edit                                    # 対話で編集
baloma permission edit CLIENT --space acme.backlog.jp --local   # 層と対象を指定して編集
```

`permission show` は、読み込んだ設定ファイル(グローバル・ローカルとも、なければ「なし」)と、対象ごとに権限ごとのグローバル・ローカル・有効を表にして出します。API は呼ばず、未認証のスペースも表示します。対象は、設定ファイルに現れるスペースと使えるスペース(スペースの決め方を参照)ごとの既定権限と、両層の個別設定の和集合です。全体の既定権限は、どのスペースにも当たる値として冒頭に1つ表を置きます。許可は `✓`、拒否は `✗`、その層が制限しない場合は `·` です。既定権限の表にだけ `api:*` の行が入ります。広い範囲の設定を使う層は「グローバルは全体の既定を使用」のように表の下に注記します。stdout が端末で `NO_COLOR` がなければ、有効の列を色分けします。`--json` では `data` がトップレベルに `globalConfigPath`・`localConfigPath`(読み込んでいなければ `null`)と、対象ごとの配列 `targets` を持ちます。`targets` の各要素は、スペースとプロジェクト(既定権限なら `null`)、層ごとの権限と出どころ(`source`: 個別設定 `project`・スペースの既定 `space`・全体の既定 `common`・組み込みの初期値 `builtin`)、有効な権限を返します(制限しない層は `null`)。

```json
{"globalConfigPath": "/home/me/.config/baloma/config.toml",
 "localConfigPath": null,
 "targets": [
   {"space": "acme.backlog.jp",
    "project": "CLIENT",
    "global": {"permissions": ["issue:read", "comment:read", "comment:write", "attachment:read"], "source": "project"},
    "local": null,
    "effective": ["issue:read", "comment:read", "comment:write", "attachment:read"]}
 ]}
```

`permission edit` は設定ファイルを対話で書き換えるコマンドで、stdin と stderr がともに端末のときだけ動きます。そうでなければ `terminal_required`(終了コード 5)で終わり、hint で利用者に依頼するよう促します。エラーを受けたエージェントが自分で権限を広げられないようにするためで、非対話で権限を書き換える手段は設けません。

- `[TARGET]` は `default`(既定権限)かプロジェクトキー。`--space` でスペースを、`--global` / `--local` で層を指定する(`--global` と `--local` は排他)。`--space` なしの `default` は全体の既定権限を指す。プロジェクトキーを `--space` なしで指定し、スペースが複数あるときはスペースを選ぶ質問を出す(探索はしない)。指定した分だけ質問を飛ばす
- 流れは「層を選ぶ → 対象を選ぶ → 権限を選ぶ → 変更内容と保存後の表を見て保存を確認する」
- 層の質問は、ローカル設定が見つからず git 管理外のときは出さない(グローバルのみ)。git 管理下でローカル設定がなければ、git のルートに `.baloma.toml` を新しく作る選択肢として出す。質問を飛ばしたときは、編集する層とファイルのパスを1行出す
- 対象は絞り込み付きの1つの一覧に並べる。全体の既定、スペースごとの既定(`acme.backlog.jp: 既定`)、その層の個別設定(`acme.backlog.jp: CLIENT`)、`+ 個別設定を追加…`、`- 個別設定を削除…`(個別設定があるときだけ)。スペースが1つならスペースの接頭辞を省く。追加はスペースを選び、そのスペースのプロジェクト一覧を API から取って絞り込みで選ぶ。一覧を取れないとき(未ログイン、`usable_in` の外、通信の失敗)は、追加を選んだ時点でそのエラーで終わる
- 権限は説明付きのチェックボックスで選ぶ。初期状態は現在の設定で、未作成なら新規作成として扱う。`api:*` は既定権限が対象のときだけ出す。ローカルの編集では、グローバルで許可されていない権限に印を付け、選んだまま確定すると弾く。個別設定ならグローバルでのそのプロジェクトの権限、スペースの既定ならグローバルでそのスペースのどこかに許されている権限、全体の既定ならグローバルのどこかに許されている権限が基準
- 保存前に変更内容(追加は `+`、削除は `-`)と、保存後の表(`permission show` と同じ形)を出す。変更がなければ何も書かずに終わる
- Esc と保存確認での No は `cancelled`、Ctrl-C は `interrupted` で終わる。どちらも何も書かない
- 書き込みは対象の `permissions` のキーだけを変え、ほかの記述やコメントは残す

## 課題を読む

```bash
# 一覧・検索(単一プロジェクト内)。既定では完了扱いの課題を除く
baloma issue list --project PROJ
baloma issue list --project PROJ --include-done  # 完了扱いの課題も含める
baloma issue list --project PROJ --status 未対応 --assignee @me
baloma issue list --project PROJ --keyword "ログイン" --json
baloma issue list --project PROJ --all  # 自動ページングで全件取得
baloma issue list --project PROJ --overdue        # 期限切れ
baloma issue list --project PROJ --due-within 7   # 期限が7日後まで(期限切れを含む)
baloma issue list --parent PROJ-100               # 子課題

# 詳細表示
baloma issue view PROJ-123
baloma issue view PROJ-123 --json

# コメント(既定では本文のあるコメントだけ)
baloma issue comment list PROJ-123
baloma issue comment list PROJ-123 --full  # 操作履歴だけのコメントと変更内容も含める
```

既定で完了扱いの課題を除くのは、「未完了の課題」という最頻の問いをオプションなしで表現するためです。完了扱いの範囲は設定 `done_statuses`([config.md](config.md))で決まり、`--status` 明示時はその指定だけが適用されます(`--include-done` との併用はエラー)。

`--overdue` は期限日が今日より前、`--due-within <N>` は期限日が今日から N 日後まで(期限切れを含む。0 なら今日まで)の課題に絞ります。日付の計算をエージェントに任せないためのオプションで、どちらも期限日の上限を決めるので排他です。期限日のない課題は含めません。「今日」は実行環境のローカル日付で、コマンドの開始時に一度だけ決めます。N に負の数を渡すとエラーです。

`--parent` は親の課題キーを受け、その直接の子課題に絞ります(孫課題は含めません)。対象プロジェクトは親の課題キーから決まり、既定プロジェクトは使いません。`--project` も指定して親のプロジェクトと違えばエラーです。

`comment list` は既定で本文のないコメント(状態変更や添付だけの操作履歴)を省きます。`--full` を付けると省いたコメントも含め、すべてのコメントに変更内容を付けます。ただし説明の変更は値を省き、変更があったことだけを示します(全文は `export --full` で取得します)。ページングは API から取得したコメントを単位とし、省いた件数を JSON では `meta.omittedCount`、テキストでは stderr の注記で伝えます。取得した範囲がすべて操作履歴なら、`data` が空で `meta.hasMore` が `true` になりえます。`--all` は全件を取得してから省きます。

一覧の既定は20件で、`--count` で1〜100件(API の上限)を指定できます。`--all` は内部でページングを繰り返して全件を取得します(`--count` と排他)。続きがある場合は JSON では `meta.hasMore`、テキストでは stderr の注記で伝え、エージェントが「全件見た」と誤解しないようにします。

## 課題を書く

本文の長いテキストはファイルで渡せるようにします(`--body-file`)。エージェントが heredoc やエスケープに悩まなくて済むようにするためです。

```bash
# 作成
baloma issue create --project PROJ --type タスク --summary "新機能の実装"
baloma issue create --project PROJ --type バグ --summary "ログインできない" \
  --body-file ./draft.md --priority 高 --assignee @me \
  --parent PROJ-100 --start-date 2026-08-01 --due-date 2026-09-30

# カテゴリー・マイルストーン・発生バージョン・時間・添付(--category などは繰り返し指定可)
baloma issue create --project PROJ --type タスク --summary "リリース作業" \
  --category サーバー --milestone v1.2 --estimated-hours 4 --attach ./手順書.md

# カスタム属性(繰り返し指定可)
baloma issue create --project PROJ --type タスク --summary "リリース作業" \
  --field "環境=本番" --field "影響範囲=全体"

# 更新(create と同じ属性に --status を加えたものを指定できる)
baloma issue update PROJ-123 --status 処理中
baloma issue update PROJ-123 --summary "修正版タイトル" --body-file ./updated.md
baloma issue update PROJ-123 --status 完了 --resolution 対応済み
baloma issue update PROJ-123 --parent PROJ-50 --due-date ""

# コメントを付けて更新(1回の更新として記録される)
baloma issue update PROJ-123 --assignee "佐藤 太郎" --due-date 2026-10-31 \
  --comment-file ./reply.md --notify "鈴木 一郎"
baloma issue update PROJ-123 --status 処理済み --actual-hours 2.5 \
  --comment "修正しました" --attach ./screenshot.png

# コメント追加・編集
baloma issue comment add PROJ-123 --body "対応しました"
baloma issue comment add PROJ-123 --body-file ./reply.md
baloma issue comment edit PROJ-123 45678 --body-file ./fixed.md
```

- `update --comment` / `--comment-file` は、Backlog の画面でコメントを書きながら担当者や期限日を変えたときと同じく、変更とコメントを1件の更新として記録します。返信と同時に属性を変えるときは `comment add` と `update` に分けずにこちらを使います。コメントだけを指定しても構いません
- `comment edit` はコメント ID を指定して、本文の置き換えとお知らせの追加(`--notify`)を行います。どちらか一方だけでも構いません。編集できるのは自分が投稿したコメントだけで、添付は追加できません(Backlog の制約)

- `--priority` を省略した場合は「中」を自動補完します(API では優先度が必須のため)
- `--parent` は親課題の課題キーを指定します。`--start-date` / `--due-date` は `yyyy-MM-dd` 形式です
- `--resolution` は更新時のみ指定でき、完了理由名を指定します(対応済み/対応しない/無効/重複/再現しない)
- `--category` / `--milestone` / `--version`(発生バージョン)は名前で指定し、繰り返して複数指定します。更新では指定した値で置き換えます。`--milestone` と `--version` はどちらもプロジェクトのバージョン一覧から解決します
- `--estimated-hours` / `--actual-hours` は時間数で、小数も指定できます
- `--attach` は添付ファイルを登録します(繰り返し指定可)。更新では既存の添付に追加し、`--comment` と併用すると Backlog の画面と同じくコメントに添付が付きます
- カスタム属性はプロジェクトの運用で必須になっている場合があるため、`--field "名前=値"` で渡せるようにします。値は型を問わず人間が読む表記で書き、リスト選択の項目名は内部で ID に解決します(日付は `2026-09-30`、数値は `42`、リスト選択は項目名)
- 複数の値を取る属性(複数リスト、チェックボックス)は同じ属性名を繰り返して指定します(`--field "影響範囲=全体" --field "影響範囲=一部"`)。単一の値しか取れない属性を複数回指定した場合はエラーにします。リスト属性の「その他直接入力」には対応せず、項目一覧にない値はエラーにします
- 値を空にすると(`--field "環境="`、`--parent ""`、`--due-date ""`、`--assignee ""`、`--category ""` など)その属性をクリアします

### メンションと通知

```bash
baloma issue comment add PROJ-123 --body "@佐藤 太郎 さん、確認お願いします"
baloma issue comment add PROJ-123 --body-file ./reply.md --notify "鈴木 一郎"
baloma issue comment add PROJ-123 --body "連絡先は @support です" --no-mention
```

課題の説明とコメント本文(`update --comment` を含む)に書いた `@名前` は、Backlog のメンション記法(ユーザーは `<@U{id}>`、チームは `<@T{id}>`)に変換して送ります。Backlog の画面で相手を選んだときと同じメンションになり、相手に通知が届きます。

- プロジェクトのメンバーとチームの名前一覧を持ち、`@` の直後がどの名前で始まるかを調べる。空白(半角・全角)の有無は無視し、複数に一致すれば最も長い名前を選ぶ。ユーザーは表示名のほか、ログイン ID でも一致する
- 名前の最後が英数字のときは、本文の続く文字も英数字なら一致としない(`sato` は `@satoko` に一致しない)
- 変換するのは地の文だけで、コードブロック・インラインコード・引用の中は残す。範囲はプロジェクトの書式設定に従い、Markdown は構文解析で、Backlog 記法は `{code}`・`{quote}` と行頭の `>` で判定する。Markdown のリンク先と、`://` を含む URL の中も残す
- `@` の直前が英数字のもの(メールアドレスなど)は対象にしない。どの名前にも一致しない `@`、同名のメンバーが複数いて決められない `@` は文字列のまま送り、stderr に警告する。投稿後に直すには、課題は `update`、コメントは `comment edit` を使う
- 本文の `@me` は変換しない(`--assignee` や `--notify` の `@me` とは別)
- `--no-mention` で変換を止める。`<@U{id}>` などの記法を直接書いた部分はそのまま送る
- 読み出し(`view`・`comment list`・`export`)では、メンションは `@表示名` で返る

`--notify 名前`(繰り返し指定可)は、本文とは別に通知先を足します(Backlog の「お知らせしたいユーザー」)。名前の指定方法は担当者と同じで、`create`・`update`・`comment add`・`comment edit` で使えます。`comment edit` では、既存のコメントにお知らせを追加します。`update` で `--notify` だけを指定した場合は、変更なしのエラーにします(`--comment` があれば通る)。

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

`attach add` と `comment add` の `--json` は、登録した添付の ID とファイル名を返します。

## 課題エクスポート

課題の本文・コメント・添付ファイルを一括でローカルに取得します。テキストだけの小さな課題は `issue view` と `comment list` で足りるため、エクスポートが担うのは「添付を含む完全なローカルスナップショット」と「大きな課題をファイルとして部分読み・grep できること」です。書き戻しはしません(書き込みは個別コマンドで行います)。

```bash
baloma issue export PROJ-123
baloma issue export PROJ-101 PROJ-105          # 複数課題の一括エクスポート
baloma issue export PROJ-123 -o ./work/        # 出力先の指定
baloma issue export PROJ-123 --no-attachments  # 添付をダウンロードしない
baloma issue export PROJ-123 --full            # 既定で省略される情報も含める(後述)
```

### 出力形式

課題ごとに1ディレクトリを作り、issue.md と添付ファイルを置きます。完了時に stdout へ出力先を表示し、`--json` では生成ファイル一覧のマニフェストを返します。

```
~/.cache/baloma/export/example.backlog.com/PROJ-123/   # 既定の出力先(-o で変更可)
├── issue.md                       # メタデータ + 本文 + コメント(時系列)
└── attachments/
    ├── 12345_画面設計.png          # <添付ID>_<元ファイル名> で衝突を防ぐ
    └── 12347_修正案.png
```

既定の出力先はスペースのホストで分けます。別のスペースにある同じキーの課題で、前の結果が置き換わらないようにするためです。ホストの英数字・`.`・`-` 以外の文字(ポートの `:` など)は、resolver のキャッシュファイル名と同じ規則でパーセントエンコードします(例: `backlog.example.com%3A8443`)。

ホームディレクトリが分からず既定の出力先を決められないときは、`-o` の指定を必須とし、なければエラーにします。

issue.md は次の原則で構成します。

- 構造は YAML front matter と HTML コメントのマーカー行だけで表現し、baloma 自身は Markdown の見出しを書かない。本文・コメントが Markdown で書かれていても、構造とコンテンツが衝突しないようにするため
- 本文・コメントの原文は無加工で保存する。添付ファイルとの対応関係はリンクの書き換えではなく front matter とマーカーの属性で持つ
- コメントは全件を1ファイルに時系列で含める。コメントの積み重ねを通して読むのが主要ユースケースであり、単一ファイルなら grep と部分読み(Read の offset 指定)で済む

```markdown
---
key: PROJ-123
summary: ログイン画面のエラー
type: バグ
status: 処理中
assignee: 山田太郎
due: 2026-09-30
parent: PROJ-100
url: https://example.backlog.com/view/PROJ-123
attachments:
  - attachments/12345_画面設計.png
---

<!-- baloma:description -->

本番環境でログイン時に 500 エラーが発生する。

### 再現手順

1. ログイン画面を開く

<!-- baloma:comment 1/2 id=67889 author=佐藤花子 created=2026-07-29T10:15 -->

ログを確認しました。DB 接続エラーのようです。

<!-- baloma:comment 2/2 id=67890 author=山田太郎 created=2026-07-30T14:02 attachments=attachments/12347_修正案.png -->

修正版の設計を添付します。

## 変更点

- バリデーション追加
```

出力する情報は「1行に収まる属性は既定で出し、ブロックごと増えるノイズは既定で省く」という基準で、AI エージェントの作業に必要なものに絞ります。

- コメントのマーカー属性は通し番号/総数・id・author・created(添付があれば attachments)。id はコメントのパーマリンク(`…/view/PROJ-123#comment-67890`)を人間に伝えるときに使い、通し番号/総数は部分読みの位置把握に使う
- 本文のないコメント(状態変更や添付など、操作履歴だけのコメント)は既定では省略する
- `--full` を指定すると、省略したコメントも含め、すべてのコメントに変更内容を付ける。`comment list --full` と違い値を省かず、説明の変更も前後の全文を残す。意図しない上書きから説明を復元するときに使う

変更内容はコメント本文の後ろに置き、1行に収まる変更は `項目: 変更前 → 変更後` で書きます。説明の変更と改行を含む値の変更は、前後をマーカーで区切ったブロックにし、原文を無加工で入れます。ブロックは次のマーカーまで続くので、1行の変更を先に並べ、ブロックはその後ろに置きます。値が空のときは `<!-- baloma:change field=description before empty -->` のように属性で示します。

```markdown
<!-- baloma:comment 3/5 id=67891 author=山田太郎 created=2026-08-02T09:30 -->

説明を整理しました。

<!-- baloma:changes -->

status: 処理中 → 処理済み

<!-- baloma:change field=description before -->

本番環境でログイン時に 500 エラーが発生する。

<!-- baloma:change field=description after -->

本番環境でログイン時に 500 エラーが発生する(再現率 100%)。
```

### 完全性の保証

成功したエクスポートは完全なスナップショットであることを保証します。一部しか取得できていない結果が完全に見えてしまうと、エージェントはそれを信じて作業してしまうからです。

保証の単位は課題ディレクトリです。各ディレクトリは「前回の完全なスナップショット」か「今回の完全なスナップショット」のどちらかであり、中途半端な状態にはなりません。複数の課題ディレクトリをまとめて原子的に置換することは OS の制約上できないため、コマンド全体の原子性は保証せず、複数課題の指定で途中失敗した場合は、どの課題が今回の内容に置換済みかを stderr と `--json` のエラー出力で明示します(`error.details` の `replacedIssueKeys` と `pendingIssueKeys`。権限の検査から置換までの間に失敗したときは課題が1件でも同じ形で、すべて未置換になります。設定や引数の誤りなど、エクスポートを始める前のエラーには付きません)。置換に失敗して旧スナップショットを戻すこともできなかったときは、エラーメッセージに退避先のパスを含めます。

- 取得や書き出しに一部でも失敗したら、その課題を失敗として扱い、成果物を残さない(一時ディレクトリに書き出し、成功時に出力先へ置換する)
- 出力先に前回の結果がある場合は丸ごと置き換え、古いファイルが混ざらないようにする
- 暗黙の部分取得はしない。添付を諦めたい場合などは `--no-attachments` のような明示的な除外を使い、除外したことは front matter から分かるようにする

## 汎用 api コマンド

ラッパーを提供しない操作の逃げ道です。`gh api` と同じ発想で、エンドポイントとパラメータを指定して任意の API を叩けます。Backlog API の書き込み系は JSON ボディではなく `application/x-www-form-urlencoded` を使うため、`-f name=value` 形式がそのまま API の慣習に対応します。

```bash
# GET
baloma api /users
baloma api /projects/PROJ/categories

# POST(-f でフォームパラメータ)
baloma api -X POST /projects/PROJ/versions -f name="v1.1.0"

# 配列パラメータはキーに [] を書いて繰り返し指定する
baloma api /issues -f "projectId[]=123" -f "statusId[]=1" -f "statusId[]=2"
```

出力は API のレスポンスをそのまま返します。

- 成功時は `--json` の有無にかかわらずレスポンスを stdout に出す(JSON なら整形する)。`--json` はエラー出力の形式にのみ影響する
- JSON でないレスポンス(画像など)は生バイトのまま出す。端末へ直接出そうとした場合はエラーにし、リダイレクトを促す

権限制御では GET が `api:read`、それ以外が `api:write` の対象です([config.md](config.md) の権限制御を参照)。

使えるスペースが複数あるときは `--space` で送り先を指定します(スペースの決め方を参照)。パスにプロジェクトキーらしい文字列があっても探索はしません。

## リクエストログの集計

無料プランのスペースで API リクエスト数を確認するため、ログファイルを読み取って集計します。

```bash
# 直近24時間(既定)
baloma stats

# 期間指定
baloma stats --since 7d

# JSON 出力
baloma stats --json
```

無料プランのリクエスト数はスペース単位で数えられるため、集計はスペース(ホスト)ごとに分けます。スペースを探すためのプロジェクト一覧の取得も、呼び出したスペースに数えます。スペースを記録していない古いログ行は「スペース不明」にまとめます。`--json` では `data.spaces` がスペースごとの配列で、各要素は `space`(スペース不明は `null`)・`totalRequests`・`byCommand`・`byStatus` を持ちます。

集計内容は総リクエスト数、コマンド別件数、HTTP ステータス別件数です。`HTTP request` と `HTTP request failed` の両方をリクエスト数に数え、失敗行はステータス別集計で `error` にまとめます。429 はテキスト出力で `429 (レートリミット)` と表示します。

ログディレクトリや対象行が無い場合は空の集計を返し、終了コード 0 で終了します。`--since` の書式が不正なときは終了コード 2 です。

## JSON 出力の構造

`--json` の成功時は `data` と `meta` のエンベロープで返します(生レスポンスをそのまま返す汎用 `api` コマンドを除く)。複数件を返すコマンド(`issue list`・`comment list`・`attach list` / `download` / `add`・`export`)は `data` が配列で、`meta.count` に件数が入ります。ページングする `issue list` と `comment list` は `meta.hasMore` で続きの有無も返します。`issue` 系のコマンドは `meta.space` に対象スペースのホストを入れます(`auth`・`permission`・`stats` には付きません)。`export` は各課題の項目にも `space` を持たせ、スペースが混ざるときは `meta.space` を付けません。

```json
{
  "data": [ { "key": "PROJ-123", "summary": "..." } ],
  "meta": { "space": "example.backlog.com", "count": 20, "hasMore": true }
}
```

`data` の形は Backlog API のレスポンスをそのまま写さず、コマンドをまたいで揃えます。

- 値のない項目もキーは省かず、`null` か空の配列を入れる
- ユーザー(担当者・作成者など)はどこでも `{"id", "userId", "uniqueId", "name"}`。`userId` と `uniqueId` は持たないアカウントでは `null`
- 課題の種別・状態・優先度・カテゴリー・マイルストーン・発生バージョン・完了理由は名前で返す。カスタム属性は `{"name", "value"}` の配列で、値は `--field` と同じ表記(リスト系は項目名、複数なら配列)
- 親課題は課題キーの `parent` で返す。親を取得できなければ `null` にせず、コマンド全体をエラーにする
- コメントは `comment list` / `add` / `edit` で同じ形(`id`・`content`・`createdUser`・`created`・`updated`・`permalink`・`attachments`・`changeLog`)。`attachments` はそのコメントで添付したファイルの `{"id", "name"}`。`changeLog` は `comment list --full` のときだけ変更の配列(変更がなければ `[]`)で、それ以外は `null`。各変更は `{"field", "originalValue", "newValue", "valuesOmitted"}` で、`field` は課題の JSON と同じ名前(`assignee`・`dueDate` など。対応のない項目は API の名前のまま)。説明のように値を省いた変更は値が `null`、`valuesOmitted` が `true`

## エラー出力

エラーは何が起きて、どうすれば直るかを1行で伝えます。診断情報なので stderr に出します。

```
$ baloma issue view PROJ-999
エラー: 課題が見つかりません: example.backlog.com の PROJ-999(課題キーを確認するか、baloma issue list で一覧を確認してください)
```

`--json` 指定時はエラーも構造化して返し、エージェントがエラーコードで分岐できるようにします。

```json
{
  "error": {
    "code": "not_found",
    "message": "課題が見つかりません: example.backlog.com の PROJ-999",
    "hint": "課題キーを確認するか、baloma issue list で一覧を確認してください"
  }
}
```

未知のフラグや必須引数の不足など、引数のパースに失敗した場合も `--json` 指定時はこの形式(code は `usage_error`)で返します。`--json` がなければ clap 標準の出力です。

Backlog API の数値エラーコード(1〜13)は `not_found` のような文字列コードに変換し、API が複数エラーを返した場合は先頭を `code` に使って全件を JSON に含めます。終了コードはエラー種別ごとに次のとおりです。

| 終了コード | 意味 | 主な code |
|---|---|---|
| 1 | 内部エラー、対話のキャンセル | internal_error, cancelled |
| 2 | 入力や設定の誤り、引数のパース失敗、スペースが決まらない | invalid_request, usage_error, config_invalid, space_ambiguous, space_required, space_not_found |
| 3 | 認証エラー、認証情報がない | authentication_error, mfa_required, config_missing |
| 4 | 対象が見つからない | not_found |
| 5 | 権限・契約の制限 | permission_denied, terminal_required, forbidden, access_denied, licence_error |
| 6 | レートリミット | rate_limited |
| 7 | API・ネットワークの障害 | api_error, too_large_file, internal_error |
| 130 | 対話の中断(Ctrl-C) | interrupted |

## ログ

エラー発生時に後から調査できるよう、実行の記録を常時ファイルに残します。1行1 JSON の JSON Lines 形式です。

- 出力先は `~/.local/state/baloma/logs/baloma-YYYY-MM-DD.log`(日付ごとに1ファイル。state ディレクトリがない macOS / Windows では相当のアプリデータ配下)。14日より古いログは起動時に削除する
- 既定で INFO 以上を記録する。レベルは環境変数 `BALOMA_LOG` で変更できる
- `--verbose` を付けると DEBUG 以上を stderr にも出す(グローバルオプション)。付けないとき stderr に出る診断情報はエラー・警告・進捗のみで、ログは混ぜない
- 記録するのは調査に必要な範囲のみ: 実行ごとの相関 ID(ルートスパン `invocation` の `id` と `command`)、リクエストのスペース(ホスト)・メソッド・URL パス(クエリ文字列は除く)、HTTP ステータス、所要時間、リトライやレートリミット待機、エラーの code とメッセージ・ヒント(マスク済み)。DEBUG では名前→ID 解決の内訳とページネーションの周回数も記録する。API キーは記録前に必ずマスクし、URL のクエリ文字列は検索キーワード等が混ざるため記録しない
- ログファイルは所有者のみ読み書き可(ディレクトリ 0700、ファイル 0600)で作成する
- ログが書けない環境でも本来の動作は妨げない(記録を諦めて続行する)

HTTP リクエスト1行の例:

```json
{"timestamp":"2026-08-13T19:46:15.953857Z","level":"INFO","message":"HTTP request","space":"example.backlog.com","method":"GET","path":"/api/v2/users","status":404,"elapsed_ms":42,"target":"baloma::logging","spans":[{"command":"api","id":"d91eba02-5f3c-4e0b-9c1a-7b2f6a8d3e41","name":"invocation"}]}
```
