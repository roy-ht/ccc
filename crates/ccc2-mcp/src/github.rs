//! GitHub の PR 連携の道具（specs/ccc2/github-pr-review.md 5.1・5.2 章）。
//!
//! 道具は GitHub と話さない。ccc2 本体が読んで Task Board に置いた中身を返し、下書きを Task Board に置き、
//! 読み直しを頼む（meta の `github.refresh:`）だけ。送る操作（返信・解決・push・PR の作成）は道具に無く、
//! 画面で人間が承認したときに ccc2 本体が送る。トークン・API の URL は答えに入れない。

use crate::tools::{Role, arg_i64, arg_str, e, opt_str, tool};
use ccc2_board::github::{GH_REFRESH, GH_SOURCE};
use ccc2_board::*;
use serde_json::{Value, json};

/// 連携を入れた Project があるか（Main session の道具を出すか）。
fn any_enabled(board: &Board) -> bool {
    board
        .list_projects()
        .map(|ps| {
            ps.iter()
                .any(|p| board.project_github(p.id).is_ok_and(|g| g.enabled))
        })
        .unwrap_or(false)
}

/// Epic Agent の道具を出すときの、当て先のフィーチャーブランチと設定。
fn worker_target(board: &Board, epic_id: i64) -> Option<(Feature, GithubSettings)> {
    let f = board.review_fix_feature(epic_id).ok().flatten()?;
    let g = board.project_github(f.project_id?).ok()?;
    g.enabled.then_some((f, g))
}

/// 道具の引数 `attachments` の説明。
const ATTACH_DESC: &str = "添付する画像のパスの配列（任意。png・jpg・jpeg・gif・webp、1 枚 10 MB・1 件 10 枚まで）。相対パスは作業ディレクトリ（Main session は Project のディレクトリ）から。読めるのは Project のディレクトリ（共有するディレクトリを含む）とその Project の Epic の作業ディレクトリの中だけ。置いたときに ccc2 が写しを取り、承認の窓に出す。画像は GitHub に上げない（公式の API が無いため）: 送るときに本文の `![…](attachment:<ファイルの名前>)` か `attachment:<番号>`（1 から。例 `![前](attachment:before.png)`）を「（画像 n「名前」: GitHub の画面でここに貼ってください）」の印に替え、本文に書かなかった画像は末尾に印を足す。送った後に人間が ccc2 の画面の「コピー」で GitHub の画面に貼る";

