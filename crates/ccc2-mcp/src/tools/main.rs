//! Main session の道具。

use super::args::*;
use super::format::*;
use super::{Seen, atomic, e, record, record_ref};
use crate::features;
use ccc2_board::{
    Board, DecisionSettle, Epic, EpicState, FeatureState, MessageKind, NewEpic, NewProject,
    NewTask, Priority, Project, TaskState,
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

/// 会話の別の Project の話として書く。本文は会話の記録（transcript）の道具の引数から ccc2 が取り込むので、
/// ここでは宛先を確かめるだけ（ccc2_board::topic::thread_post。名前の大文字・小文字は画面で区別しない）。
pub(super) fn thread_post(board: &Board, args: &Value) -> Result<String, String> {
    let p = find_project(board, arg_str(args, "project")?)?;
    if arg_str(args, "text")?.trim().is_empty() {
        return Err("text（本文）が空です".into());
    }
    Ok(format!("Project「{}」の話として書きました。", p.name))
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
    // まだ管理していないブランチの名前は、手元にあれば当てて（ccc2 が管理に入れる）、無ければ断る
    if let Some(f) = opt_str(args, "feature")
        && let Ok(p) = find_project(board, arg_str(args, "project")?)
        && board.project_feature(p.id, f.trim()).map_err(e)?.is_none()
        && let Ok(repo) = features::project_repo(&p)
        && repo.try_rev(&format!("refs/heads/{}", f.trim())).is_none()
    {
        return Err(format!(
            "{} は Project {} の手元にも、管理しているブランチにもありません。作ってよいか人間に確かめてから feature_create で作ってください",
            f.trim(),
            p.name
        ));
    }
    // 他の人の PR のレビュー用の Epic（Project の GitHub 連携で「他の人の PR のレビュー」を入れたときだけ）
    let review_pr = args["review_pr"].as_i64();
    if review_pr.is_some() {
        let p = find_project(board, arg_str(args, "project")?)?;
        let g = board.project_github(p.id).map_err(e)?;
        if !g.review_prs_on() {
            return Err(format!(
                "Project {} は GitHub 連携の「他の人の PR のレビュー」を入れていません。人間に画面の Project の編集で入れてもらってください",
                p.name
            ));
        }
    }
    let threads = arg_i64_list(args, "pr_threads");
    if !threads.is_empty() && !args["review_fix"].as_bool().unwrap_or(false) {
        return Err("pr_threads は review_fix=true の Epic にだけ付けられます".into());
    }
    let new = NewEpic {
        base: args["base"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        base_branch: args["feature"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        hold: args["hold"].as_bool().unwrap_or(false),
        review_fix: args["review_fix"].as_bool().unwrap_or(false),
        review_pr,
        workspace: args["workspace"].as_bool().unwrap_or(false),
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
    if !threads.is_empty() {
        board.set_epic_pr_threads(epic.id, &threads).map_err(e)?;
    }
    let extra = if p.instructions.trim().is_empty() {
        ""
    } else {
        "\nこの Project の追加の指示（project_focus で全文を読めます）も Epic Agent に渡ります。"
    };
    if let Some(n) = review_pr {
        return Ok(format!(
            "{} の Epic #{} を PR #{n} のレビュー用に作成しました。ccc2 が PR を取り込んでから（refs/ccc/pr/{n}/head）、その先頭で Epic Agent を起動します。Change は作らず、どこにもマージしません。下書きは人間が画面で承認したときだけ ccc2 が送ります。{extra}",
            p.name, epic.id
        ));
    }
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
                Some(b) => format!(
                    "当て先（分岐元・マージ先）は {b} です。閉じると ccc2 が {b} へ自動でマージします{}。",
                    if epic.hold {
                        "（hold なので、マージの確認待ちにします）"
                    } else {
                        ""
                    }
                ),
                None => match epic.base.as_deref().and_then(|b| b.strip_prefix("epic:")) {
                    Some(n) =>
                        format!("当て先（分岐元・マージ先）は Epic #{n} のものを受け継ぎます。"),
                    None => "当て先（分岐元・マージ先）は本体の今のブランチになります。".into(),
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
    if let Some(f) = opt_str(args, "feature") {
        let review_fix = args["review_fix"].as_bool().unwrap_or(false);
        let t = board
            .set_epic_target(epic.id, Some(f), review_fix)
            .map_err(e)?;
        done.push(format!(
            "当て先を {} に",
            t.base_branch.as_deref().unwrap_or("?")
        ));
    }
    if let Some(h) = args["hold"].as_bool() {
        board.set_epic_hold(epic.id, h).map_err(e)?;
        done.push(if h {
            "閉じても自動でマージしない（マージの確認待ちにする）ように".to_string()
        } else {
            "閉じたら自動でマージするように".to_string()
        });
    }
    if let Some(w) = args["workspace"].as_bool() {
        board.set_epic_workspace(epic.id, w).map_err(e)?;
        done.push(if w {
            "アカウントの workspace を使う（次に Epic Agent を起動するときから）ように".to_string()
        } else {
            "アカウントの workspace を使わない（次に Epic Agent を起動するときから）ように"
                .to_string()
        });
    }
    if done.is_empty() {
        return Err(
            "変える項目（title / priority / feature / hold / workspace）がありません".into(),
        );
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
    if epic.state.is_finished() {
        // 終わった Epic の Epic Agent は動いていないので送信待ちに入れない。指示は記録にだけ残し、
        // 開き直し・やり直しができるかを返す（docs/ccc2-finished-epic-input.md）
        record(board, Some(epic.id), MessageKind::Instruction, author, text)?;
        return Err(ccc2_board::finished_epic_text(&epic));
    }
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
    if epic.state == EpicState::Reported && epic.agent.is_none() {
        return Ok("指示を送信待ちに入れました。この Epic の Epic Agent は実行基盤ごと止まっていたため、ccc2 が同じ会話で起こし直してから届けます（同時に動かせる数を超えていれば、優先度の順に待ちます）。".into());
    }
    if held_by_human(board, &epic.agent_name()) {
        return Ok("指示を送信待ちに入れました。ただし人間が Epic Agent を止めているので、人間が次の指示を送るか画面で解くまで届きません（急ぐなら人間に確かめてください）。".into());
    }
    // 届けるのはオーケストレーター（送信待ち）。届かないまま 2 分過ぎたら、理由をやり取りで知らせる
    // （crates/ccc2/src/orchestrator/notify.rs の notice_late。docs/ccc2-auth-retry.md）
    Ok("指示を送信待ちに入れました。Epic Agent が入力を受け付けられるときに届けます（2 分たっても届かなければ、理由を Task Board のやり取りで知らせます）。".into())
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
    // 報告に残った「人間が決めること」は、1 件ごとに人間の答えか見送る理由が要る
    let settles = arg_settles(args)?;
    let decisions = board.list_decisions(epic.id).map_err(e)?;
    if let Some((n, _)) = settles
        .iter()
        .find(|(n, _)| !decisions.iter().any(|d| d.seq == *n))
    {
        return Err(format!("人間が決めること D{n} はありません"));
    }
    let pending: Vec<String> = decisions
        .iter()
        .filter(|d| d.is_open() && !settles.iter().any(|(n, _)| *n == d.seq))
        .map(|d| format!("\n- {}", d.line()))
        .collect();
    if !pending.is_empty() {
        return Err(format!(
            "Epic Agent の報告に、人間が決めることが {} 件残っています:{}\n\
             閉じる前に、form で人間に確かめてください（推しや選択肢をそのまま問いにできます）。\
             答えが出たら decisions に 1 件ごとに answer（人間の答え。フォームの番号や answer への言及も可）を、\
             この Epic の範囲の外として後に回すなら waive（見送る理由）を書いて閉じます。\
             答えで続きの作業が要るなら、閉じずに epic_instruct で続けさせてください。",
            pending.len(),
            pending.concat()
        ));
    }
    // ここからの書き込み（見送り・人間の答え・Task の取り下げ・Epic の状態・記録）は、すべて残すか何も残さないか
    atomic(board, || {
        for (n, reason) in &waive {
            board.waive_criterion(epic.id, *n, reason).map_err(e)?;
        }
        for (n, how) in &settles {
            board.settle_decision(epic.id, *n, how).map_err(e)?;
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
        for (n, how) in &settles {
            note.push_str(&match how {
                DecisionSettle::Answer(t) => format!("（人間が決めること D{n} の答え: {t}）"),
                DecisionSettle::Waive(t) => format!("（人間が決めること D{n} を見送り: {t}）"),
            });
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
        "Epic #{id} を閉じました。Epic Agent は止まります。変更があれば、ccc2 が数秒のうちに成果を記録して当て先のブランチへ自動でマージし、結果を知らせます\
         （hold の Epic はマージの確認待ちにします。衝突やテストの失敗は、ccc2 が直しの Epic を自動で起こします）。",
        id = epic.id
    ))
}

/// epic_close の decisions（人間が決めることへの答えか見送る理由）を読む。
fn arg_settles(args: &Value) -> Result<Vec<(i64, DecisionSettle)>, String> {
    let Some(items) = args["decisions"].as_array() else {
        return Ok(vec![]);
    };
    items
        .iter()
        .map(|v| {
            let n = v["decision"]
                .as_i64()
                .or_else(|| {
                    v["decision"]
                        .as_str()
                        .and_then(|s| s.trim().trim_start_matches(['D', 'd']).parse().ok())
                })
                .ok_or("decisions の各項目に decision（番号。例: 1 か \"D1\"）が要ります")?;
            let text = |k: &str| {
                v[k].as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            match (text("answer"), text("waive")) {
                (Some(a), None) => Ok((n, DecisionSettle::Answer(a))),
                (None, Some(w)) => Ok((n, DecisionSettle::Waive(w))),
                (Some(_), Some(_)) => Err(format!(
                    "人間が決めること D{n} には answer か waive のどちらか一方を書いてください"
                )),
                (None, None) => Err(format!(
                    "人間が決めること D{n} に、answer（人間の答え）か waive（見送る理由）を書いてください"
                )),
            }
        })
        .collect()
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
            "新しい成果としてマージされます"
        } else {
            "前の成果に足されます"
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
        "Change #{id}「{}」を取り下げました（ブランチ {} は残します。マージしません）。",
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

/// マージの確認待ちの成果をマージする（人間が会話で言ったときだけ）。
pub(super) fn merge_approve(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let ids: Vec<i64> = if let Some(n) = args["epic_id"].as_i64() {
        let v: Vec<i64> = board
            .list_changes()
            .map_err(e)?
            .into_iter()
            .filter(|c| c.epic_id == Some(n) && c.state == ccc2_board::ChangeState::Held)
            .map(|c| c.id)
            .collect();
        if v.is_empty() {
            return Err(format!("Epic #{n} にマージの確認待ちの成果はありません"));
        }
        focus_epic(board, n);
        v
    } else {
        vec![arg_i64(args, "change_id")?]
    };
    let mut out = vec![];
    for id in ids {
        let c = board.approve_change(id, author).map_err(e)?;
        out.push(format!(
            "Change #{}「{}」を {} へのマージの順番待ちに入れました",
            c.id,
            c.title,
            ccc2_board::branch_label(&c.base_branch)
        ));
    }
    Ok(format!("{}。結果は知らせで届きます。", out.join("。")))
}

fn feature_project(board: &Board, args: &Value) -> Result<Project, String> {
    let p = find_project(board, arg_str(args, "project")?)?;
    let _ = board.set_main_focus(p.id);
    Ok(p)
}

pub(super) fn feature_list(board: &Board, args: &Value) -> Result<String, String> {
    let project = match opt_str(args, "project") {
        Some(n) => {
            let p = find_project(board, n)?;
            if p.trunk.is_none() && !p.is_remote() {
                let _ = features::ensure_trunk(board, &p);
            }
            Some(p.id)
        }
        None => None,
    };
    features(board, project, args["all"].as_bool().unwrap_or(false))
}

pub(super) fn feature_create(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let p = feature_project(board, args)?;
    let (f, text) =
        features::create_feature(board, &p, arg_str(args, "name")?, opt_str(args, "parent"))?;
    record_ref(
        board,
        None,
        MessageKind::System,
        author,
        &text,
        Some(format!("feature:{}", f.id)),
    )?;
    Ok(text)
}

pub(super) fn feature_update(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let p = feature_project(board, args)?;
    let f = features::find(board, &p, arg_str(args, "feature")?)?;
    let mut out = vec![];
    let url = opt_str(args, "pr_url");
    let number = args["pr_number"].as_i64();
    if url.is_some() || number.is_some() {
        features::set_pr(board, &p, &f, url, number)?;
        out.push("PR を記録しました".to_string());
    }
    if let Some(parent) = opt_str(args, "parent") {
        let f = board.get_feature(f.id).map_err(e)?;
        out.push(features::reparent(board, &p, &f, parent)?);
    }
    if opt_str(args, "state") == Some("forget") {
        let f = board.get_feature(f.id).map_err(e)?;
        out.push(features::forget(board, &p, &f)?);
    } else if let Some(st) = opt_str(args, "state") {
        let f = board.get_feature(f.id).map_err(e)?;
        let text = match FeatureState::parse(st) {
            // レビュー中（凍結）への切り替えは、ccc2 が PR を作ったときに自動で行う（手で切り替える入口は無い）
            // 削除したブランチを戻す
            Some(FeatureState::Open) if f.state == FeatureState::Abandoned => {
                features::restore(board, &f)?
            }
            Some(FeatureState::InReview | FeatureState::Open) => {
                return Err(
                    "state は merged・abandoned か、削除したブランチを戻す open です（レビュー中への切り替えは、ccc2 が PR を作ったときに自動で行います）"
                        .into(),
                );
            }
            Some(FeatureState::Merged) => features::confirm_merged(
                board,
                &p,
                &f,
                opt_str(args, "successor"),
                args["force"].as_bool().unwrap_or(false),
                author,
            )?,
            Some(FeatureState::Abandoned) => features::abandon(board, &f)?,
            None => {
                return Err(format!(
                    "state は merged・abandoned・open（削除したブランチを戻す）・forget（git に無いブランチの登録を外す）のどれかです（{st}）"
                ));
            }
        };
        out.push(text);
    }
    if out.is_empty() {
        return Err("変える項目（state / parent / pr_url / pr_number）がありません".into());
    }
    let text = out.join("。");
    if opt_str(args, "state") != Some("merged") {
        record_ref(
            board,
            None,
            MessageKind::System,
            author,
            &text,
            Some(format!("feature:{}", f.id)),
        )?;
    }
    Ok(text)
}

pub(super) fn feature_migrate(board: &Board, args: &Value) -> Result<String, String> {
    let p = feature_project(board, args)?;
    features::migrate(board, &p, args["apply"].as_bool().unwrap_or(false))
}

pub(super) fn feature_restack(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let p = feature_project(board, args)?;
    let f = features::find(board, &p, arg_str(args, "feature")?)?;
    if f.conflict.is_some() {
        board.set_feature_conflict(f.id, None).map_err(e)?;
    }
    features::request_restack(board, &f, author)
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

/// 衝突・テストの失敗で止まっている Change の解消の Epic を作る（自動で起こさなかったときのやり直し）。
pub(super) fn change_resolve(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let c = board.get_change(arg_i64(args, "change_id")?).map_err(e)?;
    let why = match (&c.conflict, &c.blocked) {
        (Some(f), _) => features::FixWhy::Conflict(f),
        (None, Some(b)) if b.starts_with("テストの失敗") => features::FixWhy::TestFailed(b),
        _ => return Err(format!("Change #{} は衝突していません", c.id)),
    };
    let note = args["note"].as_str().unwrap_or("");
    let t = features::start_change_fix(board, &c, why, note, author, false)?;
    focus_epic(board, t.id);
    Ok(format!(
        "Epic #{} として、Change #{} の解消を始めます。終わると Change #{} が更新され、ccc2 がもう一度自動でマージします。",
        t.id, c.id, c.id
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
        // Epic Agent が実行基盤ごと止まっていれば、待機に戻して ccc2 が起こし直す
        board.resume_reported(epic.id).map_err(e)?;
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
