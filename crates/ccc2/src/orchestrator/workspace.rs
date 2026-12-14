//! アカウントの workspace の見張り（暗号化 workspace の段 2。account_ws・docs/ccc2-workspace.md）。
//!
//! - コマンド（`ccc2 workspace mount`）の頼みを受けて開く。A・S は keeper shell（実行基盤の端末「keeper」）から鍵を取り出す
//! - Keeper にログインしていなければマウントせず、画面に「Keeper にログインしてください」と keeper shell の画面を出す。
//!   人間がそこで SSO のログインをすると、続けてマウントする（10 分待って来なければやめる）
//! - 最後に使ってから決めた時間がたてば外す（このアカウントの Agent が作業中なら外さない。使っているプロセスがあれば示す）
//! - 画面のロック・スリープ・ccc2 の終了で keeper shell を終え、外せるものは外す
//! - keeper shell の画面（鍵が出る）は、ログ・会話の記録・ファイルに写さない（画面に出すのはログインを待つ間だけ）

use super::*;
use crate::account_ws::keeper::{self, KeeperSource, Prompt, Term};
use crate::account_ws::key::{KeyError, KmsSource};
use crate::account_ws::{
    Closed, Idle, KeySourceConfig, Kind, OpenError, Opened, Ws, describe_users, session_watch,
};

/// ログインを待つ上限。
const LOGIN_WAIT: Duration = Duration::from_secs(600);
/// 自動で外すかを確かめる間隔。
const IDLE_EVERY: Duration = Duration::from_secs(30);

/// 画面に出す workspace の状態。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WsView {
    pub encrypted: bool,
    pub mounted: bool,
    /// Keeper のログインを待っている（keeper shell の画面を出す）
    pub need_login: bool,
    pub path: String,
}

#[derive(Default)]
pub(super) struct WsWatch {
    last_check: Option<Instant>,
    /// 開くのを頼まれている（いつから）
    pending: Option<Instant>,
    /// 見たロック・スリープの番号
    epoch: Option<(u64, u64)>,
    /// 自動で外した後で、Agent が作業を始めたら keeper shell から鍵を取り出してマウントし直してよい
    remount: bool,
    /// 前の回の ccc2 が残した keeper shell を片付けたか
    leftover_done: bool,
    last_busy_log: Option<Instant>,
}

/// 実行基盤の端末を keeper shell の口にする。
struct RtTerm<'a>(&'a Client);

impl Term for RtTerm<'_> {
    fn type_line(&mut self, line: &str) -> Result<(), String> {
        self.0
            .send(keeper::TERMINAL, line)
            .map(|_| ())
            .map_err(|e| format!("keeper shell に打ち込めません: {e}"))
    }
    fn screen(&mut self) -> Result<String, String> {
        self.0
            .read(keeper::TERMINAL, 0)
            .map_err(|e| format!("keeper shell の画面を読めません: {e}"))
    }
}

