use rusqlite::Row;
use serde::{Deserialize, Serialize};

macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal, $label:literal;)* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),* }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),* }
            }
            /// 画面に出す日本語の名前。
            pub fn label(self) -> &'static str {
                match self { $($name::$variant => $label),* }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($text => Some($name::$variant),)* _ => None }
            }
        }
    };
}

text_enum!(EpicState {
    Pending => "pending", "待機";
    Running => "running", "実行中";
    NeedsDecision => "needs_decision", "要判断";
    Reported => "reported", "確認待ち";
    Done => "done", "完了";
    Failed => "failed", "失敗";
    Cancelled => "cancelled", "中止";
});

impl EpicState {
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            EpicState::Done | EpicState::Failed | EpicState::Cancelled
        )
    }
}

// Epic の起動の順。待機中の Epic は高いものから起動する。
text_enum!(Priority {
    High => "high", "高";
    Normal => "normal", "通常";
    Low => "low", "低";
});

impl Priority {
    /// 並べるときの順（小さいほど先）。
    pub fn rank(self) -> i64 {
        match self {
            Priority::High => 0,
            Priority::Normal => 1,
            Priority::Low => 2,
        }
    }
}

// Epic の完了条件の状態。Epic Agent が完了の報告で満たしたかを書き、Main session が閉じるときに照合する。
text_enum!(CriterionState {
    Open => "open", "未確認";
    Met => "met", "満たした";
    Unmet => "unmet", "満たしていない";
    Waived => "waived", "見送り";
});

// 完了の報告で残した「人間が決めること」の種類。
text_enum!(DecisionKind {
    Choice => "choice", "決めること";
    Unverified => "unverified", "試し直していない直し";
});

// 人間が決めることの状態。Main session が閉じるときに、人間の答えか見送る理由を付ける。
text_enum!(DecisionState {
    Open => "open", "未決";
    Answered => "answered", "人間が答えた";
    Waived => "waived", "見送り";
});

// 成果物の種類。
text_enum!(ArtifactKind {
    File => "file", "ファイル";
    Dir => "dir", "ディレクトリ";
    Data => "data", "生成データ";
    Pr => "pr", "PR";
    Change => "change", "Change";
    Url => "url", "URL";
    Other => "other", "その他";
});

// Epic の中の作業（Task）の状態。Epic Agent が更新する。
text_enum!(TaskState {
    Todo => "todo", "未着手";
    Doing => "doing", "作業中";
    Waiting => "waiting", "待ち";
    Done => "done", "完了";
    Dropped => "dropped", "取りやめ";
});

impl TaskState {
    pub fn is_closed(self) -> bool {
        matches!(self, TaskState::Done | TaskState::Dropped)
    }
}

text_enum!(MessageKind {
    System => "system", "記録";
    Progress => "progress", "連絡";
    Report => "report", "報告";
    Failure => "failure", "失敗";
    Ask => "ask", "相談";
    Decision => "decision", "要判断";
    Instruction => "instruction", "指示";
    Question => "question", "質問";
    Answer => "answer", "回答";
    Judgment => "judgment", "判断";
    Review => "review", "レビュー依頼";
});

/// 作業を再開するための情報。Epic と Task の両方が持つ。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Handoff {
    /// 済んだこと
    #[serde(default)]
    pub done: String,
    /// 次にやること
    #[serde(default)]
    pub next: String,
    /// 注意点
    #[serde(default)]
    pub notes: String,
    /// 未解決のこと
    #[serde(default)]
    pub open: String,
}

impl Handoff {
    /// 欄の名前と中身（画面とエージェント向けの表示で同じ順に並べる）。
    pub fn fields(&self) -> [(&'static str, &str); 4] {
        [
            ("済んだこと", &self.done),
            ("次にやること", &self.next),
            ("注意点", &self.notes),
            ("未解決", &self.open),
        ]
    }

    pub fn is_empty(&self) -> bool {
        self.fields().iter().all(|(_, v)| v.trim().is_empty())
    }

    /// 書かれている欄だけを「- 欄: 中身」の形で並べる。
    pub fn render(&self) -> String {
        self.fields()
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(k, v)| format!("- {k}: {}", v.trim()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn from_json(s: &str) -> Handoff {
        serde_json::from_str(s).unwrap_or_default()
    }

    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap()
    }
}

// 人間へのレビュー依頼の種類。
text_enum!(ReviewKind {
    Web => "web", "web";
    Files => "files", "ファイル";
    Diff => "diff", "Diff";
});

// レビュー依頼の状態。
text_enum!(ReviewState {
    Requested => "requested", "レビュー待ち";
    Approved => "approved", "承認";
    ChangesRequested => "changes_requested", "直してほしい";
    Withdrawn => "withdrawn", "取り下げ";
});

/// レビュー依頼（Epic Agent が出す）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewReview {
    pub epic_id: i64,
    pub task_seq: i64,
    pub kind: ReviewKind,
    /// web のとき、開く URL（http / https）
    pub url: Option<String>,
    /// ファイル・Diff のとき、見てほしいファイル（絶対パス。Diff では消したファイルも入れられる）
    pub files: Vec<String>,
    /// 何を・どう見てほしいか
    pub note: String,
    pub created_by: String,
    /// Diff のとき、比べる基準のコミット（既定は Epic のブランチの分岐元）
    pub base: Option<String>,
    /// Diff のとき、比べる先のコミット（無ければ作業ディレクトリの今の中身）
    pub head: Option<String>,
    /// Diff のとき、起点・終点をどう決めたか（画面と結果に出す説明。例: 「前回のレビュー #12 の時点」）
    pub base_note: Option<String>,
    pub head_note: Option<String>,
    /// Diff のとき、Epic のブランチの分岐元（範囲を絞ったとき、全体の差分に切り替えて見るため）
    pub fork_base: Option<String>,
}

/// Diff のレビューで人間が付けた、行ごとのコメント。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LineComment {
    /// ファイル（作業ディレクトリからの相対パス）
    pub file: String,
    /// 行（1 始まり。`old` なら変更前の行、でなければ変更後の行）
    pub line: i64,
    #[serde(default)]
    pub old: bool,
    pub text: String,
    /// 範囲を絞った Diff のレビューで、分岐元からの全体の差分を見て付けたコメント
    /// （変更前の行の番号は分岐元のファイルの行になる）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
}

