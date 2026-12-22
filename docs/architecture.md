# アーキテクチャ

実装言語は Rust です(選定の経緯は [decisions/0001](decisions/0001-rust.md))。この文書は実装の大枠を定めます。

## 設計原則

- 層を分ける。CLI ハンドラから API クライアントを直接呼ばず、アプリケーションサービス層を通す(理由は後述の service の責務を参照)
- async ファーストで組む。実装は AI エージェントが担当するため async の学習コストは論点にならず、後から blocking → async へ移行する大規模な書き換えを避ける。エクスポート時の並行ダウンロードなど、現行スコープでも恩恵がある

## プロジェクト構成

単一のバイナリクレートで、モジュール分割で構造化します。

```
baloma/
├── Cargo.toml
└── src/
    ├── main.rs         # エントリポイント。パスと環境変数を解決し、clap で引数解釈しサブコマンドへ振り分け
    ├── lib.rs          # ライブラリクレート本体(統合テストから内部モジュールを参照するため bin と分離)
    ├── environment.rs  # アプリのパス(設定・キャッシュ・ログ・エクスポートの既定先・HOME・カレントディレクトリ)と環境変数
    ├── cli/            # サブコマンドの定義と引数の解釈(薄く保つ)
    │   ├── issue.rs    #   issue list / view / create / update / comment / attach / export
    │   ├── api.rs      #   汎用 api コマンド
    │   ├── auth.rs     #   auth login / logout / status
    │   ├── permission.rs #   permission show / edit
    │   ├── permission_edit.rs #   permission edit の対話(inquire の呼び出し)
    │   ├── stats.rs    #   stats コマンド
    │   ├── written.rs  #   書き込みの結果の出力と、書き込んだあとの失敗(already_written)のメッセージ・ヒント・details
    │   └── hint.rs     #   エラーに CLI のオプション名やコマンド行を使った案内を付け直す
    ├── service/        # アプリケーションサービス層(各操作の本体。Service がスペースごとの SpaceService を持ち、impl を操作の種類ごとに分ける)
    │   ├── mod.rs      #   構築、権限定数、共通のエラー文脈
    │   ├── discovery.rs #   対象スペースの決定(--space の検証、プロジェクト一覧からの探索。権限検査より前に行う)
    │   ├── issue.rs    #   課題の一覧・取得・作成・更新(作成と更新で共通の属性は1つの入力型にまとめ、名前を ID に解決する)
    │   ├── comment.rs  #   コメントの一覧・追加・編集
    │   ├── attachment.rs #   添付の一覧・ダウンロード・アップロードと登録の確認
    │   ├── mention.rs  #   メンション変換と通知先の解決
    │   ├── written.rs  #   書き込んだあとの問題と、送った値が応答に反映されたかの確認
    │   ├── export.rs   #   エクスポートの段取り(権限検査・並行取得・出力先の置換)
    │   └── api.rs      #   汎用 api コマンド
    ├── resolver.rs     # 名前→ID 解決とキャッシュ
    ├── mention.rs      # 本文の @名前 をメンション記法に変換
    ├── space.rs        # スペースのホスト(SpaceHost)。正規化とファイル名への変換をここ1か所で行う
    ├── config.rs       # 設定(credentials.toml・config.toml・.baloma.toml・環境変数)の読込と、層×範囲の解決
    │   └── write.rs    #   credentials.toml・config.toml・.baloma.toml の書き込み(対象のキーだけを書き換える)
    ├── atomic_write.rs # 一時ファイルからの置き換えによる書き込み(設定ファイルと resolver キャッシュ)
    ├── permission.rs   # 権限モデルと実効権限の解決
    ├── permission_edit.rs # permission edit の選択肢・変更内容の組み立て(端末に依存しない部分)
    ├── issue_key.rs    # 課題キー(PROJ-123 形式)の検証済み型
    ├── project_key.rs  # プロジェクトキーの検証済み型(大文字に正規化。設定の個別設定キーは大文字の綴りを要求)
    ├── input.rs        # 書式を検証して保持する入力値(空文字でクリアできる値、日付、時間数、一覧の取得件数)
    ├── client.rs       # Backlog API クライアント(client/api_error.rs: エラーレスポンスの写像、client/issue_write.rs: 課題の作成・更新の送信内容、client/issue_query.rs: 課題一覧の検索条件、client/comment.rs: コメントの追加・一覧の送信内容)
    ├── error.rs        # BalomaError と ErrorKind(コード・終了コード)
    ├── secrets.rs      # API キーの保持型とマスク処理
    ├── logging.rs      # ファイルログの初期化と古いログの削除
    ├── stats.rs        # リクエストログの集計
    ├── models.rs       # Backlog API のレスポンス型
    ├── output/         # 出力の形式(text.rs: auth・permission・stats のテキストの行、json.rs: JSON の data の型、filter.rs: `--jq` の評価)
    └── export.rs       # エクスポートの出力(issue.md の整形、一時ディレクトリへの書き出しと出力先の置換)。service から呼ばれる
```

