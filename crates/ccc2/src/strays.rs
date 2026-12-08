//! ccc2 の外で作られた git worktree（Claude Code のサブエージェントの `isolation: worktree` など）の
//! 消し忘れを見つけて片付ける（specs/ccc2/change-stack.md 2.1.4）。
//!
//! - 見つける: 各 Project のリポジトリの worktree から、本体と ccc2 の Epic の worktree（どのアカウントのものも）を除いたもの
//! - 結び付ける: Epic の worktree の中にあるか、Epic Agent の Claude Code の記録
//!   （`<CLAUDE_CONFIG_DIR>/projects/<作業ディレクトリ>/<会話>/subagents/*.meta.json` の `worktreePath`）に載っていれば、その Epic のもの
//! - 判定する: コミットされていない変更（submodule の中も）・ほかに無いコミット（同じ内容は入っている扱い）・Epic が終わったか・大きさ
//! - 自動で消すのは、Epic に結び付いて安全で、.gitignore されたものがすべて Project の「片付けで消してよいもの」に当たるものだけ。
//!   それ以外は理由と大きさを付けて Main session に一度だけ知らせ、Main session が `worktree_cleanup(path)` で消す

use crate::config::Paths;
use crate::msg::{CccMsg, ccc_msg};
use ccc2_board::*;
use ccc2_stack::{Repo, WorktreeEntry};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// 1 回の見回りで見つけた worktree と、Project の「片付けで消してよいもの」。
struct Found {
    stray: StrayWorktree,
    /// .gitignore されたもので、「片付けで消してよいもの」に当たらないもの（パスと大きさ）
    kept_ignored: Vec<(String, u64)>,
    /// 結び付いた Epic がまだ動いている（終わるまで知らせない）
    running: bool,
}

/// 見回りの結果、Task Board に書く記録。
pub struct Outcome {
    /// やり取りに書く記録と、答えの要らない知らせか（true なら Main session を起こさず、次の入力に添えて渡す）
    pub messages: Vec<(NewMessage, bool)>,
    pub list: Vec<StrayWorktree>,
}

/// Claude Code が会話の記録を置くディレクトリの名前（作業ディレクトリの英数字以外を `-` にしたもの）。
/// 200 文字を超えると Claude Code は先頭だけを残して印を足すので、そのときは先頭の 200 文字を返す（前方一致で探す）。
pub fn transcript_dir_name(cwd: &str) -> (String, bool) {
    let s: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if s.chars().count() > 200 {
        (s.chars().take(200).collect(), true)
    } else {
        (s, false)
    }
}

/// Epic Agent のサブエージェントが作った worktree の場所 → Epic の番号（Claude Code の記録から）。
fn transcript_links(claude_dir: &Path, epics: &[Epic]) -> HashMap<PathBuf, i64> {
    let mut out = HashMap::new();
    let projects = claude_dir.join("projects");
    let Ok(dirs) = std::fs::read_dir(&projects) else {
        return out;
    };
    let names: Vec<String> = dirs
        .flatten()
        .filter_map(|d| d.file_name().to_str().map(str::to_string))
        .collect();
    for e in epics {
        let Some(wd) = &e.workdir else { continue };
        let (name, long) = transcript_dir_name(wd);
        for n in names
            .iter()
            .filter(|n| **n == name || (long && n.starts_with(&format!("{name}-"))))
        {
            for meta in subagent_metas(&projects.join(n)) {
                out.insert(PathBuf::from(meta), e.id);
            }
        }
    }
    out
}

/// 会話の記録のディレクトリの中の、サブエージェントの worktree の場所。
fn subagent_metas(dir: &Path) -> Vec<String> {
    let mut out = vec![];
    for session in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let sub = session.path().join("subagents");
        for f in std::fs::read_dir(&sub).into_iter().flatten().flatten() {
            let p = f.path();
            if !p.to_string_lossy().ends_with(".meta.json") {
                continue;
            }
            let Ok(s) = std::fs::read_to_string(&p) else {
                continue;
            };
            if let Some(w) = serde_json::from_str::<serde_json::Value>(&s)
                .ok()
                .and_then(|v| v.get("worktreePath")?.as_str().map(str::to_string))
            {
                out.push(w);
            }
        }
    }
    out
}

