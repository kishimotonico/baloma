//! 書き込んだあとに分かった問題と、送った値が応答に反映されたかの確認。
//! 反映の確認は、送った値と応答の値を出力の JSON と同じ形にしてから意味の上で比べる。

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{Clearable, Date, Hours, IssueKey};
use crate::error::BalomaError;
use crate::models::{IssueWithParent, User};
use crate::resolver::{CustomFieldDef, CustomFieldType, Member};

/// 書き込んだあとの問題。1つでもあれば、呼び出し側は already_written にする
#[derive(Debug, Default)]
pub(crate) struct WriteProblems {
    pub not_applied: Vec<NotApplied>,
    pub not_registered: Vec<String>,
    pub failures: Vec<WriteFailure>,
}

impl WriteProblems {
    pub(crate) fn is_empty(&self) -> bool {
        self.not_applied.is_empty() && self.not_registered.is_empty() && self.failures.is_empty()
    }
}

/// 応答に反映されていなかった指定。値は出力の JSON と同じ形
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NotApplied {
    pub kind: NotAppliedKind,
    pub field: String,
    pub requested: Value,
    pub actual: Value,
}

/// 反映されていなかった指定の種類。`field` は名前なので、同名のものと区別するのに使う
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotAppliedKind {
    /// 課題の項目
    Issue,
    CustomField,
    /// コメントの本文
    CommentText,
}

#[derive(Debug)]
pub(crate) enum WriteFailure {
    /// 親課題のキーを取得できなかった
    ParentKey(BalomaError),
    /// 更新で作られたコメントを取得できなかった
    ChangeComment(BalomaError),
    /// 更新の時刻と一致するコメントがなかった
    ChangeCommentNotFound,
    /// コメントへのお知らせの追加に失敗した
    Notify(BalomaError),
}

/// 課題の項目
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IssueField {
    Summary,
    Description,
    IssueType,
    Status,
    Priority,
    Resolution,
    Assignee,
    Parent,
    StartDate,
    DueDate,
    EstimatedHours,
    ActualHours,
    Category,
    Milestone,
    Versions,
    Custom(u64),
}

impl IssueField {
    fn name(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Description => "description",
            Self::IssueType => "issueType",
            Self::Status => "status",
            Self::Priority => "priority",
            Self::Resolution => "resolution",
            Self::Assignee => "assignee",
            Self::Parent => "parentIssueKey",
            Self::StartDate => "startDate",
            Self::DueDate => "dueDate",
            Self::EstimatedHours => "estimatedHours",
            Self::ActualHours => "actualHours",
            Self::Category => "category",
            Self::Milestone => "milestone",
            Self::Versions => "versions",
            Self::Custom(_) => "customFields",
        }
    }

    fn value(self, issue_with_parent: &IssueWithParent) -> Value {
        let IssueWithParent { issue, parent } = issue_with_parent;
        let named = |id: u64, name: &str| json!({"id": id, "name": name});
        match self {
            Self::Summary => json!(issue.summary),
            Self::Description => json!(issue.description),
            Self::IssueType => named(issue.issue_type.id, &issue.issue_type.name),
            Self::Status => named(issue.status.id, &issue.status.name),
            Self::Priority => named(issue.priority.id, &issue.priority.name),
            Self::Resolution => json!(issue.resolution.as_ref().map(|r| named(r.id, &r.name))),
            Self::Assignee => json!(issue.assignee.as_ref().map(user_value)),
            Self::Parent => json!(parent.as_ref().map(ToString::to_string)),
            Self::StartDate => json!(issue.start_date),
            Self::DueDate => json!(issue.due_date),
            Self::EstimatedHours => json!(issue.estimated_hours),
            Self::ActualHours => json!(issue.actual_hours),
            Self::Category => issue
                .category
                .iter()
                .map(|c| named(c.id, &c.name))
                .collect(),
            Self::Milestone => issue
                .milestone
                .iter()
                .map(|v| named(v.id, &v.name))
                .collect(),
            Self::Versions => issue
                .versions
                .iter()
                .map(|v| named(v.id, &v.name))
                .collect(),
            Self::Custom(id) => issue
                .custom_fields
                .iter()
                .find(|field| field.id == id)
                .map_or(Value::Null, |field| field.trimmed_value()),
        }
    }
}

/// 値の比べ方
#[derive(Debug, Clone, Copy)]
enum Compare {
    /// 文字列。改行は LF にそろえ、null と空文字は同じ
    Text,
    /// `{id, name}` やユーザーの ID
    Id,
    /// ID の集合。順序と重複は問わない
    IdSet,
    /// 日付の部分(先頭の yyyy-MM-dd)
    Date,
    /// 数値。応答の桁数に丸めて比べる
    Number,
}

