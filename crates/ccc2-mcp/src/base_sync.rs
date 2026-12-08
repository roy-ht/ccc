//! PR を作る前と載せ替えの前に、base（分岐元）を GitHub の最新にする（docs/ccc2-base-sync.md）。
//!
//! GitHub と話す（fetch する）のは ccc2 本体の GitHub 連携のスレッド（`Hub`）だけ。ここには、
//! - 頼み（`github.base_sync:<feature_id>`）を置く・読む
//! - 取ってきた base（`refs/ccc/<board>/github/<base>`）と手元の base を比べ、安全なときだけ手元を早送りし、
//!   ブランチの遅れと衝突の見込み（見立て）を調べて、状態（`github.base:<feature_id>`）に置く
//! - 載せ替えの前に、その状態から「待つ・止めて人間に知らせる・行う」を決める
//!
//! を置く。道具・画面・オーケストレーター・Hub から同じものを使う。

use crate::features::{RESTACK_ONTO, project_repo};
use ccc2_board::{Board, Feature, Project, now_ms};
use ccc2_stack::{Repo, Triage};
use serde::{Deserialize, Serialize};

/// base を取ってくる頼み（`github.base_sync:<feature_id>`。値は JSON の `SyncRequest`）。
pub const BASE_SYNC: &str = "github.base_sync:";
/// 取ってきた結果（`github.base:<feature_id>`。値は JSON の `BaseStatus`）。
pub const BASE_STATUS: &str = "github.base:";
/// 頼みを置いてから、取ってくるのを待つ長さ（過ぎたら確かめないまま進める）。
pub const WAIT_MS: i64 = 3 * 60 * 1000;
/// 載せ替えの前に使える状態の古さ（これより古ければ取ってき直す）。
pub const FRESH_MS: i64 = 2 * 60 * 1000;

/// 頼みの理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncWhy {
    /// PR の下書きを置いた（結果を Main session と下書きを置いた Epic に知らせる）
    Draft,
    /// 載せ替えの前（結果はオーケストレーターが載せ替えの知らせに入れる）
    Restack,
    /// 画面で PR の欄・承認の窓を開いた（知らせない）
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRequest {
    pub at: i64,
    pub why: SyncWhy,
    /// PR の下書きの番号（Draft のとき）
    #[serde(default)]
    pub draft: Option<i64>,
}

/// 手元の base と GitHub の base の関係。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LocalState {
    /// 同じ
    Same,
    /// 手元が遅れていたので早送りした（`n` コミット）
    Advanced { n: usize },
    /// 手元が遅れているが早送りしなかった（理由）。GitHub の先頭の上に載せ替える
    Behind { n: usize, why: String },
    /// 手元にしか無いコミットがある（GitHub の先頭は含んでいる）
    Ahead { n: usize },
    /// 食い違っている（手元にしか無いコミットと、GitHub にしか無いコミットの両方がある）。触らない
    Diverged { ahead: usize, behind: usize },
    /// GitHub にこの base のブランチが無い
    NoRemote,
    /// GitHub から取ってきていない（連携が無い・取ってこられない）
    #[default]
    Unverified,
}

/// base との関係（画面・知らせ・PR の作成の前の確かめに使う）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BaseStatus {
    /// base のブランチの名前
    pub base: String,
    /// この状態を作った時刻
    pub at: i64,
    /// GitHub 連携を入れた Project か
    pub github: bool,
    /// 取ってこられなかった理由
    pub error: Option<String>,
    /// 最後に GitHub から取ってきた時刻（ccc2 が取ってきたものか、手元の FETCH_HEAD の時刻）
    pub last_fetched_at: Option<i64>,
    /// GitHub の base の先頭
    pub remote: Option<String>,
    /// 手元の base の先頭（早送りした後）
    pub local: Option<String>,
    pub local_state: LocalState,
    /// 比べた先（載せ替えに使う先頭）
    pub compare: Option<String>,
    /// ブランチが比べた先から遅れているコミットの数
    pub behind: usize,
    /// 衝突の見立て（衝突しそうなときだけ）
    pub triage: Option<Triage>,
}

fn short(r: &str) -> &str {
    &r[..r.len().min(10)]
}

impl BaseStatus {
    /// GitHub の最新を確かめられたか。
    pub fn verified(&self) -> bool {
        !matches!(self.local_state, LocalState::Unverified)
    }

