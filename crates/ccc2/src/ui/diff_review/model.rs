//! Diff のレビューの、画面と関係ない処理（git で Diff を作り、行に分けて読む）。

use crate::ui::highlight::{Highlighter, Lang, Spans};
use std::path::Path;

/// 1 ファイルで見せる行の上限（大きな生成物で固まらないように）。
const MAX_LINES: usize = 6000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// `@@ -1,3 +1,4 @@` の行
    Hunk,
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 変更前の行番号（足した行には無い）
    pub old: Option<i64>,
    /// 変更後の行番号（消した行には無い）
    pub new: Option<i64>,
    pub text: String,
}

impl DiffLine {
    /// コメントを付ける行（変更後の行があればそれ、消した行なら変更前の行）。
    pub(super) fn anchor(&self) -> Option<(i64, bool)> {
        match self.kind {
            LineKind::Hunk => None,
            LineKind::Del => self.old.map(|n| (n, true)),
            _ => self.new.map(|n| (n, false)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileDiff {
    /// 作業ディレクトリからの相対パス
    pub path: String,
    pub lines: Vec<DiffLine>,
    /// 変更が無い・バイナリ・読めないなどの説明
    pub note: Option<String>,
    pub(super) spans: Vec<Spans>,
}

impl FileDiff {
    pub(super) fn counts(&self) -> (usize, usize) {
        let a = self
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Add)
            .count();
        let d = self
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Del)
            .count();
        (a, d)
    }
}

/// `git diff` の出力（1 ファイル分）を行に分ける。
pub fn parse_unified(out: &str) -> Vec<DiffLine> {
    let mut v = vec![];
    let (mut old, mut new) = (0i64, 0i64);
    let mut in_hunk = false;
    for l in out.lines() {
        if let Some(h) = l.strip_prefix("@@") {
            // @@ -a,b +c,d @@ 見出し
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
            old = start(a);
            new = start(c);
            in_hunk = true;
            v.push(DiffLine {
                kind: LineKind::Hunk,
                old: None,
                new: None,
                text: l.to_string(),
            });
            continue;
        }
        if !in_hunk {
            continue;
        }
        let (kind, text) = match l.chars().next() {
            Some('+') => (LineKind::Add, &l[1..]),
            Some('-') => (LineKind::Del, &l[1..]),
            Some(' ') => (LineKind::Context, &l[1..]),
            Some('\\') => continue, // \ No newline at end of file
            None => (LineKind::Context, ""),
            _ => {
                // 次のファイルの見出し（diff --git …）など
                in_hunk = false;
                continue;
            }
        };
        let (o, n) = match kind {
            LineKind::Add => {
                new += 1;
                (None, Some(new - 1))
            }
            LineKind::Del => {
                old += 1;
                (Some(old - 1), None)
            }
            _ => {
                old += 1;
                new += 1;
                (Some(old - 1), Some(new - 1))
            }
        };
        v.push(DiffLine {
            kind,
            old: o,
            new: n,
            text: text.replace('\t', "    "),
        });
    }
    v
}

/// ccc2 が走らせるほかの git と同じく `ccc2_stack::local_git` を通す（設定の PATH を使い、資格情報を尋ねない）。
fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    ccc2_stack::local_git(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git を起動できません: {e}"))
}

/// 1 ファイルの Diff を作る。`head` が無ければ作業ディレクトリの今の中身と比べる
/// （まだ git に入れていない新しいファイルは、すべて足した行として見せる）。
pub fn load_file(dir: &Path, base: &str, head: Option<&str>, rel: &str) -> FileDiff {
    let mut f = FileDiff {
        path: rel.to_string(),
        ..Default::default()
    };
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-renames",
        "-U3",
        "--end-of-options",
        base,
    ];
    if let Some(h) = head {
        args.push(h);
    }
    args.extend(["--", rel]);
    match git(dir, &args) {
        Ok(o) if o.status.success() => {
            let out = String::from_utf8_lossy(&o.stdout);
            if out.contains("\nBinary files ") || out.starts_with("Binary files ") {
                f.note = Some("バイナリのファイルです（中身の Diff は出しません）".into());
            } else {
                f.lines = parse_unified(&out);
            }
        }
        Ok(o) => {
            f.note = Some(format!(
                "Diff を作れませんでした: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ))
        }
        Err(e) => f.note = Some(e),
    }
    // まだ git に入れていない新しいファイル
    if f.lines.is_empty() && f.note.is_none() && head.is_none() {
        let tracked =
            git(dir, &["ls-files", "--error-unmatch", "--", rel]).is_ok_and(|o| o.status.success());
        let p = dir.join(rel);
        if !tracked && p.is_file() {
            match std::fs::read(&p).map(String::from_utf8) {
                Ok(Ok(s)) => {
                    let n = s.lines().count();
                    f.lines.push(DiffLine {
                        kind: LineKind::Hunk,
                        old: None,
                        new: None,
                        text: format!(
                            "@@ -0,0 +1,{n} @@ 新しいファイル（まだ git に追加していません）"
                        ),
                    });
                    f.lines.extend(s.lines().enumerate().map(|(i, l)| DiffLine {
                        kind: LineKind::Add,
                        old: None,
                        new: Some(i as i64 + 1),
                        text: l.replace('\t', "    "),
                    }));
                }
                _ => f.note = Some("テキストではない新しいファイルです".into()),
            }
        }
    }
    if f.lines.is_empty() && f.note.is_none() {
        f.note = Some("この範囲では変更はありません".into());
    }
    if f.lines.len() > MAX_LINES {
        f.lines.truncate(MAX_LINES);
        f.note = Some(format!("長いため先頭 {MAX_LINES} 行だけを出しています"));
    }
    let mut h = Highlighter::new(Lang::for_path(Path::new(rel)));
    f.spans = f
        .lines
        .iter()
        .map(|l| {
            if l.kind == LineKind::Hunk {
                vec![(l.text.len(), None)]
            } else {
                h.line(&l.text)
            }
        })
        .collect();
    f
}
