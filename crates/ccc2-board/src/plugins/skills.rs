//! 呼んだときだけ使う skill（`load` が `on-demand` の plugin の skill。docs/ccc2-profile-skills-design.md 4.3・4.4）と、
//! 束に入る plugin の skill の一覧（入力欄の「skill」ボタンの一覧。Epic #272）。
//!
//! - 索引: アカウントで `on-demand` の plugin の skill の一覧。本体は登録一覧の本体（`~/.ccc2/plugins/imported/...`）を指す。写しは作らない
//! - 差し込む文: 「/skill:名前」を、SKILL.md の読み先を書いた 1〜2 行の文に置き換える（入力欄・Epic Agent へ渡す文）
//! - SKILL.md の frontmatter を読む・書き換える小さな道具（description を読む。name-only の写しで description を「-」にする）

use super::bundle::enabled_by_claude;
use super::inspect::manifest;
use super::{Agent, Catalog, CatalogEntry, Load, Selection, Target, Usable, Use, usable};
use crate::Level;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// 呼んだときだけ使う skill の 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub struct SkillEntry {
    /// skill の名前（skills/ の下のディレクトリの名前）
    pub name: String,
    /// plugin の名前（plugin.json の name。無ければ登録一覧の名前）。`plugin:skill` の形に使う
    pub plugin: String,
    /// plugin の id（`name@marketplace`）
    pub plugin_id: String,
    pub version: String,
    /// skill のディレクトリの絶対パス（中に SKILL.md がある）
    pub dir: PathBuf,
    /// frontmatter の description（無ければ空）
    pub description: String,
    /// 出す先（どの入力欄の候補に出すか）
    pub to: Target,
    /// plugin の読み込み方（`on-demand` は「/skill:」の置き換えで、ほかは claude の `/plugin:名前` で呼ぶ）
    pub load: Load,
}

impl SkillEntry {
    /// `plugin:skill` の形の名前。
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.plugin, self.name)
    }
}

/// アカウント（レベル `level`）で `on-demand` として使う plugin（選びの順。`(選び, 登録一覧の 1 件)`）。
/// レベルの決まりは束と同じ（アカウントより高いレベルの plugin・本体が無いもの・claude の /plugin でも有効なものは除く）。
/// hooks などがあって束に入るもの（bundle.rs）も除く。
fn on_demand_plugins(
    root: &Path,
    account_dir: &Path,
    level: Level,
) -> Result<Vec<(Use, CatalogEntry)>, String> {
    let catalog = Catalog::load(root)?;
    let sel = Selection::load(account_dir)?;
    let enabled = enabled_by_claude(account_dir);
    let mut out = vec![];
    for u in sel.plugins.iter().filter(|u| u.load == Load::OnDemand) {
        if enabled.contains(&u.id) {
            continue;
        }
        let Usable::Yes(e) = usable(&catalog, u, level) else {
            continue;
        };
        if !super::on_demand_blockers(&e.path).is_empty() {
            continue;
        }
        out.push((u.clone(), e.clone()));
    }
    Ok(out)
}

/// アカウントで `on-demand` の plugin の本体のディレクトリ（エージェントに読む許可を足す。設計 4.4）。
pub fn on_demand_plugin_dirs(
    root: &Path,
    account_dir: &Path,
    level: Level,
) -> Result<Vec<PathBuf>, String> {
    Ok(on_demand_plugins(root, account_dir, level)?
        .into_iter()
        .map(|(_, e)| e.path)
        .collect())
}

/// アカウント（レベル `level`）で `on-demand` の plugin の skill の一覧（plugin の選びの順、plugin の中は名前の順）。
/// どの plugin を出すかは `on_demand_plugins` の決まり（束と同じレベルの決まり）。
pub fn on_demand_skills(
    root: &Path,
    account_dir: &Path,
    level: Level,
) -> Result<Vec<SkillEntry>, String> {
    let mut out = vec![];
    for (u, e) in on_demand_plugins(root, account_dir, level)? {
        let plugin = manifest(&e.path)
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| e.name.clone());
        out.extend(skills_in(
            &e.path,
            &plugin,
            &e.key(),
            &e.version,
            u.to,
            Load::OnDemand,
        ));
    }
    Ok(out)
}