/// 送った値と、応答での比べ方
#[derive(Debug, Clone)]
pub(super) struct Expected {
    field: IssueField,
    /// 出力での項目名。カスタム属性は属性名
    name: String,
    compare: Compare,
    requested: Value,
}

impl Expected {
    fn new(field: IssueField, compare: Compare, requested: Value) -> Self {
        Self {
            field,
            name: field.name().to_string(),
            compare,
            requested,
        }
    }

    pub(super) fn text(field: IssueField, value: &str) -> Self {
        Self::new(field, Compare::Text, json!(value))
    }

    /// `{id, name}` の項目。名前は解決に使った名前(完全一致なので応答の名前と同じ)
    pub(super) fn named(field: IssueField, value: Option<(u64, &str)>) -> Self {
        let requested = value.map_or(Value::Null, |(id, name)| json!({"id": id, "name": name}));
        Self::new(field, Compare::Id, requested)
    }

    /// 担当者。ユーザーの名前などは反映されなかったときだけ [`fill_requested_users`] で補う
    pub(super) fn assignee(id: Option<u64>) -> Self {
        let requested = id.map_or(
            Value::Null,
            |id| json!({"id": id, "userId": null, "uniqueId": null, "name": null}),
        );
        Self::new(IssueField::Assignee, Compare::Id, requested)
    }

    pub(super) fn parent(key: Option<&IssueKey>) -> Self {
        Self::new(
            IssueField::Parent,
            Compare::Text,
            json!(key.map(ToString::to_string)),
        )
    }

    /// 日付は API の読み出しと同じ `yyyy-MM-ddT00:00:00Z` の形にする
    pub(super) fn date(field: IssueField, value: &Clearable<Date>) -> Self {
        let requested = match value {
            Clearable::Clear => Value::Null,
            Clearable::Set(date) => json!(format!("{date}T00:00:00Z")),
        };
        Self::new(field, Compare::Date, requested)
    }

    pub(super) fn hours(field: IssueField, value: &Clearable<Hours>) -> Self {
        let requested = match value {
            Clearable::Clear => Value::Null,
            Clearable::Set(hours) => number(&hours.to_string()),
        };
        Self::new(field, Compare::Number, requested)
    }

    pub(super) fn list(field: IssueField, value: &Clearable<Vec<(u64, String)>>) -> Self {
        let requested = match value {
            Clearable::Clear => json!([]),
            Clearable::Set(items) => items
                .iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect(),
        };
        Self::new(field, Compare::IdSet, requested)
    }

    /// カスタム属性。`values` は API に送る値(リスト系は項目 ID)で、空文字1つはクリア
    pub(super) fn custom(definition: &CustomFieldDef, values: &[String]) -> Self {
        let field_type = definition.field_type();
        let clear = values.iter().all(String::is_empty);
        let item = |id: &String| {
            definition
                .items
                .iter()
                .find(|item| item.id.to_string() == *id)
                .map_or(
                    Value::Null,
                    |item| json!({"id": item.id, "name": item.name}),
                )
        };
        let (compare, requested) = match field_type {
            CustomFieldType::Numeric => (
                Compare::Number,
                if clear {
                    Value::Null
                } else {
                    number(&values[0])
                },
            ),
            CustomFieldType::Date => (
                Compare::Date,
                if clear { Value::Null } else { json!(values[0]) },
            ),
            CustomFieldType::SingleList | CustomFieldType::Radio => (
                Compare::Id,
                if clear { Value::Null } else { item(&values[0]) },
            ),
            CustomFieldType::MultipleList | CustomFieldType::Checkbox => (
                Compare::IdSet,
                if clear {
                    json!([])
                } else {
                    values.iter().map(item).collect()
                },
            ),
            CustomFieldType::Text | CustomFieldType::TextArea | CustomFieldType::Unknown(_) => (
                Compare::Text,
                if clear { Value::Null } else { json!(values[0]) },
            ),
        };
        Self {
            field: IssueField::Custom(definition.id),
            name: definition.name.clone(),
            compare,
            requested,
        }
    }

    fn check(&self, issue: &IssueWithParent) -> Option<NotApplied> {
        let actual = self.field.value(issue);
        let kind = match self.field {
            IssueField::Custom(_) => NotAppliedKind::CustomField,
            _ => NotAppliedKind::Issue,
        };
        (!same(self.compare, &self.requested, &actual)).then(|| NotApplied {
            kind,
            field: self.name.clone(),
            requested: self.requested.clone(),
            actual,
        })
    }
}