## 処理の流れ

アプリのパスと環境変数は main で一度だけ解決し(environment)、config・service・resolver・logging へは引数で渡します。奥のモジュールはプロセスの環境を直接読みません。

どのコマンドも同じ一本道を通ります。

```
引数解釈 (cli)
  → サービス層 (service)   設定を読み、対象スペースを決め、権限を確かめ、名前を ID に解決して(resolver)操作を組み立てる
  → API 呼び出し (client)  対象スペースのクライアント
  → 出力整形 (output)      stdout に結果のみ、stderr に診断情報
```

client と resolver はスペースごとに1つずつ持ちます。対象スペースが決まったあとの名前の解決や API 呼び出しは、すべてそのスペースのものを使い、別のスペースの ID を混ぜません。

## 主要な依存クレート

| 役割 | クレート | 備考 |
|---|---|---|
| CLI 定義 | clap(derive) | サブコマンド・ヘルプの自動生成 |
| 非同期ランタイム | tokio | `#[tokio::main]` |
| 非同期ユーティリティ | futures | 添付の並行ダウンロードなど、複数の Future の待ち合わせ |
| HTTP | reqwest | 書き込み系は form(`application/x-www-form-urlencoded`)、添付アップロードは multipart。JSON はレスポンスの読み取りのみ |
| シリアライズ | serde + serde_json | API レスポンスと JSON 出力 |
| jq の式 | jaq-core / jaq-std / jaq-json | `--jq` の評価。jq の標準関数も使える。式は起動時に構文を確かめ、評価のたびにコンパイルする |
| TOML | toml / toml_edit | 設定ファイルの読込 / 書き込み(コメントや対象外の記述を残す) |
| エラー | thiserror | 単一の `BalomaError`(コード・メッセージ・ヒント・終了コードを持つ)に `Error` を導出する。終了コードをエラーの型から決めるため anyhow は使わず、型付きのまま伝播させる |
| URL | url | スペース URL の検証と正規化、クエリ文字列の組み立て |
| 設定パス | directories | `~/.config/baloma/` と `~/.cache/baloma/`、ログ置き場 `~/.local/state/baloma/` の解決 |
| ログ | tracing + tracing-subscriber | 計装とファイルログ。tracing-appender は使わない(後述の logging を参照) |
| 実行 ID | uuid | ログのルートスパンの相関 ID(v4) |
| 対話入力 | rpassword | `auth login` の API キー入力(エコーなし) |
| 対話 UI | inquire | `permission edit` の選択・複数選択・確認。crossterm バックエンドで Windows でも動き、Esc と Ctrl-C を区別できる |
| 端末の色 | anstream + anstyle | `permission show` / `edit` の色付け。端末判定と `NO_COLOR` を任せる |
| Markdown | pulldown-cmark | メンション変換で、コードと引用の範囲をオフセット付きで求める |
| YAML | serde_yaml_ng | エクスポートの front matter 生成 |
| 日時 | jiff | エクスポートでのタイムゾーン変換と整形 |
| 一時ディレクトリ | tempfile | エクスポートの完全性保証(書き出し後に置換) |

