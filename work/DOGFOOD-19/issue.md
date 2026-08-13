---
key: DOGFOOD-19
summary: 課題の書き込み属性の欠けを埋める(完了理由・親課題・開始日/期限日)
type: タスク
status: 未対応
url: https://baloma-dev.backlog.com/view/DOGFOOD-19
---

<!-- baloma:description -->

## 背景

issue view やエクスポートでは表示される属性のうち、いくつかが create / update で書き込めず、その操作だけ `baloma api` での直叩きが必要になっている。課題のスコープでは API 直叩きを減らす方針なので、実際に必要になった属性から埋める。

ドッグフーディングでの実例:

- DOGFOOD-18 を「完了・対応しない」で閉じるときに、完了理由を渡せず `baloma api -X PATCH` を使った
- DOGFOOD-6〜11 を DOGFOOD-5 の子課題にするときに、親課題を渡せず `baloma api -X PATCH` を使った

意図的に除外した記録は仕様書になく、cli-design.md の update の定義(create と同じ属性 + --status)の構造上、自然に漏れていたもの。

## やること

create / update に次のオプションを追加する。

- `--resolution <名前>`(update のみ): 完了理由。スペース共通の固定値(対応済み/対応しない/無効/重複/再現しない)なので、優先度と同じ「スペース共通・名前→ID 解決・キャッシュ」のパターンで resolver に解決を足す(/resolutions)。名前を外したときは既存の仕組みで有効な候補を列挙する
- `--parent <課題キー>`(create / update): 親課題。課題キーを受けて ID に解決して parentIssueId で渡す(課題キー→ID は get_issue で引ける)
- `--start-date <yyyy-MM-dd>` / `--due-date <yyyy-MM-dd>`(create / update): 開始日・期限日。書式検証のみで API へパススルー

あわせて docs/cli-design.md の課題操作の説明を更新する。

## 実装時に詰める

- 値のクリア方法(空文字指定でクリアするか。カスタム属性の `--field "環境="` と揃えるのが自然)
- `--resolution` を完了系以外の状態と同時指定した場合の扱い(API の挙動に従いエラーにしない想定だが、実機で確認して実測仕様に記録)
- `--parent` の循環・自己指定は API のエラーに任せる(事前検証はしない)

## スコープ外(必要になったら別課題で)

カテゴリー・マイルストーン・発生バージョン(プロジェクト単位の名前解決が必要)、予定時間・実績時間。現時点でドッグフーディングでの必要実例がないため見送る。実例が出たらこの課題を参照して起票する。

## 受け入れ条件

- 上記4オプションで、これまで `baloma api` が必要だった操作(完了理由付きで閉じる、子課題として起票する)が1コマンドで完結する
- 名前・書式の誤りに対するエラーが既存オプションと同じ品質(候補列挙・直し方の提示)で出る
- cargo fmt / clippy -D warnings / test がすべて通る
