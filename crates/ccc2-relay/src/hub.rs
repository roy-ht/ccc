//! 応答から読み取った文章を、ccc2 の画面へ配る（所有者だけが使える unix socket・1 行 1 イベントの JSON）。
//!
//! - あとからつないだ画面にも、書いている途中の応答をまとめて送る
//! - ファイルには書かない（会話の中身なので、socket で渡すだけにする）
//!
//! イベント:
//! `{"type":"start","id":1,"model":"…"}` / `{"type":"text","id":1,"text":"…"}` /
//! `{"type":"thinking","id":1,"text":"…"}` / `{"type":"tool","id":1,"name":"…"}` / `{"type":"stop","id":1}` /
//! `{"type":"tool_use","id":1,"tool_id":"toolu_…","name":"Bash","detail":{"kind":"target",…}}`
//!
//! 道具の呼び出しの中身（`tool_use`）は、応答が終わった後に人間への確認として出ることがあるので、
//! 応答の終わりでは消さず、最近のものをいくつか覚えておいて、あとからつないだ画面にも送る。

use crate::proxy::Sink;
use crate::sse::Delta;
use crate::tool::ToolDetail;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::broadcast;

/// 画面に届くイベント。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Start {
        id: u64,
        model: String,
    },
    Text {
        id: u64,
        text: String,
    },
    Thinking {
        id: u64,
        text: String,
    },
    Tool {
        id: u64,
        name: String,
    },
    ToolUse {
        id: u64,
        tool_id: String,
        name: String,
        detail: ToolDetail,
    },
    Stop {
        id: u64,
    },
}

/// あとからつないだ画面に送る、最近の道具の呼び出しの数。
const RECENT_TOOLS: usize = 16;

#[derive(Default)]
struct Active {
    model: String,
    text: String,
    thinking: String,
    tools: Vec<String>,
}

pub struct Hub {
    tx: broadcast::Sender<Event>,
    active: Mutex<BTreeMap<u64, Active>>,
    recent: Mutex<VecDeque<Event>>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub {
            tx: broadcast::channel(4096).0,
            active: Mutex::new(BTreeMap::new()),
            recent: Mutex::new(VecDeque::new()),
        }
    }
}

impl Hub {
    /// 書いている途中の応答を、つないだばかりの画面に送るためのイベント列。
    fn snapshot(&self) -> Vec<Event> {
        let mut out: Vec<Event> = self.recent.lock().unwrap().iter().cloned().collect();
        let a = self.active.lock().unwrap();
        for (id, s) in a.iter() {
            out.push(Event::Start {
                id: *id,
                model: s.model.clone(),
            });
            if !s.thinking.is_empty() {
                out.push(Event::Thinking {
                    id: *id,
                    text: s.thinking.clone(),
                });
            }
            for t in &s.tools {
                out.push(Event::Tool {
                    id: *id,
                    name: t.clone(),
                });
            }
            if !s.text.is_empty() {
                out.push(Event::Text {
                    id: *id,
                    text: s.text.clone(),
                });
            }
        }
        out
    }

    /// socket で待ち受ける（所有者だけが読み書きできるディレクトリの中に作る）。
    pub fn listen(self: &std::sync::Arc<Self>, path: &Path) -> std::io::Result<()> {
        prepare_socket_path(path)?;
        let listener = UnixListener::bind(path)?;
        set_mode(path, 0o600)?;
        let hub = self.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                // 先に購読してから写しを取る（その間のイベントを落とさない）
                let mut rx = hub.tx.subscribe();
                let first = hub.snapshot();
                tokio::spawn(async move {
                    for e in first {
                        if write(&mut stream, &e).await.is_err() {
                            return;
                        }
                    }
                    loop {
                        match rx.recv().await {
                            Ok(e) => {
                                if write(&mut stream, &e).await.is_err() {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => return,
                        }
                    }
                });
            }
        });
        Ok(())
    }
}

async fn write(s: &mut tokio::net::UnixStream, e: &Event) -> std::io::Result<()> {
    let mut line = serde_json::to_string(e).unwrap();
    line.push('\n');
    s.write_all(line.as_bytes()).await
}

