//! Main session が人間に出す質問のフォーム（docs/ccc2-forms.md）。
//!
//! - Main session の道具 `form` が出し（`add_form`）、道具はすぐ戻る。人間が画面で答えると（`answer_form`）、
//!   答えを残し、Task Board のやり取りに同じ文を残し、Main session への [ccc] の知らせを送信待ちに入れる
//! - 答えた・取り下げたフォームは後から変えられない（状態が open のものだけを書き換える）
//! - 自由欄はまとまり（見出しの区切り。無ければフォーム 1 枚）ごとに 1 つ。質問は選ばずに自由欄だけで答えてもよい

use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// 質問の数の上限（フォーム全体）。
pub const FORM_MAX_QUESTIONS: usize = 20;
/// 選択肢・行の数の上限（質問ごと）。
pub const FORM_MAX_OPTIONS: usize = 50;

/// フォームの中身（道具の引数を確かめたもの）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormSpec {
    pub title: String,
    #[serde(default)]
    pub intro: String,
    pub sections: Vec<FormSection>,
    /// 話題の Project（会話の札。答えの知らせにも同じ札を付ける。specs/ccc2/threads.md）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// まとまり（見出しの区切り）。自由欄はまとまりごとに 1 つ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormSection {
    /// 見出し（区切らないフォームでは空）
    #[serde(default)]
    pub title: String,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub label: String,
    /// 補足（Markdown）
    #[serde(default)]
    pub detail: String,
    /// 推しの理由・根拠（Markdown。画面では折りたたむ）
    #[serde(default)]
    pub reason: String,
    pub kind: QuestionKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// 見本（Markdown・コード・図）
    #[serde(default)]
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

/// 部品の種類と推し（最初から選んだ状態になるもの）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QuestionKind {
    Choice {
        options: Vec<FormOption>,
        recommended: String,
    },
    Multi {
        options: Vec<FormOption>,
        recommended: Vec<String>,
    },
    YesNo {
        recommended: bool,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<TableRow>,
        /// 行の id → 列の名前（全行）
        recommended: BTreeMap<String, String>,
    },
    Text {
        recommended: String,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
        recommended: Option<f64>,
    },
}

/// 1 つの質問への答え。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Pick {
    /// 選ばなかった（自由欄で答えた）
    None,
    /// 保留
    Hold,
    Choice(String),
    Multi(Vec<String>),
    YesNo(bool),
    /// 行の id → 列の名前（選んだ行だけ）
    Table(BTreeMap<String, String>),
    Text(String),
    Number(f64),
}

/// まとまりごとの答え。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SectionAnswer {
    /// 質問の id → 答え
    pub picks: BTreeMap<String, Pick>,
    /// 自由欄
    #[serde(default)]
    pub comment: String,
}

/// フォームへの答え（まとまりの順に並ぶ）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FormAnswer {
    pub sections: Vec<SectionAnswer>,
}

text_enum!(FormState {
    Open => "open", "答え待ち";
    Answered => "answered", "答えた";
    Withdrawn => "withdrawn", "取り下げ";
});

/// 出したフォーム。
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub id: i64,
    pub epic_id: Option<i64>,
    pub spec: FormSpec,
    pub state: FormState,
    pub answer: Option<FormAnswer>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

impl Form {
    pub fn label(&self) -> String {
        format!("F{}", self.id)
    }

    const COLUMNS: &'static str = "id, epic_id, spec, state, answer, created_at, closed_at";

    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Form> {
        let spec: String = r.get(2)?;
        let state: String = r.get(3)?;
        let answer: Option<String> = r.get(4)?;
        Ok(Form {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            spec: serde_json::from_str(&spec).unwrap_or_else(|_| FormSpec {
                title: "（読めないフォーム）".into(),
                intro: String::new(),
                sections: vec![],
                project: None,
            }),
            state: FormState::parse(&state).unwrap_or(FormState::Withdrawn),
            answer: answer.and_then(|a| serde_json::from_str(&a).ok()),
            created_at: r.get(5)?,
            closed_at: r.get(6)?,
        })
    }
}

