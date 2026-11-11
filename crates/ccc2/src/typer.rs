//! 人間の打鍵（TUI の画面の直接操作）を、実行基盤へ送る専用のスレッド。
//!
//! - オーケストレーターのスレッドは送信待ちの配達などで止まることがあるので、打鍵はそこを通さない
//!   （打鍵が詰まると、端末を操作している感覚にならない）。別の接続で `terminal.type` を呼ぶ
//! - 実行基盤は人間の入力として扱う: すぐ届き、エージェントへの送信（貼り付けと Enter）の最中だけ待たされ、
//!   送っていない下書きがある間は、送信待ちの配達のほうが待つ（`send_unless_typing`）
//! - 溜まった打鍵は、同じ宛先が続く分を 1 回にまとめて順に送る。送った直後に画面の読み直しを頼む

use crate::orchestrator::SharedRef;
use crate::screen_reader::ScreenRequests;
use ccc2_rt::{Client, Typed};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct Queue {
    /// 送る順（宛先と、打ったもの）
    pending: Vec<(String, Typed)>,
    stop: bool,
}

/// 打鍵を頼む持ち手（GUI が持つ。複製してよい）。
#[derive(Clone)]
pub struct Typer {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl std::fmt::Debug for Typer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typer")
    }
}

/// スレッドを止める持ち手（オーケストレーターが持ち、捨てると止まる）。
pub struct TyperGuard(Arc<(Mutex<Queue>, Condvar)>);

impl Drop for TyperGuard {
    fn drop(&mut self) {
        let (m, cv) = &*self.0;
        m.lock().unwrap().stop = true;
        cv.notify_one();
    }
}

impl Typer {
    pub fn spawn(
        socket: PathBuf,
        shared: SharedRef,
        screens: ScreenRequests,
        account: &str,
    ) -> (Typer, TyperGuard) {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let q = queue.clone();
        let _ = std::thread::Builder::new()
            .name(format!("ccc2-typer-{account}"))
            .spawn(move || run(&q, &socket, &shared, &screens));
        (
            Typer {
                queue: queue.clone(),
            },
            TyperGuard(queue),
        )
    }

    /// 打ったものを送る（すぐ戻る）。
    pub fn send(&self, agent: &str, input: Vec<Typed>) {
        let (m, cv) = &*self.queue;
        let mut q = m.lock().unwrap();
        q.pending
            .extend(input.into_iter().map(|t| (agent.to_string(), t)));
        cv.notify_one();
    }
}

/// 溜まった打鍵を、宛先が続く分ごとにまとめる（順は変えない）。
fn batches(pending: Vec<(String, Typed)>) -> Vec<(String, Vec<Typed>)> {
    let mut out: Vec<(String, Vec<Typed>)> = vec![];
    for (agent, t) in pending {
        match out.last_mut() {
            Some((a, items)) if *a == agent => items.push(t),
            _ => out.push((agent, vec![t])),
        }
    }
    out
}

fn run(
    queue: &(Mutex<Queue>, Condvar),
    socket: &Path,
    shared: &SharedRef,
    screens: &ScreenRequests,
) {
    let mut client: Option<Client> = None;
    let mut last_error: Option<String> = None;
    loop {
        let pending = {
            let (m, cv) = queue;
            let mut q = m.lock().unwrap();
            loop {
                if q.stop {
                    return;
                }
                if !q.pending.is_empty() {
                    break std::mem::take(&mut q.pending);
                }
                q = cv.wait(q).unwrap();
            }
        };
        for (agent, items) in batches(pending) {
            if client.is_none() {
                client = Client::connect(socket).ok();
            }
            let Some(c) = &client else {
                report(
                    shared,
                    &mut last_error,
                    format!("{agent}: 実行基盤につながらないため、打ったキーを捨てました"),
                );
                continue;
            };
            match c.type_input(&agent, &items) {
                Ok(_) => last_error = None,
                Err(e) => {
                    if e.kind == "io" {
                        client = None;
                    }
                    report(
                        shared,
                        &mut last_error,
                        format!("{agent}: 打ったキーを送れません: {e}"),
                    );
                }
            }
            screens.request(&agent);
        }
    }
}

/// 送れなかったことを ccc2 の記録に残す（同じ理由が続くときは 1 回だけ）。
fn report(shared: &SharedRef, last: &mut Option<String>, msg: String) {
    if last.as_deref() != Some(msg.as_str()) {
        shared.lock().unwrap().log(msg.clone());
        *last = Some(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_input_to_the_same_agent_goes_together_in_order() {
        let k = |s: &str| Typed::Key(s.into());
        let t = |s: &str| Typed::Text(s.into());
        let got = batches(vec![
            ("main".into(), t("a")),
            ("main".into(), k("enter")),
            ("epic-1".into(), k("up")),
            ("main".into(), t("b")),
        ]);
        assert_eq!(
            got,
            [
                ("main".to_string(), vec![t("a"), k("enter")]),
                ("epic-1".to_string(), vec![k("up")]),
                ("main".to_string(), vec![t("b")]),
            ]
        );
    }
}