pub fn list(board: &Board, role: &Role) -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    let atts = || json!({"type": "array", "items": {"type": "string"}, "description": ATTACH_DESC});
    match role {
        Role::Main => {
            if !any_enabled(board) {
                return vec![];
            }
            vec![
                tool(
                    "pr_status",
                    "フィーチャーブランチの PR の状態（開いている・マージ済み）、レビューの判定（人ごとの最新の承認・変更の求めと本文の要点。本文だけの承認も出る）、未解決のスレッドの数と前に知らせてから増えたもの、会話欄のコメントと本文だけのコメントのレビューの数と新しいものの要点、送っていない書きかけのレビュー、最後に読んだ時刻、トークンの取り方の状態、下書きの数を読む。ccc2 が最後に読んだ結果で、GitHub には問い合わせない（すぐ読み直すなら pr_refresh）。feature を省くと、その Project の PR のあるブランチをすべて。",
                    json!({"project": s("Project の名前"), "feature": s("フィーチャーブランチの名前（省略可）")}),
                    &["project"],
                ),
                tool(
                    "pr_comments",
                    "フィーチャーブランチの PR の、レビューの本文（判定つき）・会話欄のコメント・行のスレッド（ファイル・行・やり取り）を本文ごと読む。知らせた後（既読）のものも含め、書いた人・時刻・新しいか既読か・bot・ccc2 が送ったものの印が付く。一覧は 1 件ごとに本文を 2000 文字まで、全体が 30000 文字を超えた後ろは要点だけ。各件の印（c<id>・r<id>・t<番号>）を item に渡すと、その 1 件を全文で読める（スレッドは差分の断片も）。ccc2 が最後に読んだ結果で、GitHub には問い合わせない（すぐ読み直すなら pr_refresh）。",
                    json!({
                        "project": s("Project の名前"),
                        "feature": s("フィーチャーブランチの名前"),
                        "kind": {"type": "string", "enum": ["all", "reviews", "comments", "threads"], "description": "読む種類（既定 all）"},
                        "item": s("1 件だけ全文で読む印（c501・r11・t3 など。一覧の ### の後ろ）"),
                    }),
                    &["project", "feature"],
                ),
                tool(
                    "pr_refresh",
                    "フィーチャーブランチの PR を ccc2 にすぐ読み直してもらう（人間が「レビューが来た」と言ったとき）。読み終わると結果を [ccc] で知らせる。",
                    json!({"project": s("Project の名前"), "feature": s("フィーチャーブランチの名前")}),
                    &["project", "feature"],
                ),
                tool(
                    "pr_create",
                    "フィーチャーブランチから PR を作る下書き（タイトル・説明）を置く。人間が画面の承認の窓で承認すると、ccc2 がブランチを push して PR を作り、ブランチをレビュー待ち（凍結）にして PR の番号を記録する。人間が PR を作るよう頼んだときだけ使う。PR の base は分岐元のブランチ（子のフィーチャーブランチなら親のブランチ。親の PR を先に作る）。同じブランチの下書きがあれば書き直す。",
                    json!({
                        "project": s("Project の名前"),
                        "feature": s("フィーチャーブランチの名前（作業中のもの）"),
                        "title": s("PR のタイトル"),
                        "body": s("PR の説明（Markdown）"),
                        "draft": {"type": "boolean", "description": "draft の PR として作る（既定 false）"},
                        "attachments": atts(),
                    }),
                    &["project", "feature", "title", "body"],
                ),
                tool(
                    "pr_draft_withdraw",
                    "PR の下書き（返信・会話欄のコメント・PR の作成）を 1 件取り消す（送らないにする）。まだ送っていないもの（下書き・送れなかった）だけ。承認済み（送っている途中）・送信済みのものは取り消せない。人間の画面の承認の窓から消える。Epic Agent が書き直して古い下書きが残ったとき・要らなくなったときに使う。番号は pr_status の「承認待ちの下書き」や知らせの #。",
                    json!({
                        "draft": int("下書きの番号（#7 なら 7）"),
                        "reason": s("取り消す理由（記録に残る）"),
                    }),
                    &["draft", "reason"],
                ),
            ]
        }
        Role::Worker { epic_id } => {
            // 他の人の PR のレビュー用の Epic
            if board.pr_review_target(*epic_id).ok().flatten().is_some() {
                return crate::pr_review::list();
            }
            let Some((_, g)) = worker_target(board, *epic_id) else {
                return vec![];
            };
            let mut v = vec![
                tool(
                    "pr_threads",
                    "当て先のフィーチャーブランチの PR の、レビューのスレッドの一覧（既定は未解決だけ。state=all ですべて）。スレッドの番号（ccc2 の中の番号）・ファイル・行・古くなったか・コメント（作者・本文・時刻）・差分の断片。この Epic の対象のスレッドには印が付く。ccc2 が最後に読んだ結果。",
                    json!({"state": {"type": "string", "enum": ["unresolved", "all"], "description": "unresolved（既定）/ all"}}),
                    &[],
                ),
                tool(
                    "pr_reviews",
                    "当て先の PR のレビュー（人ごとの最新の判定と、送った順のレビューの判定・本文。行のスレッドの無い本文だけの変更の求めも直す対象）と、会話欄の普通のコメント（作者・時刻・本文・直す指摘かの目安・新しいか・ccc2 が送ったものの印）。会話欄への返事は pr_comment_draft で置く。",
                    json!({}),
                    &[],
                ),
            ];
            if g.replies {
                v.push(tool(
                    "pr_reply_draft",
                    "スレッドへの返信の下書きを作る・書き直す（同じスレッドの下書きは 1 つ）。送るのは、人間が画面で承認した後の ccc2。直したコミットを本文に書く（例: 「直しました（a1b2c3d）。…」）。",
                    json!({
                        "thread": int("スレッドの番号（pr_threads の #）"),
                        "body": s("返信の本文（Markdown）"),
                        "resolve": {"type": "boolean", "description": "送った後にスレッドを解決済みにする（既定 false）"},
                        "attachments": atts(),
                    }),
                    &["thread", "body"],
                ));
                v.push(tool(
                    "pr_comment_draft",
                    "PR の会話欄へのコメント（レビュー本体への返事・まとめ）の下書きを作る。送るのは、人間が画面で承認した後の ccc2。",
                    json!({"body": s("本文（Markdown）"), "attachments": atts()}),
                    &["body"],
                ));
                v.push(tool(
                    "pr_drafts",
                    "この PR の下書きの一覧（状態・送った結果・人間の直しの求め・添付の画像〔手で貼るもの〕と、前のバージョンが画像を上げた ref）。",
                    json!({}),
                    &[],
                ));
                v.push(tool(
                    "pr_draft_withdraw",
                    "この Epic が置いた下書き（返信・会話欄のコメント）を 1 件取り下げる（送らないにする）。まだ送っていないもの（下書き・送れなかった）だけ。ほかの Epic・Main session・人間の下書き、承認済み（送っている途中）・送信済みのものは取り下げられない。人間の承認の窓から消える。会話欄のコメントの下書きは書き直しても前のものが残るので、書き直したら古いものをこれで取り下げる。番号は pr_drafts の #。",
                    json!({
                        "draft": int("下書きの番号（#7 なら 7）"),
                        "reason": s("取り下げる理由（記録に残る）"),
                    }),
                    &["draft", "reason"],
                ));
            }
            v
        }
    }
}

/// 道具を呼ぶ（GitHub の道具でなければ None）。
pub fn call(
    board: &Board,
    role: &Role,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    let author = role.author();
    if let Role::Worker { epic_id } = role
        && name.starts_with("pr_review_")
    {
        return crate::pr_review::call(board, *epic_id, name, args);
    }
    Some(match (role, name) {
        (Role::Main, "pr_status") => pr_status(board, args),
        (Role::Main, "pr_refresh") => pr_refresh(board, args),
        (Role::Main, "pr_comments") => project_feature(board, args)
            .and_then(|(_, f, _)| crate::github_comments::text(board, &f, args)),
        (Role::Main, "pr_create") => pr_create(board, args, &author),
        (Role::Main, "pr_draft_withdraw") => draft_withdraw(board, args, &author, None),
        (Role::Worker { epic_id }, "pr_draft_withdraw") => writable(board, *epic_id)
            .and_then(|_| draft_withdraw(board, args, &author, Some(*epic_id))),
        (Role::Worker { epic_id }, "pr_threads") => worker(board, *epic_id).and_then(|(f, _)| {
            threads_text(board, &f, *epic_id, args["state"].as_str() == Some("all"))
        }),
        (Role::Worker { epic_id }, "pr_reviews") => {
            worker(board, *epic_id).and_then(|(f, _)| reviews_text(board, &f))
        }
        (Role::Worker { epic_id }, "pr_reply_draft") => reply_draft(board, *epic_id, args, &author),
        (Role::Worker { epic_id }, "pr_comment_draft") => {
            comment_draft(board, *epic_id, args, &author)
        }
        (Role::Worker { epic_id }, "pr_drafts") => {
            worker(board, *epic_id).and_then(|(f, _)| drafts_text(board, &f))
        }
        _ => return None,
    })
}

