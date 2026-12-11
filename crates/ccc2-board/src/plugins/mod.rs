//! plugin の導入の管理（docs/ccc2-plugins.md・設計は docs/ccc2-plugin-mcp-gateway-design.md）。
//!
//! - 台帳 `~/.ccc2/plugins/catalog.json`（全アカウント共通）: ccc2 が入れた plugin の本体の場所・バージョン・
//!   出どころ・**レベル**・同梱の MCP の指紋（値は持たない）
//! - アカウントごと `accounts/<ID>/profile/plugins.json`（正）: このアカウントで使う plugin と、出す先（Main / Epic Agent）
//! - 束 `accounts/<ID>/plugins/<main|worker>/`: 起動の前に作り直し、`--plugin-dir` で claude に渡す（bundle.rs）
//! - 入れる・外すは、Main session の道具が「人間の確認」を作り（request.rs）、人間が画面で承認してから ccc2 が行う
//!
//! レベル（D3）: plugin のレベルの初めの値は、最初に入れたアカウントのレベル。レベルが plugin より低いアカウントには
//! 出さない（束に入れない・Main session の道具の一覧と検索に名前も出さない）。

pub mod bundle;
pub mod gateway;
pub mod inspect;
pub mod migrate;
pub mod request;
pub mod skills;
pub mod source;
pub mod update;

use crate::Level;
use crate::files::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use inspect::{Contents, McpServer, inspect};
pub use request::{PluginOp, PluginRequest, RequestState};
pub use skills::{
    SkillEntry, bundled_skills, expand_skill_refs, find_skill, on_demand_plugin_dirs,
    on_demand_skills, skill_invocation_text,
};

/// plugin の置き場所の根（`~/.ccc2/plugins`）。
pub fn plugins_root(root: &Path) -> PathBuf {
    root.join("plugins")
}

/// 導入に使う claude の設定のディレクトリ（`claude plugin install` をここで動かす。エージェントは使わない）。
pub fn store_dir(root: &Path) -> PathBuf {
    plugins_root(root).join("store")
}

/// 取り込んだ plugin の本体を置く場所（アカウントの claude/plugins/cache から写したもの）。
pub fn imported_dir(root: &Path) -> PathBuf {
    plugins_root(root).join("imported")
}

pub fn catalog_path(root: &Path) -> PathBuf {
    plugins_root(root).join("catalog.json")
}

/// アカウントの保存場所（`~/.ccc2/accounts/<ID>`）の中の、使う plugin の選び（正）。
pub fn selection_path(account_dir: &Path) -> PathBuf {
    account_dir.join("profile").join("plugins.json")
}

/// plugin の束の根（`accounts/<ID>/plugins`）。
pub fn bundles_root(account_dir: &Path) -> PathBuf {
    account_dir.join("plugins")
}

/// `name@marketplace`。
pub fn plugin_key(name: &str, marketplace: &str) -> String {
    format!("{name}@{marketplace}")
}

/// `name@marketplace` を分ける（`@` が無ければ marketplace は None）。
pub fn split_key(s: &str) -> (String, Option<String>) {
    match s.trim().rsplit_once('@') {
        Some((n, m)) if !n.is_empty() && !m.is_empty() => (n.to_string(), Some(m.to_string())),
        _ => (s.trim().to_string(), None),
    }
}

/// エージェントの種類（束を分ける単位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Main,
    Worker,
}

impl Agent {
    pub fn dir_name(self) -> &'static str {
        match self {
            Agent::Main => "main",
            Agent::Worker => "worker",
        }
    }
}

/// 出す先。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Main,
    Worker,
    #[default]
    Both,
}

impl Target {
    pub fn parse(s: &str) -> Option<Target> {
        match s.trim() {
            "main" => Some(Target::Main),
            "worker" => Some(Target::Worker),
            "both" | "" => Some(Target::Both),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Target::Main => "main",
            Target::Worker => "worker",
            Target::Both => "both",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Target::Main => "Main session",
            Target::Worker => "Epic Agent",
            Target::Both => "Main session と Epic Agent",
        }
    }
    pub fn includes(self, a: Agent) -> bool {
        matches!(
            (self, a),
            (Target::Both, _) | (Target::Main, Agent::Main) | (Target::Worker, Agent::Worker)
        )
    }
}

/// plugin の読み込み方（`profile/plugins.json` の `load`。docs/ccc2-profile-skills-design.md 5.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Load {
    /// 写しを作り `--plugin-dir` で渡す。skill は一覧に説明ごと出る（既定。今までと同じ）
    #[default]
    Always,
    /// 写しを作り、写しの SKILL.md の description を「-」にする（一覧に名前だけ出る）
    NameOnly,
    /// 写しを作らない。「/skill:名前」で呼んだときだけ使う（hooks・MCP・command・agent があると選べない）
    OnDemand,
}

