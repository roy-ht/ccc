//! 裏の作業（docs/ccc2-background-wait.md）。
//!
//! Claude Code は、裏で動かした作業（`run_in_background` の shell・バックグラウンドのサブエージェント・
//! Monitor・Workflow）が終わると `<task-notification>` を会話に入れて、エージェントを起こし直す。
//! ScheduleWakeup・CronCreate は、決めた時刻にエージェントを起こし直す。
//! そのため、ターンが終わっていても、これらが残っていればエージェントは「人間の入力」ではなく「裏の作業」を待っている。
//!
//! 会話の記録（transcript の JSONL）を取り込むときに、裏の作業の始まりと終わりを表に残す（`chat.rs` の取り込みから呼ぶ）。
//!
//! - 始まり: 道具の結果の `toolUseResult`（Bash の `backgroundTaskId`・Agent の `async_launched` と `agentId`・
//!   Monitor / Workflow の `taskId`・ScheduleWakeup の `scheduledFor`・CronCreate の `id` と `nextFireAt`）。
//!   何をしているか（コマンドの説明・サブエージェントの説明など）は、その前の道具の呼び出し（`tool_use`）の入力から取る
//! - 終わり: `<task-notification>` の `<status>`（`queue-operation` の enqueue・`queued_command` の attachment・
//!   知らせの user 行のどれでも）、TaskStop・CronDelete の結果、起き直し（`scheduled_task_fire`）、期限
//! - Monitor の出来事（`<status>` の無い知らせ）と、サブエージェントが自分の裏の作業を待っている途中の知らせは、終わりにしない
//!
//! エージェントを起動し直すと、前のプロセスの裏の作業は消える。起動し直したことは記録に残らないので、
//! ccc2 が見た端末（address）が変わった時刻（`bg_agents.since`）より前に始まった作業は数えない。

use rusqlite::{Connection, params};
use serde_json::Value;

/// 起き直しの予定を過ぎても起き直しの記録が無いとき、待っているとみなす長さ（ミリ秒）。
/// 作業中は起き直さず、ターンが終わってから起き直すため、少し長めに取る。
const WAKE_GRACE_MS: i64 = 15 * 60 * 1000;
/// Monitor の期限を過ぎても終わりの知らせが無いとき、待っているとみなす長さ（ミリ秒）。
const EXPIRE_GRACE_MS: i64 = 60 * 1000;
/// 繰り返しの CronCreate が自動で消えるまでの長さ（Claude Code の決まり: 7 日）。
const CRON_LIFETIME_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// 終わった作業と、道具の呼び出しの控えを残す長さ（ミリ秒）。
const KEEP_MS: i64 = 2 * 24 * 60 * 60 * 1000;
/// ScheduleWakeup は会話に 1 つだけ（新しく決めると前のものは置き換わる）なので、決まった ID で持つ。
const WAKEUP_ID: &str = "wakeup";

/// 裏の作業の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgKind {
    /// `run_in_background` の shell（端末で裏に回したコマンドも）
    Shell,
    /// バックグラウンドのサブエージェント（Agent）
    Agent,
    /// Monitor（条件を見張る）
    Monitor,
    /// Workflow
    Workflow,
    /// ScheduleWakeup（時間を置いて起き直す）
    Wakeup,
    /// CronCreate（決まった時刻に動かす）
    Cron,
    /// そのほか（知らない道具が `taskId` を返したもの）
    Other,
}

impl BgKind {
    fn as_str(self) -> &'static str {
        match self {
            BgKind::Shell => "shell",
            BgKind::Agent => "agent",
            BgKind::Monitor => "monitor",
            BgKind::Workflow => "workflow",
            BgKind::Wakeup => "wakeup",
            BgKind::Cron => "cron",
            BgKind::Other => "other",
        }
    }

    fn parse(s: &str) -> BgKind {
        match s {
            "shell" => BgKind::Shell,
            "agent" => BgKind::Agent,
            "monitor" => BgKind::Monitor,
            "workflow" => BgKind::Workflow,
            "wakeup" => BgKind::Wakeup,
            "cron" => BgKind::Cron,
            _ => BgKind::Other,
        }
    }

    /// 画面に出す種類の名前。
    pub fn title(self) -> &'static str {
        match self {
            BgKind::Shell => "コマンド",
            BgKind::Agent => "サブエージェント",
            BgKind::Monitor => "見張り（Monitor）",
            BgKind::Workflow => "Workflow",
            BgKind::Wakeup => "自動再開（ScheduleWakeup）",
            BgKind::Cron => "定時の実行（CronCreate）",
            BgKind::Other => "裏の作業",
        }
    }

    /// 道具の名前から。裏の作業を始められない道具は None。
    fn of_tool(name: &str) -> Option<BgKind> {
        Some(match name {
            "Bash" => BgKind::Shell,
            "Agent" | "Task" => BgKind::Agent,
            "Monitor" => BgKind::Monitor,
            "Workflow" => BgKind::Workflow,
            "ScheduleWakeup" => BgKind::Wakeup,
            "CronCreate" => BgKind::Cron,
            _ => return None,
        })
    }
}