fn worker(board: &Board, epic_id: i64) -> Result<(Feature, GithubSettings), String> {
    worker_target(board, epic_id).ok_or_else(|| {
        "この Epic はレビュー対応（review_fix）で、GitHub 連携を入れた Project のものではないので使えません".into()
    })
}

fn project_feature(
    board: &Board,
    args: &Value,
) -> Result<(Project, Feature, GithubSettings), String> {
    let p = crate::tools::find_project_pub(board, arg_str(args, "project")?)?;
    let g = board.project_github(p.id).map_err(e)?;
    if !g.enabled {
        return Err(format!(
            "Project {} は GitHub 連携を入れていません（人間が画面の Project の編集で入れます）",
            p.name
        ));
    }
    let f = crate::features::find(board, &p, arg_str(args, "feature")?)?;
    Ok((p, f, g))
}

/// 何分前か（画面と同じ粗さ）。
pub fn ago(ms: Option<i64>) -> String {
    let Some(t) = ms else {
        return "まだ読んでいません".into();
    };
    let d = (now_ms() - t).max(0) / 1000;
    if d < 60 {
        format!("{d} 秒前")
    } else if d < 3600 {
        format!("{} 分前", d / 60)
    } else if d < 86400 {
        format!("{} 時間前", d / 3600)
    } else {
        format!("{} 日前", d / 86400)
    }
}

/// 取り方の状態の文（ccc2 本体が meta に置いたもの。トークンは含まない）。
pub fn source_label(board: &Board, name: &str) -> String {
    let st = board
        .get_meta(&format!("{GH_SOURCE}{name}"))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let label = st
        .as_ref()
        .and_then(|v| v["label"].as_str())
        .unwrap_or("まだ使っていません");
    format!("{name}（{label}）")
}

/// マージされたと分かっていて、まだマージ済みに確定していない（レビュー待ちのまま）。
pub fn merge_pending(board: &Board, f: &Feature) -> bool {
    f.state == FeatureState::InReview
        && (f.merged_hint.is_some() || board.pr_read(f.id).ok().flatten().is_some_and(|r| r.merged))
}

/// 状態の名前（マージされたと分かっていて確定していない間は「マージ済み（確定待ち）」）。
pub fn state_label(board: &Board, f: &Feature) -> String {
    if merge_pending(board, f) {
        "マージ済み（確定待ち）".into()
    } else {
        f.state_label().to_string()
    }
}

/// 手元のブランチと GitHub 上の PR の先頭の関係。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadRelation {
    /// 同じコミット
    Same,
    /// 手元が先（push していないコミットがある）
    LocalAhead,
    /// GitHub が先（手元に無いコミットがある）
    RemoteAhead,
    /// 食い違い（両方に相手の無いコミットがある。force push など）
    Diverged,
    /// GitHub の先頭のコミットが手元に無い（GitHub が先か食い違い。fetch すると分かる）
    RemoteMissing,
    /// 手元にブランチが無い
    NoLocal,
    /// 確かめられない（理由）
    Unknown(String),
}

impl HeadRelation {
    pub fn label(&self) -> String {
        match self {
            HeadRelation::Same => "手元と同じ".into(),
            HeadRelation::LocalAhead => "手元が先（push していないコミットがある）".into(),
            HeadRelation::RemoteAhead => "GitHub が先（手元に無いコミットがある）".into(),
            HeadRelation::Diverged => {
                "食い違い（手元と GitHub の両方に相手に無いコミットがある。force push など）".into()
            }
            HeadRelation::RemoteMissing => {
                "GitHub が先か食い違い（GitHub の先頭のコミットが手元に無い。fetch すると分かる）"
                    .into()
            }
            HeadRelation::NoLocal => "手元にブランチが無い".into(),
            HeadRelation::Unknown(why) => format!("手元との関係は分かりません（{why}）"),
        }
    }

    /// push の案内が要るか（手元が先・食い違いのとき）。
    pub fn needs_push(&self) -> bool {
        matches!(self, HeadRelation::LocalAhead | HeadRelation::Diverged)
    }
}

