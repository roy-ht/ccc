//! claude が人間に確認・質問をして止まったときの、ボタンで答える欄（会話の欄と Epic の詳細に出す）。
//!
//! - 何を聞かれているかは `prompt::find`（状態の報告・中継の中身・画面が合うときだけボタンを出す）
//! - 押した答えは `Cmd::Answer` でオーケストレーターに渡し、確かめながら送る（answer.rs）
//! - 合わない・わからないときは失敗扱いにせず、「TUI の画面で答えてください」と案内し、押すと TUI の画面にフォーカスが入る
//! - claude が止まっていなくなったら（ターミナルで答えた・送り終わった）欄を消す

use super::*;
use crate::answer::{AnswerState, Job};
use crate::prompt::{self, Answer, Call, Found, PermOption};
use std::collections::BTreeSet;

/// 止まっている claude 1 つ分の、答える欄の状態。
pub(super) struct PromptView {
    /// 状態の報告の msg（変わったら作り直す）
    msg: String,
    found: Found,
    /// 質問ごとに選んだもの（選択肢の番号。選択肢の数と同じ番号は「その他（自由入力）」）
    picks: Vec<BTreeSet<usize>>,
    /// 質問ごとの自由入力の欄
    others: Vec<Entity<TextInput>>,
    /// 答えを送ると決めた（オーケストレーターが受け取る前に、もう一度押されないように）
    sent: bool,
    /// 自由入力の欄の Enter（`Submitted`）の受け口
    _subs: Vec<gpui::Subscription>,
}

impl BoardApp {
    /// 止まっている claude ごとに、何を聞かれているかを決め直す（定期処理から呼ぶ）。
    pub(super) fn sync_prompts(&mut self, cx: &mut Context<Self>) {
        let blocked: Vec<(String, Option<String>, String, Option<String>)> = self
            .agents
            .iter()
            .filter(|(n, a)| a.live && (n.as_str() == launch::MAIN || n.starts_with("epic-")))
            .filter_map(|(n, a)| {
                let s = a.status.as_ref().filter(|s| s.state == "blocked")?;
                Some((
                    n.clone(),
                    s.kind.clone(),
                    s.msg.clone().unwrap_or_default(),
                    a.screen.clone(),
                ))
            })
            .collect();
        self.prompts
            .retain(|n, _| blocked.iter().any(|(b, ..)| b == n));
        // 止まっていない claude の、前の答えの結果は消す（同じ質問がまた来たときに出さない）
        self.shared
            .lock()
            .unwrap()
            .answers
            .retain(|n, a| a.sending || blocked.iter().any(|(b, ..)| b == n));
        for (agent, kind, msg, screen) in blocked {
            self.streams.ensure(&agent);
            self.request_read(&agent, Duration::from_millis(1000));
            let sending = self.answer_state(&agent, &msg).is_some();
            if let Some(v) = self.prompts.get_mut(&agent)
                && v.msg == msg
            {
                // 答えている途中・ボタンを出しているものは、人間が選んだものを残す。
                // ただし、ボタンを出した後に画面が質問から離れたら（ターミナルで答え始めた）ターミナルに任せる
                match &v.found {
                    Found::Questions(qs) if !sending => {
                        if let Some(s) = &screen
                            && !qs
                                .iter()
                                .any(|q| prompt::contains(s, &prompt::head(&q.question)))
                            && !prompt::contains(s, "Submit answers")
                        {
                            v.found = Found::Terminal(
                                "画面が質問から離れました（ターミナルで答え始めたなど）".into(),
                            );
                        }
                        continue;
                    }
                    Found::Questions(_) | Found::Permission(_) => continue,
                    // わからなかったものは、画面が読めてから決め直す
                    Found::Terminal(_) => {}
                }
            }
            let preview = self.streams.get(&agent);
            let calls: Vec<Call> = preview
                .tool_uses
                .iter()
                .map(|t| Call {
                    name: &t.name,
                    detail: &t.detail,
                })
                .collect();
            let found = match &screen {
                Some(s) => prompt::find(kind.as_deref(), &msg, &calls, s),
                None => Found::Terminal("画面を読み込んでいます".into()),
            };
            let n = match &found {
                Found::Questions(qs) => qs.len(),
                _ => 0,
            };
            // 自由入力は 1 行の欄（改行は入れない。長い文は左右のカーソルで送る）。
            // Enter では何もしない（書きかけで答えを送らない・文を消さない）。Shift+Enter は「答える」を押したのと同じ
            // （会話の入力欄の Shift+Enter で送るのと揃える）。送れなかったときも書いた文は残す
            let others: Vec<Entity<TextInput>> = (0..n)
                .map(|_| {
                    cx.new(|cx| {
                        TextInput::new(cx, "自由に答える")
                            .submit_label("答える")
                            .keep_after_submit()
                            .shift_enter_only()
                    })
                })
                .collect();
            let epic_id = agent.strip_prefix("epic-").and_then(|n| n.parse().ok());
            let subs = others
                .iter()
                .map(|o| {
                    let a = agent.clone();
                    cx.subscribe(o, move |this, _, _: &Submitted, cx| {
                        this.send_answers(&a, epic_id, cx)
                    })
                })
                .collect();
            self.prompts.insert(
                agent,
                PromptView {
                    msg,
                    found,
                    picks: vec![BTreeSet::new(); n],
                    others,
                    sent: false,
                    _subs: subs,
                },
            );
        }
    }

