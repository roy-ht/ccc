//! plugin の更新（登録一覧のバージョンより新しいものを手元から探し、差分を人間に見せ、承認の後に入れ替える）。
//! docs/ccc2-plugins.md の「更新」。
//!
//! - 探す先（ネットワークは使わない。本体を手元で読めるものだけ）
//!   1. このアカウントの claude に入っているもの（`claude/plugins/installed_plugins.json`）
//!   2. store とこのアカウントの claude が知っている marketplace の置き場所（`known_marketplaces.json` の
//!      `installLocation`。source が手元のディレクトリならそのディレクトリそのもの）の中の plugin
//! - 確認を作るときに新しい本体の**中身の指紋**（`tree_digest`）を依頼に残し、承認の後に同じ中身であることを
//!   確かめてから `imported/<marketplace>/<plugin>/<バージョン>/` に写す（人間が見た差分と入るものを同じにする）
//! - 登録一覧の本体・バージョン・sha・同梱の MCP の指紋を新しいものに替える。レベル・最初のアカウント・載せた時刻は
//!   そのまま。古い本体は消さない（動いているセッションが使う古い世代の写しが指すため）

use super::inspect::{self, Contents, McpServer};
use super::source::{installed_in, marketplace_plugins, marketplaces_in};
use super::{Catalog, CatalogEntry, Origin, imported_dir, split_key, store_dir};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// バージョンを比べる（`1.10.0` > `1.9.0`。先頭の `v` は無視。`1.0.0` > `1.0.0-rc.1`）。
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    fn split(v: &str) -> (Vec<&str>, Option<&str>) {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let v = v.split('+').next().unwrap_or("");
        let (main, pre) = match v.split_once('-') {
            Some((m, p)) => (m, Some(p)),
            None => (v, None),
        };
        (main.split('.').collect(), pre)
    }
    fn part(a: &str, b: &str) -> Ordering {
        match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Ok(_), Err(_)) => Ordering::Greater,
            (Err(_), Ok(_)) => Ordering::Less,
            _ => a.cmp(b),
        }
    }
    let ((am, ap), (bm, bp)) = (split(a), split(b));
    for i in 0..am.len().max(bm.len()) {
        let o = part(am.get(i).unwrap_or(&"0"), bm.get(i).unwrap_or(&"0"));
        if o != Ordering::Equal {
            return o;
        }
    }
    match (ap, bp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let (xs, ys): (Vec<&str>, Vec<&str>) = (x.split('.').collect(), y.split('.').collect());
            for i in 0..xs.len().max(ys.len()) {
                match (xs.get(i), ys.get(i)) {
                    (Some(p), Some(q)) => {
                        let o = part(p, q);
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                    (Some(_), None) => return Ordering::Greater,
                    (None, Some(_)) => return Ordering::Less,
                    (None, None) => {}
                }
            }
            Ordering::Equal
        }
    }
}

/// 手元にある本体の 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub version: String,
    pub dir: PathBuf,
    /// どこで見つけたか（人に見せる文）
    pub place: String,
    /// account / marketplace
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
}

/// `name@marketplace` の本体を手元から全部探す（重なりは本体の場所で 1 つにする）。
pub fn found_copies(root: &Path, account_dir: &Path, name: &str, marketplace: &str) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    let mut push = |f: Found| {
        if !out.iter().any(|o| o.dir == f.dir) {
            out.push(f);
        }
    };
    let claude = account_dir.join("claude");
    for (n, m, path, version, sha) in installed_in(&claude) {
        if n == name && m == marketplace && path.is_dir() {
            let version = if version.is_empty() {
                inspect::inspect(&path)
                    .map(|c| c.version)
                    .unwrap_or_default()
            } else {
                version
            };
            push(Found {
                version,
                place: "このアカウントの claude に入っているもの".into(),
                from: "account".into(),
                git_sha: sha,
                dir: path,
            });
        }
    }
    for (whose, conf) in [
        ("store", store_dir(root)),
        ("このアカウントの claude", claude),
    ] {
        for (m, loc) in marketplaces_in(&conf) {
            if m != marketplace {
                continue;
            }
            for (n, version, _, dir) in marketplace_plugins(&loc) {
                let Some(dir) = dir else { continue };
                if n != name {
                    continue;
                }
                // 本体の plugin.json のバージョンを先に使う（claude も本体のものを使う）
                let body = inspect::inspect(&dir)
                    .map(|c| c.version)
                    .unwrap_or_default();
                push(Found {
                    version: if body.is_empty() { version } else { body },
                    place: format!("{whose} の marketplace「{m}」（{}）", loc.display()),
                    from: "marketplace".into(),
                    git_sha: git_head(&dir),
                    dir,
                });
            }
        }
    }
    out
}

