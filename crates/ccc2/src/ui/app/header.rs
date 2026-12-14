//! ヘッダー・帯（認証と claude の設定）・左端のアイコンの列・右クリックのメニュー。

use super::*;

impl BoardApp {
    pub(super) fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let acct = &self.account;
        let (rt_label, rt_tone) = runtime_label(&self.runtime, self.runtime_note.as_ref());
        let rt_color = match rt_tone {
            RtTone::Ok => theme::ok(),
            RtTone::Warn => theme::warn(),
            RtTone::Danger => theme::danger(),
        };
        let counts = |s: EpicState| self.epics.iter().filter(|t| t.state == s).count();
        let decide = counts(EpicState::NeedsDecision);
        let tab = |label: String, v: View, cx: &mut Context<Self>| {
            let active = self.view == v;
            div()
                .id(SharedString::from(format!("tab-{label}")))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_color(if active { theme::text() } else { theme::dim() })
                .when(active, |d| d.bg(theme::card()))
                .hover(|d| d.bg(theme::card_hover()))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view = v;
                    // ヘッダーから開くブランチの画面は、Project で絞り込まない
                    this.stack_project = None;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(46.))
            .px_4()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(div().w(px(6.)).h(px(26.)).rounded_sm().bg(rgb(acct.color)))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(15.))
                    .child("ccc2"),
            )
            .child(
                div()
                    .id("account")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .rounded_md()
                    // 押すとメニューが開くことが分かるよう、名前・権限レベル・▾ を 1 つの枠にまとめる
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::card())
                    .when(self.accounts_open, |d| d.bg(theme::card_hover()))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(acct.label().to_string())
                    .child(chip(
                        &format!("権限レベル {}", acct.level.label()),
                        rgb(acct.color),
                    ))
                    .child(div().text_color(theme::dim()).child("▾"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.accounts_open = !this.accounts_open;
                        cx.notify();
                    })),
            )
            .child(chip(&rt_label, rt_color))
            .child(
                div()
                    .id("auth-chip")
                    .cursor_pointer()
                    .child(chip(&self.auth.label(), auth_color(&self.auth)))
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .children(keep_awake_chip())
            .children(self.workspace_chip(cx))
            .child(div().flex_1())
            .child(tab(
                format!(
                    "ボード{}",
                    if decide > 0 {
                        format!("（要判断 {decide}）")
                    } else {
                        String::new()
                    }
                ),
                View::Board,
                cx,
            ))
            .child(tab(format!("履歴 {}", self.epics.len()), View::History, cx))
            .child(tab(
                {
                    // ブランチの画面の「未完了」と同じ数え方（未完了のブランチと Change）
                    let n = super::stack_filter::counts(
                        self.stacks_in_view()
                            .into_iter()
                            .flat_map(|rs| rs.changes.iter()),
                        self.features_in_view(),
                    )[0];
                    if n.changes > 0 {
                        format!("ブランチ {}・Change {}", n.features, n.changes)
                    } else {
                        format!("ブランチ {}", n.features)
                    }
                },
                View::Stack,
                cx,
            ))
            .child(
                // テーマ: 押すとメニュー（theme_menu）を開き、選ぶとすぐ切り替わる
                div()
                    .id("theme-menu-button")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::dim())
                    .when(self.theme_open, |d| d.bg(theme::card_hover()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(format!("テーマ: {}", theme::mode().label()))
                    .child(div().text_xs().child("▾"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.theme_open = !this.theme_open;
                        this.accounts_open = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("config")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::dim())
                    .hover(|d| d.bg(theme::card_hover()))
                    .child("設定")
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
    }

    /// テーマのメニュー（見出しの「テーマ」の下に出す）。選ぶとすぐ切り替わり、保存する。
    pub(super) fn theme_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = theme::mode();
        let mut menu = div()
            .id("theme-menu")
            .absolute()
            .top(px(40.))
            .right(px(56.))
            .w(px(220.))
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.))
            // 押してもメニューの外を押したことにしない
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (i, m) in theme::Mode::ALL.into_iter().enumerate() {
            let on = m == now;
            // ccc2 の 3 つと Catppuccin の 4 つの間に線を引く
            if i == 3 {
                menu = menu.child(div().my_1().h(px(1.)).bg(theme::border()));
            }
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("theme-{}", m.as_str())))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(on, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().w(px(12.)).text_color(theme::accent()).child(if on {
                        "✓"
                    } else {
                        ""
                    }))
                    .child(m.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.theme_open = false;
                        theme::select(m, cx);
                        cx.notify();
                    })),
            );
        }
        menu.into_any_element()
    }

    pub(super) fn accounts_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = div()
            .absolute()
            .top(px(44.))
            .left(px(60.))
            .w(px(300.))
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_1()
            // 今のアカウント（✓）
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(div().w(px(12.)).text_color(theme::accent()).child("✓"))
                    .child(
                        div()
                            .w(px(4.))
                            .h(px(16.))
                            .rounded_sm()
                            .bg(rgb(self.account.color)),
                    )
                    .child(self.account.label().to_string())
                    .child(
                        div()
                            .text_color(theme::dim())
                            .text_xs()
                            .child(format!("権限レベル {}", self.account.level.label())),
                    ),
            );
        let others: Vec<&Account> = self
            .accounts
            .iter()
            .filter(|a| a.id != self.account.id)
            .collect();
        if !others.is_empty() {
            menu = menu.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("別のウィンドウで開く（Task Board は共有しません）"),
            );
        }
        for a in others {
            let name = a.id.clone();
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("acct-{}", a.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().w(px(12.)))
                    .child(div().w(px(4.)).h(px(16.)).rounded_sm().bg(rgb(a.color)))
                    .child(a.label().to_string())
                    .child(
                        div()
                            .text_color(theme::dim())
                            .text_xs()
                            .child(format!("権限レベル {}", a.level.label())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_account(name.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        // アカウントの追加・設定への導線
        menu = menu
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .child(
                div()
                    .id("acct-settings")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::dim())
                    .hover(|d| d.bg(theme::card_hover()).text_color(theme::text()))
                    .child("アカウントの設定を開く…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.accounts_open = false;
                        this.open_settings(cx);
                        cx.notify();
                    })),
            );
        menu.into_any_element()
    }

    /// 認証が切れているときの帯。ログイン中はログインの画面とコードの入力欄を出す。
    /// claude の設定に問題があってエージェントを起動できないときの帯。
    pub(super) fn profile_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let e = self.profile_error.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mx_4()
                .mt_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme::danger())
                .bg(theme::panel())
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("claude の設定に問題があります"),
                )
                .child(
                    // 長いエラー文でも帯が伸びきらないよう、数行で省いて「全文を見る」で広げる
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .child(self.notice("profile-error", &e, cx)),
                )
                .child(button(
                    "profile-open",
                    "設定を開く",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| this.open_settings(cx)),
                ))
                .into_any_element(),
        )
    }

    /// workspace の状態の札と「Finder で開く」「閉じる」（workspace を使う設定のアカウントだけ。段 4）。
    fn workspace_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let w = self.workspace_view.as_ref()?;
        let now = ccc2_board::now_ms();
        let (state, color) = if w.mounted {
            ("開いている", theme::ok())
        } else if w.need_login {
            ("ログイン待ち", theme::warn())
        } else {
            ("閉じている", theme::dim())
        };
        let mut label = format!("workspace: {state}・使い手 {}", w.users.count());
        if let Some(d) = w.hard_deadline_ms.filter(|_| w.mounted) {
            label.push_str(&format!("・残り {}", crate::account_ws::left_of(d - now)));
        }
        let mut tip = vec![
            format!("場所: {}", w.path),
            format!("使い手: {}", w.users.describe()),
        ];
        if w.keeper {
            tip.push(if w.keeper_login {
                "Keeper: ログインしています".into()
            } else {
                "Keeper: ログインしていません（開くときにログインが要ります）".into()
            });
            if let Some(d) = w.hard_deadline_ms {
                tip.push(format!(
                    "ハードリミット: {}（あと {}。使い手がいても強制で閉じ、keeper shell も終えます）",
                    crate::account_ws::clock_of(d),
                    crate::account_ws::left_of(d - now)
                ));
            }
        }
        if let Some(c) = w.close_at_ms {
            tip.push(format!(
                "使い手が 0 なので、{}（あと {}）に閉じます",
                crate::account_ws::clock_of(c),
                crate::account_ws::left_of(c - now)
            ));
        }
        tip.push(
            "開いているのは、使い手（「workspace を使う」の Epic の Agent が動いている間と、「Finder で開く」の人間）がいる間だけです。スリープ・ccc2 の終了でも閉じます。画面のロックでは閉じません".into(),
        );
        let small = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .px_2()
                .py(px(2.))
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .text_xs()
                .cursor_pointer()
                .hover(|d| d.bg(theme::card_hover()))
                .child(text)
        };
        let human = w.users.human;
        Some(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("workspace-chip")
                        .child(chip(&label, color))
                        .tooltip(text_tip(tip.join("\n"))),
                )
                .child(
                    small("workspace-finder", "Finder で開く")
                        .tooltip(text_tip(
                            "workspace を開いて Finder で見せます。閉じるまで人間を使い手として数えます（閉じ忘れてもハードリミットで閉じます）",
                        ))
                        .on_click(cx.listener(|this, _, _, _| {
                            let _ = this
                                .tx
                                .send(Cmd::WorkspaceRequest(crate::account_ws::Request::Finder));
                        })),
                )
                .when(w.mounted || human, |d| {
                    d.child(
                        small("workspace-close", "閉じる")
                            .tooltip(text_tip(
                                "人間の分を終えます。ほかに使い手（Agent）がいなければ、すぐに閉じます",
                            ))
                            .on_click(cx.listener(|this, _, _, _| {
                                let _ = this
                                    .tx
                                    .send(Cmd::WorkspaceRequest(crate::account_ws::Request::Close));
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// workspace のマウントで Keeper のログインを待つ間の欄（keeper shell の画面と、打ち込む欄）。
    /// 画面を出すのはログインを待つ間だけ（ログインの後は鍵が出るので出さない）
    pub(super) fn keeper_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let w = self.workspace_view.as_ref().filter(|w| w.need_login)?;
        let screen = self
            .agents
            .get(crate::account_ws::keeper::TERMINAL)
            .filter(|a| a.live)
            .and_then(|a| a.screen.clone())
            .unwrap_or_default();
        let el = div()
            .flex()
            .flex_col()
            .gap_2()
            .mx_4()
            .mt_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::warn())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Keeper にログインしてください"),
                    )
                    .child(div().flex_1().min_w_0().text_xs().child(format!(
                        "workspace（{}）のマウントを待っています。下の keeper shell で SSO のログインをすると、続けてマウントします",
                        w.path
                    )))
                    .child(button(
                        "banner-keeper-cancel",
                        "やめる",
                        theme::dim(),
                        cx.listener(|this, _, _, _| {
                            let _ = this.tx.send(Cmd::CancelWorkspaceMount);
                        }),
                    )),
            )
            .child(div().h(px(150.)).child(screen_box(&screen, 9)))
            .child(div().flex().child(self.keeper_input.clone()));
        Some(el.into_any_element())
    }

    pub(super) fn auth_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stalled = if self.auth_stalled.is_empty() {
            None
        } else {
            Some(format!(
                "止まっているエージェント: {}（認証が戻ったら続きを促します）",
                self.auth_stalled.join(", ")
            ))
        };
        let frame = || {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mx_4()
                .mt_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme::warn())
                .bg(theme::panel())
        };
        let el = match &self.auth {
            AuthState::Expired { reason, can_login } => frame()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if *can_login {
                                    "認証が切れています"
                                } else {
                                    "認証エラー（ログインでは直りません）"
                                }),
                        )
                        .child(div().flex_1().min_w_0().text_xs().child(reason.clone()))
                        .when(*can_login, |d| {
                            d.child(button(
                                "banner-login",
                                "ログイン",
                                theme::accent(),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.tx.send(Cmd::Login);
                                }),
                            ))
                        })
                        .when(!*can_login, |d| {
                            d.child(button(
                                "banner-settings",
                                "設定を開く",
                                theme::accent(),
                                cx.listener(|this, _, _, cx| this.open_settings(cx)),
                            ))
                        })
                        .child(button(
                            "banner-check",
                            "確かめ直す",
                            theme::dim(),
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.send(Cmd::CheckAuth);
                            }),
                        )),
                )
                .child(div().text_xs().text_color(theme::dim()).child(
                    "認証が戻るまで、新しいエージェントの起動と送信を止めています（送信は溜めておきます）",
                ))
                .when_some(stalled, |d, s| d.child(div().text_xs().text_color(theme::warn()).child(s))),
            AuthState::LoggingIn => {
                let screen = self
                    .agents
                    .get(launch::LOGIN)
                    .and_then(|a| a.screen.clone())
                    .unwrap_or_default();
                frame()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("ログイン中"))
                            .child(div().flex_1().min_w_0().text_xs().child(
                                "ブラウザでログインしてください。ブラウザが開かないときは、下の画面の URL を開いてください",
                            ))
                            .child(button(
                                "banner-cancel-login",
                                "キャンセル",
                                theme::dim(),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.tx.send(Cmd::Interrupt {
                                        agent: launch::LOGIN.into(),
                                    });
                                }),
                            )),
                    )
                    .child(div().h(px(150.)).child(screen_box(&screen, 9)))
                    .child(div().flex().child(self.login_input.clone()))
                    .when_some(stalled, |d, s| {
                        d.child(div().text_xs().text_color(theme::warn()).child(s))
                    })
            }
            _ => return None,
        };
        Some(el.into_any_element())
    }

    /// 左端のアイコンの列。押すと左のパネルの中身が切り替わる。
    /// 左端のアイコンの列。上端にたたむ／開くボタン、その下に左のパネルの切り替え。
    pub(super) fn activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |icon: &str, label: &str, side: Side, cx: &mut Context<Self>| {
            // Epic Agent に直接話しているときも「Main」の場所にいる
            let active = !self.layout.left_collapsed()
                && (self.side == side
                    || (side == Side::Main && matches!(self.side, Side::Agent(_))));
            bar_item(
                format!("side-{label}"),
                icon,
                label,
                active,
                layout::Edge::Left,
            )
            // 開いている中身のアイコンをもう一度押すとたたむ（トグル）
            .on_click(cx.listener(move |this, _, _, cx| this.press_left(side, cx)))
        };
        bar_column(layout::Edge::Left)
            .child(self.bar_toggle(layout::Edge::Left, cx))
            .child(item("💬", "Main", Side::Main, cx))
            .child(item("📋", "作業履歴", Side::Activity, cx))
            .child(item("🧾", "アプリログ", Side::Log, cx))
            .child(item("🔗", "連携", Side::Links, cx))
    }

    /// 右端のアイコンの列。左端と同じ作りで、上端にたたむ／開くボタン、その下に Project の一覧と詳細の切り替え。
    pub(super) fn right_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |icon: &str, label: &str, tab: layout::RightTab, cx: &mut Context<Self>| {
            let active = !self.layout.right_collapsed() && self.layout.right_tab() == tab;
            bar_item(
                format!("right-{label}"),
                icon,
                label,
                active,
                layout::Edge::Right,
            )
            // 開いているタブのアイコンをもう一度押すとたたむ（トグル）
            .on_click(cx.listener(move |this, _, _, cx| {
                this.layout.press_right(tab);
                cx.notify();
            }))
        };
        bar_column(layout::Edge::Right)
            .child(self.bar_toggle(layout::Edge::Right, cx))
            .child(item("📁", "Project", layout::RightTab::Projects, cx))
            .child(item("🔎", "詳細", layout::RightTab::Detail, cx))
    }

    /// 右クリックのメニュー。
    pub(super) fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (sel, at) = self.menu?;
        let entry = |id: &str, label: String| menu_item(id, label, true);
        Some(
            menu_panel(px(320.))
                .absolute()
                .left(at.x)
                .top(at.y)
                .child(menu_title(self.sel_label(sel)))
                .child(
                    entry("menu-ask", "この要素について Main session に質問".into()).on_click(
                        cx.listener(move |this, _, window, cx| this.ask_about(sel, window, cx)),
                    ),
                )
                .map(|d| match sel {
                    Sel::Project(pid) => d
                        .child(
                            entry("menu-open", "ボードを開く".into()).on_click(cx.listener(
                                move |this, _, _, cx| this.set_scope(Scope::Project(pid), cx),
                            )),
                        )
                        .child(entry("menu-edit", "編集".into()).on_click(cx.listener(
                            move |this, _, _, cx| this.open_project_form(Some(pid), cx),
                        ))),
                    Sel::Epic(e) | Sel::Task(e, _) => {
                        let n = match sel {
                            Sel::Task(_, n) => Some(n),
                            _ => None,
                        };
                        d.child(
                            entry("menu-talk", "Epic Agent と直接チャット".into()).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.talk_to_agent(e, n, window, cx)
                                }),
                            ),
                        )
                        .child(
                            entry("menu-open", "詳細を開く".into()).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.menu = None;
                                    this.select(Sel::Epic(e), cx);
                                },
                            )),
                        )
                        .map(|d| {
                            match self.epic(e).map(|x| (x.state, x.priority)) {
                                Some((EpicState::Done, _)) if n.is_none() => d.child(
                                    entry("menu-reopen", "開き直す…（詳細で理由を書く）".into())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.menu = None;
                                            this.select(Sel::Epic(e), cx);
                                            let fh = this.reopen_input.read(cx).focus_handle(cx);
                                            window.focus(&fh, cx);
                                        })),
                                ),
                                Some((EpicState::Failed | EpicState::Cancelled, _))
                                    if n.is_none() =>
                                {
                                    d.child(
                                        entry(
                                            "menu-retry",
                                            "やり直す…（詳細で理由を書ける）".into(),
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.menu = None;
                                                this.select(Sel::Epic(e), cx);
                                                let fh = this.retry_input.read(cx).focus_handle(cx);
                                                window.focus(&fh, cx);
                                            }),
                                        ),
                                    )
                                }
                                Some((st, cur)) if !st.is_finished() && n.is_none() => d.children(
                                    Priority::ALL.iter().filter(|p| **p != cur).map(|p| {
                                        let p = *p;
                                        entry(
                                            &format!("menu-pri-{}", p.as_str()),
                                            format!("優先度を{}にする", p.label()),
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_priority(e, p, cx)
                                            }),
                                        )
                                    }),
                                ),
                                _ => d,
                            }
                        })
                    }
                    _ => d.child(
                        entry("menu-open", "詳細を開く".into()).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.menu = None;
                                this.select(sel, cx);
                            },
                        )),
                    ),
                })
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

