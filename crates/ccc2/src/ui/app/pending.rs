//! ボードの「マージ待ち」のマーク（Project ごとの、当て先のブランチへまだマージされていない Change）。
//!
//! - マージ待ち = 片付いていない Change（`ChangeState::is_open`: マージ待ち・マージの確認待ち。衝突の印があるものも）。
//!   マージ済み・取り下げは数えない。
//! - Change の Project はブランチの画面のまとまり（`changes::stack_groups`）と同じ決め方にする。
//!   マークを押すと、その Project で絞り込んだブランチの画面を開くため、数と画面に出るものをそろえる。
//! - 判定は描画から切り離し、読み直すたび（`reload`）に数え直す。

use super::*;

/// 1 つの Project のマージ待ちの Change の数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Pending {
    /// マージ待ちの Change の数
    pub open: usize,
    /// そのうち、衝突の印があるものの数
    pub conflicts: usize,
}

impl Pending {
    /// マークの文言（例: 「マージ待ち 3」「マージ待ち 3・衝突 1」）。
    pub(super) fn label(self) -> String {
        if self.conflicts > 0 {
            format!("マージ待ち {}・衝突 {}", self.open, self.conflicts)
        } else {
            format!("マージ待ち {}", self.open)
        }
    }

    /// マークの色。衝突があればブランチの画面の衝突と同じ色、無ければマージ待ちと同じ色。
    pub(super) fn color(self) -> Rgba {
        if self.conflicts > 0 {
            theme::danger()
        } else {
            theme::accent()
        }
    }
}

/// Project の id ごとのマージ待ちの数（マージ待ちが無い Project は入れない）。
pub(super) fn by_project(
    stacks: &[RepoStack],
    epics: &[Epic],
    projects: &[Project],
) -> HashMap<i64, Pending> {
    let mut out: HashMap<i64, Pending> = HashMap::new();
    for (pids, idx) in changes::stack_groups(stacks, epics, projects) {
        let mut n = Pending::default();
        for c in idx.iter().flat_map(|i| stacks[*i].changes.iter()) {
            if c.state.is_open() {
                n.open += 1;
                if c.conflict.is_some() {
                    n.conflicts += 1;
                }
            }
        }
        if n.open == 0 {
            continue;
        }
        for pid in pids {
            let e = out.entry(pid).or_default();
            e.open += n.open;
            e.conflicts += n.conflicts;
        }
    }
    out
}

impl BoardApp {
    /// Project のマージ待ちのマーク（無ければ None）。押すと、その Project で絞り込んだブランチの画面を開く。
    pub(super) fn pending_mark(
        &self,
        pid: i64,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let n = *self.pending.get(&pid)?;
        Some(
            div()
                .id(SharedString::from(format!("{id}-{pid}")))
                .flex_shrink_0()
                .cursor_pointer()
                .rounded_md()
                .hover(|d| d.opacity(0.75))
                .child(chip(&n.label(), n.color()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // 見出しの行のクリック（ボードを開く）まで届かないようにする
                    cx.stop_propagation();
                    this.open_stack_for(Some(pid), cx)
                }))
                .into_any_element(),
        )
    }

    /// ブランチの画面を開く。Project を渡すとその Project で絞り込む（None で絞り込みを外す）。
    pub(super) fn open_stack_for(&mut self, pid: Option<i64>, cx: &mut Context<Self>) {
        self.stack_project = pid;
        self.view = View::Stack;
        self.project_form = None;
        self.menu = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::changes::tests::project;

    fn change(id: i64, repo: &str, state: ChangeState) -> Change {
        Change {
            repo: repo.into(),
            ..stack_filter::tests::change(id, state)
        }
    }

    fn repo(path: &str, changes: Vec<Change>) -> RepoStack {
        RepoStack {
            repo: path.into(),
            bases: vec!["main".into()],
            changes,
        }
    }

    fn projects() -> Vec<Project> {
        vec![project(1, "alpha", "/a"), project(2, "beta", "/b")]
    }

    #[test]
    fn only_projects_with_open_changes_get_a_mark() {
        let mut conflicted = change(2, "/a", ChangeState::Stacked);
        conflicted.conflict = Some("x.rs".into());
        let stacks = vec![
            repo(
                "/a",
                vec![
                    change(1, "/a", ChangeState::Stacked),
                    conflicted,
                    change(3, "/a", ChangeState::Held),
                    change(4, "/a", ChangeState::Merged),
                    change(5, "/a", ChangeState::Dropped),
                ],
            ),
            // beta は片付いたものだけ
            repo(
                "/b",
                vec![
                    change(6, "/b", ChangeState::Merged),
                    change(7, "/b", ChangeState::Dropped),
                ],
            ),
            // どの Project にも当たらないリポジトリは数えない
            repo("/other", vec![change(8, "/other", ChangeState::Stacked)]),
        ];
        let m = by_project(&stacks, &[], &projects());
        assert_eq!(m.len(), 1);
        assert_eq!(
            m[&1],
            Pending {
                open: 3,
                conflicts: 1
            }
        );
        assert!(!m.contains_key(&2));
        assert_eq!(m[&1].label(), "マージ待ち 3・衝突 1");
    }

    #[test]
    fn mark_follows_stack_changes() {
        let ps = projects();
        // 何も積まれていない
        assert!(by_project(&[], &[], &ps).is_empty());
        // 積まれた
        let mut stacks = vec![repo("/b", vec![change(1, "/b", ChangeState::Stacked)])];
        assert_eq!(by_project(&stacks, &[], &ps)[&2].open, 1);
        assert_eq!(by_project(&stacks, &[], &ps)[&2].label(), "マージ待ち 1");
        // もう 1 つ積まれ、マージの確認待ちになったものも数える
        stacks[0].changes.push(change(2, "/b", ChangeState::Held));
        assert_eq!(by_project(&stacks, &[], &ps)[&2].open, 2);
        // 1 つマージされた
        stacks[0].changes[0].state = ChangeState::Merged;
        assert_eq!(by_project(&stacks, &[], &ps)[&2].open, 1);
        // 残りを取り下げた → マークは消える
        stacks[0].changes[1].state = ChangeState::Dropped;
        assert!(by_project(&stacks, &[], &ps).is_empty());
    }

    #[test]
    fn project_is_decided_by_the_epic_like_the_stack_view() {
        let ps = projects();
        let b = Board::open_in_memory().unwrap();
        let mut e = b.create_epic(&NewEpic::new("t", "g")).unwrap();
        e.project_id = Some(2);
        // ディレクトリは alpha と同じだが、作った Epic は beta のもの → beta に付く
        let stacks = vec![repo(
            "/a",
            vec![Change {
                epic_id: Some(e.id),
                ..change(1, "/a", ChangeState::Stacked)
            }],
        )];
        let m = by_project(&stacks, &[e], &ps);
        assert_eq!(m.keys().copied().collect::<Vec<_>>(), vec![2]);
    }
}
