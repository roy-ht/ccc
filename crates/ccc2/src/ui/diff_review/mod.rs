//! Diff のレビュー: Epic Agent が review_request（kind=diff）で頼んだ変更を、別ウィンドウで見て返す。
//!
//! - 左にファイルの一覧、右に Diff（基準のコミットと、先のコミットか作業ディレクトリの今の中身）
//! - 行の番号のところを押すと、その行にコメントを付けられる（GitHub の PR のレビューのように）
//! - 下で全体のコメントを書き、「承認する」か「修正を依頼」で返す。結果は Task Board の
//!   レビュー依頼（reviews）に残り、Epic Agent に届く（ccc2-board の resolve_review_with_lines）
//!
//! Diff は git で作る（`git diff <base> [<head>] -- <file>`）。基準・先の名前は Task Board で確かめてある。

mod model;
mod pr;

use super::components::{Flash, toast};
use super::markdown::Rich;
use super::selectable::{CopySelection, SelectAllText, Selection};
use super::text_input::{Submitted, TextInput, multiline_input};
use super::{short_path, theme, workspace};
use ccc2_board::{LineComment, Review, ReviewState, short_rev};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity, FocusHandle, Focusable,
    FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollHandle,
    SharedString, Subscription, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use model::*;
pub use pr::{Action as PrAction, PrMode, PrState};

/// Diff の窓を開くのに要るもの。
pub struct Target {
    pub review: Review,
    /// アカウントの id（結果を返すときに、そのアカウントの画面を通す）
    pub account: String,
    /// Epic の作業ディレクトリ（worktree）
    pub workdir: String,
    /// 見出しに出す Task の説明
    pub task: String,
    /// 他の人の PR のレビューの下書き（Diff の窓を PR のレビューの形で開く）
    pub pr: Option<PrMode>,
}

pub fn open(t: Target, color: u32, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1240.), px(860.)), cx);
    let title = match &t.pr {
        Some(p) => format!("PR #{} のレビュー — {}", p.number, p.title),
        None => format!("Diff のレビュー #{} — {}", t.review.id, t.task),
    };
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
    /// 長い行を窓の幅で折り返すか（既定は折り返す。切ると横に送って読む）
    wrap: bool,
    /// 範囲を絞った依頼で、分岐元からの全体の差分を見ているか
    full: bool,
    /// 説明（依頼の note）の欄を開いているか（たたむと 1 行の見出しだけ）
    note_open: bool,
    note_scroll: ScrollHandle,
    /// 返した結果（返した後はボタンを出さない）
    done: Option<String>,
    flash: Flash,
    /// PR のレビューの形のときの状態
    pr: Option<PrState>,
    _subs: Vec<Subscription>,
}

