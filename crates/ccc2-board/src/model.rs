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

// Epic の中の作業（Task）の状態。Epic Agent が更新する。
text_enum!(TaskState {
    Todo => "todo", "未着手";
    Doing => "doing", "作業中";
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
});

text_enum!(ChangeState {
    Stacked => "stacked", "積み上げ中";
    Bundled => "bundled", "PR 準備済み";
    Merged => "merged", "取り込み済み";
    Dropped => "dropped", "取り下げ";
});

text_enum!(BundleState {
    Proposed => "proposed", "提案中";
    Approved => "approved", "承認済み";
    Created => "created", "ブランチ作成済み";
    Rejected => "rejected", "却下";
    Failed => "failed", "失敗";
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewEpic {
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub worktree: bool,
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
}

fn default_creator() -> String {
    "main".into()
}

impl NewEpic {
    /// タイトルと目的だけを決めた Epic （ほかは既定。作るのは Main session）。
    pub fn new(title: impl Into<String>, goal: impl Into<String>) -> NewEpic {
        NewEpic {
            title: title.into(),
            goal: goal.into(),
            machine: None,
            cwd: String::new(),
            worktree: false,
            base: None,
            depends_on: vec![],
            permission_mode: None,
            created_by: default_creator(),
            project_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Epic {
    pub id: i64,
    pub title: String,
    pub goal: String,
    pub state: EpicState,
    pub agent: Option<String>,
    pub machine: Option<String>,
    pub cwd: String,
    pub worktree: bool,
    pub base: Option<String>,
    pub depends_on: Vec<i64>,
    pub permission_mode: Option<String>,
    pub workdir: Option<String>,
    pub branch: Option<String>,
    pub base_rev: Option<String>,
    pub summary: Option<String>,
    pub result_path: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub project_id: Option<i64>,
    /// 作業を再開するのに必要十分な情報（Epic Agent が書き残す）
    pub handoff: String,
    /// Epic Agent の claude の会話の ID（起こし直すときに続ける）
    pub session_id: Option<String>,
}

impl Epic {
    pub(crate) const COLUMNS: &'static str = "id, title, goal, state, agent, machine, cwd, worktree, base, depends_on,
        permission_mode, workdir, branch, base_rev, summary, result_path, created_by, created_at, updated_at, finished_at,
        project_id, handoff, session_id";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(3)?;
        let deps: String = r.get(9)?;
        Ok(Epic {
            id: r.get(0)?,
            title: r.get(1)?,
            goal: r.get(2)?,
            state: EpicState::parse(&state).unwrap_or(EpicState::Pending),
            agent: r.get(4)?,
            machine: r.get(5)?,
            cwd: r.get(6)?,
            worktree: r.get::<_, i64>(7)? != 0,
            base: r.get(8)?,
            depends_on: serde_json::from_str(&deps).unwrap_or_default(),
            permission_mode: r.get(10)?,
            workdir: r.get(11)?,
            branch: r.get(12)?,
            base_rev: r.get(13)?,
            summary: r.get(14)?,
            result_path: r.get(15)?,
            created_by: r.get(16)?,
            created_at: r.get(17)?,
            updated_at: r.get(18)?,
            finished_at: r.get(19)?,
            project_id: r.get(20)?,
            handoff: r.get(21)?,
            session_id: r.get(22)?,
        })
    }

    /// 実際に作業するディレクトリ（worktree があればそちら）。
    pub fn effective_dir(&self) -> &str {
        self.workdir.as_deref().unwrap_or(&self.cwd)
    }

    /// 実行基盤上のエージェント名。
    pub fn agent_name(&self) -> String {
        format!("epic-{}", self.id)
    }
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
    /// 0 = 知らせない、1 = 未通知、2 = 通知済み
    pub notify_main: i64,
    pub created_at: i64,
}

impl Message {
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
}

#[derive(Debug, Clone)]
pub struct OutboxItem {
    pub id: i64,
    pub target: String,
    pub text: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Agent {
    pub name: String,
    /// `main` / `worker`
    pub role: String,
    pub epic_id: Option<i64>,
    pub live: bool,
    pub status: Option<String>,
    pub status_kind: Option<String>,
    pub status_msg: Option<String>,
    pub address: Option<String>,
    pub updated_at: i64,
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
}

impl Change {
    pub(crate) const COLUMNS: &'static str = "id, epic_id, repo, branch, base_rev, head_rev, change_id, title, state, conflict, created_at, updated_at";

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
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewBundle {
    pub repo: String,
    pub title: String,
    #[serde(default)]
    pub note: String,
    pub change_ids: Vec<i64>,
    /// 人間の事前の指示により、承認を待たずに進めてよいもの。
    #[serde(default)]
    pub auto: bool,
    #[serde(default = "default_creator")]
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bundle {
    pub id: i64,
    pub repo: String,
    pub title: String,
    pub note: String,
    pub change_ids: Vec<i64>,
    pub state: BundleState,
    pub auto: bool,
    pub branch: Option<String>,
    pub result: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Bundle {
    pub(crate) const COLUMNS: &'static str = "id, repo, title, note, change_ids, state, auto, branch, result, created_by, created_at, updated_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let ids: String = r.get(4)?;
        let state: String = r.get(5)?;
        Ok(Bundle {
            id: r.get(0)?,
            repo: r.get(1)?,
            title: r.get(2)?,
            note: r.get(3)?,
            change_ids: serde_json::from_str(&ids).unwrap_or_default(),
            state: BundleState::parse(&state).unwrap_or(BundleState::Proposed),
            auto: r.get::<_, i64>(6)? != 0,
            branch: r.get(7)?,
            result: r.get(8)?,
            created_by: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
        })
    }
}

/// Project の色（作った順に割り当てる）。
pub const PROJECT_COLORS: &[u32] = &[
    0x4f8cff, 0x2fbf71, 0xe5a50a, 0xc061cb, 0x26a5a4, 0xe66100, 0xd35d8c, 0x8f9cff,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

impl Project {
    pub(crate) const COLUMNS: &'static str =
        "id, name, host, dir, color, created_at, updated_at, shared, copied";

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
    /// 作業を再開するのに必要十分な情報
    pub handoff: String,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Task {
    pub(crate) const COLUMNS: &'static str =
        "id, epic_id, seq, title, detail, state, handoff, created_by, created_at, updated_at";

    pub(crate) fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let state: String = r.get(5)?;
        Ok(Task {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            seq: r.get(2)?,
            title: r.get(3)?,
            detail: r.get(4)?,
            state: TaskState::parse(&state).unwrap_or(TaskState::Todo),
            handoff: r.get(6)?,
            created_by: r.get(7)?,
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    }

    /// 「#11.3」
    pub fn label(&self) -> String {
        format!("#{}.{}", self.epic_id, self.seq)
    }
}

/// Task の更新（None の項目は変えない）。
#[derive(Debug, Clone, Default)]
pub struct TaskUpdate {
    pub state: Option<TaskState>,
    pub title: Option<String>,
    pub detail: Option<String>,
    pub handoff: Option<String>,
}