/// ccc2 の Epic の worktree か（どのアカウントのものも）。
/// 場所が `<accounts>/<アカウント>/worktrees/<リポジトリ>/epic-<番号>` か、ブランチが `ccc/<board>/epic-<番号>`。
fn is_ccc2_worktree(accounts: &Path, e: &WorktreeEntry) -> bool {
    let epic_name = |s: &str| {
        s.strip_prefix("epic-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    if let Ok(rel) = e.path.strip_prefix(accounts) {
        let c: Vec<_> = rel.components().collect();
        if c.len() == 4
            && c[1].as_os_str() == "worktrees"
            && c[3].as_os_str().to_str().is_some_and(epic_name)
        {
            return true;
        }
    }
    e.branch.as_deref().is_some_and(|b| {
        let parts: Vec<&str> = b.split('/').collect();
        parts.len() == 3 && parts[0] == "ccc" && epic_name(parts[2])
    })
}

/// ディレクトリがディスク上で使っている量（シンボリックリンクはたどらない）。
pub fn disk_size(p: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = p.symlink_metadata() else {
        return 0;
    };
    let mut total = m.blocks() * 512;
    if m.is_dir() {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            total += disk_size(&e.path());
        }
    }
    total
}

/// Project のリポジトリ（本体の場所）。git で管理していない・別のマシンのものは除く。
fn project_repos(projects: &[Project]) -> Vec<Repo> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for p in projects.iter().filter(|p| p.host.is_none()) {
        let Some(root) = Repo::discover(Path::new(&p.dir))
            .ok()
            .and_then(|r| r.main_root().ok())
        else {
            continue;
        };
        if seen.insert(root.clone()) {
            out.push(Repo { root });
        }
    }
    out
}

/// 1 つの worktree を調べる。
fn judge(
    board: &Board,
    main: &Repo,
    e: &WorktreeEntry,
    epic: Option<&Epic>,
    project: Option<&Project>,
    live: &HashSet<String>,
) -> Found {
    let mut problems = vec![];
    let mut ignored_list = vec![];
    let mut size = 0;
    if !e.prunable && e.path.exists() {
        let w = Repo {
            root: e.path.clone(),
        };
        match w.uncommitted() {
            Ok(files) if !files.is_empty() => problems.push(format!(
                "コミットされていない変更が {} 件あります（{}）",
                files.len(),
                short_list(&files)
            )),
            Ok(_) => {}
            Err(err) => problems.push(format!("変更を確かめられません: {err}")),
        }
        ignored_list = w.ignored_files().unwrap_or_default();
        size = disk_size(&e.path);
    }
    // ほかのブランチ・タグに無く、基準のブランチ・Epic のブランチにも同じ内容が無いコミット
    if let Some(head) = e.branch.as_deref().or(e.head.as_deref()) {
        // 基準のブランチ（結び付いた Epic のもの。無ければ本体の今のブランチ）
        let base = epic
            .and_then(|t| crate::stack::epic_base_branch(board, t).ok())
            .filter(|b| b != "HEAD")
            .or_else(|| main.current_branch());
        let mut keep: Vec<&str> = vec![];
        if let Some(b) = base.as_deref() {
            keep.push(b);
        }
        if let Some(b) = epic.and_then(|t| t.branch.as_deref()) {
            keep.push(b);
        }
        match main.commits_only_in(head, e.branch.as_deref(), &keep) {
            Ok(c) if !c.is_empty() => {
                let subjects: Vec<String> = c.iter().map(|c| c.subject.clone()).collect();
                problems.push(format!(
                    "ほかのブランチに無いコミットが {} 件あります（{}）",
                    c.len(),
                    short_list(&subjects)
                ));
            }
            Ok(_) => {}
            Err(err) => problems.push(format!("コミットを確かめられません: {err}")),
        }
    }
    let mut running = false;
    match epic {
        Some(t) if !t.state.is_finished() => {
            running = true;
            problems.push(format!("Epic #{} はまだ終わっていません", t.id))
        }
        Some(t) if live.contains(&t.agent_name()) => {
            running = true;
            problems.push(format!("Epic #{} の Epic Agent がまだ動いています", t.id))
        }
        _ => {}
    }
    if e.locked {
        problems.push("ロックされています（git worktree lock）".into());
    }
    let cleanup = project.map(|p| p.cleanup.as_slice()).unwrap_or(&[]);
    let kept_ignored: Vec<(String, u64)> = ignored_list
        .iter()
        .filter(|f| !cleanup_matches_any(cleanup, f))
        .map(|f| (f.clone(), disk_size(&e.path.join(f))))
        .collect();
    let safe = problems.is_empty() && epic.is_some();
    Found {
        stray: StrayWorktree {
            path: e.path.display().to_string(),
            repo: main.root.display().to_string(),
            branch: e.branch.clone(),
            head: e.head.clone(),
            epic_id: epic.map(|t| t.id),
            safe,
            problems,
            size,
            ignored: ignored_list.len(),
        },
        kept_ignored,
        running,
    }
}