    /// 答える欄の高さの上限（ウィンドウの高さの半分。超えたら欄の中の文がスクロールする）。
    pub(super) fn prompt_max_h(&self) -> Pixels {
        px((self.win_h * 0.5).max(160.))
    }

    /// 送っている・送れなかった答え（今の確認についてのもの）。
    fn answer_state(&self, agent: &str, msg: &str) -> Option<AnswerState> {
        self.shared
            .lock()
            .unwrap()
            .answers
            .get(agent)
            .filter(|a| a.msg == msg && (a.sending || a.error.is_some()))
            .cloned()
    }

    /// 選択肢を押した（単一選択は選び直し、複数選択はチェックの切り替え）。
    fn pick(&mut self, agent: &str, q: usize, i: usize, cx: &mut Context<Self>) {
        let Some(v) = self.prompts.get_mut(agent) else {
            return;
        };
        let multi =
            matches!(&v.found, Found::Questions(qs) if qs.get(q).is_some_and(|x| x.multi_select));
        if let Some(p) = v.picks.get_mut(q) {
            if multi {
                if !p.remove(&i) {
                    p.insert(i);
                }
            } else {
                *p = BTreeSet::from([i]);
            }
        }
        cx.notify();
    }

    /// 質問への答えを送る。
    fn send_answers(&mut self, agent: &str, epic_id: Option<i64>, cx: &mut Context<Self>) {
        let Some(v) = self.prompts.get(agent).filter(|v| !v.sent) else {
            return;
        };
        let Found::Questions(qs) = &v.found else {
            return;
        };
        let mut answers = vec![];
        let mut said = vec![];
        for (k, q) in qs.iter().enumerate() {
            let n = q.options.len();
            let picks = &v.picks[k];
            let text = v.others[k].read(cx).text();
            let other = picks.contains(&n).then(|| text.trim().to_string());
            let chosen: Vec<usize> = picks.iter().copied().filter(|i| *i < n).collect();
            let a = if q.multi_select {
                Answer::Multi {
                    picks: chosen.clone(),
                    other: other.clone(),
                }
            } else {
                match (chosen.first(), &other) {
                    (Some(i), _) => Answer::Pick(*i),
                    (None, Some(t)) => Answer::Other(t.clone()),
                    (None, None) => {
                        self.flash(format!("「{}」に答えてください", q.question));
                        cx.notify();
                        return;
                    }
                }
            };
            let mut labels: Vec<String> =
                chosen.iter().map(|i| q.options[*i].label.clone()).collect();
            labels.extend(other.filter(|t| !t.is_empty()));
            said.push(format!("{} → {}", q.question, labels.join(", ")));
            answers.push(a);
        }
        match prompt::question_steps(qs, &answers) {
            Ok(steps) => {
                let msg = v.msg.clone();
                self.record_answer(epic_id, format!("質問に答えました: {}", said.join(" / ")));
                self.send_job(agent, msg, steps);
            }
            Err(e) => self.flash(e),
        }
        cx.notify();
    }

