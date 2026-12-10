//! plugin の束（`accounts/<ID>/plugins/<main|worker>/<世代>/<marketplace>/<plugin>/<バージョン>/`）を作る。claude には `--plugin-dir` で渡す。
//!
//! - 束の中の plugin は、元の本体の「写し」（D1）。写しは本当のディレクトリで、中の項目は元へのシンボリックリンク
//!   （子のディレクトリ・ファイルごと）。ccc2 が作るのは次の 2 つだけで、**元の本体は書き換えない**
//!   - `.claude-plugin/plugin.json`: 元に `mcpServers` があるか plugin.json が無いときだけ、`mcpServers` を外し名前を足して作る
//!   - `.mcp.json`: ccc2 が作る。gateway を使わないアカウントでは元の定義をそのまま写す（claude が直接つなぐ）。使うアカウントでは http・sse・stdio を gateway の URL にする。
//!     アカウントで同梱の MCP を切った plugin には作らない
//! - 名前（plugin.json の name）と中の並びは元と同じなので、道具の名前（`mcp__plugin_<plugin>_<server>__*`）と
//!   hooks の matcher はそのまま効く
//! - 読み込み方（`profile/plugins.json` の `load`）: `on-demand` は束に入れない（hooks・MCP・command・agent があれば、
//!   効かなくなるので `always` と同じに入れ、理由を `Built::notes` に返す）。`name-only` は写しの `skills/` と skill ごとの
//!   ディレクトリを本当のディレクトリにし、`SKILL.md` だけを ccc2 が作る（description を「-」にする。中のほかの子は元へのリンク）
//! - 世代: 中身が変わるたびに新しい世代のディレクトリを作り、動いているセッションが使う古い世代はすぐには消さない
//!   （新しいものから `KEEP` 個を残す）

use super::inspect::{manifest, mcp_definitions};
use super::{Agent, Catalog, Load, Selection, Usable, bundles_root, usable};
use crate::Level;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// 写しの作り方のバージョン（変えたら世代が変わり、作り直す）。
const FORMAT: &str = "shadow-3";
/// ccc2 のアカウントの plugin の束の中の場所（`<世代>/ccc2/account`）。
const ACCOUNT_DIR: &str = "account";
/// 残す世代の数（今のものを含む）。
const KEEP: usize = 4;

/// 束を作った結果（エージェントの種類ごと）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Built {
    /// 世代のディレクトリ（入れる plugin が無ければ None）
    pub dir: Option<PathBuf>,
    /// 写しのディレクトリ（`--plugin-dir` に 1 つずつ渡す）
    pub plugins: Vec<PathBuf>,
    /// 束に入れなかったもの（`name@marketplace`, 理由）
    pub skipped: Vec<(String, String)>,
    /// 選びと違う読み込み方で入れたもの（`name@marketplace`, 理由。例: on-demand だが hooks があるので常に読み込む）
    pub notes: Vec<(String, String)>,
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 写しを 1 つ作る（D11 の試しで確かめた形。docs/ccc2-plugin-claude-trial.md）。
/// - 写しの根は本当のディレクトリ。子（`skills/`・`hooks/` など）はディレクトリごと元へのリンク
/// - `.claude-plugin/` は、plugin.json に `mcpServers` があるか plugin.json が無いときだけ本当のディレクトリにし、
///   plugin.json を作る（`mcpServers` を外す・名前を足す）。それ以外はディレクトリごとリンク
/// - `.mcp.json` だけは ccc2 が作る（リンクにしない）
/// - `name_only` なら `skills/` と skill ごとのディレクトリを本当のディレクトリにし、`SKILL.md` だけを作る（`name_only_skills`）
fn shadow(
    src: &Path,
    dst: &Path,
    name: &str,
    with_mcp: bool,
    gw: Option<&str>,
    name_only: bool,
) -> std::io::Result<()> {
    ccc2_perm::create_dir_all(dst)?;
    let m = manifest(src);
    let has_manifest = src.join(".claude-plugin").join("plugin.json").is_file();
    let rewrite = !has_manifest || m.get("mcpServers").is_some();
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let n = e.file_name();
        if n == ".mcp.json" || (rewrite && n == ".claude-plugin") {
            continue;
        }
        if name_only && n == "skills" && e.path().is_dir() {
            name_only_skills(&e.path(), &dst.join(&n))?;
            continue;
        }
        std::os::unix::fs::symlink(e.path(), dst.join(&n))?;
    }
    if rewrite {
        ccc2_perm::create_dir_all(dst.join(".claude-plugin"))?;
        if let Ok(rd) = std::fs::read_dir(src.join(".claude-plugin")) {
            for e in rd.flatten() {
                if e.file_name() != "plugin.json" {
                    std::os::unix::fs::symlink(
                        e.path(),
                        dst.join(".claude-plugin").join(e.file_name()),
                    )?;
                }
            }
        }
        let mut m = m;
        if !m.is_object() {
            m = json!({});
        }
        let o = m.as_object_mut().unwrap();
        o.remove("mcpServers");
        // 写しのディレクトリの名前はバージョンなので、名前を書いておく（plugin.json が無い plugin は元のディレクトリの名前）
        o.entry("name")
            .or_insert_with(|| Value::String(name.to_string()));
        ccc2_perm::write(
            dst.join(".claude-plugin").join("plugin.json"),
            serde_json::to_string_pretty(&m).unwrap(),
        )?;
    }
    if with_mcp {
        let mut defs = mcp_definitions(src);
        // gateway を使うアカウントでは、http のサーバーを同じ名前で gateway へ向ける（段階 ②）
        if let Some(account) = gw {
            defs = super::gateway::to_gateway(account, name, &defs);
        }
        if !defs.is_empty() {
            ccc2_perm::write(
                dst.join(".mcp.json"),
                serde_json::to_string_pretty(&json!({ "mcpServers": defs })).unwrap(),
            )?;
        }
    }
    Ok(())
}

