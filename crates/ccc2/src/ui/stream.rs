//! API の中継が配る「書いている途中の返答」を受け取る（specs/ccc2/chat.md 3 章）。
//!
//! エージェントごとに受け取りのスレッドを 1 つ立て、中継の socket（`streams/<名前>.sock`）につなぐ。
//! つながらない・切れたときは少し待ってつなぎ直す（claude を起こし直すと socket も作り直されるため）。

use ccc2_relay::{Event, ToolDetail};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 書いている途中の返答 1 つ。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub model: String,
    pub text: String,
    pub thinking: String,
    pub tools: Vec<String>,
}

/// エージェント 1 つ分の、受け取った状態。
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// 中継につながっているか
    pub connected: bool,
    /// 書いている途中の返答（番号順）
    pub active: BTreeMap<u64, Live>,
    /// 書き終わったが、まだ会話の履歴に取り込まれていないかもしれない返答（終わった時刻と文章）
    pub done: Option<(Instant, String)>,
    /// 最近の道具の呼び出しの中身（古い順。人間への確認の中身を知るため）
    pub tool_uses: VecDeque<ToolUse>,
}

/// 道具の呼び出し 1 つの中身。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub tool_id: String,
    pub name: String,
    pub detail: ToolDetail,
    pub at: Instant,
}

/// 覚えておく道具の呼び出しの数。
const KEEP_TOOL_USES: usize = 16;

impl Preview {
    fn apply(&mut self, e: Event) {
        match e {
            Event::Start { id, model } => {
                self.active.entry(id).or_default().model = model;
            }
            Event::Text { id, text } => self.active.entry(id).or_default().text.push_str(&text),
            Event::Thinking { id, text } => {
                self.active.entry(id).or_default().thinking.push_str(&text)
            }
            Event::Tool { id, name } => self.active.entry(id).or_default().tools.push(name),
            Event::ToolUse {
                tool_id,
                name,
                detail,
                ..
            } => {
                // つなぎ直したときに同じものがもう一度届く
                if self.tool_uses.iter().any(|t| t.tool_id == tool_id) {
                    return;
                }
                if self.tool_uses.len() >= KEEP_TOOL_USES {
                    self.tool_uses.pop_front();
                }
                self.tool_uses.push_back(ToolUse {
                    tool_id,
                    name,
                    detail,
                    at: Instant::now(),
                });
            }
            Event::Stop { id } => {
                if let Some(l) = self.active.remove(&id)
                    && !l.text.trim().is_empty()
                {
                    self.done = Some((Instant::now(), l.text));
                }
            }
        }
    }

    /// 画面に出す、書いている途中のもの（文章・考え中・道具のどれかがあるもの）。
    pub fn shown(&self) -> Vec<&Live> {
        self.active
            .values()
            .filter(|l| !l.text.is_empty() || !l.thinking.is_empty() || !l.tools.is_empty())
            .collect()
    }
}

pub struct Streams {
    dir: PathBuf,
    state: Arc<Mutex<HashMap<String, Preview>>>,
    started: HashSet<String>,
}

impl Streams {
    /// `account_dir` はアカウントの保存場所。
    pub fn new(account_dir: PathBuf) -> Streams {
        Streams {
            dir: account_dir,
            state: Arc::default(),
            started: HashSet::new(),
        }
    }

    /// エージェントの受け取りを始める（2 回目以降は何もしない）。
    pub fn ensure(&mut self, agent: &str) {
        if !self.started.insert(agent.to_string()) {
            return;
        }
        let path = ccc2_relay::socket_path(&self.dir, agent);
        let state = self.state.clone();
        let agent = agent.to_string();
        let _ = std::thread::Builder::new()
            .name(format!("stream-{agent}"))
            .spawn(move || {
                loop {
                    if let Ok(s) = std::os::unix::net::UnixStream::connect(&path) {
                        state
                            .lock()
                            .unwrap()
                            .entry(agent.clone())
                            .or_default()
                            .connected = true;
                        for line in BufReader::new(s).lines() {
                            let Ok(line) = line else { break };
                            if let Ok(e) = serde_json::from_str::<Event>(&line) {
                                state
                                    .lock()
                                    .unwrap()
                                    .entry(agent.clone())
                                    .or_default()
                                    .apply(e);
                            }
                        }
                        let mut st = state.lock().unwrap();
                        let p = st.entry(agent.clone()).or_default();
                        p.connected = false;
                        p.active.clear();
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            });
    }

    /// 画面確認用: 道具の呼び出しの中身を受け取ったことにする（`prompt-demo`）。
    pub fn inject(&mut self, agent: &str, e: Event) {
        self.started.insert(agent.to_string());
        self.state
            .lock()
            .unwrap()
            .entry(agent.to_string())
            .or_default()
            .apply(e);
    }

    pub fn get(&self, agent: &str) -> Preview {
        self.state
            .lock()
            .unwrap()
            .get(agent)
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_keeps_the_finished_text_until_the_history_catches_up() {
        let mut p = Preview::default();
        p.apply(Event::Start {
            id: 1,
            model: "m".into(),
        });
        assert!(p.shown().is_empty(), "まだ何も書いていない");
        p.apply(Event::Thinking {
            id: 1,
            text: "考え".into(),
        });
        p.apply(Event::Text {
            id: 1,
            text: "こん".into(),
        });
        p.apply(Event::Text {
            id: 1,
            text: "にちは".into(),
        });
        assert_eq!(p.shown()[0].text, "こんにちは");
        p.apply(Event::Tool {
            id: 2,
            name: "Bash".into(),
        });
        p.apply(Event::Stop { id: 1 });
        assert_eq!(p.done.as_ref().unwrap().1, "こんにちは");
        assert_eq!(p.shown().len(), 1);
        assert_eq!(p.shown()[0].tools, vec!["Bash"]);
        p.apply(Event::Stop { id: 2 });
        assert!(p.shown().is_empty());
        assert_eq!(
            p.done.as_ref().unwrap().1,
            "こんにちは",
            "文章の無い返答では変えない"
        );
    }

    #[test]
    fn reads_from_the_relay_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = ccc2_relay::socket_path(dir.path(), "main");
        ccc2_relay::hub::prepare_socket_path(&path).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let mut s = Streams::new(dir.path().to_path_buf());
        s.ensure("main");
        let (mut conn, _) = listener.accept().unwrap();
        use std::io::Write;
        writeln!(conn, r#"{{"type":"start","id":1,"model":"m"}}"#).unwrap();
        writeln!(conn, r#"{{"type":"text","id":1,"text":"やあ"}}"#).unwrap();
        conn.flush().unwrap();
        let t = Instant::now();
        while s.get("main").shown().is_empty() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let p = s.get("main");
        assert!(p.connected);
        assert_eq!(p.shown()[0].text, "やあ");
        drop(conn);
        let t = Instant::now();
        while s.get("main").connected && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!s.get("main").connected, "切れたら途中のものは消す");
        assert!(s.get("main").shown().is_empty());
    }
}