    /// 権限の確認の選択肢を押した。
    fn send_permission(
        &mut self,
        agent: &str,
        epic_id: Option<i64>,
        o: &PermOption,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.prompts.get(agent).filter(|v| !v.sent) else {
            return;
        };
        let Found::Permission(p) = &v.found else {
            return;
        };
        let msg = v.msg.clone();
        self.record_answer(
            epic_id,
            format!(
                "権限の確認に答えました（{}）: {} {}",
                o.kind.label(),
                p.tool,
                p.target
            ),
        );
        self.send_job(agent, msg, prompt::permission_steps(o));
        cx.notify();
    }

    fn send_job(&mut self, agent: &str, msg: String, steps: Vec<prompt::Step>) {
        match self.prompts.get_mut(agent) {
            Some(v) if !v.sent => v.sent = true,
            _ => return,
        }
        let _ = self.tx.send(Cmd::Answer(Box::new(Job {
            agent: agent.to_string(),
            msg,
            steps,
        })));
    }

    /// 人間の判断として、やり取りに残す（Epic のときだけ）。
    fn record_answer(&mut self, epic_id: Option<i64>, body: String) {
        if epic_id.is_none() {
            return;
        }
        let _ = self
            .board
            .add_message(&human_msg(epic_id, MessageKind::Judgment, body));
        self.reload();
    }

    /// 答える欄の中身の目印（会話の欄の行を測り直すため。止まっていなければ 0）。
    pub(super) fn prompt_sig(&self, agent: &str) -> u64 {
        let Some(v) = self.prompts.get(agent) else {
            return 0;
        };
        let state = self.answer_state(agent, &v.msg);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(
            &(
                &v.msg,
                format!("{:?}", v.found),
                &v.picks,
                v.sent,
                format!("{state:?}"),
            ),
            &mut h,
        );
        std::hash::Hasher::finish(&h)
    }

