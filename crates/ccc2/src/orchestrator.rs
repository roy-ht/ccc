//! Task Board と実行基盤をつなぐ常駐処理（GUI とは別スレッド）。
//!
//! - 待機中のタスクに Task Agent を起動し、状態報告（OSC 7501）をタスクの状態に反映する
//! - 送信待ち（outbox）を、届けられるようになった時点で届ける（切断中は溜めておく）
//! - Task Board に入った報告・相談・質問を、まとめて Main session に知らせる
//! - 終わったタスクの成果を変更スタックに積み、承認された Bundle から PR 用ブランチを作る
//! - 認証を確かめ、認証切れならログインして、止まっていたエージェントに続きを促す（auth.rs）

use crate::auth::{self, AuthState};
use crate::config::{Account, Paths};
use crate::launch;
use crate::stack;
use crate::statusline::{self, AgentInfo};
use ccc2_board::*;
use ccc2_rt::{Client, Event, EventStream, Runtime, Status, TerminalInfo};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// GUI から頼む操作（実行基盤を触るもの）。Task Board への書き込みは GUI が直接行う。
#[derive(Debug, Clone)]
pub enum Cmd {
    /// エージェントにキーを送る（`enter` / `esc` / `up` / `down` / `1` など）
    Keys {
        agent: String,
        keys: Vec<String>,
    },
    Interrupt {
        agent: String,
    },
    /// 画面を読み直して共有状態に入れる
    Read {
        agent: String,
    },
    RestartMain,
    /// 変更スタックを読み直す
    RefreshStack,
    /// 文字を貼り付けて Enter（ログインのコードなど）
    Send {
        agent: String,
        text: String,
    },
    /// ログインを始める（人間がボタンを押したとき）
    Login,
    /// 認証を確かめ直す
    CheckAuth,
    /// 設定が変わった（secret の割り当て・認証の扱いなど。次に起動するエージェントから反映）
    AccountUpdated(Box<Account>),
    /// ウィンドウを閉じた（オーケストレーターを止める。エージェントは実行基盤の中で動き続ける）
    Shutdown,
    Rt(Box<Event>),
    RtDisconnected(String),
}

#[derive(Debug, Clone, Default)]
pub struct AgentView {
    pub address: String,
    pub live: bool,
    pub status: Option<Status>,
    pub turn: Option<u64>,
    pub screen: Option<String>,
    pub screen_at: Option<Instant>,
    /// statusLine から受け取った状態（モデル・コンテキスト量・コストなど）
    pub info: Option<AgentInfo>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum RtState {
    #[default]
    Starting,
    Ready,
    Error(String),
}

/// GUI と共有する状態。
#[derive(Debug, Default)]
pub struct Shared {
    pub runtime: RtState,
    pub agents: HashMap<String, AgentView>,
    pub log: VecDeque<(i64, String)>,
    /// 変更スタックの読み直し回数（GUI の再描画のきっかけ）
    pub stack_rev: u64,
    pub auth: AuthState,
    /// 認証切れで止まっているエージェント
    pub auth_stalled: Vec<String>,
    /// claude の設定に問題があり、エージェントを起動できない理由
    pub profile_error: Option<String>,
}

impl Shared {
    pub fn log(&mut self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("ccc2: {s}");
        self.log.push_back((now_ms(), s));
        while self.log.len() > 200 {
            self.log.pop_front();
        }
    }
}

pub type SharedRef = Arc<Mutex<Shared>>;

pub struct Orchestrator {
    account: Account,
    paths: Paths,
    runtime: Runtime,
    board: Board,
    client: Option<Arc<Client>>,
    shared: SharedRef,
    tx: Sender<Cmd>,
    rx: Receiver<Cmd>,
    /// address → 名前
    names: HashMap<String, String>,
    /// 権限確認で要判断にしたタスク
    blocked_tasks: HashSet<i64>,
    /// 状態報告の無いエージェントの画面を最後に確かめた時刻
    trust_checked: HashMap<String, Instant>,
    /// 終わったタスクのエージェントを止める予定時刻
    stop_at: HashMap<i64, Instant>,
    main_started_at: Option<Instant>,
    last_main_notify: Option<Instant>,
    last_merge_check: Option<Instant>,
    last_link_sync: Option<Instant>,
    last_connect_try: Option<Instant>,
    auth: AuthState,
    auth_checked_at: Option<Instant>,
    /// ログインの後に続きを促した時刻（エージェントごと）。すぐまた認証エラーなら、ログインでは直らないとみなす
    resumed_at: HashMap<String, Instant>,
    /// 続きを促したが、まだ作業を始めていないエージェント（古い画面のエラーを拾わないよう、確かめない）
    awaiting_work: HashSet<String>,
    /// 認証切れで止まっているエージェント（ログインの後に続きを促す）
    auth_stalled: HashSet<String>,
    /// 画面に認証エラーが出ていないか確かめるエージェント
    auth_scan: HashSet<String>,
    last_profile_check: Option<Instant>,
    /// 設定ファイルの更新時刻（ほかのウィンドウでの変更を読み直すため）
    config_mtime: Option<std::time::SystemTime>,
    /// 状態ファイルの更新時刻（エージェントごと）
    info_mtime: HashMap<String, std::time::SystemTime>,
    /// 作業ディレクトリ → (ブランチ, 読んだ時刻)
    branches: HashMap<String, (Option<String>, Instant)>,
}

const NOTIFY_INTERVAL: Duration = Duration::from_secs(2);

impl Orchestrator {
    pub fn new(
        account: Account,
        paths: Paths,
        runtime: Runtime,
        shared: SharedRef,
    ) -> (Self, Sender<Cmd>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let board = Board::open(&paths.board_db()).expect("open board");
        let o = Orchestrator {
            account,
            paths,
            runtime,
            board,
            client: None,
            shared,
            tx: tx.clone(),
            rx,
            names: HashMap::new(),
            blocked_tasks: HashSet::new(),
            trust_checked: HashMap::new(),
            stop_at: HashMap::new(),
            main_started_at: None,
            last_main_notify: None,
            last_merge_check: None,
            last_link_sync: None,
            last_connect_try: None,
            auth: AuthState::Unknown,
            auth_checked_at: None,
            resumed_at: HashMap::new(),
            awaiting_work: HashSet::new(),
            auth_stalled: HashSet::new(),
            auth_scan: HashSet::new(),
            last_profile_check: None,
            config_mtime: std::fs::metadata(crate::config::Config::path())
                .and_then(|m| m.modified())
                .ok(),
            info_mtime: HashMap::new(),
            branches: HashMap::new(),
        };
        (o, tx)
    }