/// 残っている裏の作業 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct BgTask {
    pub kind: BgKind,
    pub task_id: String,
    /// 何をしているか（コマンドの説明・サブエージェントの説明・見張りの説明・起き直す理由など）
    pub label: String,
    /// 始めた時刻（ミリ秒）
    pub started_at: i64,
    /// 起き直す予定の時刻（ScheduleWakeup・CronCreate。分かれば）
    pub wake_at: Option<i64>,
    /// 繰り返す（CronCreate の recurring）
    pub recurring: bool,
    /// 最後に知らせ（Monitor の出来事・定時の実行など）が来た時刻
    pub last_event_at: Option<i64>,
    /// 補足（サブエージェントが自分の裏の作業を待っている、など）
    pub note: Option<String>,
}

/// 記録の 1 行から読み取ったこと。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Fact {
    /// 裏の作業を始められる道具の呼び出し（結果が来るまで、何をするかを控えておく）
    Call {
        tool_use_id: String,
        kind: BgKind,
        label: String,
    },
    /// 裏の作業が始まった
    Start(Started),
    /// 終わった・止めた
    End {
        task_id: String,
        at: i64,
        why: String,
    },
    /// その種類の作業をすべて終わりにする（ScheduleWakeup の起き直し・止めた）
    EndKind { kind: BgKind, at: i64, why: String },
    /// 定時の実行が起きた（繰り返さないものは終わり）
    Fire { task_id: String, at: i64 },
    /// 終わりではない知らせ（Monitor の出来事・サブエージェントの途中の知らせ）
    Event {
        task_id: String,
        at: i64,
        note: Option<String>,
    },
}

/// 裏の作業が始まったこと。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Started {
    tool_use_id: String,
    task_id: String,
    /// 結果だけで種類が分かるとき
    kind: Option<BgKind>,
    /// 結果だけで説明が分かるとき（呼び出しの控えが無いときに使う）
    label: Option<String>,
    at: i64,
    wake_at: Option<i64>,
    expires_at: Option<i64>,
    recurring: bool,
}

/// 表の作り（chat.rs の LAYOUT の steps に足す）。
pub(crate) const STEP_TABLES: &str = "
CREATE TABLE IF NOT EXISTS bg_calls (
    agent        TEXT NOT NULL,
    tool_use_id  TEXT NOT NULL,
    kind         TEXT NOT NULL,
    label        TEXT NOT NULL,
    at           INTEGER NOT NULL,
    PRIMARY KEY (agent, tool_use_id)
);
CREATE TABLE IF NOT EXISTS bg_tasks (
    agent         TEXT NOT NULL,
    task_id       TEXT NOT NULL,
    kind          TEXT NOT NULL,
    label         TEXT NOT NULL,
    session_id    TEXT,
    started_at    INTEGER NOT NULL,
    wake_at       INTEGER,
    expires_at    INTEGER,
    recurring     INTEGER NOT NULL DEFAULT 0,
    last_event_at INTEGER,
    note          TEXT,
    ended_at      INTEGER,
    end_reason    TEXT,
    PRIMARY KEY (agent, task_id)
);
CREATE TABLE IF NOT EXISTS bg_agents (
    agent    TEXT PRIMARY KEY,
    address  TEXT NOT NULL,
    since    INTEGER NOT NULL
);
";