impl LineComment {
    /// 「docs/a.md:12」（変更前の行なら「docs/a.md:12（変更前）」）
    pub fn place(&self) -> String {
        format!(
            "{}:{}{}{}",
            self.file,
            self.line,
            if self.old { "（変更前）" } else { "" },
            if self.full {
                "（分岐元からの全体の差分）"
            } else {
                ""
            }
        )
    }
}

/// Epic Agent から人間へのレビュー依頼。Task に結び付き、出している間その Task は「待ち」になる。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Review {
    pub id: i64,
    pub epic_id: i64,
    pub task_seq: i64,
    pub kind: ReviewKind,
    pub url: Option<String>,
    pub files: Vec<String>,
    pub note: String,
    pub state: ReviewState,
    /// 人間のコメント
    pub response: String,
    /// 結果を返した人（`human`、または人間から聞いて返した `main`）
    pub responded_by: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Diff のとき、比べる基準と先のコミット（先が無ければ作業ディレクトリ）
    pub base: Option<String>,
    pub head: Option<String>,
    /// Diff のとき、人間が付けた行ごとのコメント
    pub line_comments: Vec<LineComment>,
    /// Diff のとき、起点・終点をどう決めたか（無ければ書いていない前の依頼）
    pub base_note: Option<String>,
    pub head_note: Option<String>,
    /// Diff のとき、Epic のブランチの分岐元（範囲を絞ったときだけ base と違う）
    pub fork_base: Option<String>,
}

impl Review {
    pub(crate) const COLUMNS: &'static str = "id, epic_id, task_seq, kind, url, files, note, state,
        response, responded_by, created_by, created_at, updated_at, base, head, line_comments,
        base_note, head_note, fork_base";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let kind: String = r.get(3)?;
        let files: String = r.get(5)?;
        let state: String = r.get(7)?;
        Ok(Review {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            task_seq: r.get(2)?,
            kind: ReviewKind::parse(&kind).unwrap_or(ReviewKind::Files),
            url: r.get(4)?,
            files: serde_json::from_str(&files).unwrap_or_default(),
            note: r.get(6)?,
            state: ReviewState::parse(&state).unwrap_or(ReviewState::Withdrawn),
            response: r.get(8)?,
            responded_by: r.get(9)?,
            created_by: r.get(10)?,
            created_at: r.get(11)?,
            updated_at: r.get(12)?,
            base: r.get(13)?,
            head: r.get(14)?,
            line_comments: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
            base_note: r.get(16)?,
            head_note: r.get(17)?,
            fork_base: r.get(18)?,
        })
    }

    /// 「#11.3」（結び付いた Task）
    pub fn task_label(&self) -> String {
        format!("#{}.{}", self.epic_id, self.task_seq)
    }

    /// Diff の範囲を絞ったか（起点が分岐元と違う）。
    pub fn narrowed(&self) -> bool {
        self.kind == ReviewKind::Diff
            && self
                .fork_base
                .as_deref()
                .is_some_and(|f| Some(f) != self.base.as_deref())
    }

    /// Diff の範囲を 1 行に（「abc1234567（前回のレビュー #12 の時点）..def…（依頼の時点の作業ディレクトリ）」）。
    pub fn range_text(&self) -> String {
        let end = |rev: Option<&str>, note: Option<&str>, none: &str| {
            let r = rev.map_or(none.to_string(), short_rev);
            match note.filter(|n| !n.is_empty()) {
                Some(n) => format!("{r}（{n}）"),
                None => r,
            }
        };
        format!(
            "{}..{}",
            end(self.base.as_deref(), self.base_note.as_deref(), ""),
            end(
                self.head.as_deref(),
                self.head_note.as_deref(),
                "作業ディレクトリ"
            )
        )
    }

    /// 見てほしいもの（URL かファイルの一覧）を 1 行に。
    pub fn target(&self) -> String {
        match self.kind {
            ReviewKind::Web => self.url.clone().unwrap_or_default(),
            ReviewKind::Files => self.files.join(", "),
            ReviewKind::Diff => format!(
                "{}（{}..{}）",
                self.files.join(", "),
                short_rev(self.base.as_deref().unwrap_or("")),
                self.head
                    .as_deref()
                    .map_or("作業ディレクトリ".into(), short_rev)
            ),
        }
    }
}

/// コミットの名前を短く（40 桁の値なら先頭 10 桁）。
pub fn short_rev(r: &str) -> String {
    if r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit()) {
        r[..10].to_string()
    } else {
        r.to_string()
    }
}

/// Diff の基準・先に使えるコミットの名前か（git の引数として安全なもの。- で始まらず、空白・制御文字を含まない）。
pub fn valid_rev(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 200
        && !r.starts_with('-')
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/~^@{}-+".contains(c))
}

text_enum!(ChangeState {
    Stacked => "stacked", "マージ待ち";
    Held => "held", "マージの確認待ち";
    Merged => "merged", "マージ済み";
    Dropped => "dropped", "取り下げ";
});

impl ChangeState {
    /// まだ片付いていない（マージ待ちかマージの確認待ちの）Change か。
    /// マージ済みと取り下げは片付いたものとして扱う。
    pub fn is_open(self) -> bool {
        matches!(self, ChangeState::Stacked | ChangeState::Held)
    }
}

