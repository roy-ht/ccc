//! 設定ウィンドウの節ごとの描画（認証・secret・割り当て・アカウント・CA・環境変数）。

use super::*;
use crate::config::{SecretUse, dangling_secrets, describe_uses, secret_uses};

impl Settings {
    pub(super) fn auth_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel();
        let running = self.sel_is_running();
        let color = match &self.auth {
            AuthState::Ok { .. } | AuthState::External { .. } => theme::ok(),
            AuthState::Expired { .. } | AuthState::Failed(_) => theme::danger(),
            _ => theme::warn(),
        };
        let detail = match &self.auth {
            AuthState::Ok { expires_at_ms, .. } => expires_at_ms
                .map(|t| format!("ログインの期限まで {}", remaining(t)))
                .unwrap_or_else(|| "ccc2 がログインを管理しています".into()),
            AuthState::External { .. } => {
                "token や proxy の構成です。ccc2 はログインしません".into()
            }
            AuthState::Expired { reason, .. } => reason.clone(),
            AuthState::LoggingIn => {
                "ブラウザでログインしてください（メインの画面にログインの画面が出ています）".into()
            }
            AuthState::Failed(e) => e.clone(),
            AuthState::Unknown => "確かめています…".into(),
        };
        let mut modes = div().flex().items_center().gap_1().child(
            div()
                .text_xs()
                .text_color(theme::dim())
                .w(px(90.))
                .child("認証の扱い"),
        );
        for m in [AuthMode::Auto, AuthMode::Login, AuthMode::External] {
            let active = sel.auth == m;
            modes = modes.child(
                div()
                    .id(SharedString::from(format!("mode-{}", m.label())))
                    .px_2()
                    .py(px(2.))
                    .rounded_md()
                    .text_xs()
                    .border_1()
                    .border_color(if active {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .text_color(if active { theme::text() } else { theme::dim() })
                    .when(active, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .child(m.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_mode(m, cx))),
            );
        }
        let can_login = !matches!(sel.auth, AuthMode::External);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("認証"))
            .when(!running, |d| {
                d.child(div().text_xs().text_color(theme::dim()).child(
                    "このアカウントは開いていません。開くと、認証の状態とログインがここに出ます",
                ))
            })
            .when(running, |d| d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(chip(&self.auth.label(), color))
                    .child(div().flex_1().min_w_0().text_xs().child(detail))
                    .when(can_login, |d| {
                        d.child(button(
                            "auth-login",
                            "ログインし直す",
                            theme::accent(),
                            cx.listener(|this, _, _, _| this.send_selected(Cmd::Login)),
                        ))
                    })
                    .child(button(
                        "auth-check",
                        "確かめ直す",
                        theme::dim(),
                        cx.listener(|this, _, _, _| this.send_selected(Cmd::CheckAuth)),
                    )),
            ))
            .child(modes)
            .child(
                // 選んでいる扱いの説明だけを出す
                div().text_xs().text_color(theme::muted()).child(match sel.auth {
                    AuthMode::Auto => "自動: claude.ai などのログインなら ccc2 がログインを管理し、token を渡す構成ならログインしません",
                    AuthMode::Login => "ログイン: ccc2 が claude のログイン（claude auth login）を管理します。切れたら「ログインし直す」を出します",
                    AuthMode::External => "外部の認証: token や proxy など、ログインの要らない構成です。ccc2 はログインしません",
                }),
            )
            .when(running && !self.stalled.is_empty(), |d| {
                d.child(div().text_xs().text_color(theme::warn()).child(format!(
                    "認証エラーで止まっているエージェント: {}（認証が戻ったら続きを促します）",
                    self.stalled.join(", ")
                )))
            })
            .into_any_element()
    }

    pub(super) fn secrets_section(&self, cx: &mut Context<Self>) -> AnyElement {
        // secret の名前 → 使っているアカウントと環境変数
        let usage = |n: &str| -> Vec<String> {
            self.accounts
                .iter()
                .flat_map(|a| {
                    a.secrets
                        .iter()
                        .filter(move |(_, v)| v.as_str() == n)
                        .map(move |(env, _)| format!("{}: {env}", a.label()))
                })
                .collect()
        };
        let mut list = div().flex().flex_col().gap_1();
        if let Some(e) = &self.list_error {
            list = list.child(div().text_xs().text_color(theme::danger()).child(e.clone()));
        } else if self.names.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("まだありません。下で名前と値を入れて保存します"),
            );
        }
        for n in &self.names {
            let picked = self.picked.as_deref() == Some(n.as_str());
            let confirming = self.confirm_delete.as_deref() == Some(n.as_str());
            let (n1, n2) = (n.clone(), n.clone());
            list = list.child(
                div()
                    .id(SharedString::from(format!("secret-{n}")))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if picked {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .when(picked, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().font_family(theme::mono()).child(n.clone()))
                    .children(
                        usage(n)
                            .into_iter()
                            .map(|u| chip(&u, theme::ok()).into_any_element()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("値は表示しません"),
                    )
                    .child(button(
                        &format!("secret-del-{n}"),
                        if confirming {
                            "本当に削除"
                        } else {
                            "削除"
                        },
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.delete_secret(n1.clone(), cx)),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picked = Some(n2.clone());
                        cx.notify();
                    })),
            );
            if confirming {
                // 消す前に、一緒に外れる割り当てを見せる
                let gone = secret_uses(&self.accounts, n);
                list = list.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(theme::danger())
                        .child(if gone.is_empty() {
                            format!("secret「{n}」を Keychain から削除します（どのアカウントにも割り当てていません）。もう一度「本当に削除」を押すと削除します")
                        } else {
                            format!(
                                "secret「{n}」を Keychain から削除し、次の割り当ても解除します: {}。もう一度「本当に削除」を押すと削除します",
                                describe_uses(&gone)
                            )
                        }),
                );
            }
        }
        // 読み込んだ設定がすでに Keychain に無い secret を割り当てているとき（黙って外さず、知らせる）
        let dangling: Vec<SecretUse> = if self.list_error.is_none() {
            dangling_secrets(&self.accounts, &self.names)
        } else {
            vec![]
        };
        if !dangling.is_empty() {
            let items = dangling
                .iter()
                .map(|u| format!("{u} ← secret「{}」", u.secret))
                .collect::<Vec<_>>()
                .join("・");
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::danger())
                    .text_xs()
                    .text_color(theme::danger())
                    .child(format!(
                        "Keychain に無い secret を割り当てています（このままではそのアカウントのエージェントを起動できません）: {items}。同じ名前で secret を保存するか、下の「エージェントに渡す secret」で割り当てを解除してください"
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("secret（macOS の Keychain・すべてのアカウントで共通）"))
            .child(list)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().w(px(220.)).child(self.new_name.clone()))
                    .child(div().flex_1().child(self.new_value.clone()))
                    .child(button(
                        "secret-save",
                        "保存",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.save_secret(None, cx)),
                    )),
            )
            .child(div().text_xs().text_color(theme::muted()).child(
                "同じ名前で保存すると値を置き換えます。値は ccc2 だけが確認なしで読めます（ほかのプログラムが読もうとすると macOS が確認を出します）",
            ))
            .into_any_element()
    }

    pub(super) fn assign_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().flex().flex_col().gap_1();
        // このアカウントを先に、ほかのアカウントを後に並べる
        let mut order: Vec<&Account> = self.accounts.iter().collect();
        order.sort_by_key(|a| a.id != self.selected);
        let mut any = false;
        for a in order {
            for (env, name) in &a.secrets {
                any = true;
                let missing = self.list_error.is_none() && !self.names.contains(name);
                let (id1, e1) = (a.id.clone(), env.clone());
                rows = rows.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(theme::card())
                        .child(div().w(px(4.)).h(px(16.)).rounded_sm().bg(rgb(a.color)))
                        .child(div().w(px(110.)).text_xs().child(a.label().to_string()))
                        .child(
                            div()
                                .min_w_0()
                                .font_family(theme::mono())
                                .child(env.clone()),
                        )
                        .child(div().text_color(theme::dim()).child("←"))
                        .child(
                            div()
                                .min_w_0()
                                .font_family(theme::mono())
                                .child(name.clone()),
                        )
                        .when(missing, |d| {
                            d.child(chip("Keychain にありません", theme::danger()))
                        })
                        .child(div().flex_1())
                        .child(button(
                            &format!("unassign-{}-{env}", a.id),
                            "解除",
                            theme::dim(),
                            cx.listener(move |this, _, _, cx| {
                                this.unassign(id1.clone(), e1.clone(), cx)
                            }),
                        )),
                );
            }
        }
        if !any {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("まだありません"),
            );
        }
        // 割り当て先のアカウント（複数選べる）
        let mut targets = div().flex().flex_wrap().items_center().gap_1().child(
            div()
                .text_xs()
                .text_color(theme::dim())
                .w(px(90.))
                .child("割り当て先"),
        );
        for a in &self.accounts {
            let on = self.targets.contains(&a.id);
            let id = a.id.clone();
            targets = targets.child(
                div()
                    .id(SharedString::from(format!("target-{}", a.id)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_md()
                    .text_xs()
                    .border_1()
                    .border_color(if on { theme::accent() } else { theme::border() })
                    .text_color(if on { theme::text() } else { theme::dim() })
                    .when(on, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .child(div().w(px(4.)).h(px(12.)).rounded_sm().bg(rgb(a.color)))
                    .child(format!("{}{}", if on { "✓ " } else { "" }, a.label()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.targets.remove(&id) {
                            this.targets.insert(id.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        targets = targets.child(button(
            "target-all",
            "すべてのアカウント",
            theme::dim(),
            cx.listener(|this, _, _, cx| {
                this.targets = this.accounts.iter().map(|a| a.id.clone()).collect();
                cx.notify();
            }),
        ));
        let picked = self
            .picked
            .clone()
            .map(|p| format!("secret「{p}」を"))
            .unwrap_or_else(|| "未選択（上の一覧から secret を選択）".into());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("エージェントに渡す secret（アカウントごと）"))
            .child(rows)
            .child(targets)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().child(picked))
                    .child(div().flex_1().child(self.assign_env.clone()))
                    .child(div().text_xs().child("に渡す"))
                    .child(button(
                        "assign",
                        "追加",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.assign(None, cx)),
                    )),
            )
            .child(div().text_xs().text_color(theme::muted()).child(
                "同じ値をすべてのアカウントで使うなら 1 つの secret を全部に、値が違うならアカウントごとに別の secret を作って割り当てます",
            ))
            .into_any_element()
    }

    /// アカウントのタブ（アカウントと、決まりごと・記憶のセクションで使う。選んだものは両方で同じ）。
    pub(super) fn account_picker(&self, hint: &str, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div().flex().flex_wrap().items_center().gap_1();
        for a in &self.accounts {
            let on = a.id == self.selected;
            let id = a.id.clone();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("acct-tab-{}", a.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if on { rgb(a.color) } else { theme::border() })
                    .text_color(if on { theme::text() } else { theme::dim() })
                    .when(on, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .child(div().w(px(4.)).h(px(14.)).rounded_sm().bg(rgb(a.color)))
                    .child(a.label().to_string())
                    .when(self.txs.contains_key(&a.id), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::ok())
                                .child("開いています"),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(tabs)
            .when(!hint.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(hint.to_string()),
                )
            })
            .into_any_element()
    }

    /// アカウントごとの項目（タブで選ぶ）: 認証・環境変数・claude の設定（profile）。
    pub(super) fn account_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel();
        let profile = crate::config::Paths::for_account(&sel.id).profile();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.account_picker("", cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(sel.color))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(sel.label().to_string()),
                            )
                            .child(div().text_xs().text_color(theme::dim()).child(format!(
                                "ID: {}（変えられません）・権限レベル {}",
                                sel.id,
                                sel.level.label()
                            )))
                            .child(div().flex_1())
                            .child(button(
                                "open-profile",
                                "claude の設定（profile）を開く",
                                theme::dim(),
                                cx.listener(move |_, _, _, _| {
                                    let _ = ccc2_perm::create_dir_all(&profile);
                                    let _ =
                                        std::process::Command::new("open").arg(&profile).spawn();
                                }),
                            )),
                    )
                    .child(self.auth_section(cx))
                    .child(self.env_section(cx))
                    .child(self.profile_skills_section(cx)),
            )
            .into_any_element()
    }

    pub(super) fn ca_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().flex().flex_col().gap_1();
        if self.extra_ca.is_empty() {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("まだありません"),
            );
        }
        for (i, p) in self.extra_ca.iter().enumerate() {
            let n = ccc2_relay::count_certs(&expand_home(p));
            let p1 = p.clone();
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::card())
                    .child(div().min_w_0().font_family(theme::mono()).child(p.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if n == 0 {
                                theme::danger()
                            } else {
                                theme::dim()
                            })
                            .child(if n == 0 {
                                "読めません".to_string()
                            } else {
                                format!("証明書 {n} 件")
                            }),
                    )
                    .child(div().flex_1())
                    .child(button(
                        &format!("ca-del-{i}"),
                        "削除",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.remove_ca(p1.clone(), cx)),
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("API の中継が信頼する追加の CA 証明書"))
            .child(div().text_xs().text_color(theme::dim()).child(
                "会社の TLS 検査の CA など。中継が API を確かめるときと、claude に渡すときに足す\
                         （macOS のルート証明書に加えて使う。Keychain は参照しません）",
            ))
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().flex_1().child(self.ca_path.clone()))
                    .child(button(
                        "ca-add",
                        "追加",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.add_ca(None, cx)),
                    )),
            )
            .into_any_element()
    }

    pub(super) fn env_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel();
        let mut rows = div().flex().flex_col().gap_1();
        if sel.env.is_empty() {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("まだありません"),
            );
        }
        for (k, v) in &sel.env {
            let k1 = k.clone();
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::card())
                    .font_family(theme::mono())
                    // 長い値（パス・URL）も行の幅で折り返し、「削除」を押し出さない
                    .child(div().flex_1().min_w_0().child(format!("{k}={v}")))
                    .child(button(
                        &format!("env-del-{k}"),
                        "削除",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.remove_env(k1.clone(), cx)),
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(
                "エージェントに渡す環境変数（secret ではないもの）",
            ))
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().w(px(220.)).child(self.env_key.clone()))
                    .child(div().flex_1().child(self.env_value.clone()))
                    .child(button(
                        "env-add",
                        "追加",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.add_env(None, cx)),
                    )),
            )
            .into_any_element()
    }
}

