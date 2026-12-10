//! 左のパネル: Main session との会話・最近の動き・ccc2 の記録。

use super::text_select::{CELL, LINE, TextArea};
use super::*;

impl BoardApp {
    /// 左のパネル: 最近の動き（Task Board のメッセージ）。
    pub(super) fn activity_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        if self.recent.is_empty() {
            d = d.child(div().text_color(theme::dim()).child(self.side_text(
                "まだありません",
                LINE,
                false,
            )));
        }
        for m in self.recent.iter().take(60) {
            let label = m.epic_id.map(|t| format!("#{t}")).unwrap_or_default();
            let epic = m.epic_id;
            d = d.child(
                div()
                    .id(("recent", m.id as u64))
                    .flex()
                    .items_start()
                    .gap_2()
                    .p_1()
                    .rounded_md()
                    .when(epic.is_some(), |d| {
                        d.cursor_pointer().hover(|d| d.bg(theme::card_hover()))
                    })
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        // なぞって文字を選んだとき・番号のリンクを押したときは、行を開かない
                        // （リンクは欄の側で開く。text_select.rs）
                        if let Some(t) = epic
                            && !this.press_taken(TextArea::Side, e.position())
                        {
                            this.select(Sel::Epic(t), cx)
                        }
                    }))
                    .child(
                        div()
                            .w(px(36.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(self.side_text(label, LINE, false)),
                    )
                    .child(chip(m.kind.label(), kind_color(m.kind)))
                    .child(
                        // 3 行までを高さで切る（gpui の line_clamp は最後の行に残りを詰めて右端で切れる。
                        // components.rs の知らせと同じやり方）
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .line_height(px(18.))
                            .max_h(px(18. * 3.))
                            .overflow_hidden()
                            .child(self.side_text(&m.body, CELL, true)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(self.side_text(ago(m.created_at), CELL, false)),
                    ),
            );
        }
        self.side_frame("作業履歴", d.into_any_element(), cx)
    }

    /// 左のパネル: ccc2 自身の記録（エージェントの起動・送信など）。
    pub(super) fn log_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div().flex().flex_col().gap_1();
        if self.log.is_empty() {
            d = d.child(div().text_color(theme::dim()).child(self.side_text(
                "まだありません",
                LINE,
                false,
            )));
        }
        for (t, s) in &self.log {
            d = d.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_color(theme::muted())
                            .child(self.side_text(ago(*t), LINE, false)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme::dim())
                            .child(self.side_text(s, CELL, false)),
                    ),
            );
        }
        self.side_frame("アプリログ", d.into_any_element(), cx)
    }

    /// 左のパネル: Epic Agent に直接話す（その Epic Agent の画面と入力欄）。
    pub(super) fn agent_panel(&self, epic_id: i64, cx: &mut Context<Self>) -> AnyElement {
        let epic = self.epic(epic_id).cloned();
        let name = format!("epic-{epic_id}");
        let agent = self.agents.get(&name).cloned();
        let held = self.held.contains_key(&name);
        let (label, color) = match &agent {
            Some(a) if a.live => agent_state(a, held),
            Some(_) => ("停止", theme::danger()),
            None => ("未起動", theme::dim()),
        };
        let screen = agent
            .as_ref()
            .and_then(|a| a.screen.clone())
            .unwrap_or_default();
        let pcolor = epic
            .as_ref()
            .and_then(|e| self.epic_project(e))
            .map_or(theme::border(), |p| rgb(p.color));
        let target = self.agent_task.map(|n| format!("#{epic_id}.{n}"));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .min_w_0()
                            .truncate()
                            .child(agent_title(
                                epic.as_ref()
                                    .and_then(|e| self.epic_project(e))
                                    .map(|p| p.name.as_str()),
                                epic_id,
                            )),
                    )
                    .child(chip(label, color))
                    .child(div().flex_1())
                    .child(self.tui_toggle("agent-tui", cx))
                    .child(self.stop_button(&name, "agent", agent.as_ref(), cx))
                    .child(button(
                        "agent-back",
                        "Main に戻る",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| {
                            this.side = Side::Main;
                            this.agent_task = None;
                            cx.notify();
                        }),
                    )),
            )
            .when_some(epic.as_ref(), |d, e| {
                d.child(
                    div()
                        .id("agent-epic-title")
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(theme::dim())
                        .truncate()
                        .tooltip(text_tip(e.display_title()))
                        .child(e.display_title()),
                )
            })
            .when_some(background_box("agent-bg", agent.as_ref(), held), |d, b| {
                d.child(b)
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mx_3()
                    .pl(px(3.))
                    .rounded_md()
                    .bg(pcolor)
                    .child(if self.show_tui {
                        self.tui_view(&name, &screen, cx)
                    } else {
                        self.chat_view(&name, cx)
                    }),
            )
            .when(self.show_tui, |d| {
                d.child(div().px_3().pt_2().child(key_row(&name, "agent", cx)))
            })
            .when_some(self.stop_bar(&name, "agent", cx), |d, b| d.child(b))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .when_some(target, |d, t| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(chip(&format!("対象: Task {t}"), theme::violet()))
                                .child(div().flex_1())
                                .child(button(
                                    "agent-task-clear",
                                    "対象を解除",
                                    theme::dim(),
                                    cx.listener(|this, _, _, cx| {
                                        this.agent_task = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_1()
                            .child(div().flex_1().min_w_0().child(self.agent_input.clone()))
                            .child(self.skill_button(skill_pick::SkillBox::Agent, cx)),
                    )
                    .child(self.skill_suggest(skill_pick::SkillBox::Agent, cx)),
            )
            .into_any_element()
    }

    /// 「止める」ボタン（作業中・確認待ちのときに Esc を送り、送信待ちを保留する）。
    /// 止めた後は「止めた状態を解く」になる。
    fn stop_button(
        &self,
        agent: &str,
        prefix: &str,
        view: Option<&AgentView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = agent.to_string();
        if self.held.contains_key(agent) {
            return button(
                &format!("{prefix}-release"),
                "再開する",
                theme::accent(),
                cx.listener(move |this, _, _, cx| this.release_agent(&name, cx)),
            )
            .into_any_element();
        }
        // 止まっているときは押しても何も起きないので、「止める」を出さない
        if !view.is_some_and(|a| a.live) {
            return div().into_any_element();
        }
        button(
            &format!("{prefix}-stop"),
            "止める",
            theme::warn(),
            cx.listener(move |this, _, _, cx| this.stop_agent(&name, cx)),
        )
        .into_any_element()
    }

    /// 止めているとき・送信待ちがあるときに、入力欄の上に出す欄。
    /// 送信待ちの指示を 1 件ずつ取り消せる（エージェントにまだ届いていないものだけ）。
    fn stop_bar(&self, agent: &str, prefix: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let held = self.held.get(agent).copied();
        let items = self.outbox.get(agent).cloned().unwrap_or_default();
        if held.is_none() && items.is_empty() {
            return None;
        }
        let head = match held {
            Some(at) => format!(
                "止めています（{}）。次の指示を送るか「再開する」を押すまで、送信待ちは送りません。バックグラウンド処理は止めていません",
                ago(at)
            ),
            None if agent == launch::MAIN && items.iter().all(|i| i.human) => {
                "まだ Main に渡していない入力（残り時間の間は、取り消して入力欄に戻せます）".into()
            }
            None => {
                "まだエージェントに届いていない指示（確認待ち・起動中などで送れていない）".into()
            }
        };
        // Main session の「再開する」は見出しから外したので、ここに出す（Epic Agent は見出しにある）
        let resume = (held.is_some() && agent == launch::MAIN).then(|| {
            button(
                &format!("{prefix}-release"),
                "再開する",
                theme::accent(),
                cx.listener(|this, _, _, cx| this.release_agent(launch::MAIN, cx)),
            )
        });
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .mx_3()
            .mt_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(if held.is_some() {
                theme::warn()
            } else {
                theme::border()
            })
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(if held.is_some() {
                                theme::warn()
                            } else {
                                theme::dim()
                            })
                            .child(head),
                    )
                    .children(resume),
            );
        for i in items.iter().take(5) {
            let id = i.id;
            // Main session への人間の入力: 残り時間と「取り消す」（入力欄に戻す）「今すぐ渡す」（correct.rs）
            if agent == launch::MAIN && i.human {
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(self.unread_chip(i))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text())
                                .child(ccc2_board::text::flatten(
                                    &ccc2_board::topic::strip_tag(&i.text),
                                    120,
                                )),
                        )
                        .child(self.unread_actions(i, cx)),
                );
                continue;
            }
            d = d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(chip("送信待ち", theme::warn()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(ccc2_board::text::flatten(&i.text, 120)),
                    )
                    .child(button(
                        &format!("{prefix}-cancel-{id}"),
                        "取り消す",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.cancel_outbox(id, cx)),
                    )),
            );
        }
        if items.len() > 5 {
            d = d.child(
                div()
                    .text_color(theme::muted())
                    .child(format!("ほか {} 件", items.len() - 5)),
            );
        }
        Some(d.into_any_element())
    }

    /// 会話と TUI の表示の切り替え（2 つを並べ、今の表示を塗る。押すと切り替わる）。
    fn view_toggle(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let show = self.show_tui;
        let seg = |label: &'static str, on: bool| {
            let mut bg = theme::accent();
            bg.a = 0.2;
            div()
                .px(px(7.))
                .py(px(2.))
                .text_xs()
                .when(on, |d| d.bg(bg).text_color(theme::accent()))
                .when(!on, |d| d.text_color(theme::dim()))
                .child(label)
        };
        div()
            .id(id)
            .flex_shrink_0()
            .flex()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .overflow_hidden()
            .cursor_pointer()
            .child(seg("会話", !show))
            .child(seg("TUI", show))
            .tooltip(text_tip(if show {
                "会話の表示に切り替える"
            } else {
                "TUI の表示に切り替える"
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.show_tui = !show;
                this.chat_sig = (0, 0, 0, false);
                cx.notify();
            }))
            .into_any_element()
    }

    /// 会話と TUI の画面の切り替え。
    fn tui_toggle(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let show = self.show_tui;
        button(
            id,
            if show { "会話" } else { "TUI" },
            theme::dim(),
            cx.listener(move |this, _, _, cx| {
                this.show_tui = !show;
                this.chat_sig = (0, 0, 0, false);
                cx.notify();
            }),
        )
        .into_any_element()
    }

    pub(super) fn main_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = self.agents.get(launch::MAIN).cloned();
        let held = self.held.contains_key(launch::MAIN);
        let (label, color) = match &main {
            Some(a) if a.live => agent_state(a, held),
            Some(_) => ("停止", theme::danger()),
            None => ("未起動", theme::dim()),
        };
        let screen = main
            .as_ref()
            .and_then(|a| a.screen.clone())
            .unwrap_or_default();
        let blocked = main
            .as_ref()
            .and_then(|a| a.status.as_ref())
            .filter(|s| s.state == "blocked")
            .cloned();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Main"))
                    .child(chip(label, color))
                    .child(focus_chip(self.focus.as_ref()))
                    // 送信待ちの数は、入力欄の上の送信待ちの欄に出す（見出しに出すと、狭い欄で見出しが 2 行になる）
                    .child(div().flex_1())
                    // 会話と TUI の切り替え（前に「止める」があった場所。止めるのは入力欄の ✎ の「訂正」の欄から。correct.rs）
                    .child(self.view_toggle("main-view", cx))
                    // 再起動・記憶の削除はあまり使わないので、1 つのメニュー（☰）にまとめる
                    .child(self.main_menu(cx)),
            )
            .when_some(main.as_ref().and_then(|a| a.info.clone()), |d, i| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(theme::dim())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(main_info_line(&i)),
                )
            })
            .when_some(background_box("main-bg", main.as_ref(), held), |d, b| {
                d.child(b)
            })
            .when_some(blocked, |d, s| {
                // 答えるボタンは会話の欄の下に出す（answer.rs）
                // 長い文は欄の幅で折り返して数行で省き、「全文を見る」で広げる（components::notice_text）
                let msg = s.msg.unwrap_or_else(|| "確認".into());
                d.child(
                    div()
                        .flex_shrink_0()
                        .min_w_0()
                        .mx_3()
                        .mb_2()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::warn())
                        .text_xs()
                        .child(div().text_color(theme::warn()).child(if self.show_tui {
                            "確認待ち（TUI の画面を押して、↑↓・Enter で答えられます）"
                        } else {
                            "確認待ち（会話の欄の下で答えられます）"
                        }))
                        .child(self.notice("main-blocked", &msg, cx)),
                )
            })
            // 会話を Project で絞り込むチップ（chat_filter.rs）
            .when(!self.show_tui, |d| d.child(self.chat_filter_bar(cx)))
            .child(
                // 今の対象の Project は見出しの「対象: …」の札で示す（会話の応答ごとの左端の線は chat.rs）
                div().flex_1().min_h_0().mx_3().child(if self.show_tui {
                    self.tui_view(launch::MAIN, &screen, cx)
                } else {
                    self.chat_view(launch::MAIN, cx)
                }),
            )
            .when(self.show_tui, |d| {
                d.child(div().px_3().pt_2().child(key_row(launch::MAIN, "main", cx)))
            })
            .when_some(self.stop_bar(launch::MAIN, "main", cx), |d, b| d.child(b))
            .when_some(self.correct_panel(cx), |d, b| d.child(b))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .when_some(self.ask, |d, target| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                // 対象の名前（Epic のタイトルなど）が長くても、ボタンを押し出さず折り返す
                                .child(div().min_w_0().child(chip(
                                    &format!("質問の対象: {}", self.sel_label(target)),
                                    theme::violet(),
                                )))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme::dim())
                                        .child("答えはその要素の「やり取り」にも残ります"),
                                )
                                .child(button(
                                    "ask-clear",
                                    "対象を解除",
                                    theme::dim(),
                                    cx.listener(|this, _, _, cx| {
                                        this.ask = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .when_some(
                        self.ask.is_none().then(|| self.chat_send_hint()).flatten(),
                        |d, hint| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .truncate()
                                    .child(hint),
                            )
                        },
                    )
                    .when_some(self.correcting_bar(cx), |d, b| d.child(b))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_1()
                            .child(self.main_input_box(cx))
                            .child(self.skill_button(skill_pick::SkillBox::Main, cx)),
                    )
                    .child(self.skill_suggest(skill_pick::SkillBox::Main, cx)),
            )
    }
}