/// まだ片付いていない Change の数（ヘッダーの「マージ待ち N」・board_overview で使う）。
pub fn count_open_changes<'a>(changes: impl IntoIterator<Item = &'a Change>) -> usize {
    changes.into_iter().filter(|c| c.state.is_open()).count()
}

text_enum!(FeatureKind {
    Trunk => "trunk", "default";
    Feature => "feature", "フィーチャーブランチ";
});

text_enum!(FeatureState {
    Open => "open", "作業中";
    InReview => "in_review", "レビュー待ち";
    Merged => "merged", "マージ済み";
    Abandoned => "abandoned", "削除";
});

impl FeatureState {
    /// 終わった（マージ済みか取り下げ）ブランチか。
    pub fn is_finished(self) -> bool {
        matches!(self, FeatureState::Merged | FeatureState::Abandoned)
    }
}

text_enum!(PrMergeMethod {
    Squash => "squash", "squash";
    Merge => "merge", "merge";
    Rebase => "rebase", "rebase";
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewEpic {
    pub title: String,
    #[serde(default)]
    pub goal: String,
    /// 完了条件（Main session が書く。Epic Agent は完了の報告で、満たしたかを条件ごとに書く）
    #[serde(default)]
    pub criteria: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub cwd: String,
    /// worktree の起点。`None` = 作業ディレクトリの HEAD、`epic:<id>` = その Epic のブランチ、それ以外 = git の rev。
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<i64>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default = "default_creator")]
    pub created_by: String,
    /// 属する Project
    #[serde(default)]
    pub project_id: Option<i64>,
    /// アカウント間の依頼を受けて作ったときの、元のアカウント・Epic・link
    #[serde(default)]
    pub origin: Option<Origin>,
    /// 手動の Epic（タイトル・目的・完了条件は空でよい。Epic Agent が人間と対話して決める）
    #[serde(default)]
    pub manual: bool,
    /// 基準のブランチ（人間が指定したもの）。`None` なら、作ったときの本体の今のブランチ
    /// （`epic:<id>` ならその Epic の基準のブランチ）を ccc2 が決める
    #[serde(default)]
    pub base_branch: Option<String>,
    /// 閉じても自動でマージしない（マージの確認待ちにする）
    #[serde(default)]
    pub hold: bool,
    /// 凍結中のブランチへのレビュー対応（凍結中のブランチに当てるときだけ）
    #[serde(default)]
    pub review_fix: bool,
    /// 他の人の PR のレビュー用の Epic にする（PR の番号。ccc2 本体が取り込むまで起動しない）
    #[serde(default)]
    pub review_pr: Option<i64>,
    /// アカウントの workspace を使う Epic にする（workspace を使う設定のアカウントだけで意味がある）
    #[serde(default)]
    pub workspace: bool,
}

fn default_creator() -> String {
    "main".into()
}

fn default_priority() -> Priority {
    Priority::Normal
}

impl NewEpic {
    /// タイトルと目的だけを決めた Epic （ほかは既定。作るのは Main session）。
    pub fn new(title: impl Into<String>, goal: impl Into<String>) -> NewEpic {
        NewEpic {
            title: title.into(),
            goal: goal.into(),
            criteria: vec![],
            priority: Priority::Normal,
            machine: None,
            cwd: String::new(),
            base: None,
            depends_on: vec![],
            permission_mode: None,
            created_by: default_creator(),
            project_id: None,
            origin: None,
            manual: false,
            base_branch: None,
            hold: false,
            review_fix: false,
            review_pr: None,
            workspace: false,
        }
    }

    /// 手動の Epic（白紙。作るのは人間）。
    pub fn manual(project_id: i64) -> NewEpic {
        NewEpic {
            manual: true,
            project_id: Some(project_id),
            created_by: "human".into(),
            ..NewEpic::new("", "")
        }
    }
}

/// アカウント間の依頼を受けて作った Epic の出どころ。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Origin {
    pub account: String,
    pub epic_id: Option<i64>,
    pub link_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Epic {
    pub id: i64,
    pub title: String,
    pub goal: String,
    pub state: EpicState,
    pub priority: Priority,
    pub project_id: Option<i64>,
    pub agent: Option<String>,
    /// Epic Agent の claude の会話の ID（起こし直すときに続ける）
    pub session_id: Option<String>,
    pub machine: Option<String>,
    pub cwd: String,
    pub base: Option<String>,
    pub depends_on: Vec<i64>,
    pub permission_mode: Option<String>,
    pub workdir: Option<String>,
    pub branch: Option<String>,
    pub base_rev: Option<String>,
    pub summary: Option<String>,
    pub result_path: Option<String>,
    /// 作業を再開するための情報（Epic Agent が書き残す）
    pub handoff: Handoff,
    pub origin: Option<Origin>,
    /// worktree に置いた共有・複製のもの
    pub worktree_extras: Vec<String>,
    /// 完了後の worktree の後始末を済ませた
    pub worktree_done: bool,
    /// 残ったファイルがあっても worktree を片付けるよう頼まれた
    pub cleanup_requested: bool,
    /// 成果を変更スタックに積んだ
    pub change_registered: bool,
    /// Epic Agent が頼んだ区切りの Change のタイトル（まだ積んでいないもの）
    pub checkpoint_request: Option<String>,
    /// 積んだ区切りの数
    pub checkpoint_count: i64,
    /// 開き直した後、成果を新しい Change として積む回（0 は最初の Change）
    pub change_round: i64,
    /// リモートでの実行が未対応である旨を知らせた
    pub remote_notified: bool,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    /// 失敗・中止からやり直したときに、起こし直す Epic Agent へ起動時の入力で渡す説明（渡したら None）
    pub retry_brief: Option<String>,
    /// 手動の Epic（人間が画面で作った白紙の Epic。goal・完了条件は Epic Agent が人間と決めて書く）
    pub manual: bool,
    /// 基準のブランチ（分岐元であり、mode=merge のマージ先）。`None` = まだ決めていない、
    /// `Some("")` = 前からある Epic（リポジトリの基準のブランチを受け継ぐ）、`Some("HEAD")` = ブランチが無い
    pub base_branch: Option<String>,
    /// 自動の片付けで消したブランチの先頭のコミット（消していなければ `None`）
    pub branch_removed: Option<String>,
    /// 閉じても自動でマージしない（マージの確認待ちにする。人間が頼んだときだけ）
    #[serde(default)]
    pub hold: bool,
    /// 凍結中（レビュー待ち）のブランチへのレビュー対応
    #[serde(default)]
    pub review_fix: bool,
    /// 実行基盤ごと止まったときに、ccc2 が Epic Agent を自動で起こし直した回数（1 回まで）
    #[serde(default)]
    pub auto_resumed: i64,
    /// アカウントの workspace（暗号化した作業の場所）を使う。印のある Epic の Agent だけが
    /// workspace のパスを受け取り、読み書きできる（docs/ccc2-secure-workspace.md 7 章）
    #[serde(default)]
    pub workspace: bool,
}