impl DiffReview {
    fn new(target: Target, color: u32, cx: &mut Context<Self>) -> Self {
        let line_input = multiline_input(
            cx,
            "この行へのコメント（Shift+Enter で付ける・Enter で改行）",
        );
        let overall = multiline_input(
            cx,
            "全体のコメント（任意。修正を依頼するときは、これか行のコメントが要ります）",
        );
        let mut subs = vec![
            cx.subscribe(&line_input, |this, _, ev: &Submitted, cx| {
                this.add_comment(ev.0.clone(), cx)
            }),
            // 全体のコメントは Shift+Enter で送らない（ボタンで判断を選ぶ）。消えた文字は戻す
            cx.subscribe(&overall, |this, _, ev: &Submitted, cx| {
                let t = ev.0.clone();
                this.overall.update(cx, |i, cx| i.set_text(&t, cx));
            }),
        ];
        let pr = target.pr.clone().map(|m| PrState::new(m, cx));
        if let Some(p) = &pr {
            subs.push(cx.subscribe(&p.ask, |this, _, ev: &Submitted, cx| {
                this.pr_ask(ev.0.clone(), cx)
            }));
            let body = p.mode.draft.body.clone();
            overall.update(cx, |i, cx| i.set_text(&body, cx));
        }
        let comments = match &pr {
            Some(p) => p.line_comments(),
            None => target.review.line_comments.clone(),
        };
        let mut v = DiffReview {
            files: vec![],
            color,
            pr,
            comments,
            editing: None,
            line_input,
            overall,
            sel: Selection::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            wrap: true,
            full: false,
            note_open: true,
            note_scroll: ScrollHandle::new(),
            done: None,
            flash: Flash::default(),
            target,
            _subs: subs,
        };
        v.reload();
        if let Some(p) = &v.pr {
            if !p.mode.draft.state.editable() {
                v.done = Some(format!(
                    "このレビューは「{}」です{}",
                    p.mode.draft.state.label(),
                    p.mode
                        .draft
                        .result
                        .as_deref()
                        .map(|r| format!("（{r}）"))
                        .unwrap_or_default()
                ));
            }
        } else if v.target.review.state != ReviewState::Requested {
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
        let base = if self.full { r.fork_base.clone() } else { None }
            .or_else(|| r.base.clone())
            .unwrap_or_default();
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

    /// 範囲を絞った依頼で、依頼の範囲と分岐元からの全体の差分を切り替える。
    fn toggle_full(&mut self, cx: &mut Context<Self>) {
        if !self.target.review.narrowed() {
            return;
        }
        self.full = !self.full;
        self.editing = None;
        self.reload();
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// コメントが、いま見ている差分のこの行のものか。変更後の行の番号は終点のファイルの行なので
    /// どちらの差分でも同じ。変更前の行は起点のファイルの行なので、付けたときの差分でだけ出す。
    fn comment_on(&self, c: &LineComment, file: &str, line: i64, old: bool) -> bool {
        c.file == file && c.line == line && c.old == old && (!old || c.full == self.full)
    }

    fn flash(&mut self, s: impl Into<String>) {
        self.flash.set(s);
    }

    fn start_edit(&mut self, fi: usize, li: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        // PR のレビューで前のバージョンからの差分を見ているときは、変更前の行に付けない（GitHub の差分の行ではないため）
        if self.pr.is_some()
            && self.full
            && self
                .files
                .get(fi)
                .and_then(|f| f.lines.get(li))
                .and_then(|l| l.anchor())
                .is_some_and(|(_, old)| old)
        {
            self.flash("変更前の行へのコメントは、PR の全体の差分に戻して付けてください");
            cx.notify();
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
            full: self.full,
        });
        if let Some(p) = &mut self.pr {
            p.meta.push(p.new_meta());
        }
        self.editing = None;
        self.line_input.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    fn remove_comment(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.done.is_none() && i < self.comments.len() {
            self.comments.remove(i);
            if let Some(p) = &mut self.pr
                && i < p.meta.len()
            {
                p.meta.remove(i);
            }
        }
        cx.notify();
    }

    /// 結果を返す（アカウントの画面を通して Task Board に書く）。
    fn submit(&mut self, approve: bool, cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        if self.pr.is_some() {
            return self.pr_submit(
                if approve {
                    pr::Action::Approve
                } else {
                    pr::Action::Save
                },
                cx,
            );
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
                    if approve { "承認" } else { "修正の依頼" },
                    self.comments.len()
                ));
                self.editing = None;
            }
            Err(e) => self.flash(format!("返せませんでした: {e}")),
        }
        cx.notify();
    }

