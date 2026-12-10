//! plugin を入れる・外す・上げる（人間が画面で承認した後に ccc2 が行う。docs/ccc2-plugins.md）。
//!
//! - 台帳・選び・束は ccc2_board::plugins。ここは「本体を得る」と「承認された依頼を行う」ところ
//! - 本体の得方（`source::From`）
//!   - 台帳にある: 何も取らない（このアカウントの選びに足すだけ）
//!   - アカウントの claude に入っている: 本体を `~/.ccc2/plugins/imported/<marketplace>/<plugin>/<バージョン>/` に写す（ネットワークを使わない）
//!   - store の marketplace: `CLAUDE_CONFIG_DIR=~/.ccc2/plugins/store` で `claude plugin install` を動かす（ネットワークを使う）
//! - レベル（D3）: 台帳に初めて載せるとき、入れたアカウントのレベルにする

use crate::config::Paths;
use ccc2_board::Level;
use ccc2_board::plugins::request::PluginRequest;
use ccc2_board::plugins::source::{self, Candidate, From};
use ccc2_board::plugins::update;
use ccc2_board::plugins::{
    Catalog, CatalogEntry, Origin, PluginOp, Selection, Target, bundle, imported_dir, inspect,
    root_of, store_dir,
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// アカウントの文脈。
pub struct Account<'a> {
    pub id: &'a str,
    pub paths: &'a Paths,
    pub level: Level,
    /// MCP の gateway を使うか（束の .mcp.json を gateway へ向ける）
    pub gateway: bool,
}

impl Account<'_> {
    fn root(&self) -> Result<PathBuf, String> {
        root_of(&self.paths.dir).ok_or_else(|| "ccc2 の保存場所が分かりません".to_string())
    }
}

/// ディレクトリを写す（シンボリックリンクはリンクのまま）。
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    ccc2_perm::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let src = e.path();
        let dst = to.join(e.file_name());
        let ft = e.file_type()?;
        if ft.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if ft.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
            // 写しは元の権限を引き継ぐので、group・other の分を外す（本人の実行の権限は残す）
            ccc2_perm::restrict(&dst)?;
        }
    }
    Ok(())
}

/// アカウントの claude に入っている本体を台帳の置き場所へ写す。
fn import(root: &Path, c: &Candidate) -> Result<PathBuf, String> {
    let src = c
        .dir
        .as_ref()
        .ok_or("このアカウントの claude に本体がありません")?;
    let version = if c.version.is_empty() {
        "unknown"
    } else {
        &c.version
    };
    let dst = imported_dir(root)
        .join(&c.marketplace)
        .join(&c.name)
        .join(version);
    if !dst.exists() {
        let tmp = dst.with_extension("part");
        let _ = std::fs::remove_dir_all(&tmp);
        copy_tree(src, &tmp)
            .and_then(|_| std::fs::rename(&tmp, &dst))
            .map_err(|e| format!("本体を写せません（{}）: {e}", dst.display()))?;
    }
    Ok(dst)
}

/// store で入れるコマンド（`claude plugin install <name>@<marketplace> --scope user`）。
pub fn store_install_command(root: &Path, key: &str) -> Command {
    let mut argv = crate::launch::claude_cmd();
    let mut cmd = Command::new(argv.remove(0));
    cmd.args(argv)
        .args(["plugin", "install", key, "--scope", "user"])
        .env("CLAUDE_CONFIG_DIR", store_dir(root));
    cmd
}

/// store に marketplace を足すコマンド（人間が画面で足すとき。ネットワークを使う）。
pub fn store_marketplace_add_command(root: &Path, source: &str) -> Command {
    let mut argv = crate::launch::claude_cmd();
    let mut cmd = Command::new(argv.remove(0));
    cmd.args(argv)
        .args(["plugin", "marketplace", "add", source])
        .env("CLAUDE_CONFIG_DIR", store_dir(root));
    cmd
}

