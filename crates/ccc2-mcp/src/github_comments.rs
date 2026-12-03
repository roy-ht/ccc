//! Main session の道具 pr_comments: PR の会話欄のコメント・レビューの本文・行のスレッドを本文ごと読む。
//!
//! ccc2 が最後に読んだ結果（Task Board の記録）を返すだけで、GitHub には問い合わせない（pr_status と同じ）。
//! 知らせた後（既読）のものも含めて返す。長い本文は 1 件ごとに切り、全体が長すぎるときは後ろを要点だけにする。
//! 切ったものは `item=<印>`（c<id>・r<id>・t<番号>）で 1 件だけ全文を読める。

use crate::github::ago;
use crate::tools::{e, opt_str};
use ccc2_board::pr_comments::{self, Hint};
use ccc2_board::pr_verdict::{self, PrReview};
use ccc2_board::*;
use serde_json::Value;

/// 一覧で 1 件（スレッドはコメント 1 つ）ごとに出す本文の上限（文字数）。
pub const BODY_LIMIT: usize = 2000;
/// 一覧の全体の上限（文字数）。超えた後のものは 1 行の要点だけにする。
pub const TOTAL_LIMIT: usize = 30000;

/// 書いた人の印（bot・新しい / 既読）。
fn marks(author: &str, new: bool, extra: &[String]) -> String {
    let mut v: Vec<String> = extra.to_vec();
    if author.ends_with("[bot]") {
        v.push("bot".into());
    }
    v.push(if new { "新しい" } else { "既読" }.into());
    v.join("・")
}

