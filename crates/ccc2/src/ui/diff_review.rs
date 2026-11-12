//! Diff のレビュー: Epic Agent が review_request（kind=diff）で頼んだ変更を、別ウィンドウで見て返す。
//!
//! - 左にファイルの一覧、右に Diff（基準のコミットと、先のコミットか作業ディレクトリの今の中身）
//! - 行の番号のところを押すと、その行にコメントを付けられる（GitHub の PR のレビューのように）
//! - 下で全体のコメントを書き、「承認する」か「修正を求める」で返す。結果は Task Board の
//!   レビュー依頼（reviews）に残り、Epic Agent に届く（ccc2-board の resolve_review_with_lines）
//!
//! Diff は git で作る（`git diff <base> [<head>] -- <file>`）。基準・先の名前は Task Board で確かめてある。

use super::highlight::{Highlighter, Lang, Spans};
use super::markdown::Rich;
use super::selectable::{CopySelection, SelectAllText, Selection};
use super::text_input::{Submitted, TextInput};
use super::{short_path, theme, workspace};
use ccc2_board::{LineComment, Review, ReviewState, short_rev};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity, FocusHandle, Focusable,
    FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollHandle,
    SharedString, Subscription, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// 1 ファイルで見せる行の上限（大きな生成物で固まらないように）。
const MAX_LINES: usize = 6000;

/// Diff の窓を開くのに要るもの。
pub struct Target {
    pub review: Review,
    /// アカウントの id（結果を返すときに、そのアカウントの画面を通す）
    pub account: String,
    /// Epic の作業ディレクトリ（worktree）
    pub workdir: String,
    /// 見出しに出す Task の説明
    pub task: String,
}

pub fn open(t: Target, color: u32, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1240.), px(860.)), cx);
    let title = format!("Diff のレビュー #{} — {}", t.review.id, t.task);
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| cx.new(|cx| DiffReview::new(t, color, cx)),
    );
}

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
    fn anchor(&self) -> Option<(i64, bool)> {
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
    spans: Vec<Spans>,
}