    fn log(&self, s: impl Into<String>) {
        self.shared.lock().unwrap().log(s);
    }

    pub fn run(mut self) {
        loop {
            match self.rx.recv_timeout(Duration::from_millis(400)) {
                Ok(Cmd::Shutdown) => return,
                Ok(cmd) => {
                    self.handle(cmd);
                    // 溜まっているものはまとめて処理する
                    while let Ok(cmd) = self.rx.try_recv() {
                        if matches!(cmd, Cmd::Shutdown) {
                            return;
                        }
                        self.handle(cmd);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.tick();
        }
    }

    // ---- 実行基盤への接続 ------------------------------------------------

    fn connect(&mut self) -> Option<Arc<Client>> {
        if let Some(c) = &self.client {
            return Some(c.clone());
        }
        if self
            .last_connect_try
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return None;
        }
        self.last_connect_try = Some(Instant::now());
        match self.runtime.ensure_started() {
            Ok(c) => {
                let c = Arc::new(c);
                self.client = Some(c.clone());
                self.shared.lock().unwrap().runtime = RtState::Ready;
                self.spawn_events();
                self.resync();
                Some(c)
            }
            Err(e) => {
                let mut s = self.shared.lock().unwrap();
                if s.runtime != RtState::Error(e.clone()) {
                    s.log(format!("実行基盤: {e}"));
                }
                s.runtime = RtState::Error(e);
                None
            }
        }
    }

    fn spawn_events(&self) {
        let socket = self.runtime.socket();
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("ccc2-events".into())
            .spawn(move || match EventStream::subscribe(&socket) {
                Ok((mut ev, _snap)) => loop {
                    match ev.next_event() {
                        Ok(e) => {
                            if tx.send(Cmd::Rt(Box::new(e))).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Cmd::RtDisconnected(e.to_string()));
                            return;
                        }
                    }
                },
                Err(e) => {
                    let _ = tx.send(Cmd::RtDisconnected(e.to_string()));
                }
            })
            .ok();
    }

    /// 端末の一覧を読み直して、名前と状態をそろえる。
    fn resync(&mut self) {
        let Some(c) = self.client.clone() else { return };
        match c.list() {
            Ok(list) => {
                let mut s = self.shared.lock().unwrap();
                let mut seen = HashSet::new();
                for t in list {
                    if let Some(name) = t.name.clone() {
                        self.names.insert(t.address.clone(), name.clone());
                        // 同じ名前の古い（終わった）端末で上書きしない
                        if !t.is_live()
                            && s.agents
                                .get(&name)
                                .is_some_and(|a| a.live && a.address != t.address)
                        {
                            continue;
                        }
                        seen.insert(name.clone());
                        let a = s.agents.entry(name).or_default();
                        apply_info(a, &t);
                    }
                }
                for (name, a) in s.agents.iter_mut() {
                    if !seen.contains(name) {
                        a.live = false;
                    }
                }
            }
            Err(e) => {
                self.log(format!("一覧を読めません: {e}"));
                self.drop_client(&e.to_string());
            }
        }
    }

    fn drop_client(&mut self, why: &str) {
        if self.client.take().is_some() {
            let mut s = self.shared.lock().unwrap();
            s.runtime = RtState::Error(format!("実行基盤との接続が切れました: {why}"));
            s.log("実行基盤との接続が切れました。再接続します");
        }
    }

    // ---- 操作 ------------------------------------------------------------

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Rt(e) => self.on_event(*e),
            Cmd::RtDisconnected(why) => self.drop_client(&why),
            Cmd::Keys { agent, keys } => {
                if let Some(c) = self.connect() {
                    let k: Vec<&str> = keys.iter().map(String::as_str).collect();
                    if let Err(e) = c.keys(&agent, &k) {
                        self.log(format!("{agent} にキーを送れません: {e}"));
                    }
                    self.read_screen(&agent);
                }
            }
            Cmd::Interrupt { agent } => {
                if let Some(c) = self.connect()
                    && let Err(e) = c.interrupt(&agent)
                {
                    self.log(format!("{agent} を止められません: {e}"));
                }
            }
            Cmd::Read { agent } => self.read_screen(&agent),
            Cmd::RestartMain => {
                if let Some(c) = self.connect() {
                    let _ = c.kill(launch::MAIN);
                    let _ = c.rm(launch::MAIN);
                    self.main_started_at = None;
                    self.log("Main session を再起動します");
                }
            }
            Cmd::RefreshStack => {
                self.check_merged(true);
            }
            Cmd::Send { agent, text } => {
                if let Some(c) = self.connect() {
                    if let Err(e) = c.send(&agent, &text) {
                        self.log(format!("{agent} に送れません: {e}"));
                    }
                    self.read_screen(&agent);
                }
            }
            Cmd::Login => {
                if let Some(c) = self.connect() {
                    self.start_login(&c, "人間がログインを始めました");
                }
            }
            Cmd::CheckAuth => self.check_auth(),
            Cmd::Shutdown => {}
            Cmd::AccountUpdated(a) => {
                self.account = *a;
                self.log("設定を読み直しました（次に起動するエージェントから反映）");
                self.check_auth();
            }
        }
    }

    fn read_screen(&mut self, agent: &str) {
        let Some(c) = self.client.clone() else { return };
        if let Ok(text) = c.read(agent, 300) {
            let mut s = self.shared.lock().unwrap();
            let a = s.agents.entry(agent.to_string()).or_default();
            a.screen = Some(text);
            a.screen_at = Some(Instant::now());
        }
    }