/// 手元の `branch` の先頭と、GitHub 上の先頭 `remote_sha` の関係（手元の git を読むだけ。通信はしない）。
/// 手元の先頭（無ければ None）も返す。
pub fn head_relation(
    repo_dir: &std::path::Path,
    branch: &str,
    remote_sha: &str,
) -> (Option<String>, HeadRelation) {
    if remote_sha.is_empty() {
        return (
            None,
            HeadRelation::Unknown("GitHub 上の先頭をまだ読んでいません".into()),
        );
    }
    if !repo_dir.is_dir() {
        return (
            None,
            HeadRelation::Unknown("手元のリポジトリを読めません".into()),
        );
    }
    let repo = ccc2_stack::Repo {
        root: repo_dir.to_path_buf(),
    };
    let Some(local) = repo.try_rev(&format!("refs/heads/{branch}")) else {
        return (None, HeadRelation::NoLocal);
    };
    if local == remote_sha {
        return (Some(local), HeadRelation::Same);
    }
    if repo.try_rev(remote_sha).is_none() {
        return (Some(local), HeadRelation::RemoteMissing);
    }
    let rel = match (
        repo.is_ancestor(remote_sha, &local),
        repo.is_ancestor(&local, remote_sha),
    ) {
        (Ok(true), _) => HeadRelation::LocalAhead,
        (_, Ok(true)) => HeadRelation::RemoteAhead,
        (Ok(false), Ok(false)) => HeadRelation::Diverged,
        (Err(err), _) | (_, Err(err)) => HeadRelation::Unknown(err.to_string()),
    };
    (Some(local), rel)
}

/// 先頭のコミットの短い形（10 文字）。
pub fn short_sha(s: &str) -> &str {
    &s[..s.len().min(10)]
}

/// 「・GitHub 上の先頭 abc（手元と同じ）・衝突なし」の形（pr_status の 1 行に足す）。
pub fn head_text(f: &Feature, r: &PrRead) -> String {
    let (_, rel) = head_relation(std::path::Path::new(&f.repo), &f.name, &r.head_sha);
    let mut s = format!(
        "・GitHub 上の先頭 {}（{}",
        short_sha(&r.head_sha),
        rel.label()
    );
    if let Some(at) = r.head_seen_at.filter(|_| r.prev_head_sha.is_some()) {
        s.push_str(&format!(
            "。{} に {} から変わった{}",
            ago(Some(at)),
            short_sha(r.prev_head_sha.as_deref().unwrap_or("")),
            match r.force_pushed {
                Some(true) => "・force push",
                _ => "",
            }
        ));
    }
    s.push('）');
    let c = r.conflict_text();
    if !c.is_empty() {
        s.push_str(&format!("・{c}"));
    }
    s
}

/// 書きかけ（PENDING）のレビューの注意（無ければ None）。
fn pending_text(r: &PrRead) -> Option<String> {
    let p = pr_verdict::pending(&r.reviews);
    if p.is_empty() {
        return None;
    }
    let who: Vec<&str> = p.iter().map(|v| v.author.as_str()).collect();
    Some(format!(
        "送っていない書きかけのレビュー {} 件（{}。GitHub で「Submit review」を押すまで、ほかの人にも ccc2 の知らせにも出ません）",
        p.len(),
        who.join("・")
    ))
}

pub fn status_line(board: &Board, f: &Feature, g: &GithubSettings) -> Result<String, String> {
    let r = board.pr_read(f.id).map_err(e)?;
    let threads = board.pr_threads(f.id).map_err(e)?;
    let unresolved = threads.iter().filter(|t| !t.resolved).count();
    let new = threads.iter().filter(|t| t.is_new()).count();
    let drafts = board.list_pr_drafts(f.id).map_err(e)?;
    let open_drafts = drafts.iter().filter(|d| d.state.is_open()).count();
    let mut s = format!("- {} [{}]", f.name, state_label(board, f));
    match (&r, f.pr_number) {
        (Some(r), _) if r.number > 0 => {
            let st = if r.merged {
                "マージ済み"
            } else if r.state == "closed" {
                "閉じた"
            } else {
                "開いている"
            };
            s.push_str(&format!(" PR #{}（{st}）{}", r.number, r.url));
        }
        (_, Some(n)) => s.push_str(&format!(" PR #{n}")),
        _ => s.push_str(" PR なし"),
    }
    let verdicts = r
        .as_ref()
        .map(|r| pr_verdict::latest_verdicts(&r.reviews))
        .unwrap_or_default();
    if r.as_ref().is_some_and(|r| r.read_at.is_some()) {
        let v = pr_verdict::verdicts_line(&verdicts);
        s.push_str(&format!(
            "・判定: {}",
            if v.is_empty() { "まだ無し" } else { &v }
        ));
    }
    if let Some(r) = r
        .as_ref()
        .filter(|r| r.read_at.is_some() && !r.head_sha.is_empty() && r.state == "open" && !r.merged)
    {
        s.push_str(&head_text(f, r));
    }
    s.push_str(&format!("・未解決 {unresolved} 件（新しい {new} 件）"));
    if let Some(r) = r.as_ref().filter(|r| r.read_at.is_some()) {
        let (total, new_c) = ccc2_board::pr_comments::summary(r, &drafts);
        s.push_str(&format!(
            "・会話欄のコメント {total} 件（新しい {} 件）",
            new_c.len()
        ));
        let body = pr_verdict::body_comments(&r.reviews);
        if !body.is_empty() {
            s.push_str(&format!(
                "・本文だけのレビュー {} 件（新しい {} 件）",
                body.len(),
                body.iter().filter(|v| v.id > r.reviews_seen).count()
            ));
        }
        if let Some(t) = pending_text(r) {
            s.push_str(&format!("・⚠ {t}"));
        }
    }
    s.push_str(&format!(
        "・最後に読んだ {}・取り方 {}",
        ago(r.as_ref().and_then(|r| r.read_at)),
        source_label(board, g.source())
    ));
    if open_drafts > 0 {
        let ids: Vec<String> = drafts
            .iter()
            .filter(|d| d.state.is_open())
            .map(|d| format!("#{}", d.id))
            .collect();
        s.push_str(&format!(
            "・承認待ちの下書き {open_drafts} 件（{}）",
            ids.join("・")
        ));
    }
    let refs: Vec<String> = drafts
        .iter()
        .filter_map(|d| {
            d.assets
                .as_ref()
                .filter(|u| u.has_ref())
                .map(|u| format!("{}（#{}）", u.ref_name, d.id))
        })
        .collect();
    if !refs.is_empty() {
        s.push_str(&format!(
            "・前のバージョンが画像をリポジトリに上げた ref {} 件（片付けは docs の「画像の添付」）: {}",
            refs.len(),
            refs.join("・")
        ));
    }
    if let Some(err) = r.as_ref().and_then(|r| r.error.as_deref()) {
        s.push_str(&format!("・⚠ {err}"));
    }
    if board
        .get_meta(&format!("{GH_REFRESH}{}", f.id))
        .ok()
        .flatten()
        .is_some()
    {
        s.push_str("・読み直しを待っています");
    }
    // 新しい会話欄のコメント・本文だけのレビューの要点（知らせた後は出ない。全部は pr_comments・pr_reviews で読む）
    if let Some(r) = r.as_ref().filter(|r| r.read_at.is_some()) {
        let (_, new_c) = ccc2_board::pr_comments::summary(r, &drafts);
        for c in new_c.iter().take(5) {
            s.push_str(&format!(
                "\n  - 新しい会話欄のコメント {}（{}）[{}]: {}",
                c.author,
                c.created_at,
                c.hint().label(),
                c.gist(80)
            ));
        }
        for v in pr_verdict::body_comments(&r.reviews)
            .iter()
            .filter(|v| v.id > r.reviews_seen)
            .take(5)
        {
            s.push_str(&format!(
                "\n  - 新しい本文だけのレビュー {}（{}）[{}]: {}",
                v.author,
                v.submitted_at,
                v.hint().label(),
                v.gist(80)
            ));
        }
    }
    for v in &verdicts {
        let gist = v.gist(80);
        s.push_str(&format!(
            "\n  - {} {}（{}）{}",
            v.author,
            v.label(),
            v.submitted_at,
            if gist.is_empty() {
                String::new()
            } else {
                format!(": {gist}")
            }
        ));
    }
    Ok(s)
}