impl Epic {
    pub(crate) const COLUMNS: &'static str = "id, title, goal, state, priority, project_id, agent, session_id,
        machine, cwd, base, depends_on, permission_mode, workdir, branch, base_rev, summary, result_path,
        handoff, origin_account, origin_epic_id, origin_link_id, worktree_extras, worktree_done,
        cleanup_requested, change_registered, checkpoint_request, checkpoint_count, change_round,
        remote_notified, created_by, created_at, updated_at, finished_at, retry_brief, manual,
        base_branch, branch_removed, hold, review_fix, auto_resumed, workspace";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(3)?;
        let priority: String = r.get(4)?;
        let deps: String = r.get(11)?;
        let handoff: String = r.get(18)?;
        let origin_account: Option<String> = r.get(19)?;
        let origin_link: Option<i64> = r.get(21)?;
        let extras: String = r.get(22)?;
        Ok(Epic {
            id: r.get(0)?,
            title: r.get(1)?,
            goal: r.get(2)?,
            state: EpicState::parse(&state).unwrap_or(EpicState::Pending),
            priority: Priority::parse(&priority).unwrap_or(Priority::Normal),
            project_id: r.get(5)?,
            agent: r.get(6)?,
            session_id: r.get(7)?,
            machine: r.get(8)?,
            cwd: r.get(9)?,
            base: r.get(10)?,
            depends_on: serde_json::from_str(&deps).unwrap_or_default(),
            permission_mode: r.get(12)?,
            workdir: r.get(13)?,
            branch: r.get(14)?,
            base_rev: r.get(15)?,
            summary: r.get(16)?,
            result_path: r.get(17)?,
            handoff: Handoff::from_json(&handoff),
            origin: match (origin_account, origin_link) {
                (Some(account), Some(link_id)) => Some(Origin {
                    account,
                    epic_id: r.get(20)?,
                    link_id,
                }),
                _ => None,
            },
            worktree_extras: serde_json::from_str(&extras).unwrap_or_default(),
            worktree_done: r.get::<_, i64>(23)? != 0,
            cleanup_requested: r.get::<_, i64>(24)? != 0,
            change_registered: r.get::<_, i64>(25)? != 0,
            checkpoint_request: r.get(26)?,
            checkpoint_count: r.get(27)?,
            change_round: r.get(28)?,
            remote_notified: r.get::<_, i64>(29)? != 0,
            created_by: r.get(30)?,
            created_at: r.get(31)?,
            updated_at: r.get(32)?,
            finished_at: r.get(33)?,
            retry_brief: r.get(34)?,
            manual: r.get::<_, i64>(35)? != 0,
            base_branch: r.get(36)?,
            branch_removed: r.get(37)?,
            hold: r.get::<_, i64>(38)? != 0,
            review_fix: r.get::<_, i64>(39)? != 0,
            auto_resumed: r.get(40)?,
            workspace: r.get::<_, i64>(41)? != 0,
        })
    }

    /// 実際に作業するディレクトリ（worktree があればそちら）。
    pub fn effective_dir(&self) -> &str {
        self.workdir.as_deref().unwrap_or(&self.cwd)
    }

    /// 画面・報告に出すタイトル（手動の Epic でタイトルがまだ無いときは、その旨）。
    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            "（手動の Epic・タイトル未定）".into()
        } else {
            self.title.clone()
        }
    }

    /// 実行基盤上のエージェント名。
    pub fn agent_name(&self) -> String {
        format!("epic-{}", self.id)
    }

    /// 決まっている基準のブランチ（まだ決めていない・前からある Epic で受け継いでいないときは `None`）。
    pub fn known_base_branch(&self) -> Option<&str> {
        self.base_branch.as_deref().filter(|b| !b.is_empty())
    }
}

/// Epic の完了条件。番号は Epic ごとの連番。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Criterion {
    pub epic_id: i64,
    pub seq: i64,
    pub text: String,
    pub state: CriterionState,
    /// 満たした・満たしていない根拠、または見送る理由
    pub note: String,
    pub created_by: String,
    pub updated_at: i64,
}

impl Criterion {
    pub(crate) const COLUMNS: &'static str =
        "epic_id, seq, text, state, note, created_by, updated_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(3)?;
        Ok(Criterion {
            epic_id: r.get(0)?,
            seq: r.get(1)?,
            text: r.get(2)?,
            state: CriterionState::parse(&state).unwrap_or(CriterionState::Open),
            note: r.get(4)?,
            created_by: r.get(5)?,
            updated_at: r.get(6)?,
        })
    }

    /// 閉じてよい状態か（満たした、または見送った）。
    pub fn settled(&self) -> bool {
        matches!(self.state, CriterionState::Met | CriterionState::Waived)
    }
}

