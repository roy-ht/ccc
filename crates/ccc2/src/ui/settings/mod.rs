//! 設定ウィンドウ（全アカウント共通。どのアカウントのウィンドウから開いても同じ内容）。
//!
//! 左のサイドバーでセクションを選び、選んだセクションの設定だけを右に出す。
//!
//! ```text
//! ┌ ccc2 の設定       ┬ （保存の結果などの知らせ）                                              ┐
//! │ ▸ アカウント       │ アカウント: [会社 Claude] [LLM 基盤] [Claude Max]  ← タブで選ぶ          │
//! │   決まりごと・記憶 │   認証（状態・扱い・ログイン）/ 環境変数 / claude の設定（profile）を開く │
//! │   secret          │ 決まりごと・記憶: 共通の決まりごと（渡す先つき）/ アカウントの決まりごと・ │
//! │   通知            │   短期の記憶・直近の会話の上限（タブで選んだアカウント。ui/memory.rs）    │
//! │   PATH・証明書     │ secret: Keychain の名前の一覧・追加・削除 / エージェントへの割り当て       │
//! │                   │ 通知: 通知の先・出来事ごとの on/off / Slack の Webhook（ui/notify_editor.rs）│
//! │   GitHub 連携      │ GitHub 連携: トークンの取り方の一覧・足す・直す・消す・並べ替え（ui/token_sources_editor.rs）│
//! │   plugin          │ plugin: 確認待ちの依頼・使っている plugin・入れる・marketplace（ui/plugins_editor.rs）│
//! │ [設定ファイルを開く]│ PATH・証明書: PATH に足すディレクトリ（ui/path_editor.rs）/ 中継の追加の CA │
//! └───────────────────┴──────────────────────────────────────────────────────────────┘
//! ```
//! secret の値は画面に出さない（入力は伏せ字、一覧は名前だけ）。

mod sections;

use super::components::{button, chip, section_title};
use super::text_input::{Submitted, TextInput, input, input_to};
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

/// 設定のセクション（左のサイドバーで選ぶ）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// アカウントごとの認証・環境変数・claude の設定（profile）
    Accounts,
    /// Main session の記憶（共通・アカウントの決まりごと、短期の記憶、直近の会話の上限）
    Rules,
    /// secret（Keychain）とエージェントへの割り当て
    Secrets,
    /// 状態の通知
    Notify,
    /// PATH に足すディレクトリと、API の中継が信頼する追加の CA
    Environment,
    /// GitHub 連携のトークンの取り方（アカウントごと）
    Github,
    /// plugin の導入の管理（アカウントごと。確認待ちの依頼・使っている plugin）
    Plugins,
}

impl Section {
    pub const ALL: [Section; 7] = [
        Section::Accounts,
        Section::Rules,
        Section::Secrets,
        Section::Notify,
        Section::Environment,
        Section::Github,
        Section::Plugins,
    ];

    /// 左のサイドバーの並び（見出しと、その下のセクション）。
    pub const GROUPS: [(&'static str, &'static [Section]); 2] = [
        (
            "アカウント別",
            &[
                Section::Accounts,
                Section::Rules,
                Section::Github,
                Section::Plugins,
            ],
        ),
        (
            "全アカウント共通",
            &[Section::Secrets, Section::Notify, Section::Environment],
        ),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Accounts => "アカウント",
            Section::Rules => "決まりごと・記憶",
            Section::Secrets => "secret",
            Section::Notify => "通知",
            Section::Environment => "PATH・証明書",
            Section::Github => "GitHub 連携",
            Section::Plugins => "plugin",
        }
    }

    /// サイドバーで項目の下に出す短い説明。
    fn detail(self) -> &'static str {
        match self {
            Section::Accounts => "認証・環境変数・profile",
            Section::Rules => "渡す先・短期の記憶・入力の猶予",
            Section::Secrets => "Keychain・割り当て",
            Section::Notify => "macOS・Slack",
            Section::Environment => "PATH・追加の CA",
            Section::Github => "トークンの取得方法",
            Section::Plugins => "追加・削除・確認",
        }
    }

    /// 画面確認の命令で使う名前。
    fn key(self) -> &'static str {
        match self {
            Section::Accounts => "accounts",
            Section::Rules => "rules",
            Section::Secrets => "secrets",
            Section::Notify => "notify",
            Section::Environment => "environment",
            Section::Github => "github",
            Section::Plugins => "plugins",
        }
    }

    fn from_key(s: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|x| x.key() == s)
    }
}

pub struct Settings {
    /// 右に出しているセクション
    section: Section,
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
    /// 状態の通知（設定ファイルの `notify` と、Keychain の Slack の Webhook の URL）
    notify: Entity<super::notify_editor::NotifyEditor>,
    /// GitHub 連携のトークンの取り方（設定ファイルの `accounts[].github.token_sources`）
    tokens: Entity<super::token_sources_editor::TokenSourcesEditor>,
    /// plugin の導入の管理（アカウントごと。ui/plugins_editor.rs）
    plugins: Entity<super::plugins_editor::PluginsEditor>,
    /// ghtkn の支えの状態の版（変わったら GitHub 連携の欄を描き直す）
    gh_rev: u64,
    scroll: gpui::ScrollHandle,
    _subs: Vec<Subscription>,
}