    /// 「確かめられていない（最後に取ってきた時刻）」の文。
    pub fn unverified_text(&self) -> String {
        let why = match (&self.error, self.github) {
            (Some(e), _) => format!("GitHub から取ってこられませんでした: {e}"),
            (None, false) => "この Project は GitHub 連携を入れていません".into(),
            (None, true) => "GitHub から取ってきていません".into(),
        };
        format!(
            "手元の {} が GitHub の最新か確かめられていません（{why}。最後に取ってきた時刻: {}）",
            self.base,
            match self.last_fetched_at {
                Some(t) => crate::github::ago(Some(t)),
                None => "分かりません".into(),
            }
        )
    }

    /// 手元の base と GitHub の base の関係の文。
    pub fn local_text(&self) -> String {
        let b = &self.base;
        match &self.local_state {
            LocalState::Same => format!("手元の {b} は GitHub の {b} と同じです"),
            LocalState::Advanced { n } => format!(
                "手元の {b} が GitHub より {n} コミット遅れていたので、早送りしました（{}）",
                self.local.as_deref().map(short).unwrap_or("")
            ),
            LocalState::Behind { n, why } => format!(
                "手元の {b} は GitHub より {n} コミット遅れていますが、進めていません（{why}）。載せ替えは GitHub の {b} の先頭 {} の上に行います",
                self.remote.as_deref().map(short).unwrap_or("")
            ),
            LocalState::Ahead { n } => format!(
                "手元の {b} に GitHub に無いコミットが {n} 件あります（GitHub の先頭は含んでいます。push されていない変更か確かめてください）"
            ),
            LocalState::Diverged { ahead, behind } => format!(
                "手元の {b} が GitHub の {b} と食い違っています（手元にしか無いコミット {ahead} 件・GitHub にしか無いコミット {behind} 件）。ccc2 は手元の {b} を直しません。人間が確かめてください（手元のコミットを push する・手元を GitHub に合わせる など）"
            ),
            LocalState::NoRemote => {
                format!("GitHub に {b} のブランチがありません（手元の {b} を使います）")
            }
            LocalState::Unverified => self.unverified_text(),
        }
    }

    /// ブランチの遅れと衝突の見込みの文。
    pub fn behind_text(&self, branch: &str) -> String {
        let to = if self.remote.is_some() && self.compare == self.remote {
            format!("GitHub の {}", self.base)
        } else {
            format!("手元の {}", self.base)
        };
        if self.behind == 0 {
            return format!("{branch} は {to} に追従しています（遅れはありません）");
        }
        let c = match &self.triage {
            Some(t) => format!("衝突の見込み: あり（{}）", t.summary()),
            None => "衝突の見込み: なし".into(),
        };
        format!(
            "{branch} は {to} より {} コミット遅れています。{c}。承認の前に「{} の最新を取り込む」（feature_restack）で載せ替えてください",
            self.behind, self.base
        )
    }

    /// 画面（承認の窓・PR を作る欄）に出す 1 行: base が GitHub の最新か・何件遅れているかだけ。
    /// 見立ての詳しい中身は出さない（知らせ・直しの Epic に渡す）。
    pub fn line_text(&self) -> String {
        let b = &self.base;
        if !self.verified() {
            return format!(
                "{b}: GitHub の最新か確かめられていません（最後に確かめた時刻: {}）",
                match self.last_fetched_at {
                    Some(t) => crate::github::ago(Some(t)),
                    None => "分かりません".into(),
                }
            );
        }
        match &self.local_state {
            LocalState::Diverged { ahead, behind } => {
                return format!(
                    "{b}: 手元と GitHub が食い違っています（手元にしか無いコミット {ahead} 件・GitHub にしか無いコミット {behind} 件）"
                );
            }
            LocalState::NoRemote => return format!("{b}: GitHub にこのブランチがありません"),
            _ => {}
        }
        if self.behind > 0 {
            format!(
                "{b}: GitHub の最新より {} 件遅れています（このブランチの元が古い）",
                self.behind
            )
        } else {
            format!("{b}: GitHub の最新です")
        }
    }

    /// 知らせに出す文（関係・遅れ・見立て）。
    pub fn text(&self, branch: &str) -> String {
        let mut s = format!("{}。{}", self.local_text(), self.behind_text(branch));
        if self.verified() {
            // 早送りなどの文と分けて、取ってきた時刻も添える
            s.push_str(&format!(
                "（GitHub から取ってきた時刻: {}）",
                crate::github::ago(self.last_fetched_at)
            ));
        }
        if let Some(t) = &self.triage {
            s.push('\n');
            s.push_str(&t.text());
        }
        s
    }

