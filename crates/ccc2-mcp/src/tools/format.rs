//! 道具が返す読みもの（Epic の詳細・全体・変更スタック・Project の一覧）。

use super::e;
use ccc2_board::{Board, BundleState, Change, Epic, MessageKind, Priority};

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

/// 終わった Epic を既定で何件まで並べるか（board_overview の finished で増やせる）。
const FINISHED_DEFAULT: usize = 5;

/// ほかのアカウントの Task Board の全体（peer_overview。終わった Epic は今までどおり 20 件まで）。
pub(crate) fn overview(board: &Board) -> Result<String, String> {
    overview_limited(board, 20, false)
}

/// board_overview（引数 finished で、終わった Epic を何件まで並べるかを決める）。
pub(super) fn overview_with(board: &Board, args: &serde_json::Value) -> Result<String, String> {
    let n = match &args["finished"] {
        serde_json::Value::Null => FINISHED_DEFAULT,
        v => v.as_u64().ok_or("finished は 0 以上の整数です")? as usize,
    };
    overview_limited(board, n, true)
}

/// `more_hint` が真なら、省いた終わった Epic を board_overview の finished で読めると書く。
fn overview_limited(
    board: &Board,
    finished_limit: usize,
    more_hint: bool,
) -> Result<String, String> {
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
    let all_finished = epics.iter().filter(|t| t.state.is_finished()).count();
    let finished: Vec<_> = epics
        .iter()
        .filter(|t| t.state.is_finished())
        .take(finished_limit)
        .collect();
    out.push_str(&format!(
        "\n## 終わった Epic （新しい順に {} 件{}）\n",
        finished.len(),
        if all_finished > finished.len() {
            format!(
                "。ほか {} 件は省略{}",
                all_finished - finished.len(),
                if more_hint {
                    "。board_overview(finished=件数) で増やせます"
                } else {
                    ""
                }
            )
        } else {
            String::new()
        }
    ));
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

pub(crate) fn epic_detail(
    board: &Board,
    id: i64,
    view: View,
    since: Option<i64>,
) -> Result<String, String> {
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
    let review = view == View::Review;
    // goal の先頭が「## 目的」なら見出しを足さない（Main が見出しから書くことが多い）
    let goal = t.goal.trim_end();
    if review {
        out.push_str(&format!(
            "\n## 目的\n（確認用の形なので省略。{} 文字。epic_get(view=full) で読めます）\n",
            goal.chars().count()
        ));
    } else if goal.trim_start().starts_with("## 目的") {
        out.push_str(&format!("\n{}\n", goal.trim_start()));
    } else {
        out.push_str(&format!("\n## 目的\n{goal}\n"));
    }
    let tasks = board.list_tasks(id).map_err(e)?;
    let criteria = board.list_criteria(id).map_err(e)?;
    if !criteria.is_empty() {
        out.push_str("\n## 完了条件\n");
        for c in &criteria {
            out.push_str(&format!("- {}. [{}] {}", c.seq, c.state.label(), c.text));
            if !c.note.is_empty() {
                out.push_str(&format!(" — {}", criterion_note(c, &tasks)));
            }
            out.push('\n');
        }
    }
    if let Some(s) = &t.summary {
        out.push_str(&format!("\n## 結果\n{s}\n"));
    }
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
        // 確認用の形では、内容と再開の情報（Epic Agent が続けるためのもの）は省く
        if review {
            continue;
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
        if review {
            out.push_str("\n## 再開のための情報（handoff）\n（確認用の形なので省略。epic_get(view=full) で読めます）\n");
        } else {
            out.push_str(&format!(
                "\n## 再開のための情報（handoff）\n{}\n",
                t.handoff.render()
            ));
        }
    }
    let msgs = board.messages_for_epic(id).map_err(e)?;
    let skipped = match (review, since) {
        (true, Some(last)) => msgs.iter().filter(|m| m.id <= last).count(),
        _ => 0,
    };
    if skipped > 0 {
        out.push_str(&format!(
            "\n## やり取り（前に epic_get で読んだ msg #{} までの {skipped} 件は省略。全部は epic_get(view=full)）\n",
            since.unwrap_or(0)
        ));
    } else {
        out.push_str("\n## やり取り\n");
    }
    let summary = t
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    for m in msgs
        .iter()
        .filter(|m| !(review && since.is_some_and(|l| m.id <= l)))
    {
        let body = match summary {
            // 完了の報告の本文の頭は「結果」の節と同じ文なので、繰り返さない
            Some(s) if m.kind == MessageKind::Report && m.body.starts_with(s) => {
                format!("（要約は「結果」の節と同じ）{}", &m.body[s.len()..])
            }
            // 確認用の形では、Main session 自身が書いた指示・回答・記録は 1 行だけ
            _ if review && m.author == "main" => ccc2_board::text::flatten(&m.body, 60),
            _ => m.body.clone(),
        };
        out.push_str(&format!(
            "- msg #{} [{}] {}: {}\n",
            m.id,
            m.kind.label(),
            m.author,
            body
        ));
    }
    Ok(out)
}

/// epic_get・my_epic の形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// 全部（goal・Task の内容と再開の情報・やり取りの全部）
    Full,
    /// 完了の確認用（goal・再開の情報・前に読んだやり取り・Main 自身の書いたものの本文を省く）
    Review,
}

