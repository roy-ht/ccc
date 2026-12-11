//! Main session が出した質問のフォーム（docs/ccc2-forms.md）を、会話の中に出して答える。
//!
//! - フォームは会話の中の、道具を呼んだ時刻の位置に出す（chat.rs の chat_view が並べる）
//! - 答え待ちのフォームへは、会話の欄の左下の番号のボタン（1, 2, 3, …）で飛ぶ。答えると消える
//! - 推しを最初から選んだ状態にする。選択は押し直しで外せる（選ばずに自由欄だけで答えてもよい）
//! - 自由欄はまとまりごとに 1 つ。ふだんは小さな「💬 意見を書く」だけを出し、押すと入力欄が開く。
//!   書いてあれば閉じていても印（●）を付け、閉じても消さない
//! - 答えた・取り下げたフォームは、選んだ内容と意見を読むだけの形で残る（変えられない）

use super::*;
use crate::ui::refs::Ref;
use crate::ui::selectable::Selection;
use ccc2_board::form::{FormOption, Question};
use ccc2_board::{Form, FormAnswer, FormState, Pick, QuestionKind};
use std::collections::BTreeMap;

/// 会話の画面に出すフォームの古さの上限（これより前に出して答え終わったものは読まない）。
const FORMS_KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// 答える途中のフォームの状態（画面だけに持つ。送るまで Task Board には書かない）。
pub(super) struct FormDraft {
    pub answer: FormAnswer,
    /// まとまりごとの自由欄
    comments: Vec<Entity<TextInput>>,
    /// 自由欄を開いているまとまり
    comment_open: HashSet<usize>,
    /// text・number の質問の入力欄（質問の id ごと）
    inputs: HashMap<String, Entity<TextInput>>,
    /// 開いている折りたたみ（推しの理由・選択肢の見本）
    open: HashSet<String>,
    error: Option<String>,
    /// フォームの枠のフォーカス（中の入力欄にフォーカスがある間は、会話の欄の list が見えなくても描き続ける）
    pub focus: gpui::FocusHandle,
}

/// 押したときの答えの変え方。
#[derive(Clone)]
enum Act {
    /// 1 つ選ぶ・はい／いいえ・保留（同じものを押し直すと外す）
    Set(Pick),
    /// 複数選ぶの 1 つを入れる・外す
    Toggle(String),
    /// 表の 1 行の列を選ぶ（同じ列を押し直すと外す）
    Cell(String, String),
}

/// 会話の中のフォームを描くときに要る、会話の欄のもの。
pub(super) struct FormCtx<'a> {
    pub sel: &'a Selection,
    pub known: &'a dyn Fn(Ref) -> bool,
    /// 文字の部品の鍵の起点（会話の発言の鍵と重ならないもの）
    pub key: i64,
}

impl BoardApp {
    /// フォームを読み直す（reload から）。
    pub(super) fn reload_forms(&mut self) {
        self.forms = self
            .board
            .forms_since(ccc2_board::now_ms() - FORMS_KEEP_MS)
            .unwrap_or_default();
    }

    /// 答え待ちのフォーム（出した順）。
    pub(super) fn open_forms(&self) -> impl Iterator<Item = &Form> {
        self.forms.iter().filter(|f| f.state == FormState::Open)
    }

