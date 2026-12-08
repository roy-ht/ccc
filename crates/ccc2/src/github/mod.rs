//! GitHub の PR 連携の ccc2 本体の側（specs/ccc2/github-pr-review.md）。
//!
//! アカウントごとに 1 つのスレッド（`Hub`）が、Task Board の頼みと Project の設定を見て GitHub と話す。
//! - 読み: 道具・画面の読み直しの頼み（`github.refresh:`）と、polling（レビュー待ちの PR を定期に。ETag 付き）
//! - 送る: 画面で人間が承認した返信・コメント・push（`github.send:`）と PR の作成（`github.create:`）だけ
//! - トークンはこのスレッドのメモリ（`Tokens`）にだけ置く。Task Board・記録・画面には取り方の状態だけを書く
//!
//! GitHub と話すのはこのプロセス（GUI）だけ。エージェントの道具は Task Board を読み書きするだけ。

pub mod ghtkn;
mod review;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod tests;
pub mod transport;

use crate::config::GithubAccount;
use crate::msg::{CccMsg, ccc_msg};
use ccc2_board::github::{GH_CREATE, GH_REFRESH, GH_SEND, GH_SETTLED, GH_SOURCE};
use ccc2_board::pr_verdict::PrReview;
use ccc2_board::*;
use ccc2_github::api::{Api, ApiError, Auth, Etags};
use ccc2_github::push::{FetchSpec, PushSpec};
use ccc2_github::remote::{Repo, parse_pr_url};
use ccc2_github::source::{Ctx, Exec, SecretReader, SourceDef};
use ccc2_github::{SourceState, Token, Tokens, Transport};
use ccc2_mcp::base_sync::{self, BaseStatus};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// スレッドを読み直す間隔（REST で変化が無くても、この間隔で GraphQL を読む）。
const THREADS_EVERY_MS: i64 = 5 * 60 * 1000;
/// 返信・コメントを続けて送る間（中身を作る操作は 1 分 80 件まで）。
const SEND_GAP_MS: u64 = 1000;

/// push の口（試験では差し替える）。
pub trait Pusher: Send + Sync {
    fn push(&self, token: &Token, spec: &PushSpec) -> Result<String, String>;
    /// 他の人の PR を手元の ref に取り込む。
    fn fetch(&self, token: &Token, spec: &FetchSpec) -> Result<String, String>;
    /// 手元のブランチの先頭（無ければ None）。
    fn head(&self, repo_dir: &std::path::Path, branch: &str) -> Option<String>;
}

/// 本物の push（ccc2 自身を credential helper にする）。
pub struct GitPusher;

impl Pusher for GitPusher {
    fn push(&self, token: &Token, spec: &PushSpec) -> Result<String, String> {
        let helper =
            std::env::current_exe().map_err(|e| format!("ccc2 の場所が分かりません: {e}"))?;
        let git = ccc2_github::source::SystemExec {
            path: Some(crate::search_path::current().into()),
        }
        .which("git")
        .ok_or("git が見つかりません")?;
        ccc2_github::push::push(
            &git,
            &helper,
            token,
            spec,
            std::time::Duration::from_secs(300),
        )
    }
    fn fetch(&self, token: &Token, spec: &FetchSpec) -> Result<String, String> {
        let helper =
            std::env::current_exe().map_err(|e| format!("ccc2 の場所が分かりません: {e}"))?;
        let git = ccc2_github::source::SystemExec {
            path: Some(crate::search_path::current().into()),
        }
        .which("git")
        .ok_or("git が見つかりません")?;
        ccc2_github::push::fetch(
            &git,
            &helper,
            token,
            spec,
            std::time::Duration::from_secs(600),
        )
    }
    fn head(&self, repo_dir: &std::path::Path, branch: &str) -> Option<String> {
        ccc2_stack::Repo {
            root: repo_dir.to_path_buf(),
        }
        .try_rev(&format!("refs/heads/{branch}"))
    }
}

/// ghtkn のログインし直し（revoke → auth）を始める口（試験では差し替える）。
pub trait Relogin: Send + Sync {
    /// 取り方 `source`（ghtkn の App `app`）のログインし直しを始める。終わって通ったら
    /// `shared` に `HubCmd::Relogged(source)` を積む。すでに動いていれば false。
    fn start(&self, source: &str, app: Option<&str>, sso_url: Option<&str>, shared: HubRef)
    -> bool;
}

/// 本物: ghtkn の支え（`ghtkn::start_relogin`）で、画面に device flow の窓を出す。
pub struct GhtknRelogin;

impl Relogin for GhtknRelogin {
    fn start(
        &self,
        source: &str,
        app: Option<&str>,
        sso_url: Option<&str>,
        shared: HubRef,
    ) -> bool {
        let name = source.to_string();
        ghtkn::start_relogin(
            app.map(str::to_string),
            Some(name.clone()),
            sso_url.map(str::to_string),
            move |fin| {
                let mut s = shared.lock().unwrap();
                if fin == Some(true) {
                    s.cmds.push(HubCmd::Relogged(name.clone()));
                }
                s.rev += 1;
            },
        )
    }
}

/// 自動のログインし直しを、同じ取り方で続けて始めない間（人が窓を閉じた・コードの期限が切れたとき）。
const AUTO_RELOGIN_EVERY_MS: i64 = 30 * 60 * 1000;

/// 秘密の保管庫（Keychain の ccc2 の項目）。
pub struct Vault;

impl SecretReader for Vault {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        ccc2_secrets::Store::default()
            .get(name)
            .map_err(|e| e.to_string())
    }
}

/// 環境変数を読む口（env の取り方が使う）。
pub type EnvVar = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 外の世界との口（試験では差し替える）。
#[derive(Clone)]
pub struct Env {
    pub transport: Arc<dyn Transport>,
    pub exec: Arc<dyn Exec>,
    pub secrets: Arc<dyn SecretReader>,
    pub var: EnvVar,
    pub pusher: Arc<dyn Pusher>,
    pub relogin: Arc<dyn Relogin>,
    /// 送る間の待ち（試験では 0）
    pub gap_ms: u64,
}

impl Env {
    pub fn real() -> Env {
        Env {
            transport: Arc::new(transport::Https),
            exec: Arc::new(ccc2_github::source::SystemExec {
                path: Some(crate::search_path::current().into()),
            }),
            secrets: Arc::new(Vault),
            var: Arc::new(|k: &str| std::env::var(k).ok()),
            pusher: Arc::new(GitPusher),
            relogin: Arc::new(GhtknRelogin),
            gap_ms: SEND_GAP_MS,
        }
    }
}

/// SAML の取り消しの 403 が続いたときの「人間に頼むこと」。
pub fn revoked_hint(def: &SourceDef, sso_url: Option<&str>, auto: bool) -> String {
    let sso = match sso_url {
        Some(u) => format!("組織の SSO の認可の URL: {u}"),
        None => "組織の SSO の認可を求められたら、その画面で認可してください".into(),
    };
    match def {
        SourceDef::Ghtkn { app, .. } => {
            let app = app
                .as_deref()
                .filter(|a| !a.is_empty())
                .unwrap_or("既定の App");
            let start = if auto {
                format!(
                    "ccc2 が古いトークンを捨てて取り直し始めました（ghtkn revoke {app} → ghtkn auth {app}）。"
                )
            } else {
                format!(
                    "ccc2 の画面の「ログインし直す（revoke → auth）」を押してください（ghtkn revoke {app} → ghtkn auth {app}）。"
                )
            };
            format!(
                "{start}ccc2 の画面に出る device flow のコードを、出ている URL で GitHub に入れて認可してください。{sso}。\
                 通ったら ccc2 が自動で読み直します。窓を閉じた・期限が切れたときは「ログインし直す（revoke → auth）」で始め直せます。\
                 revoke は GitHub の側でもトークンを取り消すので、同じ App のトークンを使うほかの道具（コンソールの gh など）も取り直しになります"
            )
        }
        _ => format!(
            "トークンが取り消されたか、組織の SSO（SAML）の認可が済んでいません。{sso}。\
             認可を済ませるかトークンを作り直してから、画面の「トークンを再取得」を押してください"
        ),
    }
}

/// 画面から頼むこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubCmd {
    /// 取り方の「再ログインが要る」を消してやり直す
    Retry(String),
    /// ghtkn の取り方でログインし直す（`ghtkn revoke <app>` → `ghtkn auth <app>`。人間がボタンを押した）
    Relogin(String),
    /// ログインし直しが通った: 取り方の印を消し、その取り方を使う PR を読み直す
    Relogged(String),
    /// Project の接続を確かめる（3.4 章）
    Check(i64),
}

/// 画面と共有する状態。
#[derive(Debug, Default)]
pub struct HubShared {
    pub cmds: Vec<HubCmd>,
    /// Project ごとの接続の確かめの結果
    pub checks: HashMap<i64, String>,
    /// 画面の読み直しのきっかけ
    pub rev: u64,
    pub stop: bool,
}