## 各モジュールの責務

### service

- 各操作(課題の取得、作成、コメント追加など)の本体。設定を踏まえ、resolver で ID を解決してから client を呼び、結果を返す
- CLI からも将来の MCP サーバーからも呼べる、インターフェース非依存の層に保つ
- 対象スペースの決定(プロジェクトキーからの探索と `--space`)もこの層の入り口で行う。規則は [cli-design.md](cli-design.md) の「スペースの決め方」
- 権限制御はこの層の入り口で行う。スペースを決めるためのプロジェクト一覧の取得を除き、API を呼ぶ前に対象スペースとプロジェクトの実効権限を確かめる
- 添付のダウンロードは、取得を始める前に保存名を添付一覧の名前から決める(パス区切りも置き換えるので、保存先の外には書かない)。バッチ内の同名や保存先の既存ファイルがあれば、1件も取得せずに失敗する

### error

- `BalomaError`(kind・メッセージ・ヒント・API の詳細・details)と、コード文字列と終了コードを1か所で決める `ErrorKind`、汎用のコンストラクタだけを置く。発生元に固有のエラー(名前解決、Backlog のエラーレスポンス、権限拒否、添付、エクスポート)はそれぞれのモジュールで組み立てる
- service から下の層のメッセージとヒントは、何が足りないか・どうすればよいかを操作の名前で書き、CLI のオプション名やコマンド行を含めない。CLI の語彙で案内したいエラーには機械可読な理由(`Reason`、JSON の出力には出さない)を持たせ、cli がエラーを受け取ったところでヒントを付け直す(`cli/hint.rs`)

### resolver

- ユーザーが名前で指定する値(プロジェクトキー、ステータス、種別、優先度、担当者、通知先、カスタム属性)を、API が要求する ID に解決する。検索・作成系 API の `projectId` は数値のみでプロジェクトキーを受け付けないため、その解決もここで行う。メンション変換に使うメンバーとチームの一覧、プロジェクトの書式設定もここで取得する
- 解決結果はプロジェクト単位で分離してキャッシュする(プロセス内 + `~/.cache/baloma/` への TTL 付き永続化)。プロジェクト本体、ステータス、ユーザー、チーム、種別、カスタム属性は種類ごとに取得時刻と TTL を持ち、必要になった種類だけ API から遅延取得する。ある種類の取得に失敗しても、他の種類のキャッシュや解決結果には影響しない。ステータスや種別はプロジェクトごとにカスタマイズされるため、プロジェクトをまたいだ使い回しはしない
- スペースの探索に使うプロジェクト一覧もスペースごとにキャッシュする(種類の1つ。TTL は他の種類と同じ方針)。一覧の取得範囲は実測仕様の「プロジェクト一覧」を参照
- キャッシュファイルはスペースごとに分ける(`resolver-<スペースのホスト>.json`。英数字・`.`・`-` 以外の文字はパーセントエンコードし、ホストごとに別の名前にする)。`@me` の解決結果は API キーの持ち主で変わるため、ファイルに API キーの SHA-256 指紋を持たせ、一致しなければ全体を破棄する
- カスタム属性の定義(必須かどうか、種別ごとの適用範囲、リスト項目)もこのキャッシュに含める。`issue create` は定義を見て、種別に当てはまる必須の属性が足りなければ(キャッシュの定義で足りないときは取り直して判定し直したうえで)API を呼ばずに止める。リスト項目名の照合は完全一致を優先し、なければ空白の違いを無視して探す(メンション変換の名前照合と同じ規則)
- 名前が見つからないときはキャッシュを更新してから再検索し、それでもなければ有効な候補を含むエラーを返す。この流れは種類によらず1つの処理で行う
- 名前解決は1コマンドで複数回の API 呼び出しを要するため、このキャッシュはレートリミット対策の要でもある
- キャッシュ形式のバージョンが一致しない場合は、互換処理をせずファイル全体を破棄して空のキャッシュから始める
- ホームディレクトリが分からずキャッシュの置き場所がないときは、ファイルを読み書きせずプロセス内のキャッシュだけで動く
- 保存は API から取り直した値があるときだけ、コマンドの終わり(resolver の破棄時)に1回行う。`config.toml` と同じく tempfile からの置き換えで、並行プロセスでファイルが壊れないようにする。保存の失敗はコマンドを失敗させず、ログに警告を残す
- メンバーとチームはメンションの型に依存しない形で返し、メンションの宛先への変換は service で行う

