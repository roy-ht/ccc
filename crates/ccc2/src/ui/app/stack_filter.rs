//! ブランチの画面の、状態による絞り込み（一番上のチェックボックスの欄）。
//!
//! - 状態を 3 つの項目に分ける（`Kind`）。既定では「片付いていない」ものだけを見せる。
//! - Change は Change 自身の状態で判定する（マージ待ち・マージの確認待ち → 片付いていない）。
//! - フィーチャーブランチは自身の状態で判定する（作業中・レビュー待ち → 片付いていない、
//!   マージ済み → マージ済み、取り下げ → 取り下げ）。幹はいつも見せる。
//! - 絞り込みは保存しない（開き直すと既定に戻る。`specs/ccc2/feature-branches.md` 8 章）。

use super::*;

/// 絞り込みの項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// 片付いていないもの: マージ待ち・マージの確認待ちの Change（衝突の印があるものも）と、
    /// 作業中・レビュー待ちのフィーチャーブランチ
    Open,
    /// マージ済みの Change とフィーチャーブランチ
    Merged,
    /// 取り下げた Change とフィーチャーブランチ
    Dropped,
}

impl Kind {
    pub(super) const ALL: [Kind; 3] = [Kind::Open, Kind::Merged, Kind::Dropped];

    pub(super) fn label(self) -> &'static str {
        match self {
            Kind::Open => "片付いていない",
            Kind::Merged => "マージ済み",
            Kind::Dropped => "取り下げ・削除",
        }
    }

    /// 開発用の命令（`stack-filter <名前>`）で使う名前。
    pub(super) fn parse(s: &str) -> Option<Kind> {
        match s {
            "open" => Some(Kind::Open),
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
            ChangeState::Stacked | ChangeState::Held => Kind::Open,
            ChangeState::Merged => Kind::Merged,
            ChangeState::Dropped => Kind::Dropped,
        }
    }

    pub(super) fn of_feature(f: &Feature) -> Kind {
        match f.state {
            FeatureState::Open | FeatureState::InReview => Kind::Open,
            FeatureState::Merged => Kind::Merged,
            FeatureState::Abandoned => Kind::Dropped,
        }
    }
}

/// 見せる項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StackFilter {
    shown: [bool; 3],
}

impl Default for StackFilter {
    /// 既定は「片付いていない」だけ。
    fn default() -> Self {
        StackFilter {
            shown: [true, false, false],
        }
    }
}

/// 項目ごとの件数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Count {
    /// フィーチャーブランチの数（幹は数えない）
    pub features: usize,
    pub changes: usize,
}

impl Count {
    pub(super) fn total(self) -> usize {
        self.features + self.changes
    }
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

    pub(super) fn shows_change(&self, c: &Change) -> bool {
        self.shows(Kind::of_change(c))
    }

    /// フィーチャーブランチの行を出すか（幹はいつも出す）。
    pub(super) fn shows_feature(&self, f: &Feature) -> bool {
        f.is_trunk() || self.shows(Kind::of_feature(f))
    }
}

/// 渡した Change とフィーチャーブランチを通した、項目ごとの件数（`Kind::ALL` の順。幹は数えない）。
pub(super) fn counts<'a>(
    changes: impl IntoIterator<Item = &'a Change>,
    features: impl IntoIterator<Item = &'a Feature>,
) -> [Count; 3] {
    let mut n = [Count::default(); 3];
    for c in changes {
        n[Kind::of_change(c).index()].changes += 1;
    }
    for f in features.into_iter().filter(|f| !f.is_trunk()) {
        n[Kind::of_feature(f).index()].features += 1;
    }
    n
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn change(id: i64, state: ChangeState) -> Change {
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
            blocked: None,
            attempts: 0,
        }
    }

    pub(in super::super) fn feature(id: i64, name: &str, state: FeatureState) -> Feature {
        Feature {
            id,
            project_id: Some(1),
            repo: "/r".into(),
            name: name.into(),
            kind: FeatureKind::Feature,
            parent_id: None,
            fork_rev: None,
            state,
            pr_rev: None,
            merged_rev: None,
            pr_url: None,
            pr_number: None,
            conflict: None,
            merged_hint: None,
            created_at: 0,
            updated_at: 0,
            canceled_from: None,
        }
    }

    fn changes() -> Vec<Change> {
        let mut conflicted = change(2, ChangeState::Stacked);
        conflicted.conflict = Some("a.rs".into());
        vec![
            change(1, ChangeState::Stacked),
            conflicted,
            change(3, ChangeState::Held),
            change(4, ChangeState::Merged),
            change(5, ChangeState::Dropped),
        ]
    }

    fn features() -> Vec<Feature> {
        let mut trunk = feature(10, "main", FeatureState::Open);
        trunk.kind = FeatureKind::Trunk;
        vec![
            trunk,
            feature(11, "feat/a", FeatureState::Open),
            feature(12, "feat/b", FeatureState::InReview),
            feature(13, "feat/c", FeatureState::Merged),
            feature(14, "feat/d", FeatureState::Abandoned),
        ]
    }

    fn shown_changes(f: &StackFilter) -> Vec<i64> {
        changes()
            .iter()
            .filter(|c| f.shows_change(c))
            .map(|c| c.id)
            .collect()
    }

    fn shown_features(f: &StackFilter) -> Vec<i64> {
        features()
            .iter()
            .filter(|x| f.shows_feature(x))
            .map(|x| x.id)
            .collect()
    }

    #[test]
    fn default_shows_only_open_things() {
        let f = StackFilter::default();
        assert!(f.is_default());
        // マージ待ち・衝突の印あり・マージの確認待ちの Change と、幹・作業中・レビュー待ちのブランチ
        assert_eq!(shown_changes(&f), vec![1, 2, 3]);
        assert_eq!(shown_features(&f), vec![10, 11, 12]);
    }

    #[test]
    fn settled_kinds_appear_only_when_checked() {
        let mut f = StackFilter::default();
        f.toggle(Kind::Merged);
        assert!(!f.is_default());
        assert_eq!(shown_changes(&f), vec![1, 2, 3, 4]);
        assert_eq!(shown_features(&f), vec![10, 11, 12, 13]);

        f.toggle(Kind::Dropped);
        assert_eq!(shown_changes(&f).len(), 5);
        assert_eq!(shown_features(&f).len(), 5);

        // 片付いていないものを外すと、片付いたものだけ（幹は残る）
        f.toggle(Kind::Open);
        assert_eq!(shown_changes(&f), vec![4, 5]);
        assert_eq!(shown_features(&f), vec![10, 13, 14]);
    }

    #[test]
    fn counts_per_kind() {
        let (cs, fs) = (changes(), features());
        let n = counts(&cs, &fs);
        assert_eq!(
            n,
            [
                Count {
                    features: 2,
                    changes: 3
                },
                Count {
                    features: 1,
                    changes: 1
                },
                Count {
                    features: 1,
                    changes: 1
                },
            ]
        );
    }
}