impl View {
    pub(crate) fn parse(args: &serde_json::Value) -> Result<View, String> {
        match args["view"].as_str() {
            None | Some("full") => Ok(View::Full),
            Some("review") => Ok(View::Review),
            Some(v) => Err(format!("view は full / review のどちらかです（{v}）")),
        }
    }
}

/// 完了条件の根拠。覆う Task の結果を写しただけのもの（criteria_from_tasks が書く形）なら、
/// 同じ文が Task の節にあるので、参照だけにする。
fn criterion_note(c: &ccc2_board::Criterion, tasks: &[ccc2_board::Task]) -> String {
    let by: Vec<&ccc2_board::Task> = tasks
        .iter()
        .filter(|x| x.state != ccc2_board::TaskState::Dropped && x.covers.contains(&c.seq))
        .collect();
    if !by.is_empty() && c.note == ccc2_board::Task::results_note(&by) {
        return format!(
            "Task {} の結果で満たした（結果は下の Task の節）",
            by.iter().map(|x| x.label()).collect::<Vec<_>>().join("・")
        );
    }
    c.note.replace('\n', " ")
}

/// stack_status の既定の形で並べる Bundle か（まだ人間・ccc2 の手が要るもの）。
/// 提案中・承認済み・失敗と、ブランチ作成済みで片付いていない Change を含むもの。
fn bundle_is_open(b: &ccc2_board::Bundle, changes: &[Change]) -> bool {
    match b.state {
        BundleState::Proposed | BundleState::Approved | BundleState::Failed => true,
        BundleState::Created => b
            .change_ids
            .iter()
            .any(|id| changes.iter().any(|c| c.id == *id && c.state.is_open())),
        BundleState::Merged | BundleState::Rejected => false,
    }
}