### config

- 認証情報 `credentials.toml` と環境変数 `BALOMA_SPACE_URL` / `BALOMA_API_KEY` から、使えるスペースの一覧を作る。API キーは値と出どころ(ファイルか環境変数か)の組で持つ。`usable_in` とカレントディレクトリの照合はここだけで行い、サービス層は範囲外のスペースを知らない(`auth status` は照合前の一覧を使う)
- グローバル設定 `config.toml` とローカル設定 `.baloma.toml` は同じ型で読み、層として重ねる。値の設定(`default_project`・`done_statuses`)は層×範囲の規則で解決し、権限は読み込んだファイルのパスと組の層として権限の層(permission)に渡す
- スペースのホストの正規化は1か所(設定の検証、環境変数、`--space`、キャッシュ、ログで共通)で行う
- ローカル設定はカレントディレクトリから親へ辿って探す。詳細は [config.md](config.md)
- 書き込みは一時ファイルからの置き換えで行う。`credentials.toml` はファイル 0600、親ディレクトリは作成時に 0700(既存のディレクトリには触れない)、`config.toml` とローカル設定は既存ファイルのパーミッションを引き継ぐ
- `auth` のコマンドは `credentials.toml` と環境変数だけを読む。設定ファイルの誤りで login / logout ができなくならないようにするため

### permission

- 権限(`issue:read` のような `リソース:操作`)と、1ファイル内の権限の設定(全体・スペース・プロジェクトの3つの範囲)の型
- グローバル層・ローカル層それぞれで、スペースとプロジェクトごと・スペースごとの api の権限を範囲の狭い順に解決し、積集合を実効権限とする。検査 API はプロジェクト単位・api 単位に権限を満たすか確かめ、足りなければ `permission_denied` を返す
- `permission show` / `edit` が使う、層ごとの内訳(出どころの範囲と、層が制限しないかどうかを含む)もここで求める。権限の書き戻しは config の書き込み処理を使う
- 詳細は [config.md](config.md) の「権限制御」

### client

- reqwest の薄いラッパー。認証(API キーのクエリパラメータ付与)とエラーレスポンスの型付け。Backlog のエラーコードを `ErrorKind` と文言に写す表は1つで、本文にエラーコードがないときは HTTP ステータスを対応するエラーコードに読み替えて同じ表を引く
- API キーの漏洩防止: キーは `ApiKey` 型(Debug は伏せ字、Display 非実装)で保持し、生の値は URL 組み立て時のみ取り出す。reqwest のエラー文字列は API キー入り URL を含むことがあるため、エラーメッセージへ埋め込む前に必ず `mask_secrets` で `apiKey=` の値を伏せる
- レートリミット対応: 429 時は `X-RateLimit-Reset` ヘッダを基に待機して1回だけ再試行する。待機の通知は表示の文言や出力先を決めず、構築時に渡されるコールバック(CLI では `Output::note` で stderr)で呼び出し側に委ねる。同時リクエスト数はセマフォで制限する(公式は同時リクエストを避けるよう推奨しており、並行実行はその範囲内で行う)
- 提供するエンドポイントは課題・コメント・添付ファイル関連の10個前後のみ。それ以外は汎用リクエストメソッド(`api` コマンド用)で叩く
- 送信内容は、ID に解決済みの値を持つ型(課題の作成・更新の `IssueWrite`、コメント追加の `CommentWrite`、一覧の `IssueQuery` / `CommentQuery`)で受け取り、Backlog のパラメータ名と形式(配列の `[]`、`customField_{id}` の繰り返し、空値によるクリア)への変換はここだけで行う。service はワイヤ上のパラメータ名を知らない。例外は `api` コマンドで利用者が渡す任意パラメータ(`Param`)
- レスポンス本文の読み取りも reqwest のエラーを `BalomaError` に写してから返す(`HeldResponse`)。service は `reqwest` に依存しない。`api` コマンドのメソッドも reqwest 非依存の `ApiMethod` で受ける