/// 調べた結果。
#[derive(Debug, Clone)]
pub enum Check {
    /// 新しいものがある（いちばん新しいもの）
    Newer {
        current: Box<CatalogEntry>,
        found: Box<Found>,
    },
    /// 無い（理由）
    None(String),
}

/// 登録一覧の `key` より新しいバージョンが手元にあるか。`level` のアカウントに出せないものは「見つからない」とする。
pub fn check(
    root: &Path,
    account_dir: &Path,
    catalog: &Catalog,
    level: crate::Level,
    key: &str,
) -> Check {
    let Some(current) = catalog
        .find(key)
        .filter(|e| level.can_read(e.level))
        .cloned()
    else {
        let (name, _) = split_key(key);
        return Check::None(format!(
            "plugin「{key}」は登録一覧にありません（まだ追加していないものは plugin_install_request で追加します。名前だけで複数の marketplace にあるときは「{name}@marketplace」で指定します）"
        ));
    };
    let seen = found_copies(root, account_dir, &current.name, &current.marketplace);
    let best = seen
        .iter()
        .filter(|f| f.dir != current.path && !f.version.is_empty())
        .max_by(|a, b| compare_versions(&a.version, &b.version))
        .cloned();
    match best {
        Some(found) if is_newer(&found.version, &current.version) => Check::Newer {
            current: Box::new(current),
            found: Box::new(found),
        },
        _ => {
            let list = if seen.is_empty() {
                "手元に本体が見つかりません".to_string()
            } else {
                seen.iter()
                    .map(|f| {
                        format!(
                            "{}: バージョン {}",
                            f.place,
                            if f.version.is_empty() {
                                "不明"
                            } else {
                                &f.version
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
            Check::None(format!(
                "{} の登録一覧のバージョン {} より新しいものは手元にありません（{list}）。\
                 git の marketplace は store の写しが古いままのことがあります（取り直しは人間が画面の「marketplace を追加」から。ccc2 の道具はネットワークを使いません）",
                current.key(),
                show_version(&current.version)
            ))
        }
    }
}

/// `new` が `current` より新しいか（今のバージョンが分からないときは、分かるものを新しいとする）。
pub fn is_newer(new: &str, current: &str) -> bool {
    let unknown = |v: &str| v.trim().is_empty() || v == "unknown";
    if unknown(new) {
        return false;
    }
    unknown(current) || compare_versions(new, current) == Ordering::Greater
}

fn show_version(v: &str) -> &str {
    if v.is_empty() { "不明" } else { v }
}

/// 依頼に残す更新の中身（`plugin_requests.source` に JSON で入れる。承認の後にこのとおり入れる）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub kind: String,
    pub old_version: String,
    pub found: Found,
    /// 確認を作ったときの新しい本体の中身の指紋（`tree_digest`）
    pub digest: String,
}

impl UpdatePlan {
    pub fn new(current: &CatalogEntry, found: Found) -> Result<UpdatePlan, String> {
        Ok(UpdatePlan {
            kind: "update".into(),
            old_version: current.version.clone(),
            digest: tree_digest(&found.dir)?,
            found,
        })
    }
    pub fn to_source(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn parse(source: &str) -> Option<UpdatePlan> {
        serde_json::from_str::<UpdatePlan>(source)
            .ok()
            .filter(|p| p.kind == "update")
    }
}

/// 本体の中のファイル（`.git` は除く）: 相対パス → 中身の印（ファイルは内容の sha256、リンクは先）。
fn files(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    fn walk(base: &Path, d: &Path, out: &mut BTreeMap<String, String>) -> std::io::Result<()> {
        for e in std::fs::read_dir(d)? {
            let e = e?;
            if e.file_name() == ".git" {
                continue;
            }
            let p = e.path();
            let rel = p
                .strip_prefix(base)
                .unwrap_or(&p)
                .to_string_lossy()
                .to_string();
            let ft = e.file_type()?;
            if ft.is_symlink() {
                out.insert(rel, format!("link:{}", std::fs::read_link(&p)?.display()));
            } else if ft.is_dir() {
                walk(base, &p, out)?;
            } else {
                let h = Sha256::digest(std::fs::read(&p)?);
                out.insert(rel, format!("file:{h:x}"));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out).map_err(|e| format!("{} を読めません: {e}", dir.display()))?;
    Ok(out)
}

/// 本体の中身の指紋（ファイルの相対パスと内容。`.git` は除く）。
pub fn tree_digest(dir: &Path) -> Result<String, String> {
    let mut h = Sha256::new();
    for (k, v) in files(dir)? {
        h.update(k.as_bytes());
        h.update([0]);
        h.update(v.as_bytes());
        h.update([0]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// 変わったファイル。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileChanges {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

pub fn file_changes(old: &Path, new: &Path) -> Result<FileChanges, String> {
    let (a, b) = (files(old)?, files(new)?);
    let mut c = FileChanges::default();
    for (k, v) in &b {
        match a.get(k) {
            None => c.added.push(k.clone()),
            Some(o) if o != v => c.changed.push(k.clone()),
            _ => {}
        }
    }
    c.removed = a.keys().filter(|k| !b.contains_key(*k)).cloned().collect();
    Ok(c)
}

/// 行の差分（` ` 同じ・`-` 消えた・`+` 増えた）。長すぎるときは None（呼ぶ側で全文を出す）。
pub fn line_diff(old: &str, new: &str) -> Option<String> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    if a.len() * b.len() > 4_000_000 {
        return None;
    }
    // 最長共通部分列の表（後ろから）
    let mut t = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            t[i][j] = if a[i] == b[j] {
                t[i + 1][j + 1] + 1
            } else {
                t[i + 1][j].max(t[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = String::new();
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push_str(&format!("  {}\n", a[i]));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || t[i + 1][j] >= t[i][j + 1]) {
            out.push_str(&format!("- {}\n", a[i]));
            i += 1;
        } else {
            out.push_str(&format!("+ {}\n", b[j]));
            j += 1;
        }
    }
    Some(out)
}

/// 文字のファイルとして読む（無い・文字でない・大きすぎるときは None）。
fn read_text(p: &Path) -> Option<String> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.is_file() || m.len() > 256 * 1024 {
        return None;
    }
    String::from_utf8(std::fs::read(p).ok()?).ok()
}

/// hooks の定義が呼ぶ本体の中のファイル（`${CLAUDE_PLUGIN_ROOT}/…`）。
fn hook_scripts(hooks: &str) -> Vec<String> {
    let mut out = vec![];
    for (i, _) in hooks.match_indices("CLAUDE_PLUGIN_ROOT}/") {
        let rest = &hooks[i + "CLAUDE_PLUGIN_ROOT}/".len()..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '`' | ';'))
            .unwrap_or(rest.len());
        let p = rest[..end].to_string();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// hooks の定義を行ごとに比べられる形にする（JSON は整えて 1 行 1 項目に）。
fn pretty_hooks(text: &str) -> String {
    text.split("\n\n")
        .map(
            |part| match serde_json::from_str::<serde_json::Value>(part.trim()) {
                Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| part.to_string()),
                Err(_) => part.to_string(),
            },
        )
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn fenced(text: &str) -> String {
    format!("```diff\n{}```\n", text)
}

/// 2 つの文の差分（同じなら None）。
fn text_change(old: Option<&str>, new: Option<&str>) -> Option<String> {
    if old == new {
        return None;
    }
    let (o, n) = (old.unwrap_or(""), new.unwrap_or(""));
    Some(match line_diff(o, n) {
        Some(d) => fenced(&d),
        None => format!("（長いので差分を作れません。新しい全文）\n```\n{n}\n```\n"),
    })
}

fn mcp_change(old: &[McpServer], new: &[McpServer]) -> String {
    let mut s = String::new();
    for m in new {
        match old.iter().find(|o| o.name == m.name) {
            None => s.push_str(&format!("+ {}\n", m.summary())),
            Some(o) if o != m => {
                s.push_str(&format!("- {}\n+ {}\n", o.summary(), m.summary()));
            }
            Some(_) => s.push_str(&format!("  {}\n", m.summary())),
        }
    }
    for o in old.iter().filter(|o| !new.iter().any(|m| m.name == o.name)) {
        s.push_str(&format!("- {}\n", o.summary()));
    }
    s
}

/// 更新の確認に出す中身（Markdown）。`others`: この plugin を使うほかのアカウント（登録一覧は全アカウント共通なので、そこにも効く）。
pub fn update_detail(
    current: &CatalogEntry,
    plan: &UpdatePlan,
    reason: &str,
    others: &[String],
) -> String {
    let new_dir = &plan.found.dir;
    let mut s = format!(
        "### {} を更新（{} → {}）\n\n- 理由: {reason}\n- 新しい本体: {}・{}\n- 今の本体: {}\n- レベル: {}（今のものを受け継ぐ）\n",
        current.key(),
        show_version(&current.version),
        show_version(&plan.found.version),
        plan.found.place,
        new_dir.display(),
        current.path.display(),
        current.level.label(),
    );
    if let Some(sha) = &plan.found.git_sha {
        s.push_str(&format!(
            "- git の sha: {} → {sha}（置き場所の git の HEAD。まだコミットしていない変更が含まれることがあります）\n",
            current.git_sha.as_deref().unwrap_or("なし")
        ));
    }
    s.push_str(&format!(
        "- 承認すると: 新しい本体を ccc2 の置き場所（imported/）に写し、登録一覧を替えて、プラグイン構成の新しい世代を作ります。\
         確認の後に新しい本体の中身が変わっていたら入れません。古い本体と、動いているセッションが使う古い世代は残します\n\
         - 効く範囲: 登録一覧は全アカウント共通です。{}\n\
         - 起動し直し: Main session に効かせるには起動し直しが要ります（済んだ後に聞きます）。Epic Agent は次に起動するときから\n",
        if others.is_empty() {
            "ほかにこの plugin を使うアカウントはありません".to_string()
        } else {
            format!(
                "この plugin を使うほかのアカウント（{}）も、次に起動するときから新しいバージョンになります",
                others.join("・")
            )
        }
    ));
    let (old_c, new_c) = (
        inspect::inspect(&current.path).ok(),
        inspect::inspect(new_dir),
    );
    let new_c: Contents = match new_c {
        Ok(c) => c,
        Err(e) => return s + &format!("\n- 新しい本体を読めません: {e}\n"),
    };
    s.push_str("\n#### 変わったファイル\n\n");
    let changes = match file_changes(&current.path, new_dir) {
        Ok(c) => c,
        Err(e) => {
            s.push_str(&format!("- 比べられません: {e}\n"));
            FileChanges::default()
        }
    };
    if changes == FileChanges::default() && current.path.is_dir() {
        s.push_str("- なし（中身は同じです）\n");
    }
    for (mark, list) in [
        ("+ 増えた", &changes.added),
        ("- 消えた", &changes.removed),
        ("~ 変わった", &changes.changed),
    ] {
        for f in list {
            s.push_str(&format!("- {mark}: {f}\n"));
        }
    }
    // hooks（任意のコマンドを動かすので全文）
    s.push_str("\n#### hooks の変化\n\n");
    let old_hooks = old_c.as_ref().map(|c| c.hooks.as_str()).unwrap_or("");
    match text_change(
        Some(&pretty_hooks(old_hooks)),
        Some(&pretty_hooks(&new_c.hooks)),
    ) {
        Some(d) => s.push_str(&format!(
            "定義（hooks/hooks.json と plugin.json の hooks）:\n{d}"
        )),
        None => s.push_str("- 定義は変わりません\n"),
    }
    let mut scripts = hook_scripts(old_hooks);
    for p in hook_scripts(&new_c.hooks) {
        if !scripts.contains(&p) {
            scripts.push(p);
        }
    }
    for f in changes
        .added
        .iter()
        .chain(&changes.changed)
        .chain(&changes.removed)
        .filter(|f| f.starts_with("hooks/") && f.as_str() != "hooks/hooks.json")
    {
        if !scripts.contains(f) {
            scripts.push(f.clone());
        }
    }
    for f in scripts {
        let touched = changes.added.contains(&f)
            || changes.changed.contains(&f)
            || changes.removed.contains(&f);
        if !touched {
            continue;
        }
        let (o, n) = (
            read_text(&current.path.join(&f)),
            read_text(&new_dir.join(&f)),
        );
        match text_change(o.as_deref(), n.as_deref()) {
            Some(d) => s.push_str(&format!("{f}:\n{d}")),
            None => s.push_str(&format!(
                "- {f}: 変わりました（文字のファイルとして読めません）\n"
            )),
        }
    }
    // 同梱の MCP（見出し・環境変数は名前だけ。値は出さない）
    s.push_str("\n#### 同梱の MCP の変化（見出し・環境変数は名前だけ）\n\n");
    let old_mcp = old_c.as_ref().map(|c| c.mcp.clone()).unwrap_or_default();
    if old_mcp == new_c.mcp {
        s.push_str("- 変わりません\n");
    } else {
        s.push_str(&fenced(&mcp_change(&old_mcp, &new_c.mcp)));
    }
    if !new_c.dependencies.is_empty() {
        s.push_str(&format!(
            "\n- 依存する plugin: {}（一緒には入れません）\n",
            new_c.dependencies.join("・")
        ));
    }
    s.push_str("\n#### 新しいバージョンの中身\n\n");
    s.push_str(&new_c.markdown());
    s
}

/// 承認された更新を行う: 新しい本体が確認のときと同じ中身かを確かめて写し、登録一覧を替える。新しい台帳の 1 件を返す。
/// レベル・最初のアカウント・載せた時刻はそのまま。古い本体は消さない。
pub fn apply_update(
    root: &Path,
    account: &str,
    key: &str,
    plan: &UpdatePlan,
) -> Result<CatalogEntry, String> {
    let cat = Catalog::load(root)?;
    let cur = cat
        .plugins
        .get(key)
        .cloned()
        .ok_or_else(|| format!("{key} は登録一覧にありません"))?;
    if cur.version != plan.old_version {
        return Err(format!(
            "確認の後に登録一覧のバージョンが変わりました（{} → 今 {}）。もう一度確かめてください",
            show_version(&plan.old_version),
            show_version(&cur.version)
        ));
    }
    let src = &plan.found.dir;
    if tree_digest(src)? != plan.digest {
        return Err(format!(
            "確認の後に新しい本体の中身が変わりました（{}）。もう一度確かめてください（plugin_update_request か画面の「更新を確かめる」）",
            src.display()
        ));
    }
    let base = imported_dir(root).join(&cur.marketplace).join(&cur.name);
    let mut dst = base.join(&plan.found.version);
    // 同じバージョンで中身の違うものが既にあれば、指紋の頭を付けた別の場所にする
    if dst.exists() && tree_digest(&dst).ok().as_deref() != Some(plan.digest.as_str()) {
        dst = base.join(format!("{}-{}", plan.found.version, &plan.digest[..12]));
    }
    if !dst.exists() {
        let part = dst.with_extension("part");
        let _ = std::fs::remove_dir_all(&part);
        copy_body(src, &part)
            .map_err(|e| format!("本体を写せません（{}）: {e}", part.display()))?;
        if tree_digest(&part)? != plan.digest {
            let _ = std::fs::remove_dir_all(&part);
            return Err(
                "写している間に新しい本体の中身が変わりました。もう一度確かめてください".into(),
            );
        }
        std::fs::rename(&part, &dst)
            .map_err(|e| format!("本体を置けません（{}）: {e}", dst.display()))?;
    }
    let contents = inspect::inspect(&dst)?;
    // 写している間にほかで台帳が変わっていても、この plugin の行だけを替える
    let mut cat = Catalog::load(root)?;
    let e = cat
        .plugins
        .get_mut(key)
        .ok_or_else(|| format!("{key} は登録一覧から消えました"))?;
    e.version = plan.found.version.clone();
    e.path = dst;
    e.git_sha = plan.found.git_sha.clone();
    e.mcp = contents.mcp;
    e.origin = Origin::Imported {
        account: account.to_string(),
    };
    let out = e.clone();
    cat.save(root)?;
    Ok(out)
}

/// 本体を写す（`.git` は写さない。リンクはリンクのまま。group・other の権限は外す）。
fn copy_body(from: &Path, to: &Path) -> std::io::Result<()> {
    ccc2_perm::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_name() == ".git" {
            continue;
        }
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let ft = e.file_type()?;
        if ft.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if ft.is_dir() {
            copy_body(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
            ccc2_perm::restrict(&dst)?;
        }
    }
    Ok(())
}

/// `dir` を含む git の作業ディレクトリの HEAD の sha（読めなければ None。git は動かさずファイルを読む）。
pub fn git_head(dir: &Path) -> Option<String> {
    let mut d = Some(dir);
    let git = loop {
        let cur = d?;
        let g = cur.join(".git");
        if g.is_dir() {
            break g;
        }
        if g.is_file() {
            // worktree: `gitdir: <path>`
            let s = std::fs::read_to_string(&g).ok()?;
            let p = PathBuf::from(s.trim().strip_prefix("gitdir:")?.trim());
            break if p.is_absolute() { p } else { cur.join(p) };
        }
        d = cur.parent();
    };
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(r) = head.strip_prefix("ref:").map(str::trim) else {
        return is_sha(head).then(|| head.to_string());
    };
    let common = std::fs::read_to_string(git.join("commondir"))
        .ok()
        .map(|c| git.join(c.trim()))
        .unwrap_or_else(|| git.clone());
    for g in [&git, &common] {
        if let Ok(s) = std::fs::read_to_string(g.join(r)) {
            let s = s.trim();
            if is_sha(s) {
                return Some(s.to_string());
            }
        }
        if let Ok(p) = std::fs::read_to_string(g.join("packed-refs")) {
            for l in p.lines() {
                if let Some((sha, name)) = l.split_once(' ')
                    && name == r
                    && is_sha(sha)
                {
                    return Some(sha.to_string());
                }
            }
        }
    }
    None
}

fn is_sha(s: &str) -> bool {
    s.len() >= 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 追加の確認に添える注意: 登録一覧のものより新しいバージョンが手元にあるとき（外して入れ直しても古いバージョンのまま。
/// Epic #243）。無ければ空。
pub fn newer_note(
    root: &Path,
    account_dir: &Path,
    catalog: &Catalog,
    level: crate::Level,
    key: &str,
) -> String {
    match check(root, account_dir, catalog, level, key) {
        Check::Newer { current, found, .. } => format!(
            "- **注意**: 登録一覧のものはバージョン {} です。手元に新しいバージョン {}（{}）があります。追加は登録一覧のバージョンで行います。\
             新しいものにするには、追加の後に更新（Main session の plugin_update_request・画面の「更新を確かめる」）で差分を確かめてください\n",
            show_version(&current.version),
            found.version,
            found.place
        ),
        Check::None(_) => String::new(),
    }
}

/// `key` を使うアカウント（`accounts/*/profile/plugins.json`）の ID。`except` は除く。
pub fn users_of(root: &Path, key: &str, except: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(root.join("accounts")) else {
        return vec![];
    };
    let mut out: Vec<String> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|d| super::account_id_of(d) != except)
        .filter(|d| {
            super::Selection::load(d)
                .map(|s| s.get(key).is_some())
                .unwrap_or(false)
        })
        .map(|d| super::account_id_of(&d))
        .collect();
    out.sort();
    out
}

/// 更新の依頼の用意（Main session の道具と画面の「更新を確かめる」が使う）。
pub enum Prepared {
    /// 新しいものがある（この依頼を作る）
    Request(super::request::NewPluginRequest),
    /// 無い（理由）
    None(String),
}

/// 登録一覧の `key` を調べ、新しいものがあれば依頼の中身（差分の確認つき）を作る。
pub fn prepare(
    root: &Path,
    account_dir: &Path,
    level: crate::Level,
    key: &str,
    reason: &str,
) -> Result<Prepared, String> {
    let catalog = Catalog::load(root)?;
    match check(root, account_dir, &catalog, level, key) {
        Check::None(why) => Ok(Prepared::None(why)),
        Check::Newer { current, found, .. } => {
            let plan = UpdatePlan::new(&current, *found)?;
            let others = users_of(root, &current.key(), &super::account_id_of(account_dir));
            Ok(Prepared::Request(super::request::NewPluginRequest {
                op: Some(super::PluginOp::Update),
                plugin: current.key(),
                target: String::new(),
                reason: reason.to_string(),
                detail: update_detail(&current, &plan, reason, &others),
                source: plan.to_source(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_numbers_and_prerelease() {
        assert_eq!(compare_versions("0.4.0", "0.1.1"), Ordering::Greater);
        assert_eq!(compare_versions("1.10.0", "1.9.9"), Ordering::Greater);
        assert_eq!(compare_versions("v1.2", "1.2.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0.0-rc.1", "1.0.0"), Ordering::Less);
        assert_eq!(
            compare_versions("1.0.0-rc.2", "1.0.0-rc.10"),
            Ordering::Less
        );
        assert!(is_newer("0.4.0", "0.1.1"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(
            is_newer("1.0.0", ""),
            "今が不明なら分かるものを新しいとする"
        );
        assert!(!is_newer("", "1.0.0"));
    }

    #[test]
    fn line_diff_marks_removed_before_added() {
        let d = line_diff("a\nb\nc\n", "a\nB\nc\nd\n").unwrap();
        assert_eq!(d, "  a\n- b\n+ B\n  c\n+ d\n");
    }

    #[test]
    fn hook_scripts_are_read_from_the_definition() {
        let h = r#"{"command": "${CLAUDE_PLUGIN_ROOT}/hooks/guard.sh --x", "c2": "sh '${CLAUDE_PLUGIN_ROOT}/scripts/a.sh'"}"#;
        assert_eq!(hook_scripts(h), vec!["hooks/guard.sh", "scripts/a.sh"]);
    }

    #[test]
    fn git_head_reads_packed_refs_and_detached_heads() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("plugins/x")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            repo.join(".git/packed-refs"),
            format!("# pack-refs\n{} refs/heads/main\n", "a".repeat(40)),
        )
        .unwrap();
        assert_eq!(git_head(&repo.join("plugins/x")), Some("a".repeat(40)));
        std::fs::write(repo.join(".git/HEAD"), "b".repeat(40)).unwrap();
        assert_eq!(git_head(&repo), Some("b".repeat(40)));
        assert_eq!(git_head(&t.path().join("none")), None);
    }

    #[test]
    fn digest_ignores_git_and_sees_content() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        std::fs::write(d.join("a.txt"), "1").unwrap();
        let first = tree_digest(d).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join(".git/HEAD"), "x").unwrap();
        assert_eq!(tree_digest(d).unwrap(), first);
        std::fs::write(d.join("a.txt"), "2").unwrap();
        assert_ne!(tree_digest(d).unwrap(), first);
    }
}
