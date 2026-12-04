//! 設定ウィンドウの「GitHub のトークンの取得方法」（設定ファイルの `accounts[].github.token_sources`。アカウントごと）。
//!
//! ```text
//! ┌ トークンの取得方法（アカウント: 会社）                                          ┐
//! │ 説明（値は書かない・いつ効くか）                                              │
//! │ default  gh                                       [↑] [↓] [編集] [削除]     │
//! │ bot      ghtkn・app org/write・期限 30m 以上         [↑] [↓] [編集] [削除]     │
//! │ ┌ 編集: bot ───────────────────────────────────────────────────────┐   │
//! │ │ 名前 [bot      ]  種類 (gh) (●ghtkn) (command) …                       │   │
//! │ │ host [github.com]  app (● org/write) (○ org/read) [手で入れる   ]        │   │
//! │ │ [保存] [キャンセル]                                                         │   │
//! │ └──────────────────────────────────────────────────────────────┘   │
//! │ [取得方法を追加]                                                               │
//! └─────────────────────────────────────────────────────────────────┘
//! ```
//! 変えるたびに設定ファイルへ保存する（token_sources.rs。ほかの項目を保つ）。トークンの値は扱わない。

use super::components::{button, chip, section_title};
use super::text_input::{TextInput, input, multiline_input};
use super::theme;
use crate::token_sources::{Draft, KINDS, Op, kind_hint, summary, update};
use ccc2_github::SourceDef;
use gpui::{AnyElement, Context, Entity, FontWeight, Window, div, prelude::*, px};

/// 直している（足している）取り方。
struct Editing {
    /// 直している名前（None なら新しく足す）
    original: Option<String>,
    kind: &'static str,
    manage_agent: bool,
    stop_on_exit: bool,
}

/// 入力欄（種類ごとに使うものだけを出す）。
struct Inputs {
    name: Entity<TextInput>,
    host: Entity<TextInput>,
    app: Entity<TextInput>,
    min_expiration: Entity<TextInput>,
    argv: Entity<TextInput>,
    cache_secs: Entity<TextInput>,
    secret: Entity<TextInput>,
    var: Entity<TextInput>,
    app_id: Entity<TextInput>,
    installation_id: Entity<TextInput>,
    key_secret: Entity<TextInput>,
}

pub struct TokenSourcesEditor {
    account: String,
    label: String,
    /// 書いた順の取り方（設定ファイルから読み直す）
    list: Vec<(String, SourceDef)>,
    editing: Option<Editing>,
    /// 消す確認をしている名前
    confirm_remove: Option<String>,
    /// ghtkn の設定から読んだ app（読めなければ理由）
    ghtkn_apps: Option<Result<Vec<String>, String>>,
    note: Option<(bool, String)>,
    inp: Inputs,
}

