//! claude の設定の管理（specs/ccc2/accounts.md 4 章）。
//!
//! - 正は `accounts/<ID>/profile/`。エージェントを起動する前に `accounts/<ID>/claude/`（CLAUDE_CONFIG_DIR）へ配る
//! - `settings.json` は ccc2 が手を加えて書く（statusLine を ccc2 に向ける、設定への Edit / Write を禁じる）
//! - 前回配った内容（`managed.json` に記録）から変わっていたら「書き換えられた」とみなし、
//!   書き換えられた内容を `logs/tampered/` に残してから正に戻す
//! - `.claude.json` は初回の案内を済んだことにし、作業ディレクトリを信頼済みにする

use crate::config::Paths;
use ccc2_board::{CommonRules, memory};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// profile から配るファイルとディレクトリ（settings.json は別に作る）。
const FILES: &[&str] = &["CLAUDE.md"];
const DIRS: &[&str] = &["rules", "skills", "agents", "commands", "output-styles"];

/// settings.json の env に書いてはいけない値（secret で渡す）。
pub const FORBIDDEN_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "GITHUB_TOKEN",
    "GH_TOKEN",
];

/// 配った結果。
#[derive(Debug, Default)]
pub struct Synced {
    /// 書き換えられていたので戻したもの（claude/ からの相対パス）
    pub restored: Vec<String>,
    /// 書き換えられた内容を残した場所
    pub saved_to: Option<PathBuf>,
}

fn manifest_path(paths: &Paths) -> PathBuf {
    paths.dir.join("managed.json")
}

fn hash(b: &[u8]) -> String {
    format!("{:016x}", crate::config::fnv(b))
}

/// claude/ にあるべき設定の中身（相対パス → 内容）。
/// 権限ルールを組むのに使う、ccc2 全体の情報（保存場所の根と、アカウントとそのレベル）。
pub struct Peers {
    pub root: PathBuf,
    pub accounts: Vec<(String, crate::config::Level)>,
}

impl Peers {
    /// 今の設定から作る。レベルは起動時に固定したもの（固定前なら設定の値）。
    /// 設定を読めないときは Err（他のアカウントを守る規則を落としたまま配らないため）。
    pub fn current() -> Result<Peers, String> {
        let c = crate::config::Config::load()?;
        Ok(Peers {
            root: crate::config::root(),
            accounts: c
                .accounts
                .into_iter()
                .map(|a| {
                    let l = crate::levels::level_of(&a.id).unwrap_or(a.level);
                    (a.id, l)
                })
                .collect(),
        })
    }
}

fn expected(paths: &Paths, exe: &str, peers: &Peers) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let profile = paths.profile();
    let mut out = BTreeMap::new();
    out.insert(
        "settings.json".to_string(),
        settings_json(paths, exe, peers)?,
    );
    for f in FILES {
        if let Ok(b) = std::fs::read(profile.join(f)) {
            out.insert(f.to_string(), b);
        }
    }
    for d in DIRS {
        collect(&profile, &profile.join(d), &mut out);
    }
    // 渡す先「すべて」の決まりごと（profile の rules/ に同じ名前があっても、こちらを使う）
    if let Some(body) = all_rules(paths) {
        out.insert(memory::ALL_RULES_FILE.to_string(), body.into_bytes());
    }
    Ok(out)
}

/// profile の CLAUDE.md・rules/ を決まりごとへ移すときの候補 1 つ（docs/ccc2-profile-skills-design.md 3.4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCandidate {
    /// 元のファイル（profile からの相対パス）
    pub source: String,
    /// 見出し（無ければ空）
    pub title: String,
    /// 決まりごとにする本文（見出しの行を含む）
    pub text: String,
}

/// profile の CLAUDE.md と rules/*.md（ccc2 が書き出すものを除く）を、見出し（`#`・`##`）ごとに区切って候補にする。
/// 1 件が決まりごとの上限の文字数を超えるときは、そのまま出す（人間が直してから足す）。
pub fn import_candidates(profile: &Path) -> Vec<ImportCandidate> {
    let mut files: Vec<String> = vec![];
    if profile.join("CLAUDE.md").is_file() {
        files.push("CLAUDE.md".into());
    }
    let mut rules = BTreeMap::new();
    collect(profile, &profile.join("rules"), &mut rules);
    files.extend(
        rules
            .into_keys()
            .filter(|k| k.ends_with(".md") && k != memory::ALL_RULES_FILE),
    );
    let mut out = vec![];
    for f in files {
        let Ok(body) = std::fs::read_to_string(profile.join(&f)) else {
            continue;
        };
        let mut cur: Option<(String, String)> = None;
        let push = |c: Option<(String, String)>, out: &mut Vec<ImportCandidate>| {
            if let Some((title, text)) = c
                && !text.trim().is_empty()
            {
                out.push(ImportCandidate {
                    source: f.clone(),
                    title,
                    text: text.trim().to_string(),
                });
            }
        };
        for line in body.lines() {
            let h = line.trim_start();
            let heading = (h.starts_with("# ") || h.starts_with("## "))
                .then(|| h.trim_start_matches('#').trim().to_string());
            if let Some(title) = heading {
                push(cur.take(), &mut out);
                cur = Some((title, format!("{line}\n")));
            } else {
                let c = cur.get_or_insert_with(|| (String::new(), String::new()));
                c.1.push_str(line);
                c.1.push('\n');
            }
        }
        push(cur.take(), &mut out);
    }
    out
}

