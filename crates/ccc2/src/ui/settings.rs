//! 設定ウィンドウ（全アカウント共通。どのアカウントのウィンドウから開いても同じ内容）。
//!
//! ```text
//! ┌ secret（Keychain）: 保存している名前の一覧（どのアカウントが使っているか）/ 追加・上書き / 削除 ┐
//! │ エージェントに渡す secret: 全アカウントの割り当て / 割り当て先を選んで追加（複数可）          │
//! │ API の中継が信頼する追加の CA: PEM のファイルのパスの一覧 / 追加・外す                        │
//! │ PATH に足すディレクトリ: 一覧 / 追加・直す・外す・並べ替え（ui/path_editor.rs）               │
//! │ アカウント: [会社 Claude] [LLM 基盤] [Claude Max]  ← タブで選ぶ                            │
//! │   認証（状態・扱い・ログイン）/ 環境変数 / claude の設定（profile）を開く                   │
//! └───────────────────────────────────────────────────────────────────────────────┘
//! ```
//! secret の値は画面に出さない（入力は伏せ字、一覧は名前だけ）。

use super::components::{button, chip, section_title};
use super::text_input::{Submitted, TextInput, input, multiline_input};
use super::theme;
use crate::auth::AuthState;
use crate::config::{Account, AuthMode, Config, expand_home};
use crate::orchestrator::Cmd;
use ccc2_secrets::{Store, valid_env_name, valid_name};
use gpui::{
    AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Window, div, prelude::*,
    px, rgb,
};
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::Duration;

pub struct Settings {
    /// このアプリで開いているアカウントへの送り先（認証の操作・設定の変更を伝える）
    txs: HashMap<String, Sender<Cmd>>,
    store: Store,
    names: Vec<String>,
    list_error: Option<String>,
    auth: AuthState,
    stalled: Vec<String>,
    /// 割り当てに使う secret
    picked: Option<String>,
    /// 全アカウント（設定ファイルから読み直す）
    accounts: Vec<Account>,
    /// アカウントの項目で選んでいるアカウント（ID）
    selected: String,
    /// 割り当て先のアカウント（ID）
    targets: std::collections::BTreeSet<String>,
    /// 削除の確認中の secret
    confirm_delete: Option<String>,
    note: Option<(bool, String)>,
    new_name: Entity<TextInput>,
    new_value: Entity<TextInput>,
    assign_env: Entity<TextInput>,
    env_key: Entity<TextInput>,
    env_value: Entity<TextInput>,
    /// API の中継が信頼する追加の CA（設定ファイルの `extra_ca_certs`）
    extra_ca: Vec<String>,
    ca_path: Entity<TextInput>,
    /// Main session の記憶（決まりごと・短期の記憶・直近の会話の上限）
    memory: Entity<super::memory::MemoryEditor>,
    /// PATH に足すディレクトリ（設定ファイルの `extra_path`）
    path: Entity<super::path_editor::PathEditor>,
    scroll: gpui::ScrollHandle,
    _subs: Vec<Subscription>,
}