/// transcript の 1 行から、裏の作業の始まり・終わりを読み取る。
pub(crate) fn facts(v: &Value) -> Vec<Fact> {
    if v["isSidechain"].as_bool() == Some(true) {
        return vec![];
    }
    let at = time_of(v);
    let mut out = vec![];
    match v["type"].as_str().unwrap_or("") {
        "assistant" => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] != "tool_use" {
                    continue;
                }
                let name = b["name"].as_str().unwrap_or("");
                let input = &b["input"];
                let Some(kind) = BgKind::of_tool(name) else {
                    continue;
                };
                if kind == BgKind::Wakeup && input["stop"].as_bool() == Some(true) {
                    out.push(Fact::EndKind {
                        kind,
                        at,
                        why: "止めた".into(),
                    });
                    continue;
                }
                if let Some(id) = b["id"].as_str() {
                    out.push(Fact::Call {
                        tool_use_id: id.to_string(),
                        kind,
                        label: call_label(kind, input),
                    });
                }
            }
        }
        "user" => {
            let r = &v["toolUseResult"];
            let tool_use_id = v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|b| b["type"] == "tool_result")
                .and_then(|b| b["tool_use_id"].as_str())
                .unwrap_or("")
                .to_string();
            if r.is_object() {
                out.extend(result_facts(r, &tool_use_id, at));
            }
            // 知らせの user 行（content は文字列）
            if let Some(s) = v["message"]["content"].as_str() {
                out.extend(notices(s, at));
            }
        }
        "queue-operation" if v["operation"] == "enqueue" => {
            out.extend(notices(v["content"].as_str().unwrap_or(""), at));
        }
        "attachment" if v["attachment"]["type"] == "queued_command" => {
            let a = &v["attachment"];
            let at = a["timestamp"]
                .as_str()
                .and_then(crate::chat::parse_time)
                .unwrap_or(at);
            if let Some(s) = a["prompt"].as_str() {
                out.extend(notices(s, at));
            }
        }
        "system" if v["subtype"] == "scheduled_task_fire" => {
            if v["taskKind"] == "loop" || v["cronKind"] == "loop" {
                out.push(Fact::EndKind {
                    kind: BgKind::Wakeup,
                    at,
                    why: "起き直した".into(),
                });
            } else if let Some(id) = v["taskId"].as_str() {
                out.push(Fact::Fire {
                    task_id: id.to_string(),
                    at,
                });
            }
        }
        _ => {}
    }
    out
}

fn time_of(v: &Value) -> i64 {
    v["timestamp"]
        .as_str()
        .and_then(crate::chat::parse_time)
        .unwrap_or(0)
}

