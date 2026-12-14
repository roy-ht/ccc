//! エージェントに渡す道具（Main session 用と Epic Agent 用）。

mod args;
mod diff_range;
mod format;
mod main;
mod schema;
mod worker;
mod workspace_guard;

pub(crate) use args::{arg_criteria, arg_i64, arg_str, opt_str};
pub(crate) use format::{View, epic_detail, overview};
pub(crate) use main::find_project as find_project_pub;
pub(crate) use main::{create_in_project, project_create};
pub use schema::list;
pub(crate) use schema::{criteria_schema, title_schema, tool};

use ccc2_board::{Board, Message, MessageKind, NewMessage};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// この会話（MCP サーバーの起動 1 回）で Main session に既に返したもの。
/// 同じ内容を何度も返さないために使う（サーバーは会話ごとに起動するので、起動し直すと空から始まる）。
#[derive(Default)]
pub struct Seen {
    /// Epic ごとに、epic_get で返したやり取りの最後の番号
    epic_messages: Mutex<HashMap<i64, i64>>,
    /// Project ごとに、project_focus で全文を返した追加の指示の指紋
    instructions: Mutex<HashMap<i64, u64>>,
}

impl Seen {
    /// 前に epic_get で返したやり取りの最後の番号を返し、`last` に置き換える。
    pub(crate) fn swap_epic_messages(&self, epic_id: i64, last: i64) -> Option<i64> {
        let mut m = self.epic_messages.lock().unwrap();
        let prev = m.get(&epic_id).copied();
        m.insert(epic_id, last.max(prev.unwrap_or(0)));
        prev
    }

    /// Project の追加の指示を、この会話で初めて返すか前に返した後に変わったなら true（覚え直す）。
    pub(crate) fn instructions_changed(&self, project_id: i64, text: &str) -> bool {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let fp = h.finish();
        self.instructions.lock().unwrap().insert(project_id, fp) != Some(fp)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    Main,
    Worker { epic_id: i64 },
}

impl Role {
    pub fn author(&self) -> String {
        match self {
            Role::Main => "main".into(),
            Role::Worker { epic_id } => format!("epic-{epic_id}"),
        }
    }

    /// MCP の server instructions。使い方の説明の正は、ccc2 が起動のときに渡す役割の説明
    /// （crates/ccc2/src/launch.rs の MAIN_PROMPT・WORKER_PROMPT）で、ここには重ねて書かない。
    pub fn instructions(&self) -> &'static str {
        match self {
            Role::Main => {
                "ccc2 の Task Board の道具（Main session 用）です。使い方は、ccc2 が起動のときに渡す役割の説明（「# Your role: ccc2 Main session」）に従ってください。"
            }
            Role::Worker { .. } => {
                "ccc2 の Task Board の道具（Epic Agent 用）です。使い方は、ccc2 が起動のときに渡す役割の説明（「# Your role: ccc2 Epic Agent」）に従ってください。"
            }
        }
    }
}

pub(crate) fn e(err: ccc2_board::Error) -> String {
    err.to_string()
}

/// Task Board への書き込みをまとめる。`f` が途中で失敗したら、それまでの書き込みも取り消す
/// （Epic が閉じかけ・報告しかけのまま残らないようにする）。返す文は `f` のものをそのまま返す。
fn atomic<T>(board: &Board, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Failed(String);
    impl From<ccc2_board::Error> for Failed {
        fn from(err: ccc2_board::Error) -> Self {
            Failed(e(err))
        }
    }
    board
        .transaction(|| f().map_err(Failed))
        .map_err(|Failed(m)| m)
}

/// やり取りに書く（参照なし。Main session には知らせない）。
fn record(
    board: &Board,
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
) -> Result<Message, String> {
    record_ref(board, epic, kind, author, body, None)
}

/// やり取りに、参照（`task:3.1`・`msg:5` など）を付けて書く（Main session には知らせない）。
fn record_ref(
    board: &Board,
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
    reference: Option<String>,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: epic,
            kind,
            author: author.into(),
            body: body.into(),
            reference,
            notify_main: false,
        })
        .map_err(e)
}

