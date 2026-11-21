//! Main session の道具。

use super::args::*;
use super::format::*;
use super::{Seen, atomic, e, record, record_ref};
use ccc2_board::{
    Board, BundleMode, Epic, EpicState, MessageKind, NewBundle, NewEpic, NewProject, NewTask,
    Priority, Project, TaskState,
};
use serde_json::Value;

pub(super) fn project_focus(board: &Board, seen: &Seen, args: &Value) -> Result<String, String> {
    let p = find_project(board, arg_str(args, "project")?)?;
    board.set_main_focus(p.id).map_err(e)?;
    // 追加の指示の全文は、この会話で初めてか、前に返した後に変わったときだけ返す
    let extra = if p.instructions.trim().is_empty() {
        String::new()
    } else if seen.instructions_changed(p.id, p.instructions.trim()) {
        project_instructions(&p)
    } else {
        format!(
            "この Project の追加の指示（{} 文字）は、この会話で前に返したものから変わっていません。",
            p.instructions.trim().chars().count()
        )
    };
    Ok(format!(
        "Project「{}」（{}）を対象にしました。{extra}",
        p.name,
        p.location(),
    ))
}

pub(super) fn epic_get(board: &Board, seen: &Seen, args: &Value) -> Result<String, String> {
    let id = arg_i64(args, "epic_id")?;
    let view = View::parse(args)?;
    focus_epic(board, id);
    // 確認用の形では、この会話で前に epic_get で返したやり取りを省く
    let last = board
        .messages_for_epic(id)
        .map_err(e)?
        .iter()
        .map(|m| m.id)
        .max()
        .unwrap_or(0);
    let since = seen.swap_epic_messages(id, last);
    epic_detail(board, id, view, since)
}

