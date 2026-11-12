//! 会話の本文に使う、小さな Markdown の解析（依存を増やさないため自前で持つ）。
//!
//! 扱うもの: 見出し・箇条書き（番号・チェック付きも）・コードブロック・表・引用・区切り線、
//! 文中の太字・斜体・打ち消し・コード・リンク（`[文字](URL)`・`<URL>`・裸の http(s) の URL）。
//! HTML は解釈しない（タグも文字のまま見せる）。画面は文字として描くだけなので、
//! claude の返答にタグや script が含まれていても動くことはない。
//!
//! 段落の中の改行はそのまま残す（会話では改行で区切って書くことが多いため）。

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
}

/// 本文をまとまり（ブロック）に分ける。
pub fn parse(src: &str) -> Vec<Block> {
    parse_lines(src).into_iter().map(|(b, _)| b).collect()
}

/// 本文をまとまりに分け、それぞれが元の文字の何行目から何行目か（0 始まり・終わりは含まない）を添える。
pub fn parse_lines(src: &str) -> Vec<(Block, Range<usize>)> {
    let lines: Vec<&str> = src.lines().collect();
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

/// 文中の飾りを解く。
pub fn inline(src: &str) -> Rich {
    let mut r = Rich::default();
    walk(src, Style::default(), &mut r);
    r
}

const ESCAPABLE: &str = "\\`*_{}[]()#+-.!|~<>";

fn walk(s: &str, st: Style, out: &mut Rich) {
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
        if c == '['
            && let Some((label, url, used)) = link_parts(rest)
        {
            flush(&mut lit, out);
            let start = out.text.len();
            walk(label, Style { link: true, ..st }, out);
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
            walk(&s[i + delim.len()..end], add, out);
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
}
