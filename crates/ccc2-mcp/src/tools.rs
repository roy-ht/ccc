use ccc2_board::{
    Board, ChangeState, Message, MessageKind, NewBundle, NewMessage, NewTask, Project, Task,
    TaskState,
};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    Main,
    Worker { task_id: i64 },
}

impl Role {
    pub fn author(&self) -> String {
        match self {
            Role::Main => "main".into(),
            Role::Worker { task_id } => format!("task-{task_id}"),
        }
    }

    pub fn instructions(&self) -> &'static str {
        match self {
            Role::Main => {
                "あなたは ccc2 の Main session（司令塔）です。人間の依頼をタスクに分け、task_create で Task Board に登録してください。\
                 Task Agent とは直接話さず、Task Board を介してやり取りします。[ccc] で始まる入力は Task Board からの知らせです。\
                 作業はすべて Project（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）の中で行います。\
                 依頼を受けたら、まず対象の Project を決めて project_focus で宣言してください（project_list で一覧を見られます）。\
                 人間は「web の #11」のように Project 名とタスク番号で指すことがあります（タスク番号は Project をまたいだ通し番号）。\
                 どの Project か決められないときは、推測せずに人間に尋ねてください。Project を作るのは人間です（ccc2 の画面で作ります）。"
            }
            Role::Worker { .. } => {
                "あなたは ccc2 の Task Agent です。my_task で担当タスクを確認し、作業してください。\
                 区切りで report_progress、終わったら report_done、続けられなければ report_failed、判断に迷ったら ask を使ってください。"
            }
        }
    }
}

pub(crate) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

pub fn list(role: &Role) -> Vec<Value> {
    let int = |d: &str| json!({"type": "integer", "description": d});
    let s = |d: &str| json!({"type": "string", "description": d});
    match role {
        Role::Main => vec![
            tool(
                "project_list",
                "Project（作業の対象）の一覧と、それぞれの進行中のタスクの数を読む。",
                json!({}),
                &[],
            ),
            tool(
                "project_focus",
                "これからどの Project について作業するかを宣言する（人間の画面に表示される）。依頼を受けたら最初に使う。",
                json!({"project": s("Project の名前")}),
                &["project"],
            ),
            tool(
                "board_overview",
                "Task Board の全体（タスクの一覧と状態、要判断、変更スタック）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "task_get",
                "タスクの詳細と、やり取りの履歴を読む。",
                json!({"task_id": int("タスク番号")}),
                &["task_id"],
            ),
            tool(
                "task_create",
                "Project の中にタスクを作り、Task Agent に割り当てる（ccc2 が自動で起動する）。コードを変更するタスクで、他のタスクと同じリポジトリを並行して触るなら worktree=true にする。",
                json!({
                    "project": s("Project の名前"),
                    "title": s("短いタイトル"),
                    "goal": s("目的・完了条件・注意点。Task Agent への指示になる"),
                    "cwd": s("作業ディレクトリ。省略時は Project のディレクトリ。相対パスなら Project のディレクトリから。絶対パスなら Project のディレクトリの中に限る"),
                    "worktree": {"type": "boolean", "description": "git worktree を作ってそこで作業させるか"},
                    "base": s("worktree の起点。省略時は作業ディレクトリの HEAD。task:<番号> でそのタスクの成果の上に積む"),
                    "depends_on": {"type": "array", "items": {"type": "integer"}, "description": "先に完了している必要があるタスク"},
                    "permission_mode": s("claude の権限モード（default / acceptEdits / plan など）。省略時は設定どおり"),
                }),
                &["project", "title", "goal"],
            ),
            tool(
                "task_instruct",
                "作業中の Task Agent に追加の指示を送る。",
                json!({"task_id": int("タスク番号"), "text": s("指示")}),
                &["task_id", "text"],
            ),
            tool(
                "task_cancel",
                "タスクを中止する（Task Agent も止まる）。",
                json!({"task_id": int("タスク番号"), "reason": s("理由")}),
                &["task_id"],
            ),
            tool(
                "answer",
                "質問や相談（message_id）に答える。人間の質問への答えは Task Board に表示され、Task Agent の相談への答えはその Task Agent に届く。",
                json!({"message_id": int("質問・相談のメッセージ番号"), "text": s("答え")}),
                &["message_id", "text"],
            ),
            tool(
                "note",
                "Task Board に記録を残す（人間への報告など）。",
                json!({"text": s("内容"), "task_id": int("関係するタスク（任意）")}),
                &["text"],
            ),
            tool(
                "stack_status",
                "変更スタック（タスクの成果の Change と、PR 単位の Bundle）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "bundle_propose",
                "Change の組を PR の単位（Bundle）として提案する。人間が承認すると PR 用のブランチが作られる。人間が事前に許可している場合だけ auto=true にしてよい。",
                json!({
                    "repo": s("リポジトリ（stack_status の repo）"),
                    "change_ids": {"type": "array", "items": {"type": "integer"}},
                    "title": s("PR のタイトル"),
                    "note": s("PR の説明"),
                    "auto": {"type": "boolean"},
                }),
                &["repo", "change_ids", "title"],
            ),
        ],
        Role::Worker { .. } => vec![
            tool(
                "my_task",
                "担当タスクの内容と、これまでのやり取りを読む。",
                json!({}),
                &[],
            ),
            tool(
                "report_progress",
                "進み具合を伝える（Main session には知らせない軽い連絡）。",
                json!({"text": s("内容")}),
                &["text"],
            ),
            tool(
                "report_done",
                "タスクの完了を報告する。成果の要約と、詳しい報告を書いたファイルがあればその場所を渡す。",
                json!({"summary": s("成果の要約"), "result_path": s("詳しい報告のファイル（任意）")}),
                &["summary"],
            ),
            tool(
                "report_failed",
                "タスクを続けられないことを報告する。",
                json!({"reason": s("理由")}),
                &["reason"],
            ),
            tool(
                "ask",
                "判断に迷ったことを Main session に相談する。答えは入力として届く。",
                json!({"question": s("相談の内容")}),
                &["question"],
            ),
        ],
    }
}