impl Settings {
    pub fn new(focus: Option<String>, cx: &mut Context<Self>) -> Self {
        let new_name = input(cx, "名前（例: github-token）");
        let new_value = cx.new(|cx| {
            TextInput::new(cx, "値（伏せ字で入力。Shift+Enter で保存・Enter で改行）")
                .masked()
                .multiline()
        });
        let assign_env = input(cx, "環境変数の名前（例: GITHUB_TOKEN）");
        let env_key = input(cx, "名前（例: AWS_PROFILE）");
        let env_value = multiline_input(cx, "値（Shift+Enter で追加・Enter で改行）");
        let ca_path = input(
            cx,
            "PEM のファイルのパス（例: /opt/homebrew/etc/openssl@3/certs/ca.pem）",
        );
        let subs = vec![
            cx.subscribe(&ca_path, |this, _, ev: &Submitted, cx| {
                this.add_ca(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&new_value, |this, _, ev: &Submitted, cx| {
                this.save_secret(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&assign_env, |this, _, ev: &Submitted, cx| {
                this.assign(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&env_value, |this, _, ev: &Submitted, cx| {
                this.add_env(Some(ev.0.clone()), cx)
            }),
        ];
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                if this.update(cx, |v, cx| v.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let memory = cx.new(super::memory::MemoryEditor::new);
        let path = cx.new(super::path_editor::PathEditor::new);
        let mut s = Settings {
            txs: HashMap::new(),
            store: Store::default(),
            names: vec![],
            list_error: None,
            auth: AuthState::Unknown,
            stalled: vec![],
            picked: None,
            accounts: vec![],
            selected: String::new(),
            targets: std::collections::BTreeSet::new(),
            confirm_delete: None,
            note: None,
            new_name,
            new_value,
            assign_env,
            env_key,
            env_value,
            extra_ca: vec![],
            ca_path,
            memory,
            path,
            scroll: gpui::ScrollHandle::new(),
            _subs: subs,
        };
        s.reload_names();
        s.reload_accounts();
        s.selected = focus
            .or_else(|| Config::load().ok().and_then(|c| c.default_account))
            .or_else(|| s.accounts.first().map(|a| a.id.clone()))
            .unwrap_or_default();
        s.targets.insert(s.selected.clone());
        s.tick(cx);
        s
    }

    /// アカウントのタブを選ぶ。
    pub fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = id;
        self.tick(cx);
        cx.notify();
    }

    /// アカウントの項目で選んでいるアカウント。
    fn sel(&self) -> Account {
        self.accounts
            .iter()
            .find(|a| a.id == self.selected)
            .cloned()
            .unwrap_or_else(|| {
                serde_json::from_value(serde_json::json!({"id": self.selected})).unwrap()
            })
    }

    /// 選んでいるアカウントをこのアプリで開いているか。認証の状態とログインはそのときだけ扱える。
    fn sel_is_running(&self) -> bool {
        self.txs.contains_key(&self.selected)
    }

    fn send_selected(&self, cmd: Cmd) {
        if let Some(tx) = self.txs.get(&self.selected) {
            let _ = tx.send(cmd);
        }
    }

    /// 設定ファイルから全アカウントを読み直す。
    fn reload_accounts(&mut self) {
        if let Ok(c) = Config::load() {
            self.accounts = c.accounts;
            self.extra_ca = c.extra_ca_certs;
        }
    }

    fn label_of(&self, id: &str) -> String {
        self.accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.label().to_string())
            .unwrap_or_else(|| id.to_string())
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let ws = cx.global::<super::workspace::Workspace>();
        self.txs = ws
            .open
            .iter()
            .map(|(k, o)| (k.clone(), o.tx.clone()))
            .collect();
        let (auth, stalled) = match ws.open.get(&self.selected) {
            Some(o) => {
                let s = o.shared.lock().unwrap();
                (s.auth.clone(), s.auth_stalled.clone())
            }
            None => (AuthState::Unknown, vec![]),
        };
        if auth != self.auth || stalled != self.stalled {
            self.auth = auth;
            self.stalled = stalled;
            cx.notify();
        }
        // 別のウィンドウ（別のアカウント）で割り当てを変えたときに追いつく
        let before: Vec<_> = self.accounts.iter().map(|a| a.secrets.clone()).collect();
        self.reload_accounts();
        let after: Vec<_> = self.accounts.iter().map(|a| a.secrets.clone()).collect();
        if before != after {
            cx.notify();
        }
        let sel = self.sel();
        let label = sel.label().to_string();
        self.memory.update(cx, |m, cx| {
            m.set_account(&sel.id, &label, sel.main_recall_chars, cx)
        });
    }

    fn reload_names(&mut self) {
        match self.store.list() {
            Ok(n) => {
                self.names = n;
                self.list_error = None;
            }
            Err(e) => self.list_error = Some(e.to_string()),
        }
    }

    fn ok(&mut self, s: impl Into<String>) {
        self.note = Some((true, s.into()));
    }

    fn err(&mut self, s: impl Into<String>) {
        self.note = Some((false, s.into()));
    }

    /// 設定ファイルの、選んでいるアカウントを書き換える。
    fn update_account(&mut self, f: impl FnOnce(&mut Account)) -> bool {
        let id = self.selected.clone();
        self.update_any(&id, f)
    }

    /// 設定ファイルの任意のアカウントを書き換える。
    /// ほかのアカウントの ccc2 は、設定ファイルの変化を見て読み直す。
    fn update_any(&mut self, id: &str, f: impl FnOnce(&mut Account)) -> bool {
        match Config::update_account(id, f) {
            Ok(a) => {
                if let Some(tx) = self.txs.get(&a.id) {
                    let _ = tx.send(Cmd::AccountUpdated(Box::new(a)));
                }
                self.reload_accounts();
                true
            }
            Err(e) => {
                self.err(format!("設定を保存できません: {e}"));
                false
            }
        }
    }

    // ---- 操作 ------------------------------------------------------------

    fn save_secret(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let name = self.new_name.read(cx).text().trim().to_string();
        let value = value.unwrap_or_else(|| self.new_value.read(cx).text());
        if !valid_name(&name) {
            self.err("名前は英数字と . _ - だけで、64 文字までです");
        } else if value.is_empty() {
            self.err("値が空です");
        } else {
            let existed = self.names.contains(&name);
            match self.store.set(&name, &value) {
                Ok(()) => {
                    self.ok(if existed {
                        format!("secret「{name}」の値を置き換えました（次に起動するエージェントから使われます）")
                    } else {
                        format!("secret「{name}」を Keychain に保存しました")
                    });
                    self.new_name.update(cx, |i, cx| i.clear(cx));
                    self.picked = Some(name);
                }
                Err(e) => self.err(e.to_string()),
            }
            self.reload_names();
        }
        self.new_value.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    fn delete_secret(&mut self, name: String, cx: &mut Context<Self>) {
        if self.confirm_delete.as_deref() != Some(name.as_str()) {
            self.confirm_delete = Some(name);
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        match self.store.delete(&name) {
            Ok(()) => {
                self.ok(format!("secret「{name}」を消しました"));
                if self.picked.as_deref() == Some(name.as_str()) {
                    self.picked = None;
                }
            }
            Err(e) => self.err(e.to_string()),
        }
        self.reload_names();
        cx.notify();
    }

    fn assign(&mut self, env: Option<String>, cx: &mut Context<Self>) {
        let env = env
            .unwrap_or_else(|| self.assign_env.read(cx).text())
            .trim()
            .to_string();
        let Some(name) = self.picked.clone() else {
            self.err("先に、上の一覧から渡す secret を選んでください");
            cx.notify();
            return;
        };
        if !valid_env_name(&env) {
            self.err("環境変数の名前は英数字と _ だけで、先頭は数字以外です");
            cx.notify();
            return;
        }
        if self.targets.is_empty() {
            self.err("割り当て先のアカウントを選んでください");
            cx.notify();
            return;
        }
        let targets: Vec<String> = self.targets.iter().cloned().collect();
        // 普通の環境変数として同じ名前を設定済みのアカウントには入れない
        let clash: Vec<String> = self
            .accounts
            .iter()
            .filter(|a| targets.contains(&a.id) && a.env.contains_key(&env))
            .map(|a| a.label().to_string())
            .collect();
        if !clash.is_empty() {
            self.err(format!(
                "{} では {env} を環境変数として設定済みです。先に外してください",
                clash.join(", ")
            ));
            cx.notify();
            return;
        }
        let mut done = vec![];
        for id in &targets {
            let (e2, n2) = (env.clone(), name.clone());
            if self.update_any(id, move |a| {
                a.secrets.insert(e2, n2);
            }) {
                done.push(self.label_of(id));
            }
        }
        if !done.is_empty() {
            self.ok(format!(
                "{} の {env} に secret「{name}」を渡します（次に起動するエージェントから）",
                done.join("・")
            ));
            self.assign_env.update(cx, |i, cx| i.clear(cx));
        }
        cx.notify();
    }

    fn unassign(&mut self, id: String, env: String, cx: &mut Context<Self>) {
        let e2 = env.clone();
        if self.update_any(&id, move |a| {
            a.secrets.remove(&e2);
        }) {
            self.ok(format!(
                "{} の {env} への割り当てを外しました",
                self.label_of(&id)
            ));
        }
        cx.notify();
    }

    fn add_env(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let key = self.env_key.read(cx).text().trim().to_string();
        let value = value.unwrap_or_else(|| self.env_value.read(cx).text());
        if !valid_env_name(&key) {
            self.err("環境変数の名前は英数字と _ だけで、先頭は数字以外です");
        } else if self.sel().secrets.contains_key(&key) {
            self.err(format!(
                "{key} には secret を割り当て済みです。先に外してください"
            ));
        } else {
            let (k2, v2) = (key.clone(), value);
            if self.update_account(move |a| {
                a.env.insert(k2, v2);
            }) {
                self.ok(format!(
                    "環境変数 {key} を渡します（次に起動するエージェントから）"
                ));
                self.env_key.update(cx, |i, cx| i.clear(cx));
                self.env_value.update(cx, |i, cx| i.clear(cx));
            }
        }
        cx.notify();
    }

    fn remove_env(&mut self, key: String, cx: &mut Context<Self>) {
        let k2 = key.clone();
        if self.update_account(move |a| {
            a.env.remove(&k2);
        }) {
            self.ok(format!("環境変数 {key} を外しました"));
        }
        cx.notify();
    }

    fn add_ca(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let path = value
            .unwrap_or_else(|| self.ca_path.read(cx).text())
            .trim()
            .to_string();
        if path.is_empty() {
            self.err("PEM のファイルのパスを入れてください");
        } else if self.extra_ca.contains(&path) {
            self.err(format!("{path} は追加済みです"));
        } else if ccc2_relay::count_certs(&expand_home(&path)) == 0 {
            self.err(format!("{path} から証明書（PEM）を読めません"));
        } else {
            let p2 = path.clone();
            match Config::update(|c| c.extra_ca_certs.push(p2)) {
                Ok(c) => {
                    self.extra_ca = c.extra_ca_certs;
                    self.ca_path.update(cx, |i, cx| i.clear(cx));
                    self.ok(format!(
                        "{path} を追加しました（次に起動するエージェントから使います）"
                    ));
                }
                Err(e) => self.err(format!("設定を保存できません: {e}")),
            }
        }
        cx.notify();
    }

    fn remove_ca(&mut self, path: String, cx: &mut Context<Self>) {
        let p2 = path.clone();
        match Config::update(|c| c.extra_ca_certs.retain(|p| *p != p2)) {
            Ok(c) => {
                self.extra_ca = c.extra_ca_certs;
                self.ok(format!(
                    "{path} を外しました（次に起動するエージェントから）"
                ));
            }
            Err(e) => self.err(format!("設定を保存できません: {e}")),
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: AuthMode, cx: &mut Context<Self>) {
        if self.update_account(move |a| a.auth = mode) {
            self.ok(format!("認証の扱いを「{}」にしました", mode.label()));
        }
        cx.notify();
    }

    /// 開発・画面確認用の操作（メインの画面の `settings-*` 命令から呼ぶ）。
    pub fn dev_command(&mut self, cmd: &str, arg: &str, cx: &mut Context<Self>) {
        match cmd {
            "pick" => self.picked = Some(arg.to_string()),
            "all" => self.targets = self.accounts.iter().map(|a| a.id.clone()).collect(),
            "assign" => self.assign(Some(arg.to_string()), cx),
            "bottom" => self.scroll.scroll_to_bottom(),
            // 上から <px> だけ送る（画面確認で途中の欄を見るため）
            "scroll" => self.scroll.set_offset(gpui::point(
                gpui::px(0.),
                -gpui::px(arg.trim().parse().unwrap_or(0.)),
            )),
            "memory" => self.memory.update(cx, |m, cx| m.dev_command(arg, cx)),
            "path" => self.path.update(cx, |p, cx| p.dev_command(arg, cx)),
            _ => eprintln!("ccc2: unknown settings command: {cmd}"),
        }
        self.reload_names();
        cx.notify();
    }

    // ---- 描画 ------------------------------------------------------------

    fn auth_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
                div().text_xs().text_color(theme::muted()).child(
                    "自動: claude.ai などのログインなら ccc2 がログインを管理し、token を渡す構成ならログインしません",
                ),
            )
            .when(running && !self.stalled.is_empty(), |d| {
                d.child(div().text_xs().text_color(theme::warn()).child(format!(
                    "認証エラーで止まっているエージェント: {}（認証が戻ったら続きを促します）",
                    self.stalled.join(", ")
                )))
            })
            .into_any_element()
    }

    fn secrets_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
                            "本当に消す"
                        } else {
                            "消す"
                        },
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.delete_secret(n1.clone(), cx)),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picked = Some(n2.clone());
                        cx.notify();
                    })),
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

    fn assign_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
                        .child(div().font_family(theme::mono()).child(env.clone()))
                        .child(div().text_color(theme::dim()).child("←"))
                        .child(div().font_family(theme::mono()).child(name.clone()))
                        .when(missing, |d| {
                            d.child(chip("Keychain にありません", theme::danger()))
                        })
                        .child(div().flex_1())
                        .child(button(
                            &format!("unassign-{}-{env}", a.id),
                            "外す",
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
            .unwrap_or_else(|| "（上の一覧で secret を選ぶ）".into());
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

    /// アカウントごとの項目（タブで選ぶ）: 認証・環境変数・claude の設定（profile）。
    fn account_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel();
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
        let profile = crate::config::Paths::for_account(&sel.id).profile();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("アカウント"))
            .child(tabs)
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
                                "ID: {}（変えられません）・レベル {}",
                                sel.id,
                                sel.level.label()
                            )))
                            .child(div().flex_1())
                            .child(button(
                                "open-profile",
                                "claude の設定（profile）を開く",
                                theme::dim(),
                                cx.listener(move |_, _, _, _| {
                                    let _ = std::fs::create_dir_all(&profile);
                                    let _ =
                                        std::process::Command::new("open").arg(&profile).spawn();
                                }),
                            )),
                    )
                    .child(self.auth_section(cx))
                    .child(self.env_section(cx)),
            )
            .into_any_element()
    }

    fn ca_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(div().font_family(theme::mono()).child(p.clone()))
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
                        "外す",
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
                         （macOS のルート証明書に加えて使う。キーチェーンは読まない）",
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

    fn env_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(format!("{k}={v}"))
                    .child(div().flex_1())
                    .child(button(
                        &format!("env-del-{k}"),
                        "外す",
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

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.note.clone();
        div()
            .id("settings")
            .flex()
            .flex_col()
            .gap_5()
            .size_full()
            .p_5()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(15.))
                            .child("ccc2 の設定"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("すべてのアカウントで共通"),
                    )
                    .child(div().flex_1())
                    .child(button(
                        "open-config",
                        "設定ファイルを開く",
                        theme::dim(),
                        cx.listener(|_, _, _, _| {
                            let _ = std::process::Command::new("open")
                                .arg("-t")
                                .arg(Config::path())
                                .spawn();
                        }),
                    )),
            )
            .when_some(note, |d, (ok, s)| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            })
            .child(self.secrets_section(cx))
            .child(self.assign_section(cx))
            .child(self.ca_section(cx))
            .child(self.path.clone())
            .child(self.account_section(cx))
            .child(self.memory.clone())
    }
}

