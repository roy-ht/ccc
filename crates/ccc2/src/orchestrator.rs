//! Task Board と実行基盤をつなぐ常駐処理（GUI とは別スレッド）。
//!
//! - 待機中の Epic に Epic Agent を起動し、状態報告（OSC 7501）を Epic の状態に反映する
//! - 送信待ち（outbox）を、届けられるようになった時点で届ける（切断中は溜めておく）
//! - Task Board に入った報告・相談・質問を、まとめて Main session に知らせる
//! - 終わった Epic の成果を変更スタックに積み、承認された Bundle から PR 用ブランチを作る
//! - 認証を確かめ、認証切れならログインして、止まっていたエージェントに続きを促す（auth.rs）

use crate::auth::{self, AuthState};
use crate::config::{Account, Paths};
use crate::launch;
use crate::screen_reader::ScreenReader;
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
    /// 確認・質問に、画面のボタンで選んだ答えを送る（確かめながら。answer.rs）
    Answer(Box<crate::answer::Job>),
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
    /// オーケストレーターを止める（ccc2 の終了時など。ウィンドウを閉じただけでは送らない）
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
    /// 端末のカーソル（`screen` の中の位置。TUI の画面に描く）
    pub cursor: Option<ccc2_rt::ScreenCursor>,
    /// `screen` と同じ行に SGR の飾りを付けたもの（TUI の画面で反転などを描く）
    pub styled: Option<String>,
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
    /// 会話の履歴を取り込んだ回数（会話の画面の読み直しのきっかけ）
    pub chat_rev: u64,
    pub auth: AuthState,
    /// 認証切れで止まっているエージェント
    pub auth_stalled: Vec<String>,
    /// claude の設定に問題があり、エージェントを起動できない理由
    pub profile_error: Option<String>,
    /// 画面のボタンで選んだ答えを送っている・送れなかったこと（エージェントごと）
    pub answers: HashMap<String, crate::answer::AnswerState>,
    /// 人間の打鍵（TUI の画面の直接操作）を送る持ち手（オーケストレーターが作る）
    pub typer: Option<crate::typer::Typer>,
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
    /// 会話の履歴（開けなければ取り込まない）
    chat: Option<ChatStore>,
    last_ingest: Option<Instant>,
    client: Option<Arc<Client>>,
    /// 画面に出すための読み直し（別のスレッド）
    screens: ScreenReader,
    /// 人間の打鍵を送るスレッド（捨てると止まる）
    _typer: crate::typer::TyperGuard,
    shared: SharedRef,
    tx: Sender<Cmd>,
    rx: Receiver<Cmd>,
    /// address → 名前
    names: HashMap<String, String>,
    /// 権限確認で要判断にした Epic
    blocked_epics: HashSet<i64>,
    /// 前の tick で動いていたエージェント（止まったら利用量の起動を閉じる）
    live_agents: HashSet<String>,
    /// 状態報告の無いエージェントの画面を最後に確かめた時刻
    trust_checked: HashMap<String, Instant>,
    /// 終わった Epic のエージェントを止める予定時刻
    stop_at: HashMap<i64, Instant>,
    main_started_at: Option<Instant>,
    /// 起動中の Main session が知っている決まりごとの指紋（変わったら [ccc] で知らせる）
    rules_seen: Option<u64>,
    last_rules_check: Option<Instant>,
    last_main_notify: Option<Instant>,
    last_merge_check: Option<Instant>,
    last_link_sync: Option<Instant>,
    last_tidy: Option<Instant>,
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

/// 決まりごとが変わったかを確かめ、変わっていれば Main session への知らせを送信待ちに入れる。
/// `seen` は起動中の Main が知っている指紋（None なら今のものを基準にするだけ）。
/// Main が自分で変えた分（MCP が残した指紋と同じ）は知らせない。新しい指紋と、知らせたかを返す。
pub fn check_rules(board: &Board, common: &[MemoryItem], seen: Option<u64>) -> (Option<u64>, bool) {
    let Ok(mine) = board.list_rules() else {
        return (seen, false);
    };
    let fp = memory::rules_fingerprint(common, &mine);
    if seen.is_none_or(|s| s == fp) {
        return (Some(fp), false);
    }
    let ack = board.get_meta(memory::RULES_ACK_KEY).ok().flatten();
    if ack.as_deref() == Some(fp.to_string().as_str()) {
        return (Some(fp), false);
    }
    let sent = board
        .enqueue(launch::MAIN, &rules_notice(common, &mine))
        .is_ok();
    (Some(fp), sent)
}

/// 決まりごとが変わったときの、Main session への知らせ。
pub fn rules_notice(common: &[MemoryItem], mine: &[MemoryItem]) -> String {
    format!(
        "[ccc] 人間が ccc2 の画面で決まりごとを変えました。これからは次の一覧に従ってください（起動のときに渡した一覧より、こちらが新しい内容です）。\n\n{}",
        memory::format_rules(common, mine)
    )
}

/// 待機中の Epic（`ready`: 起動の順に並んだもの）のうち、今起動するものを決める。
/// 返すのは（リモートの Project の Epic、起動する Epic）。
/// - 手動の Epic は人間が今使いたいものなので、同時に動かせる数（`max_workers`）に数えず、待たせずに先に起動する
/// - 普通の Epic は、動いている普通の Epic（実行中・要判断）の数が `max_workers` に届くまで、優先度の順に起動する
fn start_order(ready: Vec<Epic>, all: &[Epic], max_workers: usize) -> (Vec<Epic>, Vec<Epic>) {
    let running = all
        .iter()
        .filter(|t| !t.manual && matches!(t.state, EpicState::Running | EpicState::NeedsDecision))
        .count();
    let mut slots = max_workers.saturating_sub(running);
    let (remote, local): (Vec<Epic>, Vec<Epic>) =
        ready.into_iter().partition(|e| e.machine.is_some());
    let (manual, normal): (Vec<Epic>, Vec<Epic>) = local.into_iter().partition(|e| e.manual);
    let mut start = manual;
    for e in normal {
        if slots == 0 {
            break;
        }
        slots -= 1;
        start.push(e);
    }
    (remote, start)
}