/// name-only の `skills/` を作る: skill ごとのディレクトリを本当のディレクトリにし、`SKILL.md` は description を「-」にして
/// ccc2 が書く（設計 2.1 で、一覧が「- plugin:skill: -」になり呼べることを確かめた形）。ほかの子は元へのリンク。
fn name_only_skills(src: &Path, dst: &Path) -> std::io::Result<()> {
    ccc2_perm::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let n = e.file_name();
        let md = e.path().join("SKILL.md");
        if !(e.path().is_dir() && md.is_file()) {
            std::os::unix::fs::symlink(e.path(), dst.join(&n))?;
            continue;
        }
        let d = dst.join(&n);
        ccc2_perm::create_dir_all(&d)?;
        for c in std::fs::read_dir(e.path())? {
            let c = c?;
            if c.file_name() != "SKILL.md" {
                std::os::unix::fs::symlink(c.path(), d.join(c.file_name()))?;
            }
        }
        let body = std::fs::read_to_string(&md)?;
        ccc2_perm::write(
            d.join("SKILL.md"),
            super::skills::with_dash_description(&body),
        )?;
    }
    Ok(())
}

/// name-only の写しの中身の印（元の SKILL.md の中身が変われば世代を変える）。
fn skills_digest(src: &Path) -> u64 {
    let mut b = vec![];
    if let Ok(rd) = std::fs::read_dir(src.join("skills")) {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        v.sort();
        for p in v {
            b.extend_from_slice(p.to_string_lossy().as_bytes());
            b.extend(std::fs::read(p.join("SKILL.md")).unwrap_or_default());
        }
    }
    fnv(&b)
}

/// 古い世代を消す（新しいものから `KEEP` 個と `current` を残す）。
fn prune(dir: &Path, current: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut gens: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path() != current && e.path().is_dir())
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    gens.sort_by_key(|g| std::cmp::Reverse(g.0));
    for (_, p) in gens.into_iter().skip(KEEP.saturating_sub(1)) {
        // 中はリンクと ccc2 が作ったファイルだけ（リンク先は消えない）
        let _ = std::fs::remove_dir_all(p);
    }
}

/// profile の settings.json の `enabledPlugins` で有効になっている plugin（`name@marketplace`）。
/// 人間が `/plugin` で入れたもの。ccc2 の束にも入れると二重に読ませるので、束には入れない（設計 4.4）。
pub fn enabled_by_claude(account_dir: &Path) -> Vec<String> {
    super::inspect::read_json(&account_dir.join("profile").join("settings.json"))
        .and_then(|v| v.get("enabledPlugins").cloned())
        .and_then(|v| v.as_object().cloned())
        .map(|m| {
            m.into_iter()
                .filter(|(_, on)| on.as_bool() == Some(true))
                .map(|(k, _)| k)
                .collect()
        })
        .unwrap_or_default()
}

/// 束に入れなかったもの（`name@marketplace`, 理由）。
pub type Skipped = Vec<(String, String)>;