/// 移し終えた profile のファイルを外す（`logs/profile-moved-<時刻>/` へ移す。消さない）。移した先を返す。
pub fn retire_profile_file(paths: &Paths, rel: &str) -> Result<PathBuf, String> {
    if rel.contains("..") {
        return Err(format!("{rel} は profile の中のファイルではありません"));
    }
    let src = paths.profile().join(rel);
    let dst = paths
        .logs()
        .join(format!("profile-moved-{}", ccc2_board::now_ms()))
        .join(rel);
    if let Some(d) = dst.parent() {
        ccc2_perm::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
    Ok(dst)
}

/// 渡す先「すべて」の決まりごと（共通の c<n> と、このアカウントの a<n>）を書き出す中身（docs/ccc2-profile-skills-design.md 3.2）。
/// 共通の決まりごとは ccc2 の保存場所の根（`accounts/<ID>` の 2 つ上）の rules.db に、アカウントのものは board.db にある。
fn all_rules(paths: &Paths) -> Option<String> {
    let common = paths
        .dir
        .parent()
        .and_then(Path::parent)
        .and_then(|root| CommonRules::read(&memory::common_rules_path(root)).ok())
        .unwrap_or_default();
    let mine = if paths.board_db().exists() {
        ccc2_board::Board::open(&paths.board_db())
            .and_then(|b| b.list_rules())
            .unwrap_or_default()
    } else {
        vec![]
    };
    memory::all_rules_file(&common, &mine)
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(root, &p, out);
        } else if let (Ok(rel), Ok(b)) = (p.strip_prefix(root), std::fs::read(&p)) {
            out.insert(rel.to_string_lossy().into_owned(), b);
        }
    }
}

/// profile/settings.json に ccc2 の手を加えたもの。
pub fn settings_json(paths: &Paths, exe: &str, peers: &Peers) -> Result<Vec<u8>, String> {
    let src = paths.profile().join("settings.json");
    let mut v: Value = match std::fs::read_to_string(&src) {
        Ok(s) => {
            serde_json::from_str(&s).map_err(|e| format!("{} を読めません: {e}", src.display()))?
        }
        Err(_) => json!({}),
    };
    let Some(obj) = v.as_object_mut() else {
        return Err(format!(
            "{} が JSON のオブジェクトではありません",
            src.display()
        ));
    };
    if let Some(env) = obj.get("env").and_then(Value::as_object) {
        let bad: Vec<&str> = env
            .keys()
            .filter(|k| FORBIDDEN_ENV.contains(&k.as_str()))
            .map(String::as_str)
            .collect();
        if !bad.is_empty() {
            return Err(format!(
                "{} の env に {} があります。認証に関わる値は settings.json に書かず、ccc2 の secret で渡してください",
                src.display(),
                bad.join(", ")
            ));
        }
    }
    // profile の skill の一覧への出し方（設定画面で選んだもの。skills.rs）
    crate::skills::apply_overrides(&paths.profile(), obj);
    // 状態は statusLine の仕組みで ccc2 が受け取る（画面には何も出さない）
    obj.insert(
        "statusLine".into(),
        json!({"type": "command", "command": format!("'{exe}' statusline"), "padding": 0}),
    );
    // 設定への書き込みを禁じる（うっかりを防ぐ。すり抜けたものは照合で戻す）
    let deny = obj_entry(obj, "permissions")
        .entry("deny")
        .or_insert_with(|| Value::Array(vec![]));
    if !deny.is_array() {
        *deny = Value::Array(vec![]);
    }
    let deny = deny.as_array_mut().unwrap();
    for rule in protect_rules(paths, peers) {
        let r = Value::String(rule);
        if !deny.contains(&r) {
            deny.push(r);
        }
    }
    // 呼んだときだけの plugin の本体を読む許可（「/skill:名前」で SKILL.md と scripts を読む。設計 4.4）
    let reads = read_rules(paths, peers);
    if !reads.is_empty() {
        let allow = obj_entry(obj, "permissions")
            .entry("allow")
            .or_insert_with(|| Value::Array(vec![]));
        if !allow.is_array() {
            *allow = Value::Array(vec![]);
        }
        let allow = allow.as_array_mut().unwrap();
        for rule in reads {
            let r = Value::String(rule);
            if !allow.contains(&r) {
                allow.push(r);
            }
        }
    }
    let mut b = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    b.push(b'\n');
    Ok(b)
}