fn pr_status(board: &Board, args: &Value) -> Result<String, String> {
    let p = crate::tools::find_project_pub(board, arg_str(args, "project")?)?;
    let g = board.project_github(p.id).map_err(e)?;
    if !g.enabled {
        return Err(format!("Project {} は GitHub 連携を入れていません", p.name));
    }
    let list: Vec<Feature> = match opt_str(args, "feature") {
        Some(n) => vec![crate::features::find(board, &p, n)?],
        None => board
            .project_features(p.id)
            .map_err(e)?
            .into_iter()
            .filter(|f| f.pr_number.is_some() || f.pr_url.is_some())
            .collect(),
    };
    if list.is_empty() {
        return Ok(format!(
            "Project {} に PR のあるフィーチャーブランチはありません",
            p.name
        ));
    }
    let mut out = vec![];
    for f in &list {
        out.push(status_line(board, f, &g)?);
    }
    Ok(out.join("\n"))
}

fn pr_refresh(board: &Board, args: &Value) -> Result<String, String> {
    let (_, f, _) = project_feature(board, args)?;
    if f.pr_number.is_none() && f.pr_url.is_none() {
        return Err(format!("{} には PR を記録していません", f.name));
    }
    board
        .set_meta(&format!("{GH_REFRESH}{}", f.id), &now_ms().to_string())
        .map_err(e)?;
    Ok(format!(
        "{} の PR の読み直しを ccc2 に頼みました。読み終わると [ccc] で知らせます",
        f.name
    ))
}

fn pr_create(board: &Board, args: &Value, author: &str) -> Result<String, String> {
    let (p, f, g) = project_feature(board, args)?;
    if !g.create_on() {
        return Err(format!(
            "Project {} は PR の作成を入れていません（人間が画面の Project の編集で入れます）",
            p.name
        ));
    }
    if f.is_trunk() {
        return Err(format!(
            "{} は default ブランチなので PR に出せません",
            f.name
        ));
    }
    if f.state != FeatureState::Open {
        return Err(format!(
            "{} は{}です（PR に出せるのは作業中のブランチだけ）",
            f.name,
            f.state.label()
        ));
    }
    if f.pr_number.is_some() {
        return Err(format!(
            "{} にはもう PR #{} があります",
            f.name,
            f.pr_number.unwrap_or(0)
        ));
    }
    let base = pr_base(board, &f)?;
    let attachments = attachments(board, args, &p, None)?;
    let n_att = attachments.len();
    let d = board
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            kind: Some(DraftKind::Create),
            title: arg_str(args, "title")?.to_string(),
            body: args["body"].as_str().unwrap_or("").to_string(),
            base: Some(base.clone()),
            draft_pr: args["draft"].as_bool().unwrap_or(false),
            author: author.into(),
            attachments,
            ..Default::default()
        })
        .map_err(e)?;
    let _ = board.add_message(&NewMessage {
        epic_id: None,
        kind: MessageKind::System,
        author: author.into(),
        body: format!(
            "{} の PR の下書き（#{}）を置きました: {}",
            f.name, d.id, d.title
        ),
        reference: Some(format!("feature:{}", f.id)),
        notify_main: false,
    });
    // base を GitHub から取ってきて、遅れと衝突の見込みを調べるよう頼む（ccc2 本体の GitHub 連携が行い、知らせる）
    crate::base_sync::request(board, &f, crate::base_sync::SyncWhy::Draft, Some(d.id))?;
    Ok(format!(
        "{} → {base} の PR の下書き（#{}）を置きました{}。人間が画面の承認の窓で承認すると、ccc2 が push して{}PR を作り、{} をレビュー待ち（凍結）にします。人間に承認を頼んでください。\n\
         ccc2 が GitHub から {base} を取ってきて、{} が GitHub の {base} にどれだけ遅れているか・衝突しそうかを調べ、承認の窓と知らせに出します（遅れていれば、承認の前に feature_restack で載せ替えてください）",
        f.name,
        d.id,
        att_note(n_att),
        if n_att > 0 {
            "本文の画像の位置を「手で貼る」印に替えて、"
        } else {
            ""
        },
        f.name,
        f.name
    ))
}