/// エージェントの種類 `agent` の束に入る（常に読み込む・名前だけ）plugin の skill の一覧（束の順、plugin の中は名前の順）。
/// どの plugin が入るかは束を作るときと同じ（`bundle::pick`）。claude の `/plugin名:skill名` で呼べる。
pub fn bundled_skills(
    root: &Path,
    account_dir: &Path,
    level: Level,
    agent: Agent,
) -> Result<Vec<SkillEntry>, String> {
    let (picked, _) = super::bundle::pick(root, account_dir, level, agent)?;
    let to = match agent {
        Agent::Main => Target::Main,
        Agent::Worker => Target::Worker,
    };
    Ok(picked
        .iter()
        .filter(|p| p.load != Load::OnDemand)
        .flat_map(|p| {
            let version = p
                .rel
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            skills_in(&p.path, &p.name, &p.id, &version, to, p.load)
        })
        .collect())
}

/// plugin の本体 `path` の skills/ の下の skill（名前の順。SKILL.md の無いもの・`.` で始まるものは除く）。
fn skills_in(
    path: &Path,
    plugin: &str,
    plugin_id: &str,
    version: &str,
    to: Target,
    load: Load,
) -> Vec<SkillEntry> {
    let Ok(rd) = std::fs::read_dir(path.join("skills")) else {
        return vec![];
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|x| x.path())
        .filter(|p| p.join("SKILL.md").is_file())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|d| {
            let md = std::fs::read_to_string(d.join("SKILL.md")).unwrap_or_default();
            SkillEntry {
                name: d
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                plugin: plugin.to_string(),
                plugin_id: plugin_id.to_string(),
                version: version.to_string(),
                dir: d,
                description: frontmatter_description(&md).unwrap_or_default(),
                to,
                load,
            }
        })
        .collect()
}

/// 「/skill:名前」を置き換える文（設計 4.3 の 3）。
pub fn skill_invocation_text(e: &SkillEntry) -> String {
    let ver = if e.version.is_empty() {
        String::new()
    } else {
        format!(" {}", e.version)
    };
    format!(
        "[skill {}（{}{ver}）] 手順は {}/SKILL.md 。まずこれを読んで従う。scripts/ などの相対パスは、この SKILL.md のあるディレクトリが基点。",
        e.name,
        e.plugin_id,
        e.dir.display()
    )
}

/// 名前（skill の名前か `plugin:skill`）で探す。skill の名前だけで複数の plugin にあれば None（決められない）。
pub fn find_skill<'a>(index: &'a [SkillEntry], name: &str) -> Option<&'a SkillEntry> {
    if let Some(e) = index.iter().find(|e| e.qualified() == name) {
        return Some(e);
    }
    let mut it = index.iter().filter(|e| e.name == name);
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')
}

/// 文の中の「/skill:名前」を `skill_invocation_text` の文に置き換える。置き換えなかった名前（見つからない・
/// 複数の plugin にあって決められない）を出てきた順に返す（同じ名前は 1 度だけ）。
/// 「/skill:」は行頭・空白の後・英数字でない文字（「。」「（」など）の後のものだけを見る（パスや URL の中は置き換えない）。
pub fn expand_skill_refs(text: &str, index: &[SkillEntry]) -> (String, Vec<String>) {
    const MARK: &str = "/skill:";
    let mut out = String::with_capacity(text.len());
    let mut missing: Vec<String> = vec![];
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(i) = rest.find(MARK) {
        let before = &rest[..i];
        let p = before.chars().next_back().or(prev);
        out.push_str(before);
        let after = &rest[i + MARK.len()..];
        let len = after
            .char_indices()
            .find(|(_, c)| !name_char(*c))
            .map(|(k, _)| k)
            .unwrap_or(after.len());
        // 名前の後ろの「:」は文の区切りとみなす（「/skill:pptx: …」）
        let name = after[..len].trim_end_matches(':');
        let at_boundary = match p {
            None => true,
            Some(c) => {
                c.is_whitespace()
                    || !(c.is_ascii() && (c.is_ascii_alphanumeric() || "/._-:~".contains(c)))
            }
        };
        if !at_boundary || name.is_empty() {
            out.push_str(MARK);
            prev = Some(':');
            rest = after;
            continue;
        }
        match find_skill(index, name) {
            Some(e) => out.push_str(&skill_invocation_text(e)),
            None => {
                out.push_str(MARK);
                out.push_str(name);
                if !missing.iter().any(|m| m == name) {
                    missing.push(name.to_string());
                }
            }
        }
        prev = name.chars().next_back().or(Some(':'));
        rest = &after[name.len()..];
    }
    out.push_str(rest);
    (out, missing)
}