    fn on_event(&mut self, e: Event) {
        match e {
            Event::Created { terminal, info } => {
                if let Some(name) = info.name.clone() {
                    self.names.insert(terminal, name.clone());
                    let mut s = self.shared.lock().unwrap();
                    apply_info(s.agents.entry(name).or_default(), &info);
                }
            }
            Event::Removed { terminal } => {
                if let Some(name) = self.names.get(&terminal).cloned() {
                    let mut s = self.shared.lock().unwrap();
                    if let Some(a) = s.agents.get_mut(&name)
                        && a.address == terminal
                    {
                        a.live = false;
                    }
                }
            }
            Event::Status { terminal, status } => {
                let Some(name) = self.names.get(&terminal).cloned() else {
                    return;
                };
                {
                    let mut s = self.shared.lock().unwrap();
                    let a = s.agents.entry(name.clone()).or_default();
                    if a.address != terminal && !a.address.is_empty() {
                        return; // 古い端末の報告
                    }
                    a.status = status.clone();
                }
                self.on_status(&name, status.as_ref());
            }
            Event::Finished {
                terminal,
                exit_code,
                reason,
            } => {
                let Some(name) = self.names.get(&terminal).cloned() else {
                    return;
                };
                let current = {
                    let mut s = self.shared.lock().unwrap();
                    match s.agents.get_mut(&name) {
                        Some(a) if a.address == terminal => {
                            a.live = false;
                            a.status = None;
                            s.log(format!(
                                "{name} が終了しました（{:?} {:?}）",
                                exit_code, reason
                            ));
                            true
                        }
                        _ => false,
                    }
                };
                if current && name == launch::LOGIN {
                    self.on_login_finished(exit_code);
                }
            }
            Event::Missed => self.resync(),
            Event::Heartbeat | Event::Other { .. } => {}
        }
    }

    /// 状態報告をタスクに反映する。
    fn on_status(&mut self, name: &str, status: Option<&Status>) {
        // 手が止まったら、認証エラーで止まっていないか画面を確かめる
        if status.is_some_and(|s| s.state == "working") {
            self.awaiting_work.remove(name);
        } else if name != launch::LOGIN && status.is_some() && !self.awaiting_work.contains(name) {
            self.auth_scan.insert(name.to_string());
        }
        let Some(task_id) = name
            .strip_prefix("task-")
            .and_then(|s| s.parse::<i64>().ok())
        else {
            return;
        };
        let Ok(task) = self.board.get_task(task_id) else {
            return;
        };
        let state = status.map(|s| s.state.as_str()).unwrap_or("");
        if state == "blocked" {
            if task.state == TaskState::Running {
                let what = status.and_then(|s| s.msg.clone()).unwrap_or_else(|| {
                    status
                        .and_then(|s| s.kind.clone())
                        .unwrap_or_else(|| "確認".into())
                });
                let _ = self.board.set_task_state(task_id, TaskState::NeedsDecision);
                let _ = self.board.add_message(&NewMessage {
                    task_id: Some(task_id),
                    kind: MessageKind::Decision,
                    author: "ccc".into(),
                    body: format!("権限の確認で止まっています: {what}"),
                    reference: None,
                    notify_main: false,
                });
                self.blocked_tasks.insert(task_id);
            }
        } else if self.blocked_tasks.remove(&task_id) && task.state == TaskState::NeedsDecision {
            let _ = self.board.set_task_state(task_id, TaskState::Running);
        }
    }

    // ---- 定期処理 --------------------------------------------------------

    fn tick(&mut self) {
        self.read_infos();
        self.watch_config();
        let Some(c) = self.connect() else { return };
        self.check_profile();
        self.ensure_auth(&c);
        self.scan_auth(&c);
        // 認証が切れている間は、新しく起動しても送っても失敗するだけなので待つ（送信待ちに溜めておく）
        let blocked = self.auth.blocks() || self.profile_error().is_some();
        if !blocked {
            self.ensure_main(&c);
        }
        self.handle_trust(&c);
        if !blocked {
            self.start_ready_tasks(&c);
        }
        self.watch_tasks(&c);
        if !blocked {
            self.deliver_outbox(&c);
            self.notify_main(&c);
        }
        self.process_bundles();
        self.check_merged(false);
        self.sync_links();
    }

