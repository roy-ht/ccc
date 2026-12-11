//! 会話の本文に使う、小さな Markdown の解析（依存を増やさないため自前で持つ）。
//!
//! 扱うもの: 見出し・箇条書き（番号・チェック付きも）・コードブロック・表・引用・区切り線、
//! 文中の太字・斜体・打ち消し・コード・リンク（`[文字](URL)`・`<URL>`・裸の http(s) の URL）。
//! GitHub（GFM）の拡張のうち、Alerts（`> [!NOTE]` など）・`<details>`・脚注（`[^1]`）も扱い、
//! `<!-- … -->` は見せない（コードブロック・文中のコードの中は除く）。
//! ほかの HTML は解釈しない（タグも文字のまま見せる）。画面は文字として描くだけなので、
//! claude の返答にタグや script が含まれていても動くことはない。
//!
//! 段落の中の改行はそのまま残す（会話では改行で区切って書くことが多いため）。

use std::collections::HashMap;
use std::ops::Range;

/// 文字の飾り。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
    /// コードの色分け（highlight.rs。Explorer・Diff のレビューで使う）
    pub syn: Option<super::highlight::Tok>,
    /// 反転（端末の SGR 7。TUI の画面で、claude が自前で描くカーソルなど）
    pub inverse: bool,
}

/// 飾りの付いた 1 まとまりの文字（記号は取り除いたもの）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rich {
    pub text: String,
    /// 先頭から順に、長さ（バイト）と飾り。合計は `text.len()`
    pub runs: Vec<(usize, Style)>,
    /// リンクの範囲と行き先
    pub links: Vec<(Range<usize>, String)>,
}

impl Rich {
    pub fn plain(s: &str) -> Rich {
        let mut r = Rich::default();
        r.push(s, Style::default());
        r
    }

    /// 色分けした 1 行（highlight.rs の結果）から。
    pub fn highlighted(s: &str, spans: &[(usize, Option<super::highlight::Tok>)]) -> Rich {
        let mut r = Rich::default();
        let mut at = 0;
        for (n, t) in spans {
            let end = (at + n).min(s.len());
            if let Some(part) = s.get(at..end) {
                r.push(
                    part,
                    Style {
                        syn: *t,
                        ..Style::default()
                    },
                );
            }
            at = end;
        }
        if at < s.len() {
            r.push(&s[at..], Style::default());
        }
        r
    }

    pub fn push(&mut self, s: &str, style: Style) {
        if s.is_empty() {
            return;
        }
        self.text.push_str(s);
        match self.runs.last_mut() {
            Some((len, st)) if *st == style => *len += s.len(),
            _ => self.runs.push((s.len(), style)),
        }
    }
}

/// 表の列の寄せ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading(u8, Rich),
    Para(Rich),
    /// 箇条書きの 1 項目。`marker` は「•」「1.」「☐」「☑」など
    Item {
        depth: usize,
        marker: String,
        body: Rich,
    },
    Code {
        lang: String,
        text: String,
    },
    Quote(Rich),
    Table {
        aligns: Vec<Align>,
        header: Vec<Rich>,
        rows: Vec<Vec<Rich>>,
    },
    Rule,
    /// GitHub の Alerts（`> [!NOTE]` など）。中身は Markdown のまとまり
    Alert {
        kind: AlertKind,
        body: Vec<Block>,
    },
    /// `<details><summary>…</summary>…</details>`。`open` は `<details open>` のとき
    Details {
        open: bool,
        summary: Rich,
        body: Vec<Block>,
    },
    /// 文書の末尾に並べる脚注（番号と本文。本文で初めて参照した順）
    Footnotes(Vec<(usize, Rich)>),
}

/// GitHub の Alerts の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    /// `[!NOTE]` などの印（大文字・小文字は問わない。GitHub と同じ）。
    fn parse(t: &str) -> Option<AlertKind> {
        let name = t.trim().strip_prefix("[!")?.strip_suffix(']')?;
        Some(match name.to_ascii_uppercase().as_str() {
            "NOTE" => AlertKind::Note,
            "TIP" => AlertKind::Tip,
            "IMPORTANT" => AlertKind::Important,
            "WARNING" => AlertKind::Warning,
            "CAUTION" => AlertKind::Caution,
            _ => return None,
        })
    }

    /// 見出し（GitHub と同じ英語）。
    pub fn title(self) -> &'static str {
        match self {
            AlertKind::Note => "Note",
            AlertKind::Tip => "Tip",
            AlertKind::Important => "Important",
            AlertKind::Warning => "Warning",
            AlertKind::Caution => "Caution",
        }
    }

    /// 見出しの前の印（文字）。
    pub fn icon(self) -> &'static str {
        match self {
            AlertKind::Note => "ℹ",
            AlertKind::Tip => "💡",
            AlertKind::Important => "❗",
            AlertKind::Warning => "⚠",
            AlertKind::Caution => "⛔",
        }
    }

    /// 枠と見出しの色（GitHub の青・緑・紫・黄・赤に近い、テーマの色）。
    pub fn color(self) -> gpui::Rgba {
        use super::theme;
        match self {
            AlertKind::Note => theme::accent(),
            AlertKind::Tip => theme::ok(),
            AlertKind::Important => theme::violet(),
            AlertKind::Warning => theme::warn(),
            AlertKind::Caution => theme::danger(),
        }
    }
}

/// まとまりの中の `<details>` の数（入れ子も数える）。閉じて中身を描かないときに、開閉の番号をそろえるため。
pub fn count_details(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Block::Details { body, .. } => 1 + count_details(body),
            Block::Alert { body, .. } => count_details(body),
            _ => 0,
        })
        .sum()
}

/// 本文をまとまり（ブロック）に分ける。
pub fn parse(src: &str) -> Vec<Block> {
    parse_lines(src).into_iter().map(|(b, _)| b).collect()
}

