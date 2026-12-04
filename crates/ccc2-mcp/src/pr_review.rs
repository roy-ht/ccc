//! 他の人の PR のレビュー用の Epic の道具（specs/ccc2/github-pr-review-others.md 5 章）。
//!
//! 道具は GitHub と話さない。ccc2 本体が取り込んだ PR の中身を返し、レビューの下書きを Task Board に置くだけ。
//! 送るのは、人間が画面（Diff の窓）で承認した後の ccc2 本体。

use crate::tools::{arg_i64, arg_str, e, opt_str, tool};
use ccc2_board::*;
use serde_json::{Value, json};
use std::path::Path;

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    vec![
        tool(
            "pr_review_info",
            "レビューする PR の中身: 番号・タイトル・説明・作者・base・先頭（取り込んだ head の sha）・差分の起点（merge-base）・変更のファイル（足した・消した行の数）・ほかの人のレビューと会話欄のコメント。差分は worktree で `git diff <起点>..HEAD` で読める。",
            json!({}),
            &[],
        ),
        tool(
            "pr_review_comment",
            "行ごとのコメントの下書きを足す・書き直す（id）・消す（id と delete=true）。行は PR の差分（起点..先頭）の中の行だけ（GitHub が受け付けないため）。直しの提案は ```suggestion のブロックで書く（line の行、start_line からなら start_line..line の行を置き換える内容）。送るのは人間が承認した後の ccc2。",
            json!({
                "path": s("ファイル（リポジトリの根からの相対パス）"),
                "line": int("行（side の側のファイルの行の番号）"),
                "body": s("コメントの本文（Markdown）"),
                "side": {"type": "string", "enum": ["RIGHT", "LEFT"], "description": "RIGHT（既定。変更後のファイルの行）/ LEFT（変更前のファイルの行。消した行への指摘）"},
                "start_line": int("複数行のときの最初の行（同じ側・line 以下）"),
                "id": int("書き直す・消すコメントの番号（pr_review_draft の #）"),
                "delete": {"type": "boolean", "description": "id のコメントを消す"},
            }),
            &[],
        ),
        tool(
            "pr_review_summary",
            "全体のコメント・判定の案・動作確認の結果を書く（省いたものは前のまま）。呼ぶと下書きは PR の今の先頭（head の sha）に対するものになる。先頭が進んだ後の見直しでは changes（前のバージョンからの変化）が要る。",
            json!({
                "body": s("全体のコメント（Markdown）"),
                "event": {"type": "string", "enum": ["approve", "request_changes", "comment"], "description": "判定の案（人間が画面で選び直せる）"},
                "verification": s("動作確認の結果（Markdown。確かめたこと・確かめられなかったことと理由を分けて書く）"),
                "changes": s("前のバージョンからの変化（先頭が進んで見直したとき。付け直した・消した・足したコメント、判定・動作確認の見直し）"),
            }),
            &[],
        ),
        tool(
            "pr_review_draft",
            "今のレビューの下書き: 状態・どの先頭に対するものか・バージョンの記録・行ごとのコメント・全体のコメント・判定の案・動作確認の結果・人間の直しの求め・送った結果。",
            json!({}),
            &[],
        ),
    ]
}

pub fn call(
    board: &Board,
    epic_id: i64,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    let author = format!("epic-{epic_id}");
    Some(match name {
        "pr_review_info" => target(board, epic_id).and_then(|t| info_text(board, &t)),
        "pr_review_comment" => {
            target(board, epic_id).and_then(|t| comment(board, &t, args, &author))
        }
        "pr_review_summary" => target(board, epic_id).and_then(|t| summary(board, &t, args)),
        "pr_review_draft" => target(board, epic_id).and_then(|t| draft_text(board, &t)),
        _ => return None,
    })
}

fn target(board: &Board, epic_id: i64) -> Result<PrReviewTarget, String> {
    let t = board
        .pr_review_target(epic_id)
        .map_err(e)?
        .ok_or("この Epic は他の人の PR のレビュー用の Epic ではないので使えません")?;
    if t.state != FetchState::Ready {
        return Err(format!(
            "PR #{} は{}です{}",
            t.number,
            t.state.label(),
            t.error
                .as_deref()
                .map(|e| format!("（{e}）"))
                .unwrap_or_default()
        ));
    }
    Ok(t)
}