impl Settings {
    /// profile/skills の skill の一覧への出し方（skills.rs。docs/ccc2-profile-skills-design.md の D5 ①）。
    /// 選ぶと profile/skills.json に保存し、次に起動するエージェントから効く。
    pub(super) fn profile_skills_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel();
        let paths = crate::config::Paths::for_account(&sel.id);
        let profile = paths.profile();
        let skills = crate::skills::profile_skills(&profile);
        let settings: serde_json::Value = std::fs::read_to_string(profile.join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let now = crate::skills::effective(&profile, &settings);
        let listed: usize = skills
            .iter()
            .filter(|s| {
                now.get(&s.name)
                    .copied()
                    .unwrap_or(crate::skills::Listing::On)
                    == crate::skills::Listing::On
            })
            .map(|s| s.desc_bytes)
            .sum();
        let mut rows = div().flex().flex_col().gap_1();
        if skills.is_empty() {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("profile/skills に skill はありません"),
            );
        }
        for sk in &skills {
            let cur = now
                .get(&sk.name)
                .copied()
                .unwrap_or(crate::skills::Listing::On);
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme::card())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(theme::mono())
                        .child(sk.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("説明 {:.1}KB", sk.desc_bytes as f64 / 1024.0)),
                );
            for l in crate::skills::Listing::ALL {
                let name = sk.name.clone();
                let id = sel.id.clone();
                let color = if l == cur {
                    theme::accent()
                } else {
                    theme::dim()
                };
                let label = if l == cur {
                    format!("● {}", l.label())
                } else {
                    l.label().to_string()
                };
                row = row.child(button(
                    &format!("skill-{}-{}", sk.name, l.label()),
                    &label,
                    color,
                    cx.listener(move |this, _, _, cx| {
                        let paths = crate::config::Paths::for_account(&id);
                        match crate::skills::set_listing(&paths, &name, l) {
                            Ok(()) => this.ok(format!(
                                "skill {name} を「{}」にしました（次に起動するエージェントから）",
                                l.label()
                            )),
                            Err(e) => this.err(format!("保存できませんでした: {e}")),
                        }
                        cx.notify();
                    }),
                ));
            }
            rows = rows.child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("profile の skill の一覧への出し方"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(format!(
                        "説明は使わない会話でも毎回読み込まれます（いま説明を出している分 {:.1}KB）。「名前だけ」にすると、名前を言えば使えます。plugin の skill は 設定 → plugin で選びます",
                        listed as f64 / 1024.0
                    )),
            )
            .child(rows)
            .into_any_element()
    }
}
