//! 画面のボタンで選んだ答えを、確かめながら claude の端末に送る（オーケストレーターとは別のスレッド）。
//!
//! 手順（`prompt::Step`）を 1 つずつ送る。どの手順の前にも、claude が同じ確認で止まったまま
//! （状態の報告が blocked で、msg が変わっていない）かを確かめ、画面の確かめが外れたらそこで止める。
//! 止めたときは理由を共有状態に残し、画面は「ターミナルで答えてください」を出す。

use crate::orchestrator::SharedRef;
use crate::prompt::{self, Step};
use ccc2_rt::Client;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// 画面の確かめを待つ長さ。
const EXPECT_WAIT: Duration = Duration::from_secs(5);
/// キーを押した後、画面が描き変わるのを待つ長さ。
const SETTLE: Duration = Duration::from_millis(300);

/// 送る答え 1 つ。
#[derive(Debug, Clone)]
pub struct Job {
    pub agent: String,
    /// ボタンを出したときの状態の報告の msg（これが変わったら送らない）
    pub msg: String,
    pub steps: Vec<Step>,
}

/// 答えを送っている・送れなかったこと（エージェントごと。画面に出す）。
#[derive(Debug, Clone, PartialEq)]
pub struct AnswerState {
    pub msg: String,
    /// 送っている途中
    pub sending: bool,
    /// 送れなかった理由
    pub error: Option<String>,
}

/// 別のスレッドで送る。
pub fn spawn(socket: PathBuf, shared: SharedRef, job: Job) {
    let set = {
        let shared = shared.clone();
        let (agent, msg) = (job.agent.clone(), job.msg.clone());
        move |sending: bool, error: Option<String>| {
            shared.lock().unwrap().answers.insert(
                agent.clone(),
                AnswerState {
                    msg: msg.clone(),
                    sending,
                    error,
                },
            );
        }
    };
    set(true, None);
    let _ = std::thread::Builder::new()
        .name(format!("answer-{}", job.agent))
        .spawn(move || {
            let r = Client::connect(&socket)
                .map_err(|e| format!("実行基盤につながりません: {e}"))
                .and_then(|c| run(&c, &job));
            match r {
                Ok(()) => set(false, None),
                Err(e) => {
                    shared
                        .lock()
                        .unwrap()
                        .log(format!("{}: 答えを送るのを止めました: {e}", job.agent));
                    set(false, Some(e));
                }
            }
        });
}

fn run(c: &Client, job: &Job) -> Result<(), String> {
    let agent = job.agent.as_str();
    for step in &job.steps {
        still_asking(c, job)?;
        match step {
            Step::Keys(keys) => {
                let k: Vec<&str> = keys.iter().map(String::as_str).collect();
                c.keys(agent, &k).map_err(|e| format!("キーを送れません: {e}"))?;
                std::thread::sleep(SETTLE);
            }
            Step::Paste(text) => {
                c.send_force(agent, text)
                    .map_err(|e| format!("文字を送れません: {e}"))?;
                std::thread::sleep(SETTLE);
            }
            Step::Expect(want) => {
                expect(c, agent, |s| prompt::contains(s, want))
                    .map_err(|_| format!("画面が想定と違います（{want} が出ません）"))?;
            }
            Step::CheckOn(text) => {
                let screen = read(c, agent)?;
                match prompt::other_checked(&screen, text) {
                    Some(true) => {}
                    Some(false) => {
                        c.keys(agent, &["enter"])
                            .map_err(|e| format!("キーを送れません: {e}"))?;
                        expect(c, agent, |s| prompt::other_checked(s, text) == Some(true))
                            .map_err(|_| "自由入力にチェックが入りません".to_string())?;
                    }
                    None => return Err("自由入力の行が見つかりません".into()),
                }
            }
        }
    }
    // 確認が閉じた（blocked でなくなった・別の確認になった）ことを確かめる
    let start = Instant::now();
    while start.elapsed() < EXPECT_WAIT {
        if still_asking(c, job).is_err() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("送りましたが、確認が閉じません".into())
}

/// claude がまだ同じ確認で止まっているか。
fn still_asking(c: &Client, job: &Job) -> Result<(), String> {
    let t = c
        .get(&job.agent)
        .map_err(|e| format!("状態を読めません: {e}"))?;
    match t.status {
        Some(s) if s.state == "blocked" && s.msg.as_deref().unwrap_or("") == job.msg => Ok(()),
        _ => Err("claude の状態が変わりました（ターミナルで答えたなど）".into()),
    }
}

fn read(c: &Client, agent: &str) -> Result<String, String> {
    c.read(agent, 0)
        .map_err(|e| format!("画面を読めません: {e}"))
}

fn expect(c: &Client, agent: &str, ok: impl Fn(&str) -> bool) -> Result<(), ()> {
    let start = Instant::now();
    while start.elapsed() < EXPECT_WAIT {
        if read(c, agent).is_ok_and(|s| ok(&s)) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(())
}
