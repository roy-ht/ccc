//! ボードの「未取り込み」のマーク（Project ごとの、基準のブランチへまだ取り込まれていない Change）。
//!
//! - 未取り込み = 片付いていない Change（`ChangeState::is_open`: 積み上げ中・PR 準備済み。衝突の印があるものも）。
//!   取り込み済み・取り下げは数えない。Bundle の状態（提案中・承認済み・ブランチ作成済み・失敗）は問わない
//!   （Bundle に入っていても、Change が取り込まれるまでは未取り込み）。
//! - Change の Project は変更スタックの画面のまとまり（`changes::stack_groups`）と同じ決め方にする。
//!   マークを押すと、その Project で絞り込んだ変更スタックを開くため、数と画面に出るものをそろえる。
//! - 判定は描画から切り離し、変更スタックを読み直すたび（`reload`）に数え直す。

use super::*;

/// 1 つの Project の未取り込みの Change の数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Pending {
    /// 未取り込みの Change の数
    pub open: usize,
    /// そのうち、衝突の印があるものの数
    pub conflicts: usize,
}

impl Pending {
    /// マークの文言（例: 「未取り込み 3」「未取り込み 3・衝突 1」）。
    pub(super) fn label(self) -> String {
        if self.conflicts > 0 {
            format!("未取り込み {}・衝突 {}", self.open, self.conflicts)
        } else {
            format!("未取り込み {}", self.open)
        }
    }

    /// マークの色。衝突があれば変更スタックの衝突と同じ色、無ければ積み上げ中と同じ色。
    pub(super) fn color(self) -> Rgba {
        if self.conflicts > 0 {
            theme::danger()
        } else {
            theme::accent()
        }
    }
}

/// Project の id ごとの未取り込みの数（未取り込みが無い Project は入れない）。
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
    /// Project の未取り込みのマーク（無ければ None）。押すと、その Project で絞り込んだ変更スタックを開く。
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
                .child(chip(&format!("⇡ {}", n.label()), n.color()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // 見出しの行のクリック（ボードを開く）まで届かないようにする
                    cx.stop_propagation();
                    this.open_stack_for(Some(pid), cx)
                }))
                .into_any_element(),
        )
    }

    /// 変更スタックを開く。Project を渡すとその Project で絞り込む（None で絞り込みを外す）。
    pub(super) fn open_stack_for(&mut self, pid: Option<i64>, cx: &mut Context<Self>) {
        if pid.is_some() && pid != self.stack_project {
            // 絞り込みで見えなくなる Change を選んだまま Bundle を作らないよう、選択を解く
            self.picked.clear();
            self.bundle_form = None;
        }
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

    fn project(id: i64, name: &str, dir: &str) -> Project {
        Project {
            id,
            name: name.into(),
            host: None,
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

    fn change(id: i64, repo: &str, state: ChangeState) -> Change {
        Change {
            id,
            epic_id: None,
            repo: repo.into(),
            branch: format!("b{id}"),
            base_rev: "a".into(),
            head_rev: "b".into(),
            change_id: format!("c{id}"),
            title: format!("t{id}"),
            state,
            conflict: None,
            created_at: 0,
            updated_at: 0,
            base_branch: "main".into(),
        }
    }

    fn repo(path: &str, changes: Vec<Change>) -> RepoStack {
        RepoStack {
            repo: path.into(),
            bases: vec!["main".into()],
            changes,
            bundles: vec![],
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
                    change(3, "/a", ChangeState::Bundled),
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
        assert_eq!(m[&1].label(), "未取り込み 3・衝突 1");
    }

    #[test]
    fn mark_follows_stack_changes() {
        let ps = projects();
        // 何も積まれていない
        assert!(by_project(&[], &[], &ps).is_empty());
        // 積まれた
        let mut stacks = vec![repo("/b", vec![change(1, "/b", ChangeState::Stacked)])];
        assert_eq!(by_project(&stacks, &[], &ps)[&2].open, 1);
        assert_eq!(by_project(&stacks, &[], &ps)[&2].label(), "未取り込み 1");
        // もう 1 つ積まれ、Bundle に入った（PR 準備済み）ものも数える
        stacks[0]
            .changes
            .push(change(2, "/b", ChangeState::Bundled));
        assert_eq!(by_project(&stacks, &[], &ps)[&2].open, 2);
        // 1 つ取り込まれた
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