pub(crate) fn arg_i64(args: &Value, k: &str) -> Result<i64, String> {
    args[k].as_i64().ok_or_else(|| format!("{k} が必要です"))
}

pub(crate) fn arg_str<'a>(args: &'a Value, k: &str) -> Result<&'a str, String> {
    args[k]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{k} が必要です"))
}

pub(crate) fn e(err: ccc2_board::Error) -> String {
    err.to_string()
}

fn msg(
    board: &Board,
    task: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
    r: Option<String>,
    notify: bool,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            task_id: task,
            kind,
            author: author.into(),
            body: body.into(),
            reference: r,
            notify_main: notify,
        })
        .map_err(e)
}

pub fn call(board: &Board, role: &Role, name: &str, args: &Value) -> Result<String, String> {
    let author = role.author();
    match (role, name) {
        // ---- Main session ----
        (Role::Main, "project_list") => projects(board),
        (Role::Main, "project_focus") => {
            let p = find_project(board, arg_str(args, "project")?)?;
            board.set_main_focus(p.id).map_err(e)?;
            Ok(format!(
                "Project「{}」（{}）を対象にしました。",
                p.name,
                p.location()
            ))
        }
        (Role::Main, "board_overview") => overview(board),
        (Role::Main, "task_get") => {
            let id = arg_i64(args, "task_id")?;
            focus_task(board, id);
            task_detail(board, id)
        }
        (Role::Main, "task_create") => {
            let new = NewTask {
                worktree: args["worktree"].as_bool().unwrap_or(false),
                base: args["base"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                depends_on: args["depends_on"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default(),
                permission_mode: args["permission_mode"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                created_by: author,
                ..NewTask::new(arg_str(args, "title")?, arg_str(args, "goal")?)
            };
            let (t, p) = create_in_project(
                board,
                arg_str(args, "project")?,
                args["cwd"].as_str().unwrap_or(""),
                new,
            )?;
            Ok(if p.is_remote() {
                format!(
                    "{} のタスク #{} を作成しました。リモートでの実行はまだ対応していないため、Task Agent は起動せず待機のままになります。",
                    p.name, t.id
                )
            } else {
                format!(
                    "{} のタスク #{} を作成しました。ccc2 が Task Agent を起動します。",
                    p.name, t.id
                )
            })
        }
        (Role::Main, "task_instruct") => {
            let t = board.get_task(arg_i64(args, "task_id")?).map_err(e)?;
            focus_task(board, t.id);
            let text = arg_str(args, "text")?;
            if t.state.is_finished() {
                return Err(format!("タスク #{} は{}です", t.id, t.state.label()));
            }
            msg(
                board,
                Some(t.id),
                MessageKind::Instruction,
                &author,
                text,
                None,
                false,
            )?;
            board
                .enqueue(
                    &t.agent_name(),
                    &format!("[ccc] Main session からの指示: {text}"),
                )
                .map_err(e)?;
            Ok("指示を送りました。".into())
        }
        (Role::Main, "task_cancel") => {
            let t = board.get_task(arg_i64(args, "task_id")?).map_err(e)?;
            focus_task(board, t.id);
            let reason = args["reason"].as_str().unwrap_or("");
            board
                .set_task_state(t.id, TaskState::Cancelled)
                .map_err(e)?;
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &format!("中止しました。{reason}"),
                None,
                false,
            )?;
            Ok(format!("タスク #{} を中止しました。", t.id))
        }
        (Role::Main, "answer") => {
            let q = board.get_message(arg_i64(args, "message_id")?).map_err(e)?;
            let text = arg_str(args, "text")?;
            msg(
                board,
                q.task_id,
                MessageKind::Answer,
                &author,
                text,
                Some(format!("msg:{}", q.id)),
                false,
            )?;
            if q.kind == MessageKind::Ask
                && let Some(tid) = q.task_id
            {
                let t = board.get_task(tid).map_err(e)?;
                if t.state == TaskState::NeedsDecision {
                    board.set_task_state(tid, TaskState::Running).map_err(e)?;
                }
                board
                    .enqueue(&t.agent_name(), &format!("[ccc] 相談への答え: {text}"))
                    .map_err(e)?;
            }
            Ok("答えを記録しました。".into())
        }
        (Role::Main, "note") => {
            let task = args["task_id"].as_i64();
            msg(
                board,
                task,
                MessageKind::System,
                &author,
                arg_str(args, "text")?,
                None,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Main, "stack_status") => stack(board),
        (Role::Main, "bundle_propose") => {
            let b = board
                .propose_bundle(&NewBundle {
                    repo: arg_str(args, "repo")?.into(),
                    title: arg_str(args, "title")?.into(),
                    note: args["note"].as_str().unwrap_or("").into(),
                    change_ids: args["change_ids"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_i64).collect())
                        .unwrap_or_default(),
                    auto: args["auto"].as_bool().unwrap_or(false),
                    created_by: author,
                })
                .map_err(e)?;
            Ok(if b.auto {
                format!(
                    "Bundle #{} を作成しました。承認なしで PR 用のブランチを作ります。",
                    b.id
                )
            } else {
                format!("Bundle #{} を提案しました。人間の承認を待ちます。", b.id)
            })
        }

        // ---- Task Agent ----
        (Role::Worker { task_id }, "my_task") => task_detail(board, *task_id),
        (Role::Worker { task_id }, "report_progress") => {
            msg(
                board,
                Some(*task_id),
                MessageKind::Progress,
                &author,
                arg_str(args, "text")?,
                None,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Worker { task_id }, "report_done") => {
            let summary = arg_str(args, "summary")?;
            let path = args["result_path"].as_str().filter(|s| !s.is_empty());
            board.set_task_result(*task_id, summary, path).map_err(e)?;
            board.set_task_state(*task_id, TaskState::Done).map_err(e)?;
            let body = match path {
                Some(p) => format!("{summary}\n（詳細: {p}）"),
                None => summary.to_string(),
            };
            msg(
                board,
                Some(*task_id),
                MessageKind::Report,
                &author,
                &body,
                None,
                true,
            )?;
            Ok("完了を報告しました。この後の指示が無ければ、ここで作業を終えてください。".into())
        }
        (Role::Worker { task_id }, "report_failed") => {
            let reason = arg_str(args, "reason")?;
            board.set_task_result(*task_id, reason, None).map_err(e)?;
            board
                .set_task_state(*task_id, TaskState::Failed)
                .map_err(e)?;
            msg(
                board,
                Some(*task_id),
                MessageKind::Failure,
                &author,
                reason,
                None,
                true,
            )?;
            Ok("失敗を報告しました。".into())
        }
        (Role::Worker { task_id }, "ask") => {
            let q = msg(
                board,
                Some(*task_id),
                MessageKind::Ask,
                &author,
                arg_str(args, "question")?,
                None,
                true,
            )?;
            board
                .set_task_state(*task_id, TaskState::NeedsDecision)
                .map_err(e)?;
            Ok(format!(
                "相談 #{} を送りました。答えは入力として届きます。それまで待ってください。",
                q.id
            ))
        }
        _ => Err(format!("この役割では使えない道具です: {name}")),
    }
}

pub(crate) fn find_project(board: &Board, name: &str) -> Result<Project, String> {
    board.find_project(name).map_err(|_| {
        let names: Vec<String> = board
            .list_projects()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name)
            .collect();
        if names.is_empty() {
            format!(
                "Project「{name}」はありません。Project がまだ 1 つもないので、ccc2 の画面で作るよう人間に頼んでください。"
            )
        } else {
            format!(
                "Project「{name}」はありません。あるのは {} です。",
                names.join(", ")
            )
        }
    })
}

/// Project の中にタスクを作り、その Project を Main session の対象にする。
/// 接続先・作業ディレクトリ（`cwd` は Project の中の相対・絶対パス。空なら Project のディレクトリ）・
/// Project は、ここで Project から決める。
pub(crate) fn create_in_project(
    board: &Board,
    project: &str,
    cwd: &str,
    new: NewTask,
) -> Result<(Task, Project), String> {
    let p = find_project(board, project)?;
    let new = NewTask {
        machine: p.host.clone(),
        cwd: resolve_cwd(&p, cwd)?,
        project_id: Some(p.id),
        ..new
    };
    let t = board.create_task(&new).map_err(e)?;
    let _ = board.set_main_focus(p.id);
    Ok((t, p))
}

/// タスクの作業ディレクトリを Project のディレクトリから決める。
pub(crate) fn resolve_cwd(p: &Project, cwd: &str) -> Result<String, String> {
    let cwd = cwd.trim();
    let base = p.dir.trim_end_matches('/');
    if cwd.is_empty() || cwd == "." {
        return Ok(p.dir.clone());
    }
    if cwd.starts_with('/') || cwd.starts_with('~') {
        let inside = cwd == base || cwd.starts_with(&format!("{base}/"));
        if !inside {
            return Err(format!(
                "cwd {cwd} は Project「{}」のディレクトリ（{}）の外です",
                p.name, p.dir
            ));
        }
        return Ok(cwd.to_string());
    }
    if cwd.split('/').any(|c| c == "..") {
        return Err("cwd に .. は使えません".into());
    }
    Ok(format!("{base}/{cwd}"))
}

/// タスクに触ったら、その Project を Main session の対象にする。
fn focus_task(board: &Board, task_id: i64) {
    if let Ok(Task {
        project_id: Some(p),
        ..
    }) = board.get_task(task_id)
    {
        let _ = board.set_main_focus(p);
    }
}

fn project_name(board: &Board, t: &Task) -> String {
    t.project_id
        .and_then(|p| board.get_project(p).ok())
        .map(|p| p.name)
        .unwrap_or_else(|| "（Project なし）".into())
}

fn projects(board: &Board) -> Result<String, String> {
    let ps = board.list_projects().map_err(e)?;
    if ps.is_empty() {
        return Ok("Project はまだありません。ccc2 の画面で作るよう人間に頼んでください。".into());
    }
    let tasks = board.list_tasks().map_err(e)?;
    let focus = board.main_focus().map_err(e)?.map(|(p, _)| p.id);
    let mut out = String::from("## Project\n");
    for p in ps {
        let active = tasks
            .iter()
            .filter(|t| t.project_id == Some(p.id) && !t.state.is_finished())
            .count();
        out.push_str(&format!(
            "- {}{}: {}（{}、進行中のタスク {active} 件）\n",
            p.name,
            if focus == Some(p.id) {
                "（今の対象）"
            } else {
                ""
            },
            p.location(),
            if p.is_remote() {
                "リモート・実行は未対応"
            } else {
                "ローカル"
            }
        ));
    }
    Ok(out)
}

pub(crate) fn overview(board: &Board) -> Result<String, String> {
    let tasks = board.list_tasks().map_err(e)?;
    let mut out = String::new();
    if let Some((p, _)) = board.main_focus().map_err(e)? {
        out.push_str(&format!(
            "今の対象の Project: {}（{}）\n\n",
            p.name,
            p.location()
        ));
    }
    let active: Vec<_> = tasks.iter().filter(|t| !t.state.is_finished()).collect();
    out.push_str(&format!("## 進行中のタスク（{} 件）\n", active.len()));
    for t in &active {
        out.push_str(&format!(
            "- {} #{} [{}] {}（{}）\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            t.title,
            t.effective_dir()
        ));
    }
    let finished: Vec<_> = tasks
        .iter()
        .filter(|t| t.state.is_finished())
        .take(20)
        .collect();
    out.push_str("\n## 終わったタスク（新しい順に最大 20 件）\n");
    for t in &finished {
        let s = t
            .summary
            .as_deref()
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("");
        out.push_str(&format!(
            "- {} #{} [{}] {} — {}\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            t.title,
            s
        ));
    }
    let pending = board.pending_main_notifications().map_err(e)?;
    if !pending.is_empty() {
        out.push_str("\n## まだ知らせていない報告・相談\n");
        for m in pending {
            let task = m.task_id.map(|t| format!(" task #{t}")).unwrap_or_default();
            out.push_str(&format!(
                "- msg #{} [{}]{task}: {}\n",
                m.id,
                m.kind.label(),
                ccc2_board::text::first_line(&m.body, 80)
            ));
        }
    }
    let changes = board.list_changes().map_err(e)?;
    let stacked = changes
        .iter()
        .filter(|c| c.state == ChangeState::Stacked)
        .count();
    out.push_str(&format!(
        "\n## 変更スタック: 積み上げ中の Change {} 件（詳細は stack_status）\n",
        stacked
    ));
    Ok(out)
}

pub(crate) fn task_detail(board: &Board, id: i64) -> Result<String, String> {
    let t = board.get_task(id).map_err(e)?;
    let mut out = format!(
        "# タスク #{} {}\n- Project: {}\n- 状態: {}\n- 作業ディレクトリ: {}{}\n- 担当: {}\n",
        t.id,
        t.title,
        project_name(board, &t),
        t.state.label(),
        t.effective_dir(),
        t.machine
            .as_deref()
            .map(|h| format!("（接続先 {h}）"))
            .unwrap_or_default(),
        t.agent.as_deref().unwrap_or("（未起動）")
    );
    if let Some(b) = &t.branch {
        out.push_str(&format!("- ブランチ: {b}\n"));
    }
    if !t.depends_on.is_empty() {
        out.push_str(&format!("- 依存: {:?}\n", t.depends_on));
    }
    out.push_str(&format!("\n## 目的\n{}\n", t.goal));
    if let Some(s) = &t.summary {
        out.push_str(&format!("\n## 結果\n{s}\n"));
    }
    out.push_str("\n## やり取り\n");
    for m in board.messages_for_task(id).map_err(e)? {
        out.push_str(&format!(
            "- msg #{} [{}] {}: {}\n",
            m.id,
            m.kind.label(),
            m.author,
            m.body
        ));
    }
    Ok(out)
}

fn stack(board: &Board) -> Result<String, String> {
    let mut out = String::from("## Change\n");
    for c in board.list_changes().map_err(e)? {
        let conflict = c
            .conflict
            .as_deref()
            .map(|x| format!(" ⚠ 衝突: {x}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- change #{} [{}] {} ({}repo {}, branch {}){}\n",
            c.id,
            c.state.label(),
            c.title,
            c.task_id
                .map(|t| format!("task #{t}, "))
                .unwrap_or_default(),
            c.repo,
            c.branch,
            conflict
        ));
    }
    out.push_str("\n## Bundle\n");
    for b in board.list_bundles().map_err(e)? {
        out.push_str(&format!(
            "- bundle #{} [{}] {} changes={:?} branch={}\n",
            b.id,
            b.state.label(),
            b.title,
            b.change_ids,
            b.branch.as_deref().unwrap_or("-")
        ));
    }
    Ok(out)
}