/// 左右の端のアイコンの列の枠。
fn bar_column(edge: layout::Edge) -> gpui::Div {
    let d = div()
        .flex()
        .flex_col()
        .items_center()
        .w(px(layout::ACTIVITY_W))
        .flex_shrink_0()
        .border_color(theme::border())
        .bg(theme::panel());
    match edge {
        layout::Edge::Left => d.border_r_1(),
        layout::Edge::Right => d.border_l_1(),
    }
}

/// アイコンの列の 1 項目（アイコンと名前）。開いているものは窓の端の側の縁に印を付ける。
fn bar_item(
    id: String,
    icon: &str,
    label: &str,
    active: bool,
    edge: layout::Edge,
) -> gpui::Stateful<gpui::Div> {
    let d = div()
        .id(SharedString::from(id))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.))
        .w_full()
        .py_2()
        .cursor_pointer()
        .border_color(if active {
            theme::accent()
        } else {
            theme::panel()
        })
        .text_color(if active { theme::text() } else { theme::dim() })
        .hover(|d| d.text_color(theme::text()))
        .child(div().text_size(px(18.)).child(icon.to_string()))
        .child(div().text_size(px(10.)).child(label.to_string()));
    match edge {
        layout::Edge::Left => d.border_l_2(),
        layout::Edge::Right => d.border_r_2(),
    }
}