pub type HubRef = Arc<Mutex<HubShared>>;

static HUBS: Mutex<Vec<(String, HubRef)>> = Mutex::new(Vec::new());

/// アカウントの Hub の共有の状態（動いていなければ None）。
pub fn hub_of(account_id: &str) -> Option<HubRef> {
    HUBS.lock()
        .unwrap()
        .iter()
        .find(|(a, _)| a == account_id)
        .map(|(_, h)| h.clone())
}

/// アカウントの Hub のスレッドを起こす（すでに動いていれば何もしない）。
pub fn spawn(account_id: &str, board_path: std::path::PathBuf) {
    let mut hubs = HUBS.lock().unwrap();
    if let Some((_, h)) = hubs.iter().find(|(a, _)| a == account_id) {
        h.lock().unwrap().stop = false;
        return;
    }
    let shared: HubRef = Default::default();
    hubs.push((account_id.to_string(), shared.clone()));
    let id = account_id.to_string();
    let _ = std::thread::Builder::new()
        .name(format!("ccc2-github-{id}"))
        .spawn(move || {
            let board = match Board::open(&board_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("ccc2: GitHub 連携の Task Board を開けません: {e}");
                    return;
                }
            };
            let mut hub = Hub::new(board, load_sources(&id), Env::real(), shared.clone());
            let mut mtime = config_mtime();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if shared.lock().unwrap().stop {
                    continue;
                }
                let m = config_mtime();
                if m != mtime {
                    mtime = m;
                    hub.set_sources(load_sources(&id));
                }
                hub.tick(now_ms());
            }
        });
}

fn config_mtime() -> Option<std::time::SystemTime> {
    std::fs::metadata(crate::config::Config::path())
        .and_then(|m| m.modified())
        .ok()
}

fn load_sources(account_id: &str) -> GithubAccount {
    crate::config::Config::load()
        .ok()
        .and_then(|c| c.accounts.into_iter().find(|a| a.id == account_id))
        .map(|a| a.github)
        .unwrap_or_default()
}

/// 取り方の名前と定義を、Api の Auth にする。
struct SourceAuth<'a> {
    tokens: &'a Tokens,
    name: &'a str,
    def: &'a SourceDef,
    env: &'a Env,
    now: i64,
}

impl SourceAuth<'_> {
    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            exec: self.env.exec.as_ref(),
            secrets: self.env.secrets.as_ref(),
            env: self.env.var.as_ref(),
            transport: Some(self.env.transport.as_ref()),
            now_ms: self.now,
        }
    }
}

impl Auth for SourceAuth<'_> {
    fn token(&self) -> Result<Token, ApiError> {
        self.tokens
            .get(self.name, self.def, &self.ctx())
            .map_err(|e| ApiError::Token(e.to_string()))
    }
    fn invalidate(&self) {
        self.tokens.invalidate(self.name);
    }
    fn needs_login(&self) {
        self.tokens
            .mark_needs_login(self.name, &self.def.login_hint(), self.now);
    }
    fn learn_expiry(&self, exp_ms: i64) {
        self.tokens.learn_expiry(self.name, exp_ms);
    }
    fn revoked(&self, sso_url: Option<&str>) {
        self.tokens.mark_revoked(self.name, sso_url, self.now);
    }
}

/// 読んだ結果（知らせを決めるのに使う）。
#[derive(Debug, Default)]
pub struct ReadResult {
    pub number: i64,
    pub new_threads: Vec<i64>,
    pub unresolved: usize,
    /// 前に読んだときから増えた・判定が変わったレビュー（本文の無いコメントは除く）
    pub new_reviews: Vec<PrReview>,
    /// 人ごとの最新の判定
    pub verdicts: Vec<PrReview>,
    /// 今回マージされたと分かった
    pub merged_now: bool,
    /// 今回閉じられたと分かった（マージなし）
    pub closed_now: bool,
    /// 先頭のコミットが変わった（前の先頭・今の先頭・force push か）
    pub head_change: Option<HeadChange>,
    /// 衝突が出た（Some(true)）・消えた（Some(false)）
    pub conflict_change: Option<bool>,
    /// 今回取り下げられた承認（APPROVED → DISMISSED）
    pub dismissed: Vec<PrReview>,
    /// 会話欄の新しいコメント（ccc2 が送ったものを除く・まだ知らせていないもの）
    pub new_comments: Vec<ccc2_board::pr_comments::PrComment>,
    /// 会話欄のコメントの数（ccc2 が送ったものを除く）
    pub comments_total: usize,
    /// 読んだ PR（知らせの文に使う）
    pub rec: PrRead,
}

/// 先頭のコミットの変化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadChange {
    pub prev: String,
    pub now: String,
    /// force push か（GitHub の compare で前の先頭が今の先頭の祖先でなければ true。分からなければ None）
    pub force: Option<bool>,
}

pub struct Hub {
    pub board: Board,
    pub sources: GithubAccount,
    pub env: Env,
    pub tokens: Tokens,
    pub etags: Etags,
    /// フィーチャーブランチ → 最後に polling で読んだ時刻
    polled: HashMap<i64, i64>,
    /// rate limit で待つ時刻（取り方の名前ごと）
    wait_until: HashMap<String, i64>,
    /// 取り方ごとに、Main に知らせた状態の種類（同じものは 2 度知らせない）
    told: HashMap<String, String>,
    /// マージの片付けで分岐元を取ってこられなかったと知らせたフィーチャーブランチ（同じ失敗は 2 度知らせない）
    settle_failed: std::collections::HashSet<i64>,
    /// 取り方ごとに、自動でログインし直しを始めた時刻
    relogin_at: HashMap<String, i64>,
    pub shared: HubRef,
}

impl Hub {
    pub fn new(board: Board, sources: GithubAccount, env: Env, shared: HubRef) -> Hub {
        Hub {
            board,
            sources,
            env,
            tokens: Tokens::new(),
            etags: Etags::new(),
            polled: HashMap::new(),
            wait_until: HashMap::new(),
            told: HashMap::new(),
            settle_failed: Default::default(),
            relogin_at: HashMap::new(),
            shared,
        }
    }

    /// 取り方を読み直したものに替える（設定の画面で直したとき）。定義が変わった・消えた名前は、
    /// 覚えたトークンと再ログインの印を捨てて、次に要るときに新しい取り方で取り直す。
    pub fn set_sources(&mut self, next: GithubAccount) {
        let mut names = self.sources.names();
        names.extend(next.names());
        for n in names {
            if self.sources.source(&n) != next.source(&n) {
                self.tokens.reset(&n);
            }
        }
        self.sources = next;
    }

    fn post(&self, m: NewMessage) {
        if let Err(e) = self.board.add_message(&m) {
            eprintln!("ccc2: Task Board に書けません: {e}");
        }
    }

    /// 答えの要らない知らせ（PR の変化・マージの確定・送った結果など）を書く。Main session をすぐには起こさず、
    /// 次の入力に添えて渡す（Epic #222 の A4。orchestrator/notify.rs）。
    fn post_quiet(&self, m: NewMessage) {
        if let Err(e) = self.board.add_quiet_message(&m) {
            eprintln!("ccc2: Task Board に書けません: {e}");
        }
    }

    fn def(&self, g: &GithubSettings) -> Result<SourceDef, String> {
        self.sources.source(g.source()).ok_or_else(|| {
            format!(
                "取り方 {} がアカウントの設定（config.json の github.token_sources）にありません",
                g.source()
            )
        })
    }

    /// Project の見るリポジトリ（設定の owner/name か、remote の origin）。取り方の host と合わなければ断る。
    pub fn repo_of(&self, p: &Project, g: &GithubSettings) -> Result<Repo, String> {
        let def = self.def(g)?;
        let host = def.host();
        let repo = if !g.repo.trim().is_empty() {
            Repo::parse_slug(host, &g.repo)
                .ok_or_else(|| format!("リポジトリ「{}」を読めません", g.repo))?
        } else {
            let r = ccc2_mcp::features::project_repo(p)?;
            let url = r
                .remote_url("origin")
                .ok_or_else(|| format!("Project {} に remote の origin がありません", p.name))?;
            Repo::from_remote(&url)
                .ok_or_else(|| "origin の URL から GitHub のリポジトリを読めません（Project の設定でリポジトリを書いてください）".to_string())?
        };
        if !repo.host.eq_ignore_ascii_case(host) {
            return Err(format!(
                "リポジトリの host（{}）と取り方 {} の host（{host}）が違います",
                repo.host,
                g.source()
            ));
        }
        Ok(repo)
    }

