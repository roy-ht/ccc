//! Project の「Explorer」ボタンで、その Project のディレクトリを Explorer で開く。
//!
//! - Board を開いた・切り替えただけでは開かない（サマリーの各 Project の行と、Board の見出しの
//!   「Explorer」ボタンを押したときだけ開く）
//! - Project の Explorer はアカウントのウィンドウごとに 1 つ。開いていれば、そのウィンドウの場所を
//!   押した Project のディレクトリに変えて前に出す（ウィンドウは増えない）
//! - Epic の詳細・Change の「Explorer」やレビューの「見る」で開いたウィンドウには触らない
//! - リモートの Project・ディレクトリが無い Project では開かず、わけを知らせる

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
            created_by: "human".into(),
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