/// 本文を一覧の形に（空行を詰めず、行頭を字下げ。上限を超えたら切って全文の読み方を添える）。
fn body_text(body: &str, limit: Option<usize>, item: &str) -> String {
    let body = body.trim_end();
    if body.trim().is_empty() {
        return "  （本文なし）\n".into();
    }
    let n = body.chars().count();
    let (shown, cut) = match limit {
        Some(l) if n > l => (body.chars().take(l).collect::<String>(), n - l),
        _ => (body.to_string(), 0),
    };
    let mut out = String::new();
    for line in shown.lines() {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    if cut > 0 {
        out.push_str(&format!(
            "  …（残り {cut} 文字。全文は item={item} で読めます）\n"
        ));
    }
    out
}

/// 一覧の 1 件（見出しと本文）。
struct Entry {
    item: String,
    head: String,
    /// 本文（書いた人ごと。スレッドは複数）: (前置き, 本文)
    bodies: Vec<(String, String)>,
    /// 要点だけにするときの 1 行
    gist: String,
    /// 全文で読むときだけ足すもの（スレッドの差分の断片）
    extra_full: String,
}

impl Entry {
    fn render(&self, limit: Option<usize>) -> String {
        let mut out = format!("\n### {} {}\n", self.item, self.head);
        for (pre, body) in &self.bodies {
            if !pre.is_empty() {
                out.push_str(&format!("- {pre}\n"));
            }
            out.push_str(&body_text(body, limit, &self.item));
        }
        if limit.is_none() {
            out.push_str(&self.extra_full);
        }
        out
    }

    fn render_gist(&self) -> String {
        format!(
            "\n### {} {}\n  要点: {}（長くなったので要点だけ。全文は item={} で読めます）\n",
            self.item, self.head, self.gist, self.item
        )
    }
}

fn review_entries(r: &PrRead) -> Vec<Entry> {
    pr_verdict::parse_reviews(&r.reviews)
        .into_iter()
        // 本文の無いコメント（行のコメントだけのレビュー）はスレッドで読む
        .filter(|v| v.is_decisive() || !v.body.trim().is_empty())
        .map(|v| review_entry(r, &v))
        .collect()
}

fn review_entry(r: &PrRead, v: &PrReview) -> Entry {
    let mut extra = vec![v.label().to_string()];
    if v.is_body_comment() && v.hint() != Hint::Bot {
        extra.push(v.hint().label().into());
    }
    Entry {
        item: format!("r{}", v.id),
        head: format!(
            "{} [{}]（{}）",
            v.author,
            marks(&v.author, v.id > r.reviews_seen, &extra),
            v.submitted_at
        ),
        bodies: vec![(String::new(), v.body.clone())],
        gist: v.gist(80),
        extra_full: String::new(),
    }
}

fn comment_entries(r: &PrRead, drafts: &[PrDraft]) -> Vec<Entry> {
    pr_comments::parse(&r.comments, &pr_comments::sent_bodies(drafts))
        .into_iter()
        .map(|c| {
            let mut extra = vec![];
            if c.own {
                extra.push("ccc2 が送った".to_string());
            } else if c.hint() != Hint::Bot {
                extra.push(c.hint().label().into());
            }
            Entry {
                item: format!("c{}", c.id),
                head: format!(
                    "{} [{}]（{}）",
                    c.author,
                    marks(&c.author, !c.own && c.id > r.comments_seen, &extra),
                    c.created_at
                ),
                gist: c.gist(80),
                bodies: vec![(String::new(), c.body)],
                extra_full: String::new(),
            }
        })
        .collect()
}

fn thread_entry(t: &PrThread) -> Entry {
    let comments: Vec<&Value> = t.comments.as_array().into_iter().flatten().collect();
    let bodies = comments
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let author = c["author"].as_str().unwrap_or("");
            (
                format!(
                    "{} [{}]（{}）",
                    author,
                    // 知らせた時点のコメントの数より後のものが新しい（解決済みのスレッドは知らせない）
                    marks(author, !t.resolved && i as i64 >= t.notified, &[]),
                    c["created_at"].as_str().unwrap_or("")
                ),
                c["body"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let first = comments
        .first()
        .map(|c| {
            format!(
                "{}: {}",
                c["author"].as_str().unwrap_or(""),
                ccc2_board::text::gist(c["body"].as_str().unwrap_or(""), 80)
            )
        })
        .unwrap_or_default();
    Entry {
        item: format!("t{}", t.id),
        head: format!(
            "{}:{}{}{}（コメント {} 件）",
            t.path,
            t.line.map(|l| l.to_string()).unwrap_or("-".into()),
            if t.outdated {
                "（古くなった）"
            } else {
                ""
            },
            if t.resolved {
                "（解決済み）"
            } else {
                "（未解決）"
            },
            comments.len()
        ),
        bodies,
        gist: first,
        extra_full: if t.diff_hunk.is_empty() {
            String::new()
        } else {
            format!("```diff\n{}\n```\n", t.diff_hunk)
        },
    }
}

/// pr_comments の本体。`kind`: all（既定）/ comments / reviews / threads。`item`: 1 件だけ全文で。
pub fn text(board: &Board, f: &Feature, args: &Value) -> Result<String, String> {
    let Some(r) = board.pr_read(f.id).map_err(e)? else {
        return Ok(format!(
            "{} の PR はまだ読んでいません（pr_refresh で読み直しを頼めます）",
            f.name
        ));
    };
    let drafts = board.list_pr_drafts(f.id).map_err(e)?;
    let threads = board.pr_threads(f.id).map_err(e)?;
    let head = format!(
        "{} の PR #{} {}（最後に読んだ {}。ccc2 が最後に読んだ結果で、GitHub には問い合わせていません）\n",
        f.name,
        r.number,
        r.title,
        ago(r.read_at)
    );
    if let Some(item) = opt_str(args, "item") {
        let item = item.trim().trim_start_matches('#');
        let entry = match item.split_at_checked(1) {
            Some(("c", id)) => id.parse::<i64>().ok().and_then(|id| {
                comment_entries(&r, &drafts)
                    .into_iter()
                    .find(|x| x.item == format!("c{id}"))
            }),
            Some(("r", id)) => id.parse::<i64>().ok().and_then(|id| {
                pr_verdict::parse_reviews(&r.reviews)
                    .into_iter()
                    .find(|v| v.id == id)
                    .map(|v| review_entry(&r, &v))
            }),
            Some(("t", id)) => id
                .parse::<i64>()
                .ok()
                .and_then(|id| threads.iter().find(|t| t.id == id).map(thread_entry)),
            _ => {
                return Err(format!(
                    "item は c<番号>（会話欄のコメント）・r<番号>（レビュー）・t<番号>（スレッド）の形で書きます（{item}）"
                ));
            }
        };
        return match entry {
            Some(x) => Ok(format!("{head}{}", x.render(None))),
            None => Err(format!(
                "{item} は {} の PR の記録にありません（pr_comments の一覧の印を使います）",
                f.name
            )),
        };
    }
    let kind = opt_str(args, "kind").unwrap_or("all");
    if !["all", "comments", "reviews", "threads"].contains(&kind) {
        return Err(format!(
            "kind は all・comments・reviews・threads のどれかです（{kind}）"
        ));
    }
    let want = |k: &str| kind == "all" || kind == k;
    // (見出し, 見出しの後の注意, 件)
    let mut sections: Vec<(&str, String, Vec<Entry>)> = vec![];
    if want("reviews") {
        let p = pr_verdict::pending(&r.reviews);
        let note = if p.is_empty() {
            String::new()
        } else {
            let who: Vec<&str> = p.iter().map(|v| v.author.as_str()).collect();
            format!(
                "- ⚠ 送っていない書きかけのレビュー {} 件（{}）。GitHub で送られるまで本文は出しません\n",
                p.len(),
                who.join("・")
            )
        };
        sections.push((
            "レビュー（送った順。判定と本文。本文の無いコメントのレビューは行のスレッドで読む）",
            note,
            review_entries(&r),
        ));
    }
    if want("comments") {
        sections.push((
            "会話欄のコメント（送った順）",
            String::new(),
            comment_entries(&r, &drafts),
        ));
    }
    if want("threads") {
        sections.push((
            "行のスレッド（解決済みも含む。差分の断片は item=t<番号> で）",
            String::new(),
            threads.iter().map(thread_entry).collect(),
        ));
    }
    let mut out = format!(
        "{head}1 件（スレッドはコメント 1 つ）ごとに本文を {BODY_LIMIT} 文字まで出します。全体が {TOTAL_LIMIT} 文字を超えたら後ろは要点だけです。全文は item=<印>（c…・r…・t…）で読めます。\n"
    );
    let mut gisted = 0;
    for (title, note, entries) in &sections {
        out.push_str(&format!("\n## {title}: {} 件\n{note}", entries.len()));
        if entries.is_empty() {
            out.push_str("- まだ無し\n");
        }
        for x in entries {
            let full = x.render(Some(BODY_LIMIT));
            if out.chars().count() + full.chars().count() <= TOTAL_LIMIT {
                out.push_str(&full);
            } else {
                gisted += 1;
                out.push_str(&x.render_gist());
            }
        }
    }
    if gisted > 0 {
        out.push_str(&format!(
            "\n（長くなったので {gisted} 件は要点だけにしました。kind で種類を絞るか、item=<印> で 1 件ずつ読みます）\n"
        ));
    }
    Ok(out)
}