impl Orchestrator {
    pub(super) fn watch_workspace(&mut self) {
        self.end_leftover_keeper();
        let Some(ws) = Ws::for_account(&self.account, &self.paths) else {
            self.shared().workspace = None;
            return;
        };
        session_watch::start();
        let now = session_watch::counts();
        let before = self.ws.epoch.replace(now).unwrap_or(now);
        for ev in session_watch::events_between(before, now) {
            if !session_watch::ends_keeper(ev, ws.settings.on_lock) {
                continue;
            }
            let why = ev.label();
            self.end_keeper(why);
            self.ws.remount = false;
            if self.ws.pending.take().is_some() {
                ws.set_need_login(false);
                ws.record("mount", false, format!("{why}のため、マウントをやめました"));
            }
            self.close_for(&ws, why);
            self.ws.last_check = None;
            break;
        }
        // 人間が外した（ccc2 workspace umount）なら、自動ではマウントし直さない
        if self.ws.remount && ws.load_state().last.is_some_and(|o| o.op != "auto-umount") {
            self.ws.remount = false;
        }
        if self.ws.remount && self.ws.pending.is_none() && self.workspace_busy() {
            self.ws.remount = false;
            self.remount(&ws);
        }
        if ws.take_request() && self.ws.pending.is_none() {
            self.ws.pending = Some(Instant::now());
            self.log("workspace のマウントを頼まれました");
        }
        if let Some(t) = self.ws.pending {
            if t.elapsed() > LOGIN_WAIT {
                self.ws.pending = None;
                ws.set_need_login(false);
                let m = "Keeper のログインを 10 分待ちましたが、ログインされなかったためマウントをやめました";
                ws.record("mount", false, m);
                self.log(m);
                self.end_keeper("ログインを待つのをやめた");
            } else {
                self.try_open(&ws);
            }
            self.ws.last_check = None;
        }
        if due(&mut self.ws.last_check, IDLE_EVERY) {
            let busy = self.workspace_busy();
            match ws.check_idle(crate::account_ws::now_ms(), busy) {
                Idle::Unmounted => {
                    let m = format!(
                        "最後に使ってから {} 分たったので、workspace を外しました",
                        ws.settings.auto_unmount_min
                    );
                    ws.record("auto-umount", true, m.clone());
                    self.log(m);
                    self.ws.remount = true;
                }
                Idle::Busy(u) => {
                    if due(&mut self.ws.last_busy_log, Duration::from_secs(600)) {
                        self.log(format!(
                            "workspace を自動で外す時間ですが、使っているプロセスがあるため外しません: {}",
                            describe_users(&u)
                        ));
                    }
                }
                Idle::Failed(e) => {
                    if due(&mut self.ws.last_busy_log, Duration::from_secs(600)) {
                        self.log(format!("workspace を自動で外せません: {e}"));
                    }
                }
                Idle::Nothing | Idle::NotYet(_) => {}
            }
            self.update_ws_view(&ws);
        }
    }

    /// 画面に出していた keeper shell の画面を捨て、ログイン待ちの表示（読み直しの頼み）を止める。
    fn hide_keeper_screen(&self) {
        let mut s = self.shared();
        if let Some(w) = s.workspace.as_mut() {
            w.need_login = false;
        }
        if let Some(a) = s.agents.get_mut(keeper::TERMINAL) {
            if let Some(t) = a.screen.take() {
                crate::account_ws::key::wipe_string(t);
            }
            if let Some(t) = a.styled.take() {
                crate::account_ws::key::wipe_string(t);
            }
        }
    }

    /// 画面のボタン: マウントをやめ、keeper shell を終える。
    pub(super) fn cancel_workspace_mount(&mut self) {
        let Some(ws) = Ws::for_account(&self.account, &self.paths) else {
            return;
        };
        if self.ws.pending.take().is_some() {
            ws.set_need_login(false);
            ws.record("mount", false, "人間がマウントをやめました");
        }
        self.hide_keeper_screen();
        self.end_keeper("人間がマウントをやめた");
        self.update_ws_view(&ws);
    }

    fn update_ws_view(&self, ws: &Ws) {
        let v = WsView {
            encrypted: ws.kind == Kind::Encrypted,
            mounted: ws.is_mounted().unwrap_or(false),
            need_login: self.ws.pending.is_some() && ws.load_state().need_login,
            path: ws.mount_point().display().to_string(),
        };
        self.shared().workspace = Some(v);
    }

    /// このアカウントの Epic Agent・Main session が作業中か（作業中は自動で外さない）。
    fn workspace_busy(&self) -> bool {
        let held = self.board.held_agents().unwrap_or_default();
        let s = self.shared();
        !crate::keep_awake::busy_agents(&s.agents, &held, |_| true).is_empty()
            || s.agents.get(launch::MAIN).is_some_and(|a| {
                a.live && a.status.as_ref().is_some_and(|st| st.state == "working")
            })
    }