/// SKILL.md の frontmatter（先頭の `---` から次の `---` まで）の行と、本文の始まりの位置。
fn frontmatter(md: &str) -> Option<(Vec<&str>, usize)> {
    let mut lines = md.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut pos = first.len();
    let mut fm = vec![];
    for l in lines {
        pos += l.len();
        if l.trim_end() == "---" {
            return Some((fm, pos));
        }
        fm.push(l);
    }
    None
}

/// frontmatter の `key:` の行から始まる項目の範囲（行の番号。続きの字下げした行・空行を含む）。
fn item_range(fm: &[&str], key: &str) -> Option<(usize, usize)> {
    let start = fm
        .iter()
        .position(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with(':')))?;
    let mut end = start + 1;
    while end < fm.len() {
        let l = fm[end];
        if l.trim().is_empty() || l.starts_with(' ') || l.starts_with('\t') {
            end += 1;
        } else {
            break;
        }
    }
    // 終わりの空行は項目に含めない
    while end > start + 1 && fm[end - 1].trim().is_empty() {
        end -= 1;
    }
    Some((start, end))
}

/// frontmatter の description（YAML の 1 行・引用符・複数行（`|`・`>`・字下げした続き）を読む）。
pub fn frontmatter_description(md: &str) -> Option<String> {
    let (fm, _) = frontmatter(md)?;
    let (s, e) = item_range(&fm, "description")?;
    let head = fm[s]["description".len()..]
        .trim_start()
        .trim_start_matches(':')
        .trim();
    let cont: Vec<&str> = fm[s + 1..e].iter().map(|l| l.trim()).collect();
    let text = if let Some(style) = head.chars().next().filter(|c| *c == '|' || *c == '>') {
        let sep = if style == '|' { "\n" } else { " " };
        let mut v: Vec<&str> = cont;
        while v.last().is_some_and(|l| l.is_empty()) {
            v.pop();
        }
        if style == '|' {
            v.join(sep)
        } else {
            // 折りたたみ: 空行は改行、ほかは空白でつなぐ
            let mut s = String::new();
            for l in v {
                if l.is_empty() {
                    s.push('\n');
                } else {
                    if !s.is_empty() && !s.ends_with('\n') {
                        s.push(' ');
                    }
                    s.push_str(l);
                }
            }
            s
        }
    } else {
        let mut parts = vec![head];
        parts.extend(cont.into_iter().filter(|l| !l.is_empty()));
        let joined = parts.join(" ");
        let j = joined.trim();
        if j.len() >= 2
            && ((j.starts_with('"') && j.ends_with('"'))
                || (j.starts_with('\'') && j.ends_with('\'')))
        {
            let inner = &j[1..j.len() - 1];
            if j.starts_with('"') {
                inner.replace("\\\"", "\"").replace("\\n", "\n")
            } else {
                inner.replace("''", "'")
            }
        } else {
            j.to_string()
        }
    };
    Some(text.trim().to_string())
}