const NOTIFY_INTERVAL: Duration = Duration::from_secs(2);
/// 操作が続いても、定期処理はこの間隔で回す。
const TICK_EVERY: Duration = Duration::from_millis(400);

impl Orchestrator {
    pub fn new(
        account: Account,
        paths: Paths,
        runtime: Runtime,
        shared: SharedRef,
    ) -> (Self, Sender<Cmd>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let board = Board::open(&paths.board_db()).expect("open board");
        let chat = ChatStore::open(&paths.chat_db()).ok();
        // アカウント共通の決まりごと（無ければ作り、最初の内容を入れる）
        if let Err(e) = CommonRules::open(&memory::common_rules_path(&crate::config::root())) {
            eprintln!("ccc2: アカウント共通の決まりごとを開けません: {e}");
        }
        let screens = ScreenReader::spawn(runtime.socket(), shared.clone(), &account.name);
        let (typer, typer_guard) = crate::typer::Typer::spawn(
            runtime.socket(),
            shared.clone(),
            screens.requests(),
            &account.name,
        );
        shared.lock().unwrap().typer = Some(typer);
        let o = Orchestrator {
            account,
            paths,
            runtime,
            board,
            chat,
            last_ingest: None,
            client: None,
            screens,
            _typer: typer_guard,
            shared,
            tx: tx.clone(),
            rx,
            names: HashMap::new(),
            blocked_epics: HashSet::new(),
            live_agents: HashSet::new(),
            trust_checked: HashMap::new(),
            stop_at: HashMap::new(),
            main_started_at: None,
            rules_seen: None,
            last_rules_check: None,
            last_main_notify: None,
            last_merge_check: None,
            last_link_sync: None,
            last_tidy: None,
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

    /// Task Board への書き込みの失敗を記録に残す（処理は続ける）。
    fn check<T, E: std::fmt::Display>(&self, r: Result<T, E>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.log(format!("Task Board に書けません: {e}"));
                None
            }
        }
    }

    fn log(&self, s: impl Into<String>) {
        self.shared.lock().unwrap().log(s);
    }