    /// アカウントをまたぐ連携の台帳を見て、知らせと状態の反映を行う。
    /// - 自分あての新しい依頼 → Main session に知らせる（依頼の本文は元のレベル以下なので書いてよい）
    /// - 自分が受けた・請け負った連携 → 自分のタスクの状態を台帳に映す（状態だけ）
    /// - 自分が元の連携の状態が変わった → 自分の Task Board に記録し、区切りでは Main session に知らせる（状態だけ）
    fn sync_links(&mut self) {
        if self
            .last_link_sync
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.last_link_sync = Some(Instant::now());
        let Ok(x) = ccc2_board::Exchange::open(&crate::config::root().join("exchange.db")) else {
            return;
        };
        let me = self.account.id.clone();
        let names: HashMap<String, String> = crate::config::Config::load()
            .map(|c| {
                c.accounts
                    .into_iter()
                    .map(|a| {
                        let level = crate::levels::level_of(&a.id)
                            .map(|l| l.label())
                            .unwrap_or("?");
                        let label = format!("「{}」（レベル {level}）", a.label());
                        (a.id, label)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string());

        if let Ok(reqs) = x.unnotified_requests(&me) {
            for l in reqs {
                let src = l
                    .source_task_id
                    .map(|t| format!(" の #{t}"))
                    .unwrap_or_default();
                let _ = self.board.add_message(&NewMessage {
                    task_id: None,
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "アカウント {}{src} から引き継ぎの依頼 link #{}「{}」: {} → 自分の Project を決めて link_accept({}, project) で受けるか、link_decline({}) で断ってください",
                        name(&l.source_account),
                        l.id,
                        l.title,
                        l.body,
                        l.id,
                        l.id
                    ),
                    reference: Some(format!("link:{}", l.id)),
                    notify_main: true,
                });
                let _ = x.mark_worker_notified(l.id);
            }
        }
        if let Ok(links) = x.for_account(&me) {
            for l in links
                .iter()
                .filter(|l| l.worker_account == me && !l.is_closed())
            {
                if let Some(t) = l.worker_task_id.and_then(|t| self.board.get_task(t).ok()) {
                    let _ = x.set_state(l.id, t.state.as_str());
                }
            }
        }
        if let Ok(changed) = x.unseen_by_source(&me) {
            for l in changed {
                // 頼んだ直後の「受付待ち」は、頼んだときの記録と重なるので残さない
                if l.state == "requested" {
                    let _ = x.mark_source_seen(l.id, &l.state);
                    continue;
                }
                let what = match l.origin {
                    ccc2_board::LinkOrigin::Handoff => {
                        format!("{} への引き継ぎ「{}」", name(&l.worker_account), l.title)
                    }
                    ccc2_board::LinkOrigin::Take => {
                        format!("{} による請け負い", name(&l.worker_account))
                    }
                };
                // 区切り（受けた・断られた・終わった）だけ Main session に知らせる
                let notify = matches!(
                    l.state.as_str(),
                    "declined" | "done" | "failed" | "cancelled" | "needs_decision"
                ) || matches!(l.source_seen.as_deref(), None | Some("requested"));
                let task_id = l.source_task_id.filter(|t| self.board.get_task(*t).is_ok());
                let _ = self.board.add_message(&NewMessage {
                    task_id,
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "link #{}: {what}が「{}」になりました（相手の作業の内容は見えません）",
                        l.id,
                        l.state_label()
                    ),
                    reference: Some(format!("link:{}", l.id)),
                    notify_main: notify && l.state != "requested",
                });
                let _ = x.mark_source_seen(l.id, &l.state);
            }
        }
    }

    /// 設定ファイルが変わったら（別のアカウントのウィンドウでの割り当てなど）、このアカウントの設定を読み直す。
    fn watch_config(&mut self) {
        let mtime = std::fs::metadata(crate::config::Config::path())
            .and_then(|m| m.modified())
            .ok();
        if mtime == self.config_mtime {
            return;
        }
        self.config_mtime = mtime;
        let Ok(c) = crate::config::Config::load() else {
            return;
        };
        let Some(mut a) = c.accounts.into_iter().find(|a| a.id == self.account.id) else {
            return;
        };
        // レベルは起動時に固定したものを使う（起動中の書き換えは levels が戻す）
        if let Some(l) = crate::levels::level_of(&a.id) {
            a.level = l;
        }
        let changed = serde_json::to_string(&a).ok() != serde_json::to_string(&self.account).ok();
        if changed {
            self.account = a;
            self.log(
                "設定ファイルが変わったので読み直しました（次に起動するエージェントから反映）",
            );
        }
    }

    // ---- claude の設定 ----------------------------------------------------

    fn profile_error(&self) -> Option<String> {
        self.shared.lock().unwrap().profile_error.clone()
    }

    /// 起動の前の準備（設定を配る・作業ディレクトリを信頼済みにする）。書き換えを見つけたら記録する。
    fn prepare(&mut self, cwd: &str, task_id: Option<i64>) -> Result<(), String> {
        self.last_profile_check = Some(Instant::now());
        match launch::prepare(&self.paths, cwd) {
            Ok(synced) => {
                self.shared.lock().unwrap().profile_error = None;
                self.report_restored(&synced, task_id);
                Ok(())
            }
            Err(e) => {
                let mut s = self.shared.lock().unwrap();
                if s.profile_error.as_deref() != Some(e.as_str()) {
                    s.log(format!("claude の設定: {e}"));
                }
                s.profile_error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// 動いている間も 30 秒ごとに設定を照合し、書き換えられていれば戻す。
    fn check_profile(&mut self) {
        if self
            .last_profile_check
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        self.sync_profile();
    }

    /// 設定を配る（書き換えを見つけたら記録する）。設定を配る処理はすべてここを通す。
    fn sync_profile(&mut self) -> bool {
        self.last_profile_check = Some(Instant::now());
        match crate::profile::sync(&self.paths, &launch::self_exe()) {
            Ok(synced) => {
                let was_error = self.shared.lock().unwrap().profile_error.take().is_some();
                self.report_restored(&synced, None);
                // 設定が直ったら、認証もすぐ確かめ直す
                if was_error && matches!(self.auth, AuthState::Failed(_)) {
                    self.auth_checked_at = None;
                }
                true
            }
            Err(e) => {
                let mut s = self.shared.lock().unwrap();
                if s.profile_error.as_deref() != Some(e.as_str()) {
                    s.log(format!("claude の設定: {e}"));
                }
                s.profile_error = Some(e);
                false
            }
        }
    }

    fn report_restored(&mut self, synced: &crate::profile::Synced, task_id: Option<i64>) {
        if synced.restored.is_empty() {
            return;
        }
        let saved = synced
            .saved_to
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let body = format!(
            "claude の設定が書き換えられていたので、正（profile）に戻しました: {}。書き換えられた内容は {saved} に残しました。",
            synced.restored.join(", ")
        );
        self.log(body.clone());
        let _ = self.board.add_message(&NewMessage {
            task_id,
            kind: MessageKind::System,
            author: "ccc".into(),
            body,
            reference: None,
            notify_main: false,
        });
    }

    /// statusLine が書いた状態ファイルを読む（変わったものだけ）。
    fn read_infos(&mut self) {
        let names: Vec<String> = {
            let s = self.shared.lock().unwrap();
            s.agents.keys().cloned().collect()
        };
        for name in names {
            let path = self.paths.status().join(format!("{name}.json"));
            let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
                continue;
            };
            if self.info_mtime.get(&name) == Some(&mtime) {
                continue;
            }
            self.info_mtime.insert(name.clone(), mtime);
            let Some(mut info) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| statusline::parse(&s))
            else {
                continue;
            };
            if let Some(cwd) = info.cwd.clone() {
                let fresh = self
                    .branches
                    .get(&cwd)
                    .filter(|(_, at)| at.elapsed() < Duration::from_secs(30))
                    .map(|(b, _)| b.clone());
                info.branch = match fresh {
                    Some(b) => b,
                    None => {
                        let b = statusline::branch_of(&cwd);
                        self.branches.insert(cwd, (b.clone(), Instant::now()));
                        b
                    }
                };
            }
            if let Some(a) = self.shared.lock().unwrap().agents.get_mut(&name) {
                a.info = Some(info);
            }
        }
    }

    // ---- 認証 ------------------------------------------------------------

    fn set_auth(&mut self, st: AuthState) {
        if self.auth != st {
            self.log(st.label());
        }
        self.auth = st.clone();
        let mut s = self.shared.lock().unwrap();
        s.auth = st;
        s.auth_stalled = self.auth_stalled.iter().cloned().collect();
        s.auth_stalled.sort();
    }

    /// 起動時と、その後は定期的に確かめる。ログイン中・ログイン待ちのときは確かめない。
    fn ensure_auth(&mut self, c: &Client) {
        let every = match self.auth {
            AuthState::Unknown => Duration::ZERO,
            AuthState::Failed(_) => Duration::from_secs(60),
            AuthState::Ok { .. } | AuthState::External { .. } => Duration::from_secs(600),
            AuthState::Expired { .. } | AuthState::LoggingIn => return,
        };
        if self.auth_checked_at.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.check_auth();
        if let AuthState::Expired {
            can_login: true, ..
        } = self.auth
        {
            self.start_login(c, "ログインしていないため、ログインを始めます");
        }
    }

    fn check_auth(&mut self) {
        self.auth_checked_at = Some(Instant::now());
        self.sync_profile();
        match auth::check(&self.account, &self.paths) {
            Ok(st) => {
                let next = auth::state_from(&self.account, &st);
                // ログインの画面を出しているあいだは、ログイン済みになるまでその表示を保つ
                if self.auth == AuthState::LoggingIn && next.blocks() {
                    return;
                }
                let was_blocked = self.auth.blocks();
                self.set_auth(next);
                if was_blocked && !self.auth.blocks() {
                    self.resume_stalled();
                }
            }
            Err(e) => {
                if !self.auth.blocks() {
                    self.set_auth(AuthState::Failed(e));
                }
            }
        }
    }

    fn start_login(&mut self, c: &Client, why: &str) {
        if self.agent(launch::LOGIN).is_some_and(|a| a.live) {
            self.set_auth(AuthState::LoggingIn);
            return;
        }
        let _ = c.rm(launch::LOGIN);
        let req = launch::login(&self.account, &self.paths);
        match c.run(&req) {
            Ok(info) => {
                self.names
                    .insert(info.address.clone(), launch::LOGIN.into());
                {
                    let mut s = self.shared.lock().unwrap();
                    apply_info(s.agents.entry(launch::LOGIN.into()).or_default(), &info);
                    s.log(format!("{why}（ブラウザでログインしてください）"));
                }
                self.set_auth(AuthState::LoggingIn);
            }
            Err(e) => self.set_auth(AuthState::Expired {
                reason: format!("ログインを始められません: {e}"),
                can_login: true,
            }),
        }
    }

    fn on_login_finished(&mut self, exit_code: Option<i32>) {
        if exit_code == Some(0) {
            self.log("ログインが終わりました。認証を確かめます");
        } else {
            self.log(format!(
                "ログインが終わりました（終了コード {exit_code:?}）"
            ));
        }
        self.auth = AuthState::Unknown; // LoggingIn を解いて確かめ直す
        self.check_auth();
        match self.auth {
            AuthState::Ok { .. } | AuthState::External { .. } => self.resume_stalled(),
            AuthState::Expired {
                can_login: false, ..
            } => {}
            _ => self.set_auth(AuthState::Expired {
                reason: "ログインが完了しませんでした".into(),
                can_login: true,
            }),
        }
    }

    /// 手が止まったエージェントの画面に、認証エラーが出ていないか確かめる。
    fn scan_auth(&mut self, c: &Client) {
        if self.auth_scan.is_empty() {
            return;
        }
        let names: Vec<String> = self.auth_scan.drain().collect();
        for name in names {
            if self.awaiting_work.contains(&name) {
                continue;
            }
            let Ok(screen) = c.read(&name, 0) else {
                continue;
            };
            let Some(err) = auth::find_error(&screen) else {
                continue;
            };
            if !self.auth_stalled.insert(name.clone()) {
                continue; // 既に止まっている扱い
            }
            self.log(format!("{name}: 認証エラー「{}」", err.line));
            if let Some(task_id) = name
                .strip_prefix("task-")
                .and_then(|s| s.parse::<i64>().ok())
            {
                let _ = self.board.add_message(&NewMessage {
                    task_id: Some(task_id),
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "認証エラーで止まっています（{}）。認証をやり直した後に続きを促します。",
                        err.line
                    ),
                    reference: None,
                    notify_main: false,
                });
            }
            if self.auth.blocks() {
                self.set_auth(self.auth.clone()); // 止まっている一覧を画面に伝える
                continue;
            }
            let can_login = err.can_login && self.account.auth != crate::config::AuthMode::External;
            self.set_auth(AuthState::Expired {
                reason: err.line.clone(),
                can_login,
            });
            // ログインして続きを促したのに、すぐまた認証エラーなら、ログインを繰り返さず人間に任せる
            let relapse = self
                .resumed_at
                .get(&name)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(180));
            if relapse {
                self.set_auth(AuthState::Expired {
                    reason: format!(
                        "ログインし直しても {name} の認証エラーが続いています。エージェントの再起動が必要かもしれません（{}）",
                        err.line
                    ),
                    can_login,
                });
            } else if can_login {
                self.start_login(c, "認証切れを見つけたので、ログインを始めます");
            }
        }
    }