/// 残り時間を「3 時間 20 分」のように。
fn remaining(at_ms: i64) -> String {
    remaining_at(ccc2_board::now_ms(), at_ms)
}

/// `now`（ミリ秒）から `at_ms` までの残りの表示（`remaining` の中身。テストのため時刻を受け取る）。
fn remaining_at(now: i64, at_ms: i64) -> String {
    let left = (at_ms - now) / 1000;
    if left <= 0 {
        return "期限切れ".into();
    }
    let (d, h, m) = (left / 86400, (left % 86400) / 3600, (left % 3600) / 60);
    if d > 0 {
        format!("{d} 日 {h} 時間")
    } else if h > 0 {
        format!("{h} 時間 {m} 分")
    } else {
        format!("{m} 分")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_picks_the_unit() {
        let now = 1_000_000_000;
        assert_eq!(remaining_at(now, now), "期限切れ");
        assert_eq!(remaining_at(now, now - 1), "期限切れ");
        assert_eq!(remaining_at(now, now + 30_000), "0 分");
        assert_eq!(remaining_at(now, now + 125 * 60_000), "2 時間 5 分");
        assert_eq!(
            remaining_at(now, now + (2 * 86_400 + 3 * 3_600 + 59) * 1000),
            "2 日 3 時間"
        );
    }
}