/// 呼び出しの入力から、何をするかの説明を作る。
fn call_label(kind: BgKind, input: &Value) -> String {
    let s = |k: &str| {
        input[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let label = match kind {
        BgKind::Shell => s("description").or_else(|| s("command")),
        BgKind::Agent => s("description").or_else(|| s("name")),
        BgKind::Monitor => s("description").or_else(|| s("command")),
        BgKind::Workflow => s("name")
            .or_else(|| s("scriptPath"))
            .or_else(|| s("description")),
        BgKind::Wakeup => s("reason").or_else(|| s("prompt")),
        BgKind::Cron => s("prompt").map(|p| match s("cron") {
            Some(c) => format!("{p}（{c}）"),
            None => p,
        }),
        BgKind::Other => None,
    };
    short(&label.unwrap_or_default())
}

/// 説明は 1 行・200 文字まで。
fn short(s: &str) -> String {
    let line = s
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut out: String = line.chars().take(200).collect();
    if line.chars().count() > 200 || s.trim().lines().count() > 1 {
        out.push('…');
    }
    out
}

/// 道具の結果（`toolUseResult`）から。
fn result_facts(r: &Value, tool_use_id: &str, at: i64) -> Vec<Fact> {
    let s = |k: &str| r[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let start = |task_id: String, kind: Option<BgKind>, label: Option<String>| Started {
        tool_use_id: tool_use_id.to_string(),
        task_id,
        kind,
        label,
        at,
        wake_at: None,
        expires_at: None,
        recurring: false,
    };
    // Bash（run_in_background か、端末で裏に回したもの）
    if let Some(id) = s("backgroundTaskId") {
        return vec![Fact::Start(start(id, Some(BgKind::Shell), None))];
    }
    // バックグラウンドのサブエージェント（手元・リモート）
    if matches!(
        r["status"].as_str(),
        Some("async_launched") | Some("remote_launched")
    ) && let Some(id) = s("agentId").or_else(|| s("taskId"))
    {
        return vec![Fact::Start(start(
            id,
            Some(BgKind::Agent),
            s("description"),
        ))];
    }
    // ScheduleWakeup
    if let Some(when) = r["scheduledFor"].as_i64() {
        return vec![Fact::Start(Started {
            wake_at: Some(when),
            ..start(WAKEUP_ID.into(), Some(BgKind::Wakeup), None)
        })];
    }
    // CronCreate
    if let (Some(id), Some(_)) = (s("id"), r.get("humanSchedule")) {
        let recurring = r["recurring"].as_bool().unwrap_or(true);
        return vec![Fact::Start(Started {
            wake_at: r["nextFireAt"].as_i64(),
            expires_at: recurring.then_some(at + CRON_LIFETIME_MS),
            recurring,
            ..start(id, Some(BgKind::Cron), None)
        })];
    }
    // CronDelete（ScheduleWakeup の起き直しを消したときは endedLoopWakeup）
    if let Some(id) = s("id")
        && r.as_object().is_some_and(|o| o.len() <= 2)
    {
        let mut out = vec![Fact::End {
            task_id: id,
            at,
            why: "取り消した".into(),
        }];
        if r["endedLoopWakeup"].as_bool() == Some(true) {
            out.push(Fact::EndKind {
                kind: BgKind::Wakeup,
                at,
                why: "取り消した".into(),
            });
        }
        return out;
    }
    // TaskStop（古い KillShell は shell_id）
    if let Some(id) = s("task_id").or_else(|| s("shell_id"))
        && r.get("message").is_some()
    {
        return vec![Fact::End {
            task_id: id,
            at,
            why: "止めた".into(),
        }];
    }
    // Monitor・Workflow（種類は呼び出しの控えから）
    if let Some(id) = s("taskId")
        && r["status"].as_str() != Some("error")
    {
        let expires_at = match (r["timeoutMs"].as_i64(), r["persistent"].as_bool()) {
            (Some(ms), Some(false) | None) => Some(at + ms),
            _ => None,
        };
        return vec![Fact::Start(Started {
            expires_at,
            ..start(id, None, s("summary"))
        })];
    }
    vec![]
}

/// 文の中の `<task-notification>` から。
fn notices(text: &str, at: i64) -> Vec<Fact> {
    const OPEN: &str = "<task-notification>";
    const CLOSE: &str = "</task-notification>";
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find(OPEN) {
        let body = &rest[i + OPEN.len()..];
        let end = body.find(CLOSE).unwrap_or(body.len());
        let n = &body[..end];
        rest = &body[end..];
        let Some(task_id) = tag(n, "task-id") else {
            continue;
        };
        let task_id = task_id.to_string();
        let summary = tag(n, "summary").unwrap_or("");
        match tag(n, "status") {
            // サブエージェントが自分の裏の作業を待って止まった（まだ報告していない。同じ ID でまた知らせが来る）
            Some(_) if summary.contains("is waiting on its own background work") => {
                out.push(Fact::Event {
                    task_id,
                    at,
                    note: Some("サブエージェントが自分のバックグラウンド処理を待っています".into()),
                })
            }
            Some(status) => out.push(Fact::End {
                task_id,
                at,
                why: status.to_string(),
            }),
            // Monitor の出来事（見張りは続く）
            None => out.push(Fact::Event {
                task_id,
                at,
                note: None,
            }),
        }
    }
    out
}

fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let i = s.find(&open)? + open.len();
    let j = s[i..].find(&close)? + i;
    Some(s[i..j].trim())
}

/// 読み取ったことを表に当てる。
pub(crate) fn apply(
    conn: &Connection,
    agent: &str,
    session_id: Option<&str>,
    f: &Fact,
) -> rusqlite::Result<()> {
    match f {
        Fact::Call {
            tool_use_id,
            kind,
            label,
        } => {
            conn.execute(
                "INSERT INTO bg_calls (agent, tool_use_id, kind, label, at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(agent, tool_use_id) DO UPDATE SET kind = ?3, label = ?4",
                params![agent, tool_use_id, kind.as_str(), label, crate::now_ms()],
            )?;
        }
        Fact::Start(Started {
            tool_use_id,
            task_id,
            kind,
            label,
            at,
            wake_at,
            expires_at,
            recurring,
        }) => {
            let call: Option<(String, String)> = conn
                .query_row(
                    "SELECT kind, label FROM bg_calls WHERE agent = ?1 AND tool_use_id = ?2",
                    params![agent, tool_use_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let kind = kind
                .or_else(|| call.as_ref().map(|(k, _)| BgKind::parse(k)))
                .unwrap_or(BgKind::Other);
            let label = call
                .map(|(_, l)| l)
                .filter(|l| !l.is_empty())
                .or_else(|| label.as_deref().map(short))
                .unwrap_or_default();
            conn.execute(
                "INSERT INTO bg_tasks (agent, task_id, kind, label, session_id, started_at, wake_at, expires_at, recurring)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(agent, task_id) DO UPDATE SET kind = ?3, label = ?4, session_id = ?5,
                   started_at = ?6, wake_at = ?7, expires_at = ?8, recurring = ?9,
                   last_event_at = NULL, note = NULL, ended_at = NULL, end_reason = NULL",
                params![
                    agent,
                    task_id,
                    kind.as_str(),
                    label,
                    session_id,
                    at,
                    wake_at,
                    expires_at,
                    *recurring as i64
                ],
            )?;
        }
        Fact::End { task_id, at, why } => {
            conn.execute(
                "UPDATE bg_tasks SET ended_at = ?3, end_reason = ?4
                 WHERE agent = ?1 AND task_id = ?2 AND ended_at IS NULL",
                params![agent, task_id, at, why],
            )?;
        }
        Fact::EndKind { kind, at, why } => {
            conn.execute(
                "UPDATE bg_tasks SET ended_at = ?3, end_reason = ?4
                 WHERE agent = ?1 AND kind = ?2 AND ended_at IS NULL",
                params![agent, kind.as_str(), at, why],
            )?;
        }
        Fact::Fire { task_id, at } => {
            conn.execute(
                "UPDATE bg_tasks SET
                   ended_at = CASE WHEN recurring = 0 THEN ?3 ELSE NULL END,
                   end_reason = CASE WHEN recurring = 0 THEN '実行した' ELSE NULL END,
                   last_event_at = ?3, wake_at = NULL
                 WHERE agent = ?1 AND task_id = ?2 AND ended_at IS NULL",
                params![agent, task_id, at],
            )?;
        }
        Fact::Event { task_id, at, note } => {
            conn.execute(
                "UPDATE bg_tasks SET last_event_at = ?3, note = COALESCE(?4, note)
                 WHERE agent = ?1 AND task_id = ?2 AND ended_at IS NULL",
                params![agent, task_id, at, note],
            )?;
        }
    }
    Ok(())
}

/// 残っている裏の作業（`since` より後に始まり、終わっていないもの。古い順）。
pub(crate) fn pending(
    conn: &Connection,
    agent: &str,
    since: i64,
    now: i64,
) -> rusqlite::Result<Vec<BgTask>> {
    let mut st = conn.prepare(
        "SELECT kind, task_id, label, started_at, wake_at, recurring, last_event_at, note
         FROM bg_tasks
         WHERE agent = ?1 AND ended_at IS NULL AND started_at >= ?2
           AND (expires_at IS NULL OR expires_at + ?4 > ?3)
           AND (wake_at IS NULL OR recurring = 1 OR wake_at + ?5 > ?3)
         ORDER BY started_at, task_id",
    )?;
    let rows = st.query_map(
        params![agent, since, now, EXPIRE_GRACE_MS, WAKE_GRACE_MS],
        |r| {
            Ok(BgTask {
                kind: BgKind::parse(&r.get::<_, String>(0)?),
                task_id: r.get(1)?,
                label: r.get(2)?,
                started_at: r.get(3)?,
                wake_at: r.get(4)?,
                recurring: r.get::<_, i64>(5)? != 0,
                last_event_at: r.get(6)?,
                note: r.get(7)?,
            })
        },
    )?;
    rows.collect()
}

/// 動いているエージェントの端末を覚え、その端末で動き始めた時刻を返す。
/// 端末が変わった（起動し直した）ら、今を新しい始まりにする。
pub(crate) fn live_since(
    conn: &Connection,
    agent: &str,
    address: &str,
    now: i64,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO bg_agents (agent, address, since) VALUES (?1, ?2, ?3)
         ON CONFLICT(agent) DO UPDATE SET address = ?2,
           since = CASE WHEN address = ?2 THEN since ELSE ?3 END",
        params![agent, address, now],
    )?;
    conn.query_row(
        "SELECT since FROM bg_agents WHERE agent = ?1",
        [agent],
        |r| r.get(0),
    )
}

/// エージェントが止まった。次に動いたときは、そこからを始まりにする。
pub(crate) fn forget_agent(conn: &Connection, agent: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM bg_agents WHERE agent = ?1", [agent])?;
    Ok(())
}

/// 古い控えと、終わってから時間の経った作業を消す。
pub(crate) fn prune(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM bg_calls WHERE at < ?1", [now - KEEP_MS])?;
    conn.execute(
        "DELETE FROM bg_tasks WHERE (ended_at IS NOT NULL AND ended_at < ?1) OR started_at < ?2",
        params![now - KEEP_MS, now - CRON_LIFETIME_MS - KEEP_MS],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatStore;
    use std::io::Write;

    /// 本物の記録から写した断片（testdata/background_tasks.jsonl）を 1 行ずつ足しながら取り込む。
    struct Feed {
        store: ChatStore,
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        lines: Vec<String>,
        next: usize,
        /// 最後に取り込んだ行の時刻
        now: i64,
    }

    impl Feed {
        fn new(body: &str) -> Feed {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("t.jsonl");
            std::fs::write(&path, "").unwrap();
            let store = ChatStore::open_in_memory().unwrap();
            store
                .watch(path.to_str().unwrap(), "epic-1", Some(1))
                .unwrap();
            Feed {
                store,
                _dir: dir,
                path,
                lines: body.lines().map(str::to_string).collect(),
                next: 0,
                now: 0,
            }
        }

        /// `pred` に合う行まで取り込む（合う行を含む）。
        fn until(&mut self, pred: impl Fn(&str) -> bool) {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&self.path)
                .unwrap();
            loop {
                let line = self
                    .lines
                    .get(self.next)
                    .expect("合う行がありません")
                    .clone();
                self.next += 1;
                writeln!(f, "{line}").unwrap();
                let v: Value = serde_json::from_str(&line).unwrap();
                let t = v["timestamp"]
                    .as_str()
                    .or(v["attachment"]["timestamp"].as_str())
                    .and_then(crate::chat::parse_time);
                if let Some(t) = t {
                    self.now = t;
                }
                if pred(&line) {
                    break;
                }
            }
            drop(f);
            // 消す基準は最後に取り込んだ行の時刻（壁時計にすると、記録が古くなった日から落ちる）
            self.store.ingest_all_at(self.now).unwrap();
        }

        fn rest(&mut self) {
            while self.next < self.lines.len() {
                self.until(|_| true);
            }
        }

        fn pending(&self) -> Vec<BgTask> {
            self.store.background("epic-1", 0, self.now).unwrap()
        }

        fn kinds(&self) -> Vec<(BgKind, String)> {
            self.pending()
                .into_iter()
                .map(|t| (t.kind, t.label))
                .collect()
        }
    }

    const BODY: &str = include_str!("testdata/background_tasks.jsonl");

    #[test]
    fn a_background_agent_waits_until_it_finishes() {
        let mut f = Feed::new(BODY);
        f.until(|l| l.contains("async_launched"));
        assert_eq!(
            f.kinds(),
            vec![(
                BgKind::Agent,
                "Q4 transactional epic_close/report_done".to_string()
            )]
        );
        // 自分の裏の作業を待って止まった知らせは、終わりではない
        f.until(|l| l.contains("is waiting on its own background work"));
        let p = f.pending();
        assert_eq!(p.len(), 1);
        assert!(
            p[0].note
                .as_deref()
                .unwrap()
                .contains("自分のバックグラウンド処理")
        );
        f.until(|l| l.contains("\\\" finished</summary>"));
        assert!(f.pending().is_empty(), "{:?}", f.pending());
    }

    #[test]
    fn a_wakeup_shows_when_it_will_wake_and_ends_when_it_fires_or_stops() {
        let mut f = Feed::new(BODY);
        f.until(|l| l.contains("scheduledFor"));
        let p = f.pending();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].kind, BgKind::Wakeup);
        assert_eq!(
            p[0].label,
            "fallback while waiting for the real LLM run (monitor notifies on exit)"
        );
        assert_eq!(p[0].wake_at, Some(1794911880000));
        f.until(|l| l.contains("scheduled_task_fire"));
        assert!(f.pending().is_empty());
        // 次の起き直しを決めて、止める
        f.until(|l| l.contains("scheduledFor"));
        assert_eq!(f.pending().len(), 1);
        f.until(|l| l.contains("\"stop\":true"));
        assert!(f.pending().is_empty());
    }

    #[test]
    fn monitor_cron_and_shell_from_a_real_session() {
        let mut f = Feed::new(BODY);
        f.until(|l| l.contains("Command running in background with ID: bpa30gvgd"));
        let p = f.pending();
        assert_eq!(
            p.iter()
                .map(|t| (t.kind, t.label.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (BgKind::Monitor, "epic63 sample monitor events"),
                (
                    BgKind::Cron,
                    "epic63 sample cron (delete immediately)（13 4 1 1 *）"
                ),
                (BgKind::Shell, "Sample background sleep to stop"),
            ]
        );
        assert_eq!(p[1].wake_at, Some(1798744380000));
        assert!(!p[1].recurring);
        // Monitor の出来事（status の無い知らせ）では終わらない
        f.until(|l| l.contains("sample-event-2"));
        let m = f
            .pending()
            .into_iter()
            .find(|t| t.kind == BgKind::Monitor)
            .unwrap();
        assert!(m.last_event_at.is_some());
        f.until(|l| l.contains("stream ended"));
        assert_eq!(
            f.kinds().iter().map(|k| k.0).collect::<Vec<_>>(),
            vec![BgKind::Cron, BgKind::Shell]
        );
        f.until(|l| l.contains("Cancelled job 7a641565"));
        assert_eq!(
            f.kinds().iter().map(|k| k.0).collect::<Vec<_>>(),
            vec![BgKind::Shell]
        );
        f.until(|l| l.contains("Successfully stopped task: bpa30gvgd"));
        assert!(f.pending().is_empty());
        f.rest();
        assert!(f.pending().is_empty());
    }

    #[test]
    fn a_restarted_agent_does_not_carry_old_work() {
        let mut f = Feed::new(BODY);
        f.until(|l| l.contains("Command running in background with ID: bpa30gvgd"));
        let s = &f.store;
        let t0 = f.now;
        // 端末が同じあいだは、始まりは変わらない（ccc2 を起動し直しても同じ）
        let since = s.agent_live_since("epic-1", "t1", t0 - 3_600_000).unwrap();
        assert_eq!(s.agent_live_since("epic-1", "t1", t0 + 10).unwrap(), since);
        assert_eq!(s.background("epic-1", since, t0).unwrap().len(), 3);
        // 起動し直した（端末が変わった）: 前のプロセスの作業は数えない
        let since = s.agent_live_since("epic-1", "t2", t0 + 1000).unwrap();
        assert_eq!(since, t0 + 1000);
        assert!(s.background("epic-1", since, t0 + 2000).unwrap().is_empty());
        // 止まったのを見たら、次に動いたときが始まり
        s.agent_stopped("epic-1").unwrap();
        assert_eq!(
            s.agent_live_since("epic-1", "t2", t0 + 5000).unwrap(),
            t0 + 5000
        );
    }

    #[test]
    fn deadlines_end_the_wait_when_no_record_comes() {
        let mut f = Feed::new(BODY);
        f.until(|l| l.contains("Command running in background with ID: bpa30gvgd"));
        let s = &f.store;
        let t0 = f.now;
        // Monitor は 1 分の期限 + 余裕を過ぎたら数えない
        let at = |now| {
            s.background("epic-1", 0, now)
                .unwrap()
                .into_iter()
                .map(|t| t.kind)
                .collect::<Vec<_>>()
        };
        assert!(at(t0 + 30_000).contains(&BgKind::Monitor));
        assert!(!at(t0 + 3 * 60_000).contains(&BgKind::Monitor));
        // 起き直しの予定（1 月 1 日）を大きく過ぎた一度きりの CronCreate も数えない
        assert!(at(1798744380000).contains(&BgKind::Cron));
        assert!(!at(1798744380000 + 60 * 60_000).contains(&BgKind::Cron));
        // shell には期限が無い
        assert!(at(1798744380000 + 60 * 60_000).contains(&BgKind::Shell));
    }

    #[test]
    fn a_notice_in_a_user_line_ends_a_shell() {
        // 知らせの user 行（origin が task-notification。本物の記録の形）
        let lines = [
            r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-11-17T10:00:00.000Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_A","name":"Bash","input":{"command":"cargo test","description":"テストを流す","run_in_background":true}}]}}"#,
            r#"{"type":"user","isSidechain":false,"timestamp":"2026-11-17T10:00:01.000Z","toolUseResult":{"stdout":"","stderr":"","interrupted":false,"isImage":false,"noOutputExpected":false,"backgroundTaskId":"b1cuu21rc"},"message":{"role":"user","content":[{"tool_use_id":"toolu_A","type":"tool_result","content":"Command running in background with ID: b1cuu21rc."}]}}"#,
            r#"{"type":"user","isSidechain":false,"timestamp":"2026-11-17T10:21:58.414Z","origin":{"kind":"task-notification","producer":"session-task"},"message":{"role":"user","content":"<task-notification>\n<task-id>b1cuu21rc</task-id>\n<tool-use-id>toolu_A</tool-use-id>\n<status>failed</status>\n<summary>Background command \"cargo test\" failed with exit code 101</summary>\n</task-notification>"}}"#,
        ]
        .join("\n");
        let mut f = Feed::new(&lines);
        f.until(|l| l.contains("backgroundTaskId"));
        assert_eq!(f.kinds(), vec![(BgKind::Shell, "テストを流す".to_string())]);
        f.until(|l| l.contains("<status>failed"));
        assert!(f.pending().is_empty());
    }

    #[test]
    fn sidechain_and_ordinary_tools_are_not_background_work() {
        let side = serde_json::json!({"type":"user","isSidechain":true,"toolUseResult":{"backgroundTaskId":"x"}});
        assert!(facts(&side).is_empty());
        let plain = serde_json::json!({"type":"user","toolUseResult":{"stdout":"ok","stderr":"","interrupted":false}});
        assert!(facts(&plain).is_empty());
        // 前景のサブエージェント（async でない）は数えない
        let fg = serde_json::json!({"type":"user","toolUseResult":{"status":"completed","agentId":"a1","content":[]}});
        assert!(facts(&fg).is_empty());
    }
}

#[cfg(test)]
mod shape_tests {
    //! 本物の記録が手元に無い道具（Workflow・繰り返しの CronCreate）は、Claude Code 2.1.327 の実行ファイルにある
    //! 結果の作り（`toolUseResult`）を写して確かめる。
    use super::*;
    use crate::ChatStore;
    use serde_json::json;

    fn ingest(lines: &[Value]) -> (ChatStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let body: String = lines.iter().map(|v| format!("{v}\n")).collect();
        std::fs::write(&path, body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        s.ingest_all_at(NOW).unwrap();
        (s, dir)
    }

    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"type":"assistant","timestamp":"2026-11-18T01:00:00.000Z","message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":name,"input":input}]}})
    }

    fn result(id: &str, tur: Value) -> Value {
        json!({"type":"user","timestamp":"2026-11-18T01:00:01.000Z","toolUseResult":tur,"message":{"role":"user","content":[{"tool_use_id":id,"type":"tool_result","content":"…"}]}})
    }

    const NOW: i64 = 1_794_963_700_000; // 2026-11-18T01:01:40Z

    #[test]
    fn a_workflow_waits_for_its_notice() {
        let (s, _d) = ingest(&[
            call(
                "w1",
                "Workflow",
                json!({"name":"review-changes","script":"…"}),
            ),
            result(
                "w1",
                json!({"taskId":"wf_abc123","runId":"wf_abc123","summary":"Review changed files","scriptPath":"/tmp/x.js"}),
            ),
        ]);
        let p = s.background("main", 0, NOW).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(
            (p[0].kind, p[0].label.as_str()),
            (BgKind::Workflow, "review-changes")
        );
        let (s, _d) = ingest(&[
            call("w1", "Workflow", json!({"name":"review-changes"})),
            result(
                "w1",
                json!({"taskId":"wf_abc123","summary":"Review changed files"}),
            ),
            json!({"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-18T01:01:00.000Z","content":"<task-notification>\n<task-id>wf_abc123</task-id>\n<status>completed</status>\n<summary>Workflow finished</summary>\n</task-notification>"}),
        ]);
        assert!(s.background("main", 0, NOW).unwrap().is_empty());
    }

    #[test]
    fn a_recurring_cron_stays_after_it_fires() {
        let (s, _d) = ingest(&[
            call(
                "c1",
                "CronCreate",
                json!({"cron":"7 * * * *","prompt":"CI を見る"}),
            ),
            result(
                "c1",
                json!({"id":"9f8e7d6c","humanSchedule":"every hour at :07","recurring":true,"durable":false,"nextFireAt":1_794_964_020_000_i64}),
            ),
            json!({"type":"system","subtype":"scheduled_task_fire","timestamp":"2026-11-18T01:07:00.000Z","taskId":"9f8e7d6c","cron":"7 * * * *","taskKind":"cron"}),
        ]);
        let p = s.background("main", 0, NOW + 10 * 60_000).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].kind, BgKind::Cron);
        assert!(p[0].recurring && p[0].last_event_at.is_some() && p[0].wake_at.is_none());
        // 7 日で自動で消える
        assert!(
            s.background("main", 0, NOW + 8 * 24 * 3_600_000)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_remote_agent_is_background_work() {
        let (s, _d) = ingest(&[
            call("r1", "Agent", json!({"description":"クラウドで調べる"})),
            result(
                "r1",
                json!({"status":"remote_launched","taskId":"rt1","description":"クラウドで調べる","sessionUrl":"https://example.invalid"}),
            ),
        ]);
        let p = s.background("main", 0, NOW).unwrap();
        assert_eq!(
            (p[0].kind, p[0].label.as_str()),
            (BgKind::Agent, "クラウドで調べる")
        );
    }
}
