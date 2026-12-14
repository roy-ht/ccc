//! seatbelt（`sandbox-exec`）で、Main session・Epic Agent・MCP の gateway を囲む（暗号化 workspace の段 1。
//! docs/ccc2-secure-workspace.md 5.2・docs/ccc2-security.md）。
//!
//! - profile は「既定は許し、守る場所と抜け道だけを止める」。普段の作業（git・テスト・uv・pnpm・ネットワーク・MCP）は止めない
//! - 止めるもの: ほかのアカウントのディレクトリ（`<root>/accounts/<ほか>/`。workspace の置き場所も含む）、
//!   Keeper Commander の設定（`~/Library/Application Support/.keeper/`）、生のディスクのデバイス、DiskArbitration（`diskutil unmount`）、
//!   sandbox の外で動くものに頼む抜け道（自分のアカウントの実行基盤の socket・`open`・Apple Events・launchd のジョブ・crontab）
//! - Main session だけは、`can_read` で読めるレベルの相手の `board.db`（と -wal・-shm）を読むことだけを許す（peer_overview など）
//! - 入れるかは設定で決める（config.json の `sandbox` が全体の既定、アカウントの `sandbox` が上書き。既定は切）
//! - profile はアカウントの保存場所の `sandbox/<役割>.sb`（所有者だけ）に、起動のたびに書き直す
//! - workspace を使う設定のアカウントでは、workspace を使う印の無い Epic の Agent と MCP の gateway（どの Epic から
//!   頼まれたか分からない）は、自分の workspace/ の中も読み書きできない profile（`WorkerNoWorkspace`）で囲む（段 3）

use ccc2_board::Level;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// sandbox-exec の場所（macOS に入っているもの。PATH に頼らない）。
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// sandbox の外で動くものに頼む道具（起動を止める）。
const BLOCKED_EXECS: &[&str] = &[
    "/usr/bin/open",
    "/usr/bin/osascript",
    "/bin/launchctl",
    "/usr/bin/crontab",
    "/usr/bin/at",
];

/// profile の役割。Main session だけが、読めるレベルの相手の Task Board を読める。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Main,
    /// Epic Agent と、MCP の gateway（アカウントの常駐。Epic Agent にも道具を出すので、例外を持たせない）。
    /// workspace を使う設定のアカウントでは、workspace を使う印のある Epic の Agent だけ
    Worker,
    /// Worker に加えて、自分の workspace/ の中も読み書きできない（workspace を使う設定のアカウントの、
    /// 印の無い Epic の Agent と MCP の gateway）
    WorkerNoWorkspace,
}

impl Role {
    fn file_name(self) -> &'static str {
        match self {
            Role::Main => "main.sb",
            Role::Worker => "worker.sb",
            Role::WorkerNoWorkspace => "worker-nows.sb",
        }
    }
}

/// profile を作るのに要るもの（パスはすべて実体のパス）。
#[derive(Debug, Clone)]
pub struct Spec {
    /// ccc2 の保存場所（`~/.ccc2`。`CCC2_HOME` で変えたときはそこ）
    pub root: PathBuf,
    /// 自分のアカウントの ID（`accounts/<ID>` のディレクトリ名）
    pub me: String,
    /// 利用者のホーム
    pub home: PathBuf,
    /// 読むことだけを許す、ほかのアカウントのディレクトリ（中の board.db だけ）
    pub readable_boards: Vec<PathBuf>,
    /// 自分の workspace/ の中も読み書きさせない（`Role::WorkerNoWorkspace`）
    pub deny_workspace: bool,
}

/// 設定で、このアカウントに sandbox を入れるか（アカウントの指定 → 全体の既定）。
pub fn enabled(global: bool, account: Option<bool>) -> bool {
    account.unwrap_or(global)
}