/// 下書きを 1 件取り下げる。`own_epic` があれば（Epic Agent）、その Epic が置いた下書きだけ。
fn draft_withdraw(
    board: &Board,
    args: &Value,
    author: &str,
    own_epic: Option<i64>,
) -> Result<String, String> {
    let id = arg_i64(args, "draft")?;
    let reason = arg_str(args, "reason")?.trim();
    if reason.is_empty() {
        return Err("reason（取り消す理由）を書いてください".into());
    }
    let d = board.get_pr_draft(id).map_err(e)?;
    if let Some(me) = own_epic
        && d.epic_id != Some(me)
    {
        return Err(format!(
            "下書き #{id} はこの Epic が置いたものではないので取り下げられません（取り下げられるのは、この Epic が置いた下書きだけ）"
        ));
    }
    let f = board.get_feature(d.feature_id).map_err(e)?;
    if !f
        .project_id
        .and_then(|p| board.project_github(p).ok())
        .is_some_and(|g| g.enabled)
    {
        return Err(format!(
            "下書き #{id} の Project は GitHub 連携を入れていません"
        ));
    }
    let d = board
        .withdraw_pr_draft(id, &format!("{author} が取り消しました: {reason}"))
        .map_err(e)?;
    let what = match d.kind {
        DraftKind::Reply => "返信",
        DraftKind::Comment => "会話欄へのコメント",
        DraftKind::Create => "PR の作成",
    };
    let _ = board.add_message(&NewMessage {
        epic_id: d.epic_id,
        kind: MessageKind::System,
        author: author.into(),
        body: format!(
            "{}: {what}の下書き #{id} を取り消しました（送らない）: {reason}",
            f.name
        ),
        reference: Some(format!("feature:{}", f.id)),
        notify_main: false,
    });
    let left = board
        .list_pr_drafts(f.id)
        .map_err(e)?
        .iter()
        .filter(|x| x.state.is_open())
        .count();
    Ok(format!(
        "{}: {what}の下書き #{id} を取り消しました（送らない。人間の承認の窓から消えます）。このブランチの承認待ちの下書きは残り {left} 件です",
        f.name
    ))
}

/// PR の base（分岐元のブランチ。親がフィーチャーブランチなら、親の PR が先に要る）。
pub fn pr_base(board: &Board, f: &Feature) -> Result<String, String> {
    let parent = f
        .parent_id
        .map(|id| board.get_feature(id))
        .transpose()
        .map_err(e)?
        .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))?;
    if !parent.is_trunk() {
        if parent.state.is_finished() {
            return Err(format!(
                "分岐元の {} は{}です。先に載せ替えてください",
                parent.name,
                parent.state.label()
            ));
        }
        if parent.pr_number.is_none() {
            return Err(format!(
                "分岐元の {} の PR がまだありません。子のブランチの PR の base は親のブランチなので、先に {} の PR を作ってください",
                parent.name, parent.name
            ));
        }
    }
    Ok(parent.name)
}

fn threads_text(board: &Board, f: &Feature, epic_id: i64, all: bool) -> Result<String, String> {
    let r = board.pr_read(f.id).map_err(e)?;
    let targets = board.epic_pr_threads(epic_id).map_err(e)?;
    let threads: Vec<PrThread> = board
        .pr_threads(f.id)
        .map_err(e)?
        .into_iter()
        .filter(|t| all || !t.resolved)
        .collect();
    let mut out = format!(
        "{} の PR #{}（最後に読んだ {}）: {} {} 件{}\n",
        f.name,
        r.as_ref().map(|r| r.number).or(f.pr_number).unwrap_or(0),
        ago(r.as_ref().and_then(|r| r.read_at)),
        if all {
            "スレッド"
        } else {
            "未解決のスレッド"
        },
        threads.len(),
        if targets.is_empty() {
            String::new()
        } else {
            format!(
                "（この Epic の対象: {}）",
                targets
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join("・")
            )
        }
    );
    for t in &threads {
        out.push_str(&format!(
            "\n### #{} {}:{}{}{}{}{}\n",
            t.id,
            t.path,
            t.line.map(|l| l.to_string()).unwrap_or("-".into()),
            if t.outdated {
                "（古くなった）"
            } else {
                ""
            },
            if t.resolved { "（解決済み）" } else { "" },
            if t.is_new() { " [新しい]" } else { "" },
            if targets.contains(&t.id) {
                " [対象]"
            } else {
                ""
            },
        ));
        for c in t.comments.as_array().into_iter().flatten() {
            out.push_str(&format!(
                "- {}（{}）: {}\n",
                c["author"].as_str().unwrap_or(""),
                c["created_at"].as_str().unwrap_or(""),
                c["body"].as_str().unwrap_or("").replace('\n', "\n  ")
            ));
        }
        if !t.diff_hunk.is_empty() {
            out.push_str(&format!("```diff\n{}\n```\n", t.diff_hunk));
        }
        if !t.can_reply {
            out.push_str("（このトークンでは返信できません）\n");
        }
    }
    Ok(out)
}