/// 本文をまとまりに分け、それぞれが元の文字の何行目から何行目か（0 始まり・終わりは含まない）を添える。
pub fn parse_lines(src: &str) -> Vec<(Block, Range<usize>)> {
    // コメントを取り除いた行（行の数は変えないので、行の範囲は元の文字のまま）
    let cleaned = strip_comments(src);
    let lines: Vec<&str> = cleaned.iter().map(String::as_str).collect();
    let notes = collect_notes(&lines);
    let mut out = blocks(&lines, &notes);
    if !notes.body.is_empty() {
        let items = notes
            .body
            .iter()
            .enumerate()
            .map(|(k, b)| (k + 1, inline_with(b, &notes)))
            .collect();
        out.push((Block::Footnotes(items), notes.lines));
    }
    out
}

/// 行をまとまりに分ける（Alerts・`<details>` の中身にも使う）。
fn blocks(lines: &[&str], notes: &Notes) -> Vec<(Block, Range<usize>)> {
    let inline = |s: &str| inline_with(s, notes);
    let mut out: Vec<(Block, Range<usize>)> = vec![];
    let mut para: Vec<&str> = vec![];
    let mut para_start = 0;
    let mut i = 0;
    let flush = |para: &mut Vec<&str>, out: &mut Vec<(Block, Range<usize>)>, start: usize| {
        if !para.is_empty() {
            let n = para.len();
            out.push((Block::Para(inline(&para.join("\n"))), start..start + n));
            para.clear();
        }
    };
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        let indent = line.len() - t.len();
        let from = i;
        if t.is_empty() {
            flush(&mut para, &mut out, para_start);
            i += 1;
            continue;
        }
        // コードブロック（閉じていなければ最後まで。書いている途中の返答のため）
        if indent < 4
            && let Some((ch, n, lang)) = fence_open(t)
        {
            flush(&mut para, &mut out, para_start);
            let mut body = vec![];
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                if fence_close(l.trim_start(), ch, n) {
                    i += 1;
                    break;
                }
                body.push(strip_indent(l, indent));
                i += 1;
            }
            out.push((
                Block::Code {
                    lang: lang.to_string(),
                    text: body.join("\n"),
                },
                from..i,
            ));
            continue;
        }
        // 脚注の定義（本文の末尾にまとめて出すので、ここでは出さない）
        if let Some((_, _, end)) = footnote_def(lines, i) {
            flush(&mut para, &mut out, para_start);
            i = end;
            continue;
        }
        if indent < 4
            && let Some((open, summary, body, end)) = details_at(lines, i)
        {
            flush(&mut para, &mut out, para_start);
            let summary = if summary.is_empty() {
                "Details".to_string()
            } else {
                summary
            };
            out.push((
                Block::Details {
                    open,
                    summary: inline(&summary),
                    body: strip_ranges(blocks(&body, notes)),
                },
                from..end,
            ));
            i = end;
            continue;
        }
        if indent < 4
            && let Some((level, text)) = heading(t)
        {
            flush(&mut para, &mut out, para_start);
            out.push((Block::Heading(level, inline(text)), from..from + 1));
            i += 1;
            continue;
        }
        if indent < 4 && is_rule(t) {
            flush(&mut para, &mut out, para_start);
            out.push((Block::Rule, from..from + 1));
            i += 1;
            continue;
        }
        // 表（見出しの行の次が区切りの行）
        if t.contains('|')
            && let Some(next) = lines.get(i + 1)
            && let Some(aligns) = table_delim(next)
        {
            let header = cells(t);
            if header.len() == aligns.len() {
                flush(&mut para, &mut out, para_start);
                i += 2;
                let mut rows = vec![];
                while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                    let mut r: Vec<Rich> = cells(lines[i]).iter().map(|c| inline(c)).collect();
                    r.resize(aligns.len(), Rich::default());
                    rows.push(r);
                    i += 1;
                }
                out.push((
                    Block::Table {
                        aligns,
                        header: header.iter().map(|c| inline(c)).collect(),
                        rows,
                    },
                    from..i,
                ));
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix('>') {
            flush(&mut para, &mut out, para_start);
            let mut q = vec![rest.strip_prefix(' ').unwrap_or(rest)];
            i += 1;
            while i < lines.len() {
                let Some(r) = lines[i].trim_start().strip_prefix('>') else {
                    break;
                };
                q.push(r.strip_prefix(' ').unwrap_or(r));
                i += 1;
            }
            // 1 行目が `[!NOTE]` などだけなら Alerts（中身は Markdown として読む）
            if q.len() > 1
                && let Some(kind) = AlertKind::parse(q[0])
            {
                out.push((
                    Block::Alert {
                        kind,
                        body: strip_ranges(blocks(&q[1..], notes)),
                    },
                    from..i,
                ));
                continue;
            }
            out.push((Block::Quote(inline(&q.join("\n"))), from..i));
            continue;
        }
        if let Some((marker, body)) = list_item(t) {
            flush(&mut para, &mut out, para_start);
            let mut text = vec![body];
            i += 1;
            // 字下げした続きの行は同じ項目
            while i < lines.len() {
                let l = lines[i];
                let lt = l.trim_start();
                if lt.is_empty()
                    || l.len() - lt.len() <= indent
                    || list_item(lt).is_some()
                    || fence_open(lt).is_some()
                {
                    break;
                }
                text.push(lt);
                i += 1;
            }
            out.push((
                Block::Item {
                    depth: indent / 2,
                    marker,
                    body: inline(&text.join("\n")),
                },
                from..i,
            ));
            continue;
        }
        if para.is_empty() {
            para_start = i;
        }
        para.push(t);
        i += 1;
    }
    flush(&mut para, &mut out, para_start);
    out
}

fn strip_ranges(v: Vec<(Block, Range<usize>)>) -> Vec<Block> {
    v.into_iter().map(|(b, _)| b).collect()
}