/// SBPL の文字列に入れる（`\` と `"` を逃がす）。
fn quote(p: &Path) -> String {
    let s = p.display().to_string();
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// profile の本文。
pub fn profile(spec: &Spec) -> String {
    let accounts = spec.root.join("accounts");
    let mine = accounts.join(&spec.me);
    let keeper = spec.home.join("Library/Application Support/.keeper");
    let launch_agents = spec.home.join("Library/LaunchAgents");
    // 「accounts の下で、accounts そのものと自分のディレクトリの外」
    let others = format!(
        "(require-all (subpath {a}) (require-not (literal {a})) (require-not (subpath {m})))",
        a = quote(&accounts),
        m = quote(&mine)
    );
    let mut s = String::new();
    s.push_str("(version 1)\n");
    s.push_str(";; ccc2 が作る profile（起動のたびに書き直す。手で直さない）\n");
    s.push_str("(allow default)\n");
    s.push_str(";; ほかのアカウントのディレクトリ（会話の記録・chat.db・画面のログ・workspace）\n");
    s.push_str(&format!("(deny file-read* file-write* {others})\n"));
    s.push_str(&format!("(deny network-outbound {others})\n"));
    s.push_str(";; Keeper Commander の設定（persistent login のトークンで鍵を取り出せるため）\n");
    s.push_str(&format!(
        "(deny file-read* file-write* (subpath {}))\n",
        quote(&keeper)
    ));
    s.push_str(";; 生のディスクのデバイス（復号されたブロックを読めるため）と、外す妨害（diskutil unmount）\n");
    s.push_str("(deny file-read* file-write* (regex #\"^/dev/r?disk[0-9]\"))\n");
    s.push_str("(deny mach-lookup (global-name \"com.apple.DiskArbitration.diskarbitrationd\"))\n");
    s.push_str(";; ボリュームを外すこと（自分の workspace も。hdiutil detach はボリュームだけを外し、復号されたデバイスを残しうる）\n");
    s.push_str("(deny file-unmount)\n");
    s.push_str(";; 自分のアカウントの workspace の暗号化イメージ（壊す・写す）と、状態・マウントの頼み（Agent からは頼ませない）。\n");
    s.push_str(";; workspace/ の中は読み書きできる\n");
    s.push_str(&format!(
        "(deny file-read* file-write* (subpath {}))\n",
        quote(&mine.join("workspace.sparsebundle"))
    ));
    s.push_str(&format!(
        "(deny file-write* (literal {}) (literal {}))\n",
        quote(&mine.join("workspace.json")),
        quote(&mine.join("workspace.request"))
    ));
    if spec.deny_workspace {
        s.push_str(";; workspace を使う印の無い Epic の Agent・MCP の gateway: 自分の workspace/ の中も読み書きしない\n");
        s.push_str(&format!(
            "(deny file-read* file-write* (subpath {}))\n",
            quote(&mine.join("workspace"))
        ));
    }
    s.push_str(";; 抜け道: 自分のアカウントの実行基盤（sandbox の外で新しい端末を起こせる）\n");
    s.push_str(&format!(
        "(deny network-outbound (subpath {}))\n",
        quote(&mine.join("rt"))
    ));
    s.push_str(";; 抜け道: LaunchServices（open）・Apple Events・launchd のジョブ・ログインのときに動くもの\n");
    s.push_str("(deny process-exec");
    for e in BLOCKED_EXECS {
        s.push_str(&format!(" (literal \"{e}\")"));
    }
    s.push_str(")\n");
    s.push_str("(deny lsopen)\n");
    s.push_str("(deny appleevent-send)\n");
    s.push_str("(deny mach-lookup (global-name \"com.apple.coreservices.appleevents\"))\n");
    s.push_str("(deny job-creation)\n");
    s.push_str(&format!(
        "(deny file-write* (subpath {}))\n",
        quote(&launch_agents)
    ));
    if !spec.readable_boards.is_empty() {
        s.push_str(";; Main session だけ: 読めるレベルの相手の Task Board を読む（書かない）\n");
        for d in &spec.readable_boards {
            let db = d.join("board.db");
            let side = |suffix: &str| PathBuf::from(format!("{}{suffix}", db.display()));
            s.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                quote(d)
            ));
            s.push_str(&format!(
                "(allow file-read* (literal {}) (literal {}) (literal {}))\n",
                quote(&db),
                quote(&side("-wal")),
                quote(&side("-shm"))
            ));
        }
    }
    s
}

/// 読めるレベルの相手（自分を除く）。自分のレベルが分からなければ、だれも読めない（ccc2-mcp の peers と同じ判定）。
pub fn readable_peers(me: &str, levels: &BTreeMap<String, Level>) -> Vec<String> {
    let Some(mine) = levels.get(me) else {
        return vec![];
    };
    levels
        .iter()
        .filter(|(id, l)| id.as_str() != me && mine.can_read(**l))
        .map(|(id, _)| id.clone())
        .collect()
}