/// 完了の報告での、条件ごとの結果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CriterionResult {
    pub seq: i64,
    pub met: bool,
    pub note: String,
}

/// 完了の報告で Epic Agent が残した「人間が決めること」。番号は Epic ごとの連番。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    pub epic_id: i64,
    pub seq: i64,
    pub kind: DecisionKind,
    /// 何を決めるか（試し直していない直しなら、どの直しを何で確かめていないか）
    pub text: String,
    /// 選択肢
    pub options: String,
    /// Epic Agent の推し
    pub recommend: String,
    /// 関わる Task・成果物・コミット
    pub refs: String,
    pub state: DecisionState,
    /// 人間の答え、または見送る理由
    pub resolution: String,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Decision {
    pub(crate) const COLUMNS: &'static str = "epic_id, seq, kind, text, options, recommend, refs, state, resolution, created_by, created_at, updated_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let kind: String = r.get(2)?;
        let state: String = r.get(7)?;
        Ok(Decision {
            epic_id: r.get(0)?,
            seq: r.get(1)?,
            kind: DecisionKind::parse(&kind).unwrap_or(DecisionKind::Choice),
            text: r.get(3)?,
            options: r.get(4)?,
            recommend: r.get(5)?,
            refs: r.get(6)?,
            state: DecisionState::parse(&state).unwrap_or(DecisionState::Open),
            resolution: r.get(8)?,
            created_by: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
        })
    }

    /// まだ人間の答えも見送る理由も付いていないか。
    pub fn is_open(&self) -> bool {
        self.state == DecisionState::Open
    }

    /// 1 行の説明（知らせ・確認用の形に使う）。
    pub fn line(&self) -> String {
        let mut s = format!(
            "D{}. [{}] {}",
            self.seq,
            self.kind.label(),
            self.text.trim()
        );
        if !self.options.trim().is_empty() {
            s.push_str(&format!(" / 選択肢: {}", self.options.trim()));
        }
        if !self.recommend.trim().is_empty() {
            s.push_str(&format!(" / 推し: {}", self.recommend.trim()));
        }
        if !self.refs.trim().is_empty() {
            s.push_str(&format!(" / 関わるもの: {}", self.refs.trim()));
        }
        if !self.is_open() {
            s.push_str(&format!(
                " — {}: {}",
                self.state.label(),
                self.resolution.trim()
            ));
        }
        s.replace('\n', " ")
    }
}

/// 完了の報告で書く、人間が決めること 1 件。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NewDecision {
    pub kind: Option<DecisionKind>,
    pub text: String,
    pub options: String,
    pub recommend: String,
    pub refs: String,
}

/// 閉じるときに、人間が決めること 1 件へ付けるもの。
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionSettle {
    /// 人間の答え（フォームの答え・answer への言及など）
    Answer(String),
    /// 範囲の外として見送る理由
    Waive(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewArtifact {
    pub epic_id: i64,
    pub task_seq: Option<i64>,
    pub kind: ArtifactKind,
    pub location: String,
    pub note: String,
    pub created_by: String,
}

/// Epic・Task の成果物（ファイル・生成データの場所・PR・Change など）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub id: i64,
    pub epic_id: i64,
    pub task_seq: Option<i64>,
    pub kind: ArtifactKind,
    pub location: String,
    pub note: String,
    pub created_by: String,
    pub created_at: i64,
}

impl Artifact {
    pub(crate) const COLUMNS: &'static str =
        "id, epic_id, task_seq, kind, location, note, created_by, created_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let kind: String = r.get(3)?;
        Ok(Artifact {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            task_seq: r.get(2)?,
            kind: ArtifactKind::parse(&kind).unwrap_or(ArtifactKind::Other),
            location: r.get(4)?,
            note: r.get(5)?,
            created_by: r.get(6)?,
            created_at: r.get(7)?,
        })
    }
}

/// statusLine から読んだ、ある時点の利用量（claude のプロセスごとの累計）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageSample {
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub cost_usd: f64,
    pub duration_ms: i64,
    pub context_pct: Option<f64>,
}

/// 応答 1 回分のトークン数（API の中継が写し取る）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    /// キャッシュの書き（5 分と 1 時間の合計）
    pub cache_write: i64,
    /// `cache_write` のうち 1 時間のキャッシュの書き（単価が違う）
    pub cache_write_1h: i64,
}

/// エージェントを 1 回起動してから止まるまでの利用量。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageRun {
    pub id: i64,
    pub agent: String,
    pub epic_id: Option<i64>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    pub ended_at: Option<i64>,
    /// 料金（中継が数えたトークン数 × 単価。中継が無かった起動は statusLine の累計から。docs/ccc2-usage-cost.md）
    pub cost_usd: f64,
    pub duration_ms: i64,
    pub context_max_pct: Option<f64>,
    pub tokens: Tokens,
}

impl UsageRun {
    pub(crate) const COLUMNS: &'static str =
        "id, agent, epic_id, session_id, model, started_at, updated_at, ended_at,
        COALESCE(api_cost_usd, cost_usd), duration_ms, context_max_pct, input_tokens, output_tokens,
        cache_read_tokens, cache_write_tokens, cache_write_1h_tokens";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(UsageRun {
            id: r.get(0)?,
            agent: r.get(1)?,
            epic_id: r.get(2)?,
            session_id: r.get(3)?,
            model: r.get(4)?,
            started_at: r.get(5)?,
            updated_at: r.get(6)?,
            ended_at: r.get(7)?,
            cost_usd: r.get(8)?,
            duration_ms: r.get(9)?,
            context_max_pct: r.get(10)?,
            tokens: Tokens {
                input: r.get(11)?,
                output: r.get(12)?,
                cache_read: r.get(13)?,
                cache_write: r.get(14)?,
                cache_write_1h: r.get(15)?,
            },
        })
    }
}