/// 文中のコード（`` `…` ``）の範囲（閉じていない ` は文字のまま）。
fn code_spans(line: &str) -> Vec<Range<usize>> {
    let b = line.as_bytes();
    let mut out = vec![];
    let mut k = 0;
    while k < b.len() {
        if b[k] != b'`' {
            k += 1;
            continue;
        }
        let n = b[k..].iter().take_while(|x| **x == b'`').count();
        let fence = &line[k..k + n];
        let mut j = k + n;
        let mut end = None;
        while let Some(p) = line[j..].find(fence) {
            let at = j + p;
            let run = b[at..].iter().take_while(|x| **x == b'`').count();
            if run == n {
                end = Some(at + n);
                break;
            }
            j = at + run;
        }
        match end {
            Some(e) => {
                out.push(k..e);
                k = e;
            }
            None => k += n,
        }
    }
    out
}

/// 文中のコードの外で、`pat` が初めて出る位置。
fn find_outside_code(line: &str, pat: &str) -> Option<usize> {
    let spans = code_spans(line);
    let mut from = 0;
    while let Some(p) = line[from..].find(pat) {
        let at = from + p;
        match spans.iter().find(|r| r.contains(&at)) {
            Some(r) => from = r.end,
            None => return Some(at),
        }
    }
    None
}

/// `<!-- … -->` を取り除く（複数行も）。コードブロック・文中のコードの中は残す。
/// 行の数は変えない（コメントだけの行は空行になり、前後の段落を分ける。GitHub と同じ）。
/// 行の頭から始まるコメントは閉じていなければ最後まで、文の途中のものは閉じているときだけ取り除く。
fn strip_comments(src: &str) -> Vec<String> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut fence: Option<(char, usize)> = None;
    let mut in_comment = false;
    for (idx, line) in lines.iter().enumerate() {
        if let Some((ch, n)) = fence {
            if fence_close(line.trim_start(), ch, n) {
                fence = None;
            }
            out.push(line.to_string());
            continue;
        }
        let mut rest: &str = line;
        if in_comment {
            match rest.find("-->") {
                Some(p) => {
                    rest = &rest[p + 3..];
                    in_comment = false;
                }
                None => {
                    out.push(String::new());
                    continue;
                }
            }
        } else {
            let t = line.trim_start();
            if line.len() - t.len() < 4
                && let Some((ch, n, _)) = fence_open(t)
            {
                fence = Some((ch, n));
                out.push(line.to_string());
                continue;
            }
        }
        let mut s = String::new();
        while let Some(p) = find_outside_code(rest, "<!--") {
            let after = &rest[p + 4..];
            if let Some(q) = after.find("-->") {
                s.push_str(&rest[..p]);
                rest = &after[q + 3..];
                continue;
            }
            // この行では閉じていない
            let head = &rest[..p];
            let at_line_start = s.is_empty() && head.trim().is_empty() && head.len() < 4;
            let closes_later = lines[idx + 1..]
                .iter()
                .take_while(|l| !l.trim().is_empty())
                .any(|l| l.contains("-->"));
            if at_line_start || closes_later {
                s.push_str(head);
                in_comment = true;
                rest = "";
            }
            break;
        }
        s.push_str(rest);
        out.push(s);
    }
    out
}

/// 脚注（名前 → 番号と、番号の順の本文）。
#[derive(Default)]
struct Notes {
    /// 名前（小文字）→ 番号（1 始まり。本文で初めて参照した順）
    num: HashMap<String, usize>,
    /// 番号の順の本文
    body: Vec<String>,
    /// 定義の行の範囲（初めの定義から終わりの定義まで）
    lines: Range<usize>,
}

/// 脚注の定義（`[^名前]: 本文`。字下げした続きの行も本文）。名前（小文字）・本文・次の行。
fn footnote_def(lines: &[&str], i: usize) -> Option<(String, String, usize)> {
    let line = lines[i];
    let t = line.trim_start();
    if line.len() - t.len() >= 4 {
        return None;
    }
    let r = t.strip_prefix("[^")?;
    let close = r.find("]:")?;
    let label = &r[..close];
    if label.is_empty() || label.contains(|c: char| c.is_whitespace() || c == '[' || c == ']') {
        return None;
    }
    let mut body = vec![r[close + 2..].trim()];
    let mut j = i + 1;
    while let Some(l) = lines.get(j) {
        let lt = l.trim_start();
        if lt.is_empty() || lt.len() == l.len() {
            break;
        }
        body.push(lt);
        j += 1;
    }
    Some((label.to_lowercase(), body.join("\n"), j))
}

/// 文書の脚注を集め、本文で初めて参照した順に番号を付ける（参照の無い定義は出さない。GitHub と同じ）。
fn collect_notes(lines: &[&str]) -> Notes {
    // コードブロックの外の行
    let mut outside = vec![true; lines.len()];
    let mut fence: Option<(char, usize)> = None;
    for (k, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        match fence {
            Some((ch, n)) => {
                outside[k] = false;
                if fence_close(t, ch, n) {
                    fence = None;
                }
            }
            None => {
                if l.len() - t.len() < 4
                    && let Some((ch, n, _)) = fence_open(t)
                {
                    outside[k] = false;
                    fence = Some((ch, n));
                }
            }
        }
    }
    let mut defs: HashMap<String, String> = HashMap::new();
    let mut range: Option<Range<usize>> = None;
    let mut i = 0;
    while i < lines.len() {
        if outside[i]
            && let Some((label, body, end)) = footnote_def(lines, i)
        {
            defs.entry(label).or_insert(body);
            range = Some(range.map_or(i..end, |r| r.start..end));
            i = end;
            continue;
        }
        i += 1;
    }
    let mut notes = Notes {
        lines: range.unwrap_or(0..0),
        ..Notes::default()
    };
    if defs.is_empty() {
        return notes;
    }
    for (k, l) in lines.iter().enumerate() {
        if !outside[k] {
            continue;
        }
        // 定義の行の頭の `[^名前]:` は参照ではない
        let mut rest: &str = match footnote_def(lines, k) {
            Some(_) => l.split_once("]:").map_or("", |(_, r)| r),
            None => l,
        };
        while let Some(p) = find_outside_code(rest, "[^") {
            let r = &rest[p + 2..];
            let Some(end) = r.find(']') else {
                break;
            };
            let label = r[..end].to_lowercase();
            if let Some(body) = defs.get(&label)
                && !notes.num.contains_key(&label)
            {
                notes.body.push(body.clone());
                notes.num.insert(label, notes.body.len());
            }
            rest = &r[end..];
        }
    }
    notes
}

