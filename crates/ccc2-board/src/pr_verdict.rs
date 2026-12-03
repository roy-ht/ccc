//! PR のレビューの判定（APPROVED / CHANGES_REQUESTED / COMMENTED / DISMISSED）のまとめ。
//!
//! ccc2 本体が `GET /pulls/{n}/reviews` で読み、`PrRead.reviews` に置いた JSON 配列から、
//! 人ごとの最新の判定と、前に読んだときから増えた・変わったレビューを出す。
//! 本文だけの承認（行のスレッドが無い LGTM）や、本文だけの変更の求めも見えるようにするためのもの。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// レビュー 1 つ（`PrRead.reviews` の 1 件）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrReview {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub author: String,
    /// APPROVED / CHANGES_REQUESTED / COMMENTED / DISMISSED / PENDING
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub submitted_at: String,
}

impl PrReview {
    /// 判定を変えるレビュー（COMMENTED は前の承認・変更の求めを消さない。GitHub と同じ）。
    pub fn is_decisive(&self) -> bool {
        matches!(
            self.state.as_str(),
            "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
        )
    }

    pub fn approved(&self) -> bool {
        self.state == "APPROVED"
    }

    pub fn changes_requested(&self) -> bool {
        self.state == "CHANGES_REQUESTED"
    }

    /// 判定の日本語の名前。
    pub fn label(&self) -> &str {
        state_label(&self.state)
    }

    /// 本文の要点（先頭の空でない行を `n` 文字まで。空なら空）。
    pub fn gist(&self, n: usize) -> String {
        let line = self
            .body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        crate::text::first_line(line, n)
    }

    /// 本文だけのコメントのレビュー（判定が COMMENTED で本文がある。行のコメントだけのものは除く）。
    pub fn is_body_comment(&self) -> bool {
        self.state == "COMMENTED" && !self.body.trim().is_empty()
    }

    /// 本文の言葉から見た、直す指摘かどうかの目安（会話欄のコメントと同じ見方）。
    pub fn hint(&self) -> crate::pr_comments::Hint {
        crate::pr_comments::hint_of(&self.author, &self.body)
    }

    /// 「alice 承認「LGTM」」の形（本文が空なら判定だけ）。本文だけのコメントには目安を添える。
    pub fn short(&self, n: usize) -> String {
        match self.gist(n) {
            g if g.is_empty() => format!("{} {}", self.author, self.label()),
            g if self.is_body_comment() => format!(
                "{} {}「{g}」（{}）",
                self.author,
                self.label(),
                self.hint().label()
            ),
            g => format!("{} {}「{g}」", self.author, self.label()),
        }
    }
}

/// 判定の日本語の名前。
pub fn state_label(state: &str) -> &str {
    match state {
        "APPROVED" => "承認",
        "CHANGES_REQUESTED" => "変更を求める",
        "COMMENTED" => "コメント",
        "DISMISSED" => "取り下げ",
        "PENDING" => "書きかけ",
        s => s,
    }
}