/// スリープを止めているときの札（ccc2 全体で 1 つ。どのアカウントの Epic Agent でも。keep_awake.rs）。
fn keep_awake_chip() -> Option<AnyElement> {
    let busy = crate::keep_awake::snapshot();
    let ws = crate::keep_awake::workspace_snapshot();
    let n: usize = busy.values().chain(ws.values()).map(Vec::len).sum();
    if n == 0 {
        return None;
    }
    let who = busy
        .iter()
        .map(|(acct, agents)| format!("{acct}: {}", agents.join("・")))
        .chain(
            ws.iter()
                .map(|(acct, users)| format!("{acct} の workspace の使い手: {}", users.join("・"))),
        )
        .collect::<Vec<_>>()
        .join("\n");
    Some(
        div()
            .id("keep-awake")
            .child(chip(&format!("スリープ防止中 {n}"), theme::teal()))
            .tooltip(text_tip(format!(
                "Epic Agent が動いている間と、電源につないでいて workspace の使い手がいる間は、何もしない時間が続いても Mac をスリープさせません（画面のロック・ディスプレイの消灯は今までどおり）。\n蓋を閉じたときのスリープは防げません。\n{who}"
            )))
            .into_any_element(),
    )
}

/// ヘッダーの「実行基盤」の色の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RtTone {
    Ok,
    Warn,
    Danger,
}