/// 利用量の合計。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTotal {
    pub cost_usd: f64,
    pub duration_ms: i64,
    pub tokens: Tokens,
    pub runs: i64,
}

/// 日ごとの利用量（エージェントごと）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageDay {
    /// `YYYY-MM-DD`（手元の時刻）
    pub day: String,
    pub agent: String,
    pub epic_id: Option<i64>,
    pub cost_usd: f64,
    pub duration_ms: i64,
    pub tokens: Tokens,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewMessage {
    pub epic_id: Option<i64>,
    pub kind: MessageKind,
    pub author: String,
    pub body: String,
    /// 対象の要素（`epic:3` / `msg:12` / `change:5` / `bundle:2`）。
    pub reference: Option<String>,
    pub notify_main: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub id: i64,
    pub epic_id: Option<i64>,
    pub kind: MessageKind,
    pub author: String,
    pub body: String,
    pub reference: Option<String>,
    /// 0 = 知らせない、1 = 未通知、2 = 通知済み、3 = 未通知（答えの要らない知らせ。次の入力に添えて渡す）
    pub notify_main: i64,
    pub created_at: i64,
}

/// Epic Agent が確認・質問で止まった記録の参照（`prompt:<Epic>`）。Main の会話の欄に出す印。
pub fn prompt_reference(epic_id: i64) -> String {
    format!("prompt:{epic_id}")
}

/// `Message::notify_main`: 未通知（すぐ Main session に渡す）
pub const NOTIFY_PENDING: i64 = 1;
/// `Message::notify_main`: 未通知の、答えの要らない知らせ（Main session を起こさず、次の入力に添えて渡す）
pub const NOTIFY_QUIET: i64 = 3;

impl Message {
    /// 答えの要らない知らせ（Main session を起こさず、次の入力に添えて渡す）か。
    pub fn is_quiet(&self) -> bool {
        self.notify_main == NOTIFY_QUIET
    }

    pub(crate) const COLUMNS: &'static str =
        "id, epic_id, kind, author, body, reference, notify_main, created_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let kind: String = r.get(2)?;
        Ok(Message {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            kind: MessageKind::parse(&kind).unwrap_or(MessageKind::System),
            author: r.get(3)?,
            body: r.get(4)?,
            reference: r.get(5)?,
            notify_main: r.get(6)?,
            created_at: r.get(7)?,
        })
    }

    /// 人間が書いたもの（指示・質問・判断など）。
    pub fn by_human(&self) -> bool {
        self.author == "human"
    }
}

#[derive(Debug, Clone)]
pub struct OutboxItem {
    pub id: i64,
    pub target: String,
    pub text: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    /// 人間が入力欄から送った入力（`enqueue_human`）
    pub human: bool,
    /// 人間が「今すぐ渡す」を押した（Main が作業中でも送る）
    pub urgent: bool,
    /// 「届いていません」と Main session に知らせた時刻（知らせていなければ None。`outbox_late_noticed`）
    pub late_noticed_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct NewChange {
    pub epic_id: Option<i64>,
    pub repo: String,
    pub branch: String,
    pub base_rev: String,
    pub head_rev: String,
    pub change_id: String,
    pub title: String,
    /// 基準のブランチ（当て先。Epic のもの）
    pub base_branch: String,
    /// 自動でマージせず、マージの確認待ちにする（Epic の hold）
    pub held: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub id: i64,
    pub epic_id: Option<i64>,
    pub repo: String,
    pub branch: String,
    pub base_rev: String,
    pub head_rev: String,
    pub change_id: String,
    pub title: String,
    pub state: ChangeState,
    pub conflict: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// 基準のブランチ（当て先。マージする先。'' は分からないもの）
    pub base_branch: String,
    /// マージを待っている理由（未コミットの変更・テストの失敗など。無ければ None）
    pub blocked: Option<String>,
    /// 衝突・テストの失敗の解消が続けて失敗した回数（2 回で自動の解消をやめる）
    pub attempts: i64,
}

impl Change {
    pub(crate) const COLUMNS: &'static str = "id, epic_id, repo, branch, base_rev, head_rev, change_id, title, state, conflict, created_at, updated_at, base_branch, blocked, attempts";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(8)?;
        Ok(Change {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            repo: r.get(2)?,
            branch: r.get(3)?,
            base_rev: r.get(4)?,
            head_rev: r.get(5)?,
            change_id: r.get(6)?,
            title: r.get(7)?,
            state: ChangeState::parse(&state).unwrap_or(ChangeState::Stacked),
            conflict: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
            base_branch: r.get(12)?,
            blocked: r.get(13)?,
            attempts: r.get(14)?,
        })
    }
}

/// Project の幹かフィーチャーブランチ（specs/ccc2/feature-branches.md）。
/// リポジトリ（`repo`。本体のリポジトリの根）と名前（手元のブランチの名前）で 1 つに決まる。
/// Epic の当て先は `epics.base_branch` の名前で、この `name` と同じ。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Feature {
    pub id: i64,
    pub project_id: Option<i64>,
    pub repo: String,
    pub name: String,
    pub kind: FeatureKind,
    /// 分岐元（幹は None）
    pub parent_id: Option<i64>,
    /// 分岐の時点（分岐元のどのコミットから分かれたか。載せ替えの起点）
    pub fork_rev: Option<String>,
    pub state: FeatureState,
    /// PR の時点（レビュー待ちにしたときの先頭）
    pub pr_rev: Option<String>,
    /// マージの時点（マージされたと確定したときの先頭）
    pub merged_rev: Option<String>,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
    /// 載せ替えの衝突の印（どのコミット・どのファイルか）
    pub conflict: Option<String>,
    /// 「マージされたようです」と知らせたときの先頭（同じ先頭で 2 度知らせない）
    pub merged_hint: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// 削除したときの元の名前（手元のブランチを canceled/… に付け替えたもの。戻すときに使う）
    pub canceled_from: Option<String>,
}