    /// 載せ替え・PR の作成を止めて人間に確かめるべきか（食い違い）。
    pub fn diverged(&self) -> bool {
        matches!(self.local_state, LocalState::Diverged { .. })
    }
}

/// 頼みを置く。
pub fn request(board: &Board, f: &Feature, why: SyncWhy, draft: Option<i64>) -> Result<(), String> {
    let r = SyncRequest {
        at: now_ms(),
        why,
        draft,
    };
    board
        .set_meta(
            &format!("{BASE_SYNC}{}", f.id),
            &serde_json::to_string(&r).unwrap_or_default(),
        )
        .map_err(|e| e.to_string())
}

/// 置いてある頼み。
pub fn pending(board: &Board, fid: i64) -> Option<SyncRequest> {
    board
        .get_meta(&format!("{BASE_SYNC}{fid}"))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

pub fn load(board: &Board, fid: i64) -> Option<BaseStatus> {
    board
        .get_meta(&format!("{BASE_STATUS}{fid}"))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

pub fn save(board: &Board, fid: i64, s: &BaseStatus) -> Result<(), String> {
    board
        .set_meta(
            &format!("{BASE_STATUS}{fid}"),
            &serde_json::to_string(s).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
}

/// 手元の FETCH_HEAD の時刻（人間・ほかの道具が最後に fetch した時刻）。
pub fn fetch_head_time(repo: &Repo) -> Option<i64> {
    [".git/FETCH_HEAD", "FETCH_HEAD"]
        .iter()
        .filter_map(|p| std::fs::metadata(repo.root.join(p)).ok())
        .filter_map(|m| m.modified().ok())
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .max()
}

fn parent_of(board: &Board, f: &Feature) -> Result<Feature, String> {
    f.parent_id
        .map(|id| board.get_feature(id))
        .transpose()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("{} の分岐元が分かりません", f.name))
}

/// 比べた先に対する、ブランチの遅れと見立てを埋める。
fn fill_behind(repo: &Repo, f: &Feature, s: &mut BaseStatus, label: &str) -> Result<(), String> {
    let head = format!("refs/heads/{}", f.name);
    let Some(to) = s.compare.clone() else {
        return Ok(());
    };
    if repo.try_rev(&head).is_none() {
        return Ok(());
    }
    s.behind = repo.count_commits(&head, &to).map_err(|e| e.to_string())?;
    s.triage = if s.behind > 0 {
        repo.conflict_triage(&to, &head, label, &f.name)
            .map_err(|e| e.to_string())?
    } else {
        None
    };
    Ok(())
}

/// GitHub から取ってきた base（`fetched` の ref。GitHub に無ければ None）で状態を作る。
/// 手元の base が遅れていれば、安全なとき（前に進めるだけで済み、開いている作業ディレクトリに
/// コミットしていない変更が無い）だけ早送りする（GitHub の PR のマージの片付けと同じ決まり）。
/// 食い違っていれば手元は触らない。
pub fn sync_fetched(
    board: &Board,
    p: &Project,
    f: &Feature,
    fetched: Option<&str>,
    now: i64,
) -> Result<BaseStatus, String> {
    crate::shared::with_shared(board, p, || {
        let f = board.get_feature(f.id).map_err(|e| e.to_string())?;
        let parent = parent_of(board, &f)?;
        let repo = project_repo(p)?;
        let full = format!("refs/heads/{}", parent.name);
        let mut s = BaseStatus {
            base: parent.name.clone(),
            at: now,
            github: true,
            last_fetched_at: Some(now),
            ..Default::default()
        };
        let remote = fetched.and_then(|r| repo.try_rev(r));
        let local = repo.try_rev(&full);
        s.remote = remote.clone();
        s.local = local.clone();
        let e = |x: ccc2_stack::GitError| x.to_string();
        s.local_state = match (&remote, &local) {
            (None, _) => LocalState::NoRemote,
            (Some(_), None) => LocalState::Behind {
                n: 0,
                why: format!("手元に {} がありません", parent.name),
            },
            (Some(r), Some(l)) if r == l => LocalState::Same,
            (Some(r), Some(l)) => {
                let behind = repo.count_commits(l, r).map_err(e)?;
                let ahead = repo.count_commits(r, l).map_err(e)?;
                if ahead == 0 {
                    match crate::features::advance_trunk(&repo, &parent.name, r)? {
                        None => {
                            s.local = repo.try_rev(&full);
                            LocalState::Advanced { n: behind }
                        }
                        Some(why) => LocalState::Behind { n: behind, why },
                    }
                } else if behind == 0 {
                    LocalState::Ahead { n: ahead }
                } else {
                    LocalState::Diverged { ahead, behind }
                }
            }
        };
        // 比べる先: 手元が GitHub を含めば手元、そうでなければ GitHub の先頭
        s.compare = match &s.local_state {
            LocalState::Same | LocalState::Advanced { .. } | LocalState::Ahead { .. } => {
                s.local.clone()
            }
            LocalState::NoRemote => s.local.clone(),
            _ => s.remote.clone(),
        };
        let label = if s.compare.is_some() && s.compare == s.remote {
            format!("GitHub の {}", parent.name)
        } else {
            format!("手元の {}", parent.name)
        };
        fill_behind(&repo, &f, &mut s, &label)?;
        Ok(s)
    })
}

/// GitHub から取ってこないで、手元の base だけで状態を作る（連携が無い・取ってこられないとき）。
pub fn local_only(
    board: &Board,
    p: &Project,
    f: &Feature,
    github: bool,
    error: Option<String>,
    now: i64,
) -> Result<BaseStatus, String> {
    let parent = parent_of(board, f)?;
    let repo = project_repo(p)?;
    let prev = load(board, f.id)
        .filter(|s| s.verified())
        .and_then(|s| s.last_fetched_at);
    let mut s = BaseStatus {
        base: parent.name.clone(),
        at: now,
        github,
        error,
        last_fetched_at: prev.max(fetch_head_time(&repo)),
        local: repo.try_rev(&format!("refs/heads/{}", parent.name)),
        local_state: LocalState::Unverified,
        ..Default::default()
    };
    s.compare = s.local.clone();
    fill_behind(&repo, f, &mut s, &format!("手元の {}", parent.name))?;
    Ok(s)
}

/// 載せ替えの前に決めること。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeRestack {
    /// GitHub から取ってくるのを待つ（頼みを残す）
    Wait,
    /// 載せ替えない（食い違い。文を人間に知らせる）
    Hold(String),
    /// 載せ替える（知らせに添える文）
    Go(Option<String>),
}

/// 載せ替えの前に、base を GitHub の最新にしたかを確かめる。
/// - 連携を入れた Project: 新しい状態が無ければ頼みを置いて待つ。手元を早送りできなかったら
///   GitHub の先頭の上に載せ替える（`features.restack_onto:`）。食い違っていれば載せ替えない
/// - 連携の無い Project: 今までどおり手元の base で載せ替え、「確かめられていない」を添える
pub fn before_restack(board: &Board, f: &Feature, now: i64) -> BeforeRestack {
    let Some(p) = f.project_id.and_then(|id| board.get_project(id).ok()) else {
        return BeforeRestack::Go(None);
    };
    let github = board
        .project_github(p.id)
        .map(|g| g.enabled)
        .unwrap_or(false);
    if !github {
        // 今までどおり手元の base で載せ替える。確かめていないことだけを添える
        let s = BaseStatus {
            base: parent_of(board, f).map(|x| x.name).unwrap_or_default(),
            last_fetched_at: project_repo(&p).ok().and_then(|r| fetch_head_time(&r)),
            ..Default::default()
        };
        return BeforeRestack::Go(Some(s.unverified_text()));
    }
    if let Some(r) = pending(board, f.id) {
        if now - r.at < WAIT_MS {
            return BeforeRestack::Wait;
        }
        let _ = board.delete_meta(&format!("{BASE_SYNC}{}", f.id));
        let s = local_only(
            board,
            &p,
            f,
            true,
            Some("ccc2 の GitHub 連携が時間内に取ってきませんでした".into()),
            now,
        );
        if let Ok(s) = &s {
            let _ = save(board, f.id, s);
        }
        return BeforeRestack::Go(s.ok().map(|s| s.unverified_text()));
    }
    let fresh = load(board, f.id).filter(|s| now - s.at < FRESH_MS);
    let Some(s) = fresh else {
        let _ = request(board, f, SyncWhy::Restack, None);
        return BeforeRestack::Wait;
    };
    if s.diverged() {
        return BeforeRestack::Hold(format!(
            "{} の載せ替えを止めました。{}",
            f.name,
            s.local_text()
        ));
    }
    if !s.verified() {
        return BeforeRestack::Go(Some(s.unverified_text()));
    }
    if let (LocalState::Behind { .. }, Some(r)) = (&s.local_state, &s.remote) {
        let _ = board.set_meta(&format!("{RESTACK_ONTO}{}", f.id), r);
    }
    BeforeRestack::Go(Some(s.local_text()))
}

#[cfg(test)]
#[path = "base_sync_tests.rs"]
mod tests;
