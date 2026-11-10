//! 変更スタック（Change と Bundle）の一覧と、それぞれの詳細。

use super::*;

impl BoardApp {
    pub(super) fn stack_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("stack")
            .flex()
            .flex_col()
            .size_full()
            .p_3()
            .gap_4()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("取り込み済みの判定は 1 分ごとに行います"),
                    )
                    .child(div().flex_1())
                    .child(button(
                        "stack-refresh",
                        "今すぐ確かめる",
                        theme::dim(),
                        cx.listener(|this, _, _, _| {
                            let _ = this.tx.send(Cmd::RefreshStack);
                        }),
                    )),
            );
        if self.stacks.is_empty() {
            root = root.child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::dim())
                    .child("変更スタックは空です。worktree を使った Epic が完了すると、その成果が Change としてここに積まれます。Main session が PR・マージの単位（Bundle）を提案したら、ここで承認します（PR 用ブランチを作るか、分岐元のブランチへマージするかを選べます）。"),
            );
        }
        for rs in &self.stacks {
            let mut changes = div().flex().flex_col().gap_1();
            for c in &rs.changes {
                let id = c.id;
                let selected = self.sel == Sel::Change(id);
                let color = match c.state {
                    ChangeState::Stacked => theme::accent(),
                    ChangeState::Bundled => theme::violet(),
                    ChangeState::Merged => theme::ok(),
                    ChangeState::Dropped => theme::dim(),
                };
                changes = changes.child(
                    div()
                        .id(("change", id as u64))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if selected {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .bg(theme::card())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::card_hover()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select(Sel::Change(id), cx)),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.open_menu(Sel::Change(id), e.position, cx)
                            }),
                        )
                        .child(
                            div()
                                .text_color(theme::dim())
                                .child(format!("Change #{id}")),
                        )
                        .child(chip(c.state.label(), color))
                        .child(div().flex_1().truncate().child(c.title.clone()))
                        .when_some(c.epic_id, |d, t| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(format!("Epic #{t}")),
                            )
                        })
                        .when(c.conflict.is_some(), |d| {
                            d.child(chip("衝突", theme::danger()))
                        }),
                );
            }
            let mut bundles = div().flex().flex_col().gap_1();
            for b in &rs.bundles {
                let id = b.id;
                let selected = self.sel == Sel::Bundle(id);
                let color = match b.state {
                    BundleState::Proposed => theme::warn(),
                    BundleState::Approved => theme::accent(),
                    BundleState::Created | BundleState::Merged => theme::ok(),
                    BundleState::Rejected | BundleState::Failed => theme::danger(),
                };
                bundles = bundles.child(
                    div()
                        .id(("bundle", id as u64))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if selected {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .bg(theme::card())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::card_hover()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select(Sel::Bundle(id), cx)),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.open_menu(Sel::Bundle(id), e.position, cx)
                            }),
                        )
                        .child(
                            div()
                                .text_color(theme::dim())
                                .child(format!("Bundle #{id}")),
                        )
                        .child(chip(b.state.label(), color))
                        .when(b.mode == BundleMode::Merge, |d| {
                            d.child(chip("マージ", theme::violet()))
                        })
                        .child(div().flex_1().truncate().child(b.title.clone()))
                        .child(div().text_xs().text_color(theme::dim()).child(format!(
                                "Change {}",
                                b.change_ids
                                    .iter()
                                    .map(|i| format!("#{i}"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            ))),
                );
            }
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(short_path(&rs.repo)),
                            )
                            .child(chip(&format!("基準 {}", rs.base), theme::dim()))
                            .child(div().text_xs().text_color(theme::muted()).child(format!(
                                "統合ツリー {}",
                                stack::integration_ref(&self.board)
                            ))),
                    )
                    .child(section_title("Change（Epic の成果）"))
                    .child(changes)
                    .child(section_title("Bundle（PR・マージの単位）"))
                    .child(if rs.bundles.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("まだ提案はありません")
                            .into_any_element()
                    } else {
                        bundles.into_any_element()
                    }),
            );
        }
        root
    }

    // ---- 右側 ------------------------------------------------------------

    pub(super) fn change_detail(&self, c: &Change, cx: &mut Context<Self>) -> AnyElement {
        let stat = self.diff_stats.get(&c.id).cloned().unwrap_or_default();
        let repo = c.repo.clone();
        let epic = c.epic_id;
        let id = c.id;
        // 取り下げられるのは積み上げ中の Change だけ（Bundle などの条件は取り下げるときに確かめる）
        let droppable = c.state == ChangeState::Stacked;
        let form = self
            .drop_form
            .as_ref()
            .filter(|(open, _)| *open == id && droppable)
            .map(|(_, r)| r.clone());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("Change #{}", c.id)),
                    )
                    .child(chip(
                        c.state.label(),
                        if c.state == ChangeState::Dropped {
                            theme::dim()
                        } else {
                            theme::accent()
                        },
                    ))
                    .child(div().flex_1())
                    .when(droppable, |d| {
                        d.child(button(
                            "drop-change",
                            if form.is_some() {
                                "取り下げをやめる"
                            } else {
                                "取り下げ…"
                            },
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.toggle_drop_form(id, cx)),
                        ))
                    })
                    .child(button(
                        "explorer",
                        "Explorer",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.open_explorer(repo.clone(), cx)),
                    ))
                    .when_some(epic, |d, t| {
                        d.child(button(
                            "goto-epic",
                            &format!("Epic #{t}"),
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| this.select(Sel::Epic(t), cx)),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(c.title.clone()),
            )
            .child(meta_row("リポジトリ", short_path(&c.repo)))
            .child(meta_row("ブランチ", c.branch.clone()))
            .child(meta_row(
                "範囲",
                format!(
                    "{}..{}",
                    &c.base_rev[..c.base_rev.len().min(8)],
                    &c.head_rev[..c.head_rev.len().min(8)]
                ),
            ))
            .when_some(c.conflict.clone(), |d, f| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::danger())
                        .child(format!("統合ツリーで衝突しています: {f}")),
                )
            })
            .when(c.state == ChangeState::Dropped, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("取り下げた Change です。統合ツリーには入りません。ブランチは残してあります（理由はやり取りの記録にあります）"),
                )
            })
            .when_some(form, |d, reason| {
                d.child(self.drop_section(id, reason, cx))
            })
            .child(section_title("変更の量"))
            .child(screen_box(&stat, 30))
            .child(section_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }

    /// 取り下げの欄。理由を書いたら、確認してから取り下げる。
    fn drop_section(&self, id: i64, reason: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::danger())
            .child(section_title("取り下げる"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("取り下げた Change は統合ツリーから外れ、後ろの Change の衝突がこれによるものなら解けます。ブランチは消しません。提案中の Bundle からは外します。"),
            );
        match reason {
            None => {
                d = d
                    .child(div().flex().child(self.drop_input.clone()))
                    .child(div().flex().child(button(
                        "drop-next",
                        "確認へ",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| {
                            let r = this.drop_input.read(cx).text();
                            this.ask_drop(id, r, cx)
                        }),
                    )));
            }
            Some(r) => {
                d = d
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Change #{id} を取り下げます。よろしいですか？")),
                    )
                    .child(meta_row("理由", r))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "drop-confirm",
                                "取り下げる",
                                theme::danger(),
                                cx.listener(|this, _, _, cx| this.confirm_drop(cx)),
                            ))
                            .child(button(
                                "drop-back",
                                "理由を書き直す",
                                theme::dim(),
                                cx.listener(move |this, _, _, cx| {
                                    this.drop_form = Some((id, None));
                                    cx.notify();
                                }),
                            )),
                    );
            }
        }
        d.into_any_element()
    }

    pub(super) fn bundle_detail(&self, b: &Bundle, cx: &mut Context<Self>) -> AnyElement {
        let id = b.id;
        let proposed = b.state == BundleState::Proposed;
        // 失敗したもの（衝突・未コミットの変更でマージを中止したなど）は、直してからもう一度承認できる
        let decidable = proposed || b.state == BundleState::Failed;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("Bundle #{id}")),
                    )
                    .child(chip(b.state.label(), theme::warn()))
                    .child(div().flex_1())
                    .when(decidable, |d| {
                        d.child(button(
                            "approve-pr",
                            "承認して PR 用ブランチを作る",
                            if b.mode == BundleMode::Pr {
                                theme::ok()
                            } else {
                                theme::dim()
                            },
                            cx.listener(move |this, _, _, cx| {
                                this.approve_bundle(id, BundleMode::Pr, cx)
                            }),
                        ))
                        .child(button(
                            "approve-merge",
                            "承認して分岐元へマージ",
                            if b.mode == BundleMode::Merge {
                                theme::ok()
                            } else {
                                theme::dim()
                            },
                            cx.listener(move |this, _, _, cx| {
                                this.approve_bundle(id, BundleMode::Merge, cx)
                            }),
                        ))
                    })
                    .when(proposed, |d| {
                        d.child(button(
                            "reject",
                            "却下",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.decide_bundle(id, false, cx)),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(b.title.clone()),
            )
            .child(meta_row("リポジトリ", short_path(&b.repo)))
            .child(meta_row(
                "Change",
                b.change_ids
                    .iter()
                    .map(|i| format!("#{i}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            ))
            .child(meta_row(
                "提案",
                format!(
                    "{}（{}）{}",
                    ago(b.created_at),
                    b.created_by,
                    if b.auto { "・自動" } else { "" }
                ),
            ))
            .child(meta_row(
                "承認したら",
                match b.mode {
                    BundleMode::Pr => "PR 用ブランチを作る（push と PR の作成は人間の許可を得て Main session が行う）".to_string(),
                    BundleMode::Merge => format!(
                        "分岐元のブランチ（{}）へ直接マージする。衝突したら何も変えずに中止する",
                        stack::base_name(&self.board, &b.repo)
                    ),
                },
            ))
            .when_some(b.branch.clone(), |d, br| {
                d.child(meta_row(
                    if b.mode == BundleMode::Merge {
                        "マージ先"
                    } else {
                        "ブランチ"
                    },
                    br,
                ))
            })
            .when(!b.note.is_empty(), |d| {
                d.child(section_title("説明"))
                    .child(div().child(b.note.clone()))
            })
            .when_some(b.result.clone(), |d, r| {
                d.child(section_title("結果"))
                    .child(div().text_color(theme::dim()).child(r))
            })
            .child(section_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }
}
