//! 変更スタックの画面の、状態による絞り込み（一番上のチェックボックスの欄）。
//!
//! - 状態を 4 つの項目に分ける（`Kind`）。既定では「積み上げ中」（片付いていないもの）だけを見せる。
//! - Bundle は Bundle 自身の状態で、Change の一覧の Change は Change 自身の状態で判定する。
//! - Bundle の下に入れ子で並ぶ Change は、Bundle に付いていく（Bundle が見えれば中身はすべて見せる）。
//!   Bundle の中身は 1 つのまとまりなので、Bundle の状態と違う Change だけを抜くと何が入っているか分からなくなるため。
//! - 絞り込みは保存しない（開き直すと既定の「積み上げ中だけ」に戻る。`specs/ccc2/change-stack.md` 2.6）。

use super::*;

/// 絞り込みの項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// 片付いていないもの: 積み上げ中・PR 準備済みの Change（衝突の印があるものも）と、
    /// 提案中・承認済み・ブランチ作成済みの Bundle
    Open,
    /// 失敗した Bundle（Change には失敗の状態が無い）
    Failed,
    /// 取り込み済みの Change・マージ済みの Bundle
    Merged,
    /// 取り下げた Change・却下した Bundle
    Dropped,
}

impl Kind {
    pub(super) const ALL: [Kind; 4] = [Kind::Open, Kind::Failed, Kind::Merged, Kind::Dropped];

    pub(super) fn label(self) -> &'static str {
        match self {
            Kind::Open => "積み上げ中",
            Kind::Failed => "失敗",
            Kind::Merged => "取り込み済み",
            Kind::Dropped => "取り下げ・却下",
        }
    }

    /// 開発用の命令（`stack-filter <名前>`）で使う名前。
    pub(super) fn parse(s: &str) -> Option<Kind> {
        match s {
            "open" => Some(Kind::Open),
            "failed" => Some(Kind::Failed),
            "merged" => Some(Kind::Merged),
            "dropped" => Some(Kind::Dropped),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    pub(super) fn of_change(c: &Change) -> Kind {
        match c.state {
            ChangeState::Stacked | ChangeState::Bundled => Kind::Open,
            ChangeState::Merged => Kind::Merged,
            ChangeState::Dropped => Kind::Dropped,
        }
    }

    pub(super) fn of_bundle(b: &Bundle) -> Kind {
        match b.state {
            BundleState::Proposed | BundleState::Approved | BundleState::Created => Kind::Open,
            BundleState::Failed => Kind::Failed,
            BundleState::Merged => Kind::Merged,
            BundleState::Rejected => Kind::Dropped,
        }
    }
}

/// 見せる項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StackFilter {
    shown: [bool; 4],
}

impl Default for StackFilter {
    /// 既定は「積み上げ中」だけ。
    fn default() -> Self {
        StackFilter {
            shown: [true, false, false, false],
        }
    }
}

/// 項目ごとの件数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Count {
    pub bundles: usize,
    pub changes: usize,
}

impl Count {
    pub(super) fn total(self) -> usize {
        self.bundles + self.changes
    }
}

/// 1 つのリポジトリの中で見せるもの。
pub(super) struct Visible<'a> {
    pub bundles: Vec<&'a Bundle>,
    pub changes: Vec<&'a Change>,
    /// 隠れている Bundle と Change の数
    pub hidden: Count,
}

impl StackFilter {
    pub(super) fn shows(&self, k: Kind) -> bool {
        self.shown[k.index()]
    }

    pub(super) fn toggle(&mut self, k: Kind) {
        self.shown[k.index()] = !self.shown[k.index()];
    }

    pub(super) fn is_default(&self) -> bool {
        *self == StackFilter::default()
    }

    pub(super) fn shows_bundle(&self, b: &Bundle) -> bool {
        self.shows(Kind::of_bundle(b))
    }

    /// Change の一覧（Bundle の下の入れ子ではない方）に出すか。
    pub(super) fn shows_change(&self, c: &Change) -> bool {
        self.shows(Kind::of_change(c))
    }

    /// リポジトリの中で見せる Bundle と Change（並びは元のまま）。
    pub(super) fn visible<'a>(&self, rs: &'a RepoStack) -> Visible<'a> {
        let bundles: Vec<&Bundle> = rs.bundles.iter().filter(|b| self.shows_bundle(b)).collect();
        let changes: Vec<&Change> = rs.changes.iter().filter(|c| self.shows_change(c)).collect();
        let hidden = Count {
            bundles: rs.bundles.len() - bundles.len(),
            changes: rs.changes.len() - changes.len(),
        };
        Visible {
            bundles,
            changes,
            hidden,
        }
    }

    /// 選んでいる Change のうち、Change の一覧で隠れたものを外す（隠れたまま Bundle に入らないように）。
    /// 外した数を返す。
    pub(super) fn retain_picked(&self, picked: &mut Vec<i64>, stacks: &[RepoStack]) -> usize {
        let before = picked.len();
        picked.retain(|id| {
            stacks
                .iter()
                .flat_map(|rs| rs.changes.iter())
                .any(|c| c.id == *id && self.shows_change(c))
        });
        before - picked.len()
    }
}