/// このアカウントで「呼んだときだけ」（on-demand）の plugin の本体を読む許可（絶対パスは `//` で始める）。
/// レベルが分からなければ足さない（上のレベルの plugin を読ませないため）。書き込みは protect_rules のまま禁じる。
fn read_rules(paths: &Paths, peers: &Peers) -> Vec<String> {
    let me = paths
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let Some(level) = peers
        .accounts
        .iter()
        .find(|(id, _)| *id == me)
        .map(|(_, l)| *l)
    else {
        return vec![];
    };
    ccc2_board::plugins::on_demand_plugin_dirs(&peers.root, &paths.dir, level)
        .unwrap_or_default()
        .into_iter()
        .map(|d| format!("Read(/{}/**)", d.display()))
        .collect()
}

/// 設定を守る権限ルール（絶対パスは `//` で始める）。
/// - このアカウントの claude の設定（profile と claude/ の設定ファイル）を書かない
/// - アカウントのレベル（config.json・levels.json）と連携の台帳（exchange.db）を書かない
/// - ほかのアカウントの保存場所を書かない。上のレベル（読めない相手）のものは読みもしない
fn protect_rules(paths: &Paths, peers: &Peers) -> Vec<String> {
    let mut targets = vec![
        format!("{}/**", paths.profile().display()),
        format!("{}/settings.json", paths.claude_dir().display()),
        format!("{}/.claude.json", paths.claude_dir().display()),
    ];
    for f in FILES {
        targets.push(format!("{}/{f}", paths.claude_dir().display()));
    }
    for d in DIRS {
        targets.push(format!("{}/{d}/**", paths.claude_dir().display()));
    }
    let root = peers.root.display();
    targets.push(format!("{root}/config.json"));
    targets.push(format!("{root}/levels.json"));
    targets.push(format!("{root}/exchange.db*"));
    // plugin の台帳・本体・束（人間の確認を通さずに plugin を足せないように。docs/ccc2-plugins.md）
    targets.push(format!("{root}/plugins/**"));
    targets.push(format!("{}/plugins/**", paths.dir.display()));
    // MCP の gateway の状態・鍵・制御の socket（docs/ccc2-mcp-gateway.md）
    targets.push(format!("{}/gw/**", paths.dir.display()));
    let me = paths
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let my_level = peers
        .accounts
        .iter()
        .find(|(id, _)| *id == me)
        .map(|(_, l)| *l);
    let mut no_read = vec![];
    for (id, level) in peers.accounts.iter().filter(|(id, _)| *id != me) {
        let dir = peers
            .root
            .join("accounts")
            .join(crate::config::sanitize(id));
        targets.push(format!("{}/**", dir.display()));
        // 自分のレベルが分からなければ、どの相手も読めないものとして扱う
        if !my_level.is_some_and(|m| m.can_read(*level)) {
            no_read.push(format!("{}/**", dir.display()));
        }
    }
    let mut rules = vec![];
    for t in targets {
        let t = format!("/{t}"); // 絶対パス → `//…`
        rules.push(format!("Edit({t})"));
        rules.push(format!("Write({t})"));
    }
    for t in no_read {
        rules.push(format!("Read(/{t})"));
    }
    rules
}

/// claude/ を作り、profile を配る。書き換えられていたものは残してから戻す。
pub fn sync(paths: &Paths, exe: &str) -> Result<Synced, String> {
    sync_with(paths, exe, &Peers::current()?)
}