/// `<details>` の始まりの行から、開いているか・summary・中身の行・次の行。
/// `</details>` が無ければ最後まで（書いている途中の返答のため）。
fn details_at<'a>(lines: &[&'a str], i: usize) -> Option<(bool, String, Vec<&'a str>, usize)> {
    let t: &'a str = lines[i].trim_start();
    let r = t.strip_prefix("<details")?;
    if !(r.starts_with('>') || r.starts_with(char::is_whitespace)) {
        return None;
    }
    let gt = r.find('>')?;
    let open = r[..gt].split_whitespace().any(|a| {
        let a = a.to_ascii_lowercase();
        a == "open" || a.starts_with("open=")
    });
    let mut cur: &'a str = r[gt + 1..].trim_start();
    let mut j = i + 1;
    // summary（同じ行か、次の行から）
    if cur.is_empty()
        && let Some(l) = lines.get(j)
        && l.trim_start().starts_with("<summary")
    {
        cur = l.trim_start();
        j += 1;
    }
    let mut summary = String::new();
    if let Some(s) = cur.strip_prefix("<summary")
        && (s.starts_with('>') || s.starts_with(char::is_whitespace))
        && let Some(gt) = s.find('>')
    {
        let mut s: &'a str = &s[gt + 1..];
        let mut parts = vec![];
        loop {
            if let Some(p) = s.find("</summary>") {
                parts.push(&s[..p]);
                cur = s[p + "</summary>".len()..].trim_start();
                break;
            }
            parts.push(s);
            match lines.get(j) {
                Some(l) => {
                    s = l;
                    j += 1;
                }
                None => {
                    cur = "";
                    break;
                }
            }
        }
        summary = parts
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    // 中身（入れ子の <details> を数え、対になる </details> まで。コードブロックの中は数えない）
    let mut body: Vec<&'a str> = vec![];
    let mut depth = 0usize;
    let mut fence: Option<(char, usize)> = None;
    let mut pending = (!cur.is_empty()).then_some(cur);
    let mut idx = j;
    loop {
        let line: &'a str = match pending.take() {
            Some(c) => c,
            None => match lines.get(idx) {
                Some(l) => {
                    idx += 1;
                    l
                }
                None => return Some((open, summary, body, idx)),
            },
        };
        let lt = line.trim_start();
        if let Some((ch, n)) = fence {
            if fence_close(lt, ch, n) {
                fence = None;
            }
            body.push(line);
            continue;
        }
        if let Some((ch, n, _)) = fence_open(lt) {
            fence = Some((ch, n));
            body.push(line);
            continue;
        }
        let mut k = 0;
        loop {
            let open_at = line[k..].find("<details").map(|p| k + p).filter(|&p| {
                line[p + "<details".len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c == '>' || c.is_whitespace())
            });
            let close_at = line[k..].find("</details>").map(|p| k + p);
            match (open_at, close_at) {
                (Some(o), c) if c.is_none_or(|c| o < c) => {
                    depth += 1;
                    k = o + 1;
                }
                (_, Some(c)) => {
                    if depth == 0 {
                        let head = &line[..c];
                        if !head.trim().is_empty() {
                            body.push(head);
                        }
                        return Some((open, summary, body, idx));
                    }
                    depth -= 1;
                    k = c + 1;
                }
                _ => break,
            }
        }
        body.push(line);
    }
}

/// 文書の頭の frontmatter（1 行目が `---`、`---` か `...` の行で閉じる YAML）の「キー・値」と、それが占める行の数。
/// 上の段の `キー: 値` だけを項目にし、字下げした行・`- ` の行（入れ子・並び）は前の項目の値に改行で足す。
/// 閉じていない・`キー:` の形でない行がある（区切り線と段落かもしれない）ときは None。
/// 会話の本文には使わない（Explorer のプレビューだけ。`parse` は frontmatter を区切り線と段落のまま扱う）。
pub fn frontmatter(src: &str) -> Option<(Vec<(String, String)>, usize)> {
    let mut lines = src.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut items: Vec<(String, String)> = vec![];
    for (i, l) in lines.enumerate() {
        let t = l.trim_end();
        if t == "---" || t == "..." {
            return Some((items, i + 2));
        }
        if t.trim().is_empty() || t.trim_start().starts_with('#') {
            continue;
        }
        let top = !t.starts_with([' ', '\t']) && !t.starts_with("- ") && t != "-";
        if top {
            let (k, v) = t.split_once(':')?;
            let k = k.trim();
            if k.is_empty() {
                return None;
            }
            let v = v.trim();
            // 複数行の値の印（`|`・`>`）は見せない
            let v = if matches!(v, "|" | ">" | "|-" | ">-") {
                ""
            } else {
                v
            };
            items.push((unquote(k).to_string(), unquote(v).to_string()));
        } else {
            let (_, v) = items.last_mut()?;
            if !v.is_empty() {
                v.push('\n');
            }
            v.push_str(t.trim());
        }
    }
    None
}

/// YAML の `"…"`・`'…'` を外す。
fn unquote(s: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(r) = s.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
            return r;
        }
    }
    s
}

