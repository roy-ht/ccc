//! profile の skill（`profile/skills/<名前>/SKILL.md`）の一覧と、一覧への出し方（docs/ccc2-profile-skills-design.md 2.1・D5 の ①）。
//!
//! - 出し方は Claude Code の設定 `skillOverrides`（name-only・user-invocable-only・off。無ければ on）で決まる。
//!   profile の skill にだけ効く（`--plugin-dir` の plugin の skill には効かない。2.1 で確かめた）
//! - 人間が設定画面で選んだものは `profile/skills.json` に置き、配るときに `claude/settings.json` の
//!   `skillOverrides` に重ねる（profile/settings.json に同じ名前があれば、画面で選んだほうを使う）

use crate::config::Paths;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// skill の一覧への出し方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    /// 名前と説明（Claude Code の既定）
    On,
    /// 名前だけ（説明を外す。モデルは名前で呼べる）
    NameOnly,
    /// モデルからは隠す（人間の `/名前` だけ）
    UserOnly,
    /// 出さない
    Off,
}

impl Listing {
    pub const ALL: [Listing; 4] = [
        Listing::On,
        Listing::NameOnly,
        Listing::UserOnly,
        Listing::Off,
    ];

    /// `skillOverrides` に書く値（On は書かない）。
    pub fn key(self) -> Option<&'static str> {
        match self {
            Listing::On => None,
            Listing::NameOnly => Some("name-only"),
            Listing::UserOnly => Some("user-invocable-only"),
            Listing::Off => Some("off"),
        }
    }

    pub fn from_key(s: &str) -> Option<Listing> {
        Listing::ALL.into_iter().find(|l| l.key() == Some(s))
    }

    /// 画面の表示。
    pub fn label(self) -> &'static str {
        match self {
            Listing::On => "説明も出す",
            Listing::NameOnly => "名前だけ",
            Listing::UserOnly => "人間の /名前 だけ",
            Listing::Off => "出さない",
        }
    }
}

/// profile の skill 1 つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSkill {
    /// 一覧の名前（frontmatter の name。無ければディレクトリの名前）
    pub name: String,
    /// 説明のバイト数（一覧に「説明も出す」で入る量の目安）
    pub desc_bytes: usize,
    /// 説明（frontmatter の description。入力欄の「skill」ボタンの一覧に出す）
    pub description: String,
}

/// SKILL.md の frontmatter から name と description を取る（YAML を簡単に読む: `key:` の行から次の最上位のキーまで）。
pub fn front_matter(text: &str) -> (Option<String>, String) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, String::new());
    }
    let mut name = None;
    let mut desc = String::new();
    let mut in_desc = false;
    for l in lines {
        if l.trim() == "---" {
            break;
        }
        let top = !l.starts_with(' ') && !l.starts_with('\t');
        if top {
            in_desc = false;
            if let Some(v) = l.strip_prefix("name:") {
                name = Some(unquote(v.trim()).to_string()).filter(|s| !s.is_empty());
            } else if let Some(v) = l.strip_prefix("description:") {
                in_desc = true;
                let v = v.trim();
                // `|`・`>-` などの記号だけなら、続く行が本文
                if !v.chars().all(|c| matches!(c, '|' | '>' | '-' | '+')) {
                    desc.push_str(unquote(v));
                }
            }
        } else if in_desc {
            if !desc.is_empty() {
                desc.push(' ');
            }
            desc.push_str(l.trim());
        }
    }
    (name, desc)
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// `profile/skills/` の skill の一覧（名前の順）。
pub fn profile_skills(profile: &Path) -> Vec<ProfileSkill> {
    let Ok(rd) = std::fs::read_dir(profile.join("skills")) else {
        return vec![];
    };
    let mut v: Vec<ProfileSkill> = rd
        .flatten()
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path().join("SKILL.md")).ok()?;
            let (name, desc) = front_matter(&text);
            Some(ProfileSkill {
                name: name.unwrap_or_else(|| e.file_name().to_string_lossy().into_owned()),
                desc_bytes: desc.len(),
                description: desc,
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn store_path(profile: &Path) -> std::path::PathBuf {
    profile.join("skills.json")
}

/// 画面で選んだ出し方（`profile/skills.json` の `listing`）。
pub fn chosen(profile: &Path) -> BTreeMap<String, Listing> {
    std::fs::read_to_string(store_path(profile))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("listing").and_then(Value::as_object).cloned())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| {
                    let l = match v.as_str()? {
                        "on" => Listing::On,
                        s => Listing::from_key(s)?,
                    };
                    Some((k.clone(), l))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 1 つの skill の出し方を保存する（ほかのものはそのまま）。
pub fn set_listing(paths: &Paths, name: &str, l: Listing) -> Result<(), String> {
    let profile = paths.profile();
    let mut all = chosen(&profile);
    all.insert(name.to_string(), l);
    let listing: Map<String, Value> = all
        .into_iter()
        .map(|(k, l)| (k, Value::String(l.key().unwrap_or("on").to_string())))
        .collect();
    let body = json!({
        "note": "profile の skill の一覧への出し方。ccc2 の設定画面で変える（エージェントは書けない）。on・name-only・user-invocable-only・off",
        "listing": listing,
    });
    ccc2_perm::create_dir_all(&profile).map_err(|e| format!("{}: {e}", profile.display()))?;
    let path = store_path(&profile);
    ccc2_perm::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&body).unwrap()),
    )
    .map_err(|e| format!("{}: {e}", path.display()))
}