    /// 答え待ちのフォームの、答える途中の状態を用意する・答え終わったものを捨てる（入力欄を作るので cx が要る）。
    pub(super) fn forms_sync(&mut self, cx: &mut Context<Self>) {
        let open: Vec<Form> = self.open_forms().cloned().collect();
        self.form_drafts
            .retain(|id, _| open.iter().any(|f| f.id == *id));
        for f in open {
            if self.form_drafts.contains_key(&f.id) {
                continue;
            }
            let comments = f
                .spec
                .sections
                .iter()
                .map(|_| {
                    cx.new(|cx| {
                        TextInput::new(
                            cx,
                            "このまとまりのどの質問についても、意見・その他の答えを自由に",
                        )
                        .multiline()
                        .max_rows(8)
                        // 受け取る側がいないので、Shift+Enter で送ったことにして文を消さない（Epic #272）
                        .no_submit()
                    })
                })
                .collect();
            let mut inputs = HashMap::new();
            for q in f.spec.sections.iter().flat_map(|s| &s.questions) {
                let init = match &q.kind {
                    QuestionKind::Text { recommended } => recommended.clone(),
                    QuestionKind::Number {
                        recommended: Some(n),
                        ..
                    } => fmt_num(*n),
                    QuestionKind::Number { .. } => String::new(),
                    _ => continue,
                };
                let placeholder = match &q.kind {
                    QuestionKind::Number { min, max, .. } => match (min, max) {
                        (Some(a), Some(b)) => format!("数（{}〜{}）", fmt_num(*a), fmt_num(*b)),
                        (Some(a), None) => format!("数（{} 以上）", fmt_num(*a)),
                        (None, Some(b)) => format!("数（{} 以下）", fmt_num(*b)),
                        (None, None) => "数".to_string(),
                    },
                    _ => "短い文".to_string(),
                };
                let e = cx.new(|cx| {
                    // Enter・Shift+Enter で送ったことにして文を消さない（受け取る側がいない。Epic #272）
                    let mut t = TextInput::new(cx, placeholder).no_submit();
                    t.set_text(&init, cx);
                    t
                });
                inputs.insert(q.id.clone(), e);
            }
            self.form_drafts.insert(
                f.id,
                FormDraft {
                    answer: f.spec.recommended(),
                    comments,
                    comment_open: HashSet::new(),
                    focus: cx.focus_handle(),
                    inputs,
                    open: HashSet::new(),
                    error: None,
                },
            );
        }
    }

    /// 番号のボタンで、会話の中のフォームの位置へ移る（Main session の会話へ切り替える）。
    pub(super) fn jump_to_form(&mut self, id: i64, cx: &mut Context<Self>) {
        self.side = Side::Main;
        self.show_tui = false;
        self.layout.set_left_collapsed(false);
        self.form_jump = Some(id);
        cx.notify();
    }