impl Sink for Hub {
    fn on_delta(&self, id: u64, d: Delta) {
        let e = {
            let mut a = self.active.lock().unwrap();
            match d {
                Delta::Start { model, .. } => {
                    a.entry(id).or_default().model = model.clone();
                    Some(Event::Start { id, model })
                }
                Delta::Text(t) => {
                    a.entry(id).or_default().text.push_str(&t);
                    Some(Event::Text { id, text: t })
                }
                Delta::Thinking(t) => {
                    a.entry(id).or_default().thinking.push_str(&t);
                    Some(Event::Thinking { id, text: t })
                }
                Delta::Tool(n) => {
                    a.entry(id).or_default().tools.push(n.clone());
                    Some(Event::Tool { id, name: n })
                }
                Delta::ToolInput {
                    tool_id,
                    name,
                    detail,
                } => {
                    let e = Event::ToolUse {
                        id,
                        tool_id,
                        name,
                        detail,
                    };
                    let mut r = self.recent.lock().unwrap();
                    if r.len() >= RECENT_TOOLS {
                        r.pop_front();
                    }
                    r.push_back(e.clone());
                    Some(e)
                }
                Delta::Output(_) => None,
                Delta::Stop => a.remove(&id).map(|_| Event::Stop { id }),
            }
        };
        if let Some(e) = e {
            let _ = self.tx.send(e);
        }
    }
}

/// socket の置き場所を用意する（親ディレクトリは所有者だけ。古い socket は消す）。
pub fn prepare_socket_path(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        set_mode(dir, 0o700)?;
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub(crate) fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// エージェントの配信 socket の場所（`<アカウントの保存場所>/streams/<エージェント名>.sock`）。
pub fn socket_path(account_dir: &Path, agent: &str) -> PathBuf {
    account_dir.join("streams").join(format!("{agent}.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn late_reader_gets_the_message_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path(), "epic-1");
        let hub = Arc::new(Hub::default());
        hub.listen(&path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        hub.on_delta(
            1,
            Delta::Start {
                model: "m".into(),
                input: 0,
                cache_read: 0,
                cache_write: 0,
                cache_write_1h: 0,
            },
        );
        hub.on_delta(1, Delta::Text("こん".into()));
        hub.on_delta(1, Delta::Text("にち".into()));
        hub.on_delta(2, Delta::Stop); // 知らない応答の終わりは送らない

        let s = tokio::net::UnixStream::connect(&path).await.unwrap();
        let mut lines = BufReader::new(s).lines();
        let mut next = async || -> Event {
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap()
        };
        assert_eq!(
            next().await,
            Event::Start {
                id: 1,
                model: "m".into()
            }
        );
        assert_eq!(
            next().await,
            Event::Text {
                id: 1,
                text: "こんにち".into()
            }
        );
        // つないだ後のものは 1 つずつ届く
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        hub.on_delta(1, Delta::Text("は".into()));
        hub.on_delta(1, Delta::Stop);
        assert_eq!(
            next().await,
            Event::Text {
                id: 1,
                text: "は".into()
            }
        );
        assert_eq!(next().await, Event::Stop { id: 1 });
        assert!(hub.snapshot().is_empty());
    }

    #[test]
    fn recent_tool_uses_outlive_their_response() {
        let hub = Hub::default();
        for n in 0..(RECENT_TOOLS as u64 + 2) {
            hub.on_delta(
                n,
                Delta::ToolInput {
                    tool_id: format!("t{n}"),
                    name: "Bash".into(),
                    detail: ToolDetail::Target {
                        target: "ls".into(),
                        description: String::new(),
                    },
                },
            );
            hub.on_delta(n, Delta::Stop);
        }
        // 応答が終わっても（人間への確認はその後に出る）、最近のものは残る
        let snap = hub.snapshot();
        assert_eq!(snap.len(), RECENT_TOOLS);
        assert!(matches!(&snap[0], Event::ToolUse { tool_id, .. } if tool_id == "t2"));
    }
}