    fn try_open(&mut self, ws: &Ws) {
        let r = match (&ws.kind, &ws.settings.key_source) {
            (Kind::Plain, _) => ws.open(None),
            (Kind::Encrypted, KeySourceConfig::Kms { .. }) => ws.open(Some(&mut KmsSource)),
            (Kind::Encrypted, KeySourceConfig::Keeper { .. })
                if ws.is_mounted().unwrap_or(false) =>
            {
                ws.open(None)
            }
            (Kind::Encrypted, KeySourceConfig::Keeper { command, .. }) => {
                let Some(c) = self.connect() else {
                    return;
                };
                if !self.agent(keeper::TERMINAL).is_some_and(|a| a.live) {
                    let cmd = command.clone();
                    if let Err(e) = self.start_keeper(&c, cmd.as_deref()) {
                        self.ws.pending = None;
                        ws.set_need_login(false);
                        ws.record("mount", false, e.clone());
                        self.log(e);
                        return;
                    }
                    self.wait_login(ws);
                    return;
                }
                let mut src = KeeperSource::new(RtTerm(&c));
                match src.prompt() {
                    Ok(Prompt::Ready(_)) => {}
                    _ => {
                        self.wait_login(ws);
                        return;
                    }
                }
                // 鍵が画面に出る前に、画面の読み直し（ログインを待つ間の表示）を止め、読んだ画面を捨てる
                self.hide_keeper_screen();
                let r = ws.open(Some(&mut src));
                self.hide_keeper_screen();
                r
            }
        };
        match r {
            Ok(o) => {
                self.ws.pending = None;
                ws.set_need_login(false);
                let m = match o {
                    Opened::Created => "workspace を作ってマウントしました",
                    Opened::Mounted => "workspace をマウントしました",
                    Opened::Already => "workspace はマウントしています",
                };
                ws.record("mount", true, m);
                self.log(m);
            }
            Err(OpenError::Key(KeyError::NeedLogin | KeyError::NotYet)) => self.wait_login(ws),
            Err(e) => {
                self.ws.pending = None;
                ws.set_need_login(false);
                let m = format!("workspace をマウントできません: {e}");
                ws.record("mount", false, m.clone());
                self.log(m);
            }
        }
        self.update_ws_view(ws);
    }

    /// 自動で外した後、このアカウントの Agent が作業を始めたので、keeper shell から鍵を取り出してマウントし直す。
    /// keeper shell が無い・ログインしていない・セッションが切れていれば、人間にログインを頼まずにやめる（記録に出す）。
    fn remount(&mut self, ws: &Ws) {
        if ws.kind != Kind::Encrypted
            || !matches!(ws.settings.key_source, KeySourceConfig::Keeper { .. })
            || ws.is_mounted().unwrap_or(true)
        {
            return;
        }
        let skip = |o: &Self, why: &str| {
            o.log(format!(
                "Agent が作業を始めましたが、{why}ため、workspace を自動ではマウントし直しません（ccc2 workspace mount で開けます）"
            ))
        };
        if !self.agent(keeper::TERMINAL).is_some_and(|a| a.live) {
            return skip(self, "keeper shell が動いていない");
        }
        let Some(c) = self.connect() else {
            return;
        };
        let mut src = KeeperSource::new(RtTerm(&c));
        if !matches!(src.prompt(), Ok(Prompt::Ready(_))) {
            return skip(self, "Keeper にログインしていない");
        }
        self.hide_keeper_screen();
        let r = ws.open(Some(&mut src));
        self.hide_keeper_screen();
        match r {
            Ok(_) => {
                let m = "Agent が作業を始めたので、workspace をマウントし直しました";
                ws.record("mount", true, m);
                self.log(m);
            }
            Err(OpenError::Key(KeyError::NeedLogin | KeyError::NotYet)) => {
                skip(self, "Keeper のセッションが切れている")
            }
            Err(e) => {
                let m = format!("workspace を自動でマウントし直せません: {e}");
                ws.record("mount", false, m.clone());
                self.log(m);
            }
        }
        self.update_ws_view(ws);
    }

    fn wait_login(&mut self, ws: &Ws) {
        if !ws.load_state().need_login {
            ws.set_need_login(true);
            self.log(
                "Keeper にログインしてください（workspace のマウントを待っています。画面の Keeper の欄で SSO のログインをすると、続けてマウントします）",
            );
        }
        self.update_ws_view(ws);
    }

