//! 入れられる plugin を探す（ネットワークは使わない。手元にあるものだけを読む）。
//!
//! 探す先（同じ `name@marketplace` は上のものを使う）:
//! 1. 台帳（ccc2 が既に入れたもの。このアカウントで使うようにするだけ）
//! 2. このアカウントの `claude/plugins/installed_plugins.json`（人間が `/plugin` で入れたもの。本体を写して取り込む）
//! 3. store が知っている marketplace の一覧（`store/plugins/known_marketplaces.json` の写し）。入れるときに取得する

use super::inspect::read_json;
use super::{Catalog, plugin_key, store_dir};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// どこで見つけたか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    /// 台帳にある（ccc2 が入れたもの）
    Catalog,
    /// アカウントの claude に入っている（写して取り込む）
    Account { git_sha: Option<String> },
    /// store の marketplace の一覧にある（入れるときに取得する）
    Marketplace,
}

impl From {
    pub fn label(&self) -> &'static str {
        match self {
            From::Catalog => "ccc2 の台帳（入れ済み）",
            From::Account { .. } => {
                "このアカウントの claude に入っているもの（写して取り込む。ネットワークを使わない）"
            }
            From::Marketplace => "store の marketplace（承認の後に取得する）",
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            From::Catalog => "catalog",
            From::Account { .. } => "account",
            From::Marketplace => "marketplace",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub marketplace: String,
    pub version: String,
    pub description: String,
    pub from: From,
    /// 本体（手元で読めるとき。marketplace の外の git にあるものは取得するまで読めない）
    pub dir: Option<PathBuf>,
}

impl Candidate {
    pub fn key(&self) -> String {
        plugin_key(&self.name, &self.marketplace)
    }
}

/// `claude/plugins/installed_plugins.json`（version 2 の形）を読む: (name, marketplace, installPath, version, sha)。
pub fn installed_in(config_dir: &Path) -> Vec<(String, String, PathBuf, String, Option<String>)> {
    let Some(v) = read_json(&config_dir.join("plugins").join("installed_plugins.json")) else {
        return vec![];
    };
    let mut out = vec![];
    for (k, list) in v["plugins"].as_object().into_iter().flatten() {
        let Some((name, mkt)) = k.rsplit_once('@') else {
            continue;
        };
        // 同じ plugin の複数の scope は、最後のもの（新しいもの）を使う
        let Some(e) = list.as_array().and_then(|a| a.last()) else {
            continue;
        };
        let Some(path) = e["installPath"].as_str() else {
            continue;
        };
        out.push((
            name.to_string(),
            mkt.to_string(),
            PathBuf::from(path),
            e["version"].as_str().unwrap_or("").to_string(),
            e["gitCommitSha"].as_str().map(str::to_string),
        ));
    }
    out
}

/// claude の設定のディレクトリが知っている marketplace の一覧: (名前, 置き場所)。
pub fn marketplaces_in(config_dir: &Path) -> Vec<(String, PathBuf)> {
    let Some(v) = read_json(&config_dir.join("plugins").join("known_marketplaces.json")) else {
        return vec![];
    };
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, e)| Some((k.clone(), PathBuf::from(e["installLocation"].as_str()?))))
        .collect()
}

/// marketplace の置き場所から plugin の一覧を読む: (name, version, description, 手元の本体)。
fn marketplace_plugins(loc: &Path) -> Vec<(String, String, String, Option<PathBuf>)> {
    let Some(v) = read_json(&loc.join(".claude-plugin").join("marketplace.json")) else {
        return vec![];
    };
    let root = v["metadata"]["pluginRoot"].as_str().unwrap_or("");
    v["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let name = p["name"].as_str()?.to_string();
            // 相対パスの source は marketplace の中にある（読める）。それ以外（git など）は取得するまで読めない
            let dir = match &p["source"] {
                Value::String(s) => {
                    let s = s.trim_start_matches("./");
                    let d = if root.is_empty() || s.contains('/') {
                        loc.join(s)
                    } else {
                        loc.join(root.trim_start_matches("./")).join(s)
                    };
                    d.is_dir().then_some(d)
                }
                _ => None,
            };
            Some((
                name,
                p["version"].as_str().unwrap_or("").to_string(),
                p["description"].as_str().unwrap_or("").to_string(),
                dir,
            ))
        })
        .collect()
}

/// 入れられる plugin の候補（レベルでは絞らない。絞るのは呼ぶ側）。
pub fn candidates(root: &Path, account_dir: &Path, catalog: &Catalog) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = catalog
        .plugins
        .values()
        .map(|e| Candidate {
            name: e.name.clone(),
            marketplace: e.marketplace.clone(),
            version: e.version.clone(),
            description: String::new(),
            from: From::Catalog,
            dir: Some(e.path.clone()),
        })
        .collect();
    let push = |c: Candidate, out: &mut Vec<Candidate>| {
        if !out.iter().any(|o| o.key() == c.key()) {
            out.push(c);
        }
    };
    for (name, mkt, path, version, sha) in installed_in(&account_dir.join("claude")) {
        push(
            Candidate {
                name,
                marketplace: mkt,
                version,
                description: String::new(),
                from: From::Account { git_sha: sha },
                dir: path.is_dir().then_some(path),
            },
            &mut out,
        );
    }
    for (mkt, loc) in marketplaces_in(&store_dir(root)) {
        for (name, version, description, dir) in marketplace_plugins(&loc) {
            push(
                Candidate {
                    name,
                    marketplace: mkt.clone(),
                    version,
                    description,
                    from: From::Marketplace,
                    dir,
                },
                &mut out,
            );
        }
    }
    // 台帳の候補に説明を付ける（marketplace の一覧にあれば）
    out
}

/// 名前（`name` か `name@marketplace`）で 1 つに決める。
pub fn resolve(cands: &[Candidate], key: &str) -> Result<Candidate, String> {
    let (name, mkt) = super::split_key(key);
    let hits: Vec<&Candidate> = cands
        .iter()
        .filter(|c| c.name == name && mkt.as_ref().is_none_or(|m| *m == c.marketplace))
        .collect();
    match hits.as_slice() {
        [] => Err(format!(
            "plugin「{key}」は見つかりません（plugin_search で探してください。新しい marketplace は人間が画面で足します）"
        )),
        [one] => Ok((*one).clone()),
        many => Err(format!(
            "plugin「{name}」が複数の marketplace にあります（{}）。marketplace を指定してください",
            many.iter()
                .map(|c| c.marketplace.as_str())
                .collect::<Vec<_>>()
                .join("・")
        )),
    }
}

/// 文字列で探す（名前・説明・marketplace に含むもの。大文字小文字は問わない。空なら全部）。
pub fn search<'a>(cands: &'a [Candidate], query: &str) -> Vec<&'a Candidate> {
    let q = query.trim().to_lowercase();
    cands
        .iter()
        .filter(|c| {
            q.is_empty()
                || c.name.to_lowercase().contains(&q)
                || c.description.to_lowercase().contains(&q)
                || c.marketplace.to_lowercase().contains(&q)
        })
        .collect()
}