impl Settings {
    pub fn new(focus: Option<String>, cx: &mut Context<Self>) -> Self {
        let new_name = input(cx, "名前（例: github-token）");
        let new_value = cx.new(|cx| {
            TextInput::new(cx, "値（伏せ字で入力）")
                .masked()
                .multiline()
                .submit_label("保存")
        });
        let assign_env = input(cx, "環境変数の名前（例: GITHUB_TOKEN）");
        let env_key = input(cx, "名前（例: AWS_PROFILE）");
        // 環境変数の値は 1 行で足りるので 1 行の欄にし、Enter で追加する
        let env_value = input_to(cx, "値", "追加");
        let ca_path = input_to(
            cx,
            "PEM のファイルのパス（例: /opt/homebrew/etc/openssl@3/certs/ca.pem）",
            "追加",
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
        let notify = cx.new(super::notify_editor::NotifyEditor::new);
        let tokens = cx.new(super::token_sources_editor::TokenSourcesEditor::new);
        let plugins = cx.new(super::plugins_editor::PluginsEditor::new);
        let mut s = Settings {
            section: Section::Accounts,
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
            notify,
            tokens,
            plugins,
            gh_rev: 0,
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

    /// セクションを選ぶ（右の欄は先頭から見せる）。
    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
            self.note = None;
            self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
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
        // ghtkn のログイン（し直し）の進み具合を、GitHub 連携の欄に出し直す
        let gh_rev = crate::github::ghtkn::view().lock().unwrap().rev;
        if gh_rev != self.gh_rev {
            self.gh_rev = gh_rev;
            self.tokens.update(cx, |_, cx| cx.notify());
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
            m.set_account(
                &sel.id,
                &label,
                sel.main_recall_chars,
                sel.main_send_grace_secs,
                (sel.cache_keepalive, sel.cache_keepalive_hours),
                cx,
            )
        });
        self.tokens
            .update(cx, |t, cx| t.set_account(&sel.id, &label, cx));
        // plugin の欄は出しているときだけ読み直す（Task Board を開くため）
        if self.section == Section::Plugins {
            let tx = self.txs.get(&sel.id).cloned();
            self.plugins.update(cx, |p, cx| p.set_account(&sel, tx, cx));
        }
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
        // 割り当てを先に外して設定を保存し、それから Keychain から消す（config.rs の delete_secret_at）
        match crate::config::delete_secret_at(&Config::path(), &self.store, &name) {
            Ok(gone) => {
                self.ok(if gone.is_empty() {
                    format!("secret「{name}」を削除しました")
                } else {
                    format!(
                        "secret「{name}」を削除し、割り当て（{}）も解除しました",
                        crate::config::describe_uses(&gone)
                    )
                });
                if self.picked.as_deref() == Some(name.as_str()) {
                    self.picked = None;
                }
                self.reload_accounts();
                // 開いているアカウントのオーケストレーターに、外した後の設定を伝える
                let ids: std::collections::BTreeSet<_> = gone.iter().map(|u| &u.account).collect();
                for a in self.accounts.iter().filter(|a| ids.contains(&a.id)) {
                    if let Some(tx) = self.txs.get(&a.id) {
                        let _ = tx.send(Cmd::AccountUpdated(Box::new(a.clone())));
                    }
                }
            }
            Err(e) => self.err(e),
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
                "{} では {env} を環境変数として設定済みです。先に削除してください",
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
                "{} の {env} への割り当てを解除しました",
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
                "{key} には secret を割り当て済みです。先に割り当てを解除してください"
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
            self.ok(format!("環境変数 {key} を削除しました"));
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
                    "{path} を削除しました（次に起動するエージェントから）"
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
            // secret の「削除」「本当に削除」を押したのと同じ（画面確認は CCC2_SECRETS=memory で）
            "secret-del" => self.delete_secret(arg.trim().to_string(), cx),
            // 偽の保存先（CCC2_SECRETS=memory）にだけ、仮の値で secret を入れる
            "secret-add" if std::env::var("CCC2_SECRETS").as_deref() == Ok("memory") => {
                if let Err(e) = self.store.set(arg.trim(), "dummy") {
                    self.err(e.to_string());
                }
            }
            "bottom" => self.scroll.scroll_to_bottom(),
            // セクションを選ぶ（accounts / rules / secrets / notify / environment / github）
            "section" => match Section::from_key(arg.trim()) {
                Some(sec) => self.show(sec, cx),
                None => eprintln!("ccc2: unknown settings section: {arg}"),
            },
            // 上から <px> だけ送る（画面確認で途中の欄を見るため）
            "scroll" => self.scroll.set_offset(gpui::point(
                gpui::px(0.),
                -gpui::px(arg.trim().parse().unwrap_or(0.)),
            )),
            "memory" => self.memory.update(cx, |m, cx| m.dev_command(arg, cx)),
            "path" => self.path.update(cx, |p, cx| p.dev_command(arg, cx)),
            "notify" => self.notify.update(cx, |p, cx| p.dev_command(arg, cx)),
            "tokens" => self.tokens.update(cx, |p, cx| p.dev_command(arg, cx)),
            "plugins" => self.plugins.update(cx, |p, cx| p.dev_command(arg, cx)),
            // skill <名前> on|name-only|user-invocable-only|off: profile の skill の出し方のボタンを押したのと同じ
            "skill" => {
                let (name, key) = arg.trim().split_once(' ').unwrap_or((arg.trim(), "on"));
                let l = match key.trim() {
                    "on" => Some(crate::skills::Listing::On),
                    k => crate::skills::Listing::from_key(k),
                };
                match l {
                    Some(l) => match crate::skills::set_listing(
                        &crate::config::Paths::for_account(&self.sel().id),
                        name,
                        l,
                    ) {
                        Ok(()) => self.ok(format!("skill {name} を「{}」にしました", l.label())),
                        Err(e) => self.err(e),
                    },
                    None => eprintln!("ccc2: unknown skill listing: {key}"),
                }
                cx.notify();
            }
            _ => eprintln!("ccc2: unknown settings command: {cmd}"),
        }
        self.reload_names();
        cx.notify();
    }
}

impl Settings {
    /// 左のサイドバー（タイトル・セクションの一覧・設定ファイルを開く）。
    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        // アカウントごとに違う設定と、全アカウントで共通の設定を、見出しで分けて並べる
        let mut list = div().flex().flex_col().gap_1();
        for (gi, (title, secs)) in Section::GROUPS.iter().enumerate() {
            list = list.child(
                div()
                    .px_1()
                    .when(gi > 0, |d| d.mt_3())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child(*title),
            );
            for &sec in *secs {
                let on = sec == self.section;
                list = list.child(
                    div()
                        .id(SharedString::from(format!("section-{}", sec.key())))
                        .flex()
                        .flex_col()
                        .px_3()
                        .py(px(6.))
                        .rounded_md()
                        .border_l_2()
                        .border_color(if on {
                            theme::accent()
                        } else {
                            gpui::transparent_black().into()
                        })
                        .when(on, |d| d.bg(theme::card_selected()))
                        .hover(|d| d.bg(theme::card_hover()))
                        .cursor_pointer()
                        .child(
                            div()
                                .text_color(if on { theme::text() } else { theme::dim() })
                                .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(sec.label()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(sec.detail()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.show(sec, cx))),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(190.))
            .h_full()
            .gap_4()
            .p_3()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::card())
            .child(
                div().flex().flex_col().px_1().child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(15.))
                        .child("ccc2 の設定"),
                ),
            )
            .child(list)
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
            ))
            .into_any_element()
    }

    /// 選んでいるセクションの中身。
    fn section_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.section {
            Section::Accounts => vec![self.account_section(cx)],
            Section::Rules => vec![
                self.account_picker(
                    "アカウントの決まりごと・短期の記憶・直近の会話は、ここで選んだアカウントのものを出します（アカウント共通の決まりごとはどれを選んでも同じ）",
                    cx,
                ),
                self.memory.clone().into_any_element(),
            ],
            Section::Secrets => vec![self.secrets_section(cx), self.assign_section(cx)],
            Section::Notify => vec![self.notify.clone().into_any_element()],
            Section::Environment => vec![
                self.path.clone().into_any_element(),
                self.ca_section(cx),
            ],
            Section::Github => vec![
                self.account_picker(
                    "トークンの取得方法はアカウントごとです。ここで選んだアカウントのものを出します",
                    cx,
                ),
                self.tokens.clone().into_any_element(),
            ],
            Section::Plugins => vec![
                self.account_picker(
                    "plugin はアカウントごとです。ここで選んだアカウントのものを出します",
                    cx,
                ),
                self.plugins.clone().into_any_element(),
            ],
        }
    }
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.note.clone();
        let body = self.section_body(cx);
        div()
            .flex()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .child(self.sidebar(cx))
            .child(
                div()
                    .id("settings")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_5()
                    .p_5()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(15.))
                            .child(self.section.label()),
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
                    .children(body),
            )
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
    fn sidebar_groups_list_every_section_once() {
        let listed: Vec<Section> = Section::GROUPS
            .iter()
            .flat_map(|(_, v)| v.iter().copied())
            .collect();
        assert_eq!(listed.len(), Section::ALL.len());
        for s in Section::ALL {
            assert_eq!(listed.iter().filter(|x| **x == s).count(), 1, "{s:?}");
        }
    }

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
