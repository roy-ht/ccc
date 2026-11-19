//! Project の Board を開いたら、Explorer でその Project のディレクトリを開く。
//!
//! - 追従する Explorer はアカウントのウィンドウごとに 1 つ。Board を開いた・別の Project の Board に
//!   切り替えたときだけ場所を変える（Explorer の中で人間が動かしても、次に切り替えるまでそのまま）
//! - Epic の詳細・Change の「Explorer」やレビューの「見る」で開いたウィンドウには触らない
//! - 追従する Explorer を閉じていたら、次に Board を開いたときに開き直す（フォーカスは Board に残す）
//! - リモートの Project・ディレクトリが無い Project では開かない

use super::*;
use crate::ui::explorer;
use std::path::{Path, PathBuf};

/// 範囲を `prev` から `next` に変えたとき、Explorer を合わせる Project（同じ Board のままなら無し）。
pub(super) fn follow_target(prev: Scope, next: Scope) -> Option<i64> {
    match next {
        Scope::Project(id) if prev != next => Some(id),
        _ => None,
    }
}

/// 開けないわけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NoDir {
    /// リモートの Project（手元のファイルとしては見られない）
    Remote,
    /// ディレクトリが見つからない
    Missing(String),
}

/// Project の Board に合わせて Explorer で開くディレクトリ。
pub(super) fn project_dir(p: &Project) -> Result<PathBuf, NoDir> {
    if p.is_remote() {
        return Err(NoDir::Remote);
    }
    let dir = Path::new(&p.dir);
    if p.dir.is_empty() || !dir.is_dir() {
        return Err(NoDir::Missing(p.dir.clone()));
    }
    Ok(dir.to_path_buf())
}

impl BoardApp {
    /// 範囲を変え、Project の Board を開いたなら Explorer をその Project のディレクトリに合わせる。
    pub(super) fn change_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let prev = self.scope;
        self.scope = scope;
        if let Some(id) = follow_target(prev, scope) {
            self.follow_project_explorer(id, cx);
        }
    }

    fn follow_project_explorer(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(p) = self.project(id) else { return };
        let name = p.name.clone();
        let open = self.project_explorer.is_some_and(|h| h.read(cx).is_ok());
        let dir = match project_dir(p) {
            Ok(d) => d,
            // リモートの Project を開くたびに知らせるとうるさいので、追従する Explorer を
            // 開いているとき（前の Project のままになるとき）だけわけを出す
            Err(NoDir::Remote) => {
                if open {
                    self.flash(format!(
                        "「{name}」はリモートの Project なので、Explorer は前の場所のままです"
                    ));
                }
                return;
            }
            Err(NoDir::Missing(d)) => {
                self.flash(format!(
                    "「{name}」のディレクトリが見つからないため、Explorer で開けません: {d}"
                ));
                return;
            }
        };
        let owner = self.explorer_owner(&dir.to_string_lossy());
        if open
            && let Some(h) = self.project_explorer
            && h.update(cx, |e, window, cx| {
                e.retarget(dir.clone(), Some(owner.clone()), window, cx)
            })
            .is_ok()
        {
            return;
        }
        self.project_explorer = explorer::open_following(
            dir.to_string_lossy().into_owned(),
            self.account.color,
            Some(owner),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(host: Option<&str>, dir: &str) -> Project {
        Project {
            id: 1,
            name: "p".into(),
            host: host.map(Into::into),
            dir: dir.into(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
        }
    }

    #[test]
    fn follows_only_when_project_board_is_opened_or_switched() {
        use Scope::*;
        assert_eq!(follow_target(Summary, Project(1)), Some(1));
        assert_eq!(follow_target(Project(1), Project(2)), Some(2));
        assert_eq!(follow_target(Unassigned, Project(2)), Some(2));
        // 同じ Board を押し直しても動かさない（Explorer で見ている場所を変えない）
        assert_eq!(follow_target(Project(1), Project(1)), None);
        // Project の Board 以外へ移るときは動かさない
        assert_eq!(follow_target(Project(1), Summary), None);
        assert_eq!(follow_target(Project(1), Unassigned), None);
    }

    #[test]
    fn project_dir_is_local_existing_directory_only() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().to_string_lossy().into_owned();
        assert_eq!(
            project_dir(&project(None, &d)),
            Ok(tmp.path().to_path_buf())
        );
        assert_eq!(
            project_dir(&project(Some("devbox"), "/home/u/w")),
            Err(NoDir::Remote)
        );
        // 手元に同じパスがあってもリモートの Project は開かない
        assert_eq!(
            project_dir(&project(Some("devbox"), &d)),
            Err(NoDir::Remote)
        );
        let gone = tmp.path().join("gone").to_string_lossy().into_owned();
        assert_eq!(
            project_dir(&project(None, &gone)),
            Err(NoDir::Missing(gone.clone()))
        );
        assert_eq!(
            project_dir(&project(None, "")),
            Err(NoDir::Missing(String::new()))
        );
        // ファイルはディレクトリではない
        let f = tmp.path().join("f.txt");
        std::fs::write(&f, "x").unwrap();
        let f = f.to_string_lossy().into_owned();
        assert_eq!(
            project_dir(&project(None, &f)),
            Err(NoDir::Missing(f.clone()))
        );
    }
}