impl FileDiff {
    fn counts(&self) -> (usize, usize) {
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

fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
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
                            "@@ -0,0 +1,{n} @@ 新しいファイル（まだ git に入れていません）"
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
        f.note = Some("基準からの変更はありません".into());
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

pub struct DiffReview {
    target: Target,
    color: u32,
    files: Vec<FileDiff>,
    /// 付けた行ごとのコメント
    comments: Vec<LineComment>,
    /// コメントを書いている行（ファイルと行の位置）
    editing: Option<(usize, usize)>,
    line_input: Entity<TextInput>,
    overall: Entity<TextInput>,
    sel: Selection,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// 返した結果（返した後はボタンを出さない）
    done: Option<String>,
    flash: Option<(Instant, String)>,
    _subs: Vec<Subscription>,
}

impl DiffReview {
    fn new(target: Target, color: u32, cx: &mut Context<Self>) -> Self {
        let line_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "この行へのコメント（Shift+Enter で付ける・Enter で改行）",
            )
            .multiline()
        });
        let overall = cx.new(|cx| {
            TextInput::new(
                cx,
                "全体のコメント（任意。修正を求めるときは、これか行のコメントが要ります）",
            )
            .multiline()
        });
        let subs = vec![
            cx.subscribe(&line_input, |this, _, ev: &Submitted, cx| {
                this.add_comment(ev.0.clone(), cx)
            }),
            // 全体のコメントは Shift+Enter で送らない（ボタンで判断を選ぶ）。消えた文字は戻す
            cx.subscribe(&overall, |this, _, ev: &Submitted, cx| {
                let t = ev.0.clone();
                this.overall.update(cx, |i, cx| i.set_text(&t, cx));
            }),
        ];
        let mut v = DiffReview {
            files: vec![],
            color,
            comments: target.review.line_comments.clone(),
            editing: None,
            line_input,
            overall,
            sel: Selection::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            done: None,
            flash: None,
            target,
            _subs: subs,
        };
        v.reload();
        if v.target.review.state != ReviewState::Requested {
            v.done = Some(format!(
                "このレビューは既に「{}」です",
                v.target.review.state.label()
            ));
        }
        v
    }

    fn reload(&mut self) {
        let dir = PathBuf::from(&self.target.workdir);
        let r = &self.target.review;
        let base = r.base.clone().unwrap_or_default();
        self.files = r
            .files
            .iter()
            .map(|f| {
                let rel = Path::new(f)
                    .strip_prefix(&dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| f.clone());
                load_file(&dir, &base, r.head.as_deref(), &rel)
            })
            .collect();
    }

    fn flash(&mut self, s: impl Into<String>) {
        self.flash = Some((Instant::now(), s.into()));
    }

    fn start_edit(&mut self, fi: usize, li: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        self.editing = Some((fi, li));
        self.line_input.update(cx, |i, cx| i.clear(cx));
        let fh = self.line_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 書いている行にコメントを付ける。
    fn add_comment(&mut self, text: String, cx: &mut Context<Self>) {
        let Some((fi, li)) = self.editing else { return };
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let (Some(f), Some(l)) = (
            self.files.get(fi),
            self.files.get(fi).and_then(|f| f.lines.get(li)),
        ) else {
            return;
        };
        let Some((line, old)) = l.anchor() else {
            return;
        };
        self.comments.push(LineComment {
            file: f.path.clone(),
            line,
            old,
            text,
        });
        self.editing = None;
        self.line_input.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    fn remove_comment(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.done.is_none() && i < self.comments.len() {
            self.comments.remove(i);
        }
        cx.notify();
    }

    /// 結果を返す（アカウントの画面を通して Task Board に書く）。
    fn submit(&mut self, approve: bool, cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        // 書きかけの行のコメントも入れる
        let pending = self.line_input.read(cx).text();
        if self.editing.is_some() && !pending.trim().is_empty() {
            self.add_comment(pending, cx);
        }
        let comment = self.overall.read(cx).text();
        let w = cx
            .global::<workspace::Workspace>()
            .open
            .get(&self.target.account)
            .and_then(|o| o.window);
        let Some(w) = w else {
            self.flash("アカウントのウィンドウが閉じています。開いてからもう一度押してください");
            cx.notify();
            return;
        };
        let id = self.target.review.id;
        let lines = self.comments.clone();
        let res = w
            .update(cx, |app, _, cx| {
                app.resolve_diff_review(id, approve, &comment, &lines, cx)
            })
            .unwrap_or_else(|e| Err(e.to_string()));
        match res {
            Ok(()) => {
                self.done = Some(format!(
                    "{}として Epic Agent に返しました（行ごとのコメント {} 件）",
                    if approve {
                        "承認"
                    } else {
                        "修正を求める"
                    },
                    self.comments.len()
                ));
                self.editing = None;
            }
            Err(e) => self.flash(format!("返せませんでした: {e}")),
        }
        cx.notify();
    }

    /// 画面確認用の命令（main.rs の `dr …`）。
    pub fn dev_command(&mut self, line: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (a, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut it = rest.splitn(3, ' ');
        let (b, c, d) = (
            it.next().unwrap_or(""),
            it.next().unwrap_or(""),
            it.next().unwrap_or(""),
        );
        match a {
            // edit <ファイルの番号> <行の位置>（0 始まり）
            "edit" => self.start_edit(b.parse().unwrap_or(0), c.parse().unwrap_or(0), window, cx),
            // comment <ファイル> <行の位置> <文>
            "comment" => {
                self.editing = Some((b.parse().unwrap_or(0), c.parse().unwrap_or(0)));
                self.add_comment(d.to_string(), cx);
            }
            // typing <文>: 書いている行の欄に文字を入れる（付けない）
            "typing" => {
                let t = rest.to_string();
                self.line_input.update(cx, |i, cx| i.set_text(&t, cx));
            }
            "overall" => {
                let t = rest.to_string();
                self.overall.update(cx, |i, cx| i.set_text(&t, cx));
            }
            "approve" => self.submit(true, cx),
            "changes" => self.submit(false, cx),
            "file" => self.scroll.scroll_to_top_of_item(b.parse().unwrap_or(0)),
            _ => eprintln!("ccc2: unknown diff command: {line}"),
        }
        cx.notify();
    }
}

fn button(id: &str, label: &str, color: gpui::Rgba) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(color)
        .text_color(color)
        .cursor_pointer()
        .hover(|d| d.bg(theme::card_hover()))
        .child(label.to_string())
}

impl DiffReview {
    fn comment_card(&self, i: usize, c: &LineComment, cx: &mut Context<Self>) -> AnyElement {
        div()
            .ml(px(110.))
            .my_1()
            .mr_3()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .bg(theme::card())
            .font_family(".SystemUIFont")
            .flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!("💬 {}", c.place())),
                    )
                    .child(div().text_sm().child(c.text.clone())),
            )
            .when(self.done.is_none(), |d| {
                d.child(
                    div()
                        .id(("del-comment", i))
                        .text_xs()
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme::danger()))
                        .child("消す")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_comment(i, cx))),
                )
            })
            .into_any_element()
    }

    fn editor(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .ml(px(110.))
            .my_1()
            .mr_3()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .bg(theme::panel())
            .font_family(".SystemUIFont")
            .flex()
            .flex_col()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex().child(self.line_input.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        button("add-comment", "コメントを付ける", theme::accent()).on_click(
                            cx.listener(|this, _, _, cx| {
                                let t = this.line_input.read(cx).text();
                                this.add_comment(t, cx)
                            }),
                        ),
                    )
                    .child(
                        button("cancel-comment", "やめる", theme::dim()).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.editing = None;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .into_any_element()
    }

    fn file_section(&self, fi: usize, f: &FileDiff, cx: &mut Context<Self>) -> AnyElement {
        let (a, d) = f.counts();
        let mut col = div()
            .flex()
            .flex_col()
            .mb_4()
            .rounded_md()
            .border_1()
            .border_color(theme::border());
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme::panel())
                .border_b_1()
                .border_color(theme::border())
                .font_family(".SystemUIFont")
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(f.path.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ok())
                        .child(format!("+{a}")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::danger())
                        .child(format!("−{d}")),
                ),
        );
        if let Some(n) = &f.note {
            col = col.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme::warn())
                    .font_family(".SystemUIFont")
                    .child(n.clone()),
            );
        }
        for (li, l) in f.lines.iter().enumerate() {
            let bg = match l.kind {
                LineKind::Add => Some(theme::diff_add()),
                LineKind::Del => Some(theme::diff_del()),
                LineKind::Hunk => Some(theme::card()),
                LineKind::Context => None,
            };
            let sign = match l.kind {
                LineKind::Add => "+",
                LineKind::Del => "−",
                _ => " ",
            };
            let num = |n: Option<i64>| {
                div()
                    .w(px(44.))
                    .flex_shrink_0()
                    .text_color(theme::muted())
                    .child(n.map(|n| n.to_string()).unwrap_or_default())
            };
            let rich = if l.kind == LineKind::Hunk {
                Rich::plain(&l.text)
            } else {
                Rich::highlighted(&l.text, f.spans.get(li).map_or(&[][..], |s| &s[..]))
            };
            let key = ((fi as i64) << 32 | li as i64, 0);
            let commentable = l.anchor().is_some() && self.done.is_none();
            let has = l.anchor().is_some_and(|(n, old)| {
                self.comments
                    .iter()
                    .any(|c| c.file == f.path && c.line == n && c.old == old)
            });
            col = col.child(
                div()
                    .flex()
                    .whitespace_nowrap()
                    .when_some(bg, |d, b| d.bg(b))
                    .child(
                        div()
                            .id(("gutter", fi * 1_000_000 + li))
                            .flex()
                            .flex_shrink_0()
                            .when(commentable, |d| {
                                d.cursor_pointer().hover(|d| d.bg(theme::card_selected()))
                            })
                            .child(num(l.old))
                            .child(num(l.new))
                            .group("gutter")
                            .child(
                                // 「+」は行に重ねたときだけ出す（コメントのある行は 💬 を出しておく）
                                div()
                                    .w(px(22.))
                                    .flex_shrink_0()
                                    .text_color(if has {
                                        theme::accent()
                                    } else {
                                        gpui::transparent_black().into()
                                    })
                                    .when(commentable, |d| {
                                        d.group_hover("gutter", |s| s.text_color(theme::accent()))
                                    })
                                    .child(if has { "💬" } else { "+" }),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .when(commentable, |d| {
                                d.on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_edit(fi, li, window, cx)
                                }))
                            }),
                    )
                    .child(
                        div()
                            .w(px(16.))
                            .flex_shrink_0()
                            .text_color(match l.kind {
                                LineKind::Add => theme::ok(),
                                LineKind::Del => theme::danger(),
                                _ => theme::dim(),
                            })
                            .child(sign),
                    )
                    .child(
                        div()
                            .when(l.kind == LineKind::Hunk, |d| d.text_color(theme::dim()))
                            .child(self.sel.text(key, &rich, "\n", "")),
                    ),
            );
            if let Some((n, old)) = l.anchor() {
                for (ci, c) in self.comments.iter().enumerate() {
                    if c.file == f.path && c.line == n && c.old == old {
                        col = col.child(self.comment_card(ci, c, cx));
                    }
                }
            }
            if self.editing == Some((fi, li)) {
                col = col.child(self.editor(cx));
            }
        }
        col.into_any_element()
    }
}