/// stack_status。既定（state=open）は片付いていないものだけ、state=all で全部、
/// state=<状態の名前>（merged など）でその状態の Bundle・Change だけ。limit は Bundle・Change をそれぞれ新しい順に何件まで並べるか。
pub(super) fn stack(board: &Board, args: &serde_json::Value) -> Result<String, String> {
    let filter = args["state"].as_str().unwrap_or("open");
    let limit = match &args["limit"] {
        serde_json::Value::Null => usize::MAX,
        v => v.as_u64().ok_or("limit は 0 以上の整数です")? as usize,
    };
    let changes = board.list_changes().map_err(e)?;
    let mut bundles = board.list_bundles().map_err(e)?;
    bundles.sort_by_key(|b| b.id);
    type Pick<'a, T> = Box<dyn Fn(&T) -> bool + 'a>;
    let (show_bundle, show_change): (Pick<ccc2_board::Bundle>, Pick<Change>) = match filter {
        "open" => (
            Box::new(|b| bundle_is_open(b, &changes)),
            Box::new(|c| c.state.is_open() || c.conflict.is_some()),
        ),
        "all" => (Box::new(|_| true), Box::new(|_| true)),
        other => {
            let bs = BundleState::parse(other);
            let cs = ccc2_board::ChangeState::parse(other);
            if bs.is_none() && cs.is_none() {
                return Err(format!(
                    "state は open / all か、Bundle（{}）・Change（{}）の状態の名前です（{other}）",
                    BundleState::ALL
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" / "),
                    ccc2_board::ChangeState::ALL
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" / "),
                ));
            }
            (
                Box::new(move |b| Some(b.state) == bs),
                Box::new(move |c| Some(c.state) == cs),
            )
        }
    };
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
    // 新しい順に limit 件まで選び、古い順に並べる
    let mut shown_bundles: Vec<&ccc2_board::Bundle> = bundles
        .iter()
        .rev()
        .filter(|b| show_bundle(b))
        .take(limit)
        .collect();
    shown_bundles.reverse();
    let mut out = String::new();
    if filter != "all" {
        out.push_str(&omitted_line(
            &bundles,
            &changes,
            &show_bundle,
            &show_change,
        ));
    }
    // Bundle を先に、含まれる Change をその下に入れ子にして並べる（Change の行は 1 回だけ）
    out.push_str("## Bundle（PR・マージの単位。含まれる Change を下に並べる）\n");
    if shown_bundles.is_empty() {
        out.push_str(if bundles.is_empty() {
            "- （まだありません）\n"
        } else {
            "- （この条件に当たるものはありません）\n"
        });
    }
    let mut nested = std::collections::HashSet::new();
    for b in &shown_bundles {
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
            nested.insert(*id);
            match changes.iter().find(|c| c.id == *id) {
                Some(c) => out.push_str(&format!("  - {}\n", change_line(c))),
                None => out.push_str(&format!("  - change #{id}（見つかりません）\n")),
            }
        }
        if let (BundleState::Failed, Some(r)) = (b.state, &b.result) {
            out.push_str(&format!("  結果: {r}\n"));
        }
    }
    // 上の Bundle に入っていない Change（どの Bundle にも入っていないか、並べていない Bundle にだけ入っているもの）
    let mut rest: Vec<&Change> = changes
        .iter()
        .rev()
        .filter(|c| show_change(c) && !nested.contains(&c.id))
        .take(limit)
        .collect();
    rest.reverse();
    out.push_str("\n## 上の Bundle に入っていない Change（bundles= は入っている Bundle）\n");
    if rest.is_empty() {
        out.push_str("- （ありません）\n");
    }
    for c in rest {
        let in_bundles: Vec<String> = bundles
            .iter()
            .filter(|b| b.change_ids.contains(&c.id))
            .map(|b| format!("#{}[{}]", b.id, b.state.label()))
            .collect();
        out.push_str(&format!(
            "- {} bundles={}\n",
            change_line(c),
            if in_bundles.is_empty() {
                "なし".to_string()
            } else {
                in_bundles.join(",")
            }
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

/// 並べなかった Bundle・Change の件数を状態ごとに数えた行（無ければ空）。
fn omitted_line(
    bundles: &[ccc2_board::Bundle],
    changes: &[Change],
    show_bundle: &dyn Fn(&ccc2_board::Bundle) -> bool,
    show_change: &dyn Fn(&Change) -> bool,
) -> String {
    fn counts<T, S: Copy + PartialEq>(
        items: &[T],
        all: &[S],
        state: impl Fn(&T) -> S,
        label: impl Fn(S) -> &'static str,
    ) -> Vec<String> {
        all.iter()
            .filter_map(|s| {
                let n = items.iter().filter(|x| state(x) == *s).count();
                (n > 0).then(|| format!("{} {n} 件", label(*s)))
            })
            .collect()
    }
    let hidden_b: Vec<ccc2_board::Bundle> = bundles
        .iter()
        .filter(|b| !show_bundle(b))
        .cloned()
        .collect();
    let hidden_c: Vec<Change> = changes
        .iter()
        .filter(|c| !show_change(c))
        .cloned()
        .collect();
    let b = counts(&hidden_b, BundleState::ALL, |b| b.state, BundleState::label);
    let c = counts(
        &hidden_c,
        ccc2_board::ChangeState::ALL,
        |c| c.state,
        ccc2_board::ChangeState::label,
    );
    if b.is_empty() && c.is_empty() {
        return String::new();
    }
    let mut parts = vec![];
    if !b.is_empty() {
        parts.push(format!("Bundle（{}）", b.join("・")));
    }
    if !c.is_empty() {
        parts.push(format!("Change（{}）", c.join("・")));
    }
    format!(
        "省略したもの: {}。全部は stack_status(state=all) で、状態ごとは state=<状態の名前> で見られます。\n\n",
        parts.join("、")
    )
}

/// 人間が画面でそのエージェントを止めているか（ccc2 の orchestrator/stop.rs）。
pub(crate) fn held_by_human(board: &Board, agent: &str) -> bool {
    board.held_agents().is_ok_and(|h| h.contains_key(agent))
}
