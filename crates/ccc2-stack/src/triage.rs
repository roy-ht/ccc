//! 衝突の見立て（トリアージ）。base（GitHub から取ってきた分岐元など）とフィーチャーブランチを合わせたときに
//! 衝突するファイルと箇所を、手元の git だけで調べて分ける（docs/ccc2-base-sync.md）。
//!
//! - 衝突の場所: `git merge-tree --write-tree`（diff3 の印）の結果の tree を読む。作業ディレクトリは使わない
//! - 誰が変えたか: 分岐の時点から両側の先頭までの、そのファイルを変えたコミット（件名の `#<番号>` を PR、`Epic #<番号>` を Epic とみなす）
//! - 分け: 機械的に直せるもの（import の並び・整形・両方の足し合わせ）／意味を判断するもの／消された・移されたファイル

use super::{GitError, Repo, Result};
use serde::{Deserialize, Serialize};

/// 衝突の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// 機械的に直せる（import の並び・整形・両方の足し合わせ）
    Mechanical,
    /// 意味を判断する（同じ箇所を両方が違う向きに変えた）
    Semantic,
    /// 消された・移されたファイルへの変更
    Removed,
}

impl ConflictKind {
    pub fn label(self) -> &'static str {
        match self {
            ConflictKind::Mechanical => "機械的に直せる",
            ConflictKind::Semantic => "意味の判断が要る",
            ConflictKind::Removed => "消された・移されたファイル",
        }
    }
}

/// 変えたコミット（件名と、件名から読んだ PR・Epic の番号）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touch {
    /// 短いコミットの名前
    pub commit: String,
    pub subject: String,
    pub pr: Option<i64>,
    pub epic: Option<i64>,
}

impl Touch {
    /// 「PR #50 の 1234567『件名』」のような短い説明。
    pub fn label(&self) -> String {
        let who = match (self.pr, self.epic) {
            (Some(p), _) => format!("PR #{p} の "),
            (None, Some(e)) => format!("Epic #{e} の "),
            _ => String::new(),
        };
        let s: String = self.subject.chars().take(60).collect();
        format!("{who}{}「{s}」", self.commit)
    }
}

/// 1 つの衝突の箇所。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// 合わせた結果の中の行（1 から。衝突の印の始まり）
    pub line: usize,
    /// その箇所を囲む関数・型など（見つかれば）
    pub context: Option<String>,
    pub kind: ConflictKind,
    /// 分けた理由（「import の並び」など）
    pub why: String,
}

/// 1 つのファイルの見立て。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTriage {
    pub path: String,
    /// ファイル全体の種類（箇所の中で一番重いもの）
    pub kind: ConflictKind,
    /// 消された・移されたときの説明（「base 側で消された」「base 側で x へ移された」など）
    pub removed: Option<String>,
    pub hunks: Vec<Hunk>,
    /// base 側でこのファイルを変えたコミット（新しい順・最大 5）
    pub base_touches: Vec<Touch>,
    /// こちら側でこのファイルを変えたコミット（新しい順・最大 5）
    pub ours_touches: Vec<Touch>,
    /// 直す向きの案
    pub suggestion: String,
}

/// 衝突の見立て。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triage {
    /// base の名前（「GitHub の main」など。表示用）
    pub base_label: String,
    /// こちら側の名前（ブランチの名前）
    pub ours_label: String,
    pub base_rev: String,
    pub ours_rev: String,
    pub merge_base: String,
    pub files: Vec<FileTriage>,
    /// 人間に決めてもらうことの候補
    pub decisions: Vec<String>,
}

impl Triage {
    pub fn count(&self, k: ConflictKind) -> usize {
        self.files.iter().filter(|f| f.kind == k).count()
    }

    /// 意味の判断が要る・消された・移されたファイルがあるか（人間が決めることがあるか）。
    pub fn needs_human(&self) -> bool {
        !self.decisions.is_empty()
    }