impl Load {
    pub const ALL: [Load; 3] = [Load::Always, Load::NameOnly, Load::OnDemand];

    pub fn parse(s: &str) -> Option<Load> {
        match s.trim() {
            "always" | "" => Some(Load::Always),
            "name-only" => Some(Load::NameOnly),
            "on-demand" => Some(Load::OnDemand),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Load::Always => "always",
            Load::NameOnly => "name-only",
            Load::OnDemand => "on-demand",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Load::Always => "常に読み込む",
            Load::NameOnly => "名前だけ",
            Load::OnDemand => "呼んだときだけ",
        }
    }
}

/// `on-demand` にできない理由（本体にある hooks・MCP・command・agent。無ければ空）。
pub fn on_demand_blockers(dir: &Path) -> Vec<String> {
    match inspect(dir) {
        Ok(c) => c.on_demand_blockers(),
        Err(e) => vec![e],
    }
}

/// 新しく入れたときの読み込み方の既定: skill だけの plugin は `on-demand`、ほかは `always`。
pub fn default_load(dir: &Path) -> Load {
    inspect(dir)
        .map(|c| c.default_load())
        .unwrap_or(Load::Always)
}

/// 本体をどこから得たか。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// store の claude で marketplace から入れた
    Store,
    /// アカウントの claude/plugins/cache から写した（ネットワークを使わない）
    Imported { account: String },
}

/// 台帳の 1 件（全アカウント共通）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub name: String,
    pub marketplace: String,
    pub version: String,
    /// 本体の場所（store か imported の下。中身は読むだけ）
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    /// その plugin と MCP が扱う情報の最も高いレベル。これより低いアカウントには出さない
    pub level: Level,
    /// 最初に入れたアカウント（レベルの初めの値の出どころ）
    pub first_account: String,
    pub origin: Origin,
    pub added_at: i64,
    /// 同梱の MCP の指紋（種類・先・見出しの名前。値は持たない）
    #[serde(default)]
    pub mcp: Vec<McpServer>,
}

impl CatalogEntry {
    pub fn key(&self) -> String {
        plugin_key(&self.name, &self.marketplace)
    }
}

/// 台帳（`~/.ccc2/plugins/catalog.json`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub plugins: BTreeMap<String, CatalogEntry>,
}

impl Catalog {
    /// 無ければ空。壊れていればエラー（黙って空にすると、全部の plugin が消えたように見えるため）。
    pub fn load(root: &Path) -> Result<Catalog, String> {
        let p = catalog_path(root);
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                serde_json::from_str(&s).map_err(|e| format!("{} を読めません: {e}", p.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Catalog::default()),
            Err(e) => Err(format!("{} を読めません: {e}", p.display())),
        }
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let p = catalog_path(root);
        ccc2_perm::create_dir_all(plugins_root(root)).map_err(|e| e.to_string())?;
        write_atomic(&p, &(serde_json::to_string_pretty(self).unwrap() + "\n"))
            .map_err(|e| format!("{} に書けません: {e}", p.display()))
    }

    /// 名前（`name` か `name@marketplace`）で探す。名前だけで複数あれば None（決められない）。
    pub fn find(&self, key: &str) -> Option<&CatalogEntry> {
        let (name, mkt) = split_key(key);
        match mkt {
            Some(m) => self.plugins.get(&plugin_key(&name, &m)),
            None => {
                let mut it = self.plugins.values().filter(|e| e.name == name);
                let first = it.next()?;
                it.next().is_none().then_some(first)
            }
        }
    }

    /// `level` のアカウントに出してよいもの。
    pub fn visible(&self, level: Level) -> impl Iterator<Item = &CatalogEntry> {
        self.plugins
            .values()
            .filter(move |e| level.can_read(e.level))
    }
}

/// アカウントで使う plugin の 1 件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Use {
    /// `name@marketplace`
    pub id: String,
    #[serde(default)]
    pub to: Target,
    /// 同梱の MCP を束に入れるか（docs/ccc2-plugins.md。切るとその plugin の MCP は claude にも gateway にも載らない）
    #[serde(default = "yes")]
    pub mcp: bool,
    /// 読み込み方（無ければ `always`。この項目より前に入れたものは今の動きのまま）
    #[serde(default)]
    pub load: Load,
    #[serde(default)]
    pub added_at: i64,
}

fn yes() -> bool {
    true
}

/// アカウントの選び（`profile/plugins.json`。人間と ccc2 だけが書く。エージェントは書けない）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    #[serde(default)]
    pub plugins: Vec<Use>,
}

impl Selection {
    pub fn load(account_dir: &Path) -> Result<Selection, String> {
        let p = selection_path(account_dir);
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                serde_json::from_str(&s).map_err(|e| format!("{} を読めません: {e}", p.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Selection::default()),
            Err(e) => Err(format!("{} を読めません: {e}", p.display())),
        }
    }