impl TokenSourcesEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let inp = Inputs {
            name: input(cx, "名前（例: default・bot）"),
            host: input(cx, "github.com"),
            app: input(cx, "app の名前（空なら ghtkn の既定）"),
            min_expiration: input(cx, "30m"),
            argv: multiline_input(cx, "コマンド（1 行に引数 1 つ。例: op / read / op://…）"),
            cache_secs: input(cx, "300"),
            secret: input(cx, "secret の名前（設定の secret にあるもの）"),
            var: input(cx, "空なら GH_TOKEN、次に GITHUB_TOKEN"),
            app_id: input(cx, "App の ID"),
            installation_id: input(cx, "インストールの ID（数）"),
            key_secret: input(cx, "秘密鍵（PEM）の secret の名前"),
        };
        TokenSourcesEditor {
            account: String::new(),
            label: String::new(),
            list: vec![],
            editing: None,
            confirm_remove: None,
            ghtkn_apps: None,
            note: None,
            inp,
        }
    }

    /// 選んでいるアカウントを合わせ、設定ファイルから読み直す（設定ウィンドウの定期の読み直しから呼ぶ）。
    pub fn set_account(&mut self, id: &str, label: &str, cx: &mut Context<Self>) {
        if self.account != id {
            self.account = id.to_string();
            self.editing = None;
            self.confirm_remove = None;
            self.note = None;
        }
        self.label = label.to_string();
        let list = load(id);
        if list != self.list {
            self.list = list;
            cx.notify();
        }
    }

    fn run(&mut self, op: Op, cx: &mut Context<Self>) -> bool {
        let ok = match update(&self.account, &op) {
            Ok(g) => {
                self.list = g.token_sources.into_iter().collect();
                // 名前が消える操作は、その名前を選んでいた Project に響く
                let gone = matches!(&op, Op::Remove(_))
                    || matches!(&op, Op::Edit { name, new_name, .. } if name != new_name);
                self.note = Some((
                    true,
                    format!(
                        "{}（すぐ効きます。再起動は要りません）{}",
                        op.done_label(),
                        if gone {
                            "。この名前を選んでいた Project は、Project の編集で選び直してください"
                        } else {
                            ""
                        }
                    ),
                ));
                true
            }
            Err(e) => {
                self.note = Some((false, e));
                false
            }
        };
        cx.notify();
        ok
    }

    /// 覚えたトークンを捨てて、次に要るときに取り直す（`HubCmd::Retry`。再ログインが要る印も消す）。
    fn retry(&mut self, name: &str, cx: &mut Context<Self>) {
        self.note = Some(match crate::github::hub_of(&self.account) {
            Some(h) => {
                h.lock()
                    .unwrap()
                    .cmds
                    .push(crate::github::HubCmd::Retry(name.to_string()));
                (
                    true,
                    format!("{name}: 覚えたトークンを捨てました。次に GitHub から取得するときに再取得します"),
                )
            }
            None => (
                false,
                "このアカウントの GitHub 連携が動いていません（アカウントの画面を開いてから押してください）".into(),
            ),
        });
        cx.notify();
    }

    /// ghtkn の取り方でログインし直す（`HubCmd::Relogin`: ghtkn revoke → ghtkn auth）。
    fn relogin(&mut self, name: &str, cx: &mut Context<Self>) {
        self.note = Some(match crate::github::hub_of(&self.account) {
            Some(h) => {
                h.lock()
                    .unwrap()
                    .cmds
                    .push(crate::github::HubCmd::Relogin(name.to_string()));
                crate::github::ghtkn::show_login();
                (
                    true,
                    format!("{name}: 古いトークンを取り消して（ghtkn revoke）、再取得します（ghtkn auth）。下とアカウントの画面に出るコードを GitHub に入れてください"),
                )
            }
            None => (
                false,
                "このアカウントの GitHub 連携が動いていません（アカウントの画面を開いてから押してください）".into(),
            ),
        });
        cx.notify();
    }

    /// ghtkn のログイン（し直し）の進み具合（コード・URL・SSO の URL）。動いていなければ None。
    fn auth_status(&self) -> Option<AnyElement> {
        let a = crate::github::ghtkn::view().lock().unwrap().auth.clone()?;
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .text_xs()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if a.relogin {
                        "ghtkn のログインし直し（revoke → auth）"
                    } else {
                        "ghtkn のログイン（auth）"
                    }),
            );
        if a.relogin {
            col = col.child(div().child(match a.revoked {
                None => "古いトークンを取り消しています（ghtkn revoke）…",
                Some(true) => "古いトークンを取り消しました（ghtkn revoke）。同じ App を使うほかのツール（コンソールの gh など）もトークンの再取得が必要になります",
                Some(false) => "古いトークンを取り消せませんでした（ghtkn revoke）",
            }));
        }
        col = match (&a.code, &a.done) {
            (_, Some((true, _))) => col.child(
                div()
                    .text_color(theme::ok())
                    .child("ログインできました。PR を再取得します"),
            ),
            (_, Some((false, m))) => col.child(
                div()
                    .text_color(theme::danger())
                    .child(format!("ログインできませんでした: {m}")),
            ),
            (Some(c), None) => {
                let url = c.url.clone();
                let code = c.code.clone();
                col.child(div().child(format!("GitHub でこのコードを入れてください: {}", c.code)))
                    .child(div().text_color(theme::dim()).child(c.url.clone()))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "tok-auth-copy",
                                "コードをコピー",
                                theme::accent(),
                                move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        code.clone(),
                                    ))
                                },
                            ))
                            .child(button(
                                "tok-auth-open",
                                "ブラウザで開く",
                                theme::accent(),
                                move |_, _, cx| cx.open_url(&url),
                            )),
                    )
            }
            (None, None) => col.child(
                div()
                    .text_color(theme::dim())
                    .child("ghtkn auth を待っています…"),
            ),
        };
        if a.relogin
            && a.done.is_none()
            && let Some(u) = a.sso_url
        {
            let u2 = u.clone();
            col = col
                .child(div().child("組織の SSO の認可も要ります:"))
                .child(div().text_color(theme::dim()).child(u))
                .child(button(
                    "tok-auth-sso",
                    "組織の SSO の認可を開く",
                    theme::accent(),
                    move |_, _, cx| cx.open_url(&u2),
                ));
        }
        Some(col.into_any_element())
    }

    fn set(&self, e: &Entity<TextInput>, s: &str, cx: &mut Context<Self>) {
        e.update(cx, |i, cx| i.set_text(s, cx));
    }

    /// 足す・直す欄を開く（`name` が None なら新しく足す）。
    fn open(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let def = name.as_ref().and_then(|n| {
            self.list
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, d)| d.clone())
        });
        let d = def.as_ref().map(Draft::from_def).unwrap_or_default();
        let new_name = if name.is_none() && !self.list.iter().any(|(k, _)| k == "default") {
            "default".to_string()
        } else {
            name.clone().unwrap_or_default()
        };
        self.set(&self.inp.name, &new_name, cx);
        self.set(&self.inp.host, &d.host, cx);
        self.set(&self.inp.app, &d.app, cx);
        self.set(&self.inp.min_expiration, &d.min_expiration, cx);
        self.set(&self.inp.argv, &d.argv, cx);
        self.set(&self.inp.cache_secs, &d.cache_secs, cx);
        self.set(&self.inp.secret, &d.secret, cx);
        self.set(&self.inp.var, &d.var, cx);
        self.set(&self.inp.app_id, &d.app_id, cx);
        self.set(&self.inp.installation_id, &d.installation_id, cx);
        self.set(&self.inp.key_secret, &d.key_secret, cx);
        self.editing = Some(Editing {
            original: name,
            kind: d.kind,
            manage_agent: d.manage_agent,
            stop_on_exit: d.stop_on_exit,
        });
        self.confirm_remove = None;
        self.note = None;
        self.refresh_ghtkn();
        cx.notify();
    }

    fn set_kind(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        if let Some(e) = self.editing.as_mut() {
            e.kind = kind;
        }
        self.refresh_ghtkn();
        cx.notify();
    }

    fn refresh_ghtkn(&mut self) {
        if self.editing.as_ref().is_some_and(|e| e.kind == "ghtkn") {
            self.ghtkn_apps = Some(crate::token_sources::ghtkn_apps());
        }
    }

    fn draft(&self, cx: &Context<Self>) -> Option<(String, Draft)> {
        let e = self.editing.as_ref()?;
        let t = |i: &Entity<TextInput>| i.read(cx).text();
        Some((
            t(&self.inp.name).trim().to_string(),
            Draft {
                kind: e.kind,
                host: t(&self.inp.host),
                app: t(&self.inp.app),
                manage_agent: e.manage_agent,
                min_expiration: t(&self.inp.min_expiration),
                stop_on_exit: e.stop_on_exit,
                argv: t(&self.inp.argv),
                cache_secs: t(&self.inp.cache_secs),
                secret: t(&self.inp.secret),
                var: t(&self.inp.var),
                app_id: t(&self.inp.app_id),
                installation_id: t(&self.inp.installation_id),
                key_secret: t(&self.inp.key_secret),
            },
        ))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some((name, draft)) = self.draft(cx) else {
            return;
        };
        let def = match draft.to_def() {
            Ok(d) => d,
            Err(e) => {
                self.note = Some((false, e));
                cx.notify();
                return;
            }
        };
        let op = match self.editing.as_ref().and_then(|e| e.original.clone()) {
            Some(orig) => Op::Edit {
                name: orig,
                new_name: name,
                def,
            },
            None => Op::Add(name, def),
        };
        if self.run(op, cx) {
            self.editing = None;
        }
    }

    /// 開発・画面確認用（`settings-tokens <命令>`）: `new` / `edit <名前>` / `kind <種類>` /
    /// `field <欄> <値>`（name・host・app・min・argv・cache・secret・var・app_id・iid・key）/
    /// `toggle manage|stop` / `save` / `cancel` / `del <名前>`（確認を出す）/ `del! <名前>` / `up|down <名前>`。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match cmd {
            "new" => self.open(None, cx),
            "retry" => self.retry(rest, cx),
            "relogin" => self.relogin(rest, cx),
            "edit" => self.open(Some(rest.to_string()), cx),
            "kind" => {
                if let Some(k) = KINDS.iter().find(|k| **k == rest) {
                    self.set_kind(k, cx)
                }
            }
            "field" => {
                let (f, v) = rest.split_once(' ').unwrap_or((rest, ""));
                let v = v.replace("\\n", "\n");
                let e = match f {
                    "name" => &self.inp.name,
                    "host" => &self.inp.host,
                    "app" => &self.inp.app,
                    "min" => &self.inp.min_expiration,
                    "argv" => &self.inp.argv,
                    "cache" => &self.inp.cache_secs,
                    "secret" => &self.inp.secret,
                    "var" => &self.inp.var,
                    "app_id" => &self.inp.app_id,
                    "iid" => &self.inp.installation_id,
                    "key" => &self.inp.key_secret,
                    _ => return,
                }
                .clone();
                self.set(&e, &v, cx);
            }
            "toggle" => {
                if let Some(e) = self.editing.as_mut() {
                    match rest {
                        "manage" => e.manage_agent = !e.manage_agent,
                        "stop" => e.stop_on_exit = !e.stop_on_exit,
                        _ => {}
                    }
                }
            }
            "save" => self.save(cx),
            "cancel" => self.editing = None,
            "del" => self.confirm_remove = Some(rest.to_string()),
            "del!" => {
                self.run(Op::Remove(rest.to_string()), cx);
            }
            "up" => {
                self.run(Op::Move(rest.to_string(), -1), cx);
            }
            "down" => {
                self.run(Op::Move(rest.to_string(), 1), cx);
            }
            _ => eprintln!("ccc2: unknown tokens command: {line}"),
        }
        cx.notify();
    }

    fn row(&self, i: usize, name: &str, def: &SourceDef, cx: &mut Context<Self>) -> AnyElement {
        let last = i + 1 == self.list.len();
        let n = name.to_string();
        let confirming = self.confirm_remove.as_deref() == Some(name);
        let mut r = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::card())
            .child(
                // 長い名前は枠の幅で … で切る（隣の説明に重ならない）
                div()
                    .w(px(110.))
                    .flex_shrink_0()
                    .truncate()
                    .font_family(theme::mono())
                    .child(n.clone()),
            )
            .child(div().flex_1().min_w_0().text_xs().child(summary(def)));
        if confirming {
            let a = n;
            return r
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::danger())
                        .child("削除しますか？"),
                )
                .child(button(
                    &format!("tok-del-yes-{i}"),
                    "削除",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| {
                        this.confirm_remove = None;
                        this.run(Op::Remove(a.clone()), cx);
                    }),
                ))
                .child(button(
                    &format!("tok-del-no-{i}"),
                    "キャンセル",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.confirm_remove = None;
                        cx.notify();
                    }),
                ))
                .into_any_element();
        }
        if i > 0 {
            let a = n.clone();
            r = r.child(button(
                &format!("tok-up-{i}"),
                "↑",
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    this.run(Op::Move(a.clone(), -1), cx);
                }),
            ));
        }
        if !last {
            let a = n.clone();
            r = r.child(button(
                &format!("tok-down-{i}"),
                "↓",
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    this.run(Op::Move(a.clone(), 1), cx);
                }),
            ));
        }
        if matches!(def, SourceDef::Ghtkn { .. }) {
            let d = n.clone();
            r = r.child(button(
                &format!("tok-relogin-{i}"),
                "ログインし直す（revoke → auth）",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.relogin(&d, cx)),
            ));
        }
        let a = n.clone();
        let b = n.clone();
        let c = n;
        // 取り方が「使えます」のままでも、覚えたトークンを捨てて次に要るときに取り直す
        // （外でトークンを取り消した・取り直したとき。SAML で取り消されたトークンは 403 になる）
        r.child(button(
            &format!("tok-retry-{i}"),
            "トークンを再取得",
            theme::dim(),
            cx.listener(move |this, _, _, cx| this.retry(&c, cx)),
        ))
        .child(button(
            &format!("tok-edit-{i}"),
            "編集",
            theme::dim(),
            cx.listener(move |this, _, _, cx| this.open(Some(a.clone()), cx)),
        ))
        .child(button(
            &format!("tok-del-{i}"),
            "削除",
            theme::danger(),
            cx.listener(move |this, _, _, cx| {
                this.confirm_remove = Some(b.clone());
                cx.notify();
            }),
        ))
        .into_any_element()
    }

    fn field(label: &str, body: impl IntoElement) -> gpui::Div {
        div()
            .flex()
            .items_start()
            .gap_2()
            .child(
                div()
                    .w(px(130.))
                    .pt(px(4.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(label.to_string()),
            )
            .child(div().flex_1().min_w_0().child(body))
    }

    fn toggle(
        id: &str,
        on: bool,
        label: &str,
        cx: &mut Context<Self>,
        f: fn(&mut Editing),
    ) -> AnyElement {
        let label = format!("{}{label}", if on { "☑ " } else { "☐ " });
        button(
            id,
            &label,
            if on { theme::ok() } else { theme::dim() },
            cx.listener(move |this, _, _, cx| {
                if let Some(e) = this.editing.as_mut() {
                    f(e);
                }
                cx.notify();
            }),
        )
        .into_any_element()
    }

    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(e) = self.editing.as_ref() else {
            return div().into_any_element();
        };
        let kind = e.kind;
        let mut kinds = div().flex().flex_wrap().gap_1();
        for k in KINDS {
            let on = k == kind;
            kinds = kinds.child(button(
                &format!("tok-kind-{k}"),
                &format!("{}{k}", if on { "● " } else { "○ " }),
                if on { theme::ok() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| this.set_kind(k, cx)),
            ));
        }
        let title = match &e.original {
            Some(n) => format!("編集: {n}"),
            None => "取得方法を追加".to_string(),
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(Self::field("名前", self.inp.name.clone()))
            .child(Self::field(
                "種類",
                div().flex().flex_col().gap_1().child(kinds).child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(kind_hint(kind)),
                ),
            ))
            .child(Self::field("host", self.inp.host.clone()));
        match kind {
            "ghtkn" => {
                let mut apps = div().flex().flex_wrap().items_center().gap_1();
                let now = self.inp.app.read(cx).text();
                match &self.ghtkn_apps {
                    Some(Ok(list)) => {
                        for a in list {
                            let on = now.trim() == a;
                            let v = a.clone();
                            apps = apps.child(button(
                                &format!("tok-app-{a}"),
                                &format!("{}{a}", if on { "● " } else { "○ " }),
                                if on { theme::ok() } else { theme::dim() },
                                cx.listener(move |this, _, _, cx| {
                                    let i = this.inp.app.clone();
                                    this.set(&i, &v, cx);
                                    cx.notify();
                                }),
                            ));
                        }
                    }
                    Some(Err(why)) => {
                        // 長いパスでも折り返すように、横並びの箱ではなく 1 つの文の箱にする
                        apps = div()
                            .w_full()
                            .text_xs()
                            .text_color(theme::warn())
                            .child(format!(
                                "ghtkn の設定から選べません: {why}。下に手で入れてください"
                            ));
                    }
                    None => {}
                }
                body = body
                    .child(Self::field(
                        "app（ghtkn.yaml から選ぶ）",
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(apps)
                            .child(self.inp.app.clone()),
                    ))
                    .child(Self::field(
                        "残りの期限の下限",
                        self.inp.min_expiration.clone(),
                    ))
                    .child(Self::field(
                        "agent",
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(Self::toggle(
                                "tok-manage",
                                e.manage_agent,
                                "動いていなければ ccc2 が起動する",
                                cx,
                                |e| e.manage_agent = !e.manage_agent,
                            ))
                            .child(Self::toggle(
                                "tok-stop",
                                e.stop_on_exit,
                                "ccc2 の終了で止める",
                                cx,
                                |e| e.stop_on_exit = !e.stop_on_exit,
                            )),
                    ));
            }
            "command" => {
                body = body
                    .child(Self::field("コマンド", self.inp.argv.clone()))
                    .child(Self::field("覚えておく秒数", self.inp.cache_secs.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("シェルを通さずに起動します（| や $ は使えません）。トークンそのものは書かないでください"),
                    );
            }
            "keychain" => body = body.child(Self::field("secret", self.inp.secret.clone())),
            "env" => body = body.child(Self::field("環境変数", self.inp.var.clone())),
            "app_installation" => {
                body = body
                    .child(Self::field("App の ID", self.inp.app_id.clone()))
                    .child(Self::field(
                        "インストールの ID",
                        self.inp.installation_id.clone(),
                    ))
                    .child(Self::field("秘密鍵の secret", self.inp.key_secret.clone()));
            }
            _ => {}
        }
        body.child(
            div()
                .flex()
                .gap_2()
                .child(button(
                    "tok-save",
                    "保存",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| this.save(cx)),
                ))
                .child(button(
                    "tok-cancel",
                    "キャンセル",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.editing = None;
                        cx.notify();
                    }),
                )),
        )
        .into_any_element()
    }
}