    /// 答える欄（止まっていなければ None）。`prefix` は要素の id を分けるため。
    pub(super) fn prompt_card(
        &self,
        agent: &str,
        epic_id: Option<i64>,
        prefix: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let v = self.prompts.get(agent)?;
        let state = self.answer_state(agent, &v.msg);
        // 枠は「表題」「文（body。長ければ枠の中でスクロール）」「答える操作（controls。常に見える）」の順に並べる。
        // 会話の欄の下で高さが足りないときは body だけが縮む（chat.rs の枠が高さの上限を持つ）
        let card = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .max_h_full()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::warn())
            .bg(theme::warn_bg());
        let body_id = SharedString::from(format!("{prefix}-prompt-body"));
        let body = || {
            div()
                .id(body_id.clone())
                .flex()
                .flex_col()
                .gap_2()
                // 高さは中身のまま（flex_1 だと基準の高さが 0 になり、余裕があっても縮む）。足りないときだけ縮んでスクロールする
                .min_h_0()
                .overflow_y_scroll()
        };
        let dim_notice = |id: String, text: &str, cx: &mut Context<Self>| {
            div()
                .text_xs()
                .text_color(theme::dim())
                .child(self.notice(&id, text, cx))
        };
        let title = match &v.found {
            Found::Questions(_) => "claude が質問しています",
            Found::Permission(_) => "Claude がツールの使用許可を求めています",
            Found::Terminal(_) => "claude が確認か選択を待っています",
        };
        let card = card.child(
            div()
                .flex_shrink_0()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::warn())
                .child(title),
        );
        // 送っている途中・送れなかったとき
        let failed = state.as_ref().and_then(|s| s.error.clone());
        if v.sent && failed.is_none() || state.as_ref().is_some_and(|s| s.sending) {
            return Some(
                card.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("答えを送っています…"),
                )
                .into_any_element(),
            );
        }
        let terminal = match (&v.found, &failed) {
            (_, Some(e)) => Some(format!("答えを送るのを途中で止めました（{e}）")),
            (Found::Terminal(why), None) => Some(why.clone()),
            _ => None,
        };
        if let Some(why) = terminal {
            // ボタンで答えられない確認は失敗ではない。TUI の画面で直接答えるよう案内する（↑↓・Enter・文字がそのまま届く）
            let msg =
                (!v.msg.is_empty()).then(|| dim_notice(format!("{prefix}-prompt-msg"), &v.msg, cx));
            let a = agent.to_string();
            return Some(
                card.child(
                    body()
                        .child(div().text_xs().text_color(theme::text()).child(
                            "TUI の画面で答えてください（画面を押すと、↑↓ で選んで Enter で決められます。文字もそのまま打てます）",
                        ))
                        .children(msg)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(format!("ボタンを出していない理由: {why}")),
                        ),
                )
                .child(div().flex().flex_shrink_0().child(button(
                    &format!("{prefix}-prompt-tui"),
                    "TUI で答える",
                    theme::accent(),
                    cx.listener(move |this, _, window, cx| this.answer_in_tui(&a, window, cx)),
                )))
                .into_any_element(),
            );
        }
        let card = match &v.found {
            Found::Questions(qs) => {
                let mut b = body();
                for (k, q) in qs.iter().enumerate() {
                    b = b.child(self.question_block(agent, prefix, k, q, v, cx));
                }
                let a = agent.to_string();
                card.child(b)
                    .child(div().flex().flex_shrink_0().gap_2().child(button(
                        &format!("{prefix}-answer-send"),
                        "答える",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| this.send_answers(&a, epic_id, cx)),
                    )))
            }
            Found::Permission(p) => {
                let target = self.notice(&format!("{prefix}-perm-target"), &p.target, cx);
                let desc = (!p.description.is_empty()).then(|| {
                    div().text_xs().child(self.notice(
                        &format!("{prefix}-perm-desc"),
                        &p.description,
                        cx,
                    ))
                });
                let b = body()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(p.tool.clone()),
                    )
                    .child(
                        div()
                            .p_1()
                            .rounded_md()
                            .bg(theme::input_bg())
                            .font_family(theme::mono())
                            .text_size(px(11.))
                            .child(target),
                    )
                    .children(desc);
                let mut row = div().flex().flex_col().gap_1();
                for o in &p.options {
                    let color = match o.kind {
                        prompt::PermKind::Deny => theme::danger(),
                        prompt::PermKind::Allow => theme::ok(),
                        _ => theme::accent(),
                    };
                    let (a, o2) = (agent.to_string(), o.clone());
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(button(
                                &format!("{prefix}-perm-{}", o.number),
                                o.kind.label(),
                                color,
                                cx.listener(move |this, _, _, cx| {
                                    this.send_permission(&a, epic_id, &o2, cx)
                                }),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(o.text.clone()),
                            ),
                    );
                }
                card.child(b).child(row.flex_shrink_0())
            }
            Found::Terminal(_) => card,
        };
        Some(card.into_any_element())
    }

    fn question_block(
        &self,
        agent: &str,
        prefix: &str,
        k: usize,
        q: &ccc2_relay::Question,
        v: &PromptView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picks = &v.picks[k];
        let n = q.options.len();
        let mut d = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(!q.header.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .max_w(px(160.))
                            .child(chip(&q.header, theme::accent())),
                    )
                })
                .when(q.multi_select, |d| {
                    d.child(chip("複数選べます", theme::dim()))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme::text())
                        .child(self.notice(&format!("{prefix}-q{k}-text"), &q.question, cx)),
                ),
        );
        let mark = |on: bool| match (q.multi_select, on) {
            (true, true) => "☑",
            (true, false) => "☐",
            (false, true) => "◉",
            (false, false) => "○",
        };
        for i in 0..=n {
            let on = picks.contains(&i);
            let (label, desc) = match q.options.get(i) {
                Some(o) => (o.label.clone(), o.description.clone()),
                None => ("その他（自由入力）".to_string(), String::new()),
            };
            let a = agent.to_string();
            let color = if on { theme::accent() } else { theme::dim() };
            d = d.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    // 長い選択肢の名前（パス・URL など）も枠の中で折り返す。説明があるときは名前を幅の半分までにして説明の幅を残す
                    .child(
                        div()
                            .min_w_0()
                            .when(!desc.is_empty(), |d| d.max_w(gpui::relative(0.5)))
                            .child(button(
                                &format!("{prefix}-q{k}-o{i}"),
                                &format!("{} {label}", mark(on)),
                                color,
                                cx.listener(move |this, _, _, cx| this.pick(&a, k, i, cx)),
                            )),
                    )
                    .when(!desc.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(desc),
                        )
                    }),
            );
        }
        if picks.contains(&n) {
            d = d.child(div().flex().child(v.others[k].clone()));
        }
        d.into_any_element()
    }

    /// 左の欄をそのエージェントの TUI の画面にして、キーボードのフォーカスを入れる（そのまま ↑↓・Enter で答えられる）。
    pub(super) fn answer_in_tui(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if agent == launch::MAIN {
            self.side = Side::Main;
        } else if let Some(id) = agent.strip_prefix("epic-").and_then(|n| n.parse().ok()) {
            self.side = Side::Agent(id);
            self.agent_task = None;
        }
        self.show_tui = true;
        self.chat_sig = (0, 0, 0, false);
        let f = self.term.read(cx).focus.clone();
        window.focus(&f, cx);
        cx.notify();
    }

    pub(super) fn dev_pick(&mut self, agent: &str, q: usize, i: usize, cx: &mut Context<Self>) {
        self.pick(agent, q, i, cx);
    }

    /// 画面確認用: 自由入力の欄にフォーカスを入れて文字を入れる（`mark` なら日本語の変換中にする）。
    /// 空なら今の文字を標準エラーに出す。続けて `tui-key enter` などで本物のキーを配れる。
    pub(super) fn dev_other(
        &mut self,
        agent: &str,
        k: usize,
        text: &str,
        mark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self
            .prompts
            .get(agent)
            .and_then(|v| v.others.get(k))
            .cloned()
        else {
            eprintln!("ccc2: answer-other: 自由入力の欄がありません");
            return;
        };
        if text.is_empty() {
            eprintln!("ccc2: answer-other: {:?}", o.read(cx).text());
            return;
        }
        window.focus(&o.focus_handle(cx), cx);
        o.update(cx, |i, cx| {
            if mark {
                gpui::EntityInputHandler::replace_and_mark_text_in_range(
                    i, None, text, None, window, cx,
                );
            } else {
                i.set_text(text, cx);
            }
        });
    }

    /// 画面確認用: エージェントが確認・質問で止まったことにする（実行基盤と中継の代わりに中身を入れる）。
    /// `done` は確認が片付いたことにする（作業中に戻す。Main の会話の欄の表示が「答え済み」になる）。
    /// Epic Agent（`epic-<N>`）のときは、オーケストレーターと同じく確認の記録（参照 `prompt:<N>`）も書く
    /// （Main の会話の欄に出る。epic_prompts.rs）。
    pub(super) fn prompt_demo(&mut self, agent: &str, what: &str) {
        use ccc2_relay::{Choice, Event, Question, ToolDetail};
        if what == "done" {
            if let Some(a) = self.shared.lock().unwrap().agents.get_mut(agent) {
                a.status = Some(ccc2_rt::Status {
                    state: "working".into(),
                    kind: None,
                    msg: None,
                    app: Some("claude-code".into()),
                });
            }
            return;
        }
        let choice = |l: &str, d: &str| Choice {
            label: l.into(),
            description: d.into(),
            preview: false,
        };
        let (kind, detail, name, screen) = match what {
            // long: 確認待ちの文が長いとき（Main session 欄の確認待ちの枠の見た目を確かめる）
            "permission" | "long" => (
                "permission",
                ToolDetail::Target {
                    target: "cargo test -p ccc2".into(),
                    description: "ccc2 のテストを回す".into(),
                },
                "Bash",
                " Bash command\n   cargo test -p ccc2\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for: cargo test *\n   3. No\n",
            ),
            // gutter: 改行を含む質問文（Claude Code は左に │ の線を付けて描く）
            "gutter" => (
                "question",
                ToolDetail::Questions {
                    questions: vec![Question {
                        question: "どの方式で進めますか?\n2 行目の補足です。".into(),
                        header: "方式".into(),
                        options: vec![choice("A 案", "速いが粗い"), choice("B 案", "遅いが丁寧")],
                        multi_select: false,
                    }],
                },
                "AskUserQuestion",
                " ☐ 方式\n\n│ どの方式で進めますか?\n│ 2 行目の補足です。\n\n❯ 1. A 案\n     速いが粗い\n  2. B 案\n     遅いが丁寧\n  3. Type something.\n─────\n  4. Chat about this\n",
            ),
            _ => (
                "question",
                ToolDetail::Questions {
                    questions: vec![
                        Question {
                            question: "どの方式で進めますか?".into(),
                            header: "方式".into(),
                            options: vec![
                                choice("A 案", "速いが粗い"),
                                choice("B 案", "遅いが丁寧"),
                            ],
                            multi_select: false,
                        },
                        Question {
                            question: "どの機能を入れますか?".into(),
                            header: "機能".into(),
                            options: vec![
                                choice("検索", ""),
                                choice("通知", ""),
                                choice("書き出し", ""),
                            ],
                            multi_select: true,
                        },
                    ],
                },
                "AskUserQuestion",
                "どの方式で進めますか?\n❯ 1. A 案\n     速いが粗い\n  2. B 案\n     遅いが丁寧\n  3. Type something.\n─────\n  4. Chat about this\n",
            ),
        };
        let msg = match (&detail, what) {
            (_, "terminal") => "answer: 別の質問 (x · y)".to_string(),
            (_, "long") => format!(
                "answer: Epic #11 で確認が要ります。#9 の記録では、A2 は「判定したモデルに直させず、\
                 レビューの指摘をそのまま採る」フローでした。依頼の文{}\n\n\
                 - 1. 判定の手順\n- 2. 直す範囲\n- 3. 終わりの条件\n",
                "には、判定の手順・直す範囲・終わりの条件を書く必要があります。".repeat(40)
            ),
            (ToolDetail::Questions { questions }, _) => prompt::question_msg(questions),
            _ => "approve Bash: cargo test -p ccc2".to_string(),
        };
        if let Some(epic_id) = launch::epic_id_of_agent(agent) {
            let body = if kind == "question" {
                format!("質問への答えを待っています: {msg}")
            } else {
                format!("権限の確認で止まっています: {msg}")
            };
            let _ = self.board.add_message(
                &crate::msg::ccc_msg(Some(epic_id), MessageKind::Decision, body)
                    .reference(ccc2_board::prompt_reference(epic_id)),
            );
            self.reload_epic_prompts();
        }
        self.streams.inject(
            agent,
            Event::ToolUse {
                id: 1,
                tool_id: format!("demo-{what}"),
                name: name.into(),
                detail,
            },
        );
        self.shared.lock().unwrap().agents.insert(
            agent.to_string(),
            AgentView {
                live: true,
                status: Some(ccc2_rt::Status {
                    state: "blocked".into(),
                    kind: Some(kind.into()),
                    msg: Some(msg),
                    app: Some("claude-code".into()),
                }),
                screen: Some(screen.into()),
                // 実際の Main session と同じく、確認待ちの枠の上に状態の行を出す
                info: Some(crate::statusline::AgentInfo {
                    model: Some("Opus 5.5".into()),
                    context_pct: Some(8.0),
                    cost_usd: Some(1.79),
                    duration_ms: Some(56_520_000),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
    }
}
