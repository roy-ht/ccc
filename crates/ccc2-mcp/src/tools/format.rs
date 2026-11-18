//! 道具が返す読みもの（Epic の詳細・全体・変更スタック・Project の一覧）。

use super::e;
use ccc2_board::{Board, BundleState, Change, Epic, Priority};

/// レビュー依頼 1 件の行（Main session・Epic Agent 向け）。
pub(super) fn review_line(r: &ccc2_board::Review) -> String {
    let mut s = format!(
        "- レビュー #{} [{}] Task {}（{}）: {} — {}",
        r.id,
        r.state.label(),
        r.task_label(),
        r.kind.label(),
        r.target(),
        ccc2_board::text::flatten(&r.note, 200)
    );
    if !r.response.is_empty() {
        s.push_str(&format!(
            " → {}",
            ccc2_board::text::flatten(&r.response, 200)
        ));
    }
    s.push('\n');
    // 行ごとのコメントは字下げしてすべて並べる（Epic Agent が直すときに見る）
    for l in ccc2_board::line_comments_text(&r.line_comments)
        .lines()
        .skip(1)
    {
        s.push_str(&format!("  {l}\n"));
    }
    s
}

pub(super) fn project_name(board: &Board, t: &Epic) -> String {
    t.project_id
        .and_then(|p| board.get_project(p).ok())
        .map(|p| p.name)
        .unwrap_or_else(|| "（Project なし）".into())
}

pub(super) fn projects(board: &Board) -> Result<String, String> {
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
        if !p.cleanup.is_empty() {
            out.push_str(&format!(
                "  - 片付けで消してよいもの（worktree に残っても知らせずに片付ける）: {}\n",
                p.cleanup.join(", ")
            ));
        }
        if p.auto_cleanup_off {
            out.push_str("  - 取り込みが済んだ Epic のブランチと worktree の自動の片付け: 切っている（人間が画面の Project の設定で入れられる）\n");
        }
        if let Some(first) = p.instructions.lines().find(|l| !l.trim().is_empty()) {
            out.push_str(&format!(
                "  - 追加の指示（{} 文字。Epic Agent の役割の説明に足される。全文は project_focus で）: {}\n",
                p.instructions.chars().count(),
                one_line_head(first, 60)
            ));
        }
    }
    Ok(out)
}

/// 1 行の先頭 `n` 文字（長ければ … を付ける）。
fn one_line_head(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        return s.to_string();
    }
    format!("{}…", s.chars().take(n).collect::<String>())
}

/// Project の追加の指示の全文（Main session が Epic を作るときに知るため）。無ければ空。
pub(crate) fn project_instructions(p: &ccc2_board::Project) -> String {
    let t = p.instructions.trim();
    if t.is_empty() {
        return String::new();
    }
    format!(
        "\n\n## この Project の追加の指示\nこの Project で起動する Epic Agent には、次の文が役割の説明に足されて渡ります（人間が ccc2 の画面の Project の設定で書いたもの。Main session からは直せません）。Epic の goal に同じことを書き写す必要はありません。\n\n{t}"
    )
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
        let criteria = board.list_criteria(t.id).map_err(e)?;
        let met = criteria.iter().filter(|c| c.settled()).count();
        out.push_str(&format!(
            "- {} #{} [{}] {}{}（Task {done}/{}、完了条件 {met}/{}、{}）\n",
            project_name(board, t),
            t.id,
            t.state.label(),
            if t.manual {
                format!("[手動] {}", t.display_title())
            } else {
                t.title.clone()
            },
            if t.priority == Priority::Normal {
                String::new()
            } else {
                format!("（優先度 {}）", t.priority.label())
            },
            tasks.len(),
            criteria.len(),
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
            t.display_title(),
            s
        ));
    }
    let reviews = board.open_reviews().map_err(e)?;
    if !reviews.is_empty() {
        out.push_str("\n## 人間のレビュー待ち\n");
        for r in &reviews {
            out.push_str(&review_line(r));
        }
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
    out.push_str(&format!(
        "\n## 変更スタック: 片付いていない Change {} 件（積み上げ中・PR 準備済み。詳細は stack_status）\n",
        ccc2_board::count_open_changes(&changes)
    ));
    Ok(out)
}

/// 手動の Epic で、完了を報告する前に決まっていないもの（タイトル・目的・完了条件）。
pub(super) fn manual_missing(board: &Board, t: &Epic) -> Result<Vec<&'static str>, String> {
    let mut out = vec![];
    if t.title.trim().is_empty() {
        out.push("タイトル");
    }
    if t.goal.trim().is_empty() {
        out.push("目的（goal）");
    }
    if board.list_criteria(t.id).map_err(e)?.is_empty() {
        out.push("完了条件");
    }
    Ok(out)
}