pub(super) fn epic_create(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let new = NewEpic {
        base: args["base"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        base_branch: args["branch"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        depends_on: arg_i64_list(args, "depends_on"),
        permission_mode: args["permission_mode"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        criteria: arg_criteria(args)?,
        priority: arg_priority(args)?.unwrap_or(Priority::Normal),
        created_by: author.into(),
        ..NewEpic::new(arg_str(args, "title")?, arg_str(args, "goal")?)
    };
    let (epic, p) = create_in_project(
        board,
        arg_str(args, "project")?,
        args["cwd"].as_str().unwrap_or(""),
        new,
    )?;
    let extra = if p.instructions.trim().is_empty() {
        ""
    } else {
        "\nこの Project の追加の指示（project_focus で全文を読めます）も Epic Agent に渡ります。"
    };
    Ok(if p.is_remote() {
        format!(
            "{} の Epic #{} を作成しました。リモートでの実行はまだ対応していないため、Epic Agent は起動せず待機のままになります。{extra}",
            p.name, epic.id
        )
    } else {
        format!(
            "{} の Epic #{} を作成しました。ccc2 が Epic Agent を起動します。{}{extra}",
            p.name,
            epic.id,
            match epic.known_base_branch() {
                Some(b) => format!("基準のブランチ（分岐元・マージ先）は {b} です。"),
                None => match epic.base.as_deref().and_then(|b| b.strip_prefix("epic:")) {
                    Some(n) => format!(
                        "基準のブランチ（分岐元・マージ先）は Epic #{n} のものを受け継ぎます。"
                    ),
                    None =>
                        "基準のブランチ（分岐元・マージ先）は本体の今のブランチになります。".into(),
                },
            }
        )
    })
}

pub(super) fn epic_update(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = focused_epic(board, args)?;
    let mut done = vec![];
    if let Some(title) = opt_str(args, "title") {
        board.set_epic_title(epic.id, title).map_err(e)?;
        done.push(format!("タイトルを「{}」に", title.trim()));
    }
    if let Some(p) = arg_priority(args)? {
        board.set_epic_priority(epic.id, p).map_err(e)?;
        done.push(format!("優先度を{}に", p.label()));
    }
    if done.is_empty() {
        return Err("変える項目（title / priority）がありません".into());
    }
    record(
        board,
        Some(epic.id),
        MessageKind::System,
        author,
        &format!("{}しました。", done.join("、")),
    )?;
    Ok(format!("Epic #{} の{}しました。", epic.id, done.join("、")))
}

pub(super) fn criterion_add(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = focused_epic(board, args)?;
    let c = board
        .add_criterion(epic.id, arg_str(args, "text")?, author)
        .map_err(e)?;
    notify_and_resume(
        board,
        &epic,
        &format!(
            "[ccc] Main session が完了条件 {}「{}」を足しました。この条件を満たす Task を足すか、既にある Task の covers に入れてください（ほかに変わったものはありません）。",
            c.seq, c.text
        ),
    )?;
    Ok(format!(
        "Epic #{} に完了条件 {} を足し、Epic Agent に知らせました。",
        epic.id, c.seq
    ))
}

pub(super) fn epic_instruct(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = focused_epic(board, args)?;
    let text = arg_str(args, "text")?;
    check_not_finished(&epic)?;
    let task = match opt_str(args, "task") {
        Some(s) => Some(board.get_task(epic.id, task_seq(epic.id, s)?).map_err(e)?),
        None => None,
    };
    record_ref(
        board,
        Some(epic.id),
        MessageKind::Instruction,
        author,
        text,
        task.as_ref()
            .map(|x| format!("task:{}.{}", x.epic_id, x.seq)),
    )?;
    let about = task
        .as_ref()
        .map(|x| format!("（Task {}「{}」について）", x.label(), x.title))
        .unwrap_or_default();
    // 確認待ちの Epic に指示したら、作業に戻す
    notify_and_resume(
        board,
        &epic,
        &format!("[ccc] Main session からの指示{about}: {text}"),
    )?;
    if held_by_human(board, &epic.agent_name()) {
        return Ok("指示を送信待ちに入れました。ただし人間が Epic Agent を止めているので、人間が次の指示を送るか画面で解くまで届きません（急ぐなら人間に確かめてください）。".into());
    }
    Ok("指示を送りました。".into())
}

pub(super) fn epic_close(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = focused_epic(board, args)?;
    if epic.state.is_finished() {
        return Err(format!(
            "Epic #{} は既に{}です",
            epic.id,
            epic.state.label()
        ));
    }
    // Epic は Task がすべて終わったら完了。終わっていない Task は、理由を書いて取り下げないと閉じられない
    let open: Vec<ccc2_board::Task> = board
        .list_tasks(epic.id)
        .map_err(e)?
        .into_iter()
        .filter(|x| !x.state.is_closed())
        .collect();
    let drop_reason = opt_str(args, "drop_open_tasks");
    if !open.is_empty() && drop_reason.is_none() {
        return Err(format!(
            "終わっていない Task があります: {}。epic_instruct で続けさせるか、drop_open_tasks に理由を書いて取り下げてください。",
            open.iter()
                .map(|x| format!("{}「{}」（{}）", x.label(), x.title, x.state.label()))
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    // 満たしていない完了条件は、見送る理由が要る（理由を先に確かめ、揃っていれば書く）
    let waive: Vec<(i64, String)> = args["waive"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|w| {
                    Some((
                        w["criterion"].as_i64()?,
                        w["reason"].as_str().unwrap_or("").trim().to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let criteria = board.list_criteria(epic.id).map_err(e)?;
    if let Some((n, _)) = waive
        .iter()
        .find(|(n, _)| !criteria.iter().any(|c| c.seq == *n))
    {
        return Err(format!("完了条件 {n} はありません"));
    }
    if let Some((n, _)) = waive.iter().find(|(_, r)| r.is_empty()) {
        return Err(format!("完了条件 {n} を見送る理由を書いてください"));
    }
    let unsettled: Vec<String> = criteria
        .iter()
        .filter(|c| !c.settled() && !waive.iter().any(|(n, _)| *n == c.seq))
        .map(|c| format!("{}「{}」（{}）", c.seq, c.text, c.state.label()))
        .collect();
    if !unsettled.is_empty() {
        return Err(format!(
            "満たしていない完了条件があります: {}。epic_instruct で続けさせるか、waive に理由を書いて見送ってください。",
            unsettled.join("、")
        ));
    }
    // ここからの書き込み（見送り・Task の取り下げ・Epic の状態・記録）は、すべて残すか何も残さないか
    atomic(board, || {
        for (n, reason) in &waive {
            board.waive_criterion(epic.id, *n, reason).map_err(e)?;
        }
        if let Some(reason) = drop_reason {
            for x in &open {
                board
                    .update_task(
                        epic.id,
                        x.seq,
                        &ccc2_board::TaskUpdate {
                            state: Some(TaskState::Dropped),
                            result: Some(format!("Epic を閉じるときに取り下げ: {reason}")),
                            ..Default::default()
                        },
                    )
                    .map_err(e)?;
            }
        }
        board.set_epic_state(epic.id, EpicState::Done).map_err(e)?;
        let mut note = args["note"].as_str().unwrap_or("").trim().to_string();
        for (n, reason) in &waive {
            note.push_str(&format!("（完了条件 {n} を見送り: {reason}）"));
        }
        record(
            board,
            Some(epic.id),
            MessageKind::System,
            author,
            &format!(
                "Main session が Epic を閉じました。{note}{}",
                if open.is_empty() {
                    String::new()
                } else {
                    format!(
                        "（終わっていない Task {} 件を取り下げました: {}）",
                        open.len(),
                        drop_reason.unwrap_or("")
                    )
                }
            ),
        )?;
        Ok(())
    })?;
    Ok(format!(
        "Epic #{id} を閉じました。Epic Agent は止まります。変更があれば、ccc2 が数秒のうちに成果を Change として変更スタックに積み、知らせます。\
         積んだ後は bundle_propose(epic_ids=[{id}], title=…) で PR・マージの単位にできます（Change の番号を stack_status で調べなくてよい）。",
        id = epic.id
    ))
}

pub(super) fn epic_reopen(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let id = arg_i64(args, "epic_id")?;
    focus_epic(board, id);
    let reason = arg_str(args, "reason")?;
    let epic = board.reopen_epic_by(id, author, reason).map_err(e)?;
    Ok(format!(
        "Epic #{} を開き直しました。ccc2 が Epic Agent を起こし直し、前の会話を続けます。追加の成果は{}。",
        epic.id,
        if epic.change_round > 0 {
            "新しい Change として積まれます"
        } else {
            "前の Change に足されます"
        }
    ))
}

pub(super) fn epic_retry(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let id = arg_i64(args, "epic_id")?;
    focus_epic(board, id);
    let reason = args["reason"].as_str().unwrap_or("");
    let epic = board.retry_epic_by(id, author, reason).map_err(e)?;
    Ok(format!(
        "Epic #{} をやり直します。待機に戻したので、空きができ次第 ccc2 が同じ作業ディレクトリ{}で Epic Agent を起こし直します。終わった Task は終わったままです。Epic Agent は止まった箇所を調べ、その結果と再開の方針をやり取りに残してから続けます。",
        epic.id,
        epic.branch
            .as_deref()
            .map(|b| format!("（ブランチ {b}）"))
            .unwrap_or_default()
    ))
}

pub(super) fn task_add(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
    check_not_finished(&epic)?;
    let task = board
        .add_task_with(
            epic.id,
            &NewTask {
                title: arg_str(args, "title")?.into(),
                detail: args["detail"].as_str().unwrap_or("").into(),
                goal: args["goal"].as_str().unwrap_or("").into(),
                covers: arg_i64_list(args, "covers"),
                created_by: author.into(),
            },
        )
        .map_err(e)?;
    // 足した Task の中身を知らせに入れる（1 件を知るために my_epic の全部を読まなくてよいように）
    let mut text = format!(
        "[ccc] Main session が Task {}「{}」を足しました。",
        task.label(),
        task.title
    );
    if !task.goal.is_empty() {
        text.push_str(&format!("\n- 完了条件: {}", task.goal));
    }
    if !task.covers.is_empty() {
        text.push_str(&format!(
            "\n- 満たす Epic の完了条件: {}",
            task.covers
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !task.detail.is_empty() {
        text.push_str(&format!("\n- 内容: {}", task.detail));
    }
    notify_agent(board, &epic, &text)?;
    Ok(format!(
        "Task {} を足し、Epic Agent に知らせました。",
        task.label()
    ))
}

pub(super) fn epic_cancel(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = focused_epic(board, args)?;
    let reason = args["reason"].as_str().unwrap_or("");
    board
        .set_epic_state(epic.id, EpicState::Cancelled)
        .map_err(e)?;
    record(
        board,
        Some(epic.id),
        MessageKind::System,
        author,
        &format!("中止しました。{reason}"),
    )?;
    Ok(format!("Epic #{} を中止しました。", epic.id))
}

pub(super) fn answer(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let q = board.get_message(arg_i64(args, "message_id")?).map_err(e)?;
    let text = arg_str(args, "text")?;
    record_ref(
        board,
        q.epic_id,
        MessageKind::Answer,
        author,
        text,
        Some(format!("msg:{}", q.id)),
    )?;
    if q.kind == MessageKind::Ask
        && let Some(tid) = q.epic_id
    {
        let epic = board.get_epic(tid).map_err(e)?;
        if epic.state == EpicState::NeedsDecision {
            board.set_epic_state(tid, EpicState::Running).map_err(e)?;
        }
        notify_agent(board, &epic, &format!("[ccc] 相談への答え: {text}"))?;
    }
    Ok("答えを記録しました。".into())
}

pub(super) fn note(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let epic = args["epic_id"].as_i64();
    record(
        board,
        epic,
        MessageKind::System,
        author,
        arg_str(args, "text")?,
    )?;
    Ok("記録しました。".into())
}

pub(super) fn review_resolve(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let id = arg_i64(args, "review_id")?;
    let approve = match arg_str(args, "verdict")? {
        "approved" => true,
        "changes_requested" => false,
        v => {
            return Err(format!(
                "verdict は approved / changes_requested のどちらかです: {v}"
            ));
        }
    };
    let lines = line_comments(&args["line_comments"])?;
    let r = board
        .resolve_review_with_lines(
            id,
            approve,
            args["comment"].as_str().unwrap_or(""),
            &lines,
            author,
        )
        .map_err(e)?;
    focus_epic(board, r.epic_id);
    Ok(format!(
        "レビュー #{id} の結果（{}）を Epic Agent に届けました。",
        r.state.label()
    ))
}

pub(super) fn change_drop(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let id = arg_i64(args, "change_id")?;
    let reason = args["reason"].as_str().unwrap_or("");
    let c = board.drop_change(id, reason, author).map_err(e)?;
    if let Some(t) = c.epic_id {
        focus_epic(board, t);
    }
    Ok(format!(
        "Change #{id}「{}」を取り下げました（ブランチ {} は残します）。ccc2 が数秒のうちに統合ツリーを作り直し、後ろの Change の衝突が解けたら知らせます。",
        c.title, c.branch
    ))
}

pub(super) fn project_cleanup(board: &Board, args: &Value) -> Result<String, String> {
    let p = find_project(board, arg_str(args, "project")?)?;
    let action = arg_str(args, "action")?;
    let pattern =
        || opt_str(args, "pattern").ok_or_else(|| format!("{action} には pattern が要ります"));
    let msg = match action {
        "list" => String::new(),
        "add" => {
            let pat = pattern()?;
            if board.add_project_cleanup(p.id, pat).map_err(e)? {
                format!("「{pat}」を足しました。")
            } else {
                format!("「{pat}」はすでにあります。")
            }
        }
        "remove" => {
            let pat = pattern()?;
            if board.remove_project_cleanup(p.id, pat).map_err(e)? {
                format!("「{pat}」を消しました。")
            } else {
                return Err(format!(
                    "「{pat}」は Project「{}」の片付けで消してよいものにありません",
                    p.name
                ));
            }
        }
        other => {
            return Err(format!(
                "action は list / add / remove のどれかです（{other}）"
            ));
        }
    };
    let p = board.get_project(p.id).map_err(e)?;
    Ok(format!(
        "{msg}Project「{}」の片付けで消してよいもの: {}",
        p.name,
        if p.cleanup.is_empty() {
            "（なし。残ったファイルはすべて知らせます）".to_string()
        } else {
            p.cleanup.join(", ")
        }
    ))
}

pub(super) fn worktree_cleanup(board: &Board, args: &Value) -> Result<String, String> {
    if let Some(path) = opt_str(args, "path") {
        return stray_cleanup(board, path);
    }
    if args.get("epic_id").is_none_or(Value::is_null) {
        return stray_list(board);
    }
    let epic = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
    if !epic.state.is_finished() {
        return Err(format!(
            "Epic #{} はまだ{}です",
            epic.id,
            epic.state.label()
        ));
    }
    if epic.workdir.is_none() {
        return Err(format!("Epic #{} には worktree がありません", epic.id));
    }
    board.set_cleanup_requested(epic.id, true).map_err(e)?;
    Ok(format!(
        "Epic #{} の worktree の片付けを頼みました（ccc2 が数秒のうちに消します）。",
        epic.id
    ))
}

/// ccc2 の外の worktree（サブエージェントのものなど）を消すよう頼む。ccc2 が見つけて知らせたものだけ。
fn stray_cleanup(board: &Board, path: &str) -> Result<String, String> {
    let list = board.stray_worktrees().map_err(e)?;
    let Some(s) = list.iter().find(|s| s.path == path) else {
        return Err(format!(
            "{path} は、ccc2 が見つけた ccc2 の外の worktree にありません。Epic の worktree なら epic_id で指定してください。{}",
            stray_list(board)?
        ));
    };
    board.request_stray_removal(path).map_err(e)?;
    Ok(format!(
        "worktree {path} の片付けを頼みました（ccc2 が数秒のうちに、ブランチ {} ごと消します。コミットされていない変更やほかに無いコミットがあっても消えます）。",
        s.branch.as_deref().unwrap_or("なし")
    ))
}

/// ccc2 が見つけた、ccc2 の外の worktree の一覧。
fn stray_list(board: &Board) -> Result<String, String> {
    let list = board.stray_worktrees().map_err(e)?;
    if list.is_empty() {
        return Ok("ccc2 の外の worktree は見つかっていません。".into());
    }
    let mut out = format!("ccc2 の外の worktree（{} 件）:", list.len());
    for s in &list {
        out.push_str(&format!(
            "\n- {}（ブランチ {}、{}、{}）{}",
            s.path,
            s.branch.as_deref().unwrap_or("なし"),
            ccc2_board::text::human_size(s.size),
            s.epic_id
                .map(|id| format!("Epic #{id} のもの"))
                .unwrap_or_else(|| "どの Epic のものか分からない".into()),
            if s.problems.is_empty() {
                String::new()
            } else {
                format!("：{}", s.problems.join("。"))
            }
        ));
    }
    Ok(out)
}

pub(super) fn bundle_retry(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let b = board
        .retry_bundle(arg_i64(args, "bundle_id")?, author)
        .map_err(e)?;
    Ok(if b.auto {
        format!(
            "Bundle #{} を再挑戦にしました。事前の許可があるため、承認を待たずに作り直します。",
            b.id
        )
    } else {
        format!(
            "Bundle #{} を承認待ちに戻しました（同じ Bundle のまま再挑戦）。人間が承認すると作り直します。",
            b.id
        )
    })
}

pub(super) fn bundle_propose(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let (repo, change_ids) = bundle_changes(board, args)?;
    let b = board
        .propose_bundle(&NewBundle {
            repo,
            title: arg_str(args, "title")?.into(),
            note: args["note"].as_str().unwrap_or("").into(),
            change_ids,
            mode: match args["mode"].as_str() {
                None => BundleMode::Pr,
                Some(m) => BundleMode::parse(m)
                    .ok_or_else(|| format!("mode は pr か merge です（{m}）"))?,
            },
            auto: args["auto"].as_bool().unwrap_or(false),
            created_by: author.into(),
        })
        .map_err(e)?;
    let what = match b.mode {
        BundleMode::Pr => "PR 用のブランチを作ります",
        BundleMode::Merge => "分岐元のブランチへマージします",
    };
    Ok(if b.auto {
        format!("Bundle #{} を作成しました。承認なしで{what}。", b.id)
    } else {
        format!(
            "Bundle #{} を提案しました。人間の承認を待ちます（承認されたら{what}）。",
            b.id
        )
    })
}

/// bundle_propose の Change の組とリポジトリ。change_ids に、epic_ids の Epic の積み上げ中の Change を足す。
/// repo を省いたら、選んだ Change のリポジトリにする。
fn bundle_changes(board: &Board, args: &Value) -> Result<(String, Vec<i64>), String> {
    let mut ids = arg_i64_list(args, "change_ids");
    let epic_ids = arg_i64_list(args, "epic_ids");
    let changes = if epic_ids.is_empty() {
        vec![]
    } else {
        board.list_changes().map_err(e)?
    };
    for n in &epic_ids {
        let epic = board.get_epic(*n).map_err(e)?;
        let mine: Vec<&ccc2_board::Change> =
            changes.iter().filter(|c| c.epic_id == Some(*n)).collect();
        let stacked: Vec<i64> = mine
            .iter()
            .filter(|c| c.state == ccc2_board::ChangeState::Stacked)
            .map(|c| c.id)
            .collect();
        if stacked.is_empty() {
            return Err(if !epic.state.is_finished() {
                format!(
                    "Epic #{n} はまだ{}です。閉じた後に ccc2 が Change を積みます",
                    epic.state.label()
                )
            } else if mine.is_empty() {
                format!(
                    "Epic #{n} の Change はまだ積んでいません（閉じてから数秒で ccc2 が積み、知らせます。変更が無い Epic は積みません）。積んだ知らせが来てから呼んでください"
                )
            } else {
                format!(
                    "Epic #{n} には積み上げ中の Change がありません（{}）",
                    mine.iter()
                        .map(|c| format!("Change #{} は{}", c.id, c.state.label()))
                        .collect::<Vec<_>>()
                        .join("、")
                )
            });
        }
        ids.extend(stacked);
    }
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    if ids.is_empty() {
        return Err("change_ids か epic_ids で Change を選んでください".into());
    }
    let repo = match opt_str(args, "repo") {
        Some(r) => r.to_string(),
        None => board.get_change(ids[0]).map_err(e)?.repo,
    };
    Ok((repo, ids))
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
pub(super) fn change_resolve(board: &Board, args: &Value, author: &str) -> Result<String, String> {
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
        base: Some(base),
        cwd: orig.cwd.clone(),
        criteria: vec![
            "衝突しているファイルがすべて解消され、両方の変更の意図が生きている".into(),
            "解消した結果をコミットしてある".into(),
        ],
        created_by: author.into(),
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

/// 引数の epic_id の Epic を読み、その Project を Main session の対象にする。
fn focused_epic(board: &Board, args: &Value) -> Result<Epic, String> {
    let epic = board.get_epic(arg_i64(args, "epic_id")?).map_err(e)?;
    focus_epic(board, epic.id);
    Ok(epic)
}

/// 終わった Epic には足したり指示したりできない。
pub(super) fn check_not_finished(epic: &Epic) -> Result<(), String> {
    if epic.state.is_finished() {
        return Err(format!("Epic #{} は{}です", epic.id, epic.state.label()));
    }
    Ok(())
}

/// Epic Agent に知らせる（送信待ちに入れる）。
fn notify_agent(board: &Board, epic: &Epic, text: &str) -> Result<(), String> {
    board.enqueue(&epic.agent_name(), text).map_err(e)?;
    Ok(())
}

/// Epic Agent に知らせ、確認待ちの Epic なら作業に戻す。
fn notify_and_resume(board: &Board, epic: &Epic, text: &str) -> Result<(), String> {
    notify_agent(board, epic, text)?;
    if epic.state == EpicState::Reported {
        board
            .set_epic_state(epic.id, EpicState::Running)
            .map_err(e)?;
    }
    Ok(())
}

/// Epic に触ったら、その Project を Main session の対象にする。
pub(super) fn focus_epic(board: &Board, epic_id: i64) {
    if let Ok(Epic {
        project_id: Some(p),
        ..
    }) = board.get_epic(epic_id)
    {
        let _ = board.set_main_focus(p);
    }
}

/// Project を作る（人間が頼んだときだけ使う道具）。画面の「Project を作る」と同じ検査・既定値を通し、
/// 作ったもの（Main session）を記録する。リモートの Project は作らない（画面で作る）。
/// `home`・`ccc2_root` は場所の検査に使う（ホームそのもの・ccc2 の保存場所の中は断る）。
pub(crate) fn project_create(
    board: &Board,
    home: Option<&std::path::Path>,
    ccc2_root: Option<&std::path::Path>,
    args: &Value,
) -> Result<String, String> {
    let flag = |k: &str| -> Result<bool, String> {
        match args.get(k) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("{k} は true / false で指定してください")),
        }
    };
    let create_dir = flag("create_dir")?;
    let git_init = flag("git_init")?;
    if opt_str(args, "host").is_some_and(|h| !h.trim().is_empty()) {
        return Err(
            "リモートの Project（接続先＋ディレクトリ）は project_create では作れません。人間に ccc2 の画面の「Project を作る」で作ってもらってください".into(),
        );
    }
    let np = NewProject {
        name: arg_str(args, "name")?.trim().to_string(),
        dir: arg_str(args, "dir")?.trim().to_string(),
        ..Default::default()
    };
    let inv = |err: ccc2_board::Error| e(err).trim_start_matches("invalid: ").to_string();
    // 先に、作れるかをすべて確かめる（ディレクトリを作ってから断ることのないように）
    board.check_new_project(&np).map_err(inv)?;
    ccc2_board::check_local_dir_place(&np, home, ccc2_root).map_err(inv)?;
    let dir = std::path::Path::new(&np.dir);
    let mut done = vec![];
    if !dir.is_dir() {
        if !create_dir {
            return Err(format!(
                "ディレクトリがありません: {}（作るなら create_dir=true を付けます。人間が新しく作るよう頼んだときだけ）",
                np.dir
            ));
        }
        std::fs::create_dir(dir)
            .map_err(|err| format!("ディレクトリを作れません: {}: {err}", np.dir))?;
        done.push("ディレクトリを作りました".to_string());
    }
    ccc2_board::check_local_dir(&np, home, ccc2_root).map_err(inv)?;
    if git_init {
        done.push(git_init_with_first_commit(dir)?);
    }
    let p = board
        .create_project_by(&np, ccc2_board::PROJECT_BY_MAIN)
        .map_err(inv)?;
    board.set_main_focus(p.id).map_err(e)?;
    let done = if done.is_empty() {
        String::new()
    } else {
        format!("（{}）", done.join("・"))
    };
    Ok(format!(
        "Project「{}」（{}）を作りました{done}。画面の一覧にすぐ出て、作ったのが Main session であることが記録されます。対象の Project にしました。共有するディレクトリ・複製するファイル・片付けで消してよいもの・追加の指示は空で作ったので、要るなら人間に画面の Project の編集で直してもらってください（片付けで消してよいものは project_cleanup でも足せます）。人間に作ったことを伝えてください。",
        p.name,
        p.location()
    ))
}

/// git init と最初のコミット（空のコミット）。既に git の中なら何もしない。
fn git_init_with_first_commit(dir: &std::path::Path) -> Result<String, String> {
    let run = |args: &[&str]| -> Result<String, String> {
        let o = ccc2_stack::local_git(dir)
            .args(args)
            .output()
            .map_err(|err| format!("git を実行できません: {err}"))?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
        } else {
            Err(format!(
                "git {} に失敗しました（ディレクトリは残っています。Project は作っていません）: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            ))
        }
    };
    if run(&["rev-parse", "--is-inside-work-tree"]).is_ok_and(|s| s == "true") {
        return Ok("既に git で管理しているので git init はしませんでした".into());
    }
    run(&["init"])?;
    run(&["commit", "--allow-empty", "-m", "最初のコミット"])?;
    Ok("git init と最初の（空の）コミットをしました".into())
}