impl Feature {
    pub(crate) const COLUMNS: &'static str = "id, project_id, repo, name, kind, parent_id, fork_rev, state, pr_rev, merged_rev, pr_url, pr_number, conflict, merged_hint, created_at, updated_at, canceled_from";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(Feature {
            id: r.get(0)?,
            project_id: r.get(1)?,
            repo: r.get(2)?,
            name: r.get(3)?,
            kind: FeatureKind::parse(&r.get::<_, String>(4)?).unwrap_or(FeatureKind::Feature),
            parent_id: r.get(5)?,
            fork_rev: r.get(6)?,
            state: FeatureState::parse(&r.get::<_, String>(7)?).unwrap_or(FeatureState::Open),
            pr_rev: r.get(8)?,
            merged_rev: r.get(9)?,
            pr_url: r.get(10)?,
            pr_number: r.get(11)?,
            conflict: r.get(12)?,
            merged_hint: r.get(13)?,
            created_at: r.get(14)?,
            updated_at: r.get(15)?,
            canceled_from: r.get(16)?,
        })
    }

    pub fn is_trunk(&self) -> bool {
        self.kind == FeatureKind::Trunk
    }

    /// このブランチに当たっている、終わっていない Epic か。
    /// 名前だけで結び付けない（ほかの Project にも同じ名前のブランチ、たとえば main がある）。
    pub fn targeted_by_epic(&self, e: &Epic) -> bool {
        e.project_id == self.project_id
            && e.base_branch.as_deref() == Some(self.name.as_str())
            && !e.state.is_finished()
    }

    /// このブランチを当て先とする、片付いていない Change か（同じリポジトリか、Epic が同じ Project のもの）。
    /// `epics` は Change の Epic の Project を引くためのもの。
    pub fn targeted_by_change(&self, c: &Change, epics: &[Epic]) -> bool {
        c.base_branch == self.name
            && c.state.is_open()
            && (c.repo == self.repo
                || (self.project_id.is_some()
                    && c.epic_id
                        .and_then(|id| epics.iter().find(|e| e.id == id))
                        .is_some_and(|e| e.project_id == self.project_id)))
    }

    /// 画面・報告に出す状態（幹は「幹」）。
    pub fn state_label(&self) -> &'static str {
        if self.is_trunk() {
            "default"
        } else {
            self.state.label()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewFeature {
    pub project_id: Option<i64>,
    pub repo: String,
    pub name: String,
    pub kind: Option<FeatureKind>,
    pub parent_id: Option<i64>,
    pub fork_rev: Option<String>,
    /// 作るときの状態（既定は作業中。手元に無いブランチを移行で登録するときは取り下げ）
    pub state: Option<FeatureState>,
}

/// Project の色（作った順に割り当てる）。
pub const PROJECT_COLORS: &[u32] = &[
    0x4f8cff, 0x2fbf71, 0xe5a50a, 0xc061cb, 0x26a5a4, 0xe66100, 0xd35d8c, 0x8f9cff,
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewProject {
    pub name: String,
    /// 接続先（~/.ssh/config の Host 名）。None ならローカル
    #[serde(default)]
    pub host: Option<String>,
    pub dir: String,
    /// 共有するディレクトリ（Project のディレクトリからの相対パス）
    #[serde(default)]
    pub shared: Vec<String>,
    /// 複製するファイル・ディレクトリ（同上）
    #[serde(default)]
    pub copied: Vec<String>,
    /// 片付けで消してよいもの（worktree の中のパターン。cleanup.rs）
    #[serde(default)]
    pub cleanup: Vec<String>,
    /// 追加の指示（Markdown。その Project の Epic Agent に渡す）
    #[serde(default)]
    pub instructions: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub host: Option<String>,
    pub dir: String,
    pub color: u32,
    pub created_at: i64,
    pub updated_at: i64,
    /// 共有するディレクトリ。worktree にはシンボリックリンクを置き、生成物を本来の場所に出す
    pub shared: Vec<String>,
    /// 複製するファイル・ディレクトリ。worktree を作るときに複製する（.env など）
    pub copied: Vec<String>,
    /// 片付けで消してよいもの（target/ など再生成できる生成物のパターン）。
    /// 終わった Epic の worktree に残ったファイルがすべてこれに当たれば、知らせずに片付ける
    pub cleanup: Vec<String>,
    /// 追加の指示（Markdown）。この Project で起動する Epic Agent の役割の説明（--append-system-prompt）に足す
    #[serde(default)]
    pub instructions: String,
    /// 取り込み済みの Epic のブランチと worktree を自動で片付けない（既定は片付ける）
    #[serde(default)]
    pub auto_cleanup_off: bool,
    /// この Project の Epic Agent には、止まっている間のキャッシュを保つ入力を送らない（既定は送る。docs/ccc2-cache-keepalive.md）
    #[serde(default)]
    pub keepalive_off: bool,
    /// 状態の通知（macOS・Slack）の文に Epic の題名を入れない（既定は入れる。docs/ccc2-notifications.md 1.1）
    #[serde(default)]
    pub notify_title_off: bool,
    /// 作ったもの（`human`: 人間が画面で / `main`: Main session が人間の依頼で）
    #[serde(default = "default_project_creator")]
    pub created_by: String,
    /// 幹（PR のマージ先になる基準のブランチ）の名前。None はまだ決めていない
    #[serde(default)]
    pub trunk: Option<String>,
    /// 幹への直接のマージを許す（許さない Project では、Epic は必ずフィーチャーブランチに当てる）
    #[serde(default = "default_true")]
    pub trunk_merge: bool,
    /// PR のマージの方式（マージされたかを気づく判定の順に使う）
    #[serde(default = "default_pr_merge_method")]
    pub pr_merge_method: PrMergeMethod,
    /// マージの前のテスト（空なら流さない。空白で区切って、シェルを介さずに動かす）
    #[serde(default)]
    pub merge_test: String,
}

fn default_true() -> bool {
    true
}

fn default_pr_merge_method() -> PrMergeMethod {
    PrMergeMethod::Squash
}

fn default_project_creator() -> String {
    PROJECT_BY_HUMAN.into()
}

/// Project を人間が画面で作ったときの created_by。
pub const PROJECT_BY_HUMAN: &str = "human";
/// Project を Main session が人間の依頼で作ったときの created_by。
pub const PROJECT_BY_MAIN: &str = "main";

impl Project {
    pub(crate) const COLUMNS: &'static str = "id, name, host, dir, color, created_at, updated_at, shared, copied, cleanup, instructions, auto_cleanup_off, created_by, trunk, trunk_merge, pr_merge_method, merge_test, keepalive_off, notify_title_off";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(Project {
            id: r.get(0)?,
            name: r.get(1)?,
            host: r.get(2)?,
            dir: r.get(3)?,
            color: r.get::<_, i64>(4)? as u32,
            created_at: r.get(5)?,
            updated_at: r.get(6)?,
            shared: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
            copied: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
            cleanup: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
            instructions: r.get(10)?,
            auto_cleanup_off: r.get::<_, i64>(11)? != 0,
            created_by: r.get(12)?,
            trunk: r.get(13)?,
            trunk_merge: r.get::<_, i64>(14)? != 0,
            pr_merge_method: PrMergeMethod::parse(&r.get::<_, String>(15)?)
                .unwrap_or(PrMergeMethod::Squash),
            merge_test: r.get(16)?,
            keepalive_off: r.get::<_, i64>(17)? != 0,
            notify_title_off: r.get::<_, i64>(18)? != 0,
        })
    }

    /// 場所の表示（`host:dir` か `dir`）。
    pub fn location(&self) -> String {
        match &self.host {
            Some(h) => format!("{h}:{}", self.dir),
            None => self.dir.clone(),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.host.is_some()
    }

    /// Main session が（人間の依頼で）作った Project か。
    pub fn by_main(&self) -> bool {
        self.created_by == PROJECT_BY_MAIN
    }
}