/// 実体のパス（無ければそのまま）。
fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// アカウントの保存場所（`<root>/accounts/<ID>`）から、profile を作るのに要るものを集める。
pub fn spec_for(account_dir: &Path, role: Role) -> Spec {
    let dir = real(account_dir);
    let root = dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| real(&crate::config::root()));
    let me = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let readable_boards = match role {
        Role::Worker | Role::WorkerNoWorkspace => vec![],
        Role::Main => ccc2_board::files::read_levels(&root)
            .map(|l| readable_peers(&me, &l))
            .unwrap_or_default()
            .into_iter()
            .map(|id| root.join("accounts").join(crate::config::sanitize(&id)))
            .collect(),
    };
    Spec {
        root,
        me,
        home: real(&crate::config::home()),
        readable_boards,
        deny_workspace: role == Role::WorkerNoWorkspace,
    }
}

/// profile を書き、そのパスを返す。
pub fn write_profile(account_dir: &Path, role: Role) -> Result<PathBuf, String> {
    let dir = account_dir.join("sandbox");
    ccc2_perm::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(role.file_name());
    ccc2_perm::write(&path, profile(&spec_for(account_dir, role)))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// コマンドの頭に sandbox-exec を挟む。
pub fn wrap_argv(profile: &Path, argv: Vec<String>) -> Vec<String> {
    let mut v = vec![
        SANDBOX_EXEC.to_string(),
        "-f".into(),
        profile.display().to_string(),
    ];
    v.extend(argv);
    v
}

/// 設定で入れていれば、profile を書いてコマンドを包む。profile を書けなければ起動を止める
/// （入れたつもりで囲まずに動かさないため）。
pub fn maybe_wrap(
    on: bool,
    account_dir: &Path,
    role: Role,
    argv: Vec<String>,
) -> Result<Vec<String>, String> {
    if !on {
        return Ok(argv);
    }
    if !Path::new(SANDBOX_EXEC).is_file() {
        return Err(format!(
            "{SANDBOX_EXEC} がありません（設定の sandbox を切ってください）"
        ));
    }
    let p = write_profile(account_dir, role)?;
    Ok(wrap_argv(&p, argv))
}

/// `ccc2 sandbox profile --account <ID> [--role main|worker|worker-nows]`: そのアカウントの profile の本文を出す（確かめの手順用。
/// ファイルには書かない。起動のときに書くものと同じ本文）。
pub fn command(args: &[String]) -> i32 {
    let get = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let (Some("profile"), Some(id)) = (args.first().map(String::as_str), get("--account")) else {
        eprintln!("使い方: ccc2 sandbox profile --account <ID> [--role main|worker|worker-nows]");
        return 2;
    };
    let role = match get("--role").as_deref() {
        Some("main") | None => Role::Main,
        Some("worker") => Role::Worker,
        Some("worker-nows") => Role::WorkerNoWorkspace,
        Some(r) => {
            eprintln!("ccc2 sandbox: 分からない役割です: {r}");
            return 2;
        }
    };
    if !crate::config::valid_id(&id) {
        eprintln!("ccc2 sandbox: アカウントの ID が正しくありません: {id}");
        return 2;
    }
    let paths = crate::config::Paths::for_account(&id);
    print!("{}", profile(&spec_for(&paths.dir, role)));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(boards: Vec<PathBuf>) -> Spec {
        Spec {
            root: "/U/x/.ccc2".into(),
            me: "work".into(),
            home: "/U/x".into(),
            readable_boards: boards,
            deny_workspace: false,
        }
    }

    #[test]
    fn denies_other_accounts_but_not_mine() {
        let p = profile(&spec(vec![]));
        assert!(p.starts_with("(version 1)\n"));
        assert!(p.contains("(allow default)"));
        assert!(p.contains(
            "(deny file-read* file-write* (require-all (subpath \"/U/x/.ccc2/accounts\") (require-not (literal \"/U/x/.ccc2/accounts\")) (require-not (subpath \"/U/x/.ccc2/accounts/work\"))))"
        ));
        assert!(p.contains("(deny network-outbound (subpath \"/U/x/.ccc2/accounts/work/rt\"))"));
        assert!(p.contains(
            "(deny file-read* file-write* (subpath \"/U/x/Library/Application Support/.keeper\"))"
        ));
        assert!(p.contains("com.apple.DiskArbitration.diskarbitrationd"));
        assert!(p.contains("(deny file-unmount)"));
        for e in BLOCKED_EXECS {
            assert!(p.contains(&format!("(literal \"{e}\")")), "{e}");
        }
        assert!(p.contains("(deny job-creation)"));
        assert!(p.contains("(deny lsopen)"));
        assert!(p.contains("(deny appleevent-send)"));
        // 自分の workspace の暗号化イメージ・状態・頼みは止め、workspace/ の中は止めない
        assert!(p.contains(
            "(deny file-read* file-write* (subpath \"/U/x/.ccc2/accounts/work/workspace.sparsebundle\"))"
        ));
        assert!(p.contains(
            "(deny file-write* (literal \"/U/x/.ccc2/accounts/work/workspace.json\") (literal \"/U/x/.ccc2/accounts/work/workspace.request\"))"
        ));
        assert!(!p.contains("accounts/work/workspace\")"));
        // 例外が無ければ allow は既定の 1 つだけ
        assert_eq!(p.matches("(allow ").count(), 1);
    }

    #[test]
    fn main_reads_only_board_db_of_readable_peers() {
        let p = profile(&spec(vec!["/U/x/.ccc2/accounts/low".into()]));
        assert!(p.contains("(allow file-read-metadata (literal \"/U/x/.ccc2/accounts/low\"))"));
        assert!(p.contains(
            "(allow file-read* (literal \"/U/x/.ccc2/accounts/low/board.db\") (literal \"/U/x/.ccc2/accounts/low/board.db-wal\") (literal \"/U/x/.ccc2/accounts/low/board.db-shm\"))"
        ));
        // 書き込みは許さない
        assert!(!p.contains("(allow file-write"));
        // 例外は deny の後に置く（後の規則が勝つ）
        assert!(p.find("(allow file-read*").unwrap() > p.find("(deny file-read*").unwrap());
    }

    #[test]
    fn worker_without_workspace_denies_my_workspace_dir() {
        let p = profile(&Spec {
            deny_workspace: true,
            ..spec(vec![])
        });
        assert!(p.contains(
            "(deny file-read* file-write* (subpath \"/U/x/.ccc2/accounts/work/workspace\"))"
        ));
        // ほかの止めるものは Worker と同じ
        let base = profile(&spec(vec![]));
        for line in base.lines() {
            assert!(p.contains(line), "{line}");
        }
        assert_eq!(p.matches("(allow ").count(), 1);
        assert_eq!(Role::WorkerNoWorkspace.file_name(), "worker-nows.sb");
        // 役割から決まる（読める相手の Task Board は持たない）
        let s = spec_for(
            Path::new("/nowhere/.ccc2/accounts/work"),
            Role::WorkerNoWorkspace,
        );
        assert!(s.deny_workspace);
        assert!(s.readable_boards.is_empty());
        assert!(!spec_for(Path::new("/nowhere/.ccc2/accounts/work"), Role::Worker).deny_workspace);
    }

    #[test]
    fn quotes_paths() {
        assert_eq!(quote(Path::new("/a \"b\"\\c")), "\"/a \\\"b\\\"\\\\c\"");
    }

    #[test]
    fn readable_peers_follow_can_read() {
        let levels: BTreeMap<String, Level> = [
            ("s".to_string(), Level::S),
            ("a".to_string(), Level::A),
            ("b".to_string(), Level::B),
            ("b2".to_string(), Level::B),
        ]
        .into();
        assert_eq!(readable_peers("s", &levels), vec!["a", "b", "b2"]);
        assert_eq!(readable_peers("a", &levels), vec!["b", "b2"]);
        assert_eq!(readable_peers("b", &levels), vec!["b2"]);
        assert!(readable_peers("unknown", &levels).is_empty());
    }

    #[test]
    fn enabled_prefers_account_setting() {
        assert!(!enabled(false, None));
        assert!(enabled(true, None));
        assert!(enabled(false, Some(true)));
        assert!(!enabled(true, Some(false)));
    }

    #[test]
    fn wrap_puts_sandbox_exec_first() {
        assert_eq!(
            wrap_argv(Path::new("/p/main.sb"), vec!["claude".into(), "-x".into()]),
            vec![SANDBOX_EXEC, "-f", "/p/main.sb", "claude", "-x"]
        );
        assert_eq!(
            maybe_wrap(false, Path::new("/nowhere"), Role::Main, vec!["c".into()]).unwrap(),
            vec!["c"]
        );
    }
}