/// 色の上に置く文字の色（明るい色なら黒、暗い色なら白）。
pub(super) fn on_color(c: Rgba) -> Rgba {
    let l = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    if l > 0.55 {
        rgb(0x1a1a1a)
    } else {
        rgb(0xffffff)
    }
}

/// Main session が今どの Project について動いているかの印。
pub(super) fn focus_chip(focus: Option<&(Project, i64)>) -> AnyElement {
    match focus {
        // Project の色で塗る。文字は色の明るさで黒か白にする（どのテーマでも読めるように）
        Some((p, at)) => {
            let c = rgb(p.color);
            let fg = on_color(c);
            let mut sub = fg;
            sub.a = 0.75;
            div()
                .flex()
                .items_center()
                .gap_1()
                // Project の名前が長いときは名前を … で切り、欄の幅を超えない
                .min_w_0()
                .px(px(6.))
                .py(px(1.))
                .rounded_md()
                .text_xs()
                .bg(c)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(fg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("対象: {}", p.name)),
                )
                .child(div().flex_none().text_color(sub).child(ago(*at)))
                .into_any_element()
        }
        None => chip("対象: 未指定", theme::dim()).into_any_element(),
    }
}

/// 左のパネル（最近の動き・ccc2 の記録）の枠。
impl BoardApp {
    /// 左のパネルの枠（見出しと、スクロールする中身）。中身の文字は選んでコピーできる（text_select.rs）。
    pub(super) fn side_frame(
        &self,
        title: &str,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                self.selectable_frame(
                    TextArea::Side,
                    div()
                        .id(SharedString::from(format!("side-body-{title}")))
                        .flex_1()
                        .min_h_0()
                        .px_3()
                        .pb_3()
                        .overflow_y_scroll(),
                    cx,
                )
                .child(body),
            )
            .into_any_element()
    }
}