### secrets

- `ApiKey` 型: API キーを包む newtype。`Debug` は `***` を出力し `Display` は実装しない。生の値は `expose()` でのみ取り出せる。設定・クライアントなどキーを保持する型はすべてこの型を使い、`{:?}` 経由の漏洩を構造的に防ぐ
- `mask_secrets(text)`: 文字列中の `apiKey=<値>` を `apiKey=***` に置換する。値の終端は `&` `#` 空白・引用符などで判定し、percent-encoded 値や空値も扱う。エラーメッセージやログなど、外部由来の文字列を出力する直前の補助防御として使う

### logging

- tracing-subscriber の初期化。ログファイル(仕様は [cli-design.md](cli-design.md) のログを参照)を起動時に日付名で開き、14日より古いログを削除する。ファイル向けレイヤーは JSON Lines 形式
- 短命な CLI なのでプロセス内ローテーションはせず、書き込みも同期で行う。tracing-appender は使わない(non-blocking writer は `process::exit` で flush されない問題があり、ファイルパーミッションも制御できないため)。main は `ExitCode` を返す構成にし、exit 前にデストラクタが走ることを保証する
- stats が集計の前提にするログ書式(HTTP 応答・失敗のメッセージ、ルートスパンの名前、コマンド名とステータスのフィールド名)は logging の定数で、HTTP ログの記録も logging の関数が担う(client はそれを呼ぶ)
- ディレクトリは 0700、ファイルは作成時から 0600 で開く(後から chmod しない)
- 全ログ行にルートスパン(`invocation`)として実行相関 ID とコマンド名を付与する。ID は UUID v4(uuid クレート)
- service / resolver の主要関数は `#[tracing::instrument(skip_all)]` で計装し、HTTP ログの行がどの操作から発生したかをスパン文脈で示す。引数の自動記録は使わず、明示したフィールドのみ載せる(シークレットや長文本文の混入を防ぐ)。名前→ID 解決はキャッシュヒットか API 問い合わせかを DEBUG で記録する
- `--jq` の評価エラー(`filter_error`)は、評価した値が含まれるためログに message を残さない
- reqwest のエラーや URL を生のまま tracing フィールドへ渡さない。URL はパス抽出(クエリ除去)、エラーメッセージは `mask_secrets` を通した文字列に変換してから記録する
- ログファイルを使えない(保存先の作成・オープンの失敗)ときは、stderr に警告を1行出してログなしで続行し、CLI の本来動作を妨げない。`--verbose` の stderr 出力はファイルの可否に関係なく有効。古いログの削除の失敗は無視する

### models

- serde でデシリアライズする Backlog API のレスポンス型。使うフィールドだけを定義し、API 全体のミラーは作らない。JSON の出力には使わない

### output