    /// 1 行の要約（「衝突 3 ファイル: 機械的 1・意味の判断 1・消された・移された 1」）。
    pub fn summary(&self) -> String {
        format!(
            "衝突 {} ファイル（機械的に直せる {}・意味の判断が要る {}・消された・移された {}）",
            self.files.len(),
            self.count(ConflictKind::Mechanical),
            self.count(ConflictKind::Semantic),
            self.count(ConflictKind::Removed)
        )
    }

    /// 知らせ・Epic の goal・承認の窓に出す文（Markdown の箇条書き）。
    pub fn text(&self) -> String {
        let mut s = format!(
            "衝突の見立て（{} と {} を合わせたとき。分岐の時点 {}）: {}\n",
            self.base_label,
            self.ours_label,
            short(&self.merge_base),
            self.summary()
        );
        for f in &self.files {
            s.push_str(&format!("- {}【{}】", f.path, f.kind.label()));
            if let Some(r) = &f.removed {
                s.push_str(&format!(" {r}"));
            }
            s.push('\n');
            for h in &f.hunks {
                s.push_str(&format!(
                    "  - {} 行目{}: {}（{}）\n",
                    h.line,
                    h.context
                        .as_deref()
                        .map(|c| format!("（{c}）"))
                        .unwrap_or_default(),
                    h.kind.label(),
                    h.why
                ));
            }
            s.push_str(&format!("  - base 側: {}\n", touches(&f.base_touches)));
            s.push_str(&format!("  - こちら側: {}\n", touches(&f.ours_touches)));
            s.push_str(&format!("  - 直す向きの案: {}\n", f.suggestion));
        }
        if !self.decisions.is_empty() {
            s.push_str("人間が決めることの候補:\n");
            for d in &self.decisions {
                s.push_str(&format!("- {d}\n"));
            }
        }
        s
    }
}

fn touches(t: &[Touch]) -> String {
    if t.is_empty() {
        return "（見つかりません）".into();
    }
    t.iter().map(Touch::label).collect::<Vec<_>>().join("、")
}

fn short(rev: &str) -> &str {
    &rev[..rev.len().min(10)]
}

/// 件名から PR の番号を読む（「(#50)」「Merge pull request #50」「#50」の最後のもの。Epic #n は除く）。
pub fn pr_of(subject: &str) -> Option<i64> {
    let mut found = None;
    let b = subject.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'#' {
            let digits: String = subject[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            let before = subject[..i].trim_end();
            let is_epic = before.ends_with("Epic") || before.ends_with("Task");
            if !digits.is_empty() && !is_epic {
                found = digits.parse().ok();
            }
        }
        i += 1;
    }
    found
}