impl BoardApp {
    /// 長くなりうる知らせの文（`components::notice_text`）。広げたかどうかは id ごとに覚え、文が変わったら省いた表示に戻す。
    pub(super) fn notice(&self, id: &str, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let open = self.notice_open.get(id).is_some_and(|t| t == text);
        let (key, value) = (id.to_string(), text.to_string());
        notice_text(
            id,
            text,
            open,
            cx.listener(move |this, _, _, cx| {
                if open {
                    this.notice_open.remove(&key);
                } else {
                    this.notice_open.insert(key.clone(), value.clone());
                }
                cx.notify();
            }),
        )
    }
}

/// Epic Agent の欄の表題（「Project / Epic #n」。Project に属さない Epic は「Epic #n」）。
pub(super) fn agent_title(project: Option<&str>, epic_id: i64) -> String {
    match project {
        Some(p) => format!("{p} / Epic #{epic_id}"),
        None => format!("Epic #{epic_id}"),
    }
}

impl BoardApp {
    /// Main の欄の右上のメニュー（☰）。押すと TUI の表示の切り替え・中断（Esc を送る）・再起動・直近の会話の記憶を消すを出す。
    fn main_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.main_menu_open;
        let entry =
            |id: &str, label: &str| menu_item(id, label.to_string(), true).whitespace_nowrap();
        div()
            .relative()
            .flex_shrink_0()
            .child(button(
                "main-menu",
                "☰",
                if open { theme::accent() } else { theme::dim() },
                cx.listener(|this, _, _, cx| {
                    this.main_menu_open = !this.main_menu_open;
                    cx.notify();
                }),
            ))
            .when(open, |d| {
                // 下の会話の欄より後に描くよう deferred にする（そのままだと会話の欄の下に隠れる）
                d.child(
                    gpui::deferred(
                        menu_panel(px(220.))
                            .absolute()
                            .top(px(28.))
                            .right_0()
                            .child(entry("main-menu-restart", "再起動").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.main_menu_open = false;
                                    let _ = this.tx.send(Cmd::RestartMain);
                                    cx.notify();
                                },
                            )))
                            .child(
                                entry("main-menu-clear-recall", "直近の会話の記憶を削除…")
                                    .text_color(theme::danger())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_clear_recall(window, cx)
                                    })),
                            )
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.main_menu_open = false;
                                cx.notify();
                            })),
                    )
                    .with_priority(1),
                )
            })
            .into_any_element()
    }
}