/// JSON 配列を読み、送った順（submitted_at → id）に並べる。書きかけ（PENDING）は除く。
pub fn parse_reviews(v: &Value) -> Vec<PrReview> {
    let mut list: Vec<PrReview> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| serde_json::from_value::<PrReview>(r.clone()).ok())
        .filter(|r| r.state != "PENDING" && !r.state.is_empty())
        .collect();
    list.sort_by(|a, b| {
        a.submitted_at
            .cmp(&b.submitted_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

/// 人ごとの最新の判定。承認・変更の求め・取り下げのうち最後のものを取り、どれも無い人はコメントの最後を取る。
/// 並びは判定の時刻の順。
pub fn latest_verdicts(v: &Value) -> Vec<PrReview> {
    let mut out: Vec<PrReview> = vec![];
    for r in parse_reviews(v) {
        match out.iter_mut().find(|o| o.author == r.author) {
            Some(o) => {
                if r.is_decisive() || !o.is_decisive() {
                    *o = r;
                }
            }
            None => out.push(r),
        }
    }
    out.sort_by(|a, b| {
        a.submitted_at
            .cmp(&b.submitted_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// 前に読んだときから増えた・判定が変わった（取り下げなど）レビュー。
/// 本文の無いコメント（行のコメントだけのレビュー。スレッドとして知らせる）は除く。
/// `prev` が無い（初めて読んだ）ときは、すべてが新しい。
pub fn new_reviews(prev: Option<&Value>, now: &Value) -> Vec<PrReview> {
    let before = prev.map(parse_reviews).unwrap_or_default();
    parse_reviews(now)
        .into_iter()
        .filter(|r| !before.iter().any(|b| b.id == r.id && b.state == r.state))
        .filter(|r| r.is_decisive() || !r.body.trim().is_empty())
        .collect()
}

/// 本文だけのコメントのレビュー（送った順）。人ごとの最新の判定には、前に承認・変更の求めをした人の
/// 後からのコメントが出ないので、これで件数と要点を出す。
pub fn body_comments(v: &Value) -> Vec<PrReview> {
    parse_reviews(v)
        .into_iter()
        .filter(PrReview::is_body_comment)
        .collect()
}

/// 書きかけ（PENDING）のレビュー。GitHub で「Submit review」を押すまで送られていない。
/// GitHub は書いた本人のトークンにだけ返すので、ccc2 が人間のトークンで読むと見える。
pub fn pending(v: &Value) -> Vec<PrReview> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| serde_json::from_value::<PrReview>(r.clone()).ok())
        .filter(|r| r.state == "PENDING")
        .collect()
}

/// 前に読んだときは承認（APPROVED）で、今は取り下げ（DISMISSED）になったレビュー。
/// push で古い承認を外す設定の PR では、push の後にこうなる（マージには再承認が要る）。
pub fn dismissed_approvals(prev: Option<&Value>, now: &Value) -> Vec<PrReview> {
    let before = prev.map(parse_reviews).unwrap_or_default();
    parse_reviews(now)
        .into_iter()
        .filter(|r| r.state == "DISMISSED" && before.iter().any(|b| b.id == r.id && b.approved()))
        .collect()
}

/// 判定の一覧を 1 行に（「alice 承認・bob 変更を求める」）。無ければ空。
pub fn verdicts_line(list: &[PrReview]) -> String {
    list.iter()
        .map(|r| format!("{} {}", r.author, r.label()))
        .collect::<Vec<_>>()
        .join("・")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // 例はすべて架空のもの
    fn rv(id: i64, author: &str, state: &str, body: &str, at: &str) -> Value {
        json!({"id": id, "author": author, "state": state, "body": body, "submitted_at": at})
    }

    #[test]
    fn latest_verdict_per_author_keeps_decisive_over_comment() {
        let v = json!([
            rv(
                1,
                "alice",
                "CHANGES_REQUESTED",
                "直してください",
                "2026-01-01T00:00:00Z"
            ),
            rv(2, "bob", "COMMENTED", "質問です", "2026-01-01T01:00:00Z"),
            rv(
                3,
                "alice",
                "COMMENTED",
                "まだ見ています",
                "2026-01-01T02:00:00Z"
            ),
            rv(4, "carol", "APPROVED", "", "2026-01-01T03:00:00Z"),
            rv(5, "dave", "PENDING", "", ""),
            rv(6, "carol", "COMMENTED", "細かい点", "2026-01-01T04:00:00Z"),
        ]);
        let l = latest_verdicts(&v);
        let s: Vec<(&str, &str)> = l
            .iter()
            .map(|r| (r.author.as_str(), r.state.as_str()))
            .collect();
        // alice はコメントの後も変更を求めたまま・carol は承認のまま・dave の書きかけは数えない
        assert_eq!(
            s,
            vec![
                ("alice", "CHANGES_REQUESTED"),
                ("bob", "COMMENTED"),
                ("carol", "APPROVED")
            ]
        );
        assert_eq!(
            verdicts_line(&l),
            "alice 変更を求める・bob コメント・carol 承認"
        );
    }

    #[test]
    fn body_comments_and_pending_are_picked_out() {
        let v = json!([
            rv(1, "alice", "APPROVED", "LGTM", "2026-01-01T00:00:00Z"),
            // 承認した人の後からの本文だけのコメント（人ごとの最新の判定には出ない）
            rv(
                2,
                "alice",
                "COMMENTED",
                "\nこの名前は変えてください",
                "2026-01-01T01:00:00Z"
            ),
            // 行のコメントだけのレビュー（本文が空）は除く
            rv(3, "bob", "COMMENTED", " ", "2026-01-01T02:00:00Z"),
            rv(4, "carol", "PENDING", "書きかけ", ""),
        ]);
        let b = body_comments(&v);
        assert_eq!(b.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2]);
        assert_eq!(
            b[0].short(60),
            "alice コメント「この名前は変えてください」（直す指摘らしい）"
        );
        assert_eq!(
            verdicts_line(&latest_verdicts(&v)),
            "alice 承認・bob コメント"
        );
        let p = pending(&v);
        assert_eq!(p.iter().map(|r| r.id).collect::<Vec<_>>(), vec![4]);
    }

    #[test]
    fn later_approval_replaces_change_request_and_dismissal_counts() {
        let v = json!([
            rv(1, "alice", "CHANGES_REQUESTED", "x", "2026-01-01T00:00:00Z"),
            rv(2, "alice", "APPROVED", "LGTM", "2026-01-02T00:00:00Z"),
            rv(3, "bob", "DISMISSED", "", "2026-01-01T00:00:00Z"),
        ]);
        let l = latest_verdicts(&v);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].author, "bob");
        assert_eq!(l[0].label(), "取り下げ");
        assert!(l[1].approved());
        assert_eq!(l[1].short(40), "alice 承認「LGTM」");
    }

    #[test]
    fn new_reviews_are_added_or_changed_ones() {
        let before = json!([
            rv(1, "alice", "APPROVED", "LGTM", "2026-01-01T00:00:00Z"),
            rv(2, "bob", "COMMENTED", "", "2026-01-01T00:00:00Z"),
        ]);
        let now = json!([
            rv(1, "alice", "DISMISSED", "LGTM", "2026-01-01T00:00:00Z"),
            rv(2, "bob", "COMMENTED", "", "2026-01-01T00:00:00Z"),
            rv(3, "bob", "COMMENTED", "", "2026-01-02T00:00:00Z"),
            rv(
                4,
                "carol",
                "CHANGES_REQUESTED",
                "\n  名前を変えてください\n詳しくは…",
                "2026-01-03T00:00:00Z"
            ),
        ]);
        let n = new_reviews(Some(&before), &now);
        let ids: Vec<i64> = n.iter().map(|r| r.id).collect();
        // 取り下げ（判定が変わった）と変更の求め。本文の無いコメント（行のコメントだけ）は除く
        assert_eq!(ids, vec![1, 4]);
        assert_eq!(n[1].gist(40), "名前を変えてください");
        // 初めて読んだときは、すべて新しい
        assert_eq!(new_reviews(None, &before).len(), 1);
        assert!(new_reviews(Some(&now), &now).is_empty());
        assert!(new_reviews(None, &Value::Null).is_empty());
    }

    #[test]
    fn dismissed_approvals_are_only_approved_then_dismissed() {
        let before = json!([
            rv(1, "alice", "APPROVED", "LGTM", "2026-01-01T00:00:00Z"),
            rv(2, "bob", "CHANGES_REQUESTED", "x", "2026-01-01T00:00:00Z"),
        ]);
        let now = json!([
            rv(1, "alice", "DISMISSED", "LGTM", "2026-01-01T00:00:00Z"),
            rv(2, "bob", "DISMISSED", "x", "2026-01-01T00:00:00Z"),
        ]);
        let d = dismissed_approvals(Some(&before), &now);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].author, "alice");
        // 初めて読んだとき・変わらないときは無い
        assert!(dismissed_approvals(None, &now).is_empty());
        assert!(dismissed_approvals(Some(&now), &now).is_empty());
    }
}
