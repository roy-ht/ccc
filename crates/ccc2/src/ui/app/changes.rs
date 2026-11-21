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
            .when(!self.stacks.is_empty(), |d| {
                d.child(self.stack_filter_bar(cx))
            })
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
                    .child("変更スタックは空です。worktree を使った Epic が完了すると、その成果が Change としてここに積まれます。Main session が PR・マージの単位（Bundle）を提案したら、ここで承認します（PR 用ブランチを作るか、分岐元のブランチへマージするかを選べます）。Change をチェックボックスで選んで、自分で Bundle を作ることもできます。"),
            );
        }
        // Project 名でまとめる（stack_groups。Bundle はリポジトリごとなので、まとまりの中はリポジトリの枠のまま）
        // 絞り込みで何も見えなくなったリポジトリ・まとまりは出さない（隠れた件数は一番上の欄に出る）
        let filter = self.stack_filter;
        let mut shown_any = false;
        for (pids, idx) in stack_groups(&self.stacks, &self.epics, &self.projects) {
            // ボードの未取り込みのマークから開いたときは、その Project のまとまりだけを出す
            if !self.stack_project.is_none_or(|pid| pids.contains(&pid)) {
                continue;
            }
            let repos: Vec<(&RepoStack, stack_filter::Visible)> = idx
                .into_iter()
                .map(|i| &self.stacks[i])
                .map(|rs| (rs, filter.visible(rs)))
                .filter(|(_, v)| !v.bundles.is_empty() || !v.changes.is_empty())
                .collect();
            if repos.is_empty() {
                continue;
            }
            shown_any = true;
            root = root.child(self.stack_group_head(&pids));
            for (rs, v) in repos {
                // Bundle を先に、含まれる Change をその下に入れ子にして並べる
                // （入れ子の Change は Bundle に付いていく。Change 自身の状態では絞らない）
                let mut bundles = div().flex().flex_col().gap_2();
                for b in &v.bundles {
                    bundles = bundles.child(self.bundle_card(b, &rs.changes, cx));
                }
                let mut changes = div().flex().flex_col().gap_1();
                for c in &v.changes {
                    // Change 側には、所属する Bundle を出す
                    let owners: Vec<&Bundle> = rs
                        .bundles
                        .iter()
                        .filter(|b| b.change_ids.contains(&c.id))
                        .collect();
                    changes = changes.child(self.change_row(c, &owners, false, cx));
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
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme::dim())
                                        .child(format!("リポジトリ {}", short_path(&rs.repo))),
                                )
                                .child(chip(
                                    &format!(
                                        "基準 {}",
                                        if rs.bases.is_empty() {
                                            "?".to_string()
                                        } else {
                                            rs.bases.join("・")
                                        }
                                    ),
                                    theme::dim(),
                                ))
                                .child(div().text_xs().text_color(theme::muted()).child(format!(
                                    "統合ツリー {}",
                                    stack::integration_ref(&self.board, "<基準のブランチ>")
                                ))),
                        )
                        .child(section_title(
                            "Bundle（PR・マージの単位）と、含まれる Change",
                        ))
                        .child(if v.bundles.is_empty() {
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(if rs.bundles.is_empty() {
                                    "まだ提案はありません".to_string()
                                } else {
                                    format!(
                                        "絞り込みで見せる状態の Bundle はありません（{} 件が隠れています）",
                                        v.hidden.bundles
                                    )
                                })
                                .into_any_element()
                        } else {
                            bundles.into_any_element()
                        })
                        .child(section_title("Change（Epic の成果）"))
                        .child(self.pick_bar(&rs.repo, cx))
                        .child(if v.changes.is_empty() {
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(format!(
                                    "絞り込みで見せる状態の Change はありません（{} 件が隠れています）",
                                    v.hidden.changes
                                ))
                                .into_any_element()
                        } else {
                            changes.into_any_element()
                        }),
                );
            }
        }
        if !self.stacks.is_empty() && !shown_any {
            root = root.child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::dim())
                    .child(if self.stack_project.is_some() {
                        "この Project には、絞り込みで見せる状態のものはありません。一番上の欄で、見せる状態にチェックを入れるか、Project の絞り込みを解除してください。"
                    } else {
                        "絞り込みで見せる状態のものはありません。一番上の欄で、見せる状態にチェックを入れてください。"
                    }),
            );
        }
        root
    }

    /// 変更スタックの一番上の、状態による絞り込みの欄。
    /// 項目ごとにチェックボックスと件数（Bundle・Change）を出し、隠れている件数を右に出す。
    /// Change を選ぶチェックボックス（行の左）と取り違えないよう、「表示する状態」の見出しを付けた枠にまとめ、
    /// 丸みのある札の形にする。
    fn stack_filter_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let f = self.stack_filter;
        let counts = stack_filter::counts(self.stacks_in_view());
        let hidden: usize = stack_filter::Kind::ALL
            .iter()
            .zip(counts.iter())
            .filter(|(k, _)| !f.shows(**k))
            .map(|(_, n)| n.total())
            .sum();
        let mut bar = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::dim())
                    .child("表示する状態"),
            );
        for (k, n) in stack_filter::Kind::ALL.into_iter().zip(counts) {
            let on = f.shows(k);
            let detail = if n.bundles > 0 && n.changes > 0 {
                format!("Bundle {}・Change {}", n.bundles, n.changes)
            } else if n.bundles > 0 {
                format!("Bundle {}", n.bundles)
            } else {
                format!("Change {}", n.changes)
            };
            bar = bar.child(
                div()
                    .id(("stack-filter", k as u64))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { theme::accent() } else { theme::border() })
                    .when(on, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_stack_filter(k, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(14.))
                            .rounded_sm()
                            .border_1()
                            .border_color(if on { theme::accent() } else { theme::dim() })
                            .when(on, |d| d.bg(theme::accent()).text_color(theme::card()))
                            .text_xs()
                            .child(if on { "✓" } else { "" }),
                    )
                    .child(div().text_sm().child(k.label()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if n.total() == 0 {
                                theme::muted()
                            } else {
                                theme::dim().into()
                            })
                            .child(detail),
                    ),
            );
        }
        bar = bar.child(div().flex_1());
        if let Some(p) = self.stack_project.and_then(|id| self.project(id)) {
            bar = bar.child(
                div()
                    .id("stack-project")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme::accent())
                    .bg(theme::card_selected())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(rgb(p.color)))
                    .child(div().text_sm().child(format!("Project {} だけ", p.name)))
                    .child(div().text_xs().text_color(theme::dim()).child("✕ 解除"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_stack_for(None, cx))),
            );
        }
        if hidden > 0 {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(theme::warn())
                    .child(format!("{hidden} 件が隠れています")),
            );
        }
        if !f.is_default() {
            bar = bar.child(button(
                "stack-filter-reset",
                "既定に戻す",
                theme::dim(),
                cx.listener(|this, _, _, cx| this.reset_stack_filter(cx)),
            ));
        }
        bar.into_any_element()
    }

    /// 変更スタックの画面に出すリポジトリ（Project で絞り込んでいればその Project のものだけ）。
    fn stacks_in_view(&self) -> Vec<&RepoStack> {
        let Some(pid) = self.stack_project else {
            return self.stacks.iter().collect();
        };
        stack_groups(&self.stacks, &self.epics, &self.projects)
            .into_iter()
            .filter(|(pids, _)| pids.contains(&pid))
            .flat_map(|(_, idx)| idx)
            .map(|i| &self.stacks[i])
            .collect()
    }

    /// 変更スタックの、Project のまとまりの見出し（ボードの Project の見出しと同じ色の印と表題）。
    fn stack_group_head(&self, pids: &[i64]) -> AnyElement {
        let ps: Vec<&Project> = pids.iter().filter_map(|id| self.project(*id)).collect();
        let color = ps.first().map_or(theme::dim(), |p| rgb(p.color));
        let title = if ps.is_empty() {
            "Project なし".to_string()
        } else {
            ps.iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(" ・ ")
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .mt_1()
            .child(div().w(px(4.)).h(px(18.)).rounded_sm().bg(color))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(title),
            )
            .when(ps.len() > 1, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("（1 つのリポジトリを複数の Project が使っています）"),
                )
            })
            .into_any_element()
    }

    /// Change の一覧の上の、選択の欄（選んでいる件数・選択の解除・選んだ Change への操作）。
    fn pick_bar(&self, repo: &str, cx: &mut Context<Self>) -> AnyElement {
        let here = self.picked_repo() == Some(repo);
        let n = self.picked.len();
        let bar = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if here && n > 0 {
                theme::accent()
            } else {
                theme::border()
            });
        if n == 0 {
            return bar
                .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(
                    "チェックボックスで Change を選ぶと、まとめて Bundle にできます（積み上げ中・PR 準備済みの Change だけ。取り込み済み・取り下げた Change は選べません）",
                ))
                .into_any_element();
        }
        if !here {
            return bar
                .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(format!(
                    "別のリポジトリで {n} 件選んでいます（Bundle はリポジトリごとなので、ここの Change は一緒に選べません）"
                )))
                .child(button(
                    "pick-clear-other",
                    "選択を解除",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| this.clear_picked(cx)),
                ))
                .into_any_element();
        }
        let ids: Vec<String> = self.picked.iter().map(|i| format!("#{i}")).collect();
        let mut col = div().flex().flex_col().gap_2().child(
            bar.child(chip(&format!("{n} 件選択中"), theme::accent()))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("Change {}", ids.join("・"))),
                )
                .child(button(
                    "pick-clear",
                    "選択を解除",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| this.clear_picked(cx)),
                ))
                .child(button(
                    "pick-bundle",
                    if self.bundle_form.is_some() {
                        "Bundle にするのをやめる"
                    } else {
                        "Bundle にする…"
                    },
                    theme::ok(),
                    cx.listener(|this, _, _, cx| this.toggle_bundle_form(cx)),
                )),
        );
        if let Some(mode) = self.bundle_form {
            col = col.child(self.bundle_form_view(n, mode, cx));
        }
        col.into_any_element()
    }

    /// 選んだ Change から Bundle を作る欄（タイトルと、行うこと = mode）。
    fn bundle_form_view(&self, n: usize, mode: BundleMode, cx: &mut Context<Self>) -> AnyElement {
        let pick = |key: &'static str, label: &'static str, m: BundleMode| {
            button(
                key,
                &format!("{}{label}", if mode == m { "● " } else { "○ " }),
                if mode == m { theme::ok() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| {
                    this.bundle_form = Some(m);
                    cx.notify();
                }),
            )
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::ok())
            .child(section_title(&format!("選んだ {n} 件の Change を Bundle にする")))
            .child(div().flex().child(self.bundle_title.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().text_color(theme::dim()).child("行うこと"))
                    .child(pick("bundle-mode-pr", "PR 用ブランチを作る", BundleMode::Pr))
                    .child(pick(
                        "bundle-mode-merge",
                        "分岐元のブランチへマージする",
                        BundleMode::Merge,
                    )),
            )
            .child(div().text_xs().text_color(theme::dim()).child(
                "画面で作った Bundle は、人間の判断として承認済みで作ります。作るとすぐに、選んだことを行います（マージは衝突したら何も変えずに失敗になり、同じ Bundle のまま再挑戦できます）。",
            ))
            .child(
                div().flex().gap_2().child(button(
                    "bundle-create",
                    match mode {
                        BundleMode::Pr => "作って承認する（PR 用ブランチ）",
                        BundleMode::Merge => "作って承認する（分岐元へマージ）",
                    },
                    theme::ok(),
                    cx.listener(|this, _, _, cx| this.create_bundle_from_picked(cx)),
                )),
            )
            .into_any_element()
    }

    /// Change のチェックボックス。選べないものは薄く出し、押すと理由を出す。
    fn pick_box(&self, c: &Change, cx: &mut Context<Self>) -> AnyElement {
        let id = c.id;
        let on = self.picked.contains(&id);
        let blocked = !on && pick_block_reason(c, self.picked_repo()).is_some();
        let color = if blocked {
            theme::border()
        } else {
            theme::accent()
        };
        div()
            .id(("pick", id as u64))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded_sm()
            .border_1()
            .border_color(color)
            .when(on, |d| d.bg(theme::accent()).text_color(theme::card()))
            .text_xs()
            .when(!blocked, |d| d.cursor_pointer())
            .child(if on {
                "✓"
            } else if blocked {
                "–"
            } else {
                ""
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(id, cx)))
            .into_any_element()
    }

    /// Bundle の行と、その下に入れ子にした Change の行。
    fn bundle_card(&self, b: &Bundle, changes: &[Change], cx: &mut Context<Self>) -> AnyElement {
        let id = b.id;
        let selected = self.sel == Sel::Bundle(id);
        let mut nested = div().flex().flex_col().gap_1().pl_4();
        for cid in &b.change_ids {
            nested = match changes.iter().find(|c| c.id == *cid) {
                Some(c) => nested.child(self.change_row(c, &[], true, cx)),
                None => nested.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("Change #{cid}（見つかりません）")),
                ),
            };
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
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
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Bundle(id), cx)))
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
                    .child(chip(b.state.label(), bundle_color(b.state)))
                    .when(b.mode == BundleMode::Merge, |d| {
                        d.child(chip("マージ", theme::violet()))
                    })
                    .when_some(
                        b.failure.filter(|_| b.state == BundleState::Failed),
                        |d, f| d.child(chip(f.label(), failure_color(f))),
                    )
                    .child(div().flex_1().truncate().child(b.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!("Change {} 件", b.change_ids.len())),
                    ),
            )
            .child(nested)
            .into_any_element()
    }

    /// Change の行。`nested` は Bundle の下に入れ子にした行（小さく出す）。
    /// `owners` は所属する Bundle（Change の一覧で出す）。
    fn change_row(
        &self,
        c: &Change,
        owners: &[&Bundle],
        nested: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = c.id;
        let selected = self.sel == Sel::Change(id);
        // 同じ Change が Bundle の下と Change の一覧の両方に出るので、要素の id を分ける
        let key = if nested { "bundle-change" } else { "change" };
        let mut row = div()
            .id((key, id as u64))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(if nested { px(4.) } else { px(8.) })
            .rounded_md()
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(if !nested && self.picked.contains(&id) {
                theme::card_selected()
            } else {
                theme::card()
            })
            .cursor_pointer()
            .hover(|d| d.bg(theme::card_hover()))
            .when(nested, |d| d.text_sm())
            .when(!nested, |d| d.child(self.pick_box(c, cx)))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Change(id), cx)))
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
            .child(chip(c.state.label(), change_color(c.state)))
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
            });
        if !nested {
            row = if owners.is_empty() {
                row.child(chip("Bundle なし", theme::dim()))
            } else {
                owners.iter().fold(row, |r, b| {
                    r.child(chip(
                        &format!("Bundle #{} {}", b.id, b.state.label()),
                        bundle_color(b.state),
                    ))
                })
            };
        }
        row.into_any_element()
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
                            .child(self.sel_text(format!("Change #{}", c.id))),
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
                    .child(self.sel_text(&c.title)),
            )
            .child(self.meta_row("リポジトリ", short_path(&c.repo)))
            .child(self.meta_row("ブランチ", c.branch.clone()))
            .child(self.meta_row(
                "範囲",
                format!(
                    "{}..{}",
                    &c.base_rev[..c.base_rev.len().min(8)],
                    &c.head_rev[..c.head_rev.len().min(8)]
                ),
            ))
            .child(self.meta_row("Bundle", {
                let owners: Vec<String> = self
                    .stacks
                    .iter()
                    .flat_map(|rs| rs.bundles.iter())
                    .filter(|b| b.change_ids.contains(&id))
                    .map(|b| format!("#{}（{}）{}", b.id, b.state.label(), b.title))
                    .collect();
                if owners.is_empty() {
                    "どの Bundle にも入っていません".to_string()
                } else {
                    owners.join(" / ")
                }
            }))
            .when_some(c.conflict.clone(), |d, f| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::danger())
                        .child(self.sel_text(format!("基準のブランチ・先に積まれた変更と衝突しています: {f}（Main session の change_resolve で解消の Epic を作れます）"))),
                )
            })
            .when(c.state == ChangeState::Dropped, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text("取り下げた Change です。統合ツリーには入りません。ブランチは残してあります（理由はやり取りの記録にあります）")),
                )
            })
            .when_some(form, |d, reason| {
                d.child(self.drop_section(id, reason, cx))
            })
            .child(self.sel_title("変更の量"))
            .child(screen_box(&stat, 30))
            .child(self.sel_title("質問と回答"))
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
            .child(self.sel_title("取り下げる"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text("取り下げた Change は統合ツリーから外れ、後ろの Change の衝突がこれによるものなら解けます。ブランチは消しません。提案中の Bundle からは外します。")),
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
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(
                        self.sel_text(format!("Change #{id} を取り下げます。よろしいですか？")),
                    ))
                    .child(self.meta_row("理由", r))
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
        // 失敗したもの（衝突・未コミットの変更で中止したなど）は、直してから同じ Bundle のまま再挑戦できる
        let failed = b.state == BundleState::Failed;
        let approve = |key: &'static str, label: &'static str, mode: BundleMode| {
            button(
                key,
                label,
                if b.mode == mode {
                    theme::ok()
                } else {
                    theme::dim()
                },
                cx.listener(move |this, _, _, cx| {
                    if failed {
                        this.retry_bundle(id, mode, cx)
                    } else {
                        this.approve_bundle(id, mode, cx)
                    }
                }),
            )
        };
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
                            .child(self.sel_text(format!("Bundle #{id}"))),
                    )
                    .child(chip(b.state.label(), bundle_color(b.state)))
                    .when_some(b.failure, |d, f| {
                        d.child(chip(
                            &format!(
                                "{}{}",
                                if failed { "失敗の理由: " } else { "前回の失敗: " },
                                f.label()
                            ),
                            failure_color(f),
                        ))
                    })
                    .child(div().flex_1())
                    .when(proposed, |d| {
                        d.child(approve(
                            "approve-pr",
                            "承認して PR 用ブランチを作る",
                            BundleMode::Pr,
                        ))
                        .child(approve(
                            "approve-merge",
                            "承認して分岐元へマージ",
                            BundleMode::Merge,
                        ))
                    })
                    .when(failed, |d| {
                        d.child(approve(
                            "retry-pr",
                            "再挑戦: PR 用ブランチを作る",
                            BundleMode::Pr,
                        ))
                        .child(approve(
                            "retry-merge",
                            "再挑戦: 分岐元へマージ",
                            BundleMode::Merge,
                        ))
                    })
                    .when(proposed || failed, |d| {
                        d.child(button(
                            "reject",
                            "却下",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.decide_bundle(id, false, cx)),
                        ))
                    }),
            )
            .when(failed, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text(match b.failure {
                            Some(BundleFailure::Conflict) => "衝突した Change を解消してから（Main session の change_resolve）、同じ Bundle のまま再挑戦できます。衝突したままの Change があると再挑戦できません。",
                            Some(BundleFailure::Dirty) => "分岐元のブランチを開いている作業ディレクトリの未コミットの変更をコミットするか片付けてから、同じ Bundle のまま再挑戦できます。",
                            _ => "原因を取り除いてから、同じ Bundle のまま再挑戦できます（新しい Bundle は作りません）。",
                        })),
                )
            })
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.sel_text(&b.title)),
            )
            .child(self.meta_row("リポジトリ", short_path(&b.repo)))
            .child(self.sel_title("含まれる Change"))
            .child({
                let all: Vec<&Change> = self.stacks.iter().flat_map(|rs| rs.changes.iter()).collect();
                let mut list = div().flex().flex_col().gap_1();
                for cid in &b.change_ids {
                    list = match all.iter().find(|c| c.id == *cid) {
                        Some(c) => list.child(self.change_row(c, &[], true, cx)),
                        None => list.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(self.sel_text(format!("Change #{cid}（見つかりません）"))),
                        ),
                    };
                }
                list
            })
            .child(self.meta_row(
                "提案",
                format!(
                    "{}（{}）{}",
                    ago(b.created_at),
                    b.created_by,
                    if b.auto { "・自動" } else { "" }
                ),
            ))
            .child(self.meta_row(
                "承認したら",
                match b.mode {
                    BundleMode::Pr => "PR 用ブランチを作る（push と PR の作成は人間の許可を得て Main session が行う）".to_string(),
                    BundleMode::Merge => format!(
                        "分岐元のブランチ（{}）へ直接マージする。衝突したら何も変えずに中止する",
                        stack::bundle_base_name(&self.board, b)
                    ),
                },
            ))
            .when_some(b.branch.clone(), |d, br| {
                d.child(self.meta_row(
                    if b.mode == BundleMode::Merge {
                        "マージ先"
                    } else {
                        "ブランチ"
                    },
                    br,
                ))
            })
            .when(!b.note.is_empty(), |d| {
                d.child(self.sel_title("説明"))
                    .child(self.sel_text(&b.note))
            })
            .when_some(b.result.clone(), |d, r| {
                d.child(self.sel_title(
                    if b.failure.is_some() && !failed {
                        "前回の結果"
                    } else {
                        "結果"
                    },
                ))
                    .child(div().text_color(theme::dim()).child(self.sel_text(&r)))
            })
            .child(self.sel_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }
}

