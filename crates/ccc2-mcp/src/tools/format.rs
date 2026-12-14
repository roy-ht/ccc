//! 道具が返す読みもの（Epic の詳細・全体・変更スタック・Project の一覧）。

use super::e;
use ccc2_board::{Board, Change, Epic, Feature, FeatureState, MessageKind, Priority};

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
        "\n## マージ: 片付いていない成果 {} 件（マージ待ち・マージの確認待ち。詳細は stack_status、ブランチは feature_list）\n",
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
    if t.workspace {
        out.push_str("- workspace: 使う（アカウントの workspace = 暗号化した作業の場所。workspace を使う設定のアカウントなら、Epic Agent は環境変数 CCC2_WORKSPACE のパスで読み書きできる）\n");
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
    let decisions = board.list_decisions(id).map_err(e)?;
    if !decisions.is_empty() {
        let open = decisions.iter().filter(|d| d.is_open()).count();
        out.push_str(&format!(
            "\n## 人間が決めること（{} 件・残り {open} 件）\n",
            decisions.len()
        ));
        if open > 0 {
            out.push_str("（残っているものは、form で人間に確かめ、epic_close の decisions に答えか見送る理由を付けないと閉じられません）\n");
        }
        for d in &decisions {
            out.push_str(&format!("- {}\n", d.line()));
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
            // 確認用の形では、連絡（report_progress）は最初の行だけ（相談などの本文はそのまま。全文は view=full）
            _ if review && m.kind == MessageKind::Progress => {
                ccc2_board::text::flatten(m.body.lines().next().unwrap_or(""), PROGRESS_LINE_CHARS)
            }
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

/// epic_get(view=review) で、連絡（progress）の本文を残す文字数（最初の行だけ・これを超えたら切る）。
const PROGRESS_LINE_CHARS: usize = 100;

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

/// stack_status（マージの状況）。既定（state=open）は片付いていない Change（マージ待ち・マージの確認待ち）だけ、
/// state=all で全部、state=<状態の名前>（merged など）でその状態の Change だけ。limit は新しい順に何件まで並べるか。
pub(super) fn stack(board: &Board, args: &serde_json::Value) -> Result<String, String> {
    let filter = args["state"].as_str().unwrap_or("open");
    let limit = match &args["limit"] {
        serde_json::Value::Null => usize::MAX,
        v => v.as_u64().ok_or("limit は 0 以上の整数です")? as usize,
    };
    let changes = board.list_changes().map_err(e)?;
    let show: Box<dyn Fn(&Change) -> bool> = match filter {
        "open" => Box::new(|c: &Change| c.state.is_open()),
        "all" => Box::new(|_: &Change| true),
        other => {
            let cs = ccc2_board::ChangeState::parse(other).ok_or_else(|| {
                format!(
                    "state は open / all か、Change の状態の名前（{}）です（{other}）",
                    ccc2_board::ChangeState::ALL
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ")
                )
            })?;
            Box::new(move |c: &Change| c.state == cs)
        }
    };
    let epics = board.list_epics().map_err(e)?;
    let fixing = |c: &Change| {
        let base = format!("resolve:{}", c.id);
        epics
            .iter()
            .find(|x| x.base.as_deref() == Some(base.as_str()) && !x.state.is_finished())
            .map(|x| x.id)
    };
    let mut out = String::new();
    if filter != "all" {
        let hidden: Vec<String> = ccc2_board::ChangeState::ALL
            .iter()
            .filter_map(|s| {
                let n = changes.iter().filter(|c| c.state == *s && !show(c)).count();
                (n > 0).then(|| format!("{} {n} 件", s.label()))
            })
            .collect();
        if !hidden.is_empty() {
            out.push_str(&format!(
                "省略したもの: {}。全部は stack_status(state=all) で、状態ごとは state=<状態の名前> で見られます。\n\n",
                hidden.join("・")
            ));
        }
    }
    out.push_str("## Epic の成果（Change。閉じた Epic は当て先のブランチへ自動でマージする）\n");
    let mut shown: Vec<&Change> = changes
        .iter()
        .rev()
        .filter(|c| show(c))
        .take(limit)
        .collect();
    shown.reverse();
    if shown.is_empty() {
        out.push_str("- （ありません）\n");
    }
    for c in shown {
        let mut marks = vec![];
        if let Some(x) = &c.conflict {
            marks.push(format!("⚠ 衝突: {x}"));
        }
        if let Some(b) = &c.blocked {
            marks.push(format!(
                "待っている理由: {}",
                ccc2_board::text::first_line(b, 120)
            ));
        }
        if let Some(id) = fixing(c) {
            marks.push(format!("解消中: epic #{id}"));
        }
        out.push_str(&format!(
            "- change #{} [{}] {} ({}当て先 {}, branch {}){}\n",
            c.id,
            c.state.label(),
            c.title,
            c.epic_id
                .map(|t| format!("epic #{t}, "))
                .unwrap_or_default(),
            ccc2_board::branch_label(&c.base_branch),
            c.branch,
            if marks.is_empty() {
                String::new()
            } else {
                format!(" {}", marks.join(" / "))
            }
        ));
    }
    out.push_str("マージの確認待ちのものは、人間が決めたとおりに merge_approve か change_drop で片付けます。\n");
    Ok(out)
}

/// feature_list の 1 本の行（木の深さ `depth`）。
fn feature_line(board: &Board, f: &Feature, depth: usize) -> Result<String, String> {
    let (epics, changes) = board.feature_targets(f).map_err(e)?;
    let epics: Vec<String> = epics
        .into_iter()
        .map(|x| format!("#{}[{}]", x.id, x.state.label()))
        .collect();
    let open: Vec<String> = changes
        .into_iter()
        .map(|c| {
            format!(
                "#{}[{}{}]",
                c.id,
                c.state.label(),
                if c.conflict.is_some() {
                    "・衝突"
                } else {
                    ""
                }
            )
        })
        .collect();
    let mut s = format!(
        "{}- {} [{}]",
        "  ".repeat(depth),
        f.name,
        crate::github::state_label(board, f)
    );
    if let Some(n) = f.pr_number {
        s.push_str(&format!(" PR #{n}"));
    }
    // ccc2 が読んだレビューの判定（人ごとの最新。詳しくは pr_status）
    if let Some(r) = board.pr_read(f.id).ok().flatten() {
        let v = ccc2_board::pr_verdict::verdicts_line(&ccc2_board::pr_verdict::latest_verdicts(
            &r.reviews,
        ));
        if !v.is_empty() {
            s.push_str(&format!("（判定: {v}）"));
        }
        // GitHub 上の先頭・手元との関係・衝突の有無（開いている PR だけ）
        if r.read_at.is_some() && !r.head_sha.is_empty() && r.state == "open" && !r.merged {
            s.push_str(&format!(
                "（{}）",
                crate::github::head_text(f, &r).trim_start_matches('・')
            ));
        }
    }
    if let Some(u) = &f.pr_url {
        s.push_str(&format!(" {u}"));
    }
    if let Some(r) = &f.fork_rev {
        s.push_str(&format!(" 分岐の時点 {}", &r[..r.len().min(10)]));
    }
    if let Some(r) = &f.pr_rev {
        s.push_str(&format!(" PR の時点 {}", &r[..r.len().min(10)]));
    }
    if let Some(c) = &f.conflict {
        s.push_str(&format!(" ⚠ 載せ替えの衝突: {c}"));
    }
    if f.merged_hint.is_some() && f.state == FeatureState::InReview {
        s.push_str(" ⚑ マージされたようです");
    }
    if !epics.is_empty() {
        s.push_str(&format!(" Epic {}", epics.join(",")));
    }
    if !open.is_empty() {
        s.push_str(&format!(" 成果 {}", open.join(",")));
    }
    s.push('\n');
    Ok(s)
}

/// feature_list。Project ごとに、幹から分岐元をたどった木で並べる（既定では終わったブランチは件数だけ）。
pub(super) fn features(board: &Board, project: Option<i64>, all: bool) -> Result<String, String> {
    let mut out = String::new();
    let all_f = board.list_features().map_err(e)?;
    for p in board.list_projects().map_err(e)? {
        if project.is_some_and(|id| id != p.id) {
            continue;
        }
        let mine: Vec<&Feature> = all_f
            .iter()
            .filter(|f| f.project_id == Some(p.id))
            .collect();
        if mine.is_empty() && project.is_none() {
            continue;
        }
        out.push_str(&format!(
            "## {}（default ブランチ {}・default ブランチへの直接のマージ: {}・PR のマージの方式: {}{}）\n",
            p.name,
            p.trunk.as_deref().unwrap_or("未決定"),
            if p.trunk_merge {
                "許す"
            } else {
                "許さない"
            },
            p.pr_merge_method.as_str(),
            if p.merge_test.is_empty() {
                String::new()
            } else {
                format!("・マージの前のテスト: {}", p.merge_test)
            }
        ));
        if mine.is_empty() {
            out.push_str("- （まだありません）\n");
            continue;
        }
        let hidden = mine
            .iter()
            .filter(|f| f.state.is_finished() && !all)
            .count();
        fn walk(
            board: &Board,
            mine: &[&Feature],
            parent: Option<i64>,
            depth: usize,
            all: bool,
            out: &mut String,
        ) -> Result<(), String> {
            for f in mine.iter().filter(|f| f.parent_id == parent) {
                if !all && f.state.is_finished() {
                    continue;
                }
                out.push_str(&feature_line(board, f, depth)?);
                walk(board, mine, Some(f.id), depth + 1, all, out)?;
            }
            Ok(())
        }
        walk(board, &mine, None, 0, all, &mut out)?;
        // 分岐元が終わって並ばなかったもの（念のため）
        if hidden > 0 {
            out.push_str(&format!(
                "（マージ済み・削除 {hidden} 本は省略。all=true で見られます）\n"
            ));
        }
    }
    if out.is_empty() {
        out.push_str("（フィーチャーブランチはまだありません）\n");
    }
    Ok(out)
}

/// 人間が画面でそのエージェントを止めているか（ccc2 の orchestrator/stop.rs）。
pub(crate) fn held_by_human(board: &Board, agent: &str) -> bool {
    board.held_agents().is_ok_and(|h| h.contains_key(agent))
}