/// 件名・本文から Epic の番号を読む（「Epic #229」）。
pub fn epic_of(text: &str) -> Option<i64> {
    let i = text.find("Epic #")?;
    text[i + 6..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

/// diff3 の印で区切った 1 つの衝突。
struct Region {
    line: usize,
    ours: Vec<String>,
    base: Vec<String>,
    theirs: Vec<String>,
}

/// 衝突の印の付いた中身から、衝突の箇所を取り出す。
fn regions(text: &str) -> Vec<Region> {
    #[derive(PartialEq)]
    enum At {
        Out,
        Ours,
        Base,
        Theirs,
    }
    let mut out = vec![];
    let mut at = At::Out;
    let mut cur = Region {
        line: 0,
        ours: vec![],
        base: vec![],
        theirs: vec![],
    };
    for (i, l) in text.lines().enumerate() {
        match at {
            At::Out if l.starts_with("<<<<<<<") => {
                cur = Region {
                    line: i + 1,
                    ours: vec![],
                    base: vec![],
                    theirs: vec![],
                };
                at = At::Ours;
            }
            At::Out => {}
            _ if l.starts_with("|||||||") && at == At::Ours => at = At::Base,
            _ if l.starts_with("=======") && at != At::Theirs => at = At::Theirs,
            _ if l.starts_with(">>>>>>>") && at == At::Theirs => {
                out.push(std::mem::replace(
                    &mut cur,
                    Region {
                        line: 0,
                        ours: vec![],
                        base: vec![],
                        theirs: vec![],
                    },
                ));
                at = At::Out;
            }
            At::Ours => cur.ours.push(l.to_string()),
            At::Base => cur.base.push(l.to_string()),
            At::Theirs => cur.theirs.push(l.to_string()),
        }
    }
    out
}

/// import・use の行か（並びの衝突の見分け）。
fn is_import(l: &str) -> bool {
    let t = l.trim_start();
    [
        "use ",
        "pub use ",
        "import ",
        "from ",
        "#include",
        "require(",
        "mod ",
        "pub mod ",
        "extern crate ",
    ]
    .iter()
    .any(|p| t.starts_with(p))
        || t.starts_with("const ") && t.contains("require(")
}

fn squash(v: &[String]) -> String {
    v.iter()
        .flat_map(|l| l.chars())
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// `small` の行が、順を保って `big` に含まれるか。
fn subseq(small: &[String], big: &[String]) -> bool {
    let mut it = big.iter();
    small.iter().all(|s| it.any(|b| b == s))
}

/// 衝突の箇所を分ける。
fn classify(r: &Region) -> (ConflictKind, String) {
    let nonempty = |v: &[String]| -> Vec<String> {
        v.iter().filter(|l| !l.trim().is_empty()).cloned().collect()
    };
    let (o, b, t) = (nonempty(&r.ours), nonempty(&r.base), nonempty(&r.theirs));
    if squash(&r.ours) == squash(&r.theirs) {
        return (
            ConflictKind::Mechanical,
            "空白・改行だけが違う（整形）".into(),
        );
    }
    let all = o.iter().chain(&b).chain(&t);
    if !o.is_empty() && !t.is_empty() && all.clone().all(|l| is_import(l)) {
        return (ConflictKind::Mechanical, "import・use の並び".into());
    }
    if subseq(&b, &o) && subseq(&b, &t) {
        return (
            ConflictKind::Mechanical,
            "両方が同じ場所に足しただけ（両方を残せば済む見込み）".into(),
        );
    }
    (
        ConflictKind::Semantic,
        "同じ箇所を両方が違う向きに変えた".into(),
    )
}

/// 衝突の行より前で、一番近い関数・型などの行。
fn context_of(text: &str, line: usize) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let keys = [
        "fn ",
        "def ",
        "function ",
        "class ",
        "impl ",
        "struct ",
        "enum ",
        "trait ",
        "func ",
        "interface ",
        "type ",
        "export ",
        "#",
    ];
    for l in lines[..line.saturating_sub(1).min(lines.len())]
        .iter()
        .rev()
    {
        if l.starts_with("<<<<<<<")
            || l.starts_with(">>>>>>>")
            || l.starts_with("=======")
            || l.starts_with("|||||||")
        {
            continue;
        }
        let t = l.trim_start();
        let words: Vec<&str> = t.split_whitespace().collect();
        let hit = keys.iter().any(|k| {
            let k = k.trim_end();
            words.iter().take(4).any(|w| *w == k)
                || (k == "#" && t.starts_with('#') && !t.starts_with("#[") && !t.starts_with("#!"))
        });
        if hit {
            let s: String = t.chars().take(80).collect();
            return Some(s.trim_end_matches('{').trim().to_string());
        }
    }
    None
}

impl Repo {
    /// `base` と `ours` を合わせたときの衝突の見立て。衝突しなければ None。
    /// 合わせた結果は作るだけで、どこの ref にも作業ディレクトリにも書かない。
    pub fn conflict_triage(
        &self,
        base: &str,
        ours: &str,
        base_label: &str,
        ours_label: &str,
    ) -> Result<Option<Triage>> {
        let base_rev = self.rev(base)?;
        let ours_rev = self.rev(ours)?;
        let mb = self.merge_base(&base_rev, &ours_rev)?;
        let out = self.run(
            &[
                "-c",
                "merge.conflictStyle=diff3",
                "-c",
                "core.quotePath=false",
                "merge-tree",
                "--write-tree",
                "--merge-base",
                &mb,
                &base_rev,
                &ours_rev,
            ],
            &[],
        )?;
        match out.code {
            0 => return Ok(None),
            1 => {}
            _ => return Err(GitError(format!("merge-tree: {}", out.stderr.trim()))),
        }
        let mut lines = out.stdout.lines();
        let tree = lines.next().unwrap_or("").trim().to_string();
        // 衝突したファイルの段（1: 分岐の時点・2: base 側・3: こちら側）
        let mut stages: Vec<(String, Vec<u8>)> = vec![];
        for l in lines.by_ref() {
            if l.is_empty() {
                break;
            }
            let Some((meta, path)) = l.split_once('\t') else {
                continue;
            };
            let stage: u8 = meta
                .split_whitespace()
                .nth(2)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            match stages.iter_mut().find(|(p, _)| p == path) {
                Some((_, v)) => v.push(stage),
                None => stages.push((path.to_string(), vec![stage])),
            }
        }
        // base 側で名前が変わったファイル（古い名前 → 新しい名前）
        let renames: Vec<(String, String)> = self
            .git(&[
                "-c",
                "core.quotePath=false",
                "diff",
                "-M",
                "--name-status",
                &mb,
                &base_rev,
            ])?
            .lines()
            .filter(|l| l.starts_with('R'))
            .filter_map(|l| {
                let mut p = l.split('\t').skip(1);
                Some((p.next()?.to_string(), p.next()?.to_string()))
            })
            .collect();
        let mut files = vec![];
        let mut decisions = vec![];
        for (path, st) in stages {
            let has = |n: u8| st.contains(&n);
            let base_t = self.touches(&mb, &base_rev, &path)?;
            let ours_t = self.touches(&mb, &ours_rev, &path)?;
            let who = |t: &[Touch]| {
                t.first()
                    .map(|x| x.label())
                    .unwrap_or_else(|| "（不明）".into())
            };
            let (kind, removed, hunks, suggestion) = if !has(2) || !has(3) {
                let removed = if !has(2) {
                    match renames.iter().find(|(o, _)| *o == path) {
                        Some((_, to)) => format!("base 側で {to} へ移された"),
                        None => "base 側で消された".into(),
                    }
                } else {
                    "こちら側で消した（base 側は変えている）".into()
                };
                let sug = if !has(2) {
                    match renames.iter().find(|(o, _)| *o == path) {
                        Some((_, to)) => {
                            format!("こちらの変更を移った先の {to} に移す（中身を確かめて当て直す）")
                        }
                        None => "こちらの変更が要るか確かめ、要るなら base 側で代わりになった場所へ移し、要らなければ捨てる".into(),
                    }
                } else {
                    "base 側の変更を取り込むか、消したままにするかを確かめる".into()
                };
                decisions.push(format!(
                    "{path}: {removed}。base 側（{}）に対し、こちら側（{}）の変更をどう扱うか",
                    who(&base_t),
                    who(&ours_t)
                ));
                (ConflictKind::Removed, Some(removed), vec![], sug)
            } else {
                let text = self
                    .run(&["cat-file", "-p", &format!("{tree}:{path}")], &[])?
                    .stdout;
                let mut hunks = vec![];
                for r in regions(&text) {
                    let (k, why) = classify(&r);
                    hunks.push(Hunk {
                        line: r.line,
                        context: context_of(&text, r.line),
                        kind: k,
                        why,
                    });
                }
                if hunks.is_empty() {
                    // 中身の印が無い衝突（モードの違い・両方で足した同じ名前のファイルなど）
                    hunks.push(Hunk {
                        line: 1,
                        context: None,
                        kind: ConflictKind::Semantic,
                        why: if has(1) {
                            "中身以外（モードなど）の衝突".into()
                        } else {
                            "両方が同じ名前のファイルを足した".into()
                        },
                    });
                }
                let kind = if hunks.iter().any(|h| h.kind == ConflictKind::Semantic) {
                    ConflictKind::Semantic
                } else {
                    ConflictKind::Mechanical
                };
                let sug = if kind == ConflictKind::Semantic {
                    format!(
                        "base 側（{}）をすでに入った正として残し、その上にこちら側（{}）の意図を載せ直す",
                        who(&base_t),
                        who(&ours_t)
                    )
                } else {
                    "両方の変更を残して並べ直す（意味は変わらない見込み）".into()
                };
                for h in hunks.iter().filter(|h| h.kind == ConflictKind::Semantic) {
                    decisions.push(format!(
                        "{path}:{}{}: base 側（{}）とこちら側（{}）が違う向きに変えている。どちらの向きを採るか（両方を生かせるか）",
                        h.line,
                        h.context
                            .as_deref()
                            .map(|c| format!("（{c}）"))
                            .unwrap_or_default(),
                        who(&base_t),
                        who(&ours_t)
                    ));
                }
                (kind, None, hunks, sug)
            };
            files.push(FileTriage {
                path,
                kind,
                removed,
                hunks,
                base_touches: base_t,
                ours_touches: ours_t,
                suggestion,
            });
        }
        Ok(Some(Triage {
            base_label: base_label.into(),
            ours_label: ours_label.into(),
            base_rev,
            ours_rev,
            merge_base: mb,
            files,
            decisions,
        }))
    }

    /// `from..to` で `path` を変えたコミット（新しい順・最大 5）。
    fn touches(&self, from: &str, to: &str, path: &str) -> Result<Vec<Touch>> {
        let out = self.git(&[
            "log",
            "-n",
            "5",
            "--format=%h%x1f%s%x1f%b%x1e",
            &format!("{from}..{to}"),
            "--",
            path,
        ])?;
        Ok(out
            .split('\x1e')
            .filter_map(|rec| {
                let mut p = rec.trim_start_matches('\n').splitn(3, '\x1f');
                let commit = p.next()?.trim().to_string();
                if commit.is_empty() {
                    return None;
                }
                let subject = p.next().unwrap_or("").to_string();
                let body = p.next().unwrap_or("");
                Some(Touch {
                    pr: pr_of(&subject),
                    epic: epic_of(&subject).or_else(|| epic_of(body)),
                    commit,
                    subject,
                })
            })
            .collect())
    }

    /// `from..to` のコミットの数（first-parent ではなく、すべて）。
    pub fn count_commits(&self, from: &str, to: &str) -> Result<usize> {
        Ok(self
            .git(&["rev-list", "--count", &format!("{from}..{to}")])?
            .trim()
            .parse()
            .unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Stdio};

    fn git(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn commit(dir: &Path, files: &[(&str, Option<&str>)], msg: &str) {
        for (f, c) in files {
            match c {
                Some(c) => {
                    if let Some(p) = Path::new(f).parent() {
                        fs::create_dir_all(dir.join(p)).unwrap();
                    }
                    fs::write(dir.join(f), c).unwrap()
                }
                None => git(dir, &["rm", "-q", f]),
            }
        }
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", msg]);
    }

    #[test]
    fn reads_pr_and_epic_numbers_from_subjects() {
        assert_eq!(pr_of("相関図の直し (#50)"), Some(50));
        assert_eq!(pr_of("Merge pull request #49 from x/y"), Some(49));
        assert_eq!(pr_of("何かの直し（Epic #229）"), None);
        assert_eq!(epic_of("何かの直し（Epic #229）: 説明"), Some(229));
        assert_eq!(pr_of("ただの件名"), None);
    }

    /// 架空のリポジトリで、3 種類の衝突（機械的・意味・消された）を作って見立てる。
    #[test]
    fn triage_splits_mechanical_semantic_and_removed_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        git(d, &["init", "-q", "-b", "main"]);
        commit(
            d,
            &[
                ("src/lib.rs", Some("use a;\nuse c;\n\nfn f() {}\n")),
                (
                    "src/chart.rs",
                    Some("fn draw() {\n    let w = 10;\n    paint(w);\n}\n"),
                ),
                ("src/old.rs", Some("fn old() {\n    1\n}\n")),
                ("README.md", Some("# 架空の例\n\nはじめに\n")),
            ],
            "はじめ",
        );
        git(d, &["checkout", "-q", "-b", "feat/x"]);
        // こちら側（Epic #7 の直し）
        commit(
            d,
            &[
                ("src/lib.rs", Some("use a;\nuse b;\nuse c;\n\nfn f() {}\n")),
                (
                    "src/chart.rs",
                    Some("fn draw() {\n    let w = 20;\n    paint(w);\n}\n"),
                ),
                ("src/old.rs", Some("fn old() {\n    2\n}\n")),
                ("README.md", Some("# 架空の例\n\nはじめに\nこちらの説明\n")),
            ],
            "架空の機能を足す（Epic #7）",
        );
        git(d, &["checkout", "-q", "main"]);
        // base 側（GitHub で入った PR #50）
        commit(
            d,
            &[
                ("src/lib.rs", Some("use a;\nuse aa;\nuse c;\n\nfn f() {}\n")),
                (
                    "src/chart.rs",
                    Some("fn draw() {\n    let w = scale(10);\n    paint(w);\n}\n"),
                ),
                ("src/old.rs", None),
                ("README.md", Some("# 架空の例\n\nはじめに\nbase の説明\n")),
            ],
            "相関図の直し (#50)",
        );
        let repo = Repo::discover(d).unwrap();
        let t = repo
            .conflict_triage("main", "feat/x", "GitHub の main", "feat/x")
            .unwrap()
            .expect("衝突する");
        let get = |p: &str| t.files.iter().find(|f| f.path == p).unwrap();
        assert_eq!(get("src/lib.rs").kind, ConflictKind::Mechanical);
        assert!(get("src/lib.rs").hunks[0].why.contains("import"));
        assert_eq!(get("README.md").kind, ConflictKind::Mechanical);
        let chart = get("src/chart.rs");
        assert_eq!(chart.kind, ConflictKind::Semantic);
        assert_eq!(chart.hunks[0].context.as_deref(), Some("fn draw()"));
        assert_eq!(chart.base_touches[0].pr, Some(50));
        assert_eq!(chart.ours_touches[0].epic, Some(7));
        let old = get("src/old.rs");
        assert_eq!(old.kind, ConflictKind::Removed);
        assert_eq!(old.removed.as_deref(), Some("base 側で消された"));
        // 人間が決めること: 意味の判断の箇所と、消されたファイル
        assert_eq!(t.decisions.len(), 2, "{:?}", t.decisions);
        assert!(t.decisions.iter().any(|d| d.starts_with("src/chart.rs:")));
        let text = t.text();
        assert!(text.contains("PR #50 の"), "{text}");
        assert!(text.contains("Epic #7 の"), "{text}");
        assert!(text.contains("人間が決めることの候補"), "{text}");
        // 報告に載せる例（cargo test -- --nocapture で見られる）
        println!("{text}");
        // 衝突しなければ None
        assert!(
            repo.conflict_triage("main", "main", "a", "b")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn moved_file_is_reported_with_its_new_place() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        git(d, &["init", "-q", "-b", "main"]);
        commit(d, &[("a.txt", Some("1\n2\n3\n4\n5\n6\n7\n8\n"))], "はじめ");
        git(d, &["checkout", "-q", "-b", "feat"]);
        commit(d, &[("a.txt", Some("1\n2\nX\n4\n5\n6\n7\n8\n"))], "こちら");
        git(d, &["checkout", "-q", "main"]);
        git(d, &["mv", "a.txt", "b.txt"]);
        git(d, &["commit", "-q", "-m", "移す (#3)"]);
        commit(
            d,
            &[("b.txt", Some("1\n2\nY\n4\n5\n6\n7\n8\n"))],
            "変える (#4)",
        );
        let repo = Repo::discover(d).unwrap();
        let t = repo
            .conflict_triage("main", "feat", "main", "feat")
            .unwrap()
            .expect("衝突する");
        // 移したことは git が追い、移った先での中身の衝突として出る
        assert_eq!(t.files.len(), 1, "{t:?}");
        assert_eq!(t.files[0].path, "b.txt");
        assert_eq!(t.files[0].kind, ConflictKind::Semantic);
    }
}