    /// 認証が戻ったら、止まっていたエージェントに続きを促す（送信待ちに入れる）。
    fn resume_stalled(&mut self) {
        let names: Vec<String> = self.auth_stalled.drain().collect();
        for name in &names {
            if self.agent(name).is_some_and(|a| a.live) {
                let _ = self.board.enqueue(name, auth::RESUME);
                self.resumed_at.insert(name.clone(), Instant::now());
                self.awaiting_work.insert(name.clone());
                self.auth_scan.remove(name);
            }
        }
        if !names.is_empty() {
            self.log(format!(
                "認証が戻りました。{} に続きを促します",
                names.join(", ")
            ));
        }
        self.set_auth(self.auth.clone());
    }

    fn agent(&self, name: &str) -> Option<AgentView> {
        self.shared.lock().unwrap().agents.get(name).cloned()
    }

    fn ensure_main(&mut self, c: &Client) {
        if self.agent(launch::MAIN).is_some_and(|a| a.live) {
            return;
        }
        if self
            .main_started_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        self.main_started_at = Some(Instant::now());
        let cwd = self
            .account
            .main_cwd
            .clone()
            .unwrap_or_else(|| crate::config::home().display().to_string());
        if self.prepare(&cwd, None).is_err() {
            return;
        }
        // 終わった同名の端末が残っていると名前が使えないので消す
        let _ = c.rm(launch::MAIN);
        match launch::check_secrets(&self.account)
            .and_then(|()| {
                launch::main_session(&self.account, &self.paths).map_err(|e| e.to_string())
            })
            .and_then(|req| c.run(&req).map_err(|e| e.to_string()))
        {
            Ok(info) => {
                self.names.insert(info.address.clone(), launch::MAIN.into());
                let mut s = self.shared.lock().unwrap();
                apply_info(s.agents.entry(launch::MAIN.into()).or_default(), &info);
                s.log("Main session を起動しました");
            }
            Err(e) => self.log(format!("Main session を起動できません: {e}")),
        }
    }