/// Change をチェックボックスで選べない理由（選べるなら `None`）。
/// `picked_repo` は、すでに選んでいる Change のリポジトリ（Bundle はリポジトリごとなので、別のリポジトリは選べない）。
pub(super) fn pick_block_reason(c: &Change, picked_repo: Option<&str>) -> Option<String> {
    if let Some(why) = c.state.unbundlable_reason() {
        return Some(why.to_string());
    }
    match picked_repo {
        Some(r) if r != c.repo => Some(format!(
            "別のリポジトリ（{}）の Change を選んでいます。Bundle はリポジトリごとに作ります",
            short_path(r)
        )),
        _ => None,
    }
}

fn change_color(s: ChangeState) -> Rgba {
    match s {
        ChangeState::Stacked => theme::accent(),
        ChangeState::Bundled => theme::violet(),
        ChangeState::Merged => theme::ok(),
        ChangeState::Dropped => theme::dim(),
    }
}

fn bundle_color(s: BundleState) -> Rgba {
    match s {
        BundleState::Proposed => theme::warn(),
        BundleState::Approved => theme::accent(),
        BundleState::Created | BundleState::Merged => theme::ok(),
        BundleState::Rejected | BundleState::Failed => theme::danger(),
    }
}

fn failure_color(f: BundleFailure) -> Rgba {
    match f {
        BundleFailure::Conflict => theme::danger(),
        BundleFailure::Dirty => theme::warn(),
        BundleFailure::Other => theme::dim(),
    }
}