fn run(mut cmd: Command) -> Result<(), String> {
    let out = cmd
        .output()
        .map_err(|e| format!("claude を動かせません: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let msg = String::from_utf8_lossy(&out.stderr);
    let msg = msg.trim();
    Err(format!(
        "claude が失敗しました（{}）{}",
        out.status,
        if msg.is_empty() {
            String::new()
        } else {
            format!(": {}", msg.chars().take(400).collect::<String>())
        }
    ))
}

/// store の marketplace から入れ、store の installed_plugins.json から本体の場所を得る。
fn store_install(root: &Path, c: &Candidate) -> Result<(PathBuf, String, Option<String>), String> {
    ccc2_perm::create_dir_all(store_dir(root)).map_err(|e| e.to_string())?;
    let ran = run(store_install_command(root, &c.key()));
    // claude が umask のまま書いたものを閉じる
    ccc2_perm::restrict_tree(&store_dir(root));
    ran?;
    source::installed_in(&store_dir(root))
        .into_iter()
        .find(|(n, m, ..)| *n == c.name && *m == c.marketplace)
        .map(|(_, _, p, v, sha)| (p, v, sha))
        .ok_or_else(|| "入れた後の本体が store に見つかりません".to_string())
}

/// 台帳に載せる（無ければ）。レベルの初めの値は入れたアカウントのレベル（D3）。
fn register(root: &Path, a: &Account, c: &Candidate) -> Result<CatalogEntry, String> {
    let cat = Catalog::load(root)?;
    if let Some(e) = cat.plugins.get(&c.key()) {
        return Ok(e.clone());
    }
    let (path, version, sha, origin) = match &c.from {
        From::Catalog => return Err("台帳から消えています".into()),
        From::Account { git_sha } => (
            import(root, c)?,
            c.version.clone(),
            git_sha.clone(),
            Origin::Imported {
                account: a.id.to_string(),
            },
        ),
        From::Marketplace => {
            let (p, v, sha) = store_install(root, c)?;
            (p, v, sha, Origin::Store)
        }
    };
    let contents = inspect(&path)?;
    let e = CatalogEntry {
        name: c.name.clone(),
        marketplace: c.marketplace.clone(),
        version: if version.is_empty() {
            contents.version.clone()
        } else {
            version
        },
        path,
        git_sha: sha,
        level: a.level,
        first_account: a.id.to_string(),
        origin,
        added_at: ccc2_board::now_ms(),
        mcp: contents.mcp,
    };
    // 取得の間にほかのアカウントが載せていれば、そちらを使う（レベルを上書きしない）
    let mut cat = Catalog::load(root)?;
    let e = cat.plugins.entry(e.key()).or_insert(e).clone();
    cat.save(root)?;
    Ok(e)
}

/// 承認された依頼を行う。済んだら結果の文。
pub fn apply(a: &Account, r: &PluginRequest) -> Result<String, String> {
    let root = a.root()?;
    let mut sel = Selection::load(&a.paths.dir)?;
    let text = match r.op {
        PluginOp::Install => {
            let cat = Catalog::load(&root)?;
            let cands = source::candidates(&root, &a.paths.dir, &cat);
            let c = source::resolve(&cands, &r.plugin)?;
            let e = register(&root, a, &c)?;
            if !a.level.can_read(e.level) {
                return Err(format!(
                    "plugin のレベル {} がこのアカウントのレベル {} より高いので入れられません",
                    e.level.label(),
                    a.level.label()
                ));
            }
            let to = Target::parse(&r.target).unwrap_or_default();
            // 新しく入れるときの読み込み方の既定: skill だけなら呼んだときだけ、ほかは常に読み込む（設計 5.2）
            let fresh = sel.get(&e.key()).is_none();
            sel.upsert(&e.key(), to);
            let load = if fresh {
                let l = ccc2_board::plugins::default_load(&e.path);
                sel.set_load(&e.key(), l);
                l
            } else {
                sel.get(&e.key()).map(|u| u.load).unwrap_or_default()
            };
            sel.save(&a.paths.dir)?;
            format!(
                "{}（バージョン {}・レベル {}・読み込み方 {}）を {} に出します。",
                e.key(),
                e.version,
                e.level.label(),
                load.label(),
                to.label()
            )
        }
        PluginOp::Update => {
            let plan = r
                .update_plan()
                .ok_or("更新の中身を読めません（もう一度確かめてください）")?;
            let cat = Catalog::load(&root)?;
            let cur = cat
                .plugins
                .get(&r.plugin)
                .ok_or_else(|| format!("{} は登録一覧にありません", r.plugin))?;
            if !a.level.can_read(cur.level) {
                return Err(format!(
                    "plugin のレベル {} がこのアカウントのレベル {} より高いので上げられません",
                    cur.level.label(),
                    a.level.label()
                ));
            }
            let e = update::apply_update(&root, a.id, &r.plugin, &plan)?;
            format!(
                "{} をバージョン {} → {} に上げました（レベル {} のまま。古い本体は残します）。",
                e.key(),
                if plan.old_version.is_empty() {
                    "不明"
                } else {
                    &plan.old_version
                },
                e.version,
                e.level.label()
            )
        }
        PluginOp::Remove => {
            if !sel.remove(&r.plugin) {
                return Err(format!("{} は使っていません", r.plugin));
            }
            sel.save(&a.paths.dir)?;
            format!("{} を外しました。", r.plugin)
        }
    };
    // 束をすぐ作り直す（次に起動するエージェントから効く。起動のときにも作り直す）
    bundle::rebuild(&root, &a.paths.dir, a.level, a.gateway.then_some(a.id))
        .map_err(|e| format!("{text}ただし束を作れません: {e}"))?;
    Ok(text)
}

/// `/plugin` で claude 自身に入れていた plugin を ccc2 の管理に移す（人間が画面で選んだもの。docs/ccc2-plugins.md）。
/// 1 つずつ台帳に載せて（このアカウントの claude の本体を写す。ネットワークを使わない）選びに足し、
/// 移せたものを profile の settings.json の `enabledPlugins` から外し、束を作り直す。結果の文（移せなかったものと理由・案内）を返す。
pub fn migrate(a: &Account, keys: &[String], to: Target) -> Result<String, String> {
    use ccc2_board::plugins::migrate as mg;
    let root = a.root()?;
    let all = mg::candidates(&root, &a.paths.dir, a.level);
    let mut sel = Selection::load(&a.paths.dir)?;
    let mut moved: Vec<mg::Candidate> = vec![];
    let mut failed: Vec<String> = vec![];
    for key in keys {
        let Some(c) = all.iter().find(|c| c.key == *key) else {
            failed.push(format!("{key}: claude の /plugin で有効になっていません"));
            continue;
        };
        if let Some(why) = &c.blocked {
            failed.push(format!("{key}: {why}"));
            continue;
        }
        let r = (|| {
            let cat = Catalog::load(&root)?;
            let cands = source::candidates(&root, &a.paths.dir, &cat);
            let found = source::resolve(&cands, key)?;
            let e = register(&root, a, &found)?;
            if !a.level.can_read(e.level) {
                return Err(format!(
                    "plugin のレベル {} がこのアカウントのレベル {} より高いので移せません",
                    e.level.label(),
                    a.level.label()
                ));
            }
            // 写しの CLAUDE_PLUGIN_DATA は <plugin>-inline になる（設計 10 章 5）。/plugin のときのデータがあれば写す
            let data = a.paths.claude_dir().join("plugins").join("data");
            let old = data.join(format!("{}-{}", c.name, c.marketplace));
            let new = data.join(format!("{}-inline", c.name));
            if old.is_dir() && !new.exists() {
                copy_tree(&old, &new).map_err(|e| format!("plugin のデータを写せません: {e}"))?;
            }
            Ok(e)
        })();
        match r {
            Ok(e) => {
                if sel.get(&e.key()).is_none() {
                    sel.upsert(&e.key(), to);
                }
                moved.push(c.clone());
            }
            Err(e) => failed.push(format!("{key}: {e}")),
        }
    }
    if !moved.is_empty() {
        sel.save(&a.paths.dir)?;
        let keys: Vec<String> = moved.iter().map(|c| c.key.clone()).collect();
        mg::disable_in_profile(&a.paths.dir, &keys)?;
        bundle::rebuild(&root, &a.paths.dir, a.level, a.gateway.then_some(a.id))?;
    }
    let mut text = String::new();
    if !moved.is_empty() {
        text.push_str(&format!(
            "ccc2 の管理に移しました: {}（claude の /plugin の有効から外しました）。\n",
            moved
                .iter()
                .map(|c| c.key.as_str())
                .collect::<Vec<_>>()
                .join("・")
        ));
        text.push_str(&mg::after_note(&moved, a.id, a.gateway));
    }
    if !failed.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("移せなかったもの: {}", failed.join(" / ")));
    }
    if moved.is_empty() {
        return Err(if text.is_empty() {
            "移すものがありません".into()
        } else {
            text
        });
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::Board;
    use ccc2_board::plugins::request::NewPluginRequest;
    use serde_json::json;

    fn fake_plugin(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
        std::fs::write(
            dir.join(".claude-plugin/plugin.json"),
            json!({"name": name, "version": "0.6.0"}).to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("skills/wiki")).unwrap();
        std::fs::write(dir.join("skills/wiki/SKILL.md"), "x").unwrap();
    }

    #[test]
    fn importing_from_the_account_copies_once_and_sets_the_level() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let paths = Paths {
            dir: root.join("accounts/work"),
        };
        let inst = paths
            .dir
            .join("claude/plugins/cache/acme-market/acme-bridge/0.6.0");
        fake_plugin(&inst, "acme-bridge");
        std::fs::write(
            paths.dir.join("claude/plugins/installed_plugins.json"),
            json!({"version": 2, "plugins": {"acme-bridge@acme-market": [
                {"installPath": inst, "version": "0.6.0", "gitCommitSha": "abc"}]}})
            .to_string(),
        )
        .unwrap();
        let b = Board::open_in_memory().unwrap();
        let r = b
            .add_plugin_request(&NewPluginRequest {
                op: Some(PluginOp::Install),
                plugin: "acme-bridge@acme-market".into(),
                target: "main".into(),
                ..Default::default()
            })
            .unwrap();
        let a = Account {
            id: "work",
            paths: &paths,
            level: Level::A,
            gateway: false,
        };
        let text = apply(&a, &r).unwrap();
        assert!(text.contains("レベル A"), "{text}");
        let cat = Catalog::load(root).unwrap();
        let e = &cat.plugins["acme-bridge@acme-market"];
        assert_eq!(e.level, Level::A, "初めの値は入れたアカウントのレベル");
        assert_eq!(e.first_account, "work");
        assert_eq!(e.git_sha.as_deref(), Some("abc"));
        assert!(e.path.starts_with(imported_dir(root)));
        assert!(e.path.join("skills/wiki/SKILL.md").is_file());
        let sel = Selection::load(&paths.dir).unwrap();
        assert_eq!(sel.plugins[0].to, Target::Main);
        // skill だけの plugin は、新しく入れると「呼んだときだけ」になる
        assert_eq!(sel.plugins[0].load, ccc2_board::plugins::Load::OnDemand);
        assert!(text.contains("読み込み方 呼んだときだけ"), "{text}");

        // 下のレベルのアカウントは、台帳の A の plugin を入れられない
        let low_paths = Paths {
            dir: root.join("accounts/home"),
        };
        let low = Account {
            id: "home",
            paths: &low_paths,
            level: Level::B,
            gateway: false,
        };
        let err = apply(&low, &r).unwrap_err();
        assert!(err.contains("レベル A"), "{err}");
        assert!(Selection::load(&low_paths.dir).unwrap().plugins.is_empty());

        // 外す
        let rm = PluginRequest {
            op: PluginOp::Remove,
            ..r
        };
        assert!(apply(&a, &rm).unwrap().contains("外しました"));
        assert!(Selection::load(&paths.dir).unwrap().plugins.is_empty());
        assert!(apply(&a, &rm).is_err());
        // 本体と台帳は残す
        assert!(
            Catalog::load(root)
                .unwrap()
                .plugins
                .contains_key("acme-bridge@acme-market")
        );
    }

    /// /plugin で入れた plugin を移す: 台帳・選びに入り、enabledPlugins から外れ、束に入る（gateway 向け）。データも写す
    #[test]
    fn plugins_installed_with_slash_plugin_are_migrated() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let paths = Paths {
            dir: root.join("accounts/work"),
        };
        let inst = paths
            .dir
            .join("claude/plugins/cache/acme-market/acme-bridge/0.6.0");
        fake_plugin(&inst, "acme-bridge");
        std::fs::write(
            inst.join(".mcp.json"),
            json!({"mcpServers": {"wiki": {"type": "http", "url": "https://wiki.example.invalid/mcp"},
                "local": {"command": "acme-local"}}})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            paths.dir.join("claude/plugins/installed_plugins.json"),
            json!({"version": 2, "plugins": {"acme-bridge@acme-market": [
                {"installPath": inst, "version": "0.6.0"}]}})
            .to_string(),
        )
        .unwrap();
        let data = paths
            .dir
            .join("claude/plugins/data/acme-bridge-acme-market");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("state.txt"), "kept").unwrap();
        std::fs::create_dir_all(paths.dir.join("profile")).unwrap();
        std::fs::write(
            paths.dir.join("profile/settings.json"),
            json!({"model": "opus", "enabledPlugins": {"acme-bridge@acme-market": true}})
                .to_string(),
        )
        .unwrap();
        let a = Account {
            id: "work",
            paths: &paths,
            level: Level::A,
            gateway: true,
        };
        let text = migrate(
            &a,
            &[
                "acme-bridge@acme-market".into(),
                "acme-x@acme-market".into(),
            ],
            Target::Both,
        )
        .unwrap();
        assert!(
            text.contains("移しました: acme-bridge@acme-market"),
            "{text}"
        );
        assert!(
            text.contains("同意し直しが要ります") && text.contains("acme-bridge/wiki"),
            "{text}"
        );
        assert!(
            !text.contains("acme-bridge/local"),
            "stdio は同意が要らない: {text}"
        );
        assert!(
            text.contains("移せなかったもの: acme-x@acme-market"),
            "{text}"
        );
        let cat = Catalog::load(root).unwrap();
        assert!(
            cat.plugins["acme-bridge@acme-market"]
                .path
                .starts_with(imported_dir(root))
        );
        assert_eq!(
            Selection::load(&paths.dir).unwrap().plugins[0].to,
            Target::Both
        );
        let s: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(paths.dir.join("profile/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s["model"], "opus");
        assert!(
            s["enabledPlugins"].get("acme-bridge@acme-market").is_none(),
            "重複を残さない"
        );
        assert_eq!(
            std::fs::read_to_string(
                paths
                    .dir
                    .join("claude/plugins/data/acme-bridge-inline/state.txt")
            )
            .unwrap(),
            "kept"
        );
        // 束に入り、同梱の MCP は gateway を指す
        let b = bundle::build(
            root,
            &paths.dir,
            Level::A,
            ccc2_board::plugins::Agent::Main,
            Some("work"),
        )
        .unwrap();
        assert!(b.skipped.is_empty(), "{:?}", b.skipped);
        let mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(b.plugins[0].join(".mcp.json")).unwrap())
                .unwrap();
        assert!(
            mcp["mcpServers"]["local"]["url"]
                .as_str()
                .unwrap()
                .contains("/s/local")
        );
        // もう候補に無い（2 回目は移すものが無い）
        assert!(migrate(&a, &["acme-bridge@acme-market".into()], Target::Both).is_err());
    }

    /// 更新: 承認すると登録一覧の本体・バージョン・sha が替わり、新しい世代の写しができる。レベル・古い本体・古い世代は残る。
    /// 確認の後に中身が変わったら入れない
    #[test]
    fn approved_update_replaces_the_body_and_keeps_level_and_old_generation() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let paths = Paths {
            dir: root.join("accounts/work"),
        };
        // 登録一覧に 0.6.0（レベル S）
        let old = root.join("plugins/store/plugins/cache/acme-market/acme-bridge/0.6.0");
        fake_plugin(&old, "acme-bridge");
        let mut cat = Catalog::default();
        cat.plugins.insert(
            "acme-bridge@acme-market".into(),
            CatalogEntry {
                name: "acme-bridge".into(),
                marketplace: "acme-market".into(),
                version: "0.6.0".into(),
                path: old.clone(),
                git_sha: Some("1".repeat(40)),
                level: Level::S,
                first_account: "home".into(),
                origin: Origin::Store,
                added_at: 7,
                mcp: vec![],
            },
        );
        cat.save(root).unwrap();
        let mut sel = Selection::default();
        sel.upsert("acme-bridge@acme-market", Target::Both);
        sel.save(&paths.dir).unwrap();
        let a = Account {
            id: "work",
            paths: &paths,
            level: Level::S,
            gateway: false,
        };
        let before = bundle::build(
            root,
            &paths.dir,
            Level::S,
            ccc2_board::plugins::Agent::Main,
            None,
        )
        .unwrap()
        .dir
        .unwrap();
        // 手元の marketplace（git の作業ディレクトリ）に 0.7.0
        let mkt = root.join("src-market");
        let body = mkt.join("plugins/acme-bridge");
        fake_plugin(&body, "acme-bridge");
        std::fs::write(
            body.join(".claude-plugin/plugin.json"),
            json!({"name": "acme-bridge", "version": "0.7.0"}).to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(mkt.join(".git/refs/heads")).unwrap();
        std::fs::write(mkt.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            mkt.join(".git/refs/heads/main"),
            format!("{}\n", "2".repeat(40)),
        )
        .unwrap();
        std::fs::create_dir_all(mkt.join(".claude-plugin")).unwrap();
        std::fs::write(
            mkt.join(".claude-plugin/marketplace.json"),
            json!({"plugins": [{"name": "acme-bridge", "source": "./plugins/acme-bridge"}]})
                .to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("plugins/store/plugins")).unwrap();
        std::fs::write(
            root.join("plugins/store/plugins/known_marketplaces.json"),
            json!({"acme-market": {"installLocation": mkt}}).to_string(),
        )
        .unwrap();
        let b = Board::open_in_memory().unwrap();
        let ask =
            |reason: &str| match update::prepare(root, &paths.dir, Level::S, "acme-bridge", reason)
                .unwrap()
            {
                update::Prepared::Request(n) => b.add_plugin_request(&n).unwrap(),
                update::Prepared::None(why) => panic!("{why}"),
            };
        // 確認の後に中身が変わったら入れない
        let r = ask("試す");
        std::fs::write(body.join("skills/wiki/SKILL.md"), "changed").unwrap();
        let err = apply(&a, &r).unwrap_err();
        assert!(err.contains("中身が変わりました"), "{err}");
        assert_eq!(
            Catalog::load(root).unwrap().plugins["acme-bridge@acme-market"].version,
            "0.6.0"
        );
        b.withdraw_plugin_request(r.id).unwrap();

        let r = ask("新しい skill を使う");
        assert_eq!(r.title(), "acme-bridge@acme-market を更新（0.6.0 → 0.7.0）");
        let text = apply(&a, &r).unwrap();
        assert!(
            text.contains("0.6.0 → 0.7.0") && text.contains("レベル S"),
            "{text}"
        );
        let e = &Catalog::load(root).unwrap().plugins["acme-bridge@acme-market"];
        assert_eq!(e.version, "0.7.0");
        assert_eq!(e.git_sha.as_deref(), Some("2".repeat(40).as_str()));
        assert_eq!(
            e.path,
            imported_dir(root).join("acme-market/acme-bridge/0.7.0")
        );
        assert_eq!(e.level, Level::S, "レベルは受け継ぐ");
        assert_eq!((e.first_account.as_str(), e.added_at), ("home", 7));
        assert_eq!(
            std::fs::read_to_string(e.path.join("skills/wiki/SKILL.md")).unwrap(),
            "changed"
        );
        assert!(!e.path.join(".git").exists());
        // 新しい世代ができ、古い本体と古い世代は残る
        let after = bundle::build(
            root,
            &paths.dir,
            Level::S,
            ccc2_board::plugins::Agent::Main,
            None,
        )
        .unwrap()
        .dir
        .unwrap();
        assert_ne!(before, after);
        assert!(before.is_dir() && old.is_dir());
        assert!(
            std::fs::read_link(before.join("acme-market/acme-bridge/0.6.0/skills"))
                .unwrap()
                .starts_with(&old),
            "古い世代は古い本体を指したまま"
        );
        // 2 回目は新しいものが無い
        match update::prepare(root, &paths.dir, Level::S, "acme-bridge", "もう一度").unwrap() {
            update::Prepared::None(why) => assert!(why.contains("0.7.0"), "{why}"),
            update::Prepared::Request(_) => panic!("新しいものは無いはず"),
        }
    }

    #[test]
    fn store_commands_use_the_store_config_dir() {
        let root = Path::new("/x/.ccc2");
        let c = store_install_command(root, "acme-bridge@acme-market");
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.ends_with(&[
            "plugin".into(),
            "install".into(),
            "acme-bridge@acme-market".into(),
            "--scope".into(),
            "user".into()
        ]));
        let env: Vec<_> = c.get_envs().collect();
        assert_eq!(
            env,
            vec![(
                std::ffi::OsStr::new("CLAUDE_CONFIG_DIR"),
                Some(std::ffi::OsStr::new("/x/.ccc2/plugins/store"))
            )]
        );
        let m = store_marketplace_add_command(root, "example/market");
        assert!(m.get_args().any(|a| a == "marketplace"));
    }
}