- CLI の表示層。各コマンドの結果を JSON(`issue`・`api`)か、テキストと JSON の選択(`auth`・`permission`・`stats`)で出力する。`--jq` の絞り込みもここで行う
- JSON の `data` の型は output/json.rs に集める。models を直接出さず、項目名と形を API に合わせた出力型を組み立てる
- 書き込みの結果の `changes` と `comment` は、更新で Backlog が作ったコメント(`created` が更新の応答の `updated` と、`createdUser` が `updatedUser` と一致するもの)の `changeLog` と ID から取る。更新前後の課題を比べて求めることはしない。時刻は秒までなので、一致するコメントが複数あれば ID が最も大きいものを選ぶ(続けて送った更新はコメントの ID が送った順に増える)。別のユーザーとは区別できるが、同じアカウントから同じ課題を同じ秒に更新したときは区別できない。一致するコメントがなければ `already_written` にする

### stats

- ログディレクトリ内の JSON Lines ログを読み、期間内の HTTP リクエストを集計する。API は叩かず、service 層も通さない
- 集計ロジックは純粋関数として `stats.rs` に置き、CLI と出力整形はそれぞれ `cli/stats.rs` と `output/` が担う

### export

- 段取りは service(`Service::export_issues`)が担う。すべての課題の対象スペースを先に決め、(スペース, プロジェクト)の組すべての権限を入口で一度だけ、出力先の作成より前に検査し、課題ごとに課題本文・コメント全件・添付を取得する。課題は並行に取得する(同時数は client のセマフォに従う)
- export.rs は service に依存せず、取得結果の issue.md への整形と、一時ディレクトリへの書き出し、全件成功したときだけの出力先への置換を担う(完全性の保証。[cli-design.md](cli-design.md) を参照)
- 既定の出力先はキャッシュディレクトリ配下で、スペースのホストごとに分ける。ホームディレクトリが分からず決められないときは、cli が `-o` の指定を求めるエラーにする
- コメントは1回100件上限のページネーションを繰り返して全件取得する
- コメントと添付の対応付けは、コメントの `changeLog` の `attachmentInfo`(`{id, name}`)から取る(実機確認済み。API リファレンスに記載なし)
- 出力形式は [cli-design.md](cli-design.md) の課題エクスポートを参照

## API リファレンスにない実測仕様

リファレンスに記載がなく、実測で確定した挙動です。

添付ファイル

- 課題更新の `attachmentId[]` は既存添付への追加で、置換ではない。`issue attach add` で既存 ID をマージする必要はない
- 無効な `attachmentId`(存在しない ID、添付済みで消費された ID、未紐付けのまま1時間経って削除された ID)はエラーにならず黙って無視される。他に変更があれば HTTP 200 で返り、添付だけが行われない。そのためアップロード後は結果を検証し、添付されていなければ失敗として扱う。リトライは同じ ID の再送ではなくアップロードからやり直す
- 課題更新で `comment` と `attachmentId[]` を一緒に送ると、添付は画面と同じくそのコメントに付く。属性の変更・本文・添付が1件のコメントの `changeLog` にまとまる
- 検証の手がかりは操作ごとに異なる。コメント追加はレスポンスの `changeLog` に添付1件につき `field: "attachment"` のエントリが返る。課題更新は課題を返すだけなので、更新前後の添付 ID の差分を取る
- アップロードの上限は 52,428,800 バイト(50MiB)ちょうど。超えると HTTP 400・コード 10(`err.multiupload.sizelimit`)。さらに大きいと Backlog に届く前に HTTP 400・コード 7(`Invalid Request. Request Entity Too Large`)になり、原因が分かりにくいうえ転送も無駄になるため、アップロード前にサイズを確認する
- 日本語ファイル名の添付の Content-Disposition は RFC 5987 形式(`filename*=UTF-8''...`)で返る(ASCII 名も同形式)

カスタム属性

- 値はパラメータ名 `customField_{id}` で渡す。リスト系(単一リスト・複数リスト・チェックボックス・ラジオ)は項目名を受け付けず項目 ID が必須(`err.customField.value.requireItemId`)なので、resolver で名前から解決する
- 複数値を取る型(複数リスト・チェックボックス)は、リファレンスの `[]` 記法ではなく `customField_{id}` を繰り返して渡す。`customField_{id}[]` では値が無視される
- 日付は `yyyy-MM-dd`、数値は数値文字列。空文字を渡すと値がクリアされる
- 項目 ID はカスタム属性ごとの連番で、属性をまたいで一意ではない