    pub fn run(mut self) {
        loop {
            match self.rx.recv_timeout(TICK_EVERY) {
                Ok(Cmd::Shutdown) => return,
                Ok(cmd) => {
                    let started = Instant::now();
                    self.handle(cmd);
                    // 溜まっているものはまとめて処理する。ただし定期処理（送信待ちの配達など）を止めないよう、
                    // 一定時間で区切る（残りは次の回に）
                    while started.elapsed() < TICK_EVERY
                        && let Ok(cmd) = self.rx.try_recv()
                    {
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
                    self.screens.request(&agent);
                }
            }
            Cmd::Interrupt { agent } => {
                if let Some(c) = self.connect()
                    && let Err(e) = c.interrupt(&agent)
                {
                    self.log(format!("{agent} を止められません: {e}"));
                }
            }
            Cmd::Read { agent } => self.screens.request(&agent),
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
            Cmd::Answer(job) => {
                self.screens.request(&job.agent);
                crate::answer::spawn(self.runtime.socket(), self.shared.clone(), *job);
            }
            Cmd::Send { agent, text } => {
                if let Some(c) = self.connect() {
                    if let Err(e) = c.send(&agent, &text) {
                        self.log(format!("{agent} に送れません: {e}"));
                    }
                    self.screens.request(&agent);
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

    /// 状態報告を Epic に反映する。
    fn on_status(&mut self, name: &str, status: Option<&Status>) {
        // 手が止まったら、認証エラーで止まっていないか画面を確かめる
        if status.is_some_and(|s| s.state == "working") {
            self.awaiting_work.remove(name);
        } else if name != launch::LOGIN && status.is_some() && !self.awaiting_work.contains(name) {
            self.auth_scan.insert(name.to_string());
        }
        let Some(epic_id) = name
            .strip_prefix("epic-")
            .and_then(|s| s.parse::<i64>().ok())
        else {
            return;
        };
        let Ok(epic) = self.board.get_epic(epic_id) else {
            return;
        };
        let state = status.map(|s| s.state.as_str()).unwrap_or("");
        if state == "blocked" {
            if epic.state == EpicState::Running {
                let what = status.and_then(|s| s.msg.clone()).unwrap_or_else(|| {
                    status
                        .and_then(|s| s.kind.clone())
                        .unwrap_or_else(|| "確認".into())
                });
                self.check(self.board.set_epic_state(epic_id, EpicState::NeedsDecision));
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(epic_id),
                    kind: MessageKind::Decision,
                    author: "ccc".into(),
                    body: if status.and_then(|s| s.kind.as_deref()) == Some("question") {
                        format!("質問への答えを待っています: {what}")
                    } else {
                        format!("権限の確認で止まっています: {what}")
                    },
                    reference: None,
                    notify_main: false,
                }));
                self.blocked_epics.insert(epic_id);
            }
        } else if self.blocked_epics.remove(&epic_id) && epic.state == EpicState::NeedsDecision {
            self.check(self.board.set_epic_state(epic_id, EpicState::Running));
        }
    }

    // ---- 定期処理 --------------------------------------------------------

    fn tick(&mut self) {
        self.read_infos();
        self.track_runs();
        self.ingest_chat();
        self.watch_config();
        self.watch_rules();
        // 統合ツリーの作り直しは実行基盤を使わないので、つながっていなくても行う
        self.rebuild_requested();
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
            self.start_ready_epics(&c);
        }
        self.watch_epics(&c);
        if !blocked {
            self.deliver_outbox(&c);
            self.notify_main(&c);
        }
        self.process_bundles();
        self.check_merged(false);
        self.sync_links();
        self.tidy_worktrees();
    }

    /// 終わった Epic の worktree の後始末（5 秒ごと）。
    /// - 完了した Epic: エージェントが止まったら、取り残されたファイルが無ければ worktree を消す。
    ///   残っていれば消さずに知らせる（生成物が意図しない場所に出ていることがあるため）
    /// - 片付けを頼まれた Epic （Main session の worktree_cleanup・画面のボタン）: 残っていても消す
    fn tidy_worktrees(&mut self) {
        if self
            .last_tidy
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        self.last_tidy = Some(Instant::now());
        let Ok(epics) = self.board.list_epics() else {
            return;
        };
        // Epic Agent が頼んだ区切りの Change
        for t in epics
            .iter()
            .filter(|t| !t.state.is_finished() && t.checkpoint_request.is_some())
        {
            let Some(title) = self.board.take_checkpoint_request(t.id).ok().flatten() else {
                continue;
            };
            let body = match stack::checkpoint_change(&self.board, t, &title) {
                Ok(m) => {
                    self.shared.lock().unwrap().stack_rev += 1;
                    m
                }
                Err(e) => format!("区切りの Change を積めませんでした: {e}"),
            };
            self.log(format!("Epic #{}: {body}", t.id));
            self.check(self.board.add_message(&NewMessage {
                epic_id: Some(t.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body,
                reference: None,
                notify_main: false,
            }));
        }
        for t in epics
            .iter()
            .filter(|t| t.state.is_finished() && t.workdir.is_some())
        {
            let asked = t.cleanup_requested;
            let done = t.worktree_done;
            let live = self.agent(&t.agent_name()).is_some_and(|a| a.live);
            if live || (!asked && (done || t.state != EpicState::Done)) {
                continue;
            }
            if asked {
                self.check(self.board.set_cleanup_requested(t.id, false));
            }
            let project = t.project_id.and_then(|id| self.board.get_project(id).ok());
            let cleanup = project
                .as_ref()
                .map(|p| p.cleanup.clone())
                .unwrap_or_default();
            let body = match stack::finish_worktree(t, &cleanup, asked) {
                Ok(stack::Finished::NoWorktree) => None,
                Ok(stack::Finished::Removed) => Some((
                    false,
                    format!(
                        "worktree を片付けました（ブランチ {} と Change は残っています）",
                        t.branch.as_deref().unwrap_or("-")
                    ),
                )),
                Ok(stack::Finished::Cleaned(files)) => Some((
                    false,
                    format!(
                        "worktree を片付けました。残っていた {} 件はすべて Project の「片付けで消してよいもの」に当たるので消しました: {}（ブランチ {} と Change は残っています）",
                        files.len(),
                        files_summary(&files),
                        t.branch.as_deref().unwrap_or("-")
                    ),
                )),
                Ok(stack::Finished::Kept { files, cleanable }) => {
                    Some((true, kept_notice(t, project.as_ref(), &files, &cleanable)))
                }
                Err(e) => Some((false, format!("worktree を片付けられません: {e}"))),
            };
            self.check(self.board.set_worktree_done(t.id, true));
            if let Some((notify, body)) = body {
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(t.id),
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body,
                    reference: None,
                    notify_main: notify,
                }));
            }
        }
    }

    /// アカウントをまたぐ連携の台帳を見て、知らせと状態の反映を行う（3 秒ごと。中身は links.rs）。
    fn sync_links(&mut self) {
        if self
            .last_link_sync
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.last_link_sync = Some(Instant::now());
        let x = match ccc2_board::Exchange::open(&crate::config::exchange_path()) {
            Ok(x) => x,
            Err(e) => return self.log(format!("連携の台帳を開けません: {e}")),
        };
        let names = crate::links::account_names();
        let name = |id: &str| crate::links::quoted_label(&names, id);
        for e in crate::links::sync(&self.board, &x, &self.account.id, &name) {
            self.log(format!("連携: {e}"));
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
    fn prepare(&mut self, cwd: &str, epic_id: Option<i64>) -> Result<(), String> {
        self.last_profile_check = Some(Instant::now());
        match launch::prepare(&self.paths, cwd) {
            Ok(synced) => {
                self.shared.lock().unwrap().profile_error = None;
                self.report_restored(&synced, epic_id);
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

    fn report_restored(&mut self, synced: &crate::profile::Synced, epic_id: Option<i64>) {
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
        self.check(self.board.add_message(&NewMessage {
            epic_id,
            kind: MessageKind::System,
            author: "ccc".into(),
            body,
            reference: None,
            notify_main: false,
        }));
    }

    /// 利用量を記録するエージェントなら、その Epic（Main session は None）。
    fn usage_owner(name: &str) -> Option<Option<i64>> {
        if name == launch::MAIN {
            return Some(None);
        }
        name.strip_prefix("epic-")
            .and_then(|n| n.parse::<i64>().ok())
            .map(Some)
    }

    /// 会話の記録（transcript）の増えた分を、会話の履歴に取り込む（1 秒ごと）。
    fn ingest_chat(&mut self) {
        if self
            .last_ingest
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_ingest = Some(Instant::now());
        if self.chat.is_none() {
            self.chat = ChatStore::open(&self.paths.chat_db()).ok();
        }
        if let Some(c) = &self.chat
            && let Ok(n) = c.ingest_all()
            && n > 0
        {
            self.shared.lock().unwrap().chat_rev += 1;
        }
    }

    /// 決まりごと（共通・このアカウント）が変わったら、起動中の Main session に最新の一覧を知らせる（2 秒ごと）。
    /// Main が自分で変えた分（MCP が残した指紋と同じ）は知らせない。起動していなければ、次の起動で渡す。
    fn watch_rules(&mut self) {
        if self
            .last_rules_check
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.last_rules_check = Some(Instant::now());
        if !self.agent(launch::MAIN).is_some_and(|a| a.live) {
            return;
        }
        // 読めないときは比べない（空とみなすと、変わったと誤って知らせるため）
        let Ok(common) = CommonRules::read(&memory::common_rules_path(&crate::config::root()))
        else {
            return;
        };
        let (seen, notified) = check_rules(&self.board, &common, self.rules_seen);
        self.rules_seen = seen;
        if notified {
            self.log("決まりごとが変わったので、Main session に知らせます");
        }
    }

    /// 止まったエージェントの、利用量の起動を閉じる。
    fn track_runs(&mut self) {
        let live: HashSet<String> = {
            let s = self.shared.lock().unwrap();
            s.agents
                .iter()
                .filter(|(n, a)| a.live && Self::usage_owner(n).is_some())
                .map(|(n, _)| n.clone())
                .collect()
        };
        let stopped: Vec<String> = self.live_agents.difference(&live).cloned().collect();
        for name in stopped {
            self.check(self.board.end_run(&name));
        }
        self.live_agents = live;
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
            if let Some(epic_id) = Self::usage_owner(&name) {
                self.check(self.board.record_usage(
                    &name,
                    epic_id,
                    &UsageSample {
                        session_id: info.session_id.clone(),
                        model: info.model.clone(),
                        cost_usd: info.cost_usd.unwrap_or(0.0),
                        duration_ms: info.duration_ms.unwrap_or(0) as i64,
                        context_pct: info.context_pct,
                    },
                ));
            }
            // 会話の記録を、会話の履歴に取り込む対象にする
            if let (Some(owner), Some(path), Some(c)) = (
                Self::usage_owner(&name),
                info.transcript_path.as_deref(),
                &self.chat,
            ) {
                self.check(c.watch(path, &name, owner));
            }
            // Epic Agent の会話の ID を覚える（起こし直すときに続けるため）
            if let (Some(id), Some(sid)) = (
                name.strip_prefix("epic-")
                    .and_then(|n| n.parse::<i64>().ok()),
                info.session_id.as_deref(),
            ) {
                self.check(self.board.set_epic_session(id, sid));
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
            if let Some(epic_id) = name
                .strip_prefix("epic-")
                .and_then(|s| s.parse::<i64>().ok())
            {
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(epic_id),
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "認証エラーで止まっています（{}）。認証をやり直した後に続きを促します。",
                        err.line
                    ),
                    reference: None,
                    notify_main: false,
                }));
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
                self.check(self.board.enqueue(name, auth::RESUME));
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
        let cwd = launch::main_cwd(&self.account, &self.paths);
        if self.prepare(&cwd, None).is_err() {
            return;
        }
        // 終わった同名の端末が残っていると名前が使えないので消す
        let _ = c.rm(launch::MAIN);
        // 起動の直前に会話を取り込み、決まりごと・短期の記憶・直近の会話を渡す
        self.last_ingest = None;
        self.ingest_chat();
        let mem = launch::MainMemory::load(&self.board, self.chat.as_ref());
        self.rules_seen = Some(mem.fingerprint());
        match launch::check_secrets(&self.account)
            .and_then(|()| {
                launch::main_session(&self.account, &self.paths, &mem).map_err(|e| e.to_string())
            })
            .and_then(|req| c.run(&req).map_err(|e| e.to_string()))
        {
            Ok(info) => {
                self.check(self.board.start_run(launch::MAIN, None).map(|_| ()));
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

    fn start_ready_epics(&mut self, c: &Client) {
        let Ok(ready) = self.board.ready_epics() else {
            return;
        };
        if ready.is_empty() {
            return;
        }
        let all = self.board.list_epics().unwrap_or_default();
        let (remote, start) = start_order(ready, &all, self.account.max_workers);
        // リモートの Project の Epic は、リモートでの実行を作るまで待機のままにする（知らせは 1 回だけ）
        for epic in remote {
            if epic.remote_notified {
                continue;
            }
            self.check(self.board.set_remote_notified(epic.id));
            self.check(self.board.add_message(&NewMessage {
                epic_id: Some(epic.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body: format!(
                    "接続先 {} での実行はまだ対応していないため、待機のままにします。",
                    epic.machine.as_deref().unwrap_or("")
                ),
                reference: None,
                notify_main: false,
            }));
        }
        for epic in start {
            if let Err(e) = self.start_epic(c, epic.clone()) {
                self.check(self.board.set_epic_state(epic.id, EpicState::Failed));
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(epic.id),
                    kind: MessageKind::Failure,
                    author: "ccc".into(),
                    body: format!("Epic Agent を起動できませんでした: {e}"),
                    reference: None,
                    notify_main: true,
                }));
            }
        }
    }

    fn start_epic(&mut self, c: &Client, mut epic: Epic) -> Result<(), String> {
        // Epic は常に worktree で動かす（片付けた後のやり直しなら作り直す）。git でなければその場で
        let missing = epic
            .workdir
            .as_deref()
            .is_none_or(|w| !std::path::Path::new(w).is_dir());
        if missing {
            if ccc2_stack::Repo::discover(std::path::Path::new(&epic.cwd)).is_ok() {
                let project = epic.project_id.and_then(|p| self.board.get_project(p).ok());
                let notes =
                    stack::assign_worktree(&self.board, &self.paths, &epic, project.as_ref())?;
                if !notes.is_empty() {
                    self.check(self.board.add_message(&NewMessage {
                        epic_id: Some(epic.id),
                        kind: MessageKind::System,
                        author: "ccc".into(),
                        body: format!("worktree を用意しました。{}", notes.join("。")),
                        reference: None,
                        notify_main: false,
                    }));
                }
                epic = self.board.get_epic(epic.id).map_err(|e| e.to_string())?;
            } else if epic.workdir.is_none() {
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(epic.id),
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "{} は git で管理されていないため、worktree を作らずにその場で作業します（同じ場所の他の Epic と干渉しうる）",
                        epic.cwd
                    ),
                    reference: None,
                    notify_main: false,
                }));
            }
        }
        if !std::path::Path::new(epic.effective_dir()).is_dir() {
            return Err(format!(
                "作業ディレクトリがありません: {}",
                epic.effective_dir()
            ));
        }
        launch::check_secrets(&self.account)?;
        self.prepare(epic.effective_dir(), Some(epic.id))?;
        let name = epic.agent_name();
        let _ = c.rm(&name);
        // 開き直した Epic で、前の回の片付けの予定が残っていれば消す
        self.stop_at.remove(&epic.id);
        let resumed = launch::can_resume(&self.paths, &epic);
        let project = epic.project_id.and_then(|p| self.board.get_project(p).ok());
        let req = launch::worker(&self.account, &self.paths, &epic, project.as_ref())
            .map_err(|e| e.to_string())?;
        let info = c.run(&req).map_err(|e| e.to_string())?;
        self.check(self.board.start_run(&name, Some(epic.id)).map(|_| ()));
        self.names.insert(info.address.clone(), name.clone());
        {
            let mut s = self.shared.lock().unwrap();
            apply_info(s.agents.entry(name.clone()).or_default(), &info);
            s.log(format!("Epic #{} の Epic Agent を起動しました", epic.id));
        }
        self.board
            .set_epic_agent(epic.id, Some(&name))
            .map_err(|e| e.to_string())?;
        self.board
            .set_epic_state(epic.id, EpicState::Running)
            .map_err(|e| e.to_string())?;
        if epic.retry_brief.is_some() {
            // やり直しの説明は起動時の入力で渡したので消す（次に起こし直すときは渡さない）
            self.check(self.board.clear_retry_brief(epic.id));
        }
        let mut body = format!(
            "Epic Agent（{name}）を起動しました。作業ディレクトリ: {}",
            epic.effective_dir()
        );
        if let Some(b) = &epic.branch {
            body.push_str(&format!("（ブランチ {b}）"));
        }
        if resumed {
            body.push_str("。前の会話を続けます");
        } else if epic.session_id.is_some() {
            body.push_str(
                "。前の会話が見つからないため、Task Board の状態から続けるよう新しく起動しました",
            );
        }
        self.board
            .add_message(&NewMessage {
                epic_id: Some(epic.id),
                kind: MessageKind::System,
                author: "ccc".into(),
                body,
                reference: None,
                notify_main: false,
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 動いている Epic の見張り: 異常終了、中止、終わった後の片付け、成果の積み上げ。
    fn watch_epics(&mut self, c: &Client) {
        let Ok(epics) = self.board.list_epics() else {
            return;
        };
        for t in epics {
            let Some(name) = t.agent.clone() else {
                continue;
            };
            let agent = self.agent(&name);
            let live = agent.as_ref().is_some_and(|a| a.live);
            match t.state {
                // 確認待ち（完了を報告した）の Epic も、Main session が閉じるまでエージェントを動かしておく
                EpicState::Running | EpicState::NeedsDecision | EpicState::Reported => {
                    if !live && agent.is_some() {
                        self.check(self.board.set_epic_state(t.id, EpicState::Failed));
                        self.check(self.board.add_message(&NewMessage {
                            epic_id: Some(t.id),
                            kind: MessageKind::Failure,
                            author: "ccc".into(),
                            body: "Epic Agent が報告をせずに終了しました。".into(),
                            reference: None,
                            notify_main: true,
                        }));
                        self.check(self.board.outbox_drop_target(&name));
                    }
                }
                EpicState::Cancelled => {
                    if live {
                        self.save_screen(c, &t);
                        let _ = c.kill(&name);
                        self.log(format!("Epic #{} の Epic Agent を止めました（中止）", t.id));
                    }
                    self.check(self.board.outbox_drop_target(&name));
                }
                EpicState::Done | EpicState::Failed => {
                    if t.state == EpicState::Done {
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
                            self.log(format!("Epic #{} の Epic Agent を片付けました", t.id));
                        }
                    }
                }
                EpicState::Pending => {}
            }
        }
    }

    fn save_screen(&self, c: &Client, t: &Epic) {
        let Some(name) = &t.agent else { return };
        if let Ok(text) = c.read(name, 2000) {
            let dir = self.paths.logs();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join(format!("epic-{}.txt", t.id)), text);
        }
    }

    fn register_change(&mut self, t: &Epic) {
        if t.branch.is_none() || t.change_registered {
            return;
        }
        self.check(self.board.set_change_registered(t.id, true));
        match stack::register_change(&self.board, t) {
            Ok(Some(msg)) => {
                self.log(msg);
                self.rebuild_integration_for(t);
            }
            Ok(None) => {}
            Err(e) => {
                self.check(self.board.add_message(&NewMessage {
                    epic_id: Some(t.id),
                    kind: MessageKind::Decision,
                    author: "ccc".into(),
                    body: format!("成果を変更スタックに積めませんでした: {e}"),
                    reference: None,
                    notify_main: true,
                }));
            }
        }
    }

    fn rebuild_integration_for(&mut self, t: &Epic) {
        if let Err(e) = stack::rebuild_for_epic(&self.board, t) {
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
            // 人間が TUI で打っている最中なら待たずに断られる（送信待ちに残し、次の巡回で送る）。
            // 待つ send だと、人間の下書きの間（最大 3 分）このスレッドが止まる
            match c.send_unless_typing(&item.target, &item.text) {
                Ok(_) => {
                    self.check(self.board.outbox_sent(item.id));
                }
                Err(e) => {
                    busy.insert(item.target.clone());
                    if !matches!(e.kind.as_str(), "blocked" | "person_typing") {
                        self.check(self.board.outbox_failed(item.id, &e.to_string()));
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
        // 人間が Main の TUI で打っている最中なら断られ、次の機会に送る（deliver_outbox と同じ）
        match c.send_unless_typing(launch::MAIN, &text) {
            Ok(_) => {
                let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
                self.check(self.board.mark_main_notified(&ids));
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
            let done = match b.mode {
                BundleMode::Pr => stack::build_bundle(&self.board, &b).map(|branch| {
                    (
                        BundleState::Created,
                        branch.clone(),
                        format!(
                            "Bundle #{}「{}」の PR 用ブランチ {branch} を作りました（リポジトリ {}）。push と PR の作成は、人間の許可を得てから行ってください。",
                            b.id, b.title, b.repo
                        ),
                    )
                }),
                BundleMode::Merge => stack::merge_bundle(&self.board, &b).map(|(branch, text)| {
                    (
                        BundleState::Merged,
                        branch,
                        format!(
                            "Bundle #{}「{}」を{text}（リポジトリ {}）。",
                            b.id, b.title, b.repo
                        ),
                    )
                }),
            };
            let (kind, body) = match done {
                Ok((state, branch, body)) => {
                    let _ = self
                        .board
                        .set_bundle_state(b.id, state, Some(&branch), Some(&body));
                    (MessageKind::Report, body)
                }
                Err(e) => {
                    let what = match b.mode {
                        BundleMode::Pr => "のブランチを作れませんでした",
                        BundleMode::Merge => "をマージできませんでした",
                    };
                    let body = format!(
                        "Bundle #{}「{}」{what}（理由: {}）: {}",
                        b.id,
                        b.title,
                        e.kind.label(),
                        e.text
                    );
                    let _ = self.board.fail_bundle(b.id, e.kind, &body);
                    (MessageKind::Failure, body)
                }
            };
            self.check(self.board.add_message(&NewMessage {
                epic_id: None,
                kind,
                author: "ccc".into(),
                body,
                reference: Some(format!("bundle:{}", b.id)),
                notify_main: true,
            }));
            self.shared.lock().unwrap().stack_rev += 1;
        }
    }

    /// 頼まれた統合ツリーの作り直し（Change の取り下げなど）。
    fn rebuild_requested(&mut self) {
        match stack::rebuild_requested(&self.board) {
            Ok(repos) if repos.is_empty() => {}
            Ok(repos) => {
                for r in repos {
                    self.log(format!("{r} の統合ツリーを作り直しました"));
                }
                self.shared.lock().unwrap().stack_rev += 1;
            }
            Err(e) => self.log(format!("統合ツリーを作り直せません: {e}")),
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
        // 基準のブランチが進んでいたら統合ツリーを作り直す（マージの衝突と判定を食い違わせないため）
        match stack::rebuild_if_base_moved(&self.board) {
            Ok(repos) => {
                for r in repos {
                    self.log(format!(
                        "{r} の基準のブランチが進んだので、統合ツリーを作り直しました"
                    ));
                }
            }
            Err(e) => self.log(format!("統合ツリーを作り直せません: {e}")),
        }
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
        let epic = m.epic_id.and_then(|id| board.get_epic(id).ok());
        let tl = epic
            .as_ref()
            .map(|t| {
                let p = t
                    .project_id
                    .and_then(|p| board.get_project(p).ok())
                    .map(|p| format!("{} の ", p.name))
                    .unwrap_or_default();
                format!("{p}Epic #{}「{}」", t.id, t.title)
            })
            .unwrap_or_default();
        let body = ccc2_board::text::flatten(&m.body, 300);
        let line = match m.kind {
            MessageKind::Report if epic.is_some() => format!(
                "- {tl}の完了の報告: {body} → 成果を確認し、よければ epic_close で閉じてください"
            ),
            MessageKind::Failure if epic.is_some() => format!("- {tl}が失敗: {body}"),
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
            MessageKind::Review => format!(
                "- {tl}から人間へのレビュー依頼: {body} → 人間に伝えてください（画面にリンクと結果を返すボタンが出ています）。人間がここで結果を言ったら review_resolve で返します"
            ),
            MessageKind::Judgment if epic.is_some() => format!("- 人間の判断（{tl}）: {body}"),
            _ => format!("- {body}"),
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// ファイルの一覧を短く（多ければ先頭だけ）。
/// worktree に、コミットされていないファイルが残っていて片付けなかったときの、Main session への知らせ。
/// `files` は「片付けで消してよいもの」に当たらないもの、`cleanable` は当たるもの。
fn kept_notice(
    t: &Epic,
    project: Option<&ccc2_board::Project>,
    files: &[String],
    cleanable: &[String],
) -> String {
    let mut s = format!(
        "worktree に、コミットされていないファイルが {} 件残っています: {}。",
        files.len(),
        files_summary(files)
    );
    if !cleanable.is_empty() {
        s.push_str(&format!(
            "（ほかに、Project の「片付けで消してよいもの」に当たるものが {} 件あります: {}。これは片付けるときに一緒に消えます）",
            cleanable.len(),
            files_summary(cleanable)
        ));
    }
    s.push_str(
        "生成物なら本来の場所へ移すか、Project の「共有するディレクトリ」に加えてください。",
    );
    if let Some(p) = project {
        s.push_str(&format!(
            "ビルド結果など再生成できるものなら、人間に「今度から Project「{}」では、これ（例: target/）を自動で片付けますか？」と提案してください。承諾されたら project_cleanup で「片付けで消してよいもの」に足します（承諾なしに足さない）。",
            p.name
        ));
    }
    s.push_str(&format!(
        "片付けてよければ worktree_cleanup({}) を使ってください（worktree: {}）",
        t.id,
        t.workdir.as_deref().unwrap_or("")
    ));
    s
}

fn files_summary(files: &[String]) -> String {
    const N: usize = 8;
    let mut s = files.iter().take(N).cloned().collect::<Vec<_>>().join(", ");
    if files.len() > N {
        s.push_str(&format!(" ほか {} 件", files.len() - N));
    }
    s
}

/// 質問の対象（`epic:3` / `project:2` など）を、Main session が読みやすい形にする。
fn reference_label(board: &Board, r: Option<&str>) -> String {
    let Some(r) = r else {
        return "全体".into();
    };
    if let Some(id) = r.strip_prefix("project:").and_then(|x| x.parse().ok())
        && let Ok(p) = board.get_project(id)
    {
        return format!("Project {}（{}）", p.name, p.location());
    }
    if let Some(id) = r.strip_prefix("epic:").and_then(|x| x.parse::<i64>().ok())
        && let Ok(t) = board.get_epic(id)
        && let Some(p) = t.project_id.and_then(|p| board.get_project(p).ok())
    {
        return format!("{} の epic:{id}", p.name);
    }
    if let Some((e, n)) = r.strip_prefix("task:").and_then(Board::parse_task_ref)
        && let Ok(t) = board.get_task(e, n)
    {
        let p = board
            .get_epic(e)
            .ok()
            .and_then(|x| x.project_id)
            .and_then(|p| board.get_project(p).ok())
            .map(|p| format!("{} の ", p.name))
            .unwrap_or_default();
        return format!("{p}Task {}「{}」", t.label(), t.title);
    }
    r.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手動の Epic は max_workers に数えず、待たせずに起動する。普通の Epic は空きの分だけ優先度の順に
    #[test]
    fn manual_epics_start_at_once_outside_max_workers() {
        let board = Board::open_in_memory().unwrap();
        let p = board
            .create_project(&NewProject {
                name: "web".into(),
                host: None,
                dir: "/src/web".into(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
            })
            .unwrap();
        let running = board.create_epic(&NewEpic::new("動いている", "g")).unwrap();
        board
            .set_epic_state(running.id, EpicState::Running)
            .unwrap();
        let low = board
            .create_epic(&NewEpic {
                priority: Priority::Low,
                ..NewEpic::new("低い", "g")
            })
            .unwrap();
        let high = board
            .create_epic(&NewEpic {
                priority: Priority::High,
                ..NewEpic::new("高い", "g")
            })
            .unwrap();
        let manual = board.create_manual_epic(p.id).unwrap();
        // 手動の Epic が動いていても、普通の Epic の空きは減らない
        let manual_running = board.create_manual_epic(p.id).unwrap();
        board
            .set_epic_state(manual_running.id, EpicState::Running)
            .unwrap();
        let ids = |v: &[Epic]| v.iter().map(|e| e.id).collect::<Vec<_>>();
        let all = board.list_epics().unwrap();
        // max_workers 2: 普通の Epic が 1 つ動いているので、空きは 1 つ（高いほう）。手動の Epic は先に、数えずに
        let (_, start) = start_order(board.ready_epics().unwrap(), &all, 2);
        assert_eq!(ids(&start), [manual.id, high.id]);
        // 空きが無くても、手動の Epic は起動する
        let (_, start) = start_order(board.ready_epics().unwrap(), &all, 1);
        assert_eq!(ids(&start), [manual.id]);
        let _ = low;
    }

    /// 画面で決まりごとを変えると、起動中の Main session に [ccc] の知らせ（最新の一覧）が届く。
    /// Main が自分で変えた分は知らせない
    #[test]
    fn rule_changes_are_told_to_the_main_session() {
        let board = Board::open_in_memory().unwrap();
        let common = CommonRules::open_in_memory().unwrap();
        let c = common.list().unwrap();
        // 起動のときの基準
        let (seen, sent) = check_rules(&board, &c, None);
        assert!(!sent && seen.is_some());
        let (seen, sent) = check_rules(&board, &c, seen);
        assert!(!sent);
        // 人間が画面でアカウントの決まりごとを足した
        board.add_rule("target/ は片付けてよい").unwrap();
        let (seen, sent) = check_rules(&board, &c, seen);
        assert!(sent);
        let out = board.pending_outbox().unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].target, launch::MAIN);
        assert!(out[0].text.starts_with("[ccc] "), "{}", out[0].text);
        assert!(out[0].text.contains("- [a1] target/ は片付けてよい"));
        // 人間が画面で共通の決まりごとを変えた
        common.add("共通の新しい約束").unwrap();
        let c = common.list().unwrap();
        let (seen, sent) = check_rules(&board, &c, seen);
        assert!(sent);
        assert!(
            board.pending_outbox().unwrap()[1]
                .text
                .contains("共通の新しい約束")
        );
        // Main が MCP で変えた（指紋を残す）分は知らせない
        board.add_rule("Main が承諾を得て足した").unwrap();
        let fp = memory::rules_fingerprint(&c, &board.list_rules().unwrap());
        board
            .set_meta(memory::RULES_ACK_KEY, &fp.to_string())
            .unwrap();
        let (_, sent) = check_rules(&board, &c, seen);
        assert!(!sent);
        assert_eq!(board.pending_outbox().unwrap().len(), 2);
    }

    #[test]
    fn usage_is_recorded_for_main_and_epic_agents_only() {
        assert_eq!(Orchestrator::usage_owner(launch::MAIN), Some(None));
        assert_eq!(Orchestrator::usage_owner("epic-12"), Some(Some(12)));
        assert_eq!(Orchestrator::usage_owner(launch::LOGIN), None);
        assert_eq!(Orchestrator::usage_owner("epic-x"), None);
    }

    #[test]
    fn kept_notice_separates_cleanable_and_suggests_adding() {
        let b = Board::open_in_memory().unwrap();
        let p = b
            .create_project(&NewProject {
                name: "ccc".into(),
                dir: "/tmp".into(),
                ..Default::default()
            })
            .unwrap();
        let t = b
            .create_epic(&NewEpic {
                cwd: "/tmp".into(),
                ..NewEpic::new("x", "g")
            })
            .unwrap();
        let s = kept_notice(
            &t,
            Some(&p),
            &["data/".to_string()],
            &["target/".to_string()],
        );
        // 当たらないものと当たるものを分けて示す
        assert!(s.contains("1 件残っています: data/"), "{s}");
        assert!(s.contains("当たるものが 1 件あります: target/"), "{s}");
        // 再生成できるものなら、今度から自動で片付けるか人間に提案し、承諾されたら足すよう促す
        assert!(
            s.contains("自動で片付けますか") && s.contains("承諾なしに足さない"),
            "{s}"
        );
        assert!(s.contains("project_cleanup") && s.contains("worktree_cleanup"));
    }

    #[test]
    fn notification_lists_each_message() {
        let b = Board::open_in_memory().unwrap();
        let t = b
            .create_epic(&NewEpic {
                cwd: "/tmp".into(),
                ..NewEpic::new("調査", "g")
            })
            .unwrap();
        let mk = |kind, body: &str, r: Option<&str>| {
            b.add_message(&NewMessage {
                epic_id: Some(t.id),
                kind,
                author: "x".into(),
                body: body.into(),
                reference: r.map(str::to_string),
                notify_main: true,
            })
            .unwrap()
        };
        let a = mk(MessageKind::Report, "できた", None);
        let q = mk(MessageKind::Question, "なぜ?", Some("epic:1"));
        let text = compose_notification(&b, &[a, q.clone()]);
        assert!(text.starts_with("[ccc] Task Board からの知らせ（2 件）"));
        assert!(
            text.contains(
                "Epic #1「調査」の完了の報告: できた → 成果を確認し、よければ epic_close"
            )
        );
        assert!(text.contains(&format!("answer({}", q.id)));
    }

    #[test]
    fn notification_names_the_project_and_the_question_target() {
        let b = Board::open_in_memory().unwrap();
        let p = b
            .create_project(&NewProject {
                name: "web".into(),
                host: None,
                dir: "/w".into(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
            })
            .unwrap();
        let t = b
            .create_epic(&NewEpic {
                project_id: Some(p.id),
                ..NewEpic::new("直す", "g")
            })
            .unwrap();
        let mk = |kind, body: &str, r: Option<String>| {
            b.add_message(&NewMessage {
                epic_id: Some(t.id),
                kind,
                author: "x".into(),
                body: body.into(),
                reference: r,
                notify_main: true,
            })
            .unwrap()
        };
        let done = mk(MessageKind::Report, "長い\n報告", None);
        let q1 = mk(MessageKind::Question, "?", Some(format!("epic:{}", t.id)));
        let q2 = mk(
            MessageKind::Question,
            "?",
            Some(format!("project:{}", p.id)),
        );
        let text = compose_notification(&b, &[done, q1, q2]);
        assert!(
            text.contains("web の Epic #1「直す」の完了の報告: 長い 報告"),
            "{text}"
        );
        assert!(text.contains("対象 web の epic:1"), "{text}");
        assert!(text.contains("対象 Project web（/w）"), "{text}");
        // 知らない対象はそのまま、対象なしは「全体」
        assert_eq!(reference_label(&b, Some("bundle:9")), "bundle:9");
        assert_eq!(reference_label(&b, None), "全体");
    }

    #[test]
    fn trust_prompt_detection() {
        assert!(is_trust_prompt(
            " Quick safety check: Is this a project you created or one you trust this folder\n ❯ No, exit\n   Yes, I trust this folder"
        ));
        assert!(!is_trust_prompt("hello"));
    }
}
