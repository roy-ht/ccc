//! DB の作りの移行。
//!
//! 版 `base_version` の表（`base`）を固定し、それより後の変更は `steps` に 1 版ずつ足す。
//! 新しいファイルにも「base を作ってから steps を順に当てる」ので、新しい DB と移行した DB は同じ作りになる。
//!
//! **base は書き換えない**（使い始めた DB の中身を引き継ぐため）。作りを変えるときは、`steps` の末尾に
//! `ALTER TABLE` などを足す。足した手順は後から書き換えない（既に当てた DB があるため）。

use crate::{Error, Result};
use rusqlite::Connection;

pub(crate) struct Layout {
    /// エラーの表示に使う名前（「Task Board」など）
    pub name: &'static str,
    pub base_version: i64,
    pub base: &'static str,
    /// `steps[i]` は版 `base_version + i` を `base_version + i + 1` にする
    pub steps: &'static [&'static str],
}

impl Layout {
    /// 今の版。
    pub const fn latest(&self) -> i64 {
        self.base_version + self.steps.len() as i64
    }

    /// 今の版まで上げる。新しいファイルなら base から作る。
    /// ほかのプロセスが同時に開くことがあるので、書き込みの鍵（IMMEDIATE）を取ってから版を確かめ直す。
    pub fn apply(&self, conn: &Connection) -> Result<()> {
        let latest = self.latest();
        let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        self.check_newer(current)?;
        if current == latest {
            return Ok(());
        }
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let mut current: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        self.check_newer(current)?;
        if current == latest {
            return Ok(());
        }
        if current == 0 {
            tx.execute_batch(self.base)?;
            current = self.base_version;
        }
        if current < self.base_version {
            // 使い始める前の版（開く前に退避するので、ふつうは来ない）
            return Err(Error::Invalid(format!(
                "{} のバージョン {current} は古すぎて移行できません",
                self.name
            )));
        }
        for (i, step) in self.steps.iter().enumerate() {
            let to = self.base_version + i as i64 + 1;
            if current < to {
                tx.execute_batch(step)?;
                current = to;
            }
        }
        tx.pragma_update(None, "user_version", latest)?;
        tx.commit()?;
        Ok(())
    }

    fn check_newer(&self, current: i64) -> Result<()> {
        if current > self.latest() {
            return Err(Error::Invalid(format!(
                "{} は新しいバージョンの ccc2 で作られています（バージョン {current}、この ccc2 はバージョン {}）。ccc2 を新しくしてください",
                self.name,
                self.latest()
            )));
        }
        Ok(())
    }
}