impl Render for DiffReview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .flash
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(5))
        {
            self.flash = None;
        }
        self.sel.begin();
        let r = &self.target.review;
        let range = format!(
            "{} → {}",
            short_rev(r.base.as_deref().unwrap_or("")),
            r.head
                .as_deref()
                .map(short_rev)
                .unwrap_or_else(|| "作業ディレクトリの今の中身".into())
        );
        let files: Vec<AnyElement> = self
            .files
            .iter()
            .enumerate()
            .map(|(fi, f)| {
                let (a, d) = f.counts();
                let n = self.comments.iter().filter(|c| c.file == f.path).count();
                div()
                    .id(("file", fi))
                    .px_2()
                    .py(px(3.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(f.path.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ok())
                            .child(format!("+{a}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::danger())
                            .child(format!("−{d}")),
                    )
                    .when(n > 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::accent())
                                .child(format!("💬{n}")),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.scroll.scroll_to_top_of_item(fi);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let sections: Vec<AnyElement> = (0..self.files.len())
            .map(|fi| self.file_section(fi, &self.files[fi], cx))
            .collect();
        let done = self.done.clone();
        let flash = self.flash.as_ref().map(|(_, s)| s.clone());
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(5.)).h(px(20.)).rounded_sm().bg(rgb(self.color)))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("Diff のレビュー #{}", r.id)),
                            )
                            .child(div().text_color(theme::dim()).child(self.target.task.clone()))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(short_path(&self.target.workdir)),
                            ),
                    )
                    .child(div().child(r.note.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!(
                                "比べる範囲: {range}。行の番号のところを押すと、その行にコメントを付けられます"
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("files")
                            .w(px(260.))
                            .flex_shrink_0()
                            .p_2()
                            .border_r_1()
                            .border_color(theme::border())
                            .overflow_y_scroll()
                            .children(files),
                    )
                    .child(
                        div()
                            .id("diff")
                            .flex_1()
                            .min_w_0()
                            .p_3()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .track_focus(&self.focus)
                            .key_context("Selectable")
                            .cursor(CursorStyle::IBeam)
                            .font_family(theme::mono())
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                                if let Some(t) = this.sel.selected_text() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                                    this.flash("コピーしました");
                                    cx.notify();
                                }
                            }))
                            .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                                this.sel.select_all();
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    this.sel.mouse_down(e.position, e.modifiers.shift);
                                    cx.notify();
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                                if this.sel.mouse_move(e.position) {
                                    cx.notify();
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, e: &MouseUpEvent, _, cx| {
                                    this.sel.mouse_up(e.position);
                                    cx.notify();
                                }),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, e: &MouseUpEvent, _, _| {
                                    this.sel.mouse_up(e.position);
                                }),
                            )
                            .children(sections),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .map(|d| match &done {
                        Some(msg) => d.child(div().text_color(theme::ok()).child(msg.clone())),
                        None => d
                            .child(div().flex().child(self.overall.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .text_color(theme::dim())
                                            .child(format!(
                                                "行ごとのコメント {} 件",
                                                self.comments.len()
                                            )),
                                    )
                                    .child(button("approve", "承認する", theme::ok()).on_click(
                                        cx.listener(|this, _, _, cx| this.submit(true, cx)),
                                    ))
                                    .child(
                                        button("changes", "修正を求める", theme::danger())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.submit(false, cx)
                                            })),
                                    ),
                            ),
                    }),
            )
            .when_some(flash, |d, f| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(90.))
                        .right(px(16.))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(theme::card_selected())
                        .border_1()
                        .border_color(theme::accent())
                        .child(f),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_lines_get_numbers() {
        let out = "diff --git a/a.md b/a.md\nindex 1..2 100644\n--- a/a.md\n+++ b/a.md\n@@ -2,3 +2,4 @@ 見出し\n 二\n-三\n+3\n+四\n 五\n\\ No newline at end of file\n";
        let v = parse_unified(out);
        let k: Vec<(LineKind, Option<i64>, Option<i64>, &str)> = v
            .iter()
            .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
            .collect();
        assert_eq!(
            k[1..],
            [
                (LineKind::Context, Some(2), Some(2), "二"),
                (LineKind::Del, Some(3), None, "三"),
                (LineKind::Add, None, Some(3), "3"),
                (LineKind::Add, None, Some(4), "四"),
                (LineKind::Context, Some(4), Some(5), "五"),
            ]
        );
        assert_eq!(k[0].0, LineKind::Hunk);
        assert_eq!(
            v[2].anchor(),
            Some((3, true)),
            "消した行は変更前の行に付ける"
        );
        assert_eq!(v[3].anchor(), Some((3, false)));
        assert_eq!(v[0].anchor(), None);
    }

    /// 本物の git で: コミットした変更・まだコミットしていない変更・新しいファイル・消したファイル
    #[test]
    fn loads_diffs_from_git() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = |args: &[&str]| {
            let o = Command::new("git")
                .arg("-C")
                .arg(d)
                .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.md"), "一\n二\n三\n").unwrap();
        std::fs::write(d.join("gone.rs"), "fn x() {}\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "init"]);
        let base = run(&["rev-parse", "HEAD"]);
        std::fs::write(d.join("a.md"), "一\n2\n三\n").unwrap();
        std::fs::remove_file(d.join("gone.rs")).unwrap();
        std::fs::write(d.join("new.md"), "新\n").unwrap();

        let a = load_file(d, &base, None, "a.md");
        assert!(a.note.is_none(), "{:?}", a.note);
        assert_eq!(a.counts(), (1, 1));
        let g = load_file(d, &base, None, "gone.rs");
        assert_eq!(g.counts(), (0, 1));
        let n = load_file(d, &base, None, "new.md");
        assert_eq!(n.counts(), (1, 0));
        assert_eq!(n.lines[1].new, Some(1));
        let same = load_file(d, &base, Some(&base), "a.md");
        assert!(same.note.unwrap().contains("変更はありません"));
        let bad = load_file(d, "no-such-rev", None, "a.md");
        assert!(bad.note.unwrap().contains("Diff を作れませんでした"));
    }
}