    /// フィーチャーブランチの PR の番号（PR の URL のリポジトリが見る先と違えば断る）。
    pub fn pr_number(f: &Feature, repo: &Repo) -> Result<i64, String> {
        if let Some(u) = &f.pr_url {
            let (r, n) = parse_pr_url(u).ok_or_else(|| format!("PR の URL を読めません: {u}"))?;
            if !r.slug().eq_ignore_ascii_case(&repo.slug())
                || !r.host.eq_ignore_ascii_case(&repo.host)
            {
                return Err(format!(
                    "PR の URL のリポジトリ（{}）が Project のリポジトリ（{}）と違うので読みません",
                    r.slug(),
                    repo.slug()
                ));
            }
            return Ok(f.pr_number.unwrap_or(n));
        }
        f.pr_number
            .ok_or_else(|| format!("{} に PR を記録していません", f.name))
    }

    /// 取り方を使って Api を組み、`f` を動かす。終わったら取り方の状態を Task Board に出す。
    fn with_api<T>(
        &mut self,
        g: &GithubSettings,
        now: i64,
        f: impl FnOnce(&Api) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        let name = g.source().to_string();
        if let Some(until) = self.wait_until.get(&name)
            && now < *until
        {
            return Err(ApiError::RateLimited { until: *until });
        }
        let def = self.def(g).map_err(ApiError::Token)?;
        let r = {
            let auth = SourceAuth {
                tokens: &self.tokens,
                name: &name,
                def: &def,
                env: &self.env,
                now,
            };
            let api = Api {
                transport: self.env.transport.as_ref(),
                auth: &auth,
                etags: &self.etags,
                now_ms: now,
            };
            f(&api)
        };
        if let Err(ApiError::RateLimited { until }) = &r {
            self.wait_until.insert(name.clone(), *until);
        }
        self.publish_source(&name, &def);
        r
    }

    /// 取り方の状態を Task Board に出し、悪くなったら Main session に 1 度だけ知らせる。
    fn publish_source(&mut self, name: &str, def: &SourceDef) {
        let st = self.tokens.state(name);
        let mut v = serde_json::to_value(&st).unwrap_or_default();
        v["label"] = serde_json::Value::String(st.label());
        v["type"] = serde_json::Value::String(def.type_name().into());
        let _ = self
            .board
            .set_meta(&format!("{GH_SOURCE}{name}"), &v.to_string());
        if matches!(st, SourceState::Ghtkn { .. }) && !cfg!(test) {
            ghtkn::check_now();
        }
        // SAML の取り消しの 403 が取り直しの後も続いた: ghtkn なら古いトークンを捨てて取り直す（revoke → auth）
        let mut auto_relogin = false;
        if let (SourceState::Revoked { sso_url, at, .. }, SourceDef::Ghtkn { app, .. }) = (&st, def)
            && self
                .relogin_at
                .get(name)
                .is_none_or(|t| at - t >= AUTO_RELOGIN_EVERY_MS)
        {
            self.relogin_at.insert(name.to_string(), *at);
            auto_relogin = self.env.relogin.start(
                name,
                app.as_deref(),
                sso_url.as_deref(),
                self.shared.clone(),
            );
        }
        let class = st.class();
        let prev = self.told.insert(name.to_string(), class.clone());
        if prev.as_deref() != Some(class.as_str())
            && !matches!(st, SourceState::Ok { .. } | SourceState::Unknown)
        {
            let hint = match &st {
                SourceState::NeedsLogin { .. } => def.login_hint(),
                SourceState::Revoked { sso_url, .. } => {
                    revoked_hint(def, sso_url.as_deref(), auto_relogin)
                }
                SourceState::Ghtkn { .. } => {
                    "ccc2 の画面の設定の GitHub の欄で、ghtkn の agent の状態を確かめてください"
                        .into()
                }
                _ => "画面の設定の GitHub の欄で「トークンを再取得」を押してください".into(),
            };
            self.post(
                ccc_msg(
                    None,
                    MessageKind::Failure,
                    format!(
                        "GitHub のトークンを取れません（取り方: {name}・{}）: {}。人間に頼むこと: {hint}",
                        def.type_name(),
                        st.label()
                    ),
                )
                .notify(true),
            );
        }
        for (src, w) in self.tokens.take_warnings() {
            self.post(
                ccc_msg(
                    None,
                    MessageKind::Failure,
                    format!(
                        "⚠ GitHub のトークンの取り方 {src} が警告を出しました（セキュリティの出来事として扱ってください）: {w}"
                    ),
                )
                .notify(true),
            );
        }
        self.shared.lock().unwrap().rev += 1;
    }

    /// 1 秒ごとに呼ぶ。
    pub fn tick(&mut self, now: i64) {
        let cmds = std::mem::take(&mut self.shared.lock().unwrap().cmds);
        for c in cmds {
            match c {
                HubCmd::Retry(name) => {
                    self.tokens.reset(&name);
                    self.told.remove(&name);
                    self.wait_until.remove(&name);
                    let _ = self.board.delete_meta(&format!("{GH_SOURCE}{name}"));
                }
                HubCmd::Relogin(name) => {
                    if let Some(SourceDef::Ghtkn { app, .. }) = self.sources.source(&name) {
                        let sso = match self.tokens.state(&name) {
                            SourceState::Revoked { sso_url, .. } => sso_url,
                            _ => None,
                        };
                        self.relogin_at.insert(name.clone(), now);
                        self.env.relogin.start(
                            &name,
                            app.as_deref(),
                            sso.as_deref(),
                            self.shared.clone(),
                        );
                    }
                }
                HubCmd::Relogged(name) => {
                    self.tokens.reset(&name);
                    self.told.remove(&name);
                    self.wait_until.remove(&name);
                    let _ = self.board.delete_meta(&format!("{GH_SOURCE}{name}"));
                    self.reread_source(&name, now);
                }
                HubCmd::Check(pid) => {
                    let text = self.check(pid, now);
                    let mut s = self.shared.lock().unwrap();
                    s.checks.insert(pid, text);
                    s.rev += 1;
                }
            }
        }
        let Ok(projects) = self.board.list_projects() else {
            return;
        };
        // ghtkn の取り方を使う Project があれば、agent の見張りを起こす
        let ghtkn_defs: Vec<SourceDef> = projects
            .iter()
            .filter_map(|p| self.board.project_github(p.id).ok().filter(|g| g.enabled))
            .filter_map(|g| self.sources.source(g.source()))
            .filter(|d| matches!(d, SourceDef::Ghtkn { .. }))
            .collect();
        if !ghtkn_defs.is_empty() && !cfg!(test) {
            ghtkn::register(&ghtkn_defs);
        }
        for p in projects {
            let Ok(g) = self.board.project_github(p.id) else {
                continue;
            };
            if !g.enabled {
                continue;
            }
            let Ok(features) = self.board.project_features(p.id) else {
                continue;
            };
            for f in &features {
                self.process_feature(&p, &g, f, now);
            }
        }
        // 他の人の PR のレビュー（取り込み・取り込み直し・承認した送信）
        self.process_reviews(now);
        // base を GitHub から取ってくる頼み（PR の下書き・載せ替えの前・画面の窓を開いたとき）
        if let Ok(reqs) = self.board.list_meta(base_sync::BASE_SYNC) {
            for (key, val) in reqs {
                let Ok(id) = key[base_sync::BASE_SYNC.len()..].parse::<i64>() else {
                    let _ = self.board.delete_meta(&key);
                    continue;
                };
                let req = serde_json::from_str::<base_sync::SyncRequest>(&val).ok();
                self.process_base_sync(id, req, now);
                let _ = self.board.delete_meta(&key);
            }
        }
        // PR の作成の頼み（画面の承認から）
        if let Ok(reqs) = self.board.list_meta(GH_CREATE) {
            for (key, _) in reqs {
                let _ = self.board.delete_meta(&key);
                if let Ok(id) = key[GH_CREATE.len()..].parse::<i64>() {
                    self.create_pr(id, now);
                }
            }
        }
    }

    /// 取り方 `source` を使う Project の、レビュー待ちで PR を記録したフィーチャーブランチに読み直しを頼む
    /// （ログインし直しが通った後。次の tick で読み、結果を [ccc] で知らせる）。
    fn reread_source(&mut self, source: &str, now: i64) {
        let Ok(projects) = self.board.list_projects() else {
            return;
        };
        for p in projects {
            let Ok(g) = self.board.project_github(p.id) else {
                continue;
            };
            if !g.enabled || g.source() != source {
                continue;
            }
            for f in self.board.project_features(p.id).unwrap_or_default() {
                if f.state == FeatureState::InReview
                    && (f.pr_number.is_some() || f.pr_url.is_some())
                {
                    let _ = self
                        .board
                        .set_meta(&format!("{GH_REFRESH}{}", f.id), &now.to_string());
                }
            }
        }
    }