/// 会話欄の見出しの下に出す、待っている裏の作業の一覧（無ければ出さない）。
/// ターンを終えて待っているときは「入力は要りません」と添え、入力待ちと見分けられるようにする。
fn background_box(id: &'static str, agent: Option<&AgentView>, held: bool) -> Option<AnyElement> {
    let a = agent.filter(|a| a.live && !a.background.is_empty())?;
    let waiting = agent_state(a, held).0 == BG_WAIT;
    let now = ccc2_board::now_ms();
    let title = if waiting {
        format!(
            "{BG_WAIT}（{} 件。終われば Claude Code が自動で再開するので、入力は要りません）",
            a.background.len()
        )
    } else {
        format!("残っているバックグラウンド処理 {} 件", a.background.len())
    };
    let mut d = div()
        .id(id)
        .flex_shrink_0()
        .min_w_0()
        .mx_3()
        .mb_2()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme::teal())
        .text_xs()
        .child(div().text_color(theme::teal()).child(title));
    for t in &a.background {
        d = d.child(
            div()
                .text_color(theme::dim())
                .child(format!("・{}", background_line(t, now))),
        );
    }
    Some(d.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::agent_title;

    #[test]
    fn agent_title_shows_project_and_epic() {
        assert_eq!(agent_title(Some("ccc"), 18), "ccc / Epic #18");
        assert_eq!(agent_title(None, 3), "Epic #3");
    }
}