状態

- 状態オブジェクト(`/projects/:key/statuses`)に完了扱いを示すフラグはない(`id` / `name` / `color` / `displayOrder` / `projectId` のみ)。完了扱いの判別は名前で行う(設定 `done_statuses`)
- プロジェクト設定「「処理済み」以降を「完了」とみなす」は GET `/projects/:key` の `useResolvedForChart` として返る(リファレンス未記載)。バーンダウンチャート向けの設定であり、baloma は自動追従しない

課題の属性

- `resolutionId` は状態と独立している。「処理中」のまま完了理由だけを設定してもエラーにならず、値がそのまま入る。完了系の状態を要求しないので、CLI 側でも組み合わせを制限しない
- 完了理由の ID は 0 始まり(対応済み = 0)。他の名前→ID 解決と違い、0 を「未設定」と扱うと取り違える
- `resolutionId` / `parentIssueId` / `startDate` / `dueDate` は、空文字を渡すと値がクリアされる(カスタム属性と同じ)。`categoryId[]` / `milestoneId[]` / `versionId[]` も空値1つでクリアされる
- フリープランのスペースでは、予定時間・実績時間(`estimatedHours` / `actualHours`)と開始日(`startDate`)を送っても HTTP 200 で黙って無視される(単独で送ると変更なしの HTTP 400)。有料プランでは書き込みもクリアも反映される
- 課題1件あたりの添付数には契約ごとの上限がある(`GET /space/licence` の `attachmentNumLimit`。フリープランは 1)。超えると、アップロードは HTTP 200 で通り、課題やコメントへの添付が HTTP 400(コード 1、メッセージは空)で失敗する
- フリープランのスペースでは親子課題を使えない(`GET /space/licence` の `parentChildIssue` が `false`)。`parentIssueId` を送ると HTTP 400(`err.editIssue.parentChildIssue.8`)になる。有料プランでは、親子課題の変更履歴(`changeLog` の `parentIssue`)の値は親の課題キーで、親がない側は `null`
- 件名の前後の空白は削られずにそのまま入る。説明を CRLF の改行で送ると、課題の応答でも CRLF のまま返る
- `startDate` / `dueDate` は `yyyy-MM-dd` で書き込むが、読み出しでは `2026-08-01T00:00:00Z` の形で返る
- 課題一覧の `dueDateUntil` は指定日を含み、期限日のない課題を返さない。`dueDateSince` と同じ日を指定すると、その日が期限の課題だけを返す

コメントの変更履歴

- `changeLog` の要素は `field`・`originalValue`・`newValue`(と `attachmentInfo` などの付随情報)。変更のないコメントでは `[]`
- `field` は API 独自の名前で、担当者は `assigner`、期限日は `limitDate`。状態・担当者などの値は ID ではなく名前の文字列で入る
- 説明の変更は、変更前後の全文が `originalValue` / `newValue` に入る。改行は LF にそろえられる(CRLF で送っても LF で入る)
- 値がない側の表し方は項目で違う。期限日・担当者は `null`、カテゴリー(`component`)・発生バージョン(`version`)・マイルストーン(`milestone`)は空文字。期限日の値は `yyyy-MM-dd`
- 実際に値が変わる課題更新は、そのたびにコメントを1件作り、変わった項目すべてを1件の `changeLog` に入れる。コメントを指定しなければ `content` は `null`。コメントの `created` は更新の応答の `updated` と秒まで一致する。値が変わらない更新にコメントを付けると、`changeLog` が `[]` のコメントだけができる
- 同じ課題への更新を続けて送ると、コメントの ID は送った順に増える。同時に送った更新では、ID の順も最終的な値も送った順と一致しない

ユーザー

