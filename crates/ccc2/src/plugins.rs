//! plugin を入れる・外す（人間が画面で承認した後に ccc2 が行う。docs/ccc2-plugins.md）。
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
    std::fs::create_dir_all(to)?;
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
    std::fs::create_dir_all(store_dir(root)).map_err(|e| e.to_string())?;
    run(store_install_command(root, &c.key()))?;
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
            sel.upsert(&e.key(), to);
            sel.save(&a.paths.dir)?;
            format!(
                "{}（バージョン {}・レベル {}）を {} に出します。",
                e.key(),
                e.version,
                e.level.label(),
                to.label()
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
