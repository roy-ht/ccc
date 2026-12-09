//! 設定 → plugin の「marketplace > plugin」の並び（画面に依らない部分。Epic #241）。
//!
//! - marketplace: store に追加済みのもの（`store/plugins/known_marketplaces.json`）と、
//!   使っている・台帳にある・申請中の plugin の marketplace
//! - plugin: 使っているもの（選び）・台帳にあって出してよいもの（レベル）・確認待ち／作業中の申請のもの。
//!   store の marketplace の全 plugin は並べない（「名前で探して追加」に任せる）

use ccc2_board::Level;
use ccc2_board::plugins::request::{PluginOp, PluginRequest};
use ccc2_board::plugins::{Catalog, split_key};
use std::collections::BTreeMap;

/// marketplace が分からない plugin（`name@marketplace` の形でない）をまとめる名前。
pub const UNKNOWN_MARKETPLACE: &str = "（marketplace 不明）";

/// marketplace 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    /// store に追加済み
    pub in_store: bool,
    pub items: Vec<Item>,
}

impl Group {
    pub fn used(&self) -> usize {
        self.items.iter().filter(|i| i.used.is_some()).count()
    }
    pub fn requested(&self) -> usize {
        self.items.iter().filter(|i| i.request.is_some()).count()
    }
    /// 既定で開くか（使っているか申請中の plugin を含むとき）。
    pub fn open_by_default(&self) -> bool {
        self.used() > 0 || self.requested() > 0
    }
}

/// plugin 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// `name@marketplace`
    pub key: String,
    pub name: String,
    /// 台帳の版（台帳になければ空）
    pub version: String,
    /// 使っているなら、選びの中の位置（`PluginsEditor::rows` の添え字）
    pub used: Option<usize>,
    pub in_catalog: bool,
    /// 確認待ち・作業中の申請（「P2」・状態・追加か解除か）
    pub request: Option<Badge>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    pub label: String,
    pub state: ccc2_board::plugins::RequestState,
    pub op: PluginOp,
}

impl Badge {
    /// バッジの文（「P2 追加の確認待ち」など）。
    pub fn text(&self) -> String {
        format!("{} {}の{}", self.label, self.op.label(), self.state.label())
    }
}

/// 並びを作る。`used` は選びの `name@marketplace` の並び、`active` は確認待ち・作業中の申請。
pub fn build(
    store: &[String],
    cat: &Catalog,
    used: &[String],
    active: &[PluginRequest],
    level: Level,
) -> Vec<Group> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let ensure = |groups: &mut BTreeMap<String, Group>, key: &str| -> (String, String) {
        let (name, m) = split_key(key);
        let m = m.unwrap_or_else(|| UNKNOWN_MARKETPLACE.to_string());
        let g = groups.entry(m.clone()).or_insert_with(|| Group {
            name: m.clone(),
            in_store: false,
            items: vec![],
        });
        if !g.items.iter().any(|i| i.key == key) {
            let e = cat.plugins.get(key);
            g.items.push(Item {
                key: key.to_string(),
                name,
                version: e.map(|e| e.version.clone()).unwrap_or_default(),
                used: None,
                in_catalog: e.is_some(),
                request: None,
            });
        }
        (m, key.to_string())
    };
    for m in store {
        groups.entry(m.clone()).or_insert_with(|| Group {
            name: m.clone(),
            in_store: false,
            items: vec![],
        });
    }
    for (i, id) in used.iter().enumerate() {
        let (m, k) = ensure(&mut groups, id);
        if let Some(it) = groups
            .get_mut(&m)
            .and_then(|g| g.items.iter_mut().find(|x| x.key == k))
        {
            it.used = Some(i);
        }
    }
    for e in cat.visible(level) {
        ensure(&mut groups, &e.key());
    }
    for r in active {
        let (m, k) = ensure(&mut groups, &r.plugin);
        if let Some(it) = groups
            .get_mut(&m)
            .and_then(|g| g.items.iter_mut().find(|x| x.key == k))
        {
            it.request = Some(Badge {
                label: r.label(),
                state: r.state,
                op: r.op,
            });
        }
    }
    let mut out: Vec<Group> = groups.into_values().collect();
    for g in &mut out {
        g.in_store = store.contains(&g.name);
        // 使っている → 申請中 → ほか、の順。同じ中は名前の順
        g.items
            .sort_by_key(|i| (i.used.is_none(), i.request.is_none(), i.name.clone()));
    }
    // 中身の無い「marketplace 不明」は出さない
    out.retain(|g| g.name != UNKNOWN_MARKETPLACE || !g.items.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::Board;
    use ccc2_board::plugins::request::NewPluginRequest;
    use ccc2_board::plugins::{CatalogEntry, Origin, RequestState};

    fn entry(name: &str, m: &str, level: Level) -> CatalogEntry {
        CatalogEntry {
            name: name.into(),
            marketplace: m.into(),
            version: "1.0.0".into(),
            path: "/nonexistent".into(),
            git_sha: None,
            level,
            first_account: "x".into(),
            origin: Origin::Store,
            added_at: 0,
            mcp: vec![],
        }
    }

    fn catalog(es: &[CatalogEntry]) -> Catalog {
        let mut c = Catalog::default();
        for e in es {
            c.plugins.insert(e.key(), e.clone());
        }
        c
    }

    #[test]
    fn groups_by_marketplace_with_used_requested_and_unused() {
        let cat = catalog(&[
            entry("llm-core", "local", Level::B),
            entry("zeta", "local", Level::B),
            entry("secret", "local", Level::S),
            entry("wiki", "acme", Level::B),
        ]);
        let b = Board::open_in_memory().unwrap();
        let p = b
            .add_plugin_request(&NewPluginRequest {
                op: Some(PluginOp::Install),
                plugin: "slides@local".into(),
                ..Default::default()
            })
            .unwrap();
        let active = b.plugin_requests_active().unwrap();
        let g = build(
            &["local".into(), "empty-market".into()],
            &cat,
            &["llm-core@local".into()],
            &active,
            Level::B,
        );
        let names: Vec<_> = g.iter().map(|g| (g.name.as_str(), g.in_store)).collect();
        assert_eq!(
            names,
            vec![("acme", false), ("empty-market", true), ("local", true)]
        );
        let local = &g[2];
        // 使っている → 申請中 → 台帳にあるが使っていない。レベル S のものは出さない
        let keys: Vec<_> = local.items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, vec!["llm-core@local", "slides@local", "zeta@local"]);
        assert_eq!(local.items[0].used, Some(0));
        assert_eq!(local.items[0].version, "1.0.0");
        let badge = local.items[1].request.as_ref().unwrap();
        assert_eq!(badge.label, p.label());
        assert_eq!(badge.state, RequestState::Open);
        assert_eq!(badge.text(), format!("{} 追加の確認待ち", p.label()));
        assert!(!local.items[1].in_catalog);
        assert!(local.items[2].in_catalog && local.items[2].used.is_none());
        assert_eq!((local.used(), local.requested()), (1, 1));
        assert!(local.open_by_default());
        assert!(!g[0].open_by_default());
        assert!(g[1].items.is_empty());
    }

    #[test]
    fn key_without_marketplace_goes_to_unknown() {
        let g = build(&[], &Catalog::default(), &["lonely".into()], &[], Level::B);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].name, UNKNOWN_MARKETPLACE);
        assert_eq!(g[0].items[0].name, "lonely");
    }
}
