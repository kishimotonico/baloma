# アーキテクチャレビュー (2026-08-26)

コードベース全体を対象にした設計レビューの記録です。仕様変更ではなく、現状の実装と `docs/` の差分、Rust CLI としての改善点を残します。レビュー時点で `cargo test` / `clippy` / `fmt` はパスしています。

## 結論

ドキュメントで決めた一本道(`cli` → `service` → `resolver` / `client` → `output`)は実装と一致しています。clap derive、bin+lib 分離、`ExitCode` 返却、`ApiKey` newtype、XDG パス、rustls、httpmock による CLI 実バイナリの統合テストは、Rust 製 CLI として標準的です。

一方で、**スペースをまたいだ名前解決キャッシュが共有される**点は実害のある設計バグです。加えて、エージェント向け CLI なのに `--json` でも clap のパース失敗と対話プロンプトが契約外の経路を通る点、ドキュメントにある CI・MSRV・配布自動化が未実装な点が目立ちます。

## すでに良いところ

- 層が薄い。`cli` は引数→入力型への変換と出力分岐が中心で、API 呼び出しは `Service` 経由。将来 MCP を足す前提([architecture.md](architecture.md))と整合する
- エラーが型のまま伝わる。`anyhow` ではなく `ErrorKind` でコード文字列と終了コードを一箇所に定義し、エージェントが終了コードと JSON の `error.code` で分岐できる
- 秘密情報の扱いが構造的。`ApiKey` は `Display` なし、`Debug` は伏せ字、生値は `expose()` のみ。reqwest の URL 付きエラーは `without_url()` + `mask_secrets` を通す
- プロセス終了時の flush。`main` が `process::exit` ではなく `ExitCode` を返すので、ログファイルのデストラクタが走る。BrokenPipe は終了コード 0
- テストの置き方が Rust らしい。各モジュールに `#[cfg(test)]`、`tests/` は実バイナリ + httpmock で E2E。実 API を叩かない方針も守られている

## 問題点

重要度順です。行番号はすぐ古くなるため、記号とファイルで示します。

### 1. 名前解決キャッシュがスペースで分かれていない(実害あり)

`~/.cache/baloma/resolver.json` は固定パス(`CACHE_FILE_NAME` / `cache_file_path()`)で、`ResolverCacheData` にもスペース URL がありません。

[architecture.md](architecture.md) は「プロジェクト単位で分離」と書いていますが、スペース間は分離されていません。`auth login` で別スペースに切り替える、あるいは `BALOMA_SPACE_URL` だけ変えると、TTL(24時間)のあいだ次が起きます。

- 同じプロジェクトキー(例: `PROJ`)のステータス / ユーザー / 種別 / カスタム属性 ID を取り違える
- スペース固有の `myself_id`・優先度・完了理由を流用する

エージェントが名前で指定する(`--status 処理中`、`--assignee @me`)前提なので、誤った ID で更新が通る可能性があります。キャッシュ形式を変えるなら、方針どおり互換処理はせず `CACHE_FORMAT_VERSION` を上げて破棄するのがよいです。

保存側も弱いです。`ResolverCache::save` は `Mutex` 内で同期 `fs::write` し、失敗は握りつぶし、原子的置換もファイルロックもありません。設定ファイル側は tempfile → persist なのに、キャッシュだけ素の上書きです。複数プロセス(エージェントが並行で `baloma` を起動)で壊れた JSON になり、壊れたら黙って空キャッシュに落ちます。スペース識別を入れるついでに、設定と同じ原子的置換へ揃え、同期 I/O は `spawn_blocking` か Mutex の外へ出す方が tokio ワーカーを止めません。

### 2. 型付きエンドポイントは URL 境界を見ていない

`baloma api` の生パスは `BacklogClient::ensure_api_url_within_base` で `/api/v2` の外を弾きます。型付き API は `Url::join` するだけで、課題キーは `issues/{issue_key}` にそのまま埋めます(`get_issue` など)。

`PROJ-123` 形式の検査は `project_key_from_issue_key` にありますが、使っているのは課題更新だけです。`issue view` に `../...` を渡すと、`api` コマンドでは拒否されるパスへ到達し得ます。ユーザーは既に API キーを持っているので他人への攻撃ではありませんが、エージェントが壊れた引数を渡したときの失敗モードが「課題が見つからない」ではなく別エンドポイント呼び出しになります。形式検証を service 入口に寄せるか、型付きパスにも同じ境界チェックを掛けるのが一貫します。

### 3. エージェント第一の出力契約が、入口で破れる

仕様([cli-design.md](cli-design.md))は「stdout は結果のみ、`--json` 時は JSON 以外を混ぜない」です。次の2点がそれから外れます。

clap のパース失敗。`main` の `Cli::parse()` は clap 既定のヘルプを stderr に出してプロセス終了します。`--json` でも `error.code` のエンベロープを通りません。未知のフラグや必須引数欠落はエージェントが最も踏む経路なので、`try_parse` → 自前の `BalomaError` に載せた方が契約と揃います。

`auth login` のプロンプトが stdout。`prompt_space_url` は `print!` で標準出力に出します。対話は人間向けなので許容しがちですが、`baloma --json auth login` だとプロンプトが結果ストリームに混ざります。プロンプトは stderr へ出すのが CLI の定石です(API キー側の `rpassword` は既にそうなっています)。

レート制限時の `eprintln!("レート制限に達しました…")` は stderr なので JSON 契約は守っています。`Output` も tracing も通らない点は、`--json` 利用者がパース対象と誤認しない限り現状維持で問題ありません。

### 4. 429 再試行は一度だけで、待機中も同時実行枠を占有する