fn reviews_text(board: &Board, f: &Feature) -> Result<String, String> {
    let Some(r) = board.pr_read(f.id).map_err(e)? else {
        return Ok(format!("{} の PR はまだ読んでいません", f.name));
    };
    let mut out = format!(
        "PR #{} {}（最後に読んだ {}）\n\n## 人ごとの最新の判定\n",
        r.number,
        r.title,
        ago(r.read_at)
    );
    let verdicts = pr_verdict::latest_verdicts(&r.reviews);
    if verdicts.is_empty() {
        out.push_str("- まだ無し\n");
    }
    for v in &verdicts {
        out.push_str(&format!("- {} [{}]\n", v.author, v.label()));
    }
    out.push_str("\n## レビュー（送った順。本文だけの変更の求めも直す対象。本文だけのコメントへの返事は pr_comment_draft で会話欄に置く）\n");
    for v in pr_verdict::parse_reviews(&r.reviews) {
        let mark = if v.is_body_comment() {
            format!(
                "{}・{}{}",
                v.label(),
                v.hint().label(),
                if v.id > r.reviews_seen {
                    "・新しい"
                } else {
                    ""
                }
            )
        } else {
            v.label().to_string()
        };
        out.push_str(&format!(
            "- {} [{mark}]（{}）{}\n",
            v.author,
            v.submitted_at,
            match v.body.trim() {
                "" => String::new(),
                b => format!(": {}", b.replace('\n', "\n  ")),
            }
        ));
    }
    if let Some(t) = pending_text(&r) {
        out.push_str(&format!("- ⚠ {t}\n"));
    }
    out.push_str("\n## 会話欄のコメント（普通のコメント。返事は pr_comment_draft で置く）\n");
    let drafts = board.list_pr_drafts(f.id).map_err(e)?;
    let comments =
        ccc2_board::pr_comments::parse(&r.comments, &ccc2_board::pr_comments::sent_bodies(&drafts));
    if comments.is_empty() {
        out.push_str("- まだ無し\n");
    }
    for c in &comments {
        let mark = if c.own {
            "ccc2 が送った".to_string()
        } else {
            format!(
                "{}{}",
                c.hint().label(),
                if c.id > r.comments_seen {
                    "・新しい"
                } else {
                    ""
                }
            )
        };
        out.push_str(&format!(
            "- {}（{}）[{mark}]: {}\n",
            c.author,
            c.created_at,
            c.body.replace('\n', "\n  ")
        ));
    }
    Ok(out)
}

fn drafts_text(board: &Board, f: &Feature) -> Result<String, String> {
    let drafts = board.list_pr_drafts(f.id).map_err(e)?;
    if drafts.is_empty() {
        return Ok("下書きはありません".into());
    }
    let mut out = vec![];
    for d in drafts.iter().filter(|d| d.kind != DraftKind::Create) {
        let what = match d.kind {
            DraftKind::Reply => format!(
                "スレッド #{} への返信{}",
                d.thread_id.unwrap_or(0),
                if d.resolve {
                    "（送った後に解決）"
                } else {
                    ""
                }
            ),
            _ => "会話欄へのコメント".into(),
        };
        out.push(format!(
            "- 下書き #{} {what} [{}]{}\n  {}{}",
            d.id,
            d.state.label(),
            d.result
                .as_deref()
                .map(|r| format!(" {r}"))
                .unwrap_or_default(),
            d.body.replace('\n', "\n  "),
            assets_text(d)
        ));
    }
    Ok(out.join("\n"))
}

/// 下書きの添付の画像（手で貼るもの）と、前のバージョンが上げた ref（無ければ空）。
pub fn assets_text(d: &PrDraft) -> String {
    let mut s = String::new();
    if !d.attachments.is_empty() {
        s.push_str(&format!(
            "\n  添付（GitHub には上げず、人間が手で貼る）: {}",
            d.attachments
                .iter()
                .map(|a| a.label())
                .collect::<Vec<_>>()
                .join("・")
        ));
    }
    if let Some(up) = d.assets.as_ref().filter(|u| u.has_ref()) {
        s.push_str(&format!("\n  {}", up.label()));
    }
    s
}

fn writable(board: &Board, epic_id: i64) -> Result<Feature, String> {
    let (f, g) = worker(board, epic_id)?;
    if !g.replies {
        return Err("この Project は返信の下書きを入れていません".into());
    }
    Ok(f)
}