fn sync_with(paths: &Paths, exe: &str, peers: &Peers) -> Result<Synced, String> {
    let claude = paths.claude_dir();
    create_private_dir(&claude).map_err(|e| format!("{}: {e}", claude.display()))?;
    let want = expected(paths, exe, peers)?;
    let last: BTreeMap<String, String> = std::fs::read_to_string(manifest_path(paths))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut synced = Synced::default();
    let stamp = ccc2_board::now_ms();
    let save_dir = paths.logs().join(format!("tampered-{stamp}"));
    // 書き換えられた内容を残す。残せなければ、上書きして消してしまわないよう、ここで止める
    let keep = |rel: &str, body: &[u8], synced: &mut Synced| -> Result<(), String> {
        let dst = save_dir.join(rel);
        let saved = match dst.parent() {
            Some(d) => ccc2_perm::create_dir_all(d),
            None => Ok(()),
        }
        .and_then(|_| ccc2_perm::write(&dst, body));
        if let Err(e) = saved {
            return Err(format!(
                "書き換えられた {rel} を {} に残せませんでした（戻さずに止めました）: {e}",
                dst.display()
            ));
        }
        synced.restored.push(rel.to_string());
        synced.saved_to = Some(save_dir.clone());
        Ok(())
    };
    // あるべきファイル
    for (rel, body) in &want {
        let path = claude.join(rel);
        let now = std::fs::read(&path).ok();
        if now.as_deref() == Some(body.as_slice()) {
            continue;
        }
        // 前回配った内容から変わっていれば、誰かが書き換えた
        if let (Some(now), Some(h)) = (&now, last.get(rel))
            && hash(now) != *h
        {
            keep(rel, now, &mut synced)?;
        }
        if let Some(d) = path.parent() {
            ccc2_perm::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        write_atomic(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    // 配っていないのに増えたファイル（配るディレクトリの中）と、profile から消えたもの
    let mut extra = vec![];
    for d in DIRS {
        let mut found = BTreeMap::new();
        collect(&claude, &claude.join(d), &mut found);
        for (rel, body) in found {
            if !want.contains_key(&rel) {
                if !last.contains_key(&rel) || last.get(&rel) != Some(&hash(&body)) {
                    keep(&rel, &body, &mut synced)?;
                }
                extra.push(rel);
            }
        }
    }
    for f in FILES {
        if !want.contains_key(*f) && claude.join(f).exists() {
            extra.push(f.to_string());
        }
    }
    for rel in extra {
        let _ = std::fs::remove_file(claude.join(&rel));
    }
    let manifest: BTreeMap<String, String> =
        want.iter().map(|(k, v)| (k.clone(), hash(v))).collect();
    let _ = write_atomic(
        &manifest_path(paths),
        &serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    );
    Ok(synced)
}

/// `.claude.json` を整える: 初回の案内は済んだことにし、`dirs` を信頼済みにする。
///
/// claude は動いている間もこのファイルを書き換える。claude と同じロック（`.claude.json.lock` の
/// ディレクトリ。proper-lockfile の形）を取ってから読み直して書き、claude の書き込みを消さないようにする。
/// 直すことが無ければロックを取らず、書かない。
pub fn prepare_claude_json(paths: &Paths, dirs: &[&str]) -> Result<(), String> {
    let path = paths.claude_dir().join(".claude.json");
    if claude_json_patch(&path, dirs).is_none() {
        return Ok(());
    }
    let _lock = ConfigLock::acquire(&path)?;
    let Some(v) = claude_json_patch(&path, dirs) else {
        return Ok(());
    };
    let mut b = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    b.push(b'\n');
    write_atomic(&path, &b).map_err(|e| format!("{}: {e}", path.display()))
}

/// 今の `.claude.json` に、初回の案内を済んだことにした印と `dirs` の信頼を足したもの。変わらなければ None。
fn claude_json_patch(path: &Path, dirs: &[&str]) -> Option<Value> {
    let mut v: Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    let before = v.clone();
    let obj = v.as_object_mut().unwrap();
    obj.insert("hasCompletedOnboarding".into(), Value::Bool(true));
    let projects = obj_entry(obj, "projects");
    for d in dirs {
        let p = obj_entry(projects, d);
        p.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
        p.insert("hasCompletedProjectOnboarding".into(), Value::Bool(true));
    }
    (v != before).then_some(v)
}

/// claude（proper-lockfile）と同じ形のロック: `<ファイル>.lock` のディレクトリを作れた者が持つ。
/// claude は持っている間ロックの時刻を更新するので、古いまま（STALE より前）のロックは持ち主が
/// いなくなったものとみなして消す。
struct ConfigLock(PathBuf);

impl ConfigLock {
    const STALE: std::time::Duration = std::time::Duration::from_secs(10);
    const WAIT: std::time::Duration = std::time::Duration::from_secs(15);

    fn acquire(file: &Path) -> Result<ConfigLock, String> {
        let mut lock = file.as_os_str().to_owned();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        let start = std::time::Instant::now();
        loop {
            match std::fs::create_dir(&lock) {
                Ok(()) => return Ok(ConfigLock(lock)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&lock)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > Self::STALE);
                    if stale {
                        let _ = std::fs::remove_dir(&lock);
                        continue;
                    }
                }
                Err(e) => return Err(format!("{}: {e}", lock.display())),
            }
            if start.elapsed() > Self::WAIT {
                return Err(format!(
                    "{} のロックを取れません（claude が書き込み中のまま）",
                    file.display()
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// profile/mcp.json（ユーザー単位の MCP サーバー）があれば、その場所。
pub fn mcp_config(paths: &Paths) -> Option<PathBuf> {
    let p = paths.profile().join("mcp.json");
    p.is_file().then_some(p)
}

/// `map` の `key` の値を、JSON のオブジェクトとして返す（無い・オブジェクトでないときは空のオブジェクトにする）。
fn obj_entry<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let v = map.entry(key).or_insert_with(|| Value::Object(Map::new()));
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().unwrap()
}

fn create_private_dir(p: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !p.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(p)?;
        }
        // 認証情報（Linux では .credentials.json）を置くので本人だけにする
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(p)
}

fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!(
        "{}ccc2tmp",
        path.extension()
            .map(|e| format!("{}.", e.to_string_lossy()))
            .unwrap_or_default()
    ));
    // 新しく作るものは 0600。元のファイルがあれば本人の分の権限（実行など）を引き継ぎ、group・other の分は外す
    ccc2_perm::write(&tmp, body)?;
    if let Ok(m) = std::fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        let mode = m.permissions().mode() & 0o700;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode | 0o600))?;
    }
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一時的なアカウントの保存場所（TempDir を持っている間だけある）。
    fn tmp_paths() -> (tempfile::TempDir, Paths) {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("acct");
        std::fs::create_dir_all(dir.join("profile/rules")).unwrap();
        (t, Paths { dir })
    }

    /// ほかのアカウントの無い ccc2（テストで手元の設定を読まないため）。
    fn no_peers() -> Peers {
        Peers {
            root: PathBuf::from("/nonexistent/ccc2-root"),
            accounts: vec![],
        }
    }

    #[test]
    fn protect_rules_guard_levels_and_other_accounts() {
        use crate::config::Level;
        let root = PathBuf::from("/r");
        let peers = Peers {
            root: root.clone(),
            accounts: vec![
                ("b".into(), Level::B),
                ("a".into(), Level::A),
                ("a2".into(), Level::A),
                ("s".into(), Level::S),
            ],
        };
        let me = Paths {
            dir: root.join("accounts/a"),
        };
        let rules = protect_rules(&me, &peers);
        let has = |r: &str| rules.iter().any(|x| x == r);
        // 自分の設定・レベル・連携の台帳は書けない
        assert!(has("Write(//r/accounts/a/profile/**)"));
        assert!(has("Edit(//r/config.json)") && has("Write(//r/levels.json)"));
        assert!(has("Write(//r/exchange.db*)"));
        // plugin の台帳・本体・束も書けない（人間の確認を通さずに足せない）
        assert!(has("Write(//r/plugins/**)") && has("Edit(//r/accounts/a/plugins/**)"));
        assert!(has("Write(//r/accounts/a/gw/**)") && has("Edit(//r/accounts/a/gw/**)"));
        // ほかのアカウントは書けない。読めないのは上のレベルだけ
        for other in ["b", "a2", "s"] {
            assert!(has(&format!("Write(//r/accounts/{other}/**)")), "{other}");
        }
        assert!(
            !has("Write(//r/accounts/a/**)"),
            "自分の保存場所全体は禁じない"
        );
        assert!(has("Read(//r/accounts/s/**)"));
        assert!(!has("Read(//r/accounts/b/**)") && !has("Read(//r/accounts/a2/**)"));

        // 自分のレベルが分からなければ、ほかのどのアカウントも読めないものとして扱う
        let stranger = Paths {
            dir: root.join("accounts/x"),
        };
        let rules = protect_rules(&stranger, &peers);
        assert!(rules.iter().any(|r| r == "Read(//r/accounts/b/**)"));
    }

    #[test]
    fn syncs_and_restores_tampered_settings() {
        let (_t, p) = tmp_paths();
        std::fs::write(
            p.profile().join("settings.json"),
            r#"{"model":"opus","statusLine":{"type":"command","command":"x"},"permissions":{"deny":["Bash(rm:*)"]}}"#,
        )
        .unwrap();
        std::fs::write(p.profile().join("CLAUDE.md"), "# rules\n").unwrap();
        std::fs::write(p.profile().join("rules/a.md"), "a\n").unwrap();

        let s = sync_with(&p, "/bin/ccc2", &no_peers()).unwrap();
        assert!(s.restored.is_empty(), "初回は書き換えではない");
        let set: Value =
            serde_json::from_slice(&std::fs::read(p.claude_dir().join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(set["model"], "opus");
        assert_eq!(set["statusLine"]["command"], "'/bin/ccc2' statusline");
        let deny = set["permissions"]["deny"].as_array().unwrap();
        assert!(deny.contains(&json!("Bash(rm:*)")));
        assert!(
            deny.iter()
                .any(|r| r.as_str().unwrap().starts_with("Edit(//"))
        );
        assert_eq!(
            std::fs::read_to_string(p.claude_dir().join("rules/a.md")).unwrap(),
            "a\n"
        );

        // エージェントが書き換え、ファイルを足した
        std::fs::write(p.claude_dir().join("settings.json"), "{}").unwrap();
        std::fs::write(p.claude_dir().join("rules/evil.md"), "x").unwrap();
        let s = sync_with(&p, "/bin/ccc2", &no_peers()).unwrap();
        assert!(s.restored.contains(&"settings.json".to_string()));
        assert!(s.restored.contains(&"rules/evil.md".to_string()));
        assert!(!p.claude_dir().join("rules/evil.md").exists());
        let saved = s.saved_to.unwrap();
        assert_eq!(
            std::fs::read_to_string(saved.join("settings.json")).unwrap(),
            "{}"
        );

        // profile を変えたのは書き換えではない
        std::fs::write(p.profile().join("CLAUDE.md"), "# v2\n").unwrap();
        let s = sync_with(&p, "/bin/ccc2", &no_peers()).unwrap();
        assert!(s.restored.is_empty());
        assert_eq!(
            std::fs::read_to_string(p.claude_dir().join("CLAUDE.md")).unwrap(),
            "# v2\n"
        );
    }

    #[test]
    fn stops_without_overwriting_when_the_tampered_file_cannot_be_kept() {
        let (_t, p) = tmp_paths();
        std::fs::write(p.profile().join("settings.json"), r#"{"model":"opus"}"#).unwrap();
        sync_with(&p, "/bin/ccc2", &no_peers()).unwrap();
        std::fs::write(p.claude_dir().join("settings.json"), "{}").unwrap();
        // 残す場所（logs/）を作れないようにする
        let _ = std::fs::remove_dir_all(p.logs());
        std::fs::write(p.logs(), "not a dir").unwrap();
        let e = sync_with(&p, "/bin/ccc2", &no_peers()).unwrap_err();
        assert!(
            e.contains("settings.json") && e.contains("残せませんでした"),
            "{e}"
        );
        assert_eq!(
            std::fs::read_to_string(p.claude_dir().join("settings.json")).unwrap(),
            "{}",
            "残せなかったものは上書きしない"
        );
    }

    #[test]
    fn skill_listing_chosen_in_settings_reaches_claude_settings() {
        let (_t, p) = tmp_paths();
        std::fs::write(
            p.profile().join("settings.json"),
            r#"{"skillOverrides": {"acme-a": "off"}}"#,
        )
        .unwrap();
        crate::skills::set_listing(&p, "acme-b", crate::skills::Listing::NameOnly).unwrap();
        let v: Value =
            serde_json::from_slice(&settings_json(&p, "/x/ccc2", &no_peers()).unwrap()).unwrap();
        assert_eq!(
            v["skillOverrides"],
            json!({"acme-a": "off", "acme-b": "name-only"})
        );
    }

    #[test]
    fn on_demand_plugins_can_be_read() {
        use crate::config::Level;
        use ccc2_board::plugins::{Catalog, CatalogEntry, Load, Origin, Selection, Target};
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let p = Paths {
            dir: root.join("accounts").join("acct"),
        };
        std::fs::create_dir_all(p.profile()).unwrap();
        let body = root.join("plugins/imported/acme-market/acme-docs/1.2.0");
        std::fs::create_dir_all(body.join("skills/deck")).unwrap();
        std::fs::write(body.join("skills/deck/SKILL.md"), "---\nname: deck\n---\n").unwrap();
        let mut c = Catalog::default();
        c.plugins.insert(
            "acme-docs@acme-market".into(),
            CatalogEntry {
                name: "acme-docs".into(),
                marketplace: "acme-market".into(),
                version: "1.2.0".into(),
                path: body.clone(),
                git_sha: None,
                level: Level::A,
                first_account: "acct".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
        c.save(&root).unwrap();
        let mut s = Selection::default();
        s.upsert("acme-docs@acme-market", Target::Both);
        s.set_load("acme-docs@acme-market", Load::OnDemand);
        s.save(&p.dir).unwrap();
        let allow = |level: Level| {
            let peers = Peers {
                root: root.clone(),
                accounts: vec![("acct".into(), level)],
            };
            let v: Value =
                serde_json::from_slice(&settings_json(&p, "/x/ccc2", &peers).unwrap()).unwrap();
            v["permissions"]["allow"].clone()
        };
        assert_eq!(
            allow(Level::A),
            json!([format!("Read(/{}/**)", body.display())])
        );
        // アカウントより高いレベルの plugin は読ませない
        assert_eq!(allow(Level::B), Value::Null);
        // always に戻すと足さない
        ccc2_board::plugins::set_load(&p.dir, "acme-docs@acme-market", Load::Always).unwrap();
        assert_eq!(allow(Level::A), Value::Null);
    }

    #[test]
    fn rules_for_everyone_are_written_to_claude_rules() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: t.path().join("accounts").join("acct"),
        };
        std::fs::create_dir_all(p.profile().join("rules")).unwrap();
        // profile に同じ名前のファイルがあっても、決まりごとのほうを使う
        std::fs::write(p.profile().join("rules/ccc2-rules.md"), "old\n").unwrap();
        std::fs::write(p.profile().join("rules/own.md"), "own\n").unwrap();
        let common = CommonRules::open(&memory::common_rules_path(t.path())).unwrap();
        for r in common.list().unwrap() {
            common.remove(r.id).unwrap();
        }
        common
            .add("架空のすべてに渡す約束", ccc2_board::RuleTarget::All)
            .unwrap();
        common
            .add("両方だけの約束", ccc2_board::RuleTarget::Both)
            .unwrap();
        let board = ccc2_board::Board::open(&p.board_db()).unwrap();
        board
            .add_rule_to(
                "架空のアカウントのすべての約束",
                ccc2_board::RuleTarget::All,
            )
            .unwrap();
        board.add_rule("架空の Main だけの約束").unwrap();
        sync_with(&p, "/x/ccc2", &no_peers()).unwrap();
        let body = std::fs::read_to_string(p.claude_dir().join("rules/ccc2-rules.md")).unwrap();
        assert!(body.contains("架空のすべてに渡す約束"));
        assert!(body.contains("架空のアカウントのすべての約束"));
        assert!(!body.contains("架空の Main だけの約束"));
        for r in board.list_rules().unwrap() {
            board.remove_rule(r.id).unwrap();
        }
        assert!(!body.contains("両方だけの約束"));
        assert_eq!(
            std::fs::read_to_string(p.claude_dir().join("rules/own.md")).unwrap(),
            "own\n"
        );
        // 「すべて」が無くなると、書き出したファイルも消える
        for r in common.list().unwrap() {
            common
                .set_target(r.id, ccc2_board::RuleTarget::Main)
                .unwrap();
        }
        std::fs::remove_file(p.profile().join("rules/ccc2-rules.md")).unwrap();
        sync_with(&p, "/x/ccc2", &no_peers()).unwrap();
        assert!(!p.claude_dir().join("rules/ccc2-rules.md").exists());
    }

    #[test]
    fn splits_profile_memory_into_candidates_and_retires_files() {
        let (_t, p) = tmp_paths();
        std::fs::write(
            p.profile().join("CLAUDE.md"),
            "# 行動規範\n- 架空の決まり 1\n\n# 日本語の使い方\n- 架空の決まり 2\n",
        )
        .unwrap();
        std::fs::write(
            p.profile().join("rules/policy.md"),
            "前置き\n## Secret\n- 架空\n",
        )
        .unwrap();
        std::fs::write(p.profile().join("rules/ccc2-rules.md"), "ccc2 のもの\n").unwrap();
        let c = import_candidates(&p.profile());
        let got: Vec<(&str, &str)> = c
            .iter()
            .map(|c| (c.source.as_str(), c.title.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("CLAUDE.md", "行動規範"),
                ("CLAUDE.md", "日本語の使い方"),
                ("rules/policy.md", ""),
                ("rules/policy.md", "Secret"),
            ]
        );
        assert_eq!(c[0].text, "# 行動規範\n- 架空の決まり 1");
        let moved = retire_profile_file(&p, "CLAUDE.md").unwrap();
        assert!(moved.is_file() && !p.profile().join("CLAUDE.md").exists());
        assert!(retire_profile_file(&p, "../x").is_err());
    }

    #[test]
    fn refuses_credentials_in_settings_env() {
        let (_t, p) = tmp_paths();
        std::fs::write(
            p.profile().join("settings.json"),
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://x","ANTHROPIC_AUTH_TOKEN":"t"}}"#,
        )
        .unwrap();
        let e = sync_with(&p, "/bin/ccc2", &no_peers()).unwrap_err();
        assert!(e.contains("ANTHROPIC_AUTH_TOKEN"));
    }

    #[test]
    fn prepares_claude_json() {
        let (_t, p) = tmp_paths();
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        std::fs::write(
            p.claude_dir().join(".claude.json"),
            r#"{"numStartups":3,"projects":{"/a":{"allowedTools":[]}}}"#,
        )
        .unwrap();
        prepare_claude_json(&p, &["/a", "/b"]).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(p.claude_dir().join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(v["hasCompletedOnboarding"], true);
        assert_eq!(v["numStartups"], 3);
        assert_eq!(v["projects"]["/a"]["hasTrustDialogAccepted"], true);
        assert_eq!(v["projects"]["/a"]["allowedTools"], json!([]));
        assert_eq!(v["projects"]["/b"]["hasTrustDialogAccepted"], true);
    }

    /// claude と同じロックを取ってから書く: 持たれている間は待ち、古いロックは消して進む。
    /// 直すことが無ければロックを待たずに終わる
    #[test]
    fn claude_json_is_written_under_claudes_lock() {
        let (_t, p) = tmp_paths();
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        let file = p.claude_dir().join(".claude.json");
        let lock = p.claude_dir().join(".claude.json.lock");
        std::fs::write(&file, r#"{"numStartups":1}"#).unwrap();
        // claude が持っているロック: 外れるまで書かない。外れたら、その間の claude の書き込みを残して足す
        std::fs::create_dir(&lock).unwrap();
        let (f2, l2) = (file.clone(), lock.clone());
        let claude = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::write(&f2, r#"{"numStartups":2}"#).unwrap();
            std::fs::remove_dir(&l2).unwrap();
        });
        prepare_claude_json(&p, &["/a"]).unwrap();
        claude.join().unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["numStartups"], 2);
        assert_eq!(v["projects"]["/a"]["hasTrustDialogAccepted"], true);
        assert!(!lock.exists(), "ロックを外す");
        // 持ち主のいない古いロックは消して進む
        std::fs::create_dir(&lock).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        prepare_claude_json(&p, &["/b"]).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["projects"]["/b"]["hasTrustDialogAccepted"], true);
        assert!(!lock.exists());
        // 直すことが無ければ、ロックがあっても待たずに終わる
        std::fs::create_dir(&lock).unwrap();
        let start = std::time::Instant::now();
        prepare_claude_json(&p, &["/a", "/b"]).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(lock.exists(), "ほかの者のロックには触らない");
    }

    /// 書き直しても、元のファイルの権限（本人だけ）を引き継ぐ
    #[cfg(unix)]
    #[test]
    fn claude_json_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, p) = tmp_paths();
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        let file = p.claude_dir().join(".claude.json");
        std::fs::write(&file, "{}").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        prepare_claude_json(&p, &["/a"]).unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// オブジェクト・配列であるべき所がほかの形なら、空にしてから足す
    #[test]
    fn replaces_wrong_shapes_with_empty_ones() {
        let (_t, p) = tmp_paths();
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        std::fs::write(
            p.claude_dir().join(".claude.json"),
            r#"{"projects":{"/a":"x","/c":1}}"#,
        )
        .unwrap();
        prepare_claude_json(&p, &["/a"]).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(p.claude_dir().join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(
            v["projects"],
            json!({"/a":{"hasTrustDialogAccepted":true,"hasCompletedProjectOnboarding":true},"/c":1})
        );
        std::fs::write(p.claude_dir().join(".claude.json"), r#"{"projects":[1]}"#).unwrap();
        prepare_claude_json(&p, &["/b"]).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(p.claude_dir().join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(
            v["projects"],
            json!({"/b":{"hasTrustDialogAccepted":true,"hasCompletedProjectOnboarding":true}})
        );

        let deny_of = |settings: &str| {
            std::fs::write(p.profile().join("settings.json"), settings).unwrap();
            let b = settings_json(&p, "/bin/ccc2", &no_peers()).unwrap();
            let v: Value = serde_json::from_slice(&b).unwrap();
            v["permissions"].clone()
        };
        let all = deny_of("{}");
        assert!(!all["deny"].as_array().unwrap().is_empty());
        // permissions がオブジェクトでない・deny が配列でないときは、ccc2 のルールだけになる
        assert_eq!(deny_of(r#"{"permissions":"x"}"#), all);
        assert_eq!(deny_of(r#"{"permissions":{"deny":{"a":1}}}"#), all);
        // ほかの項目は残す
        let kept = deny_of(r#"{"permissions":{"allow":["Read"],"deny":"x"}}"#);
        assert_eq!(kept["allow"], json!(["Read"]));
        assert_eq!(kept["deny"], all["deny"]);
    }
}