fn short_list(v: &[String]) -> String {
    const N: usize = 5;
    let mut s = v.iter().take(N).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > N {
        s.push_str(&format!(" ほか {} 件", v.len() - N));
    }
    s
}

/// 各 Project のリポジトリから、ccc2 の外の worktree を見つけて調べる。
fn find(board: &Board, paths: &Paths, live: &HashSet<String>) -> Vec<(Repo, WorktreeEntry, Found)> {
    let projects = board.list_projects().unwrap_or_default();
    let epics = board.list_epics().unwrap_or_default();
    let accounts = paths
        .dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let links = transcript_links(&paths.claude_dir(), &epics);
    let mut out = vec![];
    for main in project_repos(&projects) {
        let Ok(list) = main.worktrees() else { continue };
        for e in list {
            if e.bare || e.path == main.root || is_ccc2_worktree(&accounts, &e) {
                continue;
            }
            // Epic の worktree の中にあるか、Epic Agent のサブエージェントが作ったもの
            let epic = epics
                .iter()
                .find(|t| e.path.starts_with(paths.worktree_for(&main.root, t.id)))
                .or_else(|| {
                    let id = links.get(&e.path)?;
                    epics.iter().find(|t| t.id == *id)
                });
            let project = epic
                .and_then(|t| t.project_id)
                .and_then(|id| projects.iter().find(|p| p.id == id));
            let found = judge(board, &main, &e, epic, project, live);
            out.push((main.clone(), e, found));
        }
    }
    out
}

/// 見回る。Main session に頼まれたものを消し、自動で消してよいものを消し、残りは（新しく見つけたものだけ）知らせる。
/// `live` は動いているエージェントの名前。
pub fn patrol(board: &Board, paths: &Paths, live: &HashSet<String>) -> Outcome {
    let before: HashMap<String, StrayWorktree> = board
        .stray_worktrees()
        .unwrap_or_default()
        .into_iter()
        .map(|s| (s.path.clone(), s))
        .collect();
    let requests = board.stray_removal_requests().unwrap_or_default();
    let mut messages = vec![];
    let mut list = vec![];
    let found = find(board, paths, live);
    for path in &requests {
        let _ = board.clear_stray_removal(path);
        if !found.iter().any(|(_, _, f)| &f.stray.path == path) {
            // Main session が頼んだ片付けの結果は、すぐ渡す
            messages.push((
                ccc_msg(
                    None,
                    MessageKind::System,
                    format!(
                        "worktree {path} は、ccc2 の外の worktree としては見つかりません（もう無いか、ccc2 の Epic の worktree です）。消していません"
                    ),
                )
                .notify(true),
                false,
            ));
        }
    }
    for (main, e, f) in found {
        let s = f.stray;
        let asked = requests.contains(&s.path);
        let auto = s.safe && f.kept_ignored.is_empty();
        if asked || auto {
            let branch = s.branch.as_deref();
            let body = match main.remove_worktree_and_branch(&e.path, branch) {
                Ok(()) => {
                    let why = if asked {
                        "頼まれたので".to_string()
                    } else {
                        format!(
                            "Epic #{} のサブエージェントのもので、消しても何も失われないので",
                            s.epic_id.unwrap_or_default()
                        )
                    };
                    format!(
                        "ccc2 の外の worktree {} を、{why}ブランチ {} ごと消しました（{}）",
                        s.path,
                        branch.unwrap_or("なし"),
                        ccc2_board::text::human_size(s.size)
                    )
                }
                Err(err) => {
                    list.push(s.clone());
                    format!("ccc2 の外の worktree {} を消せません: {err}", s.path)
                }
            };
            // 頼まれて消した結果はすぐ渡し、自動で消した記録は次の入力に添える
            messages.push((
                ccc_msg(s.epic_id, MessageKind::System, body).notify(true),
                !asked,
            ));
            continue;
        }
        // 結び付いた Epic がまだ動いているものは、終わるまで知らせない
        let running = f.running;
        let same = before
            .get(&s.path)
            .is_some_and(|b| b.head == s.head && b.problems == s.problems && b.safe == s.safe);
        if !running && !same {
            // 急ぎではないので、次の入力に添えて渡す
            messages.push((
                ccc_msg(s.epic_id, MessageKind::System, notice(&s, &f.kept_ignored)).notify(true),
                true,
            ));
        }
        list.push(s);
    }
    Outcome { messages, list }
}