/// 設定ファイルの、アカウントの取り方（書いた順）。
fn load(id: &str) -> Vec<(String, SourceDef)> {
    crate::config::Config::load()
        .ok()
        .and_then(|c| c.accounts.into_iter().find(|a| a.id == id))
        .map(|a| a.github.token_sources.into_iter().collect())
        .unwrap_or_default()
}

impl Render for TokenSourcesEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = |s: &str| {
            div()
                .text_xs()
                .text_color(theme::dim())
                .child(s.to_string())
        };
        let mut rows = div().flex().flex_col().gap_1();
        if !self.list.iter().any(|(k, _)| k == "default") {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .child(
                        div()
                            .w(px(110.))
                            .flex_shrink_0()
                            .font_family(theme::mono())
                            .text_color(theme::muted())
                            .child("default"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("書いていないので gh（github.com）を使います"),
                    )
                    .child(chip("既定", theme::dim())),
            );
        }
        for (i, (n, d)) in self.list.clone().iter().enumerate() {
            rows = rows.child(self.row(i, n, d, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(&format!(
                "トークンの取得方法（アカウント: {}）",
                self.label
            )))
            .child(hint(
                "GitHub 連携でトークンを取る方法に名前を付けます。Project の編集の「トークンの取得方法」で、この名前を選びます。ここに書くのは取得方法だけで、トークンの値は書きません。",
            ))
            .child(hint(
                "いつ効くか: 保存するとすぐ（GitHub 連携は設定ファイルの変化を読み直し、変えた取得方法のトークンは再取得します）。ccc2 の再起動は要りません。開いている Project の編集の選択肢は、開き直すと新しくなります。",
            ))
            .when_some(self.note.clone(), |d, (ok, s)| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            })
            .child(rows)
            .children(self.auth_status())
            .child(self.form(cx))
            .when(self.editing.is_none(), |d| {
                d.child(div().flex().child(button(
                    "tok-add",
                    "取得方法を追加",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| this.open(None, cx)),
                )))
            })
    }
}
