//! 画面の読み直し（画面に出すためのもの）を、オーケストレーターとは別のスレッド・別の接続で行う。
//!
//! 履歴の長い画面は読むのに数秒かかることがある。オーケストレーターで読むと、
//! 読み直しの依頼（1 秒ごと）が処理より速く溜まり、送信待ちの配達などの定期処理が回らなくなる。
//! 同じエージェントへの依頼は、まだ読んでいなければ 1 つにまとめる。

use crate::orchestrator::SharedRef;
use ccc2_rt::Client;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

/// 画面と一緒に読む履歴の行数。
const HISTORY_LINES: u32 = 300;

#[derive(Default)]
struct Queue {
    /// 読む順（同じ名前は 1 つだけ）
    pending: Vec<String>,
    stop: bool,
}

pub struct ScreenReader {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl ScreenReader {
    pub fn spawn(socket: PathBuf, shared: SharedRef, account: &str) -> Self {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let q = queue.clone();
        let _ = std::thread::Builder::new()
            .name(format!("ccc2-screens-{account}"))
            .spawn(move || run(&q, &socket, &shared));
        ScreenReader { queue }
    }

    /// 読み直しを頼む（すぐ戻る）。
    pub fn request(&self, agent: &str) {
        request(&self.queue, agent);
    }

    /// 別のスレッドから読み直しを頼むための持ち手（持ち手を捨ててもスレッドは止まらない）。
    pub fn requests(&self) -> ScreenRequests {
        ScreenRequests(self.queue.clone())
    }
}

/// 読み直しの依頼だけができる持ち手（人間の打鍵を送るスレッドが、送った直後に頼む）。
#[derive(Clone)]
pub struct ScreenRequests(Arc<(Mutex<Queue>, Condvar)>);

impl ScreenRequests {
    pub fn request(&self, agent: &str) {
        request(&self.0, agent);
    }
}

fn request(queue: &(Mutex<Queue>, Condvar), agent: &str) {
    let (m, cv) = queue;
    let mut q = m.lock().unwrap();
    if !q.pending.iter().any(|a| a == agent) {
        q.pending.push(agent.to_string());
    }
    cv.notify_one();
}

impl Drop for ScreenReader {
    fn drop(&mut self) {
        let (m, cv) = &*self.queue;
        m.lock().unwrap().stop = true;
        cv.notify_one();
    }
}

/// 読む履歴の行数。古い実行基盤が画面いっぱいの claude を上へ送って読んだ（`stitched`）エージェントは、
/// 以後は画面だけを読む（送るたびに画面が上下に動いてちらつき、人間の打鍵も止められるため）。
fn lines_for(agent: &str, screen_only: &HashSet<String>) -> u32 {
    if screen_only.contains(agent) {
        0
    } else {
        HISTORY_LINES
    }
}

fn run(queue: &(Mutex<Queue>, Condvar), socket: &Path, shared: &SharedRef) {
    let mut client: Option<Client> = None;
    let mut screen_only: HashSet<String> = HashSet::new();
    loop {
        let agent = {
            let (m, cv) = queue;
            let mut q = m.lock().unwrap();
            loop {
                if q.stop {
                    return;
                }
                if !q.pending.is_empty() {
                    break q.pending.remove(0);
                }
                q = cv.wait(q).unwrap();
            }
        };
        if client.is_none() {
            // つながらなければこの依頼は捨てる（画面は 1 秒ごとに頼み直す）
            client = Client::connect(socket).ok();
            // つなぎ直した先は新しい実行基盤かもしれない（`stitch: false` を知っていれば送らずに読める）
            screen_only.clear();
        }
        let Some(c) = &client else { continue };
        match c.read_screen(&agent, lines_for(&agent, &screen_only)) {
            Ok(r) => {
                if r.stitched {
                    screen_only.insert(agent.clone());
                }
                let mut s = shared.lock().unwrap();
                let a = s.agents.entry(agent).or_default();
                a.screen = Some(r.text);
                a.cursor = r.cursor;
                a.styled = r.styled;
                a.screen_at = Some(Instant::now());
            }
            Err(e) if e.kind == "io" => client = None, // 次の依頼でつなぎ直す
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_agent_is_read_once() {
        // スレッドを起こさずに、溜まり方だけ確かめる
        let r = ScreenReader {
            queue: Arc::default(),
        };
        for a in ["main", "epic-1", "main", "epic-1", "main"] {
            r.request(a);
        }
        assert_eq!(r.queue.0.lock().unwrap().pending, ["main", "epic-1"]);
    }

    #[test]
    fn a_stitched_agent_is_read_screen_only() {
        let mut only = HashSet::new();
        assert_eq!(lines_for("main", &only), HISTORY_LINES);
        only.insert("main".to_string());
        assert_eq!(lines_for("main", &only), 0);
        assert_eq!(lines_for("epic-1", &only), HISTORY_LINES);
    }
}