    /// 画面確認用の命令（dev.rs の `dr …`）。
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
            // pr <event|append|save|approve|drop|ask> …: PR のレビューの形の操作
            "pr" => self.pr_dev_command(rest, cx),
            "approve" => self.submit(true, cx),
            "changes" => self.submit(false, cx),
            "file" => self.scroll.scroll_to_top_of_item(b.parse().unwrap_or(0)),
            // wrap: 長い行の折り返しを切り替える
            "wrap" => self.wrap = !self.wrap,
            // note: 説明の欄をたたむ・開く / full: 分岐元からの全体の差分と切り替える
            // （open / close・on / off を付けるとその状態にする）
            "note" => {
                self.note_open = match b {
                    "open" => true,
                    "close" => false,
                    _ => !self.note_open,
                }
            }
            "full" => {
                if !matches!((b, self.full), ("on", true) | ("off", false)) {
                    self.toggle_full(cx)
                }
            }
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

/// 説明の欄の最大の高さ（行の数）と、1 行の高さ。超える分は欄の中でスクロールする。
const NOTE_MAX_LINES: f32 = 16.;
const NOTE_LINE_HEIGHT: f32 = 19.;

impl DiffReview {
    /// 説明（依頼の note）の欄。見出しを押すとたたむ・開く。たたんでも見出しと最初の行は残す。
    fn note_section(&self, first: &str, cx: &mut Context<Self>) -> AnyElement {
        let open = self.note_open;
        let lines = self.target.review.note.lines().count();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id("note-toggle")
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_shrink_0()
                            .text_color(theme::dim())
                            .child(if open { "▾" } else { "▸" }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::dim())
                            .child(if self.pr.is_some() {
                                "動作確認の結果（Epic Agent）"
                            } else {
                                "依頼の説明"
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(open, |d| d.invisible())
                            .child(first.to_string()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(match (open, lines > NOTE_MAX_LINES as usize) {
                                (true, true) => {
                                    format!("全 {lines} 行・欄の中でスクロール ／ 折りたたむ")
                                }
                                (true, false) => "折りたたむ".to_string(),
                                (false, _) => format!("開く（全 {lines} 行）"),
                            }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.note_open = !this.note_open;
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id("note")
                        .max_h(px(NOTE_MAX_LINES * NOTE_LINE_HEIGHT))
                        .overflow_y_scroll()
                        .track_scroll(&self.note_scroll)
                        .line_height(px(NOTE_LINE_HEIGHT))
                        .ml(px(5.))
                        .pl(px(13.))
                        .border_l_2()
                        .border_color(theme::border())
                        .pr_2()
                        .child(self.target.review.note.clone()),
                )
            })
            .into_any_element()
    }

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
                    .child(div().text_xs().text_color(theme::dim()).child(
                        match self.pr.as_ref().and_then(|p| p.meta.get(i)) {
                            Some(m) => {
                                format!("💬 {}{}", c.place(), pr::p_label(m, self.pr.as_ref()))
                            }
                            None => format!("💬 {}", c.place()),
                        },
                    ))
                    .child(div().text_sm().child(c.text.clone())),
            )
            .when(self.done.is_none() && self.pr.is_some(), |d| {
                d.child(
                    div()
                        .id(("edit-comment", i))
                        .text_xs()
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme::accent()))
                        .child("編集")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pr_edit_comment(i, window, cx)
                        })),
                )
            })
            .when(self.done.is_none(), |d| {
                d.child(
                    div()
                        .id(("del-comment", i))
                        .text_xs()
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme::danger()))
                        .child("削除")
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
                        button("cancel-comment", "キャンセル", theme::dim()).on_click(cx.listener(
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
                // 長いパスは欄の幅で折り返す
                .child(
                    div()
                        .min_w_0()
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
                    .any(|c| self.comment_on(c, &f.path, n, old))
            });
            // 折り返すときは本文の欄だけを縮めて折り返す。行番号・印の欄は幅を固定し、
            // 行の高さいっぱいに伸ばす（番号は 1 段目に出て、続きの段は空いたまま揃う）
            col = col.child(
                div()
                    .flex()
                    .when(!self.wrap, |d| d.whitespace_nowrap())
                    .when_some(bg, |d, b| d.bg(b))
                    .child(
                        div()
                            .id(("gutter", fi * 1_000_000 + li))
                            .flex()
                            .flex_shrink_0()
                            .whitespace_nowrap()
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
                            .when(self.wrap, |d| d.flex_1().min_w_0())
                            .when(l.kind == LineKind::Hunk, |d| d.text_color(theme::dim()))
                            .child(self.sel.text(key, &rich, "\n", "")),
                    ),
            );
            if let Some((n, old)) = l.anchor() {
                for (ci, c) in self.comments.iter().enumerate() {
                    if self.comment_on(c, &f.path, n, old) {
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
        self.sel.begin();
        let r = &self.target.review;
        let narrowed = r.narrowed();
        let end = |rev: Option<&str>, note: Option<&str>| {
            let rev = rev.map(short_rev).unwrap_or_default();
            match note.filter(|n| !n.is_empty()) {
                Some(n) => format!("{rev}（{n}）"),
                None => rev,
            }
        };
        let from = if self.full {
            end(
                r.fork_base.as_deref(),
                Some(if self.pr.is_some() {
                    "前のバージョンが見た先頭"
                } else {
                    "Epic のブランチの分岐元からの全体"
                }),
            )
        } else {
            end(r.base.as_deref(), r.base_note.as_deref())
        };
        let to = match r.head.as_deref() {
            Some(h) => end(Some(h), r.head_note.as_deref()),
            None => "作業ディレクトリの今の中身".into(),
        };
        let range = format!("起点 {from} → 終点 {to}");
        let note_first = r
            .note
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();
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
        let flash = self.flash.current(Duration::from_secs(5));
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
                                    .child(match &self.pr {
                                        Some(p) => format!("PR #{} のレビュー", p.mode.number),
                                        None => format!("Diff のレビュー #{}", r.id),
                                    }),
                            )
                            // Task の名前・作業ディレクトリは長ければ … で切り、右のボタンを押し出さない
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::dim())
                                    .child(self.target.task.clone()),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(short_path(&self.target.workdir)),
                            )
                            .child(
                                button(
                                    "wrap",
                                    if self.wrap {
                                        "折り返す: ON"
                                    } else {
                                        "折り返す: OFF"
                                    },
                                    theme::dim(),
                                )
                                .text_xs()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.wrap = !this.wrap;
                                    cx.notify();
                                })),
                            ),
                    )
                    .when_some(self.pr_header(cx), |d, h| d.child(h))
                    .child(self.note_section(&note_first, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(theme::dim())
                                    .child(format!(
                                        "差分の範囲: {range}。行の番号のところを押すと、その行にコメントを付けられます"
                                    )),
                            )
                            .when(narrowed, |d| {
                                d.child(
                                    button(
                                        "full",
                                        match (self.pr.is_some(), self.full) {
                                            (true, true) => "PR の全体の差分に戻す",
                                            (true, false) => "前のバージョンからの差分を見る",
                                            (false, true) => "依頼の範囲に戻す",
                                            (false, false) => "分岐元からの全体を見る",
                                        },
                                        theme::accent(),
                                    )
                                    .text_xs()
                                    .flex_shrink_0()
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_full(cx))),
                                )
                            }),
                    )
                    .when(self.full, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::warn())
                                .child(if self.pr.is_some() {
                                    "前のバージョンが見た先頭からの差分を見ています（作者が追加した変更）。変更前の行へのコメントは、PR の全体の差分に戻して付けてください"
                                } else {
                                    "分岐元からの全体の差分を見ています（依頼の範囲より広い）。ここで変更前の行に付けたコメントは、この差分の行として返します"
                                }),
                        )
                    }),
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
                            .map(|d| {
                                if self.wrap {
                                    d.overflow_y_scroll()
                                } else {
                                    d.overflow_scroll()
                                }
                            })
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
                    .map(|d| match (&done, self.pr.is_some()) {
                        (Some(msg), _) => d.child(div().text_color(theme::ok()).child(msg.clone())),
                        (None, true) => d.child(self.pr_footer(cx)),
                        (None, false) => d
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
                                        button("changes", "修正を依頼", theme::danger())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.submit(false, cx)
                                            })),
                                    ),
                            ),
                    }),
            )
            .when_some(flash, |d, f| d.child(toast(f, px(90.))))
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
            let o = std::process::Command::new("git")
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
