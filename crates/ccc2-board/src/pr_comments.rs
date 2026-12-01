//! PR の会話欄の普通のコメント（GitHub の issue comments）の見分け: ccc2 が送ったものを除き、
//! 知らせた位置（`PrRead::comments_seen`）より新しいものを「新しい」とする。直す指摘かどうかの目安も付ける。

use crate::github::{DraftKind, DraftState, PrDraft, PrRead};
use serde_json::Value;

/// 会話欄のコメント 1 件（読んだ記録から）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrComment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
    /// ccc2 が送った（人間が承認したコメントの下書きと本文が同じ）
    pub own: bool,
}

impl PrComment {
    /// 本文の最初の空でない行を `n` 文字まで。
    pub fn gist(&self, n: usize) -> String {
        let line = self
            .body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        crate::text::first_line(line, n)
    }

    /// 直す指摘かどうかの目安（言葉で見るだけの目安。決めるのは人間か Epic Agent）。
    pub fn hint(&self) -> Hint {
        if self.author.ends_with("[bot]") {
            return Hint::Bot;
        }
        let low = self.body.to_lowercase();
        const FIX: &[&str] = &[
            "直して",
            "直す",
            "修正",
            "してください",
            "して下さい",
            "ください",
            "べき",
            "変えて",
            "間違",
            "バグ",
            "不具合",
            "抜けて",
            "漏れ",
            "please",
            "fix",
            "should",
            "must",
            "typo",
            "bug",
            "nit:",
            "change ",
            "rename",
            "remove",
            "instead",
        ];
        if FIX.iter().any(|k| low.contains(k)) {
            return Hint::Fix;
        }
        if low.contains('?')
            || low.contains('？')
            || low.contains("ですか")
            || low.contains("ますか")
        {
            return Hint::Question;
        }
        Hint::Other
    }
}

/// 直す指摘かどうかの目安。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// 直す指摘らしい
    Fix,
    /// 質問らしい（返事が要りそう）
    Question,
    /// bot のコメント
    Bot,
    /// 感想・連絡など
    Other,
}

impl Hint {
    pub fn label(self) -> &'static str {
        match self {
            Hint::Fix => "直す指摘らしい",
            Hint::Question => "質問らしい（返事が要りそう）",
            Hint::Bot => "bot（直す指摘ではなさそう）",
            Hint::Other => "感想・連絡など（直す指摘ではなさそう）",
        }
    }
}

/// ccc2 が送ったコメントの本文（承認して送った会話欄の下書き）。
pub fn sent_bodies(drafts: &[PrDraft]) -> Vec<String> {
    drafts
        .iter()
        .filter(|d| d.kind == DraftKind::Comment && d.state == DraftState::Sent)
        .map(|d| d.body.trim().to_string())
        .collect()
}

/// 読んだ記録の会話欄のコメント（送った順）。
pub fn parse(comments: &Value, sent: &[String]) -> Vec<PrComment> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    comments
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let body = s(&c["body"]);
            PrComment {
                id: c["id"].as_i64().unwrap_or(0),
                author: s(&c["author"]),
                own: sent.iter().any(|b| !b.is_empty() && *b == body.trim()),
                body,
                created_at: s(&c["created_at"]),
            }
        })
        .collect()
}

/// 件数と新しいコメント（ccc2 が送ったものを除く・知らせた位置より後）。
pub fn summary(r: &PrRead, drafts: &[PrDraft]) -> (usize, Vec<PrComment>) {
    let all = parse(&r.comments, &sent_bodies(drafts));
    let total = all.iter().filter(|c| !c.own).count();
    let new = all
        .into_iter()
        .filter(|c| !c.own && c.id > r.comments_seen)
        .collect();
    (total, new)
}

/// 知らせの文（「alice「…」（直す指摘らしい）」を並べる）。
pub fn new_text(new: &[PrComment]) -> String {
    if new.is_empty() {
        return String::new();
    }
    let v: Vec<String> = new
        .iter()
        .take(10)
        .map(|c| format!("{}「{}」（{}）", c.author, c.gist(60), c.hint().label()))
        .collect();
    let more = if new.len() > 10 {
        format!(" ほか {} 件", new.len() - 10)
    } else {
        String::new()
    };
    format!(
        "会話欄の新しいコメント {} 件: {}{more}。",
        new.len(),
        v.join("・")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_comments_skip_own_and_seen_and_get_hints() {
        // 架空のコメント
        let r = PrRead {
            comments: json!([
                {"id": 10, "author": "alice", "body": "LGTM です", "created_at": "t1"},
                {"id": 11, "author": "bob", "body": "この関数名を変えてください", "created_at": "t2"},
                {"id": 12, "author": "me", "body": "直しました（abc1234）", "created_at": "t3"},
                {"id": 13, "author": "carol", "body": "これは意図した動きですか？", "created_at": "t4"},
                {"id": 14, "author": "ci[bot]", "body": "Please fix the build", "created_at": "t5"},
            ]),
            comments_seen: 10,
            ..Default::default()
        };
        let drafts = vec![PrDraft {
            kind: DraftKind::Comment,
            state: DraftState::Sent,
            body: "直しました（abc1234）\n".into(),
            ..test_draft()
        }];
        let (total, new) = summary(&r, &drafts);
        assert_eq!(total, 4);
        let ids: Vec<i64> = new.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![11, 13, 14]);
        assert_eq!(new[0].hint(), Hint::Fix);
        assert_eq!(new[1].hint(), Hint::Question);
        assert_eq!(new[2].hint(), Hint::Bot);
        let t = new_text(&new);
        assert!(
            t.contains("会話欄の新しいコメント 3 件")
                && t.contains("bob「この関数名を変えてください」（直す指摘らしい）"),
            "{t}"
        );
    }

    fn test_draft() -> PrDraft {
        PrDraft {
            id: 1,
            feature_id: 1,
            epic_id: None,
            kind: DraftKind::Reply,
            thread_id: None,
            title: String::new(),
            body: String::new(),
            resolve: false,
            base: None,
            draft_pr: false,
            state: DraftState::Draft,
            result: None,
            author: String::new(),
            created_at: 0,
            updated_at: 0,
        }
    }
}