/// 変更スタックのリポジトリを Project でまとめる。返すのは（Project の id の並び, そのまとまりに入る stacks の添字）。
///
/// - リポジトリの Project は、その Change を作った Epic の Project で決める（複数あればすべて。名前の順）
/// - Change から Project が分からないときは、Project のディレクトリがリポジトリと同じものを使う
/// - どちらでも決まらないリポジトリは、最後の「Project なし」（空の並び）にまとめる
/// - まとまりの順は Project の名前の順
pub(super) fn stack_groups(
    stacks: &[RepoStack],
    epics: &[Epic],
    projects: &[Project],
) -> Vec<(Vec<i64>, Vec<usize>)> {
    let name = |id: i64| {
        projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    };
    let trim = |s: &str| s.trim_end_matches('/').to_string();
    let mut groups: Vec<(Vec<i64>, Vec<usize>)> = vec![];
    for (i, rs) in stacks.iter().enumerate() {
        let mut ids: Vec<i64> = rs
            .changes
            .iter()
            .filter_map(|c| c.epic_id)
            .filter_map(|e| epics.iter().find(|t| t.id == e))
            .filter_map(|t| t.project_id)
            .filter(|id| projects.iter().any(|p| p.id == *id))
            .collect();
        if ids.is_empty() {
            ids = projects
                .iter()
                .filter(|p| !p.is_remote() && trim(&p.dir) == trim(&rs.repo))
                .map(|p| p.id)
                .collect();
        }
        ids.sort_by_key(|id| (name(*id), *id));
        ids.dedup();
        match groups.iter_mut().find(|g| g.0 == ids) {
            Some(g) => g.1.push(i),
            None => groups.push((ids, vec![i])),
        }
    }
    groups.sort_by_key(|(ids, _)| {
        (
            ids.is_empty(),
            ids.iter().map(|id| name(*id)).collect::<Vec<_>>(),
        )
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(id: i64, repo: &str, state: ChangeState) -> Change {
        Change {
            id,
            epic_id: None,
            repo: repo.into(),
            branch: format!("b{id}"),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: format!("c{id}"),
            title: format!("t{id}"),
            state,
            conflict: None,
            created_at: 0,
            updated_at: 0,
            base_branch: "main".into(),
        }
    }

    #[test]
    fn stacks_are_grouped_by_project_name() {
        let project = |id: i64, name: &str, dir: &str| Project {
            id,
            name: name.into(),
            host: None,
            dir: dir.into(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
            created_by: "human".into(),
        };
        let projects = vec![
            project(1, "zeta", "/z"),
            project(2, "alpha", "/a"),
            project(3, "beta", "/b/"),
        ];
        let b = Board::open_in_memory().unwrap();
        let epic = |id: i64, pid: i64| {
            let mut t = b.create_epic(&NewEpic::new("t", "g")).unwrap();
            t.id = id;
            t.project_id = Some(pid);
            t
        };
        let epics = vec![epic(10, 1), epic(11, 2), epic(12, 1)];
        let with = |repo: &str, eids: &[i64]| RepoStack {
            repo: repo.into(),
            bases: vec!["main".into()],
            changes: eids
                .iter()
                .map(|e| Change {
                    epic_id: Some(*e),
                    ..change(*e, repo, ChangeState::Stacked)
                })
                .collect(),
            bundles: vec![],
        };
        let stacks = vec![
            with("/z", &[10]),          // zeta
            with("/shared", &[10, 11]), // zeta と alpha が使う
            with("/other", &[]),        // どれにも当たらない
            with("/b", &[]),            // Change からは分からないが、ディレクトリが beta と同じ
            with("/z2", &[12]),         // zeta（2 つ目のリポジトリ）
        ];
        let g = stack_groups(&stacks, &epics, &projects);
        assert_eq!(
            g,
            vec![
                (vec![2, 1], vec![1]),
                (vec![3], vec![3]),
                (vec![1], vec![0, 4]),
                (vec![], vec![2]),
            ]
        );
    }

    #[test]
    fn only_open_changes_of_the_same_repo_can_be_picked() {
        let stacked = change(1, "/r1", ChangeState::Stacked);
        let pr_ready = change(2, "/r1", ChangeState::Bundled);
        assert_eq!(pick_block_reason(&stacked, None), None);
        assert_eq!(pick_block_reason(&pr_ready, Some("/r1")), None);
        let merged = change(3, "/r1", ChangeState::Merged);
        assert!(
            pick_block_reason(&merged, None)
                .unwrap()
                .contains("取り込み済み")
        );
        let dropped = change(4, "/r1", ChangeState::Dropped);
        assert!(
            pick_block_reason(&dropped, None)
                .unwrap()
                .contains("取り下げ")
        );
        // 別のリポジトリの Change を選んでいるときは選べない
        assert!(
            pick_block_reason(&stacked, Some("/r2"))
                .unwrap()
                .contains("別のリポジトリ")
        );
    }
}