pub(crate) fn epic_detail(board: &Board, id: i64) -> Result<String, String> {
    let t = board.get_epic(id).map_err(e)?;
    let mut out = format!(
        "# Epic #{} {}\n- Project: {}\n- 状態: {}\n- 優先度: {}\n- 作業ディレクトリ: {}{}\n- 担当: {}\n",
        t.id,
        t.display_title(),
        project_name(board, &t),
        t.state.label(),
        t.priority.label(),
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
    match (t.known_base_branch(), t.machine.is_some()) {
        (Some(b), _) => out.push_str(&format!(
            "- 基準のブランチ: {b}（worktree の分岐元であり、mode=merge のマージ先）\n"
        )),
        (None, false) => out.push_str(
            "- 基準のブランチ: まだ決めていません（ccc2 が本体の今のブランチに決めます）\n",
        ),
        (None, true) => {}
    }
    if let Some(head) = &t.branch_removed {
        out.push_str(&format!(
            "- ブランチと worktree は、取り込みが済んだので自動で片付けました（消したときの先頭 {head}）。開き直し・やり直しはできません\n"
        ));
    }
    if held_by_human(board, &t.agent_name()) {
        out.push_str("- 人間が Epic Agent を止めています（Esc）。人間が次の指示を送るか画面で解くまで、指示は送られずに保留されます\n");
    }
    if t.manual {
        out.push_str("- 種類: 手動の Epic（人間が画面で作った。Epic Agent が人間と対話して目的・完了条件を決め、epic_define で書く）\n");
    }
    if !t.depends_on.is_empty() {
        out.push_str(&format!("- 依存: {:?}\n", t.depends_on));
    }
    if let Some(o) = &t.origin {
        out.push_str(&format!(
            "- 出どころ: アカウント {}{} からの依頼（link #{}）\n",
            o.account,
            o.epic_id.map(|n| format!(" の #{n}")).unwrap_or_default(),
            o.link_id
        ));
    }
    if let Some(u) = board.usage_by_epic().map_err(e)?.get(&t.id) {
        out.push_str(&format!(
            "- 利用量: ${:.2}・{} 分（起動 {} 回）\n",
            u.cost_usd,
            u.duration_ms / 60_000,
            u.runs
        ));
    }
    out.push_str(&format!("\n## 目的\n{}\n", t.goal));
    let criteria = board.list_criteria(id).map_err(e)?;
    if !criteria.is_empty() {
        out.push_str("\n## 完了条件\n");
        for c in &criteria {
            out.push_str(&format!("- {}. [{}] {}", c.seq, c.state.label(), c.text));
            if !c.note.is_empty() {
                out.push_str(&format!(" — {}", c.note.replace('\n', " ")));
            }
            out.push('\n');
        }
    }
    if let Some(s) = &t.summary {
        out.push_str(&format!("\n## 結果\n{s}\n"));
    }
    let tasks = board.list_tasks(id).map_err(e)?;
    out.push_str(&format!("\n## Task（{} 件）\n", tasks.len()));
    for x in &tasks {
        out.push_str(&format!(
            "- {} [{}] {}",
            x.label(),
            x.state.label(),
            x.title
        ));
        if !x.assignee.is_empty() {
            out.push_str(&format!("（担当 {}）", x.assignee));
        }
        out.push('\n');
        if !x.wait_reason.is_empty() {
            out.push_str(&format!("  - 待っているもの: {}\n", x.wait_reason));
        }
        if !x.goal.is_empty() {
            out.push_str(&format!("  - 完了条件: {}\n", x.goal.replace('\n', " ")));
        }
        if !x.covers.is_empty() {
            out.push_str(&format!(
                "  - 満たす Epic の完了条件: {}\n",
                x.covers
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !x.result.is_empty() {
            out.push_str(&format!("  - 結果: {}\n", x.result.replace('\n', " ")));
        }
        if !x.detail.is_empty() {
            out.push_str(&format!("  - 内容: {}\n", x.detail.replace('\n', " ")));
        }
        for (k, v) in x.handoff.fields() {
            if !v.trim().is_empty() {
                out.push_str(&format!("  - {k}: {}\n", v.trim().replace('\n', " ")));
            }
        }
    }
    let artifacts = board.list_artifacts(id).map_err(e)?;
    if !artifacts.is_empty() {
        out.push_str("\n## 成果物\n");
        for a in &artifacts {
            out.push_str(&format!("- [{}] {}", a.kind.label(), a.location));
            if let Some(n) = a.task_seq {
                out.push_str(&format!("（Task #{}.{n}）", t.id));
            }
            if !a.note.is_empty() {
                out.push_str(&format!(" — {}", a.note.replace('\n', " ")));
            }
            out.push('\n');
        }
    }
    let reviews = board.list_reviews(id).map_err(e)?;
    if !reviews.is_empty() {
        out.push_str("\n## レビュー依頼（新しい順）\n");
        for r in reviews.iter().take(10) {
            out.push_str(&review_line(r));
        }
    }
    if !t.handoff.is_empty() {
        out.push_str(&format!(
            "\n## 再開のための情報（handoff）\n{}\n",
            t.handoff.render()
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

pub(super) fn stack(board: &Board) -> Result<String, String> {
    let changes = board.list_changes().map_err(e)?;
    let mut bundles = board.list_bundles().map_err(e)?;
    bundles.sort_by_key(|b| b.id);
    let change_line = |c: &Change| {
        let conflict = c
            .conflict
            .as_deref()
            .map(|x| format!(" ⚠ 衝突: {x}"))
            .unwrap_or_default();
        format!(
            "change #{} [{}] {} ({}repo {}, branch {}, 基準 {}){}",
            c.id,
            c.state.label(),
            c.title,
            c.epic_id
                .map(|t| format!("epic #{t}, "))
                .unwrap_or_default(),
            c.repo,
            c.branch,
            ccc2_board::branch_label(&c.base_branch),
            conflict
        )
    };
    // Bundle を先に、含まれる Change をその下に入れ子にして並べる
    let mut out = String::from("## Bundle（PR・マージの単位。含まれる Change を下に並べる）\n");
    if bundles.is_empty() {
        out.push_str("- （まだありません）\n");
    }
    for b in &bundles {
        let failure = match (b.state, b.failure) {
            (BundleState::Failed, Some(f)) => format!(" 失敗の理由={}", f.label()),
            (_, Some(f)) => format!(" 前回の失敗の理由={}", f.label()),
            _ => String::new(),
        };
        out.push_str(&format!(
            "- bundle #{} [{}] {} mode={} branch={}{failure}\n",
            b.id,
            b.state.label(),
            b.title,
            b.mode.as_str(),
            b.branch.as_deref().unwrap_or("-"),
        ));
        for id in &b.change_ids {
            match changes.iter().find(|c| c.id == *id) {
                Some(c) => out.push_str(&format!("  - {}\n", change_line(c))),
                None => out.push_str(&format!("  - change #{id}（見つかりません）\n")),
            }
        }
        if let (BundleState::Failed, Some(r)) = (b.state, &b.result) {
            out.push_str(&format!("  結果: {r}\n"));
        }
    }
    out.push_str("\n## Change（Epic の成果。所属する Bundle を bundles= に示す）\n");
    for c in &changes {
        let mut in_bundles: Vec<String> = bundles
            .iter()
            .filter(|b| b.change_ids.contains(&c.id))
            .map(|b| format!("#{}", b.id))
            .collect();
        if in_bundles.is_empty() {
            in_bundles.push("なし".into());
        }
        out.push_str(&format!(
            "- {} bundles={}\n",
            change_line(c),
            in_bundles.join(",")
        ));
    }
    let mut repos: Vec<String> = changes.iter().map(|c| c.repo.clone()).collect();
    repos.sort();
    repos.dedup();
    out.push_str("\n## 基準のブランチ（Epic・Change ごと。分岐元であり、mode=merge のマージ先・PR 用ブランチの分岐元）\n");
    for r in repos {
        let mut bases: Vec<&str> = changes
            .iter()
            .filter(|c| c.repo == r && c.state.is_open())
            .map(|c| ccc2_board::branch_label(&c.base_branch))
            .collect();
        bases.sort();
        bases.dedup();
        let list = if bases.is_empty() {
            "（まだ片付いていない Change はありません）".to_string()
        } else {
            bases.join("・")
        };
        out.push_str(&format!("- {r}: {list}\n"));
    }
    out.push_str("基準のブランチが違う Change は、同じ Bundle に入れられません。\n");
    Ok(out)
}

/// 人間が画面でそのエージェントを止めているか（ccc2 の orchestrator/stop.rs）。
pub(crate) fn held_by_human(board: &Board, agent: &str) -> bool {
    board.held_agents().is_ok_and(|h| h.contains_key(agent))
}
