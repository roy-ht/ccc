//! 右側の、選んだ要素の詳細（タスク）と、やり取りのタイムライン。

use super::*;

impl BoardApp {
    /// 選んだ要素の詳細。選んでいない（または消えた）ときは None。
    pub(super) fn detail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.sel {
            Sel::None | Sel::Project(_) => None,
            Sel::Task(id) => self.task(id).map(|t| self.task_detail(t, cx)),
            Sel::Change(id) => self
                .board
                .get_change(id)
                .ok()
                .map(|c| self.change_detail(&c, cx)),
            Sel::Bundle(id) => self
                .board
                .get_bundle(id)
                .ok()
                .map(|b| self.bundle_detail(&b, cx)),
        }
    }

    pub(super) fn task_detail(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let id = t.id;
        let agent_name = t.agent_name();
        let agent = self.agents.get(&agent_name).cloned();
        let blocked = agent
            .as_ref()
            .and_then(|a| a.status.as_ref())
            .filter(|s| s.state == "blocked")
            .cloned();
        let live = agent.as_ref().is_some_and(|a| a.live);
        let dir = t.effective_dir().to_string();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("タスク #{id}")),
                    )
                    .child(chip(t.state.label(), state_color(t.state)))
                    .child(div().flex_1())
                    .child(button(
                        "explorer",
                        "Explorer",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.open_explorer(dir.clone(), cx)),
                    ))
                    .when(!t.state.is_finished(), |d| {
                        d.child(button(
                            "cancel",
                            "中止",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.cancel_task(id, cx)),
                        ))
                    })
                    .when(
                        matches!(t.state, TaskState::Failed | TaskState::Cancelled),
                        |d| {
                            d.child(button(
                                "retry",
                                "やり直す",
                                theme::accent(),
                                cx.listener(move |this, _, _, cx| this.retry_task(id, cx)),
                            ))
                        },
                    ),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t.title.clone()),
            )
            .child(meta_row(
                "Project",
                self.task_project(t)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "なし".into()),
            ))
            .child(meta_row(
                "作業場所",
                match &t.machine {
                    Some(h) => format!("{h}:{}", t.cwd),
                    None => short_path(&t.cwd),
                },
            ))
            .when_some(t.workdir.clone(), |d, w| {
                d.child(meta_row("worktree", short_path(&w)))
            })
            .when_some(t.branch.clone(), |d, b| d.child(meta_row("ブランチ", b)))
            .when(!t.depends_on.is_empty(), |d| {
                d.child(meta_row(
                    "依存",
                    t.depends_on
                        .iter()
                        .map(|x| format!("#{x}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                ))
            })
            .child(meta_row(
                "担当",
                match &agent {
                    Some(a) if a.live => format!(
                        "{agent_name}（{}）",
                        agent_activity(Some(a), t).unwrap_or_else(|| "起動中".into())
                    ),
                    Some(_) => format!("{agent_name}（終了）"),
                    None => "まだ起動していません".into(),
                },
            ))
            .child(meta_row(
                "作成",
                format!("{}（{}）", ago(t.created_at), t.created_by),
            ))
            .when_some(agent.as_ref().and_then(|a| a.info.clone()), |d, i| {
                d.child(meta_row("状態", i.summary()))
                    .when_some(i.branch.clone().filter(|_| t.branch.is_none()), |d, b| {
                        d.child(meta_row("ブランチ", b))
                    })
            });

        if let Some(s) = blocked {
            let msg = s
                .msg
                .clone()
                .unwrap_or_else(|| s.kind.clone().unwrap_or_else(|| "確認".into()));
            let an = agent_name.clone();
            let an2 = agent_name.clone();
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::warn())
                    .bg(rgb(0x2e2614))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::warn())
                            .child("権限の確認で止まっています"),
                    )
                    .child(div().child(msg))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "allow",
                                "許可する",
                                theme::ok(),
                                cx.listener(move |this, _, _, _| this.keys(&an, &["enter"])),
                            ))
                            .child(button(
                                "deny",
                                "拒否する",
                                theme::danger(),
                                cx.listener(move |this, _, _, _| this.keys(&an2, &["escape"])),
                            ))
                            .child(button(
                                "peek",
                                "画面を見る",
                                theme::dim(),
                                cx.listener(|this, _, _, cx| {
                                    this.show_screen = true;
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        }

        d = d
            .child(section_title("目的"))
            .child(div().text_color(theme::text()).child(t.goal.clone()));
        if let Some(s) = &t.summary {
            d = d.child(section_title("結果")).child(div().child(s.clone()));
            if let Some(p) = &t.result_path {
                d = d.child(meta_row("詳細", short_path(p)));
            }
        }
        let links = self.links_for_task(id);
        if !links.is_empty() {
            d = d.child(section_title("アカウント連携"));
            for l in links {
                d = d.child(self.link_row(l));
            }
        }
        d = d.child(section_title("やり取り")).child(self.timeline());
        if !t.state.is_finished() {
            d = d
                .child(section_title("担当の Task Agent に指示"))
                .child(div().flex().child(self.instr_input.clone()));
        }

        // エージェントの画面
        if live || agent.as_ref().is_some_and(|a| a.screen.is_some()) {
            let open = self.show_screen;
            let an = agent_name.clone();
            let mut sc = div().flex().flex_col().gap_2().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title("Task Agent の画面"))
                    .child(div().flex_1())
                    .child(button(
                        "toggle-screen",
                        if open { "閉じる" } else { "開く" },
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.show_screen = !this.show_screen;
                            cx.notify();
                        }),
                    )),
            );
            if open {
                let screen = agent
                    .as_ref()
                    .and_then(|a| a.screen.clone())
                    .unwrap_or_default();
                sc = sc
                    .child(screen_box(&screen, 36))
                    .child(key_row(&an, "task", cx));
            }
            d = d.child(sc);
        }
        d.into_any_element()
    }

    pub(super) fn timeline(&self) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        if self.thread.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだありません"),
            );
        }
        for m in &self.thread {
            let who = match m.author.as_str() {
                "human" => "あなた".to_string(),
                "main" => "Main".to_string(),
                "ccc" => "ccc2".to_string(),
                a => a.to_string(),
            };
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .bg(theme::card())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(chip(m.kind.label(), kind_color(m.kind)))
                            .child(div().text_color(theme::dim()).child(who))
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(format!("msg #{}", m.id)),
                            )
                            .child(div().flex_1())
                            .child(div().text_color(theme::muted()).child(ago(m.created_at))),
                    )
                    .child(div().child(m.body.clone())),
            );
        }
        d.into_any_element()
    }
}