    /// 頼まれた移動を、描いた位置（chat_view が覚える）で行う。chat_tick の最後に呼ぶ。
    pub(super) fn apply_form_jump(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.form_jump else {
            return;
        };
        if self.chat_agent.as_deref() != Some(launch::MAIN) {
            return;
        }
        // 絞り込みで隠れているフォームなら、そのフォームの Project（か「すべて」）に切り替える
        if let Some(key) = self.form_keys.get(&id).cloned()
            && !self.chat_filter.shows(&key)
        {
            let f = if key == super::chat_filter::OTHER {
                super::chat_filter::ChatFilter::Other
            } else {
                super::chat_filter::ChatFilter::Project(key)
            };
            self.set_chat_filter(f, cx);
            return;
        }
        let Some(ix) = self.form_slots.borrow().get(&id).copied() else {
            // まだ描いていない（切り替えた直後）。次の読み直しで行う
            return;
        };
        self.form_jump = None;
        self.chat_follow.hold();
        self.chat_list.scroll_to(gpui::ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        self.notify_chat(cx);
        cx.notify();
    }

    /// 画面確認用の操作（dev.rs）。
    pub(super) fn dev_form(&mut self, cmd: &str, id: i64, arg: &str, cx: &mut Context<Self>) {
        self.forms_sync(cx);
        match cmd {
            "form-comment" | "form-close-comment" => {
                let (sec, text) = arg.split_once(' ').unwrap_or((arg, ""));
                let sec: usize = sec.parse().unwrap_or(0);
                let Some(d) = self.form_drafts.get_mut(&id) else {
                    return;
                };
                if cmd == "form-comment" {
                    d.comment_open.insert(sec);
                    if let Some(i) = d.comments.get(sec) {
                        let t = text.replace("\\n", "\n");
                        i.update(cx, |i, cx| i.set_text(&t, cx));
                    }
                } else {
                    d.comment_open.remove(&sec);
                }
                cx.notify();
            }
            "form-open" => self.toggle_form_open(id, arg.to_string(), cx),
            // form-scroll <番号> <px>: 描いたフォームの頭から px だけ下を会話の欄の上端にする（長いフォームの下の方の見た目の確かめ用）
            "form-scroll" => {
                let Some(ix) = self.form_slots.borrow().get(&id).copied() else {
                    return;
                };
                self.chat_follow.hold();
                self.chat_list.scroll_to(gpui::ListOffset {
                    item_ix: ix,
                    offset_in_item: px(arg.trim().parse().unwrap_or(0.)),
                });
                self.notify_chat(cx);
                cx.notify();
            }
            // form-pick <番号> <まとまり> <質問の id> <値>（hold・yes・no・選択肢の value・表は 行:列）
            "form-pick" => {
                let mut it = arg.splitn(3, ' ');
                let (sec, qid, v) = (
                    it.next().and_then(|x| x.parse().ok()).unwrap_or(0usize),
                    it.next().unwrap_or("").to_string(),
                    it.next().unwrap_or("").to_string(),
                );
                let Some(f) = self.forms.iter().find(|f| f.id == id) else {
                    return;
                };
                let Some(q) = f
                    .spec
                    .sections
                    .get(sec)
                    .and_then(|s| s.questions.iter().find(|q| q.id == qid))
                else {
                    return;
                };
                let act = match (&q.kind, v.as_str()) {
                    (_, "hold") => Act::Set(Pick::Hold),
                    (QuestionKind::YesNo { .. }, x) => Act::Set(Pick::YesNo(x == "yes")),
                    (QuestionKind::Multi { .. }, x) => Act::Toggle(x.to_string()),
                    (QuestionKind::Table { .. }, x) => {
                        let (r, c) = x.split_once(':').unwrap_or((x, ""));
                        Act::Cell(r.to_string(), c.to_string())
                    }
                    (_, x) => Act::Set(Pick::Choice(x.to_string())),
                };
                self.form_act(id, sec, &qid, act, cx);
            }
            "form-submit" => self.submit_form(id, false, cx),
            "form-allok" => self.submit_form(id, true, cx),
            _ => {}
        }
    }

    fn form_act(&mut self, id: i64, sec: usize, qid: &str, act: Act, cx: &mut Context<Self>) {
        let Some(d) = self.form_drafts.get_mut(&id) else {
            return;
        };
        let Some(sa) = d.answer.sections.get_mut(sec) else {
            return;
        };
        let cur = sa.picks.get(qid).cloned().unwrap_or(Pick::None);
        let next = match act {
            Act::Set(p) => {
                if cur == p {
                    Pick::None
                } else {
                    p
                }
            }
            Act::Toggle(v) => {
                let mut vs = match cur {
                    Pick::Multi(vs) => vs,
                    _ => vec![],
                };
                if let Some(i) = vs.iter().position(|x| *x == v) {
                    vs.remove(i);
                } else {
                    vs.push(v);
                }
                Pick::Multi(vs)
            }
            Act::Cell(row, col) => {
                let mut m = match cur {
                    Pick::Table(m) => m,
                    _ => BTreeMap::new(),
                };
                if m.get(&row) == Some(&col) {
                    m.remove(&row);
                } else {
                    m.insert(row, col);
                }
                Pick::Table(m)
            }
        };
        sa.picks.insert(qid.to_string(), next);
        d.error = None;
        cx.notify();
    }

    fn toggle_form_open(&mut self, id: i64, key: String, cx: &mut Context<Self>) {
        if let Some(d) = self.form_drafts.get_mut(&id)
            && !d.open.remove(&key)
        {
            d.open.insert(key);
        }
        cx.notify();
    }

    fn toggle_form_comment(&mut self, id: i64, sec: usize, cx: &mut Context<Self>) {
        if let Some(d) = self.form_drafts.get_mut(&id)
            && !d.comment_open.remove(&sec)
        {
            d.comment_open.insert(sec);
        }
        cx.notify();
    }

    /// 送る。`all_ok` なら推しのまま（自由欄に書いたものは添える）。
    fn submit_form(&mut self, id: i64, all_ok: bool, cx: &mut Context<Self>) {
        let Some(form) = self.forms.iter().find(|f| f.id == id).cloned() else {
            return;
        };
        let Some(d) = self.form_drafts.get(&id) else {
            return;
        };
        let built = build_answer(&form, d, all_ok, cx);
        match built.and_then(|a| {
            self.board
                .answer_form(id, &a, launch::MAIN)
                .map_err(|e| e.to_string())
        }) {
            Ok(_) => {
                self.flash(format!("フォーム F{id} の答えを Main session に送りました"));
                self.reload();
                self.forms_sync(cx);
            }
            Err(e) => {
                if let Some(d) = self.form_drafts.get_mut(&id) {
                    d.error = Some(e);
                }
            }
        }
        cx.notify();
    }

    /// 会話の欄の左下に出す、答え待ちのフォームへ飛ぶ番号のボタン（無ければ None）。
    pub(super) fn form_links(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open: Vec<(usize, i64, String)> = self
            .open_forms()
            .enumerate()
            .map(|(i, f)| (i + 1, f.id, f.spec.title.clone()))
            .collect();
        if open.is_empty() {
            return None;
        }
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().text_xs().text_color(theme::warn()).child("答え待ち"));
        for (n, id, _title) in open {
            row = row.child(
                div()
                    .id(SharedString::from(format!("form-link-{id}")))
                    .min_w(px(20.))
                    .px_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme::warn())
                    .text_xs()
                    .text_color(theme::warn())
                    .flex()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::warn_bg()))
                    .child(n.to_string())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.jump_to_form(id, cx))),
            );
        }
        Some(row.into_any_element())
    }

    /// 会話の中のフォーム 1 枚。
    pub(super) fn form_card(&self, f: &Form, c: &FormCtx, cx: &mut Context<Self>) -> AnyElement {
        let id = f.id;
        let draft = self
            .form_drafts
            .get(&id)
            .filter(|_| f.state == FormState::Open);
        let (state_label, color) = match f.state {
            FormState::Open => ("答え待ち", theme::warn()),
            FormState::Answered => ("答えた", theme::ok()),
            FormState::Withdrawn => ("取り下げ", theme::dim()),
        };
        let mut sub = 0i64;
        let mut md = |text: &str, cx: &mut Context<Self>| {
            sub += 1;
            chat::markdown_view(c.sel, c.known, None, c.key + sub, text, cx)
        };
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(color)
            .bg(theme::card())
            // 押した位置で会話の欄の文字選び・フォーカスの切り替えが動かないようにする（入力欄にフォーカスを残す）
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!("フォーム F{id}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(f.spec.title.clone()),
                    )
                    .when_some(f.epic_id, |d, e| {
                        d.child(chip(&format!("#{e}"), theme::accent()))
                    })
                    .child(chip(state_label, color)),
            );
        if !f.spec.intro.trim().is_empty() {
            card = card.child(div().text_sm().child(md(&f.spec.intro, cx)));
        }
        if let Some(d) = draft {
            // 一括で送るボタンと、下の質問の間に区切りの線を引く（押し間違えを防ぐ）
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(button(
                        &format!("form-{id}-allok"),
                        "✓ 推奨案でまとめて送信",
                        theme::ok(),
                        cx.listener(move |this, _, _, cx| this.submit_form(id, true, cx)),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("（書いた意見は添えて送ります）"),
                    ),
            );
            let _ = d;
        }
        let empty = ccc2_board::SectionAnswer::default();
        let mut n = 0;
        for (si, sec) in f.spec.sections.iter().enumerate() {
            let picks = match (draft, &f.answer) {
                (Some(d), _) => d.answer.sections.get(si).unwrap_or(&empty),
                (None, Some(a)) => a.sections.get(si).unwrap_or(&empty),
                (None, None) => &empty,
            };
            let mut col = div().flex().flex_col().gap_2();
            if !sec.title.is_empty() {
                col = col.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::accent())
                        .child(format!("■ {}", sec.title)),
                );
            }
            for q in &sec.questions {
                n += 1;
                let pick = picks.picks.get(&q.id).cloned().unwrap_or(Pick::None);
                col = col.child(self.question_view(f, draft, si, n, q, &pick, &mut md, cx));
            }
            // 自由欄（まとまりごとに 1 つ）
            match draft {
                Some(d) => {
                    let input = d.comments.get(si).cloned();
                    let written = input
                        .as_ref()
                        .is_some_and(|i| !i.read(cx).text().trim().is_empty());
                    let opened = d.comment_open.contains(&si);
                    let label = match (opened, written) {
                        (true, _) => "💬 意見を閉じる",
                        (false, true) => "💬 意見を書く ●",
                        (false, false) => "💬 意見を書く",
                    };
                    col = col.child(div().flex().child(button(
                        &format!("form-{id}-comment-{si}"),
                        label,
                        if written {
                            theme::accent()
                        } else {
                            theme::dim()
                        },
                        cx.listener(move |this, _, _, cx| this.toggle_form_comment(id, si, cx)),
                    )));
                    if opened && let Some(i) = input {
                        col = col.child(
                            div()
                                .flex()
                                .rounded_md()
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::input_bg())
                                .child(i),
                        );
                    }
                }
                None => {
                    let comment = picks.comment.trim();
                    if !comment.is_empty() {
                        col = col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_2()
                                .rounded_md()
                                .bg(theme::input_bg())
                                .child(div().text_xs().text_color(theme::dim()).child("💬 意見"))
                                .child(div().text_sm().child(md(comment, cx))),
                        );
                    }
                }
            }
            card = card.child(col);
        }
        match draft {
            Some(d) => {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when_some(d.error.clone(), |el, e| {
                            // 質問の名前を含む長い文でも「送る」を押し出さずに折り返す
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme::danger())
                                    .child(e),
                            )
                        })
                        .child(div().flex_1())
                        .child(button(
                            &format!("form-{id}-submit"),
                            "送る",
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| this.submit_form(id, false, cx)),
                        )),
                );
            }
            None => {
                if let Some(t) = f.closed_at {
                    card = card.child(div().text_xs().text_color(theme::muted()).child(format!(
                        "{}（{}）",
                        state_label,
                        ago(t)
                    )));
                }
            }
        }
        // 中の入力欄にフォーカスがあるかを list が確かめられるよう、枠でフォーカスを追う
        // （枠を押してもフォーカスは移らない: 上の on_mouse_down で止めている）
        if let Some(d) = draft {
            card = card.track_focus(&d.focus);
        }
        card.into_any_element()
    }

    /// 1 つの質問。`draft` が無ければ読むだけ（答えたもの・取り下げたもの）。
    #[allow(clippy::too_many_arguments)]
    fn question_view(
        &self,
        f: &Form,
        draft: Option<&FormDraft>,
        si: usize,
        n: usize,
        q: &Question,
        pick: &Pick,
        md: &mut dyn FnMut(&str, &mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = f.id;
        let live = draft.is_some();
        let qid = q.id.clone();
        let rec = q.kind.recommended();
        let mut col = div().flex().flex_col().gap_1().child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{n}. {}", q.label)),
        );
        if !q.detail.trim().is_empty() {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(md(&q.detail, cx)),
            );
        }
        // 押せる 1 行（選んだ印・名前・推しの印）
        let opt = |key: String,
                   mark: &str,
                   label: String,
                   on: bool,
                   recommended: bool,
                   act: Act,
                   cx: &mut Context<Self>| {
            let qid = qid.clone();
            // 長い名前・スペースの無い長い語（パス・URL）も枠の中で折り返す: 名前の部品の最小の幅を 0 にして縮められるようにし、
            // 印は縮めない。折り返したときに印が 1 行目にそろうよう上にそろえる
            div()
                .id(SharedString::from(key))
                .flex()
                .items_start()
                .gap_1()
                .px_1()
                .min_w_0()
                .rounded_sm()
                .text_sm()
                .text_color(if on { theme::accent() } else { theme::text() })
                .when(live, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(theme::card_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.form_act(id, si, &qid, act.clone(), cx)
                        }))
                })
                .child(div().flex_none().child(mark.to_string()))
                .child(div().min_w_0().child(label))
                .when(recommended, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .pt(px(2.))
                            .text_xs()
                            .text_color(theme::warn())
                            .child("★推奨"),
                    )
                })
        };
        let radio = |on: bool| if on { "◉" } else { "○" };
        let check = |on: bool| if on { "☑" } else { "☐" };
        match &q.kind {
            QuestionKind::Choice {
                options,
                recommended,
            } => {
                for o in options {
                    let on = *pick == Pick::Choice(o.value.clone());
                    let row = opt(
                        format!("form-{id}-{}-{}", q.id, o.value),
                        radio(on),
                        o.label.clone(),
                        on,
                        &o.value == recommended,
                        Act::Set(Pick::Choice(o.value.clone())),
                        cx,
                    );
                    col = col.child(self.option_extra(id, &q.id, o, row, draft, md, cx));
                }
            }
            QuestionKind::Multi {
                options,
                recommended,
            } => {
                for o in options {
                    let on = matches!(pick, Pick::Multi(vs) if vs.contains(&o.value));
                    let row = opt(
                        format!("form-{id}-{}-{}", q.id, o.value),
                        check(on),
                        o.label.clone(),
                        on,
                        recommended.contains(&o.value),
                        Act::Toggle(o.value.clone()),
                        cx,
                    );
                    col = col.child(self.option_extra(id, &q.id, o, row, draft, md, cx));
                }
            }
            QuestionKind::YesNo { recommended } => {
                let mut r = div().flex().flex_wrap().gap_x_3();
                for (b, label) in [(true, "はい"), (false, "いいえ")] {
                    let on = *pick == Pick::YesNo(b);
                    r = r.child(opt(
                        format!("form-{id}-{}-{b}", q.id),
                        radio(on),
                        label.to_string(),
                        on,
                        *recommended == b,
                        Act::Set(Pick::YesNo(b)),
                        cx,
                    ));
                }
                col = col.child(r);
            }
            QuestionKind::Table {
                columns,
                rows,
                recommended,
            } => {
                let chosen = match pick {
                    Pick::Table(m) => m.clone(),
                    _ => BTreeMap::new(),
                };
                // 1 行: 行の名前（幅が足りれば左。足りなければ上に 1 行を使う）と、列の選択肢のまとまり（足りなければ下へ回り、中でも折り返す）。
                // 行の名前は 200px を基準に伸び縮みし、最小の幅を 0 にしてパス・URL の長い語も折り返す
                for r in rows {
                    let mut cells = div().flex().flex_wrap().items_start().gap_x_2().min_w_0();
                    let mut line = div()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .gap_x_2()
                        .gap_y_1()
                        .child(
                            div()
                                .flex_grow_1()
                                .flex_basis(px(200.))
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_sm().child(r.label.clone()))
                                .when(!r.detail.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::dim())
                                            .child(r.detail.clone()),
                                    )
                                }),
                        );
                    for c in columns {
                        let on = chosen.get(&r.id) == Some(c);
                        cells = cells.child(opt(
                            format!("form-{id}-{}-{}-{c}", q.id, r.id),
                            radio(on),
                            c.clone(),
                            on,
                            recommended.get(&r.id) == Some(c),
                            Act::Cell(r.id.clone(), c.clone()),
                            cx,
                        ));
                    }
                    line = line.child(cells);
                    col = col.child(line.pl_2().border_l_2().border_color(theme::border()));
                }
            }
            QuestionKind::Text { .. } | QuestionKind::Number { .. } => {
                match draft.and_then(|d| d.inputs.get(&q.id)) {
                    Some(i) if *pick != Pick::Hold => {
                        col = col.child(
                            div()
                                .flex()
                                .rounded_md()
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::input_bg())
                                .child(i.clone()),
                        );
                        if rec != Pick::None {
                            col = col.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::warn())
                                    .child(format!("★推奨: {}", pick_short(q, &rec))),
                            );
                        }
                    }
                    Some(_) => {}
                    None => {
                        col = col.child(
                            div()
                                .text_sm()
                                .text_color(theme::accent())
                                .child(pick_short(q, pick)),
                        );
                    }
                }
            }
        }
        // 保留（どの質問にも）
        let held = *pick == Pick::Hold;
        if live {
            col = col.child(opt(
                format!("form-{id}-{}-hold", q.id),
                radio(held),
                "保留".to_string(),
                held,
                false,
                Act::Set(Pick::Hold),
                cx,
            ));
        } else {
            let text = match pick {
                Pick::Hold => "→ 保留".to_string(),
                Pick::None => "→ 選ばず".to_string(),
                _ => String::new(),
            };
            if !text.is_empty() {
                col = col.child(div().text_xs().text_color(theme::dim()).child(text));
            }
        }
        if !q.reason.trim().is_empty() {
            let key = format!("reason:{}", q.id);
            let opened = draft.is_some_and(|d| d.open.contains(&key));
            if live {
                col = col.child(
                    div()
                        .id(SharedString::from(format!("form-{id}-{}-reason", q.id)))
                        .text_xs()
                        .text_color(theme::dim())
                        .cursor_pointer()
                        .child(if opened {
                            "▾ 推奨の理由"
                        } else {
                            "▸ 推奨の理由"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_form_open(id, key.clone(), cx)
                        })),
                );
                if opened {
                    col = col.child(
                        div()
                            .pl_3()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(md(&q.reason, cx)),
                    );
                }
            }
        }
        col.into_any_element()
    }

    /// 選択肢の行に、説明と見本（押すと開く）を添える。
    #[allow(clippy::too_many_arguments)]
    fn option_extra(
        &self,
        id: i64,
        qid: &str,
        o: &FormOption,
        row: gpui::Stateful<gpui::Div>,
        draft: Option<&FormDraft>,
        md: &mut dyn FnMut(&str, &mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut col = div().flex().flex_col().child(row);
        if !o.description.is_empty() {
            col = col.child(
                div()
                    .pl_5()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(o.description.clone()),
            );
        }
        if !o.preview.is_empty() && draft.is_some() {
            let key = format!("preview:{qid}:{}", o.value);
            let opened = draft.is_some_and(|d| d.open.contains(&key));
            col = col.child(
                div()
                    .id(SharedString::from(format!(
                        "form-{id}-{qid}-{}-preview",
                        o.value
                    )))
                    .pl_5()
                    .text_xs()
                    .text_color(theme::dim())
                    .cursor_pointer()
                    .child(if opened { "▾ 見本" } else { "▸ 見本" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_form_open(id, key.clone(), cx)
                    })),
            );
            if opened {
                col = col.child(
                    div()
                        .ml_5()
                        .p_1()
                        .rounded_sm()
                        .bg(theme::input_bg())
                        .text_xs()
                        .child(md(&o.preview, cx)),
                );
            }
        }
        col.into_any_element()
    }
}

fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// 読むだけの形で出す、text・number の答え。
fn pick_short(_q: &Question, p: &Pick) -> String {
    match p {
        Pick::Text(t) => format!("「{t}」"),
        Pick::Number(n) => fmt_num(*n),
        Pick::Hold => "保留".into(),
        _ => "選ばず".into(),
    }
}

/// 画面の状態から、送る答えを作る（text・number は入力欄から読む）。
fn build_answer(
    form: &Form,
    d: &FormDraft,
    all_ok: bool,
    cx: &gpui::App,
) -> Result<FormAnswer, String> {
    let mut a = if all_ok {
        form.spec.recommended()
    } else {
        d.answer.clone()
    };
    for (si, sec) in form.spec.sections.iter().enumerate() {
        let Some(sa) = a.sections.get_mut(si) else {
            continue;
        };
        sa.comment = d
            .comments
            .get(si)
            .map(|i| i.read(cx).text().trim().to_string())
            .unwrap_or_default();
        if all_ok {
            continue;
        }
        for q in &sec.questions {
            if sa.picks.get(&q.id) == Some(&Pick::Hold) {
                continue;
            }
            let Some(input) = d.inputs.get(&q.id) else {
                continue;
            };
            let s = input.read(cx).text().trim().to_string();
            let p = match &q.kind {
                _ if s.is_empty() => Pick::None,
                QuestionKind::Number { min, max, .. } => {
                    let n: f64 = s
                        .parse()
                        .map_err(|_| format!("{}: 「{s}」は数ではありません", q.label))?;
                    if min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m) {
                        return Err(format!("{}: {s} は範囲の外です", q.label));
                    }
                    Pick::Number(n)
                }
                _ => Pick::Text(s),
            };
            sa.picks.insert(q.id.clone(), p);
        }
    }
    Ok(a)
}