/// 画像だけの行（`![代わりの文字](場所)` を空白で区切って並べたもの）なら、その代わりの文字と場所。
pub fn images_only(line: &str) -> Option<Vec<(String, String)>> {
    let mut rest = line.trim();
    let mut out = vec![];
    while !rest.is_empty() {
        let r = rest.strip_prefix('!')?;
        let (alt, url, used) = link_parts(r)?;
        out.push((alt.to_string(), url.to_string()));
        rest = r[used..].trim_start();
    }
    (!out.is_empty()).then_some(out)
}

/// 見出しの文字から、文書の中のリンク（`#見出し`）の行き先を作る（GitHub と同じ決まり）。
/// 小文字にし、空白は - に、英数字・-・_ と英数字でない文字（日本語など）以外の記号は取り除く。
pub fn slug(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            if c == ' ' {
                Some('-')
            } else if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c)
            } else if c.is_ascii() {
                None
            } else if c.is_alphabetic() || matches!(c, 'ー' | '々') {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

fn strip_indent(l: &str, n: usize) -> &str {
    let k = l.len() - l.trim_start_matches(' ').len();
    &l[k.min(n)..]
}

/// コードブロックの始まり（記号・その数・言語）。
fn fence_open(t: &str) -> Option<(char, usize, &str)> {
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let n = t.chars().take_while(|c| *c == ch).count();
    if n < 3 {
        return None;
    }
    let info = t[n..].trim();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, n, info.split_whitespace().next().unwrap_or("")))
}

fn fence_close(t: &str, ch: char, n: usize) -> bool {
    let k = t.chars().take_while(|c| *c == ch).count();
    k >= n && t[k..].trim().is_empty()
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let n = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&n) {
        return None;
    }
    let rest = &t[n..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim();
    // 末尾の閉じの # は取り除く
    let trimmed = text.trim_end_matches('#');
    let text = if trimmed.is_empty() || trimmed.ends_with(' ') {
        trimmed.trim_end()
    } else {
        text
    };
    Some((n as u8, text))
}

fn is_rule(t: &str) -> bool {
    let s: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    s.len() >= 3 && ['-', '*', '_'].iter().any(|c| s.chars().all(|x| x == *c))
}

/// 箇条書きの印と本文。
fn list_item(t: &str) -> Option<(String, &str)> {
    let (marker, rest) = if let Some(r) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        ("•".to_string(), r)
    } else {
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let after = &t[digits..];
        let r = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))?;
        (format!("{}.", &t[..digits]), r)
    };
    let rest = rest.trim_start();
    if let Some(r) = rest.strip_prefix("[ ] ") {
        return Some(("☐".into(), r));
    }
    if let Some(r) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        return Some(("☑".into(), r));
    }
    Some((marker, rest))
}

/// 表の区切りの行（`|---|:--:|`）なら各列の寄せ。
fn table_delim(l: &str) -> Option<Vec<Align>> {
    let t = l.trim();
    if !t.contains('-') || !t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
        return None;
    }
    let cs = cells(t);
    if cs.is_empty() {
        return None;
    }
    cs.iter()
        .map(|c| {
            let c = c.trim();
            if !c.contains('-') {
                return None;
            }
            Some(match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => Align::Center,
                (false, true) => Align::Right,
                _ => Align::Left,
            })
        })
        .collect()
}

/// 表の 1 行を枠に分ける（`\|` は区切りにしない）。
fn cells(l: &str) -> Vec<String> {
    let t = l.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if t.ends_with('|') && !t.ends_with("\\|") {
        &t[..t.len() - 1]
    } else {
        t
    };
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '|' => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

/// 文中の飾りを解く（脚注の無い文として。テストで使う）。
#[cfg(test)]
pub fn inline(src: &str) -> Rich {
    inline_with(src, &Notes::default())
}

/// 文中の飾りを解く（脚注の参照 `[^名前]` は、定義のあるものだけ番号のリンクにする）。
fn inline_with(src: &str, notes: &Notes) -> Rich {
    let mut r = Rich::default();
    walk(src, Style::default(), &mut r, notes);
    r
}

/// 脚注の番号の文字（上付きの数字）。
fn superscript(n: usize) -> String {
    n.to_string()
        .chars()
        .map(|c| match c {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            _ => '⁹',
        })
        .collect()
}

/// 脚注の参照のリンクの行き先（`#fn-1` など。Explorer は脚注の並びへ移る）。
pub fn footnote_anchor(n: usize) -> String {
    format!("fn-{n}")
}

const ESCAPABLE: &str = "\\`*_{}[]()#+-.!|~<>";

fn walk(s: &str, st: Style, out: &mut Rich, notes: &Notes) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut lit = String::new();
    let flush = |lit: &mut String, out: &mut Rich| {
        out.push(lit, st);
        lit.clear();
    };
    while i < s.len() {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap();
        // 逃がし（\*）
        if c == '\\'
            && let Some(n) = rest[1..].chars().next()
            && ESCAPABLE.contains(n)
        {
            lit.push(n);
            i += 1 + n.len_utf8();
            continue;
        }
        // コード
        if c == '`' {
            let n = rest.bytes().take_while(|x| *x == b'`').count();
            let fence = &rest[..n];
            if let Some(end) = rest[n..].find(fence) {
                // 同じ数の ` で閉じる（それより長い連なりは閉じとみなさない）
                let after = n + end + n;
                if rest.as_bytes().get(after) != Some(&b'`') {
                    flush(&mut lit, out);
                    let mut code = &rest[n..n + end];
                    if code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') {
                        code = &code[1..code.len() - 1];
                    }
                    out.push(&code.replace('\n', " "), Style { code: true, ..st });
                    i += after;
                    continue;
                }
            }
            lit.push_str(fence);
            i += n;
            continue;
        }
        // 画像は代わりの文字をリンクとして出す
        if c == '!'
            && rest[1..].starts_with('[')
            && let Some((label, url, used)) = link_parts(&rest[1..])
        {
            flush(&mut lit, out);
            let label = if label.is_empty() { "画像" } else { label };
            push_link(out, &format!("🖼 {label}"), url, st);
            i += 1 + used;
            continue;
        }
        // 脚注の参照
        if rest.starts_with("[^")
            && let Some(end) = rest.find(']')
            && let Some(n) = notes.num.get(&rest[2..end].to_lowercase())
        {
            flush(&mut lit, out);
            push_link(
                out,
                &superscript(*n),
                &format!("#{}", footnote_anchor(*n)),
                st,
            );
            i += end + 1;
            continue;
        }
        if c == '['
            && let Some((label, url, used)) = link_parts(rest)
        {
            flush(&mut lit, out);
            let start = out.text.len();
            walk(label, Style { link: true, ..st }, out, notes);
            out.links.push((start..out.text.len(), url.to_string()));
            i += used;
            continue;
        }
        // <https://…>
        if c == '<'
            && let Some(end) = rest.find('>')
            && is_url(&rest[1..end])
            && !rest[1..end].contains(char::is_whitespace)
        {
            flush(&mut lit, out);
            push_link(out, &rest[1..end], &rest[1..end], st);
            i += end + 1;
            continue;
        }
        // 裸の URL
        if (c == 'h') && is_url(rest) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let end = rest
                .find(|ch: char| ch.is_whitespace() || "<>\"'）」、。".contains(ch))
                .unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ')', ':', ';', '!', '?']);
            if url.len() > "https://".len() {
                flush(&mut lit, out);
                push_link(out, url, url, st);
                i += url.len();
                continue;
            }
        }
        // 太字・斜体・打ち消し
        if let Some((delim, add)) = emphasis(rest, st)
            && left_flanking(s, i, delim.len())
            && let Some(end) = closing(s, i + delim.len(), delim)
        {
            flush(&mut lit, out);
            walk(&s[i + delim.len()..end], add, out, notes);
            i = end + delim.len();
            continue;
        }
        lit.push(c);
        i += c.len_utf8();
    }
    flush(&mut lit, out);
}