/// 自動で消さなかった worktree の、Main session への知らせ。
pub fn notice(s: &StrayWorktree, kept_ignored: &[(String, u64)]) -> String {
    let mut out = format!(
        "ccc2 の外で作られた worktree が残っています: {}（ブランチ {}、大きさ {}）。",
        s.path,
        s.branch.as_deref().unwrap_or("なし"),
        ccc2_board::text::human_size(s.size)
    );
    match s.epic_id {
        Some(id) => out.push_str(&format!("Epic #{id} のサブエージェントが作ったものです。")),
        None => out.push_str(
            "どの Epic のものか分かりません（人間が作ったものかもしれません）。消す前に人間に確かめてください。",
        ),
    }
    if !s.problems.is_empty() {
        out.push_str(&format!("消すと失われるもの: {}。", s.problems.join("。")));
    }
    if !kept_ignored.is_empty() {
        let items: Vec<String> = kept_ignored
            .iter()
            .map(|(p, n)| format!("{p}（{}）", ccc2_board::text::human_size(*n)))
            .collect();
        out.push_str(&format!(
            ".gitignore されたもののうち、Project の「片付けで消してよいもの」に当たらないものが {} 件あります: {}。",
            items.len(),
            short_list(&items)
        ));
    }
    out.push_str(&format!(
        "中身を確かめて、要らなければ worktree_cleanup(path=\"{}\") で消してください（ブランチも消えます）。",
        s.path
    ));
    out
}

/// 見回りの結果を Task Board に書く。
pub fn record(board: &Board, out: &Outcome) {
    let _ = board.set_stray_worktrees(&out.list);
    for (m, quiet) in &out.messages {
        let _ = if *quiet {
            board.add_quiet_message(m)
        } else {
            board.add_message(m)
        };
    }
}