/// 文字列の指紋（FNV-1a。base を書き換えていないかをテストで確かめるため）。
#[cfg(test)]
pub(crate) fn fingerprint(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: Layout = Layout {
        name: "試し",
        base_version: 3,
        base: "CREATE TABLE t (id INTEGER PRIMARY KEY, a TEXT NOT NULL);",
        steps: &[],
    };
    const NEW: Layout = Layout {
        steps: &[
            "ALTER TABLE t ADD COLUMN b TEXT NOT NULL DEFAULT 'x';",
            "CREATE TABLE u (id INTEGER PRIMARY KEY);",
        ],
        ..OLD
    };

    #[test]
    fn steps_keep_existing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        let c = Connection::open(&path).unwrap();
        OLD.apply(&c).unwrap();
        c.execute("INSERT INTO t (a) VALUES ('残す')", []).unwrap();
        drop(c);
        let c = Connection::open(&path).unwrap();
        NEW.apply(&c).unwrap();
        let (a, b): (String, String) = c
            .query_row("SELECT a, b FROM t", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("残す", "x"));
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        NEW.apply(&c).unwrap(); // 2 回目は何もしない
        // 新しいファイルも同じ作りになる
        let fresh = Connection::open_in_memory().unwrap();
        NEW.apply(&fresh).unwrap();
        fresh.execute("INSERT INTO u (id) VALUES (1)", []).unwrap();
    }

    /// 落ちたら: どれかの DB の base を書き換えている。元に戻し、変更はその LAYOUT の steps に足すこと
    #[test]
    fn bases_are_frozen() {
        assert_eq!(
            fingerprint(crate::schema::LAYOUT.base),
            15989112559732391229,
            "Task Board"
        );
        assert_eq!(
            fingerprint(crate::chat::LAYOUT.base),
            1827833136287696586,
            "会話の履歴"
        );
        assert_eq!(
            fingerprint(crate::exchange::LAYOUT.base),
            6295886787258770455,
            "連携の台帳"
        );
        assert_eq!(
            fingerprint(crate::memory::COMMON_LAYOUT.base),
            6721358609120260681,
            "共通の決まりごと"
        );
    }

    /// 移行は、前のバージョンの ccc2 のプロセス（アプリだけを入れ替えたときに動き続けるエージェントの ccc2-mcp・中継）が
    /// 同じ DB を使い続けても壊れない形に限る（docs/ccc2-app-restart.md 3 章）: 表・列を消さない・名前を変えない、
    /// 足す列に NOT NULL を付けるなら DEFAULT も付ける（古いプロセスの INSERT はその列を書かない）。
    /// 落ちたら: その手順を、表・列を足すだけの形に直すこと
    #[test]
    fn steps_keep_older_processes_working() {
        for layout in [
            &crate::schema::LAYOUT,
            &crate::chat::LAYOUT,
            &crate::exchange::LAYOUT,
            &crate::memory::COMMON_LAYOUT,
        ] {
            for (i, step) in layout.steps.iter().enumerate() {
                let up = step.to_uppercase();
                let at = format!(
                    "{} のバージョン {}",
                    layout.name,
                    layout.base_version + i as i64 + 1
                );
                assert!(!up.contains("DROP TABLE"), "{at}: 表を消している");
                assert!(!up.contains("DROP COLUMN"), "{at}: 列を消している");
                assert!(!up.contains("RENAME"), "{at}: 名前を変えている");
                for stmt in up.split(';') {
                    if stmt.contains("ADD COLUMN") && stmt.contains("NOT NULL") {
                        assert!(
                            stmt.contains("DEFAULT"),
                            "{at}: NOT NULL の列に DEFAULT が無い: {stmt}"
                        );
                    }
                }
            }
        }
    }

    /// 版 17: 前からある Change はリポジトリの基準のブランチ（stack.base:<repo>）を、Epic はその Change のものを受け継ぐ。
    /// Change の無い Epic は ''（ccc2 が後でリポジトリのものを受け継ぐ）。新しく作る Epic は NULL（まだ決めていない）。
    #[test]
    fn base_branches_are_inherited_from_the_repository() {
        let layout = &crate::schema::LAYOUT;
        let before = Layout {
            steps: &layout.steps[..10],
            ..*layout
        };
        assert_eq!(before.latest(), 16);
        let c = Connection::open_in_memory().unwrap();
        before.apply(&c).unwrap();
        c.execute_batch(
            "INSERT INTO meta (key, value) VALUES ('stack.base:/r', 'feat/old');
             INSERT INTO epics (id, title, goal, state, priority, cwd, depends_on, created_by, created_at, updated_at)
                 VALUES (1, 'a', '', 'done', 'normal', '/r', '[]', 'main', 0, 0),
                        (2, 'b', '', 'pending', 'normal', '/r', '[]', 'main', 0, 0);
             INSERT INTO changes (epic_id, repo, branch, base_rev, head_rev, change_id, title, state, created_at, updated_at)
                 VALUES (1, '/r', 'ccc/b/epic-1', 'x', 'y', 'c1', 'a', 'stacked', 0, 0),
                        (NULL, '/other', 'z', 'x', 'y', 'c2', 'z', 'stacked', 0, 0);",
        )
        .unwrap();
        layout.apply(&c).unwrap();
        let change = |id: &str| -> String {
            c.query_row(
                "SELECT base_branch FROM changes WHERE change_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let epic = |id: i64| -> Option<String> {
            c.query_row("SELECT base_branch FROM epics WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(change("c1"), "feat/old");
        assert_eq!(change("c2"), "", "リポジトリの基準のブランチが無いもの");
        assert_eq!(epic(1).as_deref(), Some("feat/old"));
        assert_eq!(epic(2).as_deref(), Some(""));
        c.execute(
            "INSERT INTO epics (id, title, goal, state, priority, cwd, depends_on, created_by, created_at, updated_at)
             VALUES (3, 'c', '', 'pending', 'normal', '/r', '[]', 'main', 0, 0)",
            [],
        )
        .unwrap();
        assert_eq!(epic(3), None, "新しい Epic はまだ決めていない");
        let off: i64 = c
            .query_row("SELECT auto_cleanup_off FROM projects LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        assert_eq!(off, 0);
    }

    #[test]
    fn newer_database_is_not_touched() {
        let c = Connection::open_in_memory().unwrap();
        NEW.apply(&c).unwrap();
        let e = OLD.apply(&c).unwrap_err().to_string();
        assert!(e.contains("新しいバージョン"), "{e}");
    }
}