/// 渡したリポジトリを通した、項目ごとの件数（`Kind::ALL` の順）。
pub(super) fn counts<'a>(stacks: impl IntoIterator<Item = &'a RepoStack>) -> [Count; 4] {
    let mut n = [Count::default(); 4];
    for rs in stacks {
        for b in &rs.bundles {
            n[Kind::of_bundle(b).index()].bundles += 1;
        }
        for c in &rs.changes {
            n[Kind::of_change(c).index()].changes += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(id: i64, state: ChangeState) -> Change {
        Change {
            id,
            epic_id: None,
            repo: "/r".into(),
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

    fn bundle(id: i64, state: BundleState, change_ids: &[i64]) -> Bundle {
        Bundle {
            id,
            repo: "/r".into(),
            title: format!("B{id}"),
            note: String::new(),
            change_ids: change_ids.to_vec(),
            state,
            mode: BundleMode::Pr,
            auto: false,
            branch: None,
            result: None,
            failure: None,
            created_by: "main".into(),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn stack() -> RepoStack {
        let mut conflicted = change(2, ChangeState::Stacked);
        conflicted.conflict = Some("a.rs".into());
        RepoStack {
            repo: "/r".into(),
            bases: vec!["main".into()],
            changes: vec![
                change(1, ChangeState::Stacked),
                conflicted,
                change(3, ChangeState::Bundled),
                change(4, ChangeState::Merged),
                change(5, ChangeState::Dropped),
                change(6, ChangeState::Stacked),
            ],
            bundles: vec![
                bundle(10, BundleState::Proposed, &[1]),
                bundle(11, BundleState::Created, &[3]),
                bundle(12, BundleState::Merged, &[4]),
                // 失敗した Bundle の中の、積み上げ中の Change
                bundle(13, BundleState::Failed, &[6]),
                bundle(14, BundleState::Rejected, &[2]),
                bundle(15, BundleState::Approved, &[1]),
            ],
        }
    }

    fn ids<T>(v: &[&T], id: impl Fn(&T) -> i64) -> Vec<i64> {
        v.iter().map(|x| id(x)).collect()
    }

    #[test]
    fn default_shows_only_open_things() {
        let rs = stack();
        let f = StackFilter::default();
        assert!(f.is_default());
        let v = f.visible(&rs);
        // 積み上げ中・衝突の印あり・PR 準備済みの Change と、提案中・ブランチ作成済み・承認済みの Bundle
        assert_eq!(ids(&v.changes, |c| c.id), vec![1, 2, 3, 6]);
        assert_eq!(ids(&v.bundles, |b| b.id), vec![10, 11, 15]);
        assert_eq!(
            v.hidden,
            Count {
                bundles: 3,
                changes: 2
            }
        );
    }

    #[test]
    fn settled_kinds_appear_only_when_checked() {
        let rs = stack();
        let mut f = StackFilter::default();
        f.toggle(Kind::Failed);
        let v = f.visible(&rs);
        assert_eq!(ids(&v.bundles, |b| b.id), vec![10, 11, 13, 15]);
        // Change には失敗の状態が無いので、Change の一覧は変わらない
        assert_eq!(ids(&v.changes, |c| c.id), vec![1, 2, 3, 6]);

        f.toggle(Kind::Merged);
        f.toggle(Kind::Dropped);
        let v = f.visible(&rs);
        assert_eq!(v.bundles.len(), 6);
        assert_eq!(v.changes.len(), 6);
        assert_eq!(v.hidden.total(), 0);

        // 積み上げ中を外すと、片付いたものだけになる
        f.toggle(Kind::Open);
        let v = f.visible(&rs);
        assert_eq!(ids(&v.bundles, |b| b.id), vec![12, 13, 14]);
        assert_eq!(ids(&v.changes, |c| c.id), vec![4, 5]);
    }

    #[test]
    fn bundle_and_change_are_judged_by_their_own_state() {
        let rs = stack();
        let f = StackFilter::default();
        // 失敗した Bundle #13 は隠れるが、その中の積み上げ中の Change #6 は Change の一覧に出る
        assert!(!f.shows_bundle(&rs.bundles[3]));
        assert!(f.shows_change(&rs.changes[5]));
        let mut f = StackFilter::default();
        f.toggle(Kind::Open);
        f.toggle(Kind::Merged);
        // マージ済みの Bundle は見え、その中身は Bundle に付いていく（入れ子は判定しない）
        assert!(f.shows_bundle(&rs.bundles[2]));
    }

    #[test]
    fn counts_per_kind() {
        let n = counts(&[stack()]);
        assert_eq!(
            n,
            [
                Count {
                    bundles: 3,
                    changes: 4
                },
                Count {
                    bundles: 1,
                    changes: 0
                },
                Count {
                    bundles: 1,
                    changes: 1
                },
                Count {
                    bundles: 1,
                    changes: 1
                },
            ]
        );
    }

    #[test]
    fn hidden_changes_leave_the_pick() {
        let stacks = vec![stack()];
        let mut picked = vec![1, 3];
        // 既定の絞り込みでは選んだ Change はどちらも見えるので、そのまま
        assert_eq!(
            StackFilter::default().retain_picked(&mut picked, &stacks),
            0
        );
        assert_eq!(picked, vec![1, 3]);
        // 積み上げ中を外すと隠れるので、選択から外れる
        let mut f = StackFilter::default();
        f.toggle(Kind::Open);
        f.toggle(Kind::Merged);
        assert_eq!(f.retain_picked(&mut picked, &stacks), 2);
        assert!(picked.is_empty());
    }
}
