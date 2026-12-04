//! Diff の窓の「PR のレビュー」の形（specs/ccc2/github-pr-review-others.md 6 章）。
//!
//! Epic Agent が置いたレビューの下書き（行ごとのコメント・全体のコメント・判定の案・動作確認の結果）を出し、
//! 人間が直す・消す・足す・判定を選ぶ。「承認して送る」で Task Board に承認の印を置き、送るのは ccc2 本体。
//! 下書きが PR の今の先頭に対するものでない間（先頭が進んで Epic Agent が見直している間）は承認できない。

use super::*;
use ccc2_board::{NewReviewComment, ReviewComment, ReviewDraft, ReviewEvent, Side};

/// 窓を開くときに渡す、PR とレビューの下書き。
#[derive(Debug, Clone)]
pub struct PrMode {
    pub epic_id: i64,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub base_ref: String,
    /// PR の今の先頭（取り込んだ head の sha）
    pub head_sha: String,
    pub merge_base: String,
    pub draft: ReviewDraft,
    pub comments: Vec<ReviewComment>,
}

impl PrMode {
    /// 下書きが PR の今の先頭に対するものではない（見直し待ち）。
    pub fn stale(&self) -> bool {
        self.draft.is_stale(&self.head_sha)
    }
}

/// 行のコメントごとの、窓に出さない情報（`DiffReview::comments` と同じ順）。
#[derive(Debug, Clone)]
pub struct PrMeta {
    pub author: String,
    /// 最後に書いたバージョン（この窓で足したものは None）
    pub rev: Option<i64>,
    pub start_line: Option<i64>,
}

pub struct PrState {
    pub mode: PrMode,
    pub meta: Vec<PrMeta>,
    pub event: Option<ReviewEvent>,
    pub append: bool,
    /// Epic Agent への修正依頼
    pub ask: Entity<TextInput>,
}

impl PrState {
    pub(super) fn new(mode: PrMode, cx: &mut Context<DiffReview>) -> PrState {
        let ask = multiline_input(
            cx,
            "Epic Agent への修正依頼（Shift+Enter で送る。画面で編集した下書きも保存します）",
        );
        PrState {
            meta: mode
                .comments
                .iter()
                .map(|c| PrMeta {
                    author: c.author.clone(),
                    rev: Some(c.rev),
                    start_line: c.start_line,
                })
                .collect(),
            event: mode.draft.event,
            append: mode.draft.append_verification,
            ask,
            mode,
        }
    }

    pub(super) fn line_comments(&self) -> Vec<LineComment> {
        self.mode
            .comments
            .iter()
            .map(|c| LineComment {
                file: c.path.clone(),
                line: c.line,
                old: c.side == Side::Left,
                text: c.body.clone(),
                full: false,
            })
            .collect()
    }

    pub(super) fn new_meta(&self) -> PrMeta {
        PrMeta {
            author: "human".into(),
            rev: None,
            start_line: None,
        }
    }

    /// 今のバージョンの番号。
    fn working_rev(&self) -> i64 {
        self.mode.draft.working_rev(&self.mode.head_sha)
    }
}

/// コメントの見出しに足す文（書いた人・複数行・このバージョンで追加・編集したか）。
pub(super) fn p_label(m: &PrMeta, pr: Option<&PrState>) -> String {
    let who = if m.author == "human" {
        "人間"
    } else {
        "Epic Agent"
    };
    let lines = m
        .start_line
        .map(|s| format!("・{s} 行目から"))
        .unwrap_or_default();
    let rev = match (m.rev, pr) {
        (None, _) => "・このウィンドウで追加・編集".to_string(),
        (Some(r), Some(p)) if r > 1 && r == p.working_rev() => {
            format!("・バージョン {r} で追加・編集")
        }
        _ => String::new(),
    };
    format!("（{who}{lines}{rev}）")
}

/// 窓のボタンの操作。
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Save,
    Approve,
    Drop,
    Ask(String),
}

