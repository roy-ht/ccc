//! Project の「Explorer」ボタンで、その Project のディレクトリを Explorer で開く。
//!
//! - Board を開いた・切り替えただけでは開かない（サマリーの各 Project の行と、Board の見出しの
//!   「Explorer」ボタンを押したときだけ開く）
//! - Project の Explorer はアカウントのウィンドウごとに 1 つ。開いていれば、そのウィンドウの場所を
//!   押した Project のディレクトリに変えて前に出す（ウィンドウは増えない）
//! - Epic の詳細・Change の「Explorer」やレビューの「見る」で開いたウィンドウには触らない
//! - リモートの Project・ディレクトリが無い Project では開かず、わけを知らせる
//!
//! ブランチの画面の各ブランチの行の「Explorer」は、そのブランチの先頭のコミットを、checkout も
//! worktree も作らずに git のオブジェクトから読むだけで開く（explorer/git_tree.rs）。
//! - リポジトリとブランチごとに 1 つのウィンドウ。違うブランチは別のウィンドウで並べて開ける
//! - 同じブランチを押し直すと、そのウィンドウを前に出す（ブランチが進んでいれば見出しに出す）

use super::*;
use crate::ui::explorer;
use std::path::{Path, PathBuf};

/// 開けないわけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NoDir {
    /// リモートの Project（手元のファイルとしては見られない）
    Remote,
    /// ディレクトリが見つからない
    Missing(String),
}

/// Project の「Explorer」で開くディレクトリ。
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
    /// Project の「Explorer」ボタン: その Project のディレクトリを Explorer で開く。
    pub(super) fn open_project_explorer(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(p) = self.project(id) else { return };
        let name = p.name.clone();
        let dir = match project_dir(p) {
            Ok(d) => d,
            Err(NoDir::Remote) => {
                self.flash(format!(
                    "「{name}」はリモートの Project なので、Explorer では開けません"
                ));
                cx.notify();
                return;
            }
            Err(NoDir::Missing(d)) => {
                self.flash(format!(
                    "「{name}」のディレクトリが見つからないため、Explorer で開けません: {d}"
                ));
                cx.notify();
                return;
            }
        };
        let owner = self.explorer_owner(&dir.to_string_lossy());
        if let Some(h) = self.project_explorer
            && h.update(cx, |e, window, cx| {
                e.retarget(dir.clone(), Some(owner.clone()), window, cx);
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
        self.project_explorer = explorer::open_for_project(
            dir.to_string_lossy().into_owned(),
            self.account.color,
            Some(owner),
            cx,
        );
    }
}

impl BoardApp {
    /// ブランチの画面の「Explorer」: そのブランチの先頭のコミットを読むだけで開く。
    pub(super) fn open_branch_explorer(&mut self, feature: i64, cx: &mut Context<Self>) {
        let Some(f) = self.features.iter().find(|f| f.id == feature) else {
            return;
        };
        let (repo, name) = (f.repo.clone(), f.name.clone());
        if let Some(p) = f.project_id.and_then(|id| self.project(id))
            && p.is_remote()
        {
            self.flash(format!(
                "「{}」はリモートの Project なので、Explorer では開けません",
                p.name
            ));
            cx.notify();
            return;
        }
        if repo.is_empty() || !Path::new(&repo).is_dir() {
            self.flash(format!(
                "リポジトリが見つからないため、Explorer で開けません: {repo}"
            ));
            cx.notify();
            return;
        }
        let key = (repo.clone(), name.clone());
        // 閉じたウィンドウは忘れる
        self.branch_explorers
            .retain(|(_, h)| h.update(cx, |_, _, _| ()).is_ok());
        if let Some((_, h)) = self.branch_explorers.iter().find(|(k, _)| *k == key)
            && h.update(cx, |e, window, cx| {
                e.check_head(cx);
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
        let owner = self.explorer_owner(&repo);
        match explorer::open_branch(Path::new(&repo), &name, self.account.color, Some(owner), cx) {
            Ok(h) => self.branch_explorers.push((key, h)),
            Err(e) => {
                self.flash(format!("ブランチ {name} を Explorer で開けません: {e}"));
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(host: Option<&str>, dir: &str) -> Project {
        Project {
            host: host.map(Into::into),
            ..crate::ui::app::changes::tests::project(1, "p", dir)
        }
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