fn push_link(out: &mut Rich, label: &str, url: &str, st: Style) {
    let start = out.text.len();
    out.push(label, Style { link: true, ..st });
    out.links.push((start..out.text.len(), url.to_string()));
}

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// `[文字](URL)` の文字・URL・使った長さ。
fn link_parts(s: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0;
    let mut close = None;
    for (k, ch) in s.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(k);
                    break;
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    let close = close?;
    let after = &s[close + 1..];
    let inner = after.strip_prefix('(')?;
    let end = inner.find(')')?;
    let target = inner[..end].trim();
    // 題名（"…"）は捨てる
    let url = target.split_whitespace().next().unwrap_or("");
    let url = url.trim_start_matches('<').trim_end_matches('>');
    if url.is_empty() {
        return None;
    }
    Some((&s[1..close], url, close + 1 + 1 + end + 1))
}

/// 飾りの記号と、その内側の飾り。
fn emphasis(rest: &str, st: Style) -> Option<(&'static str, Style)> {
    for (d, f) in [
        ("***", 3u8),
        ("___", 3),
        ("**", 1),
        ("__", 1),
        ("~~", 4),
        ("*", 2),
        ("_", 2),
    ] {
        if rest.starts_with(d) {
            let mut s = st;
            match f {
                1 => s.bold = true,
                2 => s.italic = true,
                3 => {
                    s.bold = true;
                    s.italic = true
                }
                _ => s.strike = true,
            }
            return Some((d, s));
        }
    }
    None
}

/// 開きの記号として使えるか（直後が空白でない・`_` は語の途中でない）。
fn left_flanking(s: &str, i: usize, n: usize) -> bool {
    let next = s[i + n..].chars().next();
    if next.is_none_or(char::is_whitespace) {
        return false;
    }
    if s[i..].starts_with('_') {
        let prev = s[..i].chars().next_back();
        if prev.is_some_and(|c| c.is_alphanumeric()) {
            return false;
        }
    }
    true
}