/// Epic の worktree の中にある、別の worktree（サブエージェントのものなど）。
/// これがあるうちは Epic の worktree を消さない（消すと中の変更も消えるため）。
pub fn nested_worktrees(epic_root: &Path) -> Vec<PathBuf> {
    let Ok(wt) = Repo::discover(epic_root) else {
        return vec![];
    };
    let Ok(main) = wt.main_root() else {
        return vec![];
    };
    Repo { root: main }
        .worktrees()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.path != wt.root && e.path.starts_with(&wt.root))
        .map(|e| e.path)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    struct Fixture {
        _t: tempfile::TempDir,
        repo: PathBuf,
        board: Board,
        paths: Paths,
    }

    /// リポジトリ（target/ と data/ は ignore）・片付けで消してよいものが target/ の Project・アカウントの保存場所。
    fn setup() -> Fixture {
        let t = tempfile::tempdir().unwrap();
        let tmp = t.path().canonicalize().unwrap();
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\ndata/\n.claude/\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        let board = Board::open_in_memory().unwrap();
        board
            .create_project(&NewProject {
                name: "web".into(),
                host: None,
                dir: repo.display().to_string(),
                shared: vec![],
                copied: vec![],
                cleanup: vec!["target/".into()],
                instructions: String::new(),
            })
            .unwrap();
        let paths = Paths {
            dir: tmp.join("accounts/a"),
        };
        Fixture {
            _t: t,
            repo,
            board,
            paths,
        }
    }

    impl Fixture {
        /// Epic を作り、作業ディレクトリ（実在しなくてよい）と状態を決める。
        fn epic(&self, workdir: &str, state: EpicState) -> Epic {
            let p = self.board.list_projects().unwrap()[0].clone();
            let t = self
                .board
                .create_epic(&NewEpic {
                    project_id: Some(p.id),
                    cwd: self.repo.display().to_string(),
                    ..NewEpic::new("x", "g")
                })
                .unwrap();
            self.board
                .set_epic_workdir(t.id, workdir, Some(&format!("ccc/b/epic-{}", t.id)), None)
                .unwrap();
            self.board.set_epic_state(t.id, state).unwrap();
            self.board.get_epic(t.id).unwrap()
        }

        /// サブエージェントのような worktree を作る（`.claude/worktrees/<name>`・ブランチ worktree-<name>）。
        /// `epic` を渡すと、その Epic Agent の Claude Code の記録に載せる。
        fn agent_worktree(&self, name: &str, epic: Option<&Epic>) -> PathBuf {
            let wt = self.repo.join(".claude/worktrees").join(name);
            git(
                &self.repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("worktree-{name}"),
                    wt.to_str().unwrap(),
                    "main",
                ],
            );
            if let Some(t) = epic {
                let (dir, _) = transcript_dir_name(t.workdir.as_deref().unwrap());
                let sub = self
                    .paths
                    .claude_dir()
                    .join("projects")
                    .join(dir)
                    .join("session-1/subagents");
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::write(
                    sub.join(format!("{name}.meta.json")),
                    serde_json::json!({"worktreePath": wt.display().to_string(), "worktreeBranch": format!("worktree-{name}")}).to_string(),
                )
                .unwrap();
            }
            wt
        }

        fn branch_exists(&self, b: &str) -> bool {
            Repo {
                root: self.repo.clone(),
            }
            .try_rev(&format!("refs/heads/{b}"))
            .is_some()
        }
    }

    fn bodies(o: &Outcome) -> Vec<String> {
        o.messages.iter().map(|(m, _)| m.body.clone()).collect()
    }

    /// 自動で消すのは、Epic に結び付いて安全で、.gitignore されたものも「片付けで消してよいもの」だけのもの。
    /// それ以外は理由と大きさを付けて一度だけ知らせ、頼まれたら消す。
    #[test]
    fn only_linked_safe_and_cleanable_worktrees_are_removed_automatically() {
        let f = setup();
        let done = f.epic("/w/epic-1", EpicState::Done);
        let running = f.epic("/w/epic-2", EpicState::Running);

        // 1. 結び付いて安全。ignore されたのは target/ だけ → 自動で消す
        let a1 = f.agent_worktree("agent-1", Some(&done));
        std::fs::write(a1.join("b.txt"), "b\n").unwrap();
        git(&a1, &["add", "-A"]);
        git(&a1, &["commit", "-q", "-m", "b"]);
        let c = git(&a1, &["rev-parse", "HEAD"]);
        git(&f.repo, &["cherry-pick", c.trim()]); // 同じ内容が main に入った
        std::fs::create_dir_all(a1.join("target/debug")).unwrap();
        std::fs::write(a1.join("target/debug/app"), vec![0u8; 10000]).unwrap();
        // 2. 結び付いて安全だが、data/ は片付けで消してよいものに無い → 知らせる
        let a2 = f.agent_worktree("agent-2", Some(&done));
        std::fs::create_dir_all(a2.join("data")).unwrap();
        std::fs::write(a2.join("data/out.csv"), "x").unwrap();
        // 3. どの Epic とも結び付かない（人間のものかもしれない） → 知らせる
        let a3 = f.agent_worktree("agent-3", None);
        // 4. 結び付いているが、コミットされていない変更がある → 知らせる
        let a4 = f.agent_worktree("agent-4", Some(&done));
        std::fs::write(a4.join("a.txt"), "changed\n").unwrap();
        // 5. 結び付いているが、ほかのブランチに無いコミットがある → 知らせる
        let a5 = f.agent_worktree("agent-5", Some(&done));
        std::fs::write(a5.join("c.txt"), "c\n").unwrap();
        git(&a5, &["add", "-A"]);
        git(&a5, &["commit", "-q", "-m", "only here"]);
        // 6. 結び付いた Epic がまだ動いている → 消さず、知らせもしない
        let a6 = f.agent_worktree("agent-6", Some(&running));
        // 7. ccc2 の Epic の worktree（別のアカウントのものも）は対象にしない
        let mine = f
            .paths
            .dir
            .parent()
            .unwrap()
            .join("b/worktrees/repo-1/epic-9");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "ccc/x/epic-9",
                mine.to_str().unwrap(),
                "main",
            ],
        );

        let live = HashSet::new();
        let out = patrol(&f.board, &f.paths, &live);
        record(&f.board, &out);
        let msgs = bodies(&out);
        assert!(
            !a1.exists() && !f.branch_exists("worktree-agent-1"),
            "{msgs:#?}"
        );
        for p in [&a2, &a3, &a4, &a5, &a6, &mine] {
            assert!(p.exists(), "{} は残す", p.display());
        }
        assert_eq!(msgs.len(), 5, "{msgs:#?}");
        let find = |name: &str| {
            msgs.iter()
                .find(|m| m.contains(name))
                .cloned()
                .unwrap_or_default()
        };
        assert!(find("agent-1").contains("ごと消しました"));
        assert!(
            find("agent-2").contains("data/") && find("agent-2").contains("worktree_cleanup(path=")
        );
        assert!(find("agent-3").contains("どの Epic のものか分かりません"));
        assert!(find("agent-4").contains("コミットされていない変更が 1 件"));
        assert!(
            find("agent-5").contains("ほかのブランチに無いコミットが 1 件あります（only here）")
        );
        assert!(find("agent-6").is_empty() && find("epic-9").is_empty());
        assert!(
            out.messages
                .iter()
                .all(|(m, quiet)| m.notify_main && *quiet)
        );
        let list = f.board.stray_worktrees().unwrap();
        assert_eq!(list.len(), 5, "agent-2..6 を覚える");
        assert!(list.iter().all(|s| s.size > 0));

        // 同じものは一度だけ知らせる
        let again = patrol(&f.board, &f.paths, &live);
        record(&f.board, &again);
        assert!(again.messages.is_empty(), "{:#?}", bodies(&again));

        // Main session に頼まれたら、結び付かないものも消す（ブランチも）
        f.board
            .request_stray_removal(&a3.display().to_string())
            .unwrap();
        f.board.request_stray_removal("/nowhere").unwrap();
        let out = patrol(&f.board, &f.paths, &live);
        record(&f.board, &out);
        assert!(!a3.exists() && !f.branch_exists("worktree-agent-3"));
        let msgs = bodies(&out);
        assert!(
            msgs.iter()
                .any(|m| m.contains("agent-3") && m.contains("頼まれたので")),
            "{msgs:#?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("/nowhere") && m.contains("見つかりません"))
        );
        assert!(f.board.stray_removal_requests().unwrap().is_empty());
        assert_eq!(f.board.stray_worktrees().unwrap().len(), 4);
    }

    /// Epic の worktree の中に作られた worktree は、その Epic のもの。Epic の worktree の片付けは、それが消えるまで待つ。
    #[test]
    fn worktree_inside_epic_worktree_is_linked_and_blocks_epic_cleanup() {
        let f = setup();
        let main = Repo {
            root: f.repo.clone(),
        };
        let p = f.board.list_projects().unwrap()[0].clone();
        let t = f
            .board
            .create_epic(&NewEpic {
                project_id: Some(p.id),
                cwd: f.repo.display().to_string(),
                ..NewEpic::new("x", "g")
            })
            .unwrap();
        crate::stack::assign_worktree(&f.board, &f.paths, &t, Some(&p)).unwrap();
        f.board.set_epic_state(t.id, EpicState::Done).unwrap();
        let t = f.board.get_epic(t.id).unwrap();
        let root = f.paths.worktree_for(&main.root, t.id);
        let inner = root.join(".claude/worktrees/agent-x");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "worktree-agent-x",
                inner.to_str().unwrap(),
                "main",
            ],
        );
        assert_eq!(nested_worktrees(&root), vec![inner.clone()]);
        assert_eq!(
            crate::stack::finish_worktree(&t, &[], false).unwrap(),
            crate::stack::Finished::Nested(vec![inner.clone()])
        );
        // 見回りで Epic に結び付き、安全なので消える。その後は Epic の worktree も片付く
        let out = patrol(&f.board, &f.paths, &HashSet::new());
        assert!(!inner.exists(), "{:#?}", bodies(&out));
        assert_eq!(out.messages[0].0.epic_id, Some(t.id));
        assert_eq!(
            crate::stack::finish_worktree(&t, &[], false).unwrap(),
            crate::stack::Finished::Removed
        );
    }

    #[test]
    fn transcript_dir_names_follow_claude_code() {
        assert_eq!(
            transcript_dir_name("/Users/u/.ccc2/accounts/max_plan/worktrees/ccc-c57511/epic-37"),
            (
                "-Users-u--ccc2-accounts-max-plan-worktrees-ccc-c57511-epic-37".to_string(),
                false
            )
        );
        let long = format!("/{}", "a".repeat(250));
        let (n, cut) = transcript_dir_name(&long);
        assert!(cut && n.len() == 200);
        assert_eq!(
            ccc2_board::text::human_size(5 * 1024 * 1024 * 1024 + 300 * 1024 * 1024),
            "5.3 GB"
        );
    }
}