/// 今効いている出し方（profile/settings.json の `skillOverrides` に画面で選んだものを重ねたもの）。
pub fn effective(profile: &Path, settings: &Value) -> BTreeMap<String, Listing> {
    let mut out: BTreeMap<String, Listing> = settings
        .get("skillOverrides")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), Listing::from_key(v.as_str()?)?)))
                .collect()
        })
        .unwrap_or_default();
    out.extend(chosen(profile));
    out
}

/// 今呼び出せる profile の skill と、その出し方（名前の順。「出さない」は除く。入力欄の「skill」ボタンの一覧。Epic #272）。
pub fn invocable(profile: &Path) -> Vec<(ProfileSkill, Listing)> {
    let settings: Value = std::fs::read_to_string(profile.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let now = effective(profile, &settings);
    profile_skills(profile)
        .into_iter()
        .filter_map(|s| {
            let l = now.get(&s.name).copied().unwrap_or(Listing::On);
            (l != Listing::Off).then_some((s, l))
        })
        .collect()
}

/// 配る settings.json（`obj`）の `skillOverrides` に、画面で選んだものを重ねる。
/// 「説明も出す」を選んだものは、profile/settings.json にあっても消す（Claude Code の既定に戻す）。
pub fn apply_overrides(profile: &Path, obj: &mut Map<String, Value>) {
    let chosen = chosen(profile);
    if chosen.is_empty() {
        return;
    }
    let entry = obj
        .entry("skillOverrides")
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    let m = entry.as_object_mut().unwrap();
    for (k, l) in chosen {
        match l.key() {
            Some(v) => {
                m.insert(k, Value::String(v.to_string()));
            }
            None => {
                m.remove(&k);
            }
        }
    }
    if m.is_empty() {
        obj.remove("skillOverrides");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_front_matter_in_several_shapes() {
        let (n, d) = front_matter("---\nname: acme\ndescription: 一行の説明\n---\nbody");
        assert_eq!(n.as_deref(), Some("acme"));
        assert_eq!(d, "一行の説明");
        let (n, d) = front_matter(
            "---\nname: \"acme-b\"\ndescription: |\n  一行目\n  二行目\nlicense: x\n---\n",
        );
        assert_eq!(n.as_deref(), Some("acme-b"));
        assert_eq!(d, "一行目 二行目");
        let (n, d) = front_matter("---\ndescription: >-\n  折り返し\n---\n");
        assert_eq!(n, None);
        assert_eq!(d, "折り返し");
        assert_eq!(front_matter("no front matter"), (None, String::new()));
    }

    #[test]
    fn lists_profile_skills_and_saves_choices() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: dir.path().join("acct"),
        };
        let profile = paths.profile();
        for (d, body) in [
            ("beta", "---\nname: beta\ndescription: 架空の説明\n---\n"),
            ("alpha-dir", "---\ndescription: abc\n---\n"),
        ] {
            std::fs::create_dir_all(profile.join("skills").join(d)).unwrap();
            std::fs::write(profile.join("skills").join(d).join("SKILL.md"), body).unwrap();
        }
        // SKILL.md の無いディレクトリは skill ではない
        std::fs::create_dir_all(profile.join("skills/empty")).unwrap();
        let v = profile_skills(&profile);
        assert_eq!(
            v,
            vec![
                ProfileSkill {
                    name: "alpha-dir".into(),
                    desc_bytes: 3,
                    description: "abc".into(),
                },
                ProfileSkill {
                    name: "beta".into(),
                    desc_bytes: "架空の説明".len(),
                    description: "架空の説明".into(),
                },
            ]
        );
        set_listing(&paths, "beta", Listing::NameOnly).unwrap();
        set_listing(&paths, "alpha-dir", Listing::Off).unwrap();
        set_listing(&paths, "alpha-dir", Listing::On).unwrap();
        let c = chosen(&profile);
        assert_eq!(c.get("beta"), Some(&Listing::NameOnly));
        assert_eq!(c.get("alpha-dir"), Some(&Listing::On));
        // 呼び出せるもの（「出さない」は除く。Epic #272）
        let names = |v: Vec<(ProfileSkill, Listing)>| {
            v.into_iter().map(|(s, l)| (s.name, l)).collect::<Vec<_>>()
        };
        assert_eq!(
            names(invocable(&profile)),
            vec![
                ("alpha-dir".to_string(), Listing::On),
                ("beta".to_string(), Listing::NameOnly)
            ]
        );
        set_listing(&paths, "beta", Listing::Off).unwrap();
        assert_eq!(
            names(invocable(&profile)),
            vec![("alpha-dir".to_string(), Listing::On)]
        );
    }

    #[test]
    fn overrides_are_layered_on_profile_settings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: dir.path().join("acct"),
        };
        let profile = paths.profile();
        let mut obj = json!({"skillOverrides": {"x": "off", "y": "name-only"}, "model": "opus"})
            .as_object()
            .cloned()
            .unwrap();
        // 選んだものが無ければ触らない
        apply_overrides(&profile, &mut obj);
        assert_eq!(obj["skillOverrides"], json!({"x": "off", "y": "name-only"}));
        set_listing(&paths, "x", Listing::On).unwrap();
        set_listing(&paths, "z", Listing::UserOnly).unwrap();
        assert_eq!(
            effective(&profile, &Value::Object(obj.clone())).get("y"),
            Some(&Listing::NameOnly)
        );
        apply_overrides(&profile, &mut obj);
        assert_eq!(
            obj["skillOverrides"],
            json!({"y": "name-only", "z": "user-invocable-only"})
        );
        // 全部「説明も出す」なら skillOverrides ごと消す
        set_listing(&paths, "y", Listing::On).unwrap();
        set_listing(&paths, "z", Listing::On).unwrap();
        apply_overrides(&profile, &mut obj);
        assert!(obj.get("skillOverrides").is_none());
        assert_eq!(obj["model"], "opus");
    }
}
