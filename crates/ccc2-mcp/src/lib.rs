//! エージェント向けの MCP サーバー（stdio、1 行 1 メッセージの JSON-RPC）。
//!
//! Main session と Epic Agent に、それぞれの役割に合った道具を渡す。
//! 道具は Task Board（SQLite）に直接書き込む。ccc2 本体がそれを読んで、
//! Main session への知らせやエージェントへの指示の配送を行う。

pub mod base_sync;
mod chat_search;
#[cfg(test)]
mod chat_search_tests;
pub mod features;
mod forms;
mod gateway;
pub mod github;
mod github_comments;
mod memory;
mod peers;
mod plugins;
pub mod pr_review;
pub mod shared;
mod skills;
mod tools;
pub mod whiteboard;

use ccc2_board::Board;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub use peers::Peers;
pub use tools::{Role, Seen};

const PROTOCOL: &str = "2025-06-18";

pub struct Server {
    pub board: Board,
    pub role: Role,
    /// アカウントをまたぐ連携（Main session だけ。None なら連携の道具を出さない）
    pub peers: Option<Peers>,
    /// ccc2 の保存場所の根（`~/.ccc2`。アカウント共通の決まりごとを読む。Main session だけ）
    pub root: Option<std::path::PathBuf>,
    /// この会話で既に返したもの（同じ内容を何度も返さないため。会話ごとに空から始まる）
    pub seen: Seen,
    /// 会話の記録（Task Board と同じディレクトリの chat.db = 自分のアカウントのもの）。
    /// Main session の chat_search が読むだけ。None なら chat_search は使えない
    pub chat_db: Option<std::path::PathBuf>,
}

impl Server {
    /// Task Board（`--db`）に対応する会話の記録の場所（同じディレクトリの chat.db = 同じアカウントのもの）。
    pub fn chat_db_for(board_db: &std::path::Path) -> Option<std::path::PathBuf> {
        board_db.parent().map(|d| d.join("chat.db"))
    }

    fn peers(&self) -> Option<&Peers> {
        self.peers.as_ref().filter(|_| self.role == Role::Main)
    }

    /// 道具の使い方は役割の説明（ccc2 が起動のときに渡す）にあるので、ここでは短く案内するだけ
    /// （記憶・連携の道具の説明も役割の説明にある）。
    fn instructions(&self) -> String {
        self.role.instructions().to_string()
    }

    /// 1 つの要求を処理する。通知（id なし）には None を返す。
    pub fn handle(&self, req: &Value) -> Option<Value> {
        let id = req.get("id")?.clone();
        let method = req["method"].as_str().unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ccc2", "version": env!("CARGO_PKG_VERSION")},
                "instructions": self.instructions(),
            })),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let mut t = tools::list(&self.role);
                if self.role == Role::Main {
                    t.extend(memory::list());
                    t.extend(forms::list());
                    t.extend(chat_search::list());
                }
                t.extend(github::list(&self.board, &self.role));
                t.extend(whiteboard::list(&self.role));
                if self.peers().is_some() {
                    t.extend(peers::list());
                    t.extend(plugins::list());
                    t.extend(gateway::list());
                }
                Ok(json!({"tools": t}))
            }
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let main = self.role == Role::Main;
                let r = (main && name == "project_create")
                    .then(|| {
                        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                        tools::project_create(
                            &self.board,
                            home.as_deref(),
                            self.root.as_deref(),
                            &args,
                        )
                    })
                    .or_else(|| {
                        main.then(|| memory::call(&self.board, self.root.as_deref(), name, &args))
                            .flatten()
                    })
                    .or_else(|| {
                        main.then(|| forms::call(&self.board, name, &args))
                            .flatten()
                    })
                    .or_else(|| {
                        main.then(|| {
                            chat_search::call(&self.board, self.chat_db.as_deref(), name, &args)
                        })
                        .flatten()
                    })
                    .or_else(|| github::call(&self.board, &self.role, name, &args))
                    .or_else(|| {
                        // 窓との受け渡しは、Task Board と同じアカウントのディレクトリで行う
                        let account = self.chat_db.as_deref().and_then(|p| p.parent());
                        whiteboard::call(&self.board, &self.role, account, name, &args)
                    })
                    .or_else(|| {
                        self.peers()
                            .and_then(|p| peers::call(&self.board, p, name, &args))
                    })
                    .or_else(|| {
                        self.peers()
                            .and_then(|p| plugins::call(&self.board, p, name, &args))
                    })
                    .or_else(|| {
                        self.peers()
                            .and_then(|p| gateway::call(&self.board, p, name, &args))
                    })
                    .unwrap_or_else(|| {
                        // Epic Agent に渡す文の「/skill:名前」を置き換える（Main session だけ）
                        match self
                            .peers()
                            .and_then(|p| skills::expand_args(p, name, &args))
                        {
                            Some((args, note)) => {
                                match tools::call(&self.board, &self.seen, &self.role, name, &args)
                                {
                                    Ok(t) => Ok(t + &note),
                                    Err(e) => Err(e + &note),
                                }
                            }
                            None => tools::call(&self.board, &self.seen, &self.role, name, &args),
                        }
                    });
                Ok(match r {
                    Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                })
            }
            _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        })
    }

    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(&line) {
                Ok(req) => self.handle(&req),
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null,
                                       "error": {"code": -32700, "message": e.to_string()}})),
            };
            if let Some(r) = resp {
                writeln!(output, "{r}")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod forms_tests;
#[cfg(test)]
mod github_tests;
#[cfg(test)]
mod golden;
#[cfg(test)]
mod plugins_tests;
#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
