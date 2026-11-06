use ccc2_board::{
    Board, ChangeState, Epic, EpicState, Message, MessageKind, NewBundle, NewEpic, NewMessage,
    Project,
};
use serde_json::{Value, json};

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

    pub fn instructions(&self) -> &'static str {
        match self {
            Role::Main => {
                "あなたは ccc2 の Main session（司令塔）です。人間の依頼を目標の単位（Epic）に分け、epic_create で Task Board に登録してください。\
                 Epic には Epic Agent が 1 体付き、Epic の中の作業（Task）への分け方と進め方は Epic Agent が決めます。あなたは Epic の管理・Task の状況の確認・指示を受け持ちます。\
                 Epic Agent が完了を報告したら、成果を確認して epic_close で閉じてください（閉じると変更スタックに積まれます）。\
                 Epic Agent とは直接話さず、Task Board を介してやり取りします。[ccc] で始まる入力は Task Board からの知らせです。\
                 作業はすべて Project（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）の中で行います。\
                 依頼を受けたら、まず対象の Project を決めて project_focus で宣言してください（project_list で一覧を見られます）。\
                 人間は「web の #11」（Epic）や「#11.3」（Epic 11 の 3 番目の Task）のように指すことがあります（Epic の番号は Project をまたいだ通し番号）。\
                 どの Project か決められないときは、推測せずに人間に尋ねてください。Project を作るのは人間です（ccc2 の画面で作ります）。"
            }
            Role::Worker { .. } => {
                "あなたは ccc2 の Epic Agent です。my_epic で担当の Epic を確認し、作業してください。\
                 Epic の中の作業は task_add で Task に分け、task_update で状態と再開の情報を更新します。進め方（サブエージェントで並べるか、順に進めるか）は任せます。\
                 ただし同じ worktree を使うので、並べてよいのは触るファイルが重ならない作業だけです。\
                 区切りでは epic_handoff に、作業を再開するのに必要十分な情報を書き残してください。\
                 区切りで report_progress、終わったら report_done（報告するだけ。閉じるのは Main session）、続けられなければ report_failed、判断に迷ったら ask を使ってください。"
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
                "Project（作業の対象）の一覧と、それぞれの進行中の Epic の数を読む。",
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
                "Task Board の全体（Epic の一覧と状態、要判断、変更スタック）を読む。",
                json!({}),
                &[],
            ),
            tool(
                "epic_get",
                "Epic の詳細と、やり取りの履歴を読む。",
                json!({"epic_id": int("Epic 番号")}),
                &["epic_id"],
            ),
            tool(
                "epic_create",
                "Project の中に Epic を作り、Epic Agent に割り当てる（ccc2 が自動で起動する）。Epic は専用の git worktree で動く（git で管理していない Project はその場で）。",
                json!({
                    "project": s("Project の名前"),
                    "title": s("短いタイトル"),
                    "goal": s("目的・完了条件・注意点。Epic Agent への指示になる"),
                    "cwd": s("作業ディレクトリ。省略時は Project のディレクトリ。相対パスなら Project のディレクトリから。絶対パスなら Project のディレクトリの中に限る"),
                    "base": s("worktree の起点。省略時は作業ディレクトリの HEAD。epic:<番号> でその Epic の成果の上に積む"),
                    "depends_on": {"type": "array", "items": {"type": "integer"}, "description": "先に完了している必要がある Epic "},
                    "permission_mode": s("claude の権限モード（default / acceptEdits / plan など）。省略時は設定どおり"),
                }),
                &["project", "title", "goal"],
            ),
            tool(
                "epic_instruct",
                "作業中の Epic Agent に追加の指示を送る。特定の Task についてなら task に「11.3」のように番号を書く。",
                json!({"epic_id": int("Epic 番号"), "text": s("指示"), "task": s("対象の Task（任意。例: 11.3）")}),
                &["epic_id", "text"],
            ),
            tool(
                "epic_close",
                "Epic Agent が完了を報告した Epic を、成果を確認したうえで閉じる。閉じると成果が変更スタックに積まれ、Epic Agent は止まる。",
                json!({"epic_id": int("Epic の番号"), "note": s("閉じるときの記録（任意）")}),
                &["epic_id"],
            ),
            tool(
                "task_add",
                "Epic に作業（Task）を足す。Epic Agent にも知らせる。",
                json!({"epic_id": int("Epic の番号"), "title": s("短いタイトル"), "detail": s("内容（任意）")}),
                &["epic_id", "title"],
            ),
            tool(
                "epic_cancel",
                "Epic を中止する（Epic Agent も止まる）。",
                json!({"epic_id": int("Epic 番号"), "reason": s("理由")}),
                &["epic_id"],
            ),
            tool(
                "answer",
                "質問や相談（message_id）に答える。人間の質問への答えは Task Board に表示され、Epic Agent の相談への答えはその Epic Agent に届く。",
                json!({"message_id": int("質問・相談のメッセージ番号"), "text": s("答え")}),
                &["message_id", "text"],
            ),
            tool(
                "note",
                "Task Board に記録を残す（人間への報告など）。",
                json!({"text": s("内容"), "epic_id": int("関係する Epic （任意）")}),
                &["text"],
            ),
            tool(
                "change_resolve",
                "変更スタックで衝突した Change の、競合を解消する Epic を作る。統合ツリー（先に積まれた変更を合わせたもの）の上で元の Change を合わせる途中の worktree を用意し、Epic Agent が衝突を直す。終わると元の Change が更新される。",
                json!({"change_id": int("Change の番号"), "note": s("Epic Agent への補足（どちらを優先するかなど。任意）")}),
                &["change_id"],
            ),
            tool(
                "worktree_cleanup",
                "終わった Epic の worktree を片付ける（コミットされていないファイルが残っていても消す。ブランチと Change は残る）。残ったファイルの扱いを決めてから使う。",
                json!({"epic_id": int("Epic 番号")}),
                &["epic_id"],
            ),
            tool(
                "stack_status",
                "変更スタック（Epic の成果の Change と、PR 単位の Bundle）を読む。",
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
                "my_epic",
                "担当 Epic の内容と、これまでのやり取りを読む。",
                json!({}),
                &[],
            ),
            tool(
                "task_add",
                "Epic の中に作業（Task）を足す。番号（#<Epic>.<連番>）が返る。",
                json!({"title": s("短いタイトル"), "detail": s("内容（任意）")}),
                &["title"],
            ),
            tool(
                "task_update",
                "Task の状態（todo / doing / done / dropped）・内容・再開の情報を更新する。指定しない項目は変えない。",
                json!({
                    "task": s("Task の番号（例: 3 または 11.3）"),
                    "state": s("todo / doing / done / dropped"),
                    "title": s("タイトル"),
                    "detail": s("内容"),
                    "handoff": s("この Task を再開するのに必要十分な情報"),
                }),
                &["task"],
            ),
            tool(
                "epic_handoff",
                "Epic を再開するのに必要十分な情報（今どこまで進んだか・次に何をするか・注意点）を書き残す。区切りごとに書き直す。",
                json!({"text": s("内容")}),
                &["text"],
            ),
            tool(
                "change_checkpoint",
                "ここまでの成果を、区切りの Change として先に変更スタックに積む（長い Epic の途中で PR にしたいとき）。残りは Epic を閉じたときに別の Change になる。",
                json!({"title": s("この区切りのタイトル")}),
                &["title"],
            ),
            tool(
                "report_progress",
                "進み具合を伝える（Main session には知らせない軽い連絡）。",
                json!({"text": s("内容"), "task": s("関係する Task（任意。例: 3）")}),
                &["text"],
            ),
            tool(
                "report_done",
                "Epic の作業が終わったことを報告する（状態は「確認待ち」になる。閉じるのは Main session）。成果の要約と、詳しい報告を書いたファイルがあればその場所を渡す。",
                json!({"summary": s("成果の要約"), "result_path": s("詳しい報告のファイル（任意）")}),
                &["summary"],
            ),
            tool(
                "report_failed",
                "Epic を続けられないことを報告する。",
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

/// 「3」「11.3」「#11.3」を、この Epic の Task の番号にする。
fn task_seq(epic_id: i64, s: &str) -> Result<i64, String> {
    let s = s.trim().trim_start_matches('#');
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    match Board::parse_task_ref(s) {
        Some((e, n)) if e == epic_id => Ok(n),
        Some((e, _)) => Err(format!("#{e}.x は Epic #{epic_id} の Task ではありません")),
        None => Err(format!("Task の番号が読めません: {s}")),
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
    epic: Option<i64>,
    kind: MessageKind,
    author: &str,
    body: &str,
    r: Option<String>,
    notify: bool,
) -> Result<Message, String> {
    board
        .add_message(&NewMessage {
            epic_id: epic,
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
        (Role::Main, "epic_get") => {
            let id = arg_i64(args, "epic_id")?;
            focus_epic(board, id);
            epic_detail(board, id)
        }
        (Role::Main, "epic_create") => {
            let new = NewEpic {
                worktree: true,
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
                ..NewEpic::new(arg_str(args, "title")?, arg_str(args, "goal")?)
            };
            let (t, p) = create_in_project(
                board,
                arg_str(args, "project")?,
                args["cwd"].as_str().unwrap_or(""),
                new,
            )?;
            Ok(if p.is_remote() {
                format!(
                    "{} の Epic #{} を作成しました。リモートでの実行はまだ対応していないため、Epic Agent は起動せず待機のままになります。",
                    p.name, t.id
                )
            } else {
                format!(
                    "{} の Epic #{} を作成しました。ccc2 が Epic Agent を起動します。",
                    p.name, t.id
                )
            })
        }
        (Role::Main, "epic_instruct") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let text = arg_str(args, "text")?;
            if t.state.is_finished() {
                return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
            }
            let task = match args["task"].as_str().filter(|s| !s.trim().is_empty()) {
                Some(s) => Some(board.get_task(t.id, task_seq(t.id, s)?).map_err(e)?),
                None => None,
            };
            msg(
                board,
                Some(t.id),
                MessageKind::Instruction,
                &author,
                text,
                task.as_ref()
                    .map(|x| format!("task:{}.{}", x.epic_id, x.seq)),
                false,
            )?;
            let about = task
                .as_ref()
                .map(|x| format!("（Task {}「{}」について）", x.label(), x.title))
                .unwrap_or_default();
            board
                .enqueue(
                    &t.agent_name(),
                    &format!("[ccc] Main session からの指示{about}: {text}"),
                )
                .map_err(e)?;
            // 確認待ちの Epic に指示したら、作業に戻す
            if t.state == EpicState::Reported {
                board.set_epic_state(t.id, EpicState::Running).map_err(e)?;
            }
            Ok("指示を送りました。".into())
        }
        (Role::Main, "epic_close") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            if t.state.is_finished() {
                return Err(format!("Epic #{} は既に{}です", t.id, t.state.label()));
            }
            let open = board
                .list_tasks(t.id)
                .map_err(e)?
                .into_iter()
                .filter(|x| !x.state.is_closed())
                .count();
            board.set_epic_state(t.id, EpicState::Done).map_err(e)?;
            let note = args["note"].as_str().unwrap_or("").trim();
            msg(
                board,
                Some(t.id),
                MessageKind::System,
                &author,
                &format!(
                    "Main session が Epic を閉じました。{note}{}",
                    if open > 0 {
                        format!("（終わっていない Task が {open} 件ありました）")
                    } else {
                        String::new()
                    }
                ),
                None,
                false,
            )?;
            Ok(format!(
                "Epic #{} を閉じました。成果は変更スタックに積まれ、Epic Agent は止まります。",
                t.id
            ))
        }
        (Role::Main, "task_add") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            if t.state.is_finished() {
                return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
            }
            let task = board
                .add_task(
                    t.id,
                    arg_str(args, "title")?,
                    args["detail"].as_str().unwrap_or(""),
                    &author,
                )
                .map_err(e)?;
            board
                .enqueue(
                    &t.agent_name(),
                    &format!(
                        "[ccc] Main session が Task {}「{}」を足しました。my_epic で確認してください。",
                        task.label(),
                        task.title
                    ),
                )
                .map_err(e)?;
            Ok(format!(
                "Task {} を足し、Epic Agent に知らせました。",
                task.label()
            ))
        }
        (Role::Main, "epic_cancel") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            focus_epic(board, t.id);
            let reason = args["reason"].as_str().unwrap_or("");
            board
                .set_epic_state(t.id, EpicState::Cancelled)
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
            Ok(format!("Epic #{} を中止しました。", t.id))
        }
        (Role::Main, "answer") => {
            let q = board.get_message(arg_i64(args, "message_id")?).map_err(e)?;
            let text = arg_str(args, "text")?;
            msg(
                board,
                q.epic_id,
                MessageKind::Answer,
                &author,
                text,
                Some(format!("msg:{}", q.id)),
                false,
            )?;
            if q.kind == MessageKind::Ask
                && let Some(tid) = q.epic_id
            {
                let t = board.get_epic(tid).map_err(e)?;
                if t.state == EpicState::NeedsDecision {
                    board.set_epic_state(tid, EpicState::Running).map_err(e)?;
                }
                board
                    .enqueue(&t.agent_name(), &format!("[ccc] 相談への答え: {text}"))
                    .map_err(e)?;
            }
            Ok("答えを記録しました。".into())
        }
        (Role::Main, "note") => {
            let epic = args["epic_id"].as_i64();
            msg(
                board,
                epic,
                MessageKind::System,
                &author,
                arg_str(args, "text")?,
                None,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Main, "stack_status") => stack(board),
        (Role::Main, "change_resolve") => change_resolve(board, args, author),
        (Role::Main, "worktree_cleanup") => {
            let t = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
            if !t.state.is_finished() {
                return Err(format!("Epic #{} はまだ{}です", t.id, t.state.label()));
            }
            if t.workdir.is_none() {
                return Err(format!("Epic #{} には worktree がありません", t.id));
            }
            board
                .set_meta(&format!("worktree_cleanup:{}", t.id), "1")
                .map_err(e)?;
            Ok(format!(
                "Epic #{} の worktree の片付けを頼みました（ccc2 が数秒のうちに消します）。",
                t.id
            ))
        }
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

        // ---- Epic Agent ----
        (Role::Worker { epic_id }, "my_epic") => epic_detail(board, *epic_id),
        (Role::Worker { epic_id }, "task_add") => {
            let t = board
                .add_task(
                    *epic_id,
                    arg_str(args, "title")?,
                    args["detail"].as_str().unwrap_or(""),
                    &author,
                )
                .map_err(e)?;
            Ok(format!("Task {} を足しました。", t.label()))
        }
        (Role::Worker { epic_id }, "task_update") => {
            let seq = task_seq(*epic_id, arg_str(args, "task")?)?;
            let state = match args["state"].as_str().filter(|s| !s.is_empty()) {
                Some(s) => Some(ccc2_board::TaskState::parse(s).ok_or_else(|| {
                    format!("state は todo / doing / done / dropped のどれかです: {s}")
                })?),
                None => None,
            };
            let opt = |k: &str| args[k].as_str().map(str::to_string);
            let t = board
                .update_task(
                    *epic_id,
                    seq,
                    &ccc2_board::TaskUpdate {
                        state,
                        title: opt("title"),
                        detail: opt("detail"),
                        handoff: opt("handoff"),
                    },
                )
                .map_err(e)?;
            Ok(format!(
                "Task {} を更新しました（{}）。",
                t.label(),
                t.state.label()
            ))
        }
        (Role::Worker { epic_id }, "epic_handoff") => {
            board
                .set_epic_handoff(*epic_id, arg_str(args, "text")?)
                .map_err(e)?;
            Ok("再開のための情報を書き残しました。".into())
        }
        (Role::Worker { epic_id }, "change_checkpoint") => {
            board
                .set_meta(&format!("checkpoint:{epic_id}"), arg_str(args, "title")?)
                .map_err(e)?;
            Ok("区切りの Change を積むよう ccc2 に頼みました（未コミットの変更もコミットします）。".into())
        }
        (Role::Worker { epic_id }, "report_progress") => {
            let r = match args["task"].as_str().filter(|s| !s.trim().is_empty()) {
                Some(t) => Some(format!("task:{epic_id}.{}", task_seq(*epic_id, t)?)),
                None => None,
            };
            msg(
                board,
                Some(*epic_id),
                MessageKind::Progress,
                &author,
                arg_str(args, "text")?,
                r,
                false,
            )?;
            Ok("記録しました。".into())
        }
        (Role::Worker { epic_id }, "report_done") => {
            let summary = arg_str(args, "summary")?;
            let path = args["result_path"].as_str().filter(|s| !s.is_empty());
            let open: Vec<String> = board
                .list_tasks(*epic_id)
                .map_err(e)?
                .iter()
                .filter(|t| !t.state.is_closed())
                .map(|t| t.label())
                .collect();
            if !open.is_empty() {
                return Err(format!(
                    "終わっていない Task があります: {}。task_update で done か dropped にしてから報告してください。",
                    open.join(", ")
                ));
            }
            board.set_epic_result(*epic_id, summary, path).map_err(e)?;
            board
                .set_epic_state(*epic_id, EpicState::Reported)
                .map_err(e)?;
            let body = match path {
                Some(p) => format!("{summary}\n（詳細: {p}）"),
                None => summary.to_string(),
            };
            msg(
                board,
                Some(*epic_id),
                MessageKind::Report,
                &author,
                &body,
                None,
                true,
            )?;
            Ok("完了を報告しました。Main session が確認して閉じます。追加の指示が来たら続けてください。".into())
        }
        (Role::Worker { epic_id }, "report_failed") => {
            let reason = arg_str(args, "reason")?;
            board.set_epic_result(*epic_id, reason, None).map_err(e)?;
            board
                .set_epic_state(*epic_id, EpicState::Failed)
                .map_err(e)?;
            msg(
                board,
                Some(*epic_id),
                MessageKind::Failure,
                &author,
                reason,
                None,
                true,
            )?;
            Ok("失敗を報告しました。".into())
        }
        (Role::Worker { epic_id }, "ask") => {
            let q = msg(
                board,
                Some(*epic_id),
                MessageKind::Ask,
                &author,
                arg_str(args, "question")?,
                None,
                true,
            )?;
            board
                .set_epic_state(*epic_id, EpicState::NeedsDecision)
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

/// 衝突した Change の競合を解消する Epic を作る。元の Change の Epic と同じ Project に作る。
fn change_resolve(board: &Board, args: &Value, author: String) -> Result<String, String> {
    let c = board.get_change(arg_i64(args, "change_id")?).map_err(e)?;
    if c.conflict.is_none() {
        return Err(format!("Change #{} は衝突していません", c.id));
    }
    let orig = c
        .epic_id
        .and_then(|t| board.get_epic(t).ok())
        .ok_or_else(|| format!("Change #{} の Epic が見つかりません", c.id))?;
    let project = orig
        .project_id
        .and_then(|p| board.get_project(p).ok())
        .ok_or_else(|| format!("Epic #{} は Project に属していません", orig.id))?;
    let base = format!("resolve:{}", c.id);
    if let Some(t) = board
        .list_epics()
        .map_err(e)?
        .into_iter()
        .find(|t| t.base.as_deref() == Some(base.as_str()) && !t.state.is_finished())
    {
        return Err(format!(
            "Change #{} の競合の解消は、Epic #{} が進めています",
            c.id, t.id
        ));
    }
    let note = args["note"].as_str().unwrap_or("").trim();
    let goal = format!(
        "変更スタックの Change #{}「{}」（Epic #{} の成果）が、先に積まれた変更と衝突しました（{}）。\n\
         この worktree は統合ツリー（先に積まれた変更を合わせたもの）から作ってあり、Change #{} の変更を合わせる途中（git merge の途中）です。\n\
         衝突を解消して、両方の変更の意図が生きるようにしてください。終わったら git commit でコミットして report_done で報告してください。\n\
         どちらの変更を優先するかなど、意味の判断が要るときは ask で相談してください。{}",
        c.id,
        c.title,
        orig.id,
        c.conflict.as_deref().unwrap_or(""),
        c.id,
        if note.is_empty() {
            String::new()
        } else {
            format!("\n\n補足: {note}")
        }
    );
    let new = NewEpic {
        worktree: true,
        base: Some(base),
        cwd: orig.cwd.clone(),
        created_by: author,
        ..NewEpic::new(format!("Change #{} の競合を解消: {}", c.id, c.title), goal)
    };
    let (t, _) = create_in_project(board, &project.name, &orig.cwd, new)?;
    Ok(format!(
        "{} の Epic #{} として、Change #{} の競合の解消を始めます。終わると Change #{} が更新されます。",
        project.name, t.id, c.id, c.id
    ))
}

/// Project の中に Epic を作り、その Project を Main session の対象にする。
/// 接続先・作業ディレクトリ（`cwd` は Project の中の相対・絶対パス。空なら Project のディレクトリ）・
/// Project は、ここで Project から決める。
pub(crate) fn create_in_project(
    board: &Board,
    project: &str,
    cwd: &str,
    new: NewEpic,
) -> Result<(Epic, Project), String> {
    let p = find_project(board, project)?;
    let new = NewEpic {
        machine: p.host.clone(),
        cwd: resolve_cwd(&p, cwd)?,
        project_id: Some(p.id),
        ..new
    };
    let t = board.create_epic(&new).map_err(e)?;
    let _ = board.set_main_focus(p.id);
    Ok((t, p))
}

/// Epic の作業ディレクトリを Project のディレクトリから決める。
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

/// Epic に触ったら、その Project を Main session の対象にする。
fn focus_epic(board: &Board, epic_id: i64) {
    if let Ok(Epic {
        project_id: Some(p),
        ..
    }) = board.get_epic(epic_id)
    {
        let _ = board.set_main_focus(p);
    }
}

fn project_name(board: &Board, t: &Epic) -> String {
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
    let epics = board.list_epics().map_err(e)?;
    let focus = board.main_focus().map_err(e)?.map(|(p, _)| p.id);
    let mut out = String::from("## Project\n");
    for p in ps {
        let active = epics
            .iter()
            .filter(|t| t.project_id == Some(p.id) && !t.state.is_finished())
            .count();
        out.push_str(&format!(
            "- {}{}: {}（{}、進行中の Epic {active} 件）\n",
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
        if !p.shared.is_empty() {
            out.push_str(&format!(
                "  - 共有するディレクトリ（生成物の出力先。worktree から本来の場所につながる）: {}\n",
                p.shared.join(", ")
            ));
        }
        if !p.copied.is_empty() {
            out.push_str(&format!(
                "  - 複製するファイル（worktree に複製する）: {}\n",
                p.copied.join(", ")
            ));
        }
    }
    Ok(out)
}

pub(crate) fn overview(board: &Board) -> Result<String, String> {
    let epics = board.list_epics().map_err(e)?;
    let mut out = String::new();
    if let Some((p, _)) = board.main_focus().map_err(e)? {
        out.push_str(&format!(
            "今の対象の Project: {}（{}）\n\n",
            p.name,
            p.location()
        ));
    }
    let active: Vec<_> = epics.iter().filter(|t| !t.state.is_finished()).collect();
    out.push_str(&format!("## 進行中の Epic （{} 件）\n", active.len()));
    for t in &active {
        let tasks = board.list_tasks(t.id).map_err(e)?;
        let done = tasks.iter().filter(|x| x.state.is_closed()).count();
        out.push_str(&format!(
            "- {} #{} [{}] {}（Task {done}/{}、{}）\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            t.title,
            tasks.len(),
            t.effective_dir()
        ));
    }
    let finished: Vec<_> = epics
        .iter()
        .filter(|t| t.state.is_finished())
        .take(20)
        .collect();
    out.push_str("\n## 終わった Epic （新しい順に最大 20 件）\n");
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
            let epic = m.epic_id.map(|t| format!(" epic #{t}")).unwrap_or_default();
            out.push_str(&format!(
                "- msg #{} [{}]{epic}: {}\n",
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

pub(crate) fn epic_detail(board: &Board, id: i64) -> Result<String, String> {
    let t = board.get_epic(id).map_err(e)?;
    let mut out = format!(
        "# Epic #{} {}\n- Project: {}\n- 状態: {}\n- 作業ディレクトリ: {}{}\n- 担当: {}\n",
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
    let tasks = board.list_tasks(id).map_err(e)?;
    out.push_str(&format!("\n## Task（{} 件）\n", tasks.len()));
    for x in &tasks {
        out.push_str(&format!(
            "- {} [{}] {}\n",
            x.label(),
            x.state.label(),
            x.title
        ));
        if !x.detail.is_empty() {
            out.push_str(&format!("  - 内容: {}\n", x.detail.replace('\n', " ")));
        }
        if !x.handoff.is_empty() {
            out.push_str(&format!(
                "  - 再開の情報: {}\n",
                x.handoff.replace('\n', " ")
            ));
        }
    }
    if !t.handoff.is_empty() {
        out.push_str(&format!(
            "\n## 再開のための情報（handoff）\n{}\n",
            t.handoff
        ));
    }
    out.push_str("\n## やり取り\n");
    for m in board.messages_for_epic(id).map_err(e)? {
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
            c.epic_id
                .map(|t| format!("epic #{t}, "))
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