/// ヘッダーの「実行基盤」の文と色。つないだ後は、入れ替えた・入れ替えられない（古いビルドのまま）ことを添える
/// （詳しい理由と手順は GUI の記録。docs/ccc2-long-lived-processes.md 2.2 節）。
pub(super) fn runtime_label(rt: &RtState, note: Option<&RuntimeNote>) -> (String, RtTone) {
    match rt {
        RtState::Starting => ("実行基盤: 起動中".to_string(), RtTone::Warn),
        RtState::Ready => match note {
            Some(n) => (
                format!("実行基盤: 接続済み・{}", n.short),
                if n.warn { RtTone::Warn } else { RtTone::Ok },
            ),
            None => ("実行基盤: 接続済み".to_string(), RtTone::Ok),
        },
        RtState::Error(e) => (
            format!("実行基盤: {}", ccc2_board::text::first_line(e, 60)),
            RtTone::Danger,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(warn: bool, short: &str) -> RuntimeNote {
        RuntimeNote {
            warn,
            short: short.into(),
            text: "詳しい文".into(),
        }
    }

    /// 入れ替えたこと・入れ替えられないことがヘッダーに出る
    #[test]
    fn the_header_tells_whether_the_runtime_was_replaced() {
        assert_eq!(
            runtime_label(&RtState::Ready, None),
            ("実行基盤: 接続済み".to_string(), RtTone::Ok)
        );
        assert_eq!(
            runtime_label(&RtState::Ready, Some(&note(false, "入れ替えました"))),
            ("実行基盤: 接続済み・入れ替えました".to_string(), RtTone::Ok)
        );
        assert_eq!(
            runtime_label(
                &RtState::Ready,
                Some(&note(true, "古いビルドのまま（入れ替えられません）"))
            ),
            (
                "実行基盤: 接続済み・古いビルドのまま（入れ替えられません）".to_string(),
                RtTone::Warn
            )
        );
        // つながっていないときは、つながらない理由を出す（入れ替えの知らせより先）
        assert_eq!(
            runtime_label(
                &RtState::Error("合いません".into()),
                Some(&note(false, "x"))
            )
            .1,
            RtTone::Danger
        );
    }
}