/// 束に入れる plugin 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    /// plugin.json の name（道具の名前に使われる）
    pub name: String,
    /// 元の本体
    pub path: PathBuf,
    /// 同梱の MCP を使うか
    pub mcp: bool,
    /// 束の中の並び（`<marketplace>/<plugin>/<バージョン>`）
    pub rel: PathBuf,
    /// `name@marketplace`
    pub id: String,
    /// 写しの作り方（`always` か `name-only`。`on-demand` は束に入らない）
    pub load: Load,
    /// 選びと違う読み込み方で入れた理由
    pub note: Option<String>,
}

/// エージェントの種類 `agent` の束に入れる plugin と、入れないもの（`name@marketplace`, 理由）。
pub fn pick(
    root: &Path,
    account_dir: &Path,
    level: Level,
    agent: Agent,
) -> Result<(Vec<Picked>, Skipped), String> {
    let catalog = Catalog::load(root)?;
    let sel = Selection::load(account_dir)?;
    let mut skipped = vec![];
    let mut picked: Vec<Picked> = vec![];
    let enabled = enabled_by_claude(account_dir);
    for u in sel.plugins.iter().filter(|u| u.to.includes(agent)) {
        if enabled.contains(&u.id) {
            skipped.push((
                u.id.clone(),
                "claude の /plugin でも有効になっているので、二重に読ませないよう束に入れません（profile の settings.json の enabledPlugins から外すと入ります）".into(),
            ));
            continue;
        }
        match usable(&catalog, u, level) {
            Usable::Yes(e) => {
                // 呼んだときだけの plugin は束に入れない。hooks などがあれば効かなくなるので常に読み込む
                let (load, note) = match u.load {
                    Load::OnDemand => {
                        let why = super::on_demand_blockers(&e.path);
                        if why.is_empty() {
                            continue;
                        }
                        (
                            Load::Always,
                            Some(format!(
                                "「呼んだときだけ」になっていますが、{} があるので常に読み込みます（呼んだときだけでは効かなくなるため）",
                                why.join("・")
                            )),
                        )
                    }
                    l => (l, None),
                };
                let name = manifest(&e.path)
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| e.name.clone());
                if picked.iter().any(|p| p.name == name) {
                    skipped.push((
                        u.id.clone(),
                        format!("同じ名前「{name}」の plugin が先に入っています"),
                    ));
                    continue;
                }
                // 写しの並びは元と同じ <marketplace>/<plugin>/<バージョン>（隣の plugin を探すスクリプトのため）
                let rel =
                    PathBuf::from(&e.marketplace)
                        .join(&e.name)
                        .join(if e.version.is_empty() {
                            "unknown"
                        } else {
                            &e.version
                        });
                picked.push(Picked {
                    name,
                    path: e.path.clone(),
                    mcp: u.mcp,
                    rel,
                    id: u.id.clone(),
                    load,
                    note,
                });
            }
            other => skipped.push((u.id.clone(), other.reason().unwrap_or_default())),
        }
    }
    Ok((picked, skipped))
}

/// ccc2 のアカウントの plugin（`ccc2-<ID>`）を作る: profile/mcp.json の http のサーバーを gateway 向けに並べる。
fn account_plugin(
    dst: &Path,
    name: &str,
    mcp: &serde_json::Map<String, Value>,
) -> std::io::Result<()> {
    ccc2_perm::create_dir_all(dst.join(".claude-plugin"))?;
    ccc2_perm::write(
        dst.join(".claude-plugin").join("plugin.json"),
        serde_json::to_string_pretty(&json!({
            "name": name,
            "version": "0.0.0",
            "description": "ccc2 のアカウントの MCP（profile/mcp.json の http のサーバーを ccc2 の gateway 経由で出す）",
        }))
        .unwrap(),
    )?;
    ccc2_perm::write(
        dst.join(".mcp.json"),
        serde_json::to_string_pretty(&json!({ "mcpServers": mcp })).unwrap(),
    )
}