    fn process_feature(&mut self, p: &Project, g: &GithubSettings, f: &Feature, now: i64) {
        // 承認された送信
        let send_key = format!("{GH_SEND}{}", f.id);
        if let Ok(Some(v)) = self.board.get_meta(&send_key) {
            let _ = self.board.delete_meta(&send_key);
            let req: SendRequest = serde_json::from_str(&v).unwrap_or_default();
            self.send(p, g, f, &req, now);
        }
        // 読み直しの頼み
        let refresh_key = format!("{GH_REFRESH}{}", f.id);
        if let Ok(Some(_)) = self.board.get_meta(&refresh_key) {
            if self.rate_limited(g, now) {
                return;
            }
            let _ = self.board.delete_meta(&refresh_key);
            match self.read(p, g, f, true, now) {
                Ok(r) => {
                    let _ = self.board.mark_pr_threads_notified(f.id);
                    let _ = self.board.mark_pr_comments_seen(f.id);
                    self.post(
                        ccc_msg(
                            None,
                            MessageKind::System,
                            format!(
                                "GitHub: {} の PR #{} を読み直しました（{}）。{}{}{}{}pr_status で詳しく、pr_comments で本文を読めます",
                                f.name,
                                r.number,
                                counts_text(&self.board, &r),
                                head_state_text(f, &r),
                                new_reviews_text(&r),
                                ccc2_board::pr_comments::new_text(&r.new_comments),
                                joined(&changes_list(f, &r)),
                            ),
                        )
                        .reference(format!("feature:{}", f.id))
                        .notify(true),
                    );
                    self.tell_merged(p, g, f, &r, now);
                }
                Err(e) => self.post(
                    ccc_msg(
                        None,
                        MessageKind::Failure,
                        format!("GitHub: {} の PR を読めませんでした: {e}", f.name),
                    )
                    .reference(format!("feature:{}", f.id))
                    .notify(true),
                ),
            }
            self.polled.insert(f.id, now);
            return;
        }
        // 定期の読み（レビュー待ちで PR を記録したものだけ）
        if !g.polling_on()
            || f.state != FeatureState::InReview
            || (f.pr_number.is_none() && f.pr_url.is_none())
        {
            return;
        }
        let read = self.board.pr_read(f.id).ok().flatten();
        let last = self.polled.get(&f.id).copied().unwrap_or(0);
        let due = now - last >= g.interval() as i64 * 1000 && !self.rate_limited(g, now);
        if read.as_ref().is_some_and(|r| r.merged) {
            // マージ済みと分かったのに確定できていない（分岐元を取れなかった）: 間隔ごとに取り直す
            if due && !self.settled(f.id) {
                self.polled.insert(f.id, now);
                self.settle_merged(p, g, f, now);
            }
            return;
        }
        if read.as_ref().is_some_and(|r| r.state == "closed") || !due {
            return;
        }
        self.polled.insert(f.id, now);
        if matches!(
            self.tokens.state(g.source()),
            SourceState::NeedsLogin { .. } | SourceState::Revoked { .. }
        ) {
            return;
        }
        match self.read(p, g, f, false, now) {
            Ok(r) => {
                let changes = changes_list(f, &r);
                if !r.new_threads.is_empty()
                    || !r.new_reviews.is_empty()
                    || !r.new_comments.is_empty()
                {
                    let _ = self.board.mark_pr_threads_notified(f.id);
                    let _ = self.board.mark_pr_comments_seen(f.id);
                    let todo = poll_todo(f, g, &r);
                    self.post(
                        ccc_msg(
                            None,
                            MessageKind::System,
                            format!(
                                "GitHub: {} の PR #{} に新しいレビュー・コメント（{}）。{}{}{}{todo}",
                                f.name,
                                r.number,
                                counts_text(&self.board, &r),
                                new_reviews_text(&r),
                                ccc2_board::pr_comments::new_text(&r.new_comments),
                                joined(&changes),
                            ),
                        )
                        .reference(format!("feature:{}", f.id))
                        .notify(true),
                    );
                } else if !changes.is_empty() {
                    self.post_quiet(
                        ccc_msg(
                            None,
                            MessageKind::System,
                            format!(
                                "GitHub: {} の PR #{} が変わりました。{}{}",
                                f.name,
                                r.number,
                                joined(&changes),
                                changes_todo(&r),
                            ),
                        )
                        .reference(format!("feature:{}", f.id))
                        .notify(true),
                    );
                }
                self.tell_merged(p, g, f, &r, now);
            }
            Err(e) => eprintln!("ccc2: GitHub: {} の PR を読めません: {e}", f.name),
        }
    }

    fn rate_limited(&self, g: &GithubSettings, now: i64) -> bool {
        self.wait_until.get(g.source()).is_some_and(|u| now < *u)
    }

    fn tell_merged(
        &mut self,
        p: &Project,
        g: &GithubSettings,
        f: &Feature,
        r: &ReadResult,
        now: i64,
    ) {
        if r.merged_now && f.state == FeatureState::InReview {
            self.settle_merged(p, g, f, now);
        } else if r.closed_now && f.state == FeatureState::InReview {
            self.post(
                ccc_msg(
                    None,
                    MessageKind::System,
                    format!(
                        "GitHub: {} の PR #{} はマージされずに閉じられました。作業に戻すか削除するか、人間に確かめてください",
                        f.name, r.number
                    ),
                )
                .reference(format!("feature:{}", f.id))
                .notify(true),
            );
        }
    }

    /// マージの片付けを済ませたか（確定したか、確定できないと Main に知らせた）。
    fn settled(&self, fid: i64) -> bool {
        self.board
            .get_meta(&format!("{GH_SETTLED}{fid}"))
            .ok()
            .flatten()
            .is_some()
    }

    /// GitHub でマージされた PR のブランチを片付ける（人間の pull を待たない）。
    /// ccc2 が GitHub から分岐元を取ってきて（`refs/ccc/<board>/github/<分岐元>`）、マージ済みに確定し、
    /// 子を載せ替える。手元の分岐元は安全なときだけ fast-forward で進める。
    /// 確定できなければ（後継が決まらないなど）、Main に知らせて任せる。取ってこられなければ次の見回りでやり直す。
    pub fn settle_merged(&mut self, p: &Project, g: &GithubSettings, f: &Feature, now: i64) {
        let key = format!("{GH_SETTLED}{}", f.id);
        let Some(read) = self.board.pr_read(f.id).ok().flatten() else {
            return;
        };
        let n = read.number;
        let parent = f.parent_id.and_then(|id| self.board.get_feature(id).ok());
        // 確定して片付けた（System）は答えの要らない知らせ。取ってこられなかった（Failure）はすぐ渡す
        let tell = |hub: &Hub, kind: MessageKind, text: String| {
            let m = ccc_msg(None, kind, text)
                .reference(format!("feature:{}", f.id))
                .notify(true);
            if kind == MessageKind::System {
                hub.post_quiet(m)
            } else {
                hub.post(m)
            }
        };
        let ask_main = |hub: &Hub, why: &str| {
            let _ = hub.board.set_meta(&key, &now.to_string());
            let head = hub.env.pusher.head(std::path::Path::new(&f.repo), &f.name);
            let _ = hub.board.set_feature_merged_hint(f.id, head.as_deref());
            tell(
                hub,
                MessageKind::Decision,
                format!(
                    "GitHub: {} の PR #{n} はマージされました。ただし ccc2 は自動では確定できませんでした: {why}。後継のブランチを決めて、画面の「マージを確定…」か feature_update(state=merged, successor=…) で確定してください",
                    f.name
                ),
            );
        };
        let Some(parent) = parent else {
            return ask_main(self, "分岐元が分かりません");
        };
        if !read.base_ref.is_empty() && read.base_ref != parent.name {
            return ask_main(
                self,
                &format!(
                    "PR の base（{}）が ccc2 の分岐元（{}）と違います",
                    read.base_ref, parent.name
                ),
            );
        }
        let (repo, local) = match self
            .repo_of(p, g)
            .and_then(|r| ccc2_mcp::features::project_repo(p).map(|l| (r, l)))
        {
            Ok(v) => v,
            Err(e) => return ask_main(self, &e),
        };
        let bid = self.board.board_id().unwrap_or_default();
        let fetched = format!("refs/ccc/{bid}/github/{}", parent.name);
        let spec = FetchSpec {
            dir: local.root,
            url: repo.https_url(),
            refspecs: vec![format!("+refs/heads/{}:{fetched}", parent.name)],
        };
        if let Err(e) = self.with_token(g, now, |t, pusher| pusher.fetch(t, &spec)) {
            // 1 度だけ知らせて、次の見回りでやり直す
            if self.settle_failed.insert(f.id) {
                tell(
                    self,
                    MessageKind::Failure,
                    format!(
                        "GitHub: {} の PR #{n} はマージされましたが、GitHub から {} を取ってこられませんでした（{e}）。次の見回りでやり直します",
                        f.name, parent.name
                    ),
                );
            }
            return;
        }
        self.settle_failed.remove(&f.id);
        match ccc2_mcp::features::confirm_merged_fetched(&self.board, p, f, &fetched, "ccc") {
            Ok((text, not_advanced)) => {
                let _ = self.board.set_meta(&key, &now.to_string());
                let local_text = match not_advanced {
                    None => format!("手元の {} も GitHub の先頭まで進めました", parent.name),
                    Some(why) => format!(
                        "手元の {0} は進めていません（{why}）。確定と載せ替えは GitHub から取ってきた {0} で行いました",
                        parent.name
                    ),
                };
                tell(
                    self,
                    MessageKind::System,
                    format!(
                        "GitHub: {} の PR #{n} はマージされました。ccc2 が GitHub から {} を取ってきて確かめ、片付けました。{local_text}。{text}",
                        f.name, parent.name
                    ),
                );
            }
            Err(why) => ask_main(self, &why),
        }
        self.shared.lock().unwrap().rev += 1;
    }

