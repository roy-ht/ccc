//! Epic Agent の道具。

use super::args::*;
use super::format::*;
use super::{e, msg};
use ccc2_board::{
    Board, CriterionResult, CriterionState, EpicState, Handoff, MessageKind, NewArtifact,
    NewReview, NewTask, ReviewKind, TaskState,
};
use serde_json::Value;

pub(super) fn task_add(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let goal = args["goal"].as_str().unwrap_or("").trim();
    if goal.is_empty() {
        return Err("Task の完了条件（goal）を、確かめられる形で書いてください".into());
    }
    let t = board
        .add_task_with(
            epic_id,
            &NewTask {
                title: arg_str(args, "title")?.into(),
                detail: args["detail"].as_str().unwrap_or("").into(),
                goal: goal.into(),
                covers: arg_covers(args),
                created_by: author.into(),
            },
        )
        .map_err(e)?;
    Ok(format!("Task {} を足しました。", t.label()))
}

pub(super) fn task_update(board: &Board, epic_id: i64, args: &Value) -> Result<String, String> {
    let seq = task_seq(epic_id, arg_str(args, "task")?)?;
    let state = match args["state"].as_str().filter(|s| !s.is_empty()) {
        Some(s) => Some(TaskState::parse(s).ok_or_else(|| {
            format!("state は todo / doing / waiting / done / dropped のどれかです: {s}")
        })?),
        None => None,
    };
    let opt = |k: &str| args[k].as_str().map(str::to_string);
    let old = board.get_task(epic_id, seq).map_err(e)?;
    let handoff = match &args["handoff"] {
        Value::Object(_) => Some(arg_handoff(&args["handoff"], &old.handoff)),
        // 文字列で渡されたら注意点として受け取る
        Value::String(s) => Some(Handoff {
            notes: s.clone(),
            ..old.handoff.clone()
        }),
        _ => None,
    };
    let t = board
        .update_task(
            epic_id,
            seq,
            &ccc2_board::TaskUpdate {
                state,
                title: opt("title"),
                detail: opt("detail"),
                wait_reason: opt("wait_reason"),
                assignee: opt("assignee"),
                handoff,
                goal: opt("goal"),
                result: opt("result"),
                covers: args["covers"].is_array().then(|| arg_covers(args)),
            },
        )
        .map_err(e)?;
    let mut out = format!("Task {} を更新しました（{}）。", t.label(), t.state.label());
    // 最後の Task が終わったら、完了の報告を促す（Epic は Task がすべて終われば完了）
    if t.state.is_closed() && !old.state.is_closed() {
        let tasks = board.list_tasks(epic_id).map_err(e)?;
        if tasks.iter().all(|x| x.state.is_closed()) {
            let auto = board.criteria_from_tasks(epic_id).map_err(e)?;
            out.push_str(&format!(
                "すべての Task が終わりました。仕上げの確認をしたら report_done で報告してください{}。",
                if auto.is_empty() {
                    String::new()
                } else {
                    format!(
                        "（完了条件 {} は Task の結果から埋まるので、criteria に書かなくてよい）",
                        auto.iter()
                            .map(|c| c.seq.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ));
        }
    }
    Ok(out)
}

pub(super) fn epic_handoff(board: &Board, epic_id: i64, args: &Value) -> Result<String, String> {
    let old = board.get_epic(epic_id).map_err(e)?.handoff;
    let mut h = arg_handoff(args, &old);
    // 古い書き方（text だけ）も受け取る
    if let Some(t) = args["text"].as_str() {
        h.notes = t.to_string();
    }
    if h == old {
        return Err("done / next / notes / open のどれかを書いてください".into());
    }
    board.set_epic_handoff(epic_id, &h).map_err(e)?;
    Ok("再開のための情報を書き残しました。".into())
}

pub(super) fn artifact_add(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let a = board
        .add_artifact(&arg_artifact(epic_id, args, author)?)
        .map_err(e)?;
    let mut out = format!("成果物「{}」を記録しました。", a.location);
    if let Some(n) = vanishing_note(board, epic_id, &a.location) {
        out.push_str(&n);
    }
    Ok(out)
}

pub(super) fn review_request(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let seq = task_seq(epic_id, arg_str(args, "task")?)?;
    let kind = arg_str(args, "kind")?;
    let kind = ReviewKind::parse(kind)
        .ok_or_else(|| format!("kind は web / files のどちらかです: {kind}"))?;
    let epic = board.get_epic(epic_id).map_err(e)?;
    let files = match kind {
        ReviewKind::Files => review_files(&epic, &args["files"], true)?,
        ReviewKind::Diff => review_files(&epic, &args["files"], false)?,
        ReviewKind::Web => vec![],
    };
    let opt = |k: &str| {
        args[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let (base, head) = match kind {
        ReviewKind::Diff => {
            let base = opt("base").or_else(|| epic.base_rev.clone()).ok_or(
                "Epic のブランチの分岐元が分かりません。base で比べる基準のコミットを指定してください",
            )?;
            (Some(base), opt("head"))
        }
        _ => (None, None),
    };
    let r = board
        .request_review(&NewReview {
            epic_id,
            task_seq: seq,
            kind,
            url: args["url"].as_str().map(str::to_string),
            files,
            note: arg_str(args, "note")?.to_string(),
            created_by: author.into(),
            base,
            head,
        })
        .map_err(e)?;
    Ok(format!(
        "レビュー #{} を依頼しました（Task {} は待ちになります）。結果は入力として届きます。待つ間はほかの Task を進めてかまいません。{}",
        r.id,
        r.task_label(),
        match r.kind {
            ReviewKind::Web => "web のサービスは結果が届くまで止めないでください。",
            ReviewKind::Diff => "結果には行ごとのコメント（ファイル:行）が付くことがあります。",
            ReviewKind::Files => "",
        }
    ))
}

pub(super) fn change_checkpoint(
    board: &Board,
    epic_id: i64,
    args: &Value,
) -> Result<String, String> {
    board
        .request_checkpoint(epic_id, arg_str(args, "title")?)
        .map_err(e)?;
    Ok("区切りの Change を積むよう ccc2 に頼みました（未コミットの変更もコミットします）。".into())
}

pub(super) fn report_progress(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let r = match args["task"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(t) => Some(format!("task:{epic_id}.{}", task_seq(epic_id, t)?)),
        None => None,
    };
    msg(
        board,
        Some(epic_id),
        MessageKind::Progress,
        author,
        arg_str(args, "text")?,
        r,
        false,
    )?;
    Ok("記録しました。".into())
}

pub(super) fn epic_define(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let t = board.get_epic(epic_id).map_err(e)?;
    if !t.manual {
        return Err(
            "epic_define は手動の Epic だけで使えます。完了条件を変えたいときは ask で Main session に相談してください。"
                .into(),
        );
    }
    if t.state.is_finished() {
        return Err(format!("Epic #{} は{}です", t.id, t.state.label()));
    }
    let mut done = vec![];
    if let Some(title) = args["title"].as_str().filter(|x| !x.trim().is_empty()) {
        board.set_epic_title(t.id, title).map_err(e)?;
        done.push(format!("タイトル「{}」", title.trim()));
    }
    if let Some(goal) = args["goal"].as_str().filter(|x| !x.trim().is_empty()) {
        board.set_epic_goal(t.id, goal).map_err(e)?;
        done.push("目的".to_string());
    }
    let criteria: Vec<String> = args["criteria"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    for c in &criteria {
        let c = board.add_criterion(t.id, c, author).map_err(e)?;
        done.push(format!("完了条件 {}「{}」", c.seq, c.text));
    }
    if done.is_empty() {
        return Err("書く項目（title / goal / criteria）がありません".into());
    }
    let body = format!("人間と決めた内容を書きました: {}", done.join("、"));
    msg(
        board,
        Some(t.id),
        MessageKind::System,
        author,
        &body,
        None,
        false,
    )?;
    Ok(format!("{body}。"))
}

pub(super) fn report_done(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let summary = arg_str(args, "summary")?;
    let path = args["result_path"].as_str().filter(|s| !s.is_empty());
    let open: Vec<String> = board
        .list_tasks(epic_id)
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
    // 手動の Epic は、人間と決めたタイトル・目的・完了条件が無いまま完了にしない
    // （Main session が確かめる基準と、変更スタックの Change の名前になるため）
    let t = board.get_epic(epic_id).map_err(e)?;
    if t.manual {
        let missing = manual_missing(board, &t)?;
        if !missing.is_empty() {
            return Err(format!(
                "手動の Epic の{}がまだありません。人間と話して決め、epic_define で書いてから報告してください。",
                missing.join("・")
            ));
        }
    }
    let mut results: Vec<CriterionResult> = args["criteria"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(CriterionResult {
                        seq: r["criterion"].as_i64()?,
                        met: r["met"].as_bool().unwrap_or(false),
                        note: r["note"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // 書かれていない完了条件は、それを覆う Task の結果で埋める
    for r in board.criteria_from_tasks(epic_id).map_err(e)? {
        if !results.iter().any(|x| x.seq == r.seq) {
            results.push(r);
        }
    }
    let artifacts: Vec<NewArtifact> = args["artifacts"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| arg_artifact(epic_id, v, author))
                .collect::<Result<_, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    board.report_criteria(epic_id, &results).map_err(e)?;
    let mut warn = vec![];
    for a in &artifacts {
        board.add_artifact(a).map_err(e)?;
        warn.extend(vanishing_note(board, epic_id, &a.location));
    }
    board.set_epic_result(epic_id, summary, path).map_err(e)?;
    board
        .set_epic_state(epic_id, EpicState::Reported)
        .map_err(e)?;
    let criteria = board.list_criteria(epic_id).map_err(e)?;
    let unmet = criteria
        .iter()
        .filter(|c| c.state == CriterionState::Unmet)
        .count();
    let mut body = match path {
        Some(p) => format!("{summary}\n（詳細: {p}）"),
        None => summary.to_string(),
    };
    if !criteria.is_empty() {
        body.push_str(&format!(
            "\n完了条件: {}/{} を満たした{}",
            criteria.iter().filter(|c| c.settled()).count(),
            criteria.len(),
            if unmet > 0 {
                format!("（満たしていないもの {unmet} 件）")
            } else {
                String::new()
            }
        ));
    }
    msg(
        board,
        Some(epic_id),
        MessageKind::Report,
        author,
        &body,
        None,
        true,
    )?;
    let mut out = String::from(
        "完了を報告しました。Main session が確認して閉じます。追加の指示が来たら続けてください。",
    );
    for w in warn {
        out.push_str(&w);
    }
    Ok(out)
}

pub(super) fn report_failed(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let reason = arg_str(args, "reason")?;
    board.set_epic_result(epic_id, reason, None).map_err(e)?;
    board
        .set_epic_state(epic_id, EpicState::Failed)
        .map_err(e)?;
    msg(
        board,
        Some(epic_id),
        MessageKind::Failure,
        author,
        reason,
        None,
        true,
    )?;
    Ok("失敗を報告しました。".into())
}

pub(super) fn ask(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let q = msg(
        board,
        Some(epic_id),
        MessageKind::Ask,
        author,
        arg_str(args, "question")?,
        None,
        true,
    )?;
    board
        .set_epic_state(epic_id, EpicState::NeedsDecision)
        .map_err(e)?;
    Ok(format!(
        "相談 #{} を送りました。答えは入力として届きます。それまで待ってください。",
        q.id
    ))
}

/// worktree の中で、片付けると消える場所なら注意書き。
pub(super) fn vanishing_note(board: &Board, epic_id: i64, location: &str) -> Option<String> {
    let e = board.get_epic(epic_id).ok()?;
    let wd = e.workdir.as_deref()?;
    let root = wd.trim_end_matches('/');
    let inside = location == root || location.starts_with(&format!("{root}/"));
    if !inside {
        return None;
    }
    // 共有するディレクトリ（worktree からは本来の場所へのシンボリックリンク）の中なら残る
    let p = std::path::Path::new(location);
    let shared = p
        .ancestors()
        .take_while(|a| a.starts_with(root))
        .any(|a| a.is_symlink());
    if shared {
        return None;
    }
    Some(format!(
        "注意: {location} は worktree の中にあり、worktree を片付けると消えます。残すものは Project の共有するディレクトリなど本来の場所に置いてください。"
    ))
}