fn reply_draft(board: &Board, epic_id: i64, args: &Value, author: &str) -> Result<String, String> {
    let f = writable(board, epic_id)?;
    let tid = arg_i64(args, "thread")?;
    let t = board
        .get_pr_thread(tid)
        .ok()
        .filter(|t| t.feature_id == f.id)
        .ok_or_else(|| {
            format!("スレッド #{tid} はこの PR にありません（pr_threads で番号を確かめてください）")
        })?;
    if !t.can_reply {
        return Err(format!(
            "スレッド #{tid} には、このトークンでは返信できません"
        ));
    }
    let resolve = args["resolve"].as_bool().unwrap_or(false);
    let body = arg_str(args, "body")?.to_string();
    let attachments = worker_attachments(board, epic_id, args)?;
    let n_att = attachments.len();
    let d = board
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            epic_id: Some(epic_id),
            kind: Some(DraftKind::Reply),
            thread_id: Some(tid),
            body,
            resolve,
            author: author.into(),
            attachments,
            ..Default::default()
        })
        .map_err(e)?;
    let warn = if resolve && !t.can_resolve {
        "。ただし、このトークンではスレッドを解決できないので、解決は送りません"
    } else {
        ""
    };
    Ok(format!(
        "スレッド #{tid} への返信の下書き #{} を置きました{}（人間が承認すると ccc2 が送ります）{warn}",
        d.id,
        att_note(n_att)
    ))
}

fn comment_draft(
    board: &Board,
    epic_id: i64,
    args: &Value,
    author: &str,
) -> Result<String, String> {
    let f = writable(board, epic_id)?;
    let body = arg_str(args, "body")?.to_string();
    let attachments = worker_attachments(board, epic_id, args)?;
    let n_att = attachments.len();
    let d = board
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            epic_id: Some(epic_id),
            kind: Some(DraftKind::Comment),
            body,
            author: author.into(),
            attachments,
            ..Default::default()
        })
        .map_err(e)?;
    Ok(format!(
        "会話欄へのコメントの下書き #{} を置きました{}（人間が承認すると ccc2 が送ります）",
        d.id,
        att_note(n_att)
    ))
}

/// 下書きを置いた答えに添える、添付の枚数。
fn att_note(n: usize) -> String {
    if n == 0 {
        String::new()
    } else {
        format!(
            "（画像 {n} 枚を添付。承認の窓に出ます。画像は GitHub に上げず、送った後に人間が GitHub の画面で印の位置に貼ります）"
        )
    }
}

/// Epic Agent の `attachments`（相対パスは Epic の作業ディレクトリから）。
fn worker_attachments(
    board: &Board,
    epic_id: i64,
    args: &Value,
) -> Result<Vec<ccc2_board::pr_assets::Attachment>, String> {
    let epic = board.get_epic(epic_id).map_err(e)?;
    let p = epic
        .project_id
        .map(|id| board.get_project(id))
        .transpose()
        .map_err(e)?
        .ok_or("この Epic の Project が分かりません")?;
    attachments(board, args, &p, Some(epic.effective_dir()))
}

/// 引数 `attachments` の画像を確かめて写す。読めるのは Project のディレクトリ（共有するディレクトリを含む）と、
/// その Project の Epic の作業ディレクトリの中だけ。相対パスは `base`（無ければ Project のディレクトリ）から。
pub fn attachments(
    board: &Board,
    args: &Value,
    p: &Project,
    base: Option<&str>,
) -> Result<Vec<ccc2_board::pr_assets::Attachment>, String> {
    let v = &args["attachments"];
    if v.is_null() {
        return Ok(vec![]);
    }
    let list = v
        .as_array()
        .ok_or("attachments は画像のパスの配列にしてください")?;
    let paths: Vec<&str> = list
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if paths.len() != list.len() {
        return Err("attachments は画像のパス（文字列）の配列にしてください".into());
    }
    if paths.len() > ccc2_board::pr_assets::ASSET_MAX_COUNT {
        return Err(format!(
            "添付する画像が多すぎます（1 件 {} 枚まで）",
            ccc2_board::pr_assets::ASSET_MAX_COUNT
        ));
    }
    if paths.is_empty() {
        return Ok(vec![]);
    }
    if p.host.is_some() {
        return Err("リモートの Project では画像を添付できません".into());
    }
    let mut roots: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from(&p.dir)];
    for ep in board.list_epics().map_err(e)? {
        if ep.project_id == Some(p.id) {
            roots.push(std::path::PathBuf::from(ep.effective_dir()));
        }
    }
    let roots: Vec<std::path::PathBuf> = roots
        .into_iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    let base = std::path::Path::new(base.unwrap_or(&p.dir));
    let mut out: Vec<ccc2_board::pr_assets::Attachment> = vec![];
    for s in paths {
        let raw = std::path::Path::new(s);
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            base.join(raw)
        };
        let real = std::fs::canonicalize(&full)
            .map_err(|err| format!("画像がありません: {}（{err}）", full.display()))?;
        if !roots.iter().any(|r| real.starts_with(r)) {
            return Err(format!(
                "画像 {} は Project のディレクトリ・Epic の作業ディレクトリの外なので添付できません",
                full.display()
            ));
        }
        let mut a = board.store_asset(&real).map_err(|err| match err {
            Error::Invalid(m) => m,
            other => other.to_string(),
        })?;
        a.source = full.to_string_lossy().into_owned();
        if out.iter().any(|x| x.name == a.name) {
            return Err(format!(
                "同じ名前の画像が 2 つあります: {}（本文の attachment:<名前> で区別できないので、名前を変えてください）",
                a.name
            ));
        }
        out.push(a);
    }
    Ok(out)
}