    /// base（分岐元）を GitHub から `refs/ccc/<board>/github/<base>` に取ってきて、手元の base と比べた状態を作り、置く。
    /// 手元の base は安全なときだけ早送りする（`base_sync::sync_fetched`）。取ってこられなければ、
    /// 手元の base だけで作った状態（「確かめられていない」）を置く。
    pub fn sync_base(
        &mut self,
        p: &Project,
        g: &GithubSettings,
        f: &Feature,
        now: i64,
    ) -> Result<BaseStatus, String> {
        let parent = f
            .parent_id
            .and_then(|id| self.board.get_feature(id).ok())
            .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))?;
        let local = ccc2_mcp::features::project_repo(p)?;
        let s = if !g.enabled {
            base_sync::local_only(&self.board, p, f, false, None, now)?
        } else {
            let fetched = match self.repo_of(p, g) {
                Ok(repo) => {
                    let bid = self.board.board_id().unwrap_or_default();
                    let fetched = format!("refs/ccc/{bid}/github/{}", parent.name);
                    let spec = FetchSpec {
                        dir: local.root,
                        url: repo.https_url(),
                        refspecs: vec![format!("+refs/heads/{}:{fetched}", parent.name)],
                    };
                    self.with_token(g, now, |t, pusher| pusher.fetch(t, &spec))
                        .map(|_| Some(fetched))
                        .or_else(|e| {
                            // GitHub にそのブランチが無い（親のブランチをまだ push していないなど）
                            if e.contains("couldn't find remote ref") {
                                Ok(None)
                            } else {
                                Err(e)
                            }
                        })
                }
                Err(e) => Err(e),
            };
            match fetched {
                Ok(r) => base_sync::sync_fetched(&self.board, p, f, r.as_deref(), now)?,
                Err(e) => base_sync::local_only(&self.board, p, f, true, Some(e), now)?,
            }
        };
        base_sync::save(&self.board, f.id, &s)?;
        self.shared.lock().unwrap().rev += 1;
        Ok(s)
    }

    /// base を取ってくる頼みを 1 件こなす。PR の下書きのための頼みなら、結果を Main session と下書きを置いた Epic に知らせる。
    fn process_base_sync(&mut self, fid: i64, req: Option<base_sync::SyncRequest>, now: i64) {
        let Ok(f) = self.board.get_feature(fid) else {
            return;
        };
        let Some(pid) = f.project_id else {
            return;
        };
        let (Ok(p), Ok(g)) = (self.board.get_project(pid), self.board.project_github(pid)) else {
            return;
        };
        let r = self.sync_base(&p, &g, &f, now);
        let Some(req) = req.filter(|r| r.why == base_sync::SyncWhy::Draft) else {
            return;
        };
        let draft = req.draft.map(|d| format!("（#{d}）")).unwrap_or_default();
        let (kind, text) = match r {
            Ok(s) => {
                let need = s.behind > 0 || s.diverged() || !s.verified();
                (
                    if need {
                        MessageKind::Decision
                    } else {
                        MessageKind::System
                    },
                    format!(
                        "GitHub: {} の PR の下書き{draft}の base（{}）: {}",
                        f.name,
                        s.base,
                        s.text(&f.name)
                    ),
                )
            }
            Err(e) => (
                MessageKind::Failure,
                format!(
                    "GitHub: {} の PR の下書き{draft}の base を確かめられませんでした: {e}",
                    f.name
                ),
            ),
        };
        let m = ccc_msg(None, kind, text.clone())
            .reference(format!("feature:{}", f.id))
            .notify(true);
        if kind == MessageKind::System {
            self.post_quiet(m);
        } else {
            self.post(m);
        }
        let epic = req
            .draft
            .and_then(|d| self.board.get_pr_draft(d).ok())
            .and_then(|d| d.epic_id);
        if let Some(e) = epic {
            self.post(ccc_msg(Some(e), kind, text));
        }
    }

    /// PR を読んで Task Board に置く。REST は ETag 付き。変化があったとき・`force`・5 分ごとにスレッドを読む。
    pub fn read(
        &mut self,
        p: &Project,
        g: &GithubSettings,
        f: &Feature,
        force: bool,
        now: i64,
    ) -> Result<ReadResult, String> {
        let repo = self.repo_of(p, g)?;
        let n = Self::pr_number(f, &repo)?;
        let prev = self.board.pr_read(f.id).ok().flatten();
        let threads_due = force
            || prev
                .as_ref()
                .and_then(|r| r.threads_at)
                .is_none_or(|t| now - t >= THREADS_EVERY_MS);
        let r = self.with_api(g, now, |api| {
            let (info, c1) = api.pull(&repo, n)?;
            let (reviews, c2) = api.reviews(&repo, n)?;
            let c3 = api.review_comments_changed(&repo, n)?;
            let (comments, c4) = api.issue_comments(&repo, n)?;
            let changed = c1 || c2 || c3 || c4;
            let threads = if threads_due || changed {
                Some(api.threads(&repo, n)?)
            } else {
                None
            };
            Ok((info, reviews, comments, threads))
        });
        let (info, reviews, comments, threads) = match r {
            Ok(v) => v,
            Err(e) => {
                let text = e.to_string();
                let mut rec = prev.unwrap_or(PrRead {
                    feature_id: f.id,
                    repo: repo.slug(),
                    number: n,
                    ..Default::default()
                });
                rec.error = Some(text.clone());
                rec.wait_until = match e {
                    ApiError::RateLimited { until } => Some(until),
                    _ => None,
                };
                let _ = self.board.save_pr_read(&rec);
                self.shared.lock().unwrap().rev += 1;
                return Err(text);
            }
        };
        let mut new_threads = vec![];
        let mut threads_at = prev.as_ref().and_then(|r| r.threads_at);
        if let Some(th) = threads {
            let input: Vec<ThreadIn> = th
                .into_iter()
                .map(|t| ThreadIn {
                    node_id: t.node_id,
                    path: t.path,
                    line: t.line,
                    resolved: t.resolved,
                    outdated: t.outdated,
                    can_reply: t.can_reply,
                    can_resolve: t.can_resolve,
                    diff_hunk: t.diff_hunk,
                    comments: serde_json::to_value(&t.comments).unwrap_or_default(),
                })
                .collect();
            new_threads = self
                .board
                .sync_pr_threads(f.id, &input)
                .map_err(|e| e.to_string())?;
            threads_at = Some(now);
        } else if let Ok(all) = self.board.pr_threads(f.id) {
            new_threads = all.iter().filter(|t| t.is_new()).map(|t| t.id).collect();
        }
        // 先頭のコミットの変化（push。前の先頭が今の先頭の祖先でなければ force push）
        let prev_head = prev
            .as_ref()
            .map(|r| r.head_sha.clone())
            .filter(|h| !h.is_empty());
        let head_change = match prev_head {
            Some(old) if !info.head_sha.is_empty() && old != info.head_sha => {
                let force = self
                    .with_api(g, now, |api| {
                        api.compare_status(&repo, &old, &info.head_sha)
                    })
                    .ok()
                    .and_then(|st| match st.as_str() {
                        "ahead" => Some(false),
                        "diverged" | "behind" => Some(true),
                        _ => None,
                    });
                Some(HeadChange {
                    prev: old,
                    now: info.head_sha.clone(),
                    force,
                })
            }
            _ => None,
        };
        let (head_seen_at, prev_head_sha, force_pushed) = match (&head_change, &prev) {
            (Some(c), _) => (Some(now), Some(c.prev.clone()), c.force),
            (None, Some(p)) if p.head_sha == info.head_sha => {
                (p.head_seen_at, p.prev_head_sha.clone(), p.force_pushed)
            }
            _ => (Some(now), None, None),
        };
        // 衝突の有無（GitHub が計算中なら前の値を残す）
        let prev_conflict = prev.as_ref().and_then(|r| r.conflict);
        let conflict_now = if info.mergeable_state == "dirty" {
            Some(true)
        } else {
            info.mergeable.map(|m| !m)
        };
        let conflict = conflict_now.or(prev_conflict);
        let conflict_change = match (prev_conflict, conflict_now) {
            (p, Some(true)) if p != Some(true) && info.state == "open" => Some(true),
            (Some(true), Some(false)) => Some(false),
            _ => None,
        };
        let was_merged = prev.as_ref().is_some_and(|r| r.merged);
        let was_closed = prev.as_ref().is_some_and(|r| r.state == "closed");
        let rec = PrRead {
            feature_id: f.id,
            repo: repo.slug(),
            number: n,
            state: info.state.clone(),
            merged: info.merged,
            title: info.title.clone(),
            url: info.url.clone(),
            head_ref: info.head_ref.clone(),
            head_sha: info.head_sha.clone(),
            base_ref: info.base_ref.clone(),
            reviews: serde_json::to_value(&reviews).unwrap_or_default(),
            comments: serde_json::to_value(&comments).unwrap_or_default(),
            read_at: Some(now),
            threads_at,
            error: None,
            wait_until: None,
            base_sha: info.base_sha.clone(),
            mergeable_state: info.mergeable_state.clone(),
            conflict,
            head_seen_at,
            prev_head_sha,
            force_pushed,
            relation: ccc2_mcp::github::head_relation(
                std::path::Path::new(&f.repo),
                &f.name,
                &info.head_sha,
            )
            .1
            .label(),
            comments_seen: prev.as_ref().map(|r| r.comments_seen).unwrap_or(0),
            reviews_seen: prev.as_ref().map(|r| r.reviews_seen).unwrap_or(0),
        };
        self.board.save_pr_read(&rec).map_err(|e| e.to_string())?;
        // feature_list の「PR の時点」を GitHub 上の先頭に合わせる
        if f.state == FeatureState::InReview
            && !info.head_sha.is_empty()
            && f.pr_rev.as_deref() != Some(info.head_sha.as_str())
        {
            let _ =
                self.board
                    .set_feature_state(f.id, FeatureState::InReview, Some(&info.head_sha));
        }
        // 記録した PR に URL が無ければ埋める
        if (f.pr_url.is_none() || f.pr_number.is_none())
            && let Some(p) = f.project_id.and_then(|id| self.board.get_project(id).ok())
        {
            let _ = ccc2_mcp::features::set_pr(
                &self.board,
                &p,
                f,
                Some(info.url.as_str()).filter(|u| !u.is_empty()),
                Some(n),
            );
        }
        let unresolved = self
            .board
            .pr_threads(f.id)
            .map(|t| t.iter().filter(|t| !t.resolved).count())
            .unwrap_or(0);
        self.shared.lock().unwrap().rev += 1;
        let new_reviews = pr_verdict::new_reviews(prev.as_ref().map(|r| &r.reviews), &rec.reviews);
        let verdicts = pr_verdict::latest_verdicts(&rec.reviews);
        let dismissed =
            pr_verdict::dismissed_approvals(prev.as_ref().map(|r| &r.reviews), &rec.reviews);
        let (comments_total, new_comments) = ccc2_board::pr_comments::summary(
            &rec,
            &self.board.list_pr_drafts(f.id).unwrap_or_default(),
        );
        Ok(ReadResult {
            number: n,
            new_threads,
            new_comments,
            comments_total,
            unresolved,
            new_reviews,
            verdicts,
            merged_now: info.merged && !was_merged,
            closed_now: info.state == "closed" && !info.merged && !was_closed,
            head_change,
            conflict_change,
            dismissed,
            rec,
        })
    }

    /// 承認された返信・コメント（と push）を送る。承認済み（approved）の下書きだけを送る。
    pub fn send(
        &mut self,
        p: &Project,
        g: &GithubSettings,
        f: &Feature,
        req: &SendRequest,
        now: i64,
    ) {
        let drafts: Vec<PrDraft> = self
            .board
            .list_pr_drafts(f.id)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| {
                req.drafts.contains(&d.id)
                    && d.state == DraftState::Approved
                    && d.kind != DraftKind::Create
            })
            .collect();
        let fail_all = |hub: &Hub, why: &str| {
            for d in &drafts {
                let _ = hub
                    .board
                    .set_pr_draft_state(d.id, DraftState::Failed, Some(why));
            }
        };
        if !g.replies_on() {
            fail_all(self, "この Project は返信の送信を入れていません");
            return;
        }
        let repo = match self.repo_of(p, g) {
            Ok(r) => r,
            Err(e) => return fail_all(self, &e),
        };
        let n = match Self::pr_number(f, &repo) {
            Ok(n) => n,
            Err(e) => return fail_all(self, &e),
        };
        // PR の今の先頭（push の lease と、手元と合っているかの確かめに使う）
        let info = match self.with_api(g, now, |api| api.pull(&repo, n)) {
            Ok((i, _)) => i,
            Err(e) => return fail_all(self, &format!("PR を読めません: {e}")),
        };
        let local = self.env.pusher.head(std::path::Path::new(&f.repo), &f.name);
        let mut log = vec![];
        if req.push {
            if !g.push_on() {
                return fail_all(self, "この Project は ccc2 の push を入れていません");
            }
            let Some(head) = local else {
                return fail_all(self, &format!("手元に {} がありません", f.name));
            };
            if head != info.head_sha {
                let spec = PushSpec {
                    dir: f.repo.clone().into(),
                    url: repo.https_url(),
                    local: f.name.clone(),
                    remote: info.head_ref.clone(),
                    lease: Some(info.head_sha.clone()),
                };
                let pushed = self.with_token(g, now, |t, pusher| pusher.push(t, &spec));
                match pushed {
                    Ok(_) => {
                        let _ =
                            self.board
                                .set_feature_state(f.id, FeatureState::InReview, Some(&head));
                        log.push(format!("push（{} → {}）", f.name, info.head_ref));
                    }
                    Err(e) => {
                        let why = format!("push に失敗したので、返信は送っていません: {e}");
                        fail_all(self, &why);
                        self.report_send(f, &drafts, &log, Some(&why));
                        return;
                    }
                }
            }
        } else if !drafts.is_empty() && local.as_deref() != Some(info.head_sha.as_str()) {
            let why = format!(
                "手元の {} の先頭が PR の先頭と違います。push してから承認し直してください（送っていません）",
                f.name
            );
            fail_all(self, &why);
            self.report_send(f, &drafts, &log, Some(&why));
            return;
        }
        let mut failed: Option<String> = None;
        for (i, d) in drafts.iter().enumerate() {
            if let Some(why) = &failed {
                let _ = self.board.set_pr_draft_state(
                    d.id,
                    DraftState::Failed,
                    Some(&format!("前の送信が失敗したので送っていません（{why}）")),
                );
                continue;
            }
            if i > 0 && self.env.gap_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(self.env.gap_ms));
            }
            let r = self.send_one(g, &repo, n, d, now);
            match r {
                Ok(text) => {
                    let _ = self
                        .board
                        .set_pr_draft_state(d.id, DraftState::Sent, Some(&text));
                    log.push(format!("下書き #{}: {text}", d.id));
                }
                Err(e) => {
                    let _ = self
                        .board
                        .set_pr_draft_state(d.id, DraftState::Failed, Some(&e));
                    failed = Some(e);
                }
            }
        }
        // 返信・解決を反映して読み直す
        let _ = self.read(p, g, f, true, now);
        let _ = self.board.mark_pr_threads_notified(f.id);
        let _ = self.board.mark_pr_comments_seen(f.id);
        self.report_send(f, &drafts, &log, failed.as_deref());
    }

    fn send_one(
        &mut self,
        g: &GithubSettings,
        repo: &Repo,
        n: i64,
        d: &PrDraft,
        now: i64,
    ) -> Result<String, String> {
        match d.kind {
            DraftKind::Reply => {
                let tid = d.thread_id.ok_or("返信の宛先のスレッドがありません")?;
                let t = self.board.get_pr_thread(tid).map_err(|e| e.to_string())?;
                let cid = t
                    .first_comment_id()
                    .ok_or("スレッドの先頭のコメントが分かりません")?;
                let body = self.body_with_assets(d);
                let c = self
                    .with_api(g, now, |api| api.reply(repo, n, cid, &body))
                    .map_err(|e| e.to_string())?;
                self.keep_sent_body(d, &body);
                let _ = self.board.bump_pr_thread_notified(tid);
                let mut text = format!(
                    "スレッド #{tid} に返信しました {}{}",
                    c.url,
                    self.paste_note(d)
                );
                if d.resolve {
                    if !t.can_resolve {
                        text.push_str("。このトークンでは解決できないので、解決は送っていません");
                    } else {
                        match self.with_api(g, now, |api| api.resolve(repo, &t.node_id)) {
                            Ok(()) => text.push_str("・解決済みにしました"),
                            Err(e) => {
                                let extra = if matches!(e, ApiError::Forbidden { .. }) {
                                    "（解決には Pull requests: write に加えて Contents: write が要ることがあります）"
                                } else {
                                    ""
                                };
                                return Err(format!(
                                    "{text}。ただし解決できませんでした: {e}{extra}"
                                ));
                            }
                        }
                    }
                }
                Ok(text)
            }
            DraftKind::Comment => {
                let body = self.body_with_assets(d);
                let c = self
                    .with_api(g, now, |api| api.comment(repo, n, &body))
                    .map_err(|e| e.to_string())?;
                self.keep_sent_body(d, &body);
                Ok(format!(
                    "会話欄にコメントしました {}{}",
                    c.url,
                    self.paste_note(d)
                ))
            }
            DraftKind::Create => Err("PR の作成は別の頼みで送ります".into()),
        }
    }

    /// 下書きの本文の画像の位置を「手で貼る」印に替えたものを返す（画像が無ければ本文のまま）。
    /// 画像は GitHub に上げない（公式の API が無いため）。人間が PR の欄の「コピー」で貼る。
    fn body_with_assets(&self, d: &PrDraft) -> String {
        pr_assets::mark_for_paste(&d.body, &d.attachments)
    }

    /// 送った本文（画像の位置を印に替えたもの）を下書きに残す（会話欄の「ccc2 が送った」の見分けに使う）。
    fn keep_sent_body(&self, d: &PrDraft, body: &str) {
        if body != d.body {
            let _ = self.board.set_pr_draft_sent_body(d.id, body);
        }
    }

    /// 送った結果に添える、手で貼る画像の一覧と写しの場所（無ければ空）。
    fn paste_note(&self, d: &PrDraft) -> String {
        if d.attachments.is_empty() {
            return String::new();
        }
        let list: Vec<String> = d
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| match self.board.asset_path(a) {
                Ok(p) => format!("{}. {}（写し: {}）", i + 1, a.name, p.display()),
                Err(_) => format!("{}. {}", i + 1, a.name),
            })
            .collect();
        format!(
            "（手で貼る画像 {} 枚: {}。画像は GitHub に上げていません。ccc2 の PR の欄の「コピー」でクリップボードに写し、GitHub の画面で本文の印の位置に貼ってください）",
            d.attachments.len(),
            list.join("・")
        )
    }

    /// トークンを取って `f` に渡す（push 用）。
    fn with_token<T>(
        &mut self,
        g: &GithubSettings,
        now: i64,
        f: impl FnOnce(&Token, &dyn Pusher) -> Result<T, String>,
    ) -> Result<T, String> {
        let name = g.source().to_string();
        let def = self.def(g)?;
        let token = {
            let auth = SourceAuth {
                tokens: &self.tokens,
                name: &name,
                def: &def,
                env: &self.env,
                now,
            };
            auth.token().map_err(|e| e.to_string())
        };
        self.publish_source(&name, &def);
        let token = token?;
        f(&token, self.env.pusher.as_ref())
    }

    fn report_send(&self, f: &Feature, drafts: &[PrDraft], log: &[String], failed: Option<&str>) {
        let head = match failed {
            None => format!(
                "GitHub: {} の PR に、承認された {} 件を送りました",
                f.name,
                drafts.len()
            ),
            Some(e) => format!(
                "GitHub: {} の PR への送信が途中で止まりました（{e}）。送れなかったものは画面の承認の窓から送り直せます",
                f.name
            ),
        };
        let body = if log.is_empty() {
            head
        } else {
            format!("{head}\n- {}", log.join("\n- "))
        };
        let kind = if failed.is_some() {
            MessageKind::Failure
        } else {
            MessageKind::System
        };
        // 送れた結果は答えの要らない知らせ（次の入力に添える）。送れなかったものはすぐ渡す
        let m = ccc_msg(None, kind, body.clone())
            .reference(format!("feature:{}", f.id))
            .notify(true);
        if failed.is_some() {
            self.post(m);
        } else {
            self.post_quiet(m);
        }
        // 下書きを作った Epic にも残す（Main には上で知らせた）
        let mut epics: Vec<i64> = drafts.iter().filter_map(|d| d.epic_id).collect();
        epics.sort();
        epics.dedup();
        for e in epics {
            self.post(ccc_msg(Some(e), kind, body.clone()));
        }
    }

    /// 承認された PR の作成: push → PR の作成 → PR を記録 → レビュー待ち（凍結）。
    pub fn create_pr(&mut self, draft_id: i64, now: i64) {
        let Ok(d) = self.board.get_pr_draft(draft_id) else {
            return;
        };
        if d.state != DraftState::Approved || d.kind != DraftKind::Create {
            return;
        }
        let r = self.create_inner(&d, now);
        let f = self.board.get_feature(d.feature_id).ok();
        let name = f.as_ref().map(|f| f.name.clone()).unwrap_or_default();
        match r {
            Ok(text) => {
                let _ = self
                    .board
                    .set_pr_draft_state(d.id, DraftState::Sent, Some(&text));
                self.post_quiet(
                    ccc_msg(None, MessageKind::System, format!("GitHub: {text}"))
                        .reference(format!("feature:{}", d.feature_id))
                        .notify(true),
                );
            }
            Err(e) => {
                let _ = self
                    .board
                    .set_pr_draft_state(d.id, DraftState::Failed, Some(&e));
                self.post(
                    ccc_msg(
                        None,
                        MessageKind::Failure,
                        format!("GitHub: {name} の PR を作れませんでした: {e}"),
                    )
                    .reference(format!("feature:{}", d.feature_id))
                    .notify(true),
                );
            }
        }
        self.shared.lock().unwrap().rev += 1;
    }

    fn create_inner(&mut self, d: &PrDraft, now: i64) -> Result<String, String> {
        let f = self
            .board
            .get_feature(d.feature_id)
            .map_err(|e| e.to_string())?;
        let pid = f.project_id.ok_or("Project の分からないブランチです")?;
        let p = self.board.get_project(pid).map_err(|e| e.to_string())?;
        let g = self.board.project_github(pid).map_err(|e| e.to_string())?;
        if !g.create_on() {
            return Err("この Project は PR の作成を入れていません".into());
        }
        if f.state != FeatureState::Open || f.pr_number.is_some() {
            return Err(format!(
                "{} は PR を作れる状態ではありません（{}）",
                f.name,
                f.state_label()
            ));
        }
        let base = ccc2_mcp::github::pr_base(&self.board, &f)?;
        if d.base.as_deref().is_some_and(|b| b != base) {
            return Err(format!(
                "下書きの base（{}）が今の分岐元（{base}）と違います。下書きを作り直してください",
                d.base.as_deref().unwrap_or("")
            ));
        }
        let repo = self.repo_of(&p, &g)?;
        // base を GitHub から取ってきて、遅れ・衝突の見込みを確かめる（衝突しそうなら作らない）
        let base_note = match self.sync_base(&p, &g, &f, now) {
            Ok(st) if st.diverged() || st.triage.is_some() => {
                return Err(format!(
                    "PR を作る前に base を確かめて、止めました。{}",
                    st.text(&f.name)
                ));
            }
            Ok(st) if !st.verified() => format!("。{}", st.unverified_text()),
            Ok(st) if st.behind > 0 => format!("。{}", st.behind_text(&f.name)),
            Ok(_) => String::new(),
            Err(e) => format!("。base が GitHub の最新か確かめられていません（{e}）"),
        };
        let local = self
            .env
            .pusher
            .head(std::path::Path::new(&f.repo), &f.name)
            .ok_or_else(|| format!("手元に {} がありません", f.name))?;
        let body = self.body_with_assets(d);
        let spec = PushSpec {
            dir: f.repo.clone().into(),
            url: repo.https_url(),
            local: f.name.clone(),
            remote: f.name.clone(),
            lease: None,
        };
        self.with_token(&g, now, |t, pusher| pusher.push(t, &spec))
            .map_err(|e| format!("push できません: {e}"))?;
        let c = self
            .with_api(&g, now, |api| {
                api.create_pull(&repo, &f.name, &base, &d.title, &body, d.draft_pr)
            })
            .map_err(|e| e.to_string())?;
        self.keep_sent_body(d, &body);
        let number = c.number.ok_or("PR の番号が返りませんでした")?;
        // 番号はアカウント共通の印にも書く（印の中で書かないと、次の見回りで印に戻される）
        ccc2_mcp::features::set_pr(&self.board, &p, &f, Some(&c.url), Some(number))?;
        let f = self.board.get_feature(f.id).map_err(|e| e.to_string())?;
        let frozen = ccc2_mcp::features::mark_in_review(&self.board, &p, &f)?;
        let _ = local;
        Ok(format!(
            "{} → {base} の PR #{number} を作りました {}{}。{frozen}{base_note}",
            f.name,
            c.url,
            self.paste_note(d)
        ))
    }

    /// 接続を確かめる（3.4 章。読むだけ。書いて試すことはしない）。
    pub fn check(&mut self, pid: i64, now: i64) -> String {
        let (p, g) = match (self.board.get_project(pid), self.board.project_github(pid)) {
            (Ok(p), Ok(g)) => (p, g),
            _ => return "Project を読めません".into(),
        };
        let repo = match self.repo_of(&p, &g) {
            Ok(r) => r,
            Err(e) => return format!("確かめられません: {e}"),
        };
        let pr = self
            .board
            .project_features(pid)
            .unwrap_or_default()
            .into_iter()
            .find_map(|f| Self::pr_number(&f, &repo).ok());
        match self.with_api(&g, now, |api| api.check(&repo, pr)) {
            Ok(c) => {
                let mut v = vec![
                    format!("{} を読めます", repo.slug()),
                    format!("トークン: {}", c.kind),
                ];
                if let Some(e) = c.expires_at {
                    v.push(format!("期限: {} 分後", (e - now) / 60_000));
                }
                if let Some(s) = c.scopes {
                    let has_repo = s.split(',').any(|x| x.trim() == "repo");
                    v.push(format!(
                        "スコープ: {}{}",
                        if s.is_empty() {
                            "（なし）"
                        } else {
                            s.as_str()
                        },
                        if has_repo {
                            ""
                        } else {
                            "（repo がありません）"
                        }
                    ));
                }
                if let Some(ok) = c.pr_ok {
                    v.push(format!(
                        "PR #{}: {}",
                        pr.unwrap_or(0),
                        if ok {
                            "読めます"
                        } else {
                            "読めません"
                        }
                    ));
                }
                if let Some(push) = c.can_push {
                    v.push(format!(
                        "push の権限: {}",
                        if push { "あり" } else { "なし" }
                    ));
                }
                v.push("書けるかは書いて試さないので分かりません（返信・解決はスレッドごとに viewerCanReply・viewerCanResolve を見ます）".into());
                v.join("・")
            }
            Err(e) => format!("確かめられません: {e}"),
        }
    }
}