impl DiffReview {
    fn pr_new_comments(&self) -> Vec<NewReviewComment> {
        let Some(p) = &self.pr else { return vec![] };
        self.comments
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let m = p.meta.get(i).cloned().unwrap_or_else(|| p.new_meta());
                NewReviewComment {
                    rev: m.rev,
                    path: c.file.clone(),
                    line: c.line,
                    side: if c.old { Side::Left } else { Side::Right },
                    start_line: m.start_line,
                    body: c.text.clone(),
                    author: m.author,
                }
            })
            .collect()
    }

    /// 画面の下書きを Task Board に書き、操作をする（アカウントの画面を通す）。
    pub(super) fn pr_submit(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.done.is_some() {
            return;
        }
        let pending = self.line_input.read(cx).text();
        if self.editing.is_some() && !pending.trim().is_empty() {
            self.add_comment(pending, cx);
        }
        let Some(p) = &self.pr else { return };
        let epic = p.mode.epic_id;
        let event = p.event;
        let append = p.append;
        let body = self.overall.read(cx).text();
        let comments = self.pr_new_comments();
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
        let a = action.clone();
        let res = w
            .update(cx, |app, _, cx| {
                app.pr_review_action(epic, &a, &body, event, append, &comments, cx)
            })
            .unwrap_or_else(|e| Err(e.to_string()));
        match res {
            Ok(msg) => {
                match action {
                    Action::Approve | Action::Drop => {
                        self.done = Some(msg);
                        self.editing = None;
                    }
                    Action::Ask(_) => {
                        if let Some(p) = &self.pr {
                            p.ask.update(cx, |i, cx| i.clear(cx));
                        }
                        self.flash(msg);
                    }
                    Action::Save => self.flash(msg),
                }
                // 保存した後は、この窓で足したものも保存済みのバージョンとして扱う
                if let Some(p) = &mut self.pr {
                    let rev = p.working_rev();
                    for m in &mut p.meta {
                        m.rev.get_or_insert(rev);
                    }
                }
            }
            Err(e) => self.flash(format!("できませんでした: {e}")),
        }
        cx.notify();
    }

    pub(super) fn pr_ask(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.flash("修正依頼を書いてください");
            cx.notify();
            return;
        }
        self.pr_submit(Action::Ask(text), cx);
    }

    /// 行のコメントを直す: その行の欄に本文を入れて開く（付け直すと人間が直したものになる）。
    pub(super) fn pr_edit_comment(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.comments.get(i).cloned() else {
            return;
        };
        let place = self.files.iter().enumerate().find_map(|(fi, f)| {
            (f.path == c.file).then(|| {
                f.lines
                    .iter()
                    .position(|l| l.anchor() == Some((c.line, c.old)))
                    .map(|li| (fi, li))
            })?
        });
        let Some((fi, li)) = place else {
            self.flash("この行は今の差分に出ていません（全体の差分に戻してください）");
            cx.notify();
            return;
        };
        self.remove_comment(i, cx);
        self.start_edit(fi, li, window, cx);
        self.line_input
            .update(cx, |inp, cx| inp.set_text(&c.text, cx));
    }

    /// 見出しの下の PR の欄（作者・先頭・バージョン・見直し待ちの知らせ）。
    pub(super) fn pr_header(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.pr.as_ref()?;
        let m = &p.mode;
        let d = &m.draft;
        let mut col = div().flex().flex_col().gap_1().text_xs().child(
            div()
                .flex()
                .gap_2()
                .flex_wrap()
                // 長いタイトル・URL も欄の幅で折り返す
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme::text())
                        .child(m.title.clone()),
                )
                .child(div().min_w_0().text_color(theme::dim()).child(format!(
                    "作者 {}・{} ← 先頭 {}・差分の起点 {}",
                    m.author,
                    m.base_ref,
                    short_rev(&m.head_sha),
                    short_rev(&m.merge_base)
                )))
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme::muted())
                        .child(m.url.clone()),
                ),
        );
        let ver = match (d.revisions.last(), d.reviewed_sha.as_deref()) {
            (Some(r), Some(sha)) => {
                let prev = d
                    .previous_sha(&m.head_sha)
                    .filter(|_| !m.stale())
                    .map(|s| format!("・前のバージョン {}", short_rev(s)))
                    .unwrap_or_default();
                let changes = if r.changes.is_empty() {
                    String::new()
                } else {
                    format!("。前のバージョンからの変化: {}", r.changes)
                };
                format!(
                    "下書き: バージョン {}（先頭 {} に対するもの{prev}）{changes}",
                    r.n,
                    short_rev(sha)
                )
            }
            _ => {
                "下書き: Epic Agent がまだ全体の下書き（pr_review_summary）を置いていません".into()
            }
        };
        col = col.child(div().text_color(theme::dim()).child(ver));
        if m.stale() && d.reviewed_sha.is_some() {
            col = col.child(div().text_color(theme::warn()).child(format!(
                "PR の先頭が {} から {} に進みました。Epic Agent が見直して出し直すまで承認できません（ウィンドウを開き直すと最新の下書きを読み込みます）",
                short_rev(d.reviewed_sha.as_deref().unwrap_or("")),
                short_rev(&m.head_sha)
            )));
        }
        if let Some(r) = &d.result {
            col = col.child(div().text_color(theme::warn()).child(r.clone()));
        }
        Some(col.into_any_element())
    }

    /// 下の欄: 全体のコメント・判定・動作確認を付けるか・ボタン・修正依頼。
    pub(super) fn pr_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.pr else {
            return div().into_any_element();
        };
        let can_approve = !p.mode.stale() && p.event.is_some();
        let choice = |id: &'static str, e: ReviewEvent, color: gpui::Rgba| {
            let on = p.event == Some(e);
            button(
                id,
                &format!("{} {}", if on { "●" } else { "○" }, e.label()),
                if on { color } else { theme::dim() },
            )
            .text_xs()
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(p) = &mut this.pr {
                    p.event = Some(e);
                }
                cx.notify();
            }))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("全体のコメント（送る本文。編集できます）"),
            )
            .child(div().flex().child(self.overall.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().text_color(theme::dim()).child("判定:"))
                    .child(choice("ev-approve", ReviewEvent::Approve, theme::ok()))
                    .child(choice(
                        "ev-changes",
                        ReviewEvent::RequestChanges,
                        theme::danger(),
                    ))
                    .child(choice("ev-comment", ReviewEvent::Comment, theme::accent()))
                    .child(
                        button(
                            "append",
                            if p.append {
                                "☑ 動作確認の結果を本文の最後に付ける"
                            } else {
                                "☐ 動作確認の結果を本文の最後に付ける"
                            },
                            theme::dim(),
                        )
                        .text_xs()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.pr {
                                p.append = !p.append;
                            }
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!("行ごとのコメント {} 件", self.comments.len())),
                    )
                    .child(
                        button("pr-save", "下書きを保存", theme::dim()).on_click(
                            cx.listener(|this, _, _, cx| this.pr_submit(Action::Save, cx)),
                        ),
                    )
                    .child(
                        button("pr-drop", "送らない", theme::dim()).on_click(
                            cx.listener(|this, _, _, cx| this.pr_submit(Action::Drop, cx)),
                        ),
                    )
                    .map(|d| {
                        if can_approve {
                            d.child(button("pr-approve", "承認して送る", theme::ok()).on_click(
                                cx.listener(|this, _, _, cx| this.pr_submit(Action::Approve, cx)),
                            ))
                        } else {
                            d.child(div().text_xs().text_color(theme::warn()).child(
                                if p.mode.stale() {
                                    "見直し待ちのため承認できません"
                                } else {
                                    "判定を選ぶと承認できます"
                                },
                            ))
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().flex().child(p.ask.clone()))
                    .child(
                        button("pr-ask", "修正を依頼", theme::accent()).on_click(cx.listener(
                            |this, _, _, cx| {
                                let t = this
                                    .pr
                                    .as_ref()
                                    .map(|p| p.ask.read(cx).text())
                                    .unwrap_or_default();
                                this.pr_ask(t, cx)
                            },
                        )),
                    ),
            )
            .into_any_element()
    }

    /// 画面確認用の命令（`dr pr …`）。
    pub fn pr_dev_command(&mut self, rest: &str, cx: &mut Context<Self>) {
        let (a, b) = rest.split_once(' ').unwrap_or((rest, ""));
        match a {
            "event" => {
                if let Some(p) = &mut self.pr {
                    p.event = ReviewEvent::parse(b);
                }
            }
            "append" => {
                if let Some(p) = &mut self.pr {
                    p.append = !p.append;
                }
            }
            "save" => self.pr_submit(Action::Save, cx),
            "approve" => self.pr_submit(Action::Approve, cx),
            "drop" => self.pr_submit(Action::Drop, cx),
            "ask" => self.pr_ask(b.to_string(), cx),
            _ => eprintln!("ccc2: unknown pr command: {rest}"),
        }
        cx.notify();
    }
}