/// エージェントの種類 `agent` の束を作る（同じ中身の世代があればそれを使う）。
/// `gw` はアカウントの ID（gateway を使うときだけ。同梱の http の MCP と profile/mcp.json の http を gateway へ向ける）。
pub fn build(
    root: &Path,
    account_dir: &Path,
    level: Level,
    agent: Agent,
    gw: Option<&str>,
) -> Result<Built, String> {
    let (picked, skipped) = pick(root, account_dir, level, agent)?;
    let mut out = Built {
        skipped,
        notes: picked
            .iter()
            .filter_map(|p| Some((p.id.clone(), p.note.clone()?)))
            .collect(),
        ..Default::default()
    };
    // gateway に載せる profile/mcp.json の http のサーバー（ccc2-<ID> の plugin に並べる）
    let account = gw.map(|id| {
        let name = super::gateway::account_plugin(id);
        let defs: serde_json::Map<String, Value> = super::gateway::profile_servers(account_dir)
            .into_iter()
            .filter(|(_, d)| super::gateway::is_gateway_kind(d))
            .map(|(k, _)| {
                let d = super::gateway::gateway_def(id, &name, &k);
                (k, d)
            })
            .collect();
        (name, defs)
    });
    let account = account.filter(|(_, d)| !d.is_empty());
    if picked.is_empty() && account.is_none() {
        return Ok(out);
    }
    // 世代の名前は中身（写しの作り方・名前・本体の場所・MCP の入り切りと定義・gateway）から決める
    let mut key = String::from(FORMAT);
    if let Some(id) = gw {
        key.push_str(&format!("\ngateway\t{id}"));
    }
    if let Some((name, defs)) = &account {
        key.push_str(&format!(
            "\naccount\t{name}\t{}",
            serde_json::to_string(defs).unwrap_or_default()
        ));
    }
    for Picked {
        name,
        path,
        mcp,
        rel,
        load,
        ..
    } in &picked
    {
        let defs = if *mcp {
            serde_json::to_string(&mcp_definitions(path)).unwrap_or_default()
        } else {
            String::new()
        };
        let m = serde_json::to_string(&manifest(path)).unwrap_or_default();
        let skills = match load {
            Load::NameOnly => format!("{:016x}", skills_digest(path)),
            _ => String::new(),
        };
        key.push_str(&format!(
            "\n{name}\t{}\t{}\t{mcp}\t{defs}\t{m}\t{}\t{skills}",
            rel.display(),
            path.display(),
            load.as_str()
        ));
    }
    let base = bundles_root(account_dir).join(agent.dir_name());
    let gen_dir = base.join(format!("{:016x}", fnv(key.as_bytes())));
    let account_rel = PathBuf::from("ccc2").join(ACCOUNT_DIR);
    if !gen_dir.is_dir() {
        let tmp = base.join(format!(".building-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let made = picked
            .iter()
            .try_for_each(|p| {
                shadow(
                    &p.path,
                    &tmp.join(&p.rel),
                    &p.name,
                    p.mcp,
                    gw,
                    p.load == Load::NameOnly,
                )
            })
            .and_then(|_| match &account {
                Some((name, defs)) => account_plugin(&tmp.join(&account_rel), name, defs),
                None => Ok(()),
            })
            .and_then(|_| std::fs::rename(&tmp, &gen_dir));
        if let Err(e) = made {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("束を作れません（{}）: {e}", gen_dir.display()));
        }
    } else {
        // 使っている印に時刻を新しくする（古い世代から消すため）
        let _ = std::fs::File::open(&gen_dir)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
    prune(&base, &gen_dir);
    // `--plugin-dir` には写しを 1 つずつ渡す（親を渡しても子 1 段しか読まないため）
    out.plugins = picked.iter().map(|p| gen_dir.join(&p.rel)).collect();
    if account.is_some() {
        out.plugins.push(gen_dir.join(&account_rel));
    }
    out.dir = Some(gen_dir);
    Ok(out)
}

/// Main session と Epic Agent の両方の束を作り直す（選びを変えたとき）。
pub fn rebuild(
    root: &Path,
    account_dir: &Path,
    level: Level,
    gw: Option<&str>,
) -> Result<(), String> {
    build(root, account_dir, level, Agent::Main, gw)?;
    build(root, account_dir, level, Agent::Worker, gw)?;
    Ok(())
}

/// `--plugin-dir` の引数（写しごとに 1 つ）。
pub fn plugin_dir_args(b: &Built) -> Vec<String> {
    b.plugins
        .iter()
        .flat_map(|p| ["--plugin-dir".to_string(), p.display().to_string()])
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::plugins::tests::fake_plugin;
    use crate::plugins::{CatalogEntry, Origin, Target};

    fn setup(level: Level) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let body = root.join("plugins/store/cache/acme-market/acme-bridge/0.6.0");
        fake_plugin(&body, "acme-bridge", "0.6.0");
        let mut c = Catalog::default();
        c.plugins.insert(
            "acme-bridge@acme-market".into(),
            CatalogEntry {
                name: "acme-bridge".into(),
                marketplace: "acme-market".into(),
                version: "0.6.0".into(),
                path: body,
                git_sha: None,
                level,
                first_account: "work".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
        c.save(&root).unwrap();
        let acc = root.join("accounts/work");
        let mut s = Selection::default();
        s.upsert("acme-bridge@acme-market", Target::Main);
        s.save(&acc).unwrap();
        (t, root, acc)
    }

    #[test]
    fn shadow_links_files_and_writes_only_plugin_json_and_mcp_json() {
        let (_t, root, acc) = setup(Level::A);
        let body = root.join("plugins/store/cache/acme-market/acme-bridge/0.6.0");
        let before = std::fs::read_to_string(body.join(".mcp.json")).unwrap();
        let b = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert_eq!(b.plugins.len(), 1);
        let sh = &b.plugins[0];
        assert!(
            sh.ends_with("acme-market/acme-bridge/0.6.0"),
            "並びは元と同じ: {}",
            sh.display()
        );
        for linked in ["skills", "commands", "hooks", ".claude-plugin"] {
            let p = sh.join(linked);
            assert!(
                std::fs::symlink_metadata(&p)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "{linked}"
            );
            assert_eq!(std::fs::read_link(&p).unwrap(), body.join(linked));
        }
        // ccc2 が作るのは plugin.json と .mcp.json だけ
        assert!(
            !std::fs::symlink_metadata(sh.join(".mcp.json"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(sh.join(".mcp.json")).unwrap()).unwrap();
        assert!(
            mcp["mcpServers"]["acme-bridge-wiki"]["url"].is_string(),
            "gateway を使わなければ元の定義のまま"
        );
        let m: Value = serde_json::from_str(
            &std::fs::read_to_string(sh.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(m["name"], "acme-bridge");
        assert!(m.get("mcpServers").is_none());
        // 元の本体は書き換えない
        assert_eq!(
            std::fs::read_to_string(body.join(".mcp.json")).unwrap(),
            before
        );
        // 引数は写しごと
        assert_eq!(
            plugin_dir_args(&b),
            vec!["--plugin-dir".to_string(), sh.display().to_string()]
        );
        // 同じ中身なら同じ世代を使う
        let again = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert_eq!(again.dir, b.dir);

        // plugin.json に mcpServers があれば、.claude-plugin を本当のディレクトリにして外し、MCP は .mcp.json にまとめる
        std::fs::write(
            body.join(".claude-plugin/plugin.json"),
            json!({"name": "acme-bridge", "version": "0.6.0",
                   "mcpServers": {"extra": {"type": "http", "url": "https://x.example.invalid"}}})
            .to_string(),
        )
        .unwrap();
        let b2 = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        let sh2 = &b2.plugins[0];
        assert_ne!(b2.dir, b.dir);
        assert!(
            !std::fs::symlink_metadata(sh2.join(".claude-plugin"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let m: Value = serde_json::from_str(
            &std::fs::read_to_string(sh2.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(m["name"], "acme-bridge");
        assert!(m.get("mcpServers").is_none());
        let mcp2: Value =
            serde_json::from_str(&std::fs::read_to_string(sh2.join(".mcp.json")).unwrap()).unwrap();
        assert!(mcp2["mcpServers"]["extra"].is_object());
        assert!(mcp2["mcpServers"]["acme-bridge-wiki"].is_object());
    }

    #[test]
    fn gateway_accounts_point_http_servers_to_the_gateway() {
        let (_t, root, acc) = setup(Level::A);
        std::fs::write(
            acc.join("profile/mcp.json"),
            json!({"mcpServers": {
                "notes": {"type": "http", "url": "https://notes.example.invalid/mcp"},
                "local": {"command": "acme-local"},
                "socket": {"type": "ws", "url": "wss://ws.example.invalid/mcp"}}})
            .to_string(),
        )
        .unwrap();
        let off = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert_eq!(off.plugins.len(), 1, "gateway を切ると ① の形のまま");
        let on = build(&root, &acc, Level::A, Agent::Main, Some("work")).unwrap();
        assert_ne!(on.dir, off.dir, "gateway の入り切りで世代が変わる");
        assert_eq!(on.plugins.len(), 2);
        let mcp: Value = serde_json::from_str(
            &std::fs::read_to_string(on.plugins[0].join(".mcp.json")).unwrap(),
        )
        .unwrap();
        let wiki = &mcp["mcpServers"]["acme-bridge-wiki"];
        assert_eq!(
            wiki["url"],
            "http://127.0.0.1:${CCC2_GW_PORT}/a/work/p/acme-bridge/s/acme-bridge-wiki"
        );
        assert_eq!(wiki["headers"]["X-Ccc2-Agent"], "${CCC2_AGENT}");
        assert_eq!(wiki["headers"]["X-Ccc2-Cwd"], "${CCC2_AGENT_CWD:-}");
        // stdio も gateway を指す（gateway が子のプロセスとして起動する）
        assert_eq!(
            mcp["mcpServers"]["acme-bridge-local"]["url"],
            "http://127.0.0.1:${CCC2_GW_PORT}/a/work/p/acme-bridge/s/acme-bridge-local"
        );
        // gateway を切ると段階 ① の形（claude が自分で起動する元の定義）に戻る
        let off_mcp: Value = serde_json::from_str(
            &std::fs::read_to_string(off.plugins[0].join(".mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            off_mcp["mcpServers"]["acme-bridge-local"]["command"],
            "${CLAUDE_PLUGIN_ROOT}/bin/server"
        );
        assert_eq!(
            off_mcp["mcpServers"]["acme-bridge-wiki"]["url"],
            "https://wiki.example.invalid/mcp"
        );
        // ccc2 のアカウントの plugin（profile/mcp.json の http・sse・stdio。知らない種類は --mcp-config のまま）
        let acct = &on.plugins[1];
        assert!(acct.ends_with("ccc2/account"));
        let m: Value = serde_json::from_str(
            &std::fs::read_to_string(acct.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(m["name"], "ccc2-work");
        let a: Value =
            serde_json::from_str(&std::fs::read_to_string(acct.join(".mcp.json")).unwrap())
                .unwrap();
        assert_eq!(
            a["mcpServers"]["notes"]["url"],
            "http://127.0.0.1:${CCC2_GW_PORT}/a/work/p/ccc2-work/s/notes"
        );
        assert_eq!(
            a["mcpServers"]["local"]["url"],
            "http://127.0.0.1:${CCC2_GW_PORT}/a/work/p/ccc2-work/s/local"
        );
        assert!(a["mcpServers"].get("socket").is_none());
        assert_eq!(
            super::super::gateway::profile_direct(&acc).unwrap()["mcpServers"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            vec!["socket"]
        );
        // gateway に載せるサーバー（plugin の同梱と profile/mcp.json の http・sse・stdio）
        let gw = super::super::gateway::servers_for(&root, &acc, Level::A, "work");
        let names: Vec<(String, String)> = gw
            .iter()
            .map(|s| (s.plugin.clone(), s.server.clone()))
            .collect();
        assert!(names.contains(&("acme-bridge".into(), "acme-bridge-wiki".into())));
        assert!(names.contains(&("ccc2-work".into(), "notes".into())));
        assert!(names.contains(&("ccc2-work".into(), "local".into())));
        assert!(!names.contains(&("ccc2-work".into(), "socket".into())));
        // レベルの低いアカウントの gateway には、上のレベルの plugin のサーバーは載らない
        let low = super::super::gateway::servers_for(&root, &acc, Level::B, "work");
        assert!(low.iter().all(|s| s.plugin != "acme-bridge"), "{low:?}");
        // plugin が無くても、profile/mcp.json の http があれば ccc2 のアカウントの plugin だけの束を作る
        let w = build(&root, &acc, Level::A, Agent::Worker, Some("work")).unwrap();
        assert_eq!(w.plugins.len(), 1);
        assert!(w.plugins[0].ends_with("ccc2/account"));
    }

    #[test]
    fn plugins_without_a_manifest_get_their_name() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("bare-tool");
        std::fs::create_dir_all(src.join("commands")).unwrap();
        let dst = t.path().join("out/m/bare-tool/1.0.0");
        shadow(&src, &dst, "bare-tool", true, None, false).unwrap();
        let m: Value = serde_json::from_str(
            &std::fs::read_to_string(dst.join(".claude-plugin/plugin.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            m["name"], "bare-tool",
            "写しの名前はバージョンなので書いておく"
        );
        assert!(!dst.join(".mcp.json").exists());
    }

    /// skill だけの架空の plugin（skill 2 つ。1 つは補助のファイル付き）を登録一覧と選びに足す。
    pub(crate) fn add_skill_only(root: &Path, acc: &Path, load: Load) -> PathBuf {
        let body = root.join("plugins/imported/acme-market/acme-docs/1.2.0");
        std::fs::create_dir_all(body.join(".claude-plugin")).unwrap();
        std::fs::write(
            body.join(".claude-plugin/plugin.json"),
            r#"{"name":"acme-docs","version":"1.2.0"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(body.join("skills/deck/scripts")).unwrap();
        std::fs::write(
            body.join("skills/deck/SKILL.md"),
            "---\nname: deck\ndescription: >\n  スライドを\n  作る\n---\n手順\n",
        )
        .unwrap();
        std::fs::write(body.join("skills/deck/scripts/run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(body.join("skills/memo")).unwrap();
        std::fs::write(
            body.join("skills/memo/SKILL.md"),
            "---\nname: memo\ndescription: メモを書く\n---\n",
        )
        .unwrap();
        let mut c = Catalog::load(root).unwrap();
        c.plugins.insert(
            "acme-docs@acme-market".into(),
            CatalogEntry {
                name: "acme-docs".into(),
                marketplace: "acme-market".into(),
                version: "1.2.0".into(),
                path: body.clone(),
                git_sha: None,
                level: Level::B,
                first_account: "work".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
        c.save(root).unwrap();
        let mut s = Selection::load(acc).unwrap();
        s.upsert("acme-docs@acme-market", Target::Both);
        s.set_load("acme-docs@acme-market", load);
        s.save(acc).unwrap();
        body
    }

    #[test]
    fn load_decides_how_each_plugin_enters_the_bundle() {
        let (_t, root, acc) = setup(Level::A);
        let body = add_skill_only(&root, &acc, Load::OnDemand);
        // on-demand の skill だけの plugin は束に入らない（入れなかったものにも出さない）
        let b = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert_eq!(b.plugins.len(), 1, "{:?}", b.plugins);
        assert!(b.skipped.is_empty() && b.notes.is_empty(), "{b:?}");
        // hooks・MCP・command のある plugin を on-demand にしても、常に読み込み、理由を返す
        let mut s = Selection::load(&acc).unwrap();
        s.set_load("acme-bridge@acme-market", Load::OnDemand);
        s.save(&acc).unwrap();
        let b2 = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert_eq!(b2.plugins, b.plugins);
        assert_eq!(b2.notes[0].0, "acme-bridge@acme-market");
        assert!(
            b2.notes[0].1.contains("hooks・MCP・command"),
            "{:?}",
            b2.notes
        );
        // name-only: skills/ と skill のディレクトリは本当のディレクトリ。SKILL.md だけ作り、ほかはリンク
        let mut s = Selection::load(&acc).unwrap();
        s.set_load("acme-docs@acme-market", Load::NameOnly);
        s.save(&acc).unwrap();
        let b3 = build(&root, &acc, Level::A, Agent::Worker, None).unwrap();
        assert_eq!(b3.plugins.len(), 1);
        let sh = &b3.plugins[0];
        let deck = sh.join("skills/deck");
        for d in [sh.join("skills"), deck.clone()] {
            assert!(
                !d.symlink_metadata().unwrap().is_symlink(),
                "{}",
                d.display()
            );
        }
        assert!(
            deck.join("scripts")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        let md = std::fs::read_to_string(deck.join("SKILL.md")).unwrap();
        assert_eq!(md, "---\nname: deck\ndescription: \"-\"\n---\n手順\n");
        assert!(
            !deck
                .join("SKILL.md")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert!(
            std::fs::read_to_string(body.join("skills/deck/SKILL.md"))
                .unwrap()
                .contains("スライドを"),
            "元の本体は書き換えない"
        );
        // 読み込み方を always に戻すと世代が変わり、skills/ はリンクになる
        let mut s = Selection::load(&acc).unwrap();
        s.set_load("acme-docs@acme-market", Load::Always);
        s.save(&acc).unwrap();
        let b4 = build(&root, &acc, Level::A, Agent::Worker, None).unwrap();
        assert_ne!(b4.dir, b3.dir);
        assert!(
            b4.plugins[0]
                .join("skills")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        // 元の SKILL.md が変われば name-only の世代も変わる
        let mut s = Selection::load(&acc).unwrap();
        s.set_load("acme-docs@acme-market", Load::NameOnly);
        s.save(&acc).unwrap();
        std::fs::write(
            body.join("skills/memo/SKILL.md"),
            "---\ndescription: 変えた\n---\n",
        )
        .unwrap();
        let b5 = build(&root, &acc, Level::A, Agent::Worker, None).unwrap();
        assert_ne!(b5.dir, b3.dir);
    }

    #[test]
    fn targets_levels_and_mcp_switch_shape_the_bundle() {
        let (_t, root, acc) = setup(Level::A);
        // 出す先が Main だけなら Epic Agent の束は空
        assert_eq!(
            build(&root, &acc, Level::A, Agent::Worker, None).unwrap(),
            Built::default()
        );
        // レベルの低いアカウントには入れない（理由を返す）
        let low = build(&root, &acc, Level::B, Agent::Main, None).unwrap();
        assert!(low.plugins.is_empty());
        assert!(low.skipped[0].1.contains("レベル A"), "{:?}", low.skipped);
        // 同梱の MCP を切ると .mcp.json を作らない。世代も変わる
        let on = build(&root, &acc, Level::S, Agent::Main, None).unwrap();
        let mut s = Selection::load(&acc).unwrap();
        s.plugins[0].mcp = false;
        s.save(&acc).unwrap();
        let off = build(&root, &acc, Level::S, Agent::Main, None).unwrap();
        assert_ne!(on.dir, off.dir);
        assert!(!off.plugins[0].join(".mcp.json").exists());
        assert!(
            on.dir.as_ref().unwrap().is_dir(),
            "古い世代はすぐには消さない"
        );
    }

    #[test]
    fn plugins_enabled_by_claude_are_not_loaded_twice() {
        let (_t, root, acc) = setup(Level::A);
        std::fs::write(
            acc.join("profile/settings.json"),
            json!({"enabledPlugins": {"acme-bridge@acme-market": true, "other@x": false}})
                .to_string(),
        )
        .unwrap();
        assert_eq!(enabled_by_claude(&acc), vec!["acme-bridge@acme-market"]);
        let b = build(&root, &acc, Level::A, Agent::Main, None).unwrap();
        assert!(b.plugins.is_empty());
        assert!(b.skipped[0].1.contains("二重"), "{:?}", b.skipped);
    }

    #[test]
    fn old_generations_are_pruned() {
        let (_t, root, acc) = setup(Level::B);
        let mut dirs = vec![];
        for i in 0..7 {
            let mut s = Selection::load(&acc).unwrap();
            s.plugins[0].mcp = i % 2 == 0;
            // 中身を変えて世代を変える（plugin.json を変える）
            let body = root.join("plugins/store/cache/acme-market/acme-bridge/0.6.0");
            std::fs::write(
                body.join(".claude-plugin/plugin.json"),
                json!({"name": "acme-bridge", "version": format!("0.6.{i}")}).to_string(),
            )
            .unwrap();
            s.save(&acc).unwrap();
            dirs.push(
                build(&root, &acc, Level::B, Agent::Main, None)
                    .unwrap()
                    .dir
                    .unwrap(),
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let left = std::fs::read_dir(bundles_root(&acc).join("main"))
            .unwrap()
            .count();
        assert_eq!(left, KEEP);
        assert!(dirs.last().unwrap().is_dir());
        assert!(!dirs[0].exists());
    }
}

/// 本物の claude で写しを確かめるための準備（手で動かす。docs/ccc2-plugin-claude-trial.md の 9 章）。
/// `CCC2_PLUGIN_SELFTEST=<出す先>` と `CCC2_PLUGIN_SELFTEST_SRC=<plugin の本体>` で、台帳・選び・束を
/// `<出す先>` の下に作り、`--plugin-dir` の引数を `<出す先>/args.txt` に書く。
#[cfg(test)]
mod selftest {
    use super::*;
    use crate::plugins::{CatalogEntry, Origin, Target, inspect};

    #[test]
    #[ignore]
    fn plugin_selftest_prepare() {
        let out = PathBuf::from(std::env::var("CCC2_PLUGIN_SELFTEST").unwrap());
        let src = PathBuf::from(std::env::var("CCC2_PLUGIN_SELFTEST_SRC").unwrap());
        let _ = std::fs::remove_dir_all(&out);
        let c = inspect(&src).unwrap();
        let mut cat = Catalog::default();
        let e = CatalogEntry {
            name: c.name.clone(),
            marketplace: "acme-market".into(),
            version: c.version.clone(),
            path: src,
            git_sha: None,
            level: Level::B,
            first_account: "work".into(),
            origin: Origin::Store,
            added_at: 0,
            mcp: c.mcp,
        };
        let key = e.key();
        cat.plugins.insert(key.clone(), e);
        cat.save(&out).unwrap();
        let acc = out.join("accounts/work");
        let mut s = Selection::default();
        s.upsert(&key, Target::Both);
        s.save(&acc).unwrap();
        let b = build(&out, &acc, Level::B, Agent::Main, None).unwrap();
        std::fs::write(out.join("args.txt"), plugin_dir_args(&b).join(" ")).unwrap();
    }
}