/// 新しいスレッドの一覧（知らせに添える）。
fn threads_list(board: &Board, ids: &[i64]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let v: Vec<String> = ids
        .iter()
        .take(10)
        .filter_map(|id| board.get_pr_thread(*id).ok())
        .map(|t| {
            format!(
                "#{} {}:{}",
                t.id,
                t.path,
                t.line.map(|l| l.to_string()).unwrap_or("-".into())
            )
        })
        .collect();
    format!(": {}", v.join("・"))
}

/// 知らせの括弧の中（判定・未解決・新しいスレッド）。
fn counts_text(board: &Board, r: &ReadResult) -> String {
    let v = pr_verdict::verdicts_line(&r.verdicts);
    format!(
        "判定: {}・未解決 {} 件・新しい {} 件{}・会話欄のコメント {} 件（新しい {} 件）",
        if v.is_empty() {
            "まだ無し".into()
        } else {
            v
        },
        r.unresolved,
        r.new_threads.len(),
        threads_list(board, &r.new_threads),
        r.comments_total,
        r.new_comments.len()
    )
}

/// 新しいレビュー（判定と本文の要点）の文。無ければ空。
fn new_reviews_text(r: &ReadResult) -> String {
    if r.new_reviews.is_empty() {
        return String::new();
    }
    let v: Vec<String> = r.new_reviews.iter().take(10).map(|x| x.short(60)).collect();
    format!("新しいレビュー: {}。", v.join("・"))
}