/// SKILL.md の frontmatter の description を「-」にしたもの（ほかの行と本文はそのまま。name-only の写しに使う）。
/// description が無ければ frontmatter に足す。frontmatter が無ければ作る。
pub fn with_dash_description(md: &str) -> String {
    const DASH: &str = "description: \"-\"\n";
    let Some((fm, body)) = frontmatter(md) else {
        return format!("---\n{DASH}---\n{md}");
    };
    let first = md.split_inclusive('\n').next().unwrap_or("---\n");
    let mut out = String::from(first);
    match item_range(&fm, "description") {
        Some((s, e)) => {
            for l in &fm[..s] {
                out.push_str(l);
            }
            out.push_str(DASH);
            for l in &fm[e..] {
                out.push_str(l);
            }
        }
        None => {
            for l in &fm {
                out.push_str(l);
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(DASH);
        }
    }
    // 閉じの `---` の行と本文
    let close_start = first.len() + fm.iter().map(|l| l.len()).sum::<usize>();
    out.push_str(&md[close_start..body]);
    out.push_str(&md[body..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, plugin: &str) -> SkillEntry {
        SkillEntry {
            name: name.into(),
            plugin: plugin.into(),
            plugin_id: format!("{plugin}@acme-market"),
            version: "1.2.0".into(),
            dir: PathBuf::from(format!(
                "/r/plugins/imported/acme-market/{plugin}/1.2.0/skills/{name}"
            )),
            description: String::new(),
            to: Target::Both,
            load: Load::OnDemand,
        }
    }

    #[test]
    fn reads_descriptions_in_yaml_forms() {
        let d = |md: &str| frontmatter_description(md);
        assert_eq!(
            d("---\nname: a\ndescription: 一行の説明\n---\n本文").as_deref(),
            Some("一行の説明")
        );
        assert_eq!(
            d("---\ndescription: \"引用: あり\"\n---\n").as_deref(),
            Some("引用: あり")
        );
        assert_eq!(
            d("---\ndescription: 'it''s'\n---\n").as_deref(),
            Some("it's")
        );
        assert_eq!(
            d("---\ndescription: >\n  折りたたむ\n  説明\nname: a\n---\n").as_deref(),
            Some("折りたたむ 説明")
        );
        assert_eq!(
            d("---\ndescription: |\n  1 行目\n  2 行目\n\nname: a\n---\n").as_deref(),
            Some("1 行目\n2 行目")
        );
        assert_eq!(
            d("---\ndescription: 続きの\n  ある説明\n---\n").as_deref(),
            Some("続きの ある説明")
        );
        assert_eq!(d("---\nname: a\n---\n"), None);
        assert_eq!(d("frontmatter なし"), None);
        // description_x のような別の項目を読み違えない
        assert_eq!(d("---\ndescription_x: x\n---\n"), None);
    }

    #[test]
    fn dash_description_keeps_other_lines_and_body() {
        let md = "---\nname: acme-a\ndescription: >\n  長い\n  説明\nallowed-tools: Read\n---\n本文\n---\n続き\n";
        let out = with_dash_description(md);
        assert_eq!(
            out,
            "---\nname: acme-a\ndescription: \"-\"\nallowed-tools: Read\n---\n本文\n---\n続き\n"
        );
        assert_eq!(frontmatter_description(&out).as_deref(), Some("-"));
        assert_eq!(
            with_dash_description("---\nname: a\n---\nx"),
            "---\nname: a\ndescription: \"-\"\n---\nx"
        );
        assert_eq!(
            with_dash_description("本文だけ"),
            "---\ndescription: \"-\"\n---\n本文だけ"
        );
    }

    #[test]
    fn expands_skill_refs_and_reports_missing_names() {
        let idx = vec![
            entry("pptx", "acme-docs"),
            entry("lint", "acme-a"),
            entry("lint", "acme-b"),
        ];
        let text = skill_invocation_text(&idx[0]);
        assert_eq!(
            text,
            "[skill pptx（acme-docs@acme-market 1.2.0）] 手順は /r/plugins/imported/acme-market/acme-docs/1.2.0/skills/pptx/SKILL.md 。まずこれを読んで従う。scripts/ などの相対パスは、この SKILL.md のあるディレクトリが基点。"
        );
        let (out, missing) = expand_skill_refs(
            "/skill:pptx で作る。\nEpic を作って。/skill:acme-docs:pptx を使う /skill:nope /skill:lint /skill:acme-b:lint: 終わり",
            &idx,
        );
        assert!(out.starts_with(&format!("{text} で作る。\n")), "{out}");
        assert!(
            out.contains(&format!(
                "Epic を作って。{text} を使う /skill:nope /skill:lint "
            )),
            "{out}"
        );
        assert!(out.ends_with(": 終わり"), "{out}");
        assert!(
            out.contains("[skill lint（acme-b@acme-market 1.2.0）]"),
            "{out}"
        );
        assert_eq!(missing, vec!["nope".to_string(), "lint".to_string()]);
        // パスや URL の中は置き換えない
        let src = "https://x.example/skill:pptx a/skill:pptx";
        assert_eq!(expand_skill_refs(src, &idx), (src.to_string(), vec![]));
    }
}
