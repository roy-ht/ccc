//! Project の「片付けで消してよいもの」（ビルド結果など、再生成できる生成物）のパターン。
//!
//! 終わった Epic の worktree にコミットされていないファイルが残っていても、
//! それがすべてこのパターンに当たるなら、知らせずに worktree を片付ける。
//!
//! パターンの書き方（.gitignore に近い、簡単なもの）:
//! - `target/` のように `/` で終わるものはディレクトリだけに当たる
//! - 途中に `/` を含まないもの（`target/`・`*.log`）は、どの深さの名前にも当たる
//! - 途中に `/` を含むもの（`crates/app/dist/`・`/build`）は worktree の根からのパスに当たる
//! - `*` は `/` 以外の 0 文字以上、`?` は `/` 以外の 1 文字
//! - 当たったディレクトリの中のものは、すべて当たる

/// パターンとして使えないなら、その理由。
pub fn bad_cleanup_pattern(p: &str) -> Option<&'static str> {
    let p = p.trim();
    if p.is_empty() {
        return Some("空のパターンは指定できません");
    }
    if p.starts_with('~') || p.contains('\\') {
        return Some("worktree の中のパス（target/ や *.log など）で書いてください");
    }
    let body = p.trim_matches('/');
    if body.is_empty()
        || body
            .split('/')
            .all(|c| c.chars().all(|ch| ch == '*' || ch == '?'))
    {
        return Some("すべてに当たるパターンは指定できません");
    }
    if body
        .split('/')
        .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Some(". や .. や空の区切りは使えません");
    }
    if body.split('/').any(|c| c == ".git") {
        return Some(".git は指定できません");
    }
    None
}

/// パターンを保存する形にそろえる（前後の空白を除く）。
pub fn normalize_cleanup_pattern(p: &str) -> String {
    p.trim().to_string()
}

/// `path`（worktree の根からの相対パス。ディレクトリは `/` で終わる。git status の形）が
/// `pattern` に当たるか。
pub fn cleanup_matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim();
    let dir_only = pattern.ends_with('/');
    let anchored = pattern.trim_end_matches('/').contains('/');
    let pat: Vec<&str> = pattern
        .trim_matches('/')
        .split('/')
        .filter(|c| !c.is_empty())
        .collect();
    if pat.is_empty() {
        return false;
    }
    let path_is_dir = path.ends_with('/');
    let comps: Vec<&str> = path
        .trim_matches('/')
        .split('/')
        .filter(|c| !c.is_empty())
        .collect();
    // comps[start..end] がパターンに当たるか。end が最後でなければ、そこはディレクトリ
    let hit = |start: usize, end: usize| -> bool {
        if end - start != pat.len() {
            return false;
        }
        let is_dir = end < comps.len() || path_is_dir;
        if dir_only && !is_dir {
            return false;
        }
        pat.iter()
            .zip(&comps[start..end])
            .all(|(p, c)| glob(p.as_bytes(), c.as_bytes()))
    };
    if anchored {
        (pat.len()..=comps.len()).any(|end| hit(0, end))
    } else {
        (0..comps.len()).any(|i| hit(i, i + 1))
    }
}

/// どれかのパターンに当たるか。
pub fn cleanup_matches_any(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|p| cleanup_matches(p, path))
}

/// `*` と `?` だけの照合（`/` は呼ぶ側で区切ってある）。
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_directories_at_any_depth() {
        assert!(cleanup_matches("target/", "target/"));
        assert!(cleanup_matches("target/", "crates/app/target/"));
        assert!(cleanup_matches("target/", "target/debug/foo"));
        // ディレクトリだけに当たる
        assert!(!cleanup_matches("target/", "target"));
        assert!(cleanup_matches("target", "target"));
        assert!(!cleanup_matches("target/", "targets/"));
        assert!(cleanup_matches("node_modules/", "web/node_modules/"));
    }

    #[test]
    fn globs_and_anchored_paths() {
        assert!(cleanup_matches("*.log", "a/b/run.log"));
        assert!(!cleanup_matches("*.log", "a/b/run.log.txt"));
        assert!(cleanup_matches(".venv/", ".venv/"));
        assert!(cleanup_matches("crates/*/dist/", "crates/app/dist/"));
        assert!(!cleanup_matches("crates/*/dist/", "x/crates/app/dist/"));
        assert!(cleanup_matches("/build/", "build/out.bin"));
        assert!(!cleanup_matches("/build/", "sub/build/"));
        assert!(cleanup_matches("data?.csv", "data1.csv"));
        assert!(!cleanup_matches("data?.csv", "data12.csv"));
    }

    #[test]
    fn rejects_bad_patterns() {
        assert!(bad_cleanup_pattern("").is_some());
        assert!(bad_cleanup_pattern("*").is_some());
        assert!(bad_cleanup_pattern("/").is_some());
        assert!(bad_cleanup_pattern("*/**").is_some());
        assert!(bad_cleanup_pattern("../x").is_some());
        assert!(bad_cleanup_pattern(".git/").is_some());
        assert!(bad_cleanup_pattern("~/x").is_some());
        assert!(bad_cleanup_pattern("target/").is_none());
        assert!(bad_cleanup_pattern("*.log").is_none());
        assert!(bad_cleanup_pattern("/build").is_none());
    }
}