/// 今も変更を求めたままの、新しい変更の求め（同じ人が後で承認したものは除く）。
fn new_change_requests(r: &ReadResult) -> Vec<&PrReview> {
    r.verdicts
        .iter()
        .filter(|v| v.changes_requested() && r.new_reviews.iter().any(|n| n.id == v.id))
        .collect()
}

/// polling の知らせの「次にすること」。
fn poll_todo(f: &Feature, g: &GithubSettings, r: &ReadResult) -> String {
    let changes = new_change_requests(r);
    // 会話欄のコメント・本文だけのコメントのレビューは言葉で見た目安しかないので、自動では review_fix を起こさない（人間に確かめる）
    let body_reviews: Vec<&PrReview> = r
        .new_reviews
        .iter()
        .filter(|v| v.is_body_comment())
        .collect();
    let comment_fix = r
        .new_comments
        .iter()
        .any(|c| c.hint() == ccc2_board::pr_comments::Hint::Fix)
        || body_reviews
            .iter()
            .any(|v| v.hint() == ccc2_board::pr_comments::Hint::Fix);
    if r.new_threads.is_empty() && changes.is_empty() && comment_fix {
        return format!(
            "会話欄のコメント・本文だけのレビューに直す指摘らしいものがあります（目安。本文は pr_comments で読めます）。review_fix の Epic を起こすか（epic_create の feature={}・review_fix=true）、人間に確かめてください",
            f.name
        );
    }
    if r.new_threads.is_empty()
        && changes.is_empty()
        && (!r.new_comments.is_empty() || !body_reviews.is_empty())
    {
        return "会話欄のコメント・本文だけのレビューです。本文は pr_comments で読めます。返事が要りそうなら人間に伝えてください（返事の下書きは review_fix の Epic Agent が pr_comment_draft で会話欄に置けます）".into();
    }
    if r.new_threads.is_empty() && changes.is_empty() {
        if !r.dismissed.is_empty() {
            return "マージの前に再承認が要ることを人間に伝えてください".into();
        }
        if r.new_reviews.iter().any(|x| x.approved()) {
            return "承認されました。人間に伝えてください（マージは人間が GitHub で行います）"
                .into();
        }
        return "必要なら人間に伝えてください".into();
    }
    let body_only = if r.new_threads.is_empty() {
        "行のスレッドの無い変更の求め（本文だけ）です。Epic Agent は pr_reviews で本文を読めます。"
    } else {
        ""
    };
    if g.auto_review_fix {
        let threads = if r.new_threads.is_empty() {
            String::new()
        } else {
            let ids: Vec<String> = r.new_threads.iter().map(|i| i.to_string()).collect();
            format!("・pr_threads=[{}]", ids.join(","))
        };
        format!(
            "直す指摘があります。{body_only}この Project は自動でレビュー対応を起こす設定です。review_fix の Epic を起こしてください（epic_create の feature={}・review_fix=true{threads}）",
            f.name
        )
    } else {
        format!(
            "直す指摘があります。{body_only}review_fix の Epic を起こすか、人間に確かめてください"
        )
    }
}