/// git を動かす場所（Epic の worktree。無ければ Project のリポジトリ）。
fn git_dir(board: &Board, t: &PrReviewTarget) -> Result<std::path::PathBuf, String> {
    let ep = board.get_epic(t.epic_id).map_err(e)?;
    if let Some(w) = ep.workdir.as_deref().filter(|w| Path::new(w).is_dir()) {
        return Ok(w.into());
    }
    let p = board.get_project(t.project_id).map_err(e)?;
    Ok(crate::features::project_repo(&p)?.root)
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let o = ccc2_stack::local_git(dir)
        .args(args)
        .output()
        .map_err(|x| format!("git を起動できません: {x}"))?;
    if !o.status.success() {
        return Err(format!(
            "git {} が失敗しました: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn info_text(board: &Board, t: &PrReviewTarget) -> Result<String, String> {
    let d = &t.data;
    let dir = git_dir(board, t)?;
    let stat = git(
        &dir,
        &[
            "diff",
            "--numstat",
            "--no-renames",
            &d.merge_base,
            &d.head_sha,
        ],
    )?;
    let files: Vec<String> = stat
        .lines()
        .filter_map(|l| {
            let mut it = l.split('\t');
            let (a, r, p) = (it.next()?, it.next()?, it.next()?);
            Some(format!("- {p}（+{a} −{r}）"))
        })
        .collect();
    let list = |v: &Value, with_state: bool| -> String {
        let a = v.as_array().cloned().unwrap_or_default();
        if a.is_empty() {
            return "（なし）".into();
        }
        a.iter()
            .map(|x| {
                let body = x["body"].as_str().unwrap_or("").trim();
                let st = if with_state {
                    format!("［{}］", x["state"].as_str().unwrap_or(""))
                } else {
                    String::new()
                };
                format!(
                    "- {}{st}: {}",
                    x["author"].as_str().unwrap_or("?"),
                    if body.is_empty() {
                        "（本文なし）"
                    } else {
                        body
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(format!(
        "PR #{n}「{title}」（{repo}・作者 {author}{draft}）\n{url}\nbase: {base}（取り込んだ先頭 {bsha}）← head: {label}\n\
         先頭（head の sha）: {head}（{href}）\n差分の起点（merge-base）: {mb}\n差分: git diff {mb}..{head}\n\n\
         ## 説明\n{body}\n\n## 変更のファイル（{nf} 件）\n{files}\n\n## ほかの人のレビュー\n{reviews}\n\n## 会話欄のコメント\n{comments}",
        n = t.number,
        title = d.title,
        repo = d.repo,
        author = d.author,
        draft = if d.draft { "・draft" } else { "" },
        url = d.url,
        base = d.base_ref,
        bsha = short_rev(&d.base_sha),
        label = d.head_label,
        head = d.head_sha,
        href = ccc2_board::pr_review::pr_ref(t.number, "head"),
        mb = d.merge_base,
        body = if d.body.trim().is_empty() {
            "（なし）"
        } else {
            d.body.trim()
        },
        nf = files.len(),
        files = files.join("\n"),
        reviews = list(&d.reviews, true),
        comments = list(&d.comments, false),
    ))
}

/// 差分の中の行（ファイルの、変更前・変更後のそれぞれの行の番号）。
#[derive(Debug, Default, PartialEq)]
pub struct DiffLines {
    pub left: Vec<i64>,
    pub right: Vec<i64>,
    /// hunk の範囲の文（断るときに見せる）
    pub hunks: Vec<String>,
}

/// `git diff` の 1 ファイル分から、コメントを付けられる行を読む。
pub fn diff_lines(out: &str) -> DiffLines {
    let mut d = DiffLines::default();
    let (mut old, mut new) = (0i64, 0i64);
    let mut in_hunk = false;
    for l in out.lines() {
        if let Some(h) = l.strip_prefix("@@") {
            let mut it = h.split_whitespace();
            let a = it.next().unwrap_or("-0");
            let c = it.next().unwrap_or("+0");
            let start = |s: &str| {
                s[1..]
                    .split(',')
                    .next()
                    .and_then(|n| n.parse::<i64>().ok())
                    .unwrap_or(0)
            };
            let count = |s: &str| {
                s[1..]
                    .split(',')
                    .nth(1)
                    .and_then(|n| n.parse::<i64>().ok())
                    .unwrap_or(1)
            };
            old = start(a);
            new = start(c);
            d.hunks.push(format!(
                "変更前 {}-{}・変更後 {}-{}",
                old,
                old + count(a) - 1,
                new,
                new + count(c) - 1
            ));
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            continue;
        }
        match l.chars().next() {
            Some('+') => {
                d.right.push(new);
                new += 1;
            }
            Some('-') => {
                d.left.push(old);
                old += 1;
            }
            Some(' ') | None => {
                d.left.push(old);
                d.right.push(new);
                old += 1;
                new += 1;
            }
            Some('\\') => {}
            _ => in_hunk = false,
        }
    }
    d
}

fn comment(
    board: &Board,
    t: &PrReviewTarget,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let id = args["id"].as_i64();
    if args["delete"].as_bool().unwrap_or(false) {
        let id = id.ok_or("消すコメントの id を指定してください")?;
        board.delete_review_comment(t.epic_id, id).map_err(e)?;
        return Ok(format!("行のコメント #{id} を消しました。"));
    }
    let path = arg_str(args, "path")?
        .trim()
        .trim_start_matches("./")
        .to_string();
    let line = arg_i64(args, "line")?;
    let body = arg_str(args, "body")?;
    let side = Side::parse(opt_str(args, "side").unwrap_or("RIGHT"))
        .ok_or("side は RIGHT か LEFT です")?;
    let start_line = args["start_line"].as_i64();
    // 差分の中の行か確かめる（GitHub は差分の外の行へのコメントを断る）
    let dir = git_dir(board, t)?;
    let out = git(
        &dir,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "-U3",
            &t.data.merge_base,
            &t.data.head_sha,
            "--",
            &path,
        ],
    )?;
    if out.trim().is_empty() {
        return Err(format!(
            "{path} は PR の差分（{}..{}）にありません。pr_review_info の変更のファイルから選んでください",
            short_rev(&t.data.merge_base),
            short_rev(&t.data.head_sha)
        ));
    }
    let dl = diff_lines(&out);
    let valid = match side {
        Side::Right => &dl.right,
        Side::Left => &dl.left,
    };
    for l in std::iter::once(line).chain(start_line) {
        if !valid.contains(&l) {
            return Err(format!(
                "{path} の {} の {l} 行目は PR の差分の外です（GitHub が受け付けません）。差分の範囲: {}",
                if side == Side::Right {
                    "変更後（RIGHT）"
                } else {
                    "変更前（LEFT）"
                },
                dl.hunks.join(" / ")
            ));
        }
    }
    let c = NewReviewComment {
        rev: None,
        path,
        line,
        side,
        start_line,
        body: body.to_string(),
        author: author.to_string(),
    };
    let n = board.put_review_comment(t.epic_id, id, &c).map_err(e)?;
    Ok(format!(
        "行のコメント #{n}（{}）を{}。",
        ReviewComment {
            id: n,
            epic_id: t.epic_id,
            path: c.path,
            line,
            side,
            start_line,
            body: String::new(),
            author: String::new(),
            rev: 0,
        }
        .place(),
        if id.is_some() {
            "書き直しました"
        } else {
            "足しました"
        }
    ))
}

fn summary(board: &Board, t: &PrReviewTarget, args: &Value) -> Result<String, String> {
    let event = match opt_str(args, "event") {
        Some(s) => {
            Some(ReviewEvent::parse(s).ok_or("event は approve / request_changes / comment です")?)
        }
        None => None,
    };
    let d = board
        .set_review_summary(
            t.epic_id,
            args["body"].as_str(),
            event,
            args["verification"].as_str(),
            args["changes"].as_str(),
        )
        .map_err(e)?;
    let n = board.review_comments(t.epic_id).map_err(e)?.len();
    Ok(format!(
        "レビューの下書き（バージョン {}・先頭 {} に対するもの）を置きました: 判定の案 {}・行ごとのコメント {n} 件。人間が画面で確かめて承認すると ccc2 が送ります。",
        d.revisions.len(),
        short_rev(d.reviewed_sha.as_deref().unwrap_or("")),
        d.event.map(|e| e.label()).unwrap_or("（未定）"),
    ))
}

fn draft_text(board: &Board, t: &PrReviewTarget) -> Result<String, String> {
    let d = board.review_draft(t.epic_id).map_err(e)?;
    let cs = board.review_comments(t.epic_id).map_err(e)?;
    let head = &t.data.head_sha;
    let mut out = format!(
        "PR #{} のレビューの下書き: {}\nPR の今の先頭: {}\n下書きが見た先頭: {}{}\n判定の案: {}\n",
        t.number,
        d.state.label(),
        short_rev(head),
        d.reviewed_sha
            .as_deref()
            .map(short_rev)
            .unwrap_or("（まだ pr_review_summary を呼んでいません）".into()),
        if d.reviewed_sha.is_some() && d.is_stale(head) {
            "（先頭が進んだので見直し待ち）"
        } else {
            ""
        },
        d.event.map(|e| e.label()).unwrap_or("（未定）"),
    );
    if let Some(r) = &d.result {
        out.push_str(&format!("結果・知らせ: {r}\n"));
    }
    if !d.revisions.is_empty() {
        out.push_str("\n## バージョン\n");
        for r in &d.revisions {
            out.push_str(&format!(
                "- バージョン {}（{}）{}\n",
                r.n,
                short_rev(&r.sha),
                if r.changes.is_empty() {
                    String::new()
                } else {
                    format!(": {}", r.changes)
                }
            ));
        }
    }
    out.push_str(&format!("\n## 行ごとのコメント（{} 件）\n", cs.len()));
    for c in &cs {
        out.push_str(&format!(
            "- #{} {}（バージョン {}・{}）: {}\n",
            c.id,
            c.place(),
            c.rev,
            c.author,
            c.body.replace('\n', "\n  ")
        ));
    }
    out.push_str(&format!(
        "\n## 全体のコメント\n{}\n\n## 動作確認の結果\n{}",
        if d.body.is_empty() {
            "（なし）"
        } else {
            &d.body
        },
        if d.verification.is_empty() {
            "（なし）"
        } else {
            &d.verification
        }
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_inside_the_diff() {
        let out =
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -2,3 +2,4 @@ fn x\n a\n-b\n+B\n+C\n c\n";
        let d = diff_lines(out);
        assert_eq!(d.left, vec![2, 3, 4]);
        assert_eq!(d.right, vec![2, 3, 4, 5]);
        assert_eq!(d.hunks, vec!["変更前 2-4・変更後 2-5"]);
    }
}