    /// keeper shell を実行基盤の端末で起こす（sandbox の外。Keeper の設定を読むため）。
    fn start_keeper(&mut self, c: &Client, command: Option<&str>) -> Result<(), String> {
        let path = launch::agent_path(&self.account, &self.paths);
        let bin = match command {
            Some(p) => std::path::PathBuf::from(p),
            None => ccc2_rt::which_in("keeper", std::ffi::OsStr::new(&path)).ok_or(
                "Keeper Commander（keeper）が見つかりません。入れるか、config.json の workspace.key_source.command に場所を書いてください",
            )?,
        };
        let dir = self.paths.main_dir();
        let _ = ccc2_perm::create_dir_all(&dir);
        let mut req = ccc2_rt::RunRequest {
            argv: vec![bin.display().to_string(), "shell".into()],
            name: Some(keeper::TERMINAL.into()),
            cwd: Some(dir.display().to_string()),
            no_parent: true,
            no_notify: true,
            size: Some(ccc2_rt::Size {
                cols: 200,
                rows: 30,
            }),
            ..Default::default()
        };
        req.env.insert("PATH".into(), path);
        let _ = c.rm(keeper::TERMINAL);
        let info = c
            .run(&req)
            .map_err(|e| format!("keeper shell を起動できません: {e}"))?;
        self.names
            .insert(info.address.clone(), keeper::TERMINAL.into());
        {
            let mut s = self.shared();
            let a = s.agents.entry(keeper::TERMINAL.into()).or_default();
            apply_info(a, &info);
            a.screen = None;
            a.styled = None;
        }
        self.log("keeper shell を起動しました");
        Ok(())
    }

    /// keeper shell を終える（ロック・スリープ・終了・ログインをやめたとき）。
    pub(super) fn end_keeper(&mut self, why: &str) {
        if !self.agent(keeper::TERMINAL).is_some_and(|a| a.live) {
            return;
        }
        if let Some(c) = self.connect() {
            let _ = c.kill(keeper::TERMINAL);
            let _ = c.rm(keeper::TERMINAL);
        }
        {
            let mut s = self.shared();
            if let Some(a) = s.agents.get_mut(keeper::TERMINAL) {
                a.live = false;
                a.screen = None;
                a.styled = None;
            }
        }
        self.log(format!("{why}のため、keeper shell を終えました"));
    }

    /// 前の回の ccc2 が残した keeper shell（落ちたときなど）を、つながった最初の回に終える。
    fn end_leftover_keeper(&mut self) {
        if self.ws.leftover_done {
            return;
        }
        let Some(c) = self.client.clone() else {
            return;
        };
        self.ws.leftover_done = true;
        if c.get(keeper::TERMINAL).is_ok_and(|t| t.is_live()) {
            let _ = c.kill(keeper::TERMINAL);
            self.log("前の回の keeper shell が残っていたので終えました");
        }
        let _ = c.rm(keeper::TERMINAL);
    }

    /// ロック・スリープ・終了のときに外す（使っているプロセスがあれば外さない）。
    fn close_for(&self, ws: &Ws, why: &str) {
        match ws.close(false) {
            Ok(Closed::Unmounted) => {
                let m = format!("{why}のため、workspace を外しました");
                ws.record("umount", true, m.clone());
                self.log(m);
            }
            Ok(Closed::Busy(u)) => self.log(format!(
                "{why}ですが、workspace を使っているプロセスがあるため外しません: {}",
                describe_users(&u)
            )),
            Ok(Closed::NotMounted | Closed::Plain) => {}
            Err(e) => self.log(format!("{why}のときに workspace を外せません: {e}")),
        }
    }

    /// オーケストレーターを終えるとき（ccc2 の終了・アカウントの画面を閉じたとき）。
    pub(super) fn shutdown_workspace(&mut self) {
        self.end_keeper("ccc2 の終了");
        if let Some(ws) = Ws::for_account(&self.account, &self.paths) {
            if self.ws.pending.take().is_some() {
                ws.set_need_login(false);
            }
            self.close_for(&ws, "ccc2 の終了");
        }
    }
}