/// やり取りに書き、Main session に知らせる（Epic Agent の報告・相談）。
fn report_to_main(
    board: &Board,
    epic_id: i64,
    kind: MessageKind,
    author: &str,
    body: &str,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: Some(epic_id),
            kind,
            author: author.into(),
            body: body.into(),
            reference: None,
            notify_main: true,
        })
        .map_err(e)
}

pub fn call(
    board: &Board,
    seen: &Seen,
    role: &Role,
    name: &str,
    args: &Value,
) -> Result<String, String> {
    let author = role.author();
    let author = author.as_str();
    match (role, name) {
        (Role::Main, "project_list") => format::projects(board),
        (Role::Main, "project_focus") => main::project_focus(board, seen, args),
        (Role::Main, "thread_post") => main::thread_post(board, args),
        (Role::Main, "board_overview") => format::overview_with(board, args),
        (Role::Main, "epic_get") => main::epic_get(board, seen, args),
        (Role::Main, "epic_create") => main::epic_create(board, args, author),
        (Role::Main, "epic_update") => main::epic_update(board, args, author),
        (Role::Main, "criterion_add") => main::criterion_add(board, args, author),
        (Role::Main, "epic_instruct") => main::epic_instruct(board, args, author),
        (Role::Main, "epic_close") => main::epic_close(board, args, author),
        (Role::Main, "epic_reopen") => main::epic_reopen(board, args, author),
        (Role::Main, "epic_retry") => main::epic_retry(board, args, author),
        (Role::Main, "task_add") => main::task_add(board, args, author),
        (Role::Main, "epic_cancel") => main::epic_cancel(board, args, author),
        (Role::Main, "answer") => main::answer(board, args, author),
        (Role::Main, "note") => main::note(board, args, author),
        (Role::Main, "review_resolve") => main::review_resolve(board, args, author),
        (Role::Main, "stack_status") => format::stack(board, args),
        (Role::Main, "change_resolve") => main::change_resolve(board, args, author),
        (Role::Main, "change_drop") => main::change_drop(board, args, author),
        (Role::Main, "project_cleanup") => main::project_cleanup(board, args),
        (Role::Main, "worktree_cleanup") => main::worktree_cleanup(board, args),
        (Role::Main, "merge_approve") => main::merge_approve(board, args, author),
        (Role::Main, "feature_list") => main::feature_list(board, args),
        (Role::Main, "feature_create") => main::feature_create(board, args, author),
        (Role::Main, "feature_update") => main::feature_update(board, args, author),
        (Role::Main, "feature_migrate") => main::feature_migrate(board, args),
        (Role::Main, "feature_restack") => main::feature_restack(board, args, author),
        (Role::Worker { epic_id }, "my_epic") => {
            format::epic_detail(board, *epic_id, format::View::Full, None)
        }
        (Role::Worker { epic_id }, "task_add") => worker::task_add(board, *epic_id, args, author),
        (Role::Worker { epic_id }, "task_update") => worker::task_update(board, *epic_id, args),
        (Role::Worker { epic_id }, "epic_handoff") => worker::epic_handoff(board, *epic_id, args),
        (Role::Worker { epic_id }, "artifact_add") => {
            worker::artifact_add(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "review_request") => {
            worker::review_request(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "change_checkpoint") => {
            worker::change_checkpoint(board, *epic_id, args)
        }
        (Role::Worker { epic_id }, "report_progress") => {
            worker::report_progress(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "epic_define") => {
            worker::epic_define(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "report_done") => {
            worker::report_done(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "report_failed") => {
            worker::report_failed(board, *epic_id, args, author)
        }
        (Role::Worker { epic_id }, "ask") => worker::ask(board, *epic_id, args, author),
        _ => Err(format!("この役割では使えない道具です: {name}")),
    }
}