セマフォ(同時 4、`REQUEST_SEMAPHORE`)はプロセス全体の `static` で、短命 CLI としては妥当です。問題は `handle_rate_limit_and_retry_raw` です。

- 再試行はループではなく初回 + 1 回
- 待機中も permit を保持したまま最大 90 秒 sleep する
- `Retry-After` は見ない。ヘッダ欠落時は 90 秒待つ
- POST / PATCH / アップロードも再送する(非冪等)

並行ダウンロード中に 429 が出ると、残り 3 枠も詰まりやすいです。待機は permit を返してから行い、書き込み系は再送しない(または呼び出し側に任せる)方が、公式の同時実行抑制とも噛み合います。

### 5. Windows 向け配布を謳っているのに、秘密ファイルの権限が Unix のみ

README は Windows を含むクロスプラットフォームを想定しています。設定・ログの 0600/0700 は Unix の `PermissionsExt` だけで、Windows は tempfile の `readonly(false)` と `create_dir_all` です。API キーを `config.toml` に書く CLI なら、Windows では ACL を付けるか、少なくとも「Unix のみ保護している」とドキュメントに書く必要があります。未検証と README にある以上、実装か文言かのどちらかを先に揃えた方がよいです。

### 6. ドキュメントにある配布・CI・MSRV がコードにない

| ドキュメント / README | 実装 |
|---|---|
| cargo-dist でタグからリリース | `dist-workspace.toml` も CI もなし |
| Rust 1.86 以上 | `Cargo.toml` に `rust-version` なし(`edition = "2024"` のみ) |
| `cargo build` / `cargo test` | `.github/workflows` なし。fmt / clippy / test のゲートなし |
| `[profile.release]` の lto / strip | なし |

方針として「適した設計を妥協しない」「長期視点」と書いてあるので、まだ v0.1.0 でも MSRV と CI は今のうちに固定した方が安いです。`edition = "2024"` は新しいので、README の 1.86 と実際に必要なコンパイラがずれていないか確認した方がよいです。

`serde_json` が `[dependencies]` と `[dev-dependencies]` の両方にあります。後者は不要です。

### 7. ファイルが大きいが、責務の混在は限定的

行数の大半はテストです(`service.rs` 2867 行のうち本番は約 1220 行、残りがテスト)。分割は必須ではありません。ただし次のズレはあります。

- `models.rs` に API DTO と JSON 表示用マッパ(`issue_list_item` など)が同居している。[architecture.md](architecture.md) の「models と表示の分離」とは少し違う。害は小さいが、MCP 追加時に表示用型が lib 公開面に残りやすい
- `stats::aggregate` はドキュメント上「純粋関数」だが、中で `read_dir` と `Zoned::now()` をしている。純粋なのは `process_line` だけ。ログスキーマ(メッセージ文字列、`spans[0].name`)への依存は黙ってスキップするので、ログ形式を変えると `stats` が静かに空になる
- `error.rs` に `#[source]` がない。日本語メッセージという CLI 契約には合うが、I/O / reqwest の型情報は文字列化で消える。エージェント向けなら現状で足り、人間のデバッグでは `--verbose` の tracing が代替。急いで変える必要はない

`lib.rs` が `cli` / `logging` / `output` / `stats` を `pub` にしているのは、bin が別クレートとして読むためで妥当です。統合テストはバイナリ起動なので、公開面を `pub(crate)` に寄せる余地はありますが、急がなくてよいです。

## Rust CLI ベストプラクティスとの照合

| 項目 | 状態 |
|---|---|
| clap derive、サブコマンド、`conflicts_with` / `value_parser` | 沿っている。件数レンジや `--status` と `--include-done` の排他も clap に載せている |
| stdout = 結果、stderr = 診断 | 本体は沿っている。clap 失敗と login プロンプトが例外 |
| 終了コードをエラー型から決める | 沿っている |
| 設定は XDG + 環境変数、秘密は 0600 | Unix は沿っている。Windows は未達 |
| rustls、user-agent に crate 版 | 沿っている |
| tracing、短い CLI で同期ログ、non-blocking appender を避ける | 判断として妥当(`process::exit` で落ちない問題を認識している) |
| 色を付けない | エージェント第一として意図的で正しい。`NO_COLOR` は不要 |
| シェル補完(`clap_complete`) | なし。人間が主利用者でないなら後回しでよい |
| CI で fmt / clippy / test | ない |
| `rust-version`、release 最適化、配布自動化 | ない(docs だけある) |
| グローバル可変状態 | `static Semaphore` は CLI 1 プロセスなら許容。テスト間の干渉は小さい |

コアの作りは沿っています。プロジェクト運営(CI・MSRV・配布)とスペース隔離が追いついていません。過剰な抽象(client の trait、設定書き込みの DI、ゼロコストな秘密消去)は、このリポジトリの「シンプル実装」方針に照らすと今は不要です。

## 手を入れるならこの順

1. キャッシュにスペース識別子を入れ、原子的に保存する。形式バージョンを上げて旧ファイルは破棄。通常利用で誤更新につながり得る唯一の項目
2. 課題キーの形式検証を読み取り系の入口にも掛ける(または型付き URL にも境界チェック)
3. `try_parse` で clap 失敗を JSON エラーにする。login プロンプトは stderr。エージェント第一の契約を入口まで通す
4. `rust-version` と CI(fmt / clippy / test)。cargo-dist はバイナリ配布に着手するタイミングでよい
5. 429 の permit 保持と非冪等再送は、並行 export を本格運用し始めてからで足りることが多い

`service.rs` の分割、エラーの `source` チェーン、stats の純関数化は、今の規模と方針(過剰設計を避ける)なら後回しで問題ありません。