/// 文の並びを「。」でつなぐ（末尾にも「。」。空なら空）。
fn joined(list: &[String]) -> String {
    list.iter().map(|x| format!("{x}。")).collect()
}

/// 今の GitHub 上の先頭・手元との関係・衝突の有無（読み直しの知らせに付ける）。
fn head_state_text(f: &Feature, r: &ReadResult) -> String {
    if r.rec.head_sha.is_empty() || r.rec.state != "open" || r.rec.merged {
        return String::new();
    }
    format!(
        "{}。",
        ccc2_mcp::github::head_text(f, &r.rec).trim_start_matches('・')
    )
}

/// 前に読んだときからの変化（先頭のコミット・衝突・承認の取り下げ）の文。
fn changes_list(f: &Feature, r: &ReadResult) -> Vec<String> {
    use ccc2_mcp::github::{head_relation, short_sha};
    let mut out = vec![];
    if let Some(c) = &r.head_change {
        let (_, rel) = head_relation(std::path::Path::new(&f.repo), &f.name, &c.now);
        out.push(format!(
            "先頭のコミットが {} → {} に変わりました（{}）。手元の {}: {}",
            short_sha(&c.prev),
            short_sha(&c.now),
            match c.force {
                Some(true) => "force push",
                Some(false) => "push",
                None => "push。force push かは分かりません",
            },
            f.name,
            rel.label()
        ));
    }
    match r.conflict_change {
        Some(true) => out.push(format!(
            "base（{}）と衝突しています（GitHub の判定）",
            r.rec.base_ref
        )),
        Some(false) => out.push("衝突が消えました".into()),
        None => {}
    }
    if !r.dismissed.is_empty() {
        let who: Vec<&str> = r.dismissed.iter().map(|d| d.author.as_str()).collect();
        out.push(format!(
            "{} の承認が取り下げられました（push で古い承認を外す設定と思われます）。マージには再承認が要ります",
            who.join("・")
        ));
    }
    out
}

/// 変化だけ（新しいレビュー・スレッドなし）の知らせの「次にすること」。
fn changes_todo(r: &ReadResult) -> String {
    let mut todo = vec![];
    if r.conflict_change == Some(true) {
        todo.push("衝突を直すには、手元で base を取り込むか載せ替えて push し直すことが要ります");
    }
    if r.head_change.is_some() {
        todo.push(
            "push を案内する前に、pr_status で GitHub 上の先頭と手元の関係を確かめてください",
        );
    }
    if !r.dismissed.is_empty() {
        todo.push("マージの前に再承認が要ることを人間に伝えてください");
    }
    if todo.is_empty() {
        todo.push("必要なら人間に伝えてください");
    }
    todo.join("。")
}

/// Task Board の誤りを、人に見せる文にする（「invalid: 」などの頭を付けない）。
pub(crate) fn board_err(e: ccc2_board::Error) -> String {
    match e {
        ccc2_board::Error::Invalid(m) | ccc2_board::Error::NotFound(m) => m,
        other => other.to_string(),
    }
}