- Nulab アカウント統合済みスペースでは、ユーザーの `userId` が null になりうる(同一スペース内でもユーザーごとに null かどうかが異なる)。ログイン ID に相当する安定した文字列は `nulabAccount.uniqueId` が担う。クラシックアカウントでは逆に `nulabAccount` が null になるため、両方を Option として扱う

プロジェクト一覧

- スペースの探索に使う `GET /projects` は、`all` を付けず(参加しているプロジェクトだけ)、`archived` は省略(アーカイブ済みも含む)で取得する
- 検証用スペースにはプロジェクトが1つしかないため、管理者が所属していないプロジェクトの返り方(`all=true` の有無による違い)と、アーカイブ済みのプロジェクトの返り方は未確認

メンションとお知らせ

- 本文に `<@U{id}>` を書くと、画面ではメンションとして表示される。書き込みの応答と読み出しでは `@表示名` に置き換わって返り、ただの文字列の `@表示名` と区別できない
- コメントの編集で本文にメンションを足すと、そのユーザーがコメントのお知らせ先(`notifications`)に加わる
- コメントへのお知らせ追加(`POST .../comments/:id/notifications`)は、お知らせ先に入っているユーザーや自分を含めると HTTP 400(`Illegal notifiedUserId.`)になる。コメント追加の `notifiedUserId[]` はどちらも黙って無視する。そのため `comment edit --notify` では両方を除いてから送る
- 自分以外のコメントの編集とお知らせ追加は HTTP 403(`It's not my own comment.`)になる。存在しないコメント ID も 404 ではなく HTTP 403(`Unauthorized resource access.`)
- 課題の更新で `notifiedUserId[]` だけを渡すと HTTP 400(`No comment content.`)になる。そのため `update` で `--notify` だけを指定した場合は、送る前に変更なしのエラーにする

コメントの取得

- `minId` / `maxId` は境界の ID を含まない(`id > minId`、`id < maxId`)。`order` の向きによらない

エラーと上限

- エラーコードと HTTP ステータスは 1 対 1 に対応する。6 → 404、7 → 400、11 → 401
- 変更内容が何もない課題更新は HTTP 400・コード 7(`No comment content.`)になる。今と同じ値だけを送った場合と、フリープランで無視される項目だけを送った場合も同じ
- 件名は 255 文字、コメント本文は 50,000 文字が上限。超過時のメッセージは日本語で理由が明示されるため、CLI 側での事前チェックはしない(課題の詳細は 100,000 文字でも通り、上限は確認できていない)

## テスト

- ユニットテスト: 各モジュール内に `#[cfg(test)]` で書く(Rust の流儀)。特に config(層×範囲の解決)とスペースの探索は重点的に
- 統合テスト: `tests/it/` に配置し(1つのテストバイナリにまとめる)、httpmock などのモックサーバーで API クライアントとコマンド全体の動作を検証する。実 API を叩くテストは作らない

## ビルドと配布

- 開発: `cargo build` / `cargo test`
- 配布: タグの push で `.github/workflows/release.yml` が動き、GitHub Releases にアーカイブを置く(taiki-e/create-gh-release-action と upload-rust-binary-action)。インストーラは作らない
- ターゲットは `x86_64-pc-windows-msvc`(zip)と `x86_64-unknown-linux-musl`(静的リンクの tar.gz)。macOS は検証環境がないので配らない
- Windows の exe は VC ランタイムを静的リンクする(`.cargo/config.toml` の `+crt-static`)。依存クレートのライセンス表記は cargo-about(`about.toml`)で生成し、Rust 標準ライブラリの表記はツールチェインに付属するものを使い、アーカイブに同梱する
- リリースノートは `CHANGELOG.md` の該当する版の節から作る
- WSL からのクロスビルドは `cargo xwin build --release --target x86_64-pc-windows-msvc`(clang・lld・llvm-ar が要る)、musl は `cross build --release --target x86_64-unknown-linux-musl`