/// フォームの番号（`F3`・`3`）を読む。
pub fn parse_form_ref(s: &str) -> Option<i64> {
    let s = s.trim();
    let s = s
        .strip_prefix('F')
        .or_else(|| s.strip_prefix('f'))
        .unwrap_or(s);
    s.parse().ok().filter(|n| *n > 0)
}

// ---- 道具の引数を読む ---------------------------------------------------

fn text_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").trim().to_string()
}

fn need_text(v: &Value, key: &str, at: &str) -> std::result::Result<String, String> {
    let s = text_of(v, key);
    if s.is_empty() {
        Err(format!("{at}: {key} が要ります"))
    } else {
        Ok(s)
    }
}

fn parse_options(q: &Value, at: &str) -> std::result::Result<Vec<FormOption>, String> {
    let Some(a) = q["options"].as_array() else {
        return Err(format!("{at}: options（選択肢の配列）が要ります"));
    };
    if a.is_empty() || a.len() > FORM_MAX_OPTIONS {
        return Err(format!(
            "{at}: 選択肢は 1〜{FORM_MAX_OPTIONS} 件にしてください"
        ));
    }
    let mut out: Vec<FormOption> = vec![];
    for (i, o) in a.iter().enumerate() {
        let oat = format!("{at} の選択肢 {}", i + 1);
        // 文字列だけの選択肢は、名前と値を同じにする
        let (value, label) = match o {
            Value::String(s) => (s.trim().to_string(), s.trim().to_string()),
            _ => {
                let label = need_text(o, "label", &oat)?;
                let value = Some(text_of(o, "value"))
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| label.clone());
                (value, label)
            }
        };
        if value.is_empty() {
            return Err(format!("{oat}: 空の選択肢です"));
        }
        if out.iter().any(|x| x.value == value) {
            return Err(format!("{at}: 選択肢の value「{value}」が重なっています"));
        }
        out.push(FormOption {
            value,
            label,
            description: text_of(o, "description"),
            preview: o["preview"].as_str().unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

/// 推しの選択肢（value か label で指定できる）を value にする。
fn option_value(options: &[FormOption], s: &str) -> Option<String> {
    let s = s.trim();
    options
        .iter()
        .find(|o| o.value == s)
        .or_else(|| options.iter().find(|o| o.label == s))
        .map(|o| o.value.clone())
}

fn parse_kind(q: &Value, at: &str) -> std::result::Result<QuestionKind, String> {
    let kind = text_of(q, "kind");
    let rec = &q["recommended"];
    Ok(match kind.as_str() {
        "choice" => {
            let options = parse_options(q, at)?;
            let r = rec.as_str().unwrap_or("");
            if r.trim().is_empty() {
                return Err(format!("{at}: recommended（推しの選択肢）が要ります"));
            }
            let recommended = option_value(&options, r)
                .ok_or_else(|| format!("{at}: 推し「{r}」が選択肢にありません"))?;
            QuestionKind::Choice {
                options,
                recommended,
            }
        }
        "multi" => {
            let options = parse_options(q, at)?;
            let mut recommended = vec![];
            match rec {
                Value::Null => {}
                Value::Array(a) => {
                    for r in a {
                        let r = r.as_str().unwrap_or("");
                        let v = option_value(&options, r)
                            .ok_or_else(|| format!("{at}: 推し「{r}」が選択肢にありません"))?;
                        if !recommended.contains(&v) {
                            recommended.push(v);
                        }
                    }
                }
                _ => return Err(format!("{at}: recommended は選択肢の配列にしてください")),
            }
            QuestionKind::Multi {
                options,
                recommended,
            }
        }
        "yesno" => {
            let recommended = match rec {
                Value::Bool(b) => *b,
                Value::String(s) if matches!(s.as_str(), "yes" | "はい") => true,
                Value::String(s) if matches!(s.as_str(), "no" | "いいえ") => false,
                _ => {
                    return Err(format!(
                        "{at}: recommended（推し。\"yes\" か \"no\"）が要ります"
                    ));
                }
            };
            QuestionKind::YesNo { recommended }
        }
        "table" => {
            let columns: Vec<String> = q["columns"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c.as_str())
                        .map(|c| c.trim().to_string())
                        .filter(|c| !c.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if columns.len() < 2 || columns.len() > 6 {
                return Err(format!(
                    "{at}: columns（各行で選ぶ列の名前）は 2〜6 個にしてください"
                ));
            }
            let Some(a) = q["rows"].as_array() else {
                return Err(format!("{at}: rows（行の配列）が要ります"));
            };
            if a.is_empty() || a.len() > FORM_MAX_OPTIONS {
                return Err(format!("{at}: 行は 1〜{FORM_MAX_OPTIONS} 件にしてください"));
            }
            let mut rows: Vec<TableRow> = vec![];
            for (i, r) in a.iter().enumerate() {
                let (id, label, detail) = match r {
                    Value::String(s) => {
                        (format!("r{}", i + 1), s.trim().to_string(), String::new())
                    }
                    _ => (
                        Some(text_of(r, "id"))
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("r{}", i + 1)),
                        need_text(r, "label", &format!("{at} の行 {}", i + 1))?,
                        text_of(r, "detail"),
                    ),
                };
                if rows.iter().any(|x| x.id == id) {
                    return Err(format!("{at}: 行の id「{id}」が重なっています"));
                }
                rows.push(TableRow { id, label, detail });
            }
            let col = |s: &str| -> std::result::Result<String, String> {
                let s = s.trim();
                columns
                    .iter()
                    .find(|c| c.as_str() == s)
                    .cloned()
                    .ok_or_else(|| format!("{at}: 推しの列「{s}」が columns にありません"))
            };
            let mut recommended = BTreeMap::new();
            match rec {
                Value::String(s) => {
                    let c = col(s)?;
                    for r in &rows {
                        recommended.insert(r.id.clone(), c.clone());
                    }
                }
                Value::Object(m) => {
                    for r in &rows {
                        let Some(s) = m.get(&r.id).and_then(|v| v.as_str()) else {
                            return Err(format!(
                                "{at}: 行「{}」({}) の推しがありません（recommended は全行に付けてください）",
                                r.label, r.id
                            ));
                        };
                        recommended.insert(r.id.clone(), col(s)?);
                    }
                    if let Some(k) = m.keys().find(|k| !rows.iter().any(|r| &r.id == *k)) {
                        return Err(format!("{at}: recommended の行「{k}」がありません"));
                    }
                }
                _ => {
                    return Err(format!(
                        "{at}: recommended（行の id → 列の名前。全行同じなら列の名前 1 つ）が要ります"
                    ));
                }
            }
            QuestionKind::Table {
                columns,
                rows,
                recommended,
            }
        }
        "text" => QuestionKind::Text {
            recommended: rec.as_str().unwrap_or("").to_string(),
        },
        "number" => {
            let min = q["min"].as_f64();
            let max = q["max"].as_f64();
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                return Err(format!("{at}: min が max より大きいです"));
            }
            let recommended = match rec {
                Value::Null => None,
                v => Some(
                    v.as_f64()
                        .ok_or_else(|| format!("{at}: recommended は数にしてください"))?,
                ),
            };
            if let Some(r) = recommended
                && (min.is_some_and(|m| r < m) || max.is_some_and(|m| r > m))
            {
                return Err(format!("{at}: 推しの数が min〜max の外です"));
            }
            QuestionKind::Number {
                min,
                max,
                recommended,
            }
        }
        "" => return Err(format!("{at}: kind が要ります")),
        k => {
            return Err(format!(
                "{at}: kind「{k}」は使えません（choice / multi / yesno / table / text / number）"
            ));
        }
    })
}

impl FormSpec {
    /// 道具の引数を読んで確かめる。合わなければ理由を返す。
    pub fn parse(args: &Value) -> std::result::Result<FormSpec, String> {
        let title = need_text(args, "title", "フォーム")?;
        let raw_sections: Vec<(String, &Value)> = match (&args["sections"], &args["questions"]) {
            (Value::Array(s), Value::Null) => s
                .iter()
                .map(|s| (text_of(s, "title"), &s["questions"]))
                .collect(),
            (Value::Null, q @ Value::Array(_)) => vec![(String::new(), q)],
            (Value::Null, Value::Null) => {
                return Err("questions（質問の配列）か sections（見出しで区切ったまとまりの配列）が要ります".into());
            }
            (Value::Array(_), _) => {
                return Err("sections と questions は片方だけにしてください".into());
            }
            _ => return Err("sections・questions は配列にしてください".into()),
        };
        if raw_sections.is_empty() {
            return Err("sections が空です".into());
        }
        let mut ids: Vec<String> = vec![];
        let mut sections = vec![];
        let mut n = 0;
        for (si, (stitle, qs)) in raw_sections.into_iter().enumerate() {
            let Some(qs) = qs.as_array().filter(|a| !a.is_empty()) else {
                return Err(format!(
                    "まとまり {} に questions（質問）がありません",
                    si + 1
                ));
            };
            let mut questions = vec![];
            for q in qs {
                n += 1;
                let id = Some(text_of(q, "id"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("q{n}"));
                let at = format!("質問 {n}（{id}）");
                if ids.contains(&id) {
                    return Err(format!("{at}: id が重なっています"));
                }
                ids.push(id.clone());
                questions.push(Question {
                    label: need_text(q, "label", &at)?,
                    detail: q["detail"].as_str().unwrap_or("").to_string(),
                    reason: q["reason"].as_str().unwrap_or("").to_string(),
                    kind: parse_kind(q, &at)?,
                    id,
                });
            }
            sections.push(FormSection {
                title: stitle,
                questions,
            });
        }
        if n > FORM_MAX_QUESTIONS {
            return Err(format!(
                "質問は全部で {FORM_MAX_QUESTIONS} 件までにしてください（{n} 件）"
            ));
        }
        Ok(FormSpec {
            title,
            intro: args["intro"].as_str().unwrap_or("").to_string(),
            sections,
            project: None,
        })
    }

    pub fn question_count(&self) -> usize {
        self.sections.iter().map(|s| s.questions.len()).sum()
    }

    /// 推しのまま（最初に画面に出す状態）の答え。
    pub fn recommended(&self) -> FormAnswer {
        FormAnswer {
            sections: self
                .sections
                .iter()
                .map(|s| SectionAnswer {
                    picks: s
                        .questions
                        .iter()
                        .map(|q| (q.id.clone(), q.kind.recommended()))
                        .collect(),
                    comment: String::new(),
                })
                .collect(),
        }
    }

    /// 答えがこのフォームに合うか（画面からの答えを残す前に確かめる）。
    pub fn check_answer(&self, a: &FormAnswer) -> std::result::Result<(), String> {
        if a.sections.len() != self.sections.len() {
            return Err("まとまりの数が合いません".into());
        }
        for (s, sa) in self.sections.iter().zip(&a.sections) {
            for (id, p) in &sa.picks {
                let Some(q) = s.questions.iter().find(|q| &q.id == id) else {
                    return Err(format!("質問「{id}」がありません"));
                };
                if !q.kind.accepts(p) {
                    return Err(format!("質問「{id}」の答えの形が合いません"));
                }
            }
        }
        Ok(())
    }
}

impl QuestionKind {
    /// 推しの答え（推しの無い入力は「選ばず」）。
    pub fn recommended(&self) -> Pick {
        match self {
            QuestionKind::Choice { recommended, .. } => Pick::Choice(recommended.clone()),
            QuestionKind::Multi { recommended, .. } => Pick::Multi(recommended.clone()),
            QuestionKind::YesNo { recommended } => Pick::YesNo(*recommended),
            QuestionKind::Table { recommended, .. } => Pick::Table(recommended.clone()),
            QuestionKind::Text { recommended } if !recommended.is_empty() => {
                Pick::Text(recommended.clone())
            }
            QuestionKind::Number {
                recommended: Some(n),
                ..
            } => Pick::Number(*n),
            _ => Pick::None,
        }
    }

    fn accepts(&self, p: &Pick) -> bool {
        let has = |opts: &[FormOption], v: &str| opts.iter().any(|o| o.value == v);
        match (self, p) {
            (_, Pick::None | Pick::Hold) => true,
            (QuestionKind::Choice { options, .. }, Pick::Choice(v)) => has(options, v),
            (QuestionKind::Multi { options, .. }, Pick::Multi(vs)) => {
                vs.iter().all(|v| has(options, v))
            }
            (QuestionKind::YesNo { .. }, Pick::YesNo(_)) => true,
            (QuestionKind::Table { columns, rows, .. }, Pick::Table(m)) => m
                .iter()
                .all(|(r, c)| rows.iter().any(|x| &x.id == r) && columns.contains(c)),
            (QuestionKind::Text { .. }, Pick::Text(_)) => true,
            (QuestionKind::Number { min, max, .. }, Pick::Number(n)) => {
                n.is_finite() && !min.is_some_and(|m| *n < m) && !max.is_some_and(|m| *n > m)
            }
            _ => false,
        }
    }
}

fn fmt_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 答えの 1 行（推しと比べた印を付ける）。
fn pick_text(q: &Question, p: &Pick, comment: bool) -> String {
    let opt_label = |opts: &[FormOption], v: &str| {
        opts.iter()
            .find(|o| o.value == v)
            .map(|o| {
                if o.label == o.value {
                    format!("「{}」", o.label)
                } else {
                    format!("{}「{}」", o.value, o.label)
                }
            })
            .unwrap_or_else(|| v.to_string())
    };
    let body = match (&q.kind, p) {
        (_, Pick::None) => {
            return if comment {
                "選ばず（意見で答えた）".into()
            } else {
                "選ばず".into()
            };
        }
        (_, Pick::Hold) => return "保留".into(),
        (QuestionKind::Choice { options, .. }, Pick::Choice(v)) => opt_label(options, v),
        (QuestionKind::Multi { options, .. }, Pick::Multi(vs)) => {
            if vs.is_empty() {
                "どれも選ばない".into()
            } else {
                vs.iter()
                    .map(|v| opt_label(options, v))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        (QuestionKind::YesNo { .. }, Pick::YesNo(b)) => if *b { "はい" } else { "いいえ" }.into(),
        (
            QuestionKind::Table {
                rows, recommended, ..
            },
            Pick::Table(m),
        ) => {
            let cells: Vec<String> = rows
                .iter()
                .map(|r| match m.get(&r.id) {
                    Some(c) => format!("{} {}={c}", r.id, one_line(&r.label)),
                    None => format!("{} {}=選ばず", r.id, one_line(&r.label)),
                })
                .collect();
            let differ: Vec<&str> = rows
                .iter()
                .filter(|r| m.get(&r.id) != recommended.get(&r.id))
                .map(|r| r.id.as_str())
                .collect();
            let mark = if differ.is_empty() {
                "（推しのまま）".to_string()
            } else {
                format!("（推しと違う: {}）", differ.join(", "))
            };
            return format!("{}{mark}", cells.join(", "));
        }
        (QuestionKind::Text { .. }, Pick::Text(t)) => format!("「{}」", one_line(t)),
        (QuestionKind::Number { .. }, Pick::Number(n)) => fmt_number(*n),
        _ => return "（形の合わない答え）".into(),
    };
    let has_rec = !matches!(q.kind.recommended(), Pick::None);
    let mark = if !has_rec {
        ""
    } else if &q.kind.recommended() == p {
        "（推しのまま）"
    } else {
        "（推しと違う）"
    };
    format!("{body}{mark}")
}

/// 答えを Main session に知らせる本文（[ccc] の後ろ）。Task Board のやり取りにも同じ文を残す。
pub fn answer_text(form: &Form, a: &FormAnswer) -> String {
    let mut s = format!(
        "フォーム {}「{}」に人間が答えました。\n",
        form.label(),
        form.spec.title
    );
    let titled = form.spec.sections.len() > 1;
    for (i, sec) in form.spec.sections.iter().enumerate() {
        let empty = SectionAnswer::default();
        let sa = a.sections.get(i).unwrap_or(&empty);
        let comment = sa.comment.trim();
        if titled || !sec.title.is_empty() {
            let t = if sec.title.is_empty() {
                format!("まとまり {}", i + 1)
            } else {
                sec.title.clone()
            };
            s.push_str(&format!("■ {t}\n"));
        }
        for q in &sec.questions {
            let p = sa.picks.get(&q.id).unwrap_or(&Pick::None);
            s.push_str(&format!(
                "- {}（{}）: {}\n",
                q.id,
                one_line(&q.label),
                pick_text(q, p, !comment.is_empty())
            ));
        }
        if !comment.is_empty() {
            let c = comment.replace('\n', "\n  ");
            s.push_str(&format!("- 意見: {c}\n"));
        }
    }
    s.trim_end().to_string()
}

impl Board {
    /// フォームを出す（答え待ち）。
    pub fn add_form(&self, epic_id: Option<i64>, spec: &FormSpec) -> Result<Form> {
        if let Some(e) = epic_id {
            self.get_epic(e)?;
        }
        let json = serde_json::to_string(spec).map_err(|e| Error::Invalid(e.to_string()))?;
        self.conn.execute(
            "INSERT INTO forms (epic_id, spec, state, created_at) VALUES (?1, ?2, 'open', ?3)",
            params![epic_id, json, now_ms()],
        )?;
        self.get_form(self.conn.last_insert_rowid())
    }

    pub fn get_form(&self, id: i64) -> Result<Form> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM forms WHERE id = ?1", Form::COLUMNS),
            [id],
            Form::from_row,
            || format!("フォーム F{id}"),
        )
    }

    /// `since`（ミリ秒）以後に出したフォームと、まだ答えていないもの（出した順）。
    pub fn forms_since(&self, since: i64) -> Result<Vec<Form>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM forms WHERE created_at >= ?1 OR state = 'open' ORDER BY id",
                Form::COLUMNS
            ),
            [since],
            Form::from_row,
        )
    }

    /// まだ答えていないフォーム（出した順）。
    pub fn open_forms(&self) -> Result<Vec<Form>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM forms WHERE state = 'open' ORDER BY id",
                Form::COLUMNS
            ),
            [],
            Form::from_row,
        )
    }

    /// 人間が答える。答えを残し、やり取りに残し、`notify` の宛先（Main session）への知らせを送信待ちに入れる。
    /// 答えた・取り下げたフォームは変えられない。
    pub fn answer_form(&self, id: i64, answer: &FormAnswer, notify: &str) -> Result<Form> {
        self.transaction(|| {
            let form = self.get_form(id)?;
            if form.state != FormState::Open {
                return Err(Error::Invalid(format!(
                    "フォーム {} は{}です（変えられません）",
                    form.label(),
                    form.state.label()
                )));
            }
            form.spec.check_answer(answer).map_err(Error::Invalid)?;
            let json = serde_json::to_string(answer).map_err(|e| Error::Invalid(e.to_string()))?;
            self.conn.execute(
                "UPDATE forms SET state = 'answered', answer = ?2, closed_at = ?3
                 WHERE id = ?1 AND state = 'open'",
                params![id, json, now_ms()],
            )?;
            let text = answer_text(&form, answer);
            self.add_message(&NewMessage {
                epic_id: form.epic_id,
                kind: MessageKind::Judgment,
                author: "human".into(),
                body: text.clone(),
                reference: Some(format!("form:{id}")),
                notify_main: false,
            })?;
            // 答えの知らせには、フォームの話題の Project の札を付ける（会話の欄で同じ Project に入る）
            let tag = form
                .spec
                .project
                .as_deref()
                .map(|p| format!("{} ", crate::topic::tag(p)))
                .unwrap_or_default();
            self.enqueue(notify, &format!("[ccc] {tag}{text}"))?;
            self.get_form(id)
        })
    }

    /// Main session が取り下げる（答える前のものだけ）。
    pub fn withdraw_form(&self, id: i64) -> Result<Form> {
        let form = self.get_form(id)?;
        if form.state != FormState::Open {
            return Err(Error::Invalid(format!(
                "フォーム {} は{}です（取り下げられません）",
                form.label(),
                form.state.label()
            )));
        }
        self.conn.execute(
            "UPDATE forms SET state = 'withdrawn', closed_at = ?2 WHERE id = ?1 AND state = 'open'",
            params![id, now_ms()],
        )?;
        self.get_form(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// forms の表は移行の版 25（版 24 の他の人の PR のレビューの後ろ）で作る。
    #[test]
    fn forms_table_is_migration_25_after_pr_review() {
        let l = &crate::schema::LAYOUT;
        let step = |v: i64| l.steps[(v - l.base_version - 1) as usize];
        assert!(step(24).contains("CREATE TABLE pr_review_targets"));
        assert!(step(25).contains("CREATE TABLE forms"));
        let b = Board::open_in_memory().unwrap();
        assert!(b.open_forms().unwrap().is_empty());
    }
}