/// 送った値のうち、応答に反映されていないもの
pub(super) fn not_applied(expected: &[Expected], issue: &IssueWithParent) -> Vec<NotApplied> {
    expected.iter().filter_map(|e| e.check(issue)).collect()
}

/// コメントの本文などの文字列が反映されたか
pub(super) fn text_not_applied(
    field: &str,
    requested: &str,
    actual: Option<&str>,
) -> Option<NotApplied> {
    let requested = json!(requested);
    let actual = json!(actual);
    (!same(Compare::Text, &requested, &actual)).then(|| NotApplied {
        kind: NotAppliedKind::CommentText,
        field: field.to_string(),
        requested,
        actual,
    })
}

fn is_assignee(item: &NotApplied) -> bool {
    item.kind == NotAppliedKind::Issue && item.field == IssueField::Assignee.name()
}

/// ユーザーを指定した担当者が反映されなかったか
pub(super) fn has_requested_user(not_applied: &[NotApplied]) -> bool {
    not_applied
        .iter()
        .any(|item| is_assignee(item) && !item.requested.is_null())
}

/// 反映されなかった担当者の指定に、メンバーの一覧からユーザーの項目を補う
pub(super) fn fill_requested_users(not_applied: &mut [NotApplied], members: &[Member]) {
    for item in not_applied.iter_mut().filter(|item| is_assignee(item)) {
        let id = item.requested.get("id").and_then(Value::as_u64);
        if let Some(member) = members.iter().find(|m| Some(m.id) == id) {
            item.requested = json!({
                "id": member.id,
                "userId": member.user_id,
                "uniqueId": member.unique_id,
                "name": member.name,
            });
        }
    }
}

fn user_value(user: &User) -> Value {
    json!({
        "id": user.id,
        "userId": user.user_id,
        "uniqueId": user.nulab_account.as_ref().map(|a| &a.unique_id),
        "name": user.name,
    })
}

/// 数値の表記を JSON の数値にする。読めなければ文字列のまま
fn number(text: &str) -> Value {
    serde_json::from_str::<serde_json::Number>(text).map_or_else(|_| json!(text), Value::Number)
}

fn same(compare: Compare, requested: &Value, actual: &Value) -> bool {
    match compare {
        Compare::Text => text(requested) == text(actual),
        Compare::Id => id(requested) == id(actual),
        Compare::IdSet => id_set(requested) == id_set(actual),
        Compare::Date => date(requested) == date(actual),
        Compare::Number => same_number(requested, actual),
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.replace("\r\n", "\n"),
        other => other.to_string(),
    }
}

fn id(value: &Value) -> Option<u64> {
    value.get("id").and_then(Value::as_u64)
}

fn id_set(value: &Value) -> BTreeSet<u64> {
    match value {
        Value::Array(items) => items.iter().filter_map(id).collect(),
        other => id(other).into_iter().collect(),
    }
}

fn date(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(10).collect())
}

fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// 小数の桁数を応答に合わせて丸めてから比べる。Backlog が桁を丸めて保存しても反映済みとみなす
fn same_number(requested: &Value, actual: &Value) -> bool {
    match (as_number(requested), as_number(actual)) {
        (None, None) => true,
        (Some(requested), Some(actual)) => {
            let digits = actual
                .to_string()
                .split_once('.')
                .map_or(0, |(_, fraction)| fraction.len());
            let scale = 10f64.powi(i32::try_from(digits).unwrap_or(i32::MAX));
            (requested * scale).round() == (actual * scale).round()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Issue, NulabAccount};

    fn issue() -> IssueWithParent {
        let issue: Issue = serde_json::from_value(json!({
            "id": 1,
            "issueKey": "PROJ-1",
            "summary": "件名",
            "description": "1行目\r\n2行目",
            "issueType": {"id": 1, "name": "タスク"},
            "status": {"id": 2, "name": "処理中"},
            "priority": {"id": 3, "name": "中"},
            "assignee": {"id": 5, "userId": "sato", "name": "佐藤"},
            "category": [{"id": 7, "name": "画面"}, {"id": 6, "name": "サーバー"}],
            "startDate": null,
            "dueDate": "2026-09-30T00:00:00Z",
            "estimatedHours": 2.5,
            "customFields": [
                {"id": 11, "name": "環境", "value": {"id": 3, "name": "本番", "displayOrder": 0}},
                {"id": 12, "name": "見積", "value": 1.2},
                {"id": 13, "name": "メモ", "value": null},
            ],
            "createdUser": {"id": 1, "name": "admin"},
            "created": "2026-07-23T06:10:15Z",
            "updatedUser": {"id": 1, "name": "admin"},
            "updated": "2026-07-30T08:09:49Z",
        }))
        .unwrap();
        IssueWithParent {
            issue,
            parent: None,
        }
    }

    fn date_of(s: &str) -> Clearable<Date> {
        Clearable::Set(s.parse().unwrap())
    }

    fn hours_of(s: &str) -> Clearable<Hours> {
        Clearable::Set(s.parse().unwrap())
    }

    fn definition(type_id: u64) -> CustomFieldDef {
        let named = |id, name: &str| crate::resolver::Named {
            id,
            name: name.to_string(),
        };
        CustomFieldDef {
            id: match type_id {
                5 => 11,
                3 => 12,
                _ => 13,
            },
            type_id,
            name: "属性".to_string(),
            required: false,
            use_issue_type: false,
            applicable_issue_types: vec![],
            items: vec![named(3, "本番"), named(4, "検証")],
        }
    }

    #[test]
    fn matching_values_are_applied() {
        let expected = [
            Expected::text(IssueField::Summary, "件名"),
            Expected::text(IssueField::Description, "1行目\n2行目"),
            Expected::named(IssueField::Status, Some((2, "処理中"))),
            Expected::named(IssueField::Resolution, None),
            Expected::assignee(Some(5)),
            Expected::parent(None),
            Expected::date(IssueField::DueDate, &date_of("2026-09-30")),
            Expected::date(IssueField::StartDate, &Clearable::Clear),
            Expected::hours(IssueField::EstimatedHours, &hours_of("2.50")),
            Expected::hours(IssueField::ActualHours, &Clearable::Clear),
            Expected::list(
                IssueField::Category,
                &Clearable::Set(vec![(6, "サーバー".to_string()), (7, "画面".to_string())]),
            ),
            Expected::list(IssueField::Milestone, &Clearable::Clear),
            Expected::custom(&definition(5), &["3".to_string()]),
            Expected::custom(&definition(3), &["1.23".to_string()]),
            Expected::custom(&definition(1), &[String::new()]),
        ];
        assert_eq!(not_applied(&expected, &issue()), []);
    }

    #[test]
    fn differing_values_are_reported_in_output_shape() {
        let expected = [
            Expected::named(IssueField::Status, Some((1, "未対応"))),
            Expected::date(IssueField::StartDate, &date_of("2026-08-01")),
            Expected::hours(IssueField::EstimatedHours, &Clearable::Clear),
            Expected::assignee(None),
            Expected::custom(&definition(5), &["4".to_string()]),
        ];
        assert_eq!(
            not_applied(&expected, &issue()),
            [
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "status".to_string(),
                    requested: json!({"id": 1, "name": "未対応"}),
                    actual: json!({"id": 2, "name": "処理中"}),
                },
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "startDate".to_string(),
                    requested: json!("2026-08-01T00:00:00Z"),
                    actual: json!(null),
                },
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "estimatedHours".to_string(),
                    requested: json!(null),
                    actual: json!(2.5),
                },
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "assignee".to_string(),
                    requested: json!(null),
                    actual: json!({"id": 5, "userId": "sato", "uniqueId": null, "name": "佐藤"}),
                },
                NotApplied {
                    kind: NotAppliedKind::CustomField,
                    field: "属性".to_string(),
                    requested: json!({"id": 4, "name": "検証"}),
                    actual: json!({"id": 3, "name": "本番"}),
                },
            ]
        );
    }

    #[test]
    fn requested_assignee_is_filled_from_members() {
        let mut items = not_applied(&[Expected::assignee(Some(9))], &issue());
        let members = [Member {
            id: 9,
            user_id: None,
            name: "山田".to_string(),
            unique_id: Some("yamada".to_string()),
        }];
        fill_requested_users(&mut items, &members);
        assert_eq!(
            items[0].requested,
            json!({"id": 9, "userId": null, "uniqueId": "yamada", "name": "山田"})
        );
    }

    #[test]
    fn user_value_flattens_unique_id() {
        let user = User {
            id: 1,
            user_id: None,
            name: "山田".to_string(),
            nulab_account: Some(NulabAccount {
                unique_id: "yamada".to_string(),
            }),
        };
        assert_eq!(user_value(&user)["uniqueId"], "yamada");
    }

    #[test]
    fn comment_text_ignores_line_ending_differences() {
        assert_eq!(text_not_applied("content", "a\r\nb", Some("a\nb")), None);
        assert_eq!(
            text_not_applied("content", "a", None),
            Some(NotApplied {
                kind: NotAppliedKind::CommentText,
                field: "content".to_string(),
                requested: json!("a"),
                actual: json!(null),
            })
        );
    }
}