/// Epic の中の作業。番号は Epic ごとの連番（`seq`）で、「#11.3」のように呼ぶ。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: i64,
    pub epic_id: i64,
    pub seq: i64,
    pub title: String,
    pub detail: String,
    pub state: TaskState,
    /// 待ちのとき、何を待っているか
    pub wait_reason: String,
    /// 担当（サブエージェントの名前など。Epic Agent が自由に書く）
    pub assignee: String,
    /// 作業を再開するための情報
    pub handoff: Handoff,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// この Task の完了条件（sub goal）。空なら未設定（古い Task など）
    pub goal: String,
    /// 完了条件を確かめた結果（done にしたときの根拠）や、取り下げた理由
    pub result: String,
    /// この Task で満たす Epic の完了条件の番号。覆っている Task がすべて done なら、その条件は満たしたことになる
    pub covers: Vec<i64>,
}

impl Task {
    pub(crate) const COLUMNS: &'static str =
        "id, epic_id, seq, title, detail, state, wait_reason, assignee, handoff,
        created_by, created_at, updated_at, goal, result, covers";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(5)?;
        let handoff: String = r.get(8)?;
        Ok(Task {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            seq: r.get(2)?,
            title: r.get(3)?,
            detail: r.get(4)?,
            state: TaskState::parse(&state).unwrap_or(TaskState::Todo),
            wait_reason: r.get(6)?,
            assignee: r.get(7)?,
            handoff: Handoff::from_json(&handoff),
            created_by: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
            goal: r.get(12)?,
            result: r.get(13)?,
            covers: serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_default(),
        })
    }

    /// 「#11.3」
    pub fn label(&self) -> String {
        format!("#{}.{}", self.epic_id, self.seq)
    }
}

/// 新しい Task。
#[derive(Debug, Clone, Default)]
pub struct NewTask {
    pub title: String,
    pub detail: String,
    /// 完了条件（sub goal）
    pub goal: String,
    /// この Task で満たす Epic の完了条件の番号
    pub covers: Vec<i64>,
    pub created_by: String,
}

/// Task の更新（None の項目は変えない）。
#[derive(Debug, Clone, Default)]
pub struct TaskUpdate {
    pub state: Option<TaskState>,
    pub title: Option<String>,
    pub detail: Option<String>,
    pub wait_reason: Option<String>,
    pub assignee: Option<String>,
    pub handoff: Option<Handoff>,
    pub goal: Option<String>,
    pub result: Option<String>,
    pub covers: Option<Vec<i64>>,
}

/// ccc2 の外で作られた git worktree（Claude Code のサブエージェントの `isolation: worktree` など）を
/// 調べた結果。ccc2 本体が見つけて Task Board（meta）に残し、Main session の worktree_cleanup が使う。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StrayWorktree {
    /// worktree の場所
    pub path: String,
    /// 本体のリポジトリの場所
    pub repo: String,
    /// ブランチ（HEAD を切り離していれば None）
    pub branch: Option<String>,
    /// HEAD の commit
    pub head: Option<String>,
    /// 結び付いた Epic（作った Epic Agent が分かったとき）
    pub epic_id: Option<i64>,
    /// 消しても何も失われないか（下の problems が空で、Epic が終わっている）
    pub safe: bool,
    /// 消すと失われるもの・消せない理由（人間が読む文）
    pub problems: Vec<String>,
    /// 大きさ（バイト。ディスク上で使っている量）
    pub size: u64,
    /// .gitignore されたもの（target/ など）の数
    pub ignored: usize,
}