/// 閉じの記号の位置（直前が空白でない・`_` は直後が語の途中でない）。
fn closing(s: &str, from: usize, delim: &str) -> Option<usize> {
    let ch = delim.chars().next().unwrap();
    let mut k = from;
    while let Some(p) = s[k..].find(delim) {
        let at = k + p;
        let run = s[at..].chars().take_while(|c| *c == ch).count();
        let prev = s[..at].chars().next_back();
        let after = s[at + delim.len()..].chars().next();
        let ok_prev = at > from && prev.is_some_and(|c| !c.is_whitespace());
        let ok_after = ch != '_' || after.is_none_or(|c| !c.is_alphanumeric());
        if ok_prev && ok_after {
            // 記号が多く連なるときは後ろ寄りで閉じる（`**a *b***` の内側に `*` を残す）
            return Some(at + run.saturating_sub(delim.len()));
        }
        k = at + run;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(r: &Rich) -> Vec<(String, Style)> {
        let mut at = 0;
        r.runs
            .iter()
            .map(|(n, s)| {
                let t = r.text[at..at + n].to_string();
                at += n;
                (t, *s)
            })
            .collect()
    }

    #[test]
    fn blocks() {
        let src = "# 見出し #\n\n本文1\n本文2\n\n- a\n  - b\n1. c\n- [x] done\n\n```rust\nfn x() {}\n\n  y\n```\n> 引用\n> 続き\n\n---\n|a|b|\n|:-|-:|\n|1|2|\n|3|\n";
        let b = parse(src);
        assert_eq!(b[0], Block::Heading(1, Rich::plain("見出し")));
        assert_eq!(b[1], Block::Para(Rich::plain("本文1\n本文2")));
        assert!(
            matches!(&b[2], Block::Item { depth: 0, marker, body } if marker == "•" && body.text == "a")
        );
        assert!(matches!(&b[3], Block::Item { depth: 1, body, .. } if body.text == "b"));
        assert!(matches!(&b[4], Block::Item { marker, .. } if marker == "1."));
        assert!(
            matches!(&b[5], Block::Item { marker, body, .. } if marker == "☑" && body.text == "done")
        );
        assert_eq!(
            b[6],
            Block::Code {
                lang: "rust".into(),
                text: "fn x() {}\n\n  y".into()
            }
        );
        assert_eq!(b[7], Block::Quote(Rich::plain("引用\n続き")));
        assert_eq!(b[8], Block::Rule);
        let Block::Table {
            aligns,
            header,
            rows,
        } = &b[9]
        else {
            panic!("{:?}", b[9]);
        };
        assert_eq!(aligns, &[Align::Left, Align::Right]);
        assert_eq!(header[1].text, "b");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][1].text, "");
        assert_eq!(b.len(), 10);
    }

    #[test]
    fn unterminated_fence_runs_to_end() {
        let b = parse("前\n```\nlet a = 1;\nlet b");
        assert_eq!(
            b[1],
            Block::Code {
                lang: "".into(),
                text: "let a = 1;\nlet b".into()
            }
        );
    }

    #[test]
    fn inline_styles() {
        let r = inline("a **太字** と *斜体* と `co*de` と ~~消し~~");
        let s = styled(&r);
        assert_eq!(r.text, "a 太字 と 斜体 と co*de と 消し");
        assert!(s.iter().any(|(t, st)| t == "太字" && st.bold));
        assert!(s.iter().any(|(t, st)| t == "斜体" && st.italic));
        assert!(s.iter().any(|(t, st)| t == "co*de" && st.code));
        assert!(s.iter().any(|(t, st)| t == "消し" && st.strike));
    }

    #[test]
    fn nested_and_unbalanced() {
        let r = inline("**太字の中の *斜体***");
        assert_eq!(r.text, "太字の中の 斜体");
        let s = styled(&r);
        assert!(s.iter().any(|(t, st)| t == "斜体" && st.bold && st.italic));
        // 閉じていない記号はそのまま
        assert_eq!(inline("2 * 3 = 6、a*b").text, "2 * 3 = 6、a*b");
        assert_eq!(inline("**閉じない").text, "**閉じない");
        // 語の途中の _ は飾りにしない
        assert_eq!(inline("snake_case_name").text, "snake_case_name");
        assert_eq!(inline(r"\*そのまま\*").text, "*そのまま*");
    }

    #[test]
    fn links() {
        let r =
            inline("見て [ドキュメント](https://example.com/a) と https://x.dev/p. と <http://h/>");
        assert_eq!(r.text, "見て ドキュメント と https://x.dev/p. と http://h/");
        assert_eq!(r.links.len(), 3);
        assert_eq!(r.links[0].1, "https://example.com/a");
        assert_eq!(&r.text[r.links[0].0.clone()], "ドキュメント");
        assert_eq!(r.links[1].1, "https://x.dev/p");
    }

    #[test]
    fn html_stays_as_text() {
        let b = parse("<script>alert(1)</script>\n<b>太</b>");
        assert_eq!(
            b,
            vec![Block::Para(Rich::plain(
                "<script>alert(1)</script>\n<b>太</b>"
            ))]
        );
    }

    #[test]
    fn blocks_know_their_source_lines() {
        let src = "# 見出し\n\n段落の\n続き\n\n- a\n  続き\n- b\n\n```rs\nfn x() {}\n```\n> 引用\n\n| a | b |\n|---|---|\n| 1 | 2 |";
        let r: Vec<Range<usize>> = parse_lines(src).into_iter().map(|(_, r)| r).collect();
        assert_eq!(r, vec![0..1, 2..4, 5..7, 7..8, 9..12, 12..13, 14..17]);
    }

    #[test]
    fn gfm_alerts() {
        let b = parse(
            "> [!NOTE]\n> 本文の **太字**\n>\n> - 項目\n\n> [!caution]\n> 注意\n\n> [!UNKNOWN]\n> ふつうの引用\n\n> [!TIP]",
        );
        let Block::Alert { kind, body } = &b[0] else {
            panic!("{:?}", b[0]);
        };
        assert_eq!(*kind, AlertKind::Note);
        assert_eq!(body[0], Block::Para(inline("本文の **太字**")));
        assert!(matches!(&body[1], Block::Item { body, .. } if body.text == "項目"));
        assert!(matches!(
            &b[1],
            Block::Alert {
                kind: AlertKind::Caution,
                ..
            }
        ));
        // 知らない種類・中身の無いものはふつうの引用
        assert_eq!(b[2], Block::Quote(Rich::plain("[!UNKNOWN]\nふつうの引用")));
        assert_eq!(b[3], Block::Quote(Rich::plain("[!TIP]")));
        for (k, t) in [
            ("NOTE", "Note"),
            ("TIP", "Tip"),
            ("IMPORTANT", "Important"),
            ("WARNING", "Warning"),
            ("CAUTION", "Caution"),
        ] {
            let b = parse(&format!("> [!{k}]\n> x"));
            assert!(matches!(&b[0], Block::Alert { kind, .. } if kind.title() == t));
        }
    }

    #[test]
    fn gfm_details() {
        let src = "前\n<details>\n<summary>詳しく</summary>\n\n- a\n\n```\n</details>\n```\n</details>\n後";
        let b = parse_lines(src);
        assert_eq!(b[0].0, Block::Para(Rich::plain("前")));
        let Block::Details {
            open,
            summary,
            body,
        } = &b[1].0
        else {
            panic!("{:?}", b[1]);
        };
        assert!(!open);
        assert_eq!(summary.text, "詳しく");
        assert!(matches!(&body[0], Block::Item { body, .. } if body.text == "a"));
        // コードブロックの中の </details> では閉じない
        assert_eq!(
            body[1],
            Block::Code {
                lang: "".into(),
                text: "</details>".into()
            }
        );
        assert_eq!(b[1].1, 1..10);
        assert_eq!(b[2].0, Block::Para(Rich::plain("後")));
        // 1 行に書いたもの・入れ子・open・summary の無いもの・閉じていないもの
        let b = parse(
            "<details open><summary>外</summary>\n<details><summary>内</summary>中</details>\n</details>\n<details>\n本文",
        );
        let Block::Details {
            open: true,
            summary,
            body,
        } = &b[0]
        else {
            panic!("{:?}", b[0]);
        };
        assert_eq!(summary.text, "外");
        assert!(
            matches!(&body[0], Block::Details { open: false, summary, body } if summary.text == "内" && body == &vec![Block::Para(Rich::plain("中"))])
        );
        assert!(
            matches!(&b[1], Block::Details { summary, body, .. } if summary.text == "Details" && body == &vec![Block::Para(Rich::plain("本文"))])
        );
        assert_eq!(count_details(&b), 3);
    }

    #[test]
    fn gfm_footnotes() {
        let src = "本文[^b]と[^a]、無い[^x]。`[^a]`\n\n[^a]: 注 A\n    続き\n[^b]: 注 **B**\n[^c]: 使わない注\n\n後";
        let b = parse_lines(src);
        let Block::Para(r) = &b[0].0 else {
            panic!("{:?}", b[0]);
        };
        // 初めて参照した順に番号を付ける。定義の無いもの・コードの中は文字のまま
        assert_eq!(r.text, "本文¹と²、無い[^x]。[^a]");
        assert_eq!(r.links.len(), 2);
        assert_eq!(r.links[0].1, "#fn-1");
        assert_eq!(&r.text[r.links[1].0.clone()], "²");
        // 定義の行は本文に出さず、末尾にまとめる
        assert_eq!(b[1].0, Block::Para(Rich::plain("後")));
        let Block::Footnotes(n) = &b[2].0 else {
            panic!("{:?}", b[2]);
        };
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].0, 1);
        assert_eq!(n[0].1.text, "注 B");
        assert_eq!(n[1].1.text, "注 A\n続き");
        assert_eq!(b[2].1, 2..6);
        assert_eq!(b.len(), 3);
        // コードブロックの中の定義・参照は扱わない
        let b = parse("```\n[^a]: x\n```\n[^a]");
        assert_eq!(b.len(), 2);
    }

    #[test]
    fn html_comments_are_hidden() {
        let b = parse("a <!-- 隠す --> b\n<!--\n複数行\n-->\nc <!-- 続く\n行 --> d");
        assert_eq!(b[0], Block::Para(Rich::plain("a  b")));
        assert_eq!(b[1], Block::Para(Rich::plain("c \nd")));
        assert_eq!(b.len(), 2);
        // 行の頭から始まり閉じていないコメントは最後まで隠す
        assert_eq!(
            parse("前\n\n<!-- 書きかけ\n後"),
            vec![Block::Para(Rich::plain("前"))]
        );
        // 文の途中で閉じていないものは文字のまま
        assert_eq!(
            parse("a <!-- b"),
            vec![Block::Para(Rich::plain("a <!-- b"))]
        );
    }

    #[test]
    fn html_comments_in_code_stay() {
        let b = parse("```html\n<!-- 残す -->\n```\n`<!-- これも -->` 残す");
        assert_eq!(
            b[0],
            Block::Code {
                lang: "html".into(),
                text: "<!-- 残す -->".into()
            }
        );
        let Block::Para(r) = &b[1] else {
            panic!("{:?}", b[1]);
        };
        assert_eq!(r.text, "<!-- これも --> 残す");
    }

    #[test]
    fn unknown_html_stays_as_text() {
        let b = parse(
            "<div align=\"center\">\n<kbd>Ctrl</kbd> <img src=x onerror=alert(1)>\n</div>\n<detailsx>x</detailsx>",
        );
        assert_eq!(
            b,
            vec![Block::Para(Rich::plain(
                "<div align=\"center\">\n<kbd>Ctrl</kbd> <img src=x onerror=alert(1)>\n</div>\n<detailsx>x</detailsx>"
            ))]
        );
    }

    #[test]
    fn heading_slugs() {
        assert_eq!(slug("Hello, World!"), "hello-world");
        assert_eq!(slug("3.6 レビュー依頼（人間へ）"), "36-レビュー依頼人間へ");
        assert_eq!(slug("a_b-c"), "a_b-c");
    }

    #[test]
    fn image_lines() {
        assert_eq!(
            images_only(" ![図 1](img/a.png)  ![](b.svg \"題\")"),
            Some(vec![
                ("図 1".to_string(), "img/a.png".to_string()),
                (String::new(), "b.svg".to_string())
            ])
        );
        assert_eq!(images_only("文 ![a](b.png)"), None);
        assert_eq!(images_only("[![a](b.png)](c)"), None);
    }

    #[test]
    fn frontmatter_items() {
        let src = "---\ntitle: \"架空の文書\"\ntags:\n  - a\n  - b\n# コメント\n\ndate: 2026-01-01\n---\n# 本文\n";
        let (items, n) = frontmatter(src).unwrap();
        assert_eq!(n, 9);
        assert_eq!(
            items,
            vec![
                ("title".to_string(), "架空の文書".to_string()),
                ("tags".to_string(), "- a\n- b".to_string()),
                ("date".to_string(), "2026-01-01".to_string()),
            ]
        );
        // 閉じていない・キーの形でない・頭でないものは frontmatter にしない
        assert_eq!(frontmatter("---\ntitle: a\n"), None);
        assert_eq!(frontmatter("---\nただの段落\n---\n"), None);
        assert_eq!(frontmatter("# 見出し\n---\na: b\n---\n"), None);
        // 空の frontmatter
        assert_eq!(frontmatter("---\n---\n本文"), Some((vec![], 2)));
        // 会話の解析（parse）は今までどおり区切り線と段落
        assert_eq!(parse("---\na: b\n---\n")[0], Block::Rule);
    }
}