    /// 新しい作業ディレクトリで claude が出す「フォルダを信頼するか」の確認に答える。
    /// この確認は状態報告の対象外なので、状態の無いエージェントだけ画面を確かめる。
    fn handle_trust(&mut self, c: &Client) {
        let candidates: Vec<String> = {
            let s = self.shared.lock().unwrap();
            s.agents
                .iter()
                .filter(|(_, a)| a.live && a.status.is_none())
                .map(|(n, _)| n.clone())
                .collect()
        };
        for name in candidates {
            if self
                .trust_checked
                .get(&name)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                continue;
            }
            self.trust_checked.insert(name.clone(), Instant::now());
            let Ok(screen) = c.read(&name, 0) else {
                continue;
            };
            if is_trust_prompt(&screen) {
                // 既定の選択肢は「No, exit」なので、下に移してから確定する
                let _ = c.keys(&name, &["down", "enter"]);
                self.log(format!("{name}: 作業ディレクトリを信頼済みにしました"));
            }
        }
    }

    fn start_ready_tasks(&mut self, c: &Client) {
        let Ok(ready) = self.board.ready_tasks() else {
            return;
        };
        if ready.is_empty() {
            return;
        }
        let running = self
            .board
            .list_tasks()
            .map(|ts| {
                ts.iter()
                    .filter(|t| matches!(t.state, TaskState::Running | TaskState::NeedsDecision))
                    .count()
            })
            .unwrap_or(0);
        let mut slots = self.account.max_workers.saturating_sub(running);
        for task in ready {
            // リモートの Project のタスクは、リモートでの実行を作るまで待機のままにする（知らせは 1 回だけ）
            if let Some(host) = task.machine.clone() {
                let key = format!("remote_wait:{}", task.id);
                if self.board.get_meta(&key).ok().flatten().is_none() {
                    let _ = self.board.set_meta(&key, "1");
                    let _ = self.board.add_message(&NewMessage {
                        task_id: Some(task.id),
                        kind: MessageKind::System,
                        author: "ccc".into(),
                        body: format!(
                            "接続先 {host} での実行はまだ対応していないため、待機のままにします。"
                        ),
                        reference: None,
                        notify_main: false,
                    });
                }
                continue;
            }
            if slots == 0 {
                break;
            }
            match self.start_task(c, task.clone()) {
                Ok(()) => slots -= 1,
                Err(e) => {
                    let _ = self.board.set_task_state(task.id, TaskState::Failed);
                    let _ = self.board.add_message(&NewMessage {
                        task_id: Some(task.id),
                        kind: MessageKind::Failure,
                        author: "ccc".into(),
                        body: format!("Task Agent を起動できませんでした: {e}"),
                        reference: None,
                        notify_main: true,
                    });
                }
            }
        }
    }

    fn start_task(&mut self, c: &Client, mut task: Task) -> Result<(), String> {
        if task.worktree && task.workdir.is_none() {
            let wt = stack::prepare_worktree(&self.board, &self.paths, &task)?;
            self.board
                .set_task_workdir(
                    task.id,
                    &wt.path.display().to_string(),
                    Some(&wt.branch),
                    Some(&wt.base_rev),
                )
                .map_err(|e| e.to_string())?;
            task = self.board.get_task(task.id).map_err(|e| e.to_string())?;
        }
        if !std::path::Path::new(task.effective_dir()).is_dir() {
            return Err(format!(
                "作業ディレクトリがありません: {}",
                task.effective_dir()
            ));
        }
        launch::check_secrets(&self.account)?;
        self.prepare(task.effective_dir(), Some(task.id))?;
        let name = task.agent_name();
        let _ = c.rm(&name);
        let req = launch::worker(&self.account, &self.paths, &task).map_err(|e| e.to_string())?;
        let info = c.run(&req).map_err(|e| e.to_string())?;
        self.names.insert(info.address.clone(), name.clone());
        {
            let mut s = self.shared.lock().unwrap();
            apply_info(s.agents.entry(name.clone()).or_default(), &info);
            s.log(format!("タスク #{} の Task Agent を起動しました", task.id));
        }
        self.board
            .set_task_agent(task.id, Some(&name))
            .map_err(|e| e.to_string())?;
        self.board
            .set_task_state(task.id, TaskState::Running)
            .map_err(|e| e.to_string())?;
        let mut body = format!(
            "Task Agent（{name}）を起動しました。作業ディレクトリ: {}",
            task.effective_dir()
        );
        if let Some(b) = &task.branch {
            body.push_str(&format!("（ブランチ {b}）"));
        }
        self.board
            .add_message(&NewMessage {
                task_id: Some(task.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body,
                reference: None,
                notify_main: false,
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 動いているタスクの見張り: 異常終了、中止、終わった後の片付け、成果の積み上げ。
    fn watch_tasks(&mut self, c: &Client) {
        let Ok(tasks) = self.board.list_tasks() else {
            return;
        };
        for t in tasks {
            let Some(name) = t.agent.clone() else {
                continue;
            };
            let agent = self.agent(&name);
            let live = agent.as_ref().is_some_and(|a| a.live);
            match t.state {
                TaskState::Running | TaskState::NeedsDecision => {
                    if !live && agent.is_some() {
                        let _ = self.board.set_task_state(t.id, TaskState::Failed);
                        let _ = self.board.add_message(&NewMessage {
                            task_id: Some(t.id),
                            kind: MessageKind::Failure,
                            author: "ccc".into(),
                            body: "Task Agent が報告をせずに終了しました。".into(),
                            reference: None,
                            notify_main: true,
                        });
                        let _ = self.board.outbox_drop_target(&name);
                    }
                }
                TaskState::Cancelled => {
                    if live {
                        self.save_screen(c, &t);
                        let _ = c.kill(&name);
                        self.log(format!(
                            "タスク #{} の Task Agent を止めました（中止）",
                            t.id
                        ));
                    }
                    let _ = self.board.outbox_drop_target(&name);
                }
                TaskState::Done | TaskState::Failed => {
                    if t.state == TaskState::Done {
                        self.register_change(&t);
                    }
                    if live {
                        let grace = Duration::from_secs(self.account.finished_agent_grace_secs);
                        let due = *self
                            .stop_at
                            .entry(t.id)
                            .or_insert_with(|| Instant::now() + grace);
                        let working = agent
                            .as_ref()
                            .and_then(|a| a.status.as_ref())
                            .is_some_and(|s| s.state == "working");
                        if Instant::now() >= due && !working {
                            self.save_screen(c, &t);
                            let _ = c.kill(&name);
                            self.stop_at.remove(&t.id);
                            self.log(format!("タスク #{} の Task Agent を片付けました", t.id));
                        }
                    }
                }
                TaskState::Pending => {}
            }
        }
    }

    fn save_screen(&self, c: &Client, t: &Task) {
        let Some(name) = &t.agent else { return };
        if let Ok(text) = c.read(name, 2000) {
            let dir = self.paths.logs();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join(format!("task-{}.txt", t.id)), text);
        }
    }

    fn register_change(&mut self, t: &Task) {
        let key = format!("change_registered:{}", t.id);
        if t.branch.is_none() || self.board.get_meta(&key).ok().flatten().as_deref() == Some("1") {
            return;
        }
        let _ = self.board.set_meta(&key, "1");
        match stack::register_change(&self.board, t) {
            Ok(Some(msg)) => {
                self.log(msg);
                self.rebuild_integration_for(t);
            }
            Ok(None) => {}
            Err(e) => {
                let _ = self.board.add_message(&NewMessage {
                    task_id: Some(t.id),
                    kind: MessageKind::Decision,
                    author: "ccc".into(),
                    body: format!("成果を変更スタックに積めませんでした: {e}"),
                    reference: None,
                    notify_main: true,
                });
            }
        }
    }

    fn rebuild_integration_for(&mut self, t: &Task) {
        if let Err(e) = stack::rebuild_for_task(&self.board, t) {
            self.log(format!("統合ツリーを作れませんでした: {e}"));
        }
        self.shared.lock().unwrap().stack_rev += 1;
    }

    fn deliver_outbox(&mut self, c: &Client) {
        let Ok(items) = self.board.pending_outbox() else {
            return;
        };
        let mut busy: HashSet<String> = HashSet::new();
        for item in items {
            if busy.contains(&item.target) {
                continue; // 宛先ごとに順番を守る
            }
            let agent = self.agent(&item.target);
            let ready = agent
                .as_ref()
                .is_some_and(|a| a.live && a.status.as_ref().is_some_and(|s| s.state != "blocked"));
            if !ready {
                busy.insert(item.target.clone());
                continue;
            }
            match c.send(&item.target, &item.text) {
                Ok(_) => {
                    let _ = self.board.outbox_sent(item.id);
                }
                Err(e) => {
                    busy.insert(item.target.clone());
                    if e.kind != "blocked" {
                        let _ = self.board.outbox_failed(item.id, &e.to_string());
                    }
                    if e.kind == "io" {
                        self.drop_client(&e.to_string());
                        return;
                    }
                }
            }
        }
    }

    fn notify_main(&mut self, c: &Client) {
        if self
            .last_main_notify
            .is_some_and(|t| t.elapsed() < NOTIFY_INTERVAL)
        {
            return;
        }
        let Some(main) = self.agent(launch::MAIN) else {
            return;
        };
        let ready = main.live && main.status.as_ref().is_some_and(|s| s.state != "blocked");
        if !ready {
            return;
        }
        let Ok(pending) = self.board.pending_main_notifications() else {
            return;
        };
        if pending.is_empty() {
            return;
        }
        self.last_main_notify = Some(Instant::now());
        let text = compose_notification(&self.board, &pending);
        match c.send(launch::MAIN, &text) {
            Ok(_) => {
                let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
                let _ = self.board.mark_main_notified(&ids);
            }
            Err(e) => {
                if e.kind == "io" {
                    self.drop_client(&e.to_string());
                }
            }
        }
    }

    fn process_bundles(&mut self) {
        let Ok(bundles) = self.board.list_bundles() else {
            return;
        };
        for b in bundles {
            let go =
                b.state == BundleState::Approved || (b.state == BundleState::Proposed && b.auto);
            if !go {
                continue;
            }
            let (state, branch, body) = match stack::build_bundle(&self.board, &b) {
                Ok(branch) => (
                    BundleState::Created,
                    Some(branch.clone()),
                    format!(
                        "Bundle #{}「{}」の PR 用ブランチ {branch} を作りました（リポジトリ {}）。push と PR の作成は、人間の許可を得てから行ってください。",
                        b.id, b.title, b.repo
                    ),
                ),
                Err(e) => (
                    BundleState::Failed,
                    None,
                    format!(
                        "Bundle #{}「{}」のブランチを作れませんでした: {e}",
                        b.id, b.title
                    ),
                ),
            };
            let _ = self
                .board
                .set_bundle_state(b.id, state, branch.as_deref(), Some(&body));
            let _ = self.board.add_message(&NewMessage {
                task_id: None,
                kind: if state == BundleState::Created {
                    MessageKind::Report
                } else {
                    MessageKind::Failure
                },
                author: "ccc".into(),
                body,
                reference: Some(format!("bundle:{}", b.id)),
                notify_main: true,
            });
            self.shared.lock().unwrap().stack_rev += 1;
        }
    }

    fn check_merged(&mut self, force: bool) {
        if !force
            && self
                .last_merge_check
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return;
        }
        self.last_merge_check = Some(Instant::now());
        match stack::refresh_merged(&self.board) {
            Ok(msgs) => {
                for m in msgs {
                    self.log(m);
                }
            }
            Err(e) => self.log(format!("変更スタックを確かめられません: {e}")),
        }
        self.shared.lock().unwrap().stack_rev += 1;
    }
}

fn apply_info(a: &mut AgentView, t: &TerminalInfo) {
    a.address = t.address.clone();
    a.live = t.is_live();
    a.status = t.status.clone();
    a.turn = t.turn;
}

pub fn is_trust_prompt(screen: &str) -> bool {
    screen.contains("trust this folder") && screen.contains("Yes, I trust")
}

/// Main session への知らせの本文。
pub fn compose_notification(board: &Board, msgs: &[Message]) -> String {
    let mut out = format!("[ccc] Task Board からの知らせ（{} 件）", msgs.len());
    for m in msgs {
        let task = m.task_id.and_then(|id| board.get_task(id).ok());
        let tl = task
            .as_ref()
            .map(|t| {
                let p = t
                    .project_id
                    .and_then(|p| board.get_project(p).ok())
                    .map(|p| format!("{} の", p.name))
                    .unwrap_or_default();
                format!("{p}タスク #{}「{}」", t.id, t.title)
            })
            .unwrap_or_default();
        let body = short(&m.body, 300);
        let line = match m.kind {
            MessageKind::Report if task.is_some() => format!("- {tl}が完了: {body}"),
            MessageKind::Failure if task.is_some() => format!("- {tl}が失敗: {body}"),
            MessageKind::Ask => format!(
                "- 相談 msg #{}（{tl}）: {body} → answer({}, …) で答えてください",
                m.id, m.id
            ),
            MessageKind::Question => format!(
                "- 人間からの質問 msg #{}（対象 {}）: {body} → 対象を調べて answer({}, …) で答えてください",
                m.id,
                reference_label(board, m.reference.as_deref()),
                m.id
            ),
            MessageKind::Decision => format!("- 要判断（{tl}）: {body}"),
            _ => format!("- {body}"),
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// 質問の対象（`task:3` / `project:2` など）を、Main session が読みやすい形にする。
fn reference_label(board: &Board, r: Option<&str>) -> String {
    let Some(r) = r else {
        return "全体".into();
    };
    if let Some(id) = r.strip_prefix("project:").and_then(|x| x.parse().ok())
        && let Ok(p) = board.get_project(id)
    {
        return format!("Project {}（{}）", p.name, p.location());
    }
    if let Some(id) = r.strip_prefix("task:").and_then(|x| x.parse::<i64>().ok())
        && let Ok(t) = board.get_task(id)
        && let Some(p) = t.project_id.and_then(|p| board.get_project(p).ok())
    {
        return format!("{} の task:{id}", p.name);
    }
    r.to_string()
}

fn short(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_lists_each_message() {
        let b = Board::open_in_memory().unwrap();
        let t = b
            .create_task(&NewTask {
                title: "調査".into(),
                goal: "g".into(),
                machine: None,
                cwd: "/tmp".into(),
                worktree: false,
                base: None,
                depends_on: vec![],
                permission_mode: None,
                created_by: "main".into(),
                project_id: None,
            })
            .unwrap();
        let mk = |kind, body: &str, r: Option<&str>| {
            b.add_message(&NewMessage {
                task_id: Some(t.id),
                kind,
                author: "x".into(),
                body: body.into(),
                reference: r.map(str::to_string),
                notify_main: true,
            })
            .unwrap()
        };
        let a = mk(MessageKind::Report, "できた", None);
        let q = mk(MessageKind::Question, "なぜ?", Some("task:1"));
        let text = compose_notification(&b, &[a, q.clone()]);
        assert!(text.starts_with("[ccc] Task Board からの知らせ（2 件）"));
        assert!(text.contains("タスク #1「調査」が完了: できた"));
        assert!(text.contains(&format!("answer({}", q.id)));
    }

    #[test]
    fn trust_prompt_detection() {
        assert!(is_trust_prompt(
            " Quick safety check: Is this a project you created or one you trust this folder\n ❯ No, exit\n   Yes, I trust this folder"
        ));
        assert!(!is_trust_prompt("hello"));
    }
}