    pub fn save(&self, account_dir: &Path) -> Result<(), String> {
        let p = selection_path(account_dir);
        if let Some(d) = p.parent() {
            ccc2_perm::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let v = serde_json::json!({
            "note": "このアカウントで使う plugin。ccc2 の画面で変える（手で書き換えてもよいが、エージェントは書けない）",
            "plugins": self.plugins,
        });
        write_atomic(&p, &(serde_json::to_string_pretty(&v).unwrap() + "\n"))
            .map_err(|e| format!("{} に書けません: {e}", p.display()))
    }

    pub fn get(&self, id: &str) -> Option<&Use> {
        self.plugins.iter().find(|u| u.id == id)
    }

    /// 足す（あれば出す先を変える）。
    pub fn upsert(&mut self, id: &str, to: Target) {
        match self.plugins.iter_mut().find(|u| u.id == id) {
            Some(u) => u.to = to,
            None => self.plugins.push(Use {
                id: id.to_string(),
                to,
                mcp: true,
                load: Load::Always,
                added_at: crate::now_ms(),
            }),
        }
    }

    /// 読み込み方を変える。使っていなければ false。
    pub fn set_load(&mut self, id: &str, load: Load) -> bool {
        match self.plugins.iter_mut().find(|u| u.id == id) {
            Some(u) => {
                u.load = load;
                true
            }
            None => false,
        }
    }

    /// 外す。無ければ false。
    pub fn remove(&mut self, id: &str) -> bool {
        let n = self.plugins.len();
        self.plugins.retain(|u| u.id != id);
        n != self.plugins.len()
    }
}

/// アカウントの plugin の読み込み方を変えて保存する（設定 → plugin の画面から呼ぶ）。
/// `on-demand` は、本体に hooks・MCP・command・agent があると断る（効かなくなるため）。
/// 束の作り直し（`bundle::rebuild`）と、起動し直すかを聞くのは呼ぶ側が行う。
pub fn set_load(account_dir: &Path, id: &str, load: Load) -> Result<(), String> {
    let mut sel = Selection::load(account_dir)?;
    if sel.get(id).is_none() {
        return Err(format!("{id} はこのアカウントで使っていません"));
    }
    if load == Load::OnDemand {
        let root = root_of(account_dir).ok_or("ccc2 の保存場所が分かりません")?;
        let cat = Catalog::load(&root)?;
        let e = cat
            .plugins
            .get(id)
            .ok_or_else(|| format!("{id} は登録一覧にありません"))?;
        let why = on_demand_blockers(&e.path);
        if !why.is_empty() {
            return Err(format!(
                "{id} には {} があるので「呼んだときだけ」にできません（効かなくなるため）",
                why.join("・")
            ));
        }
    }
    sel.set_load(id, load);
    sel.save(account_dir)
}

/// 束に入れられるか（入れられないなら理由）。
#[derive(Debug, Clone, PartialEq)]
pub enum Usable<'a> {
    Yes(&'a CatalogEntry),
    /// 台帳に無い（ccc2 の外で消えた・別の Mac の設定を写したなど）
    Missing,
    /// plugin のレベルがアカウントより高い
    LevelTooHigh {
        plugin: Level,
        account: Level,
    },
    /// 本体が無い
    NoFiles(PathBuf),
}

impl Usable<'_> {
    pub fn reason(&self) -> Option<String> {
        match self {
            Usable::Yes(_) => None,
            Usable::Missing => Some("登録一覧にありません（画面で追加し直してください）".into()),
            Usable::LevelTooHigh { plugin, account } => Some(format!(
                "plugin のレベル {} がアカウントのレベル {} より高いので出しません",
                plugin.label(),
                account.label()
            )),
            Usable::NoFiles(p) => Some(format!("本体がありません（{}）", p.display())),
        }
    }
}

/// アカウント（レベル `level`）で `u` を束に入れられるか。
pub fn usable<'a>(catalog: &'a Catalog, u: &Use, level: Level) -> Usable<'a> {
    let Some(e) = catalog.plugins.get(&u.id) else {
        return Usable::Missing;
    };
    if !level.can_read(e.level) {
        return Usable::LevelTooHigh {
            plugin: e.level,
            account: level,
        };
    }
    if !e.path.is_dir() {
        return Usable::NoFiles(e.path.clone());
    }
    Usable::Yes(e)
}

/// アカウントの保存場所から ID（ディレクトリの名前）。
pub fn account_id_of(account_dir: &Path) -> String {
    account_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// アカウントの保存場所から ccc2 の根（`accounts/<ID>` の 2 つ上）。
pub fn root_of(account_dir: &Path) -> Option<PathBuf> {
    account_dir.parent()?.parent().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests;
