//! 知らせや一覧に載せるための、文字列の短縮。

/// 先頭の行だけを、`n` 文字まで（超えたら … を付ける）。
pub fn first_line(s: &str, n: usize) -> String {
    clip(s.lines().next().unwrap_or(""), n)
}

/// 改行を空白にして 1 行にし、`n` 文字まで（超えたら … を付ける）。
pub fn flatten(s: &str, n: usize) -> String {
    clip(&s.replace('\n', " "), n)
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Markdown の画像（`![must](https://…)`・`![must][ref]`）と HTML の `<img alt="must" …>` を、
/// alt の文字（`[must]`。alt が空なら `[画像]`）に置き換える。レビューのラベル画像で始まる本文の要点を読めるようにする。
pub fn images_to_alt(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let md = rest.find("![");
        let html = find_ci(rest, "<img");
        let (at, is_md) = match (md, html) {
            (Some(a), Some(b)) if b < a => (b, false),
            (Some(a), _) => (a, true),
            (None, Some(b)) => (b, false),
            (None, None) => break,
        };
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let parsed = if is_md {
            md_image(tail)
        } else {
            html_image(tail)
        };
        match parsed {
            Some((alt, len)) => {
                let alt = alt.trim();
                out.push('[');
                out.push_str(if alt.is_empty() { "画像" } else { alt });
                out.push(']');
                rest = &tail[len..];
            }
            None => {
                // 画像の記法ではなかった: 1 文字だけ進める
                let n = tail.chars().next().map(char::len_utf8).unwrap_or(1);
                out.push_str(&tail[..n]);
                rest = &tail[n..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 大文字・小文字を問わずに探す（ASCII の語だけ）。
fn find_ci(s: &str, pat: &str) -> Option<usize> {
    s.as_bytes()
        .windows(pat.len())
        .position(|w| w.eq_ignore_ascii_case(pat.as_bytes()))
}

/// `![alt](url)` か `![alt][ref]` なら（alt, 記法の長さ）。
fn md_image(s: &str) -> Option<(&str, usize)> {
    let close = s[2..].find(']')? + 2;
    let alt = &s[2..close];
    if alt.contains('\n') {
        return None;
    }
    let end = match s[close + 1..].chars().next()? {
        '(' => ')',
        '[' => ']',
        _ => return None,
    };
    let body = &s[close + 2..];
    let stop = body.find(end)?;
    if body[..stop].contains('\n') {
        return None;
    }
    Some((alt, close + 2 + stop + 1))
}

/// `<img … alt="x" …>` なら（alt, タグの長さ）。alt が無ければ空。
fn html_image(s: &str) -> Option<(&str, usize)> {
    let end = s.find('>')? + 1;
    let tag = &s[..end];
    let next = tag.as_bytes().get(4).copied()?;
    if !(next.is_ascii_whitespace() || next == b'/' || next == b'>') {
        return None;
    }
    let alt = find_ci(tag, "alt=")
        .and_then(|i| {
            let v = &tag[i + 4..];
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                let v = &v[1..];
                Some(&v[..v.find(q)?])
            } else {
                Some(&v[..v.find(|c: char| c.is_whitespace() || c == '>' || c == '/')?])
            }
        })
        .unwrap_or("");
    Some((alt, end))
}

/// 本文の要点: 画像を alt の文字に置き換え、空でない行を空白でつないで 1 行にし、`n` 文字まで。
/// 先頭の行がラベル（`[must]` など）だけでも、続く本文が見える。
pub fn gist(body: &str, n: usize) -> String {
    let s = images_to_alt(body);
    let line = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    clip(&line, n)
}

/// 大きさを読みやすく（1.2 GB など）。
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortening() {
        assert_eq!(first_line("一行目\n二行目", 10), "一行目");
        assert_eq!(flatten("一行目\n二行目", 10), "一行目 二行目");
        assert_eq!(first_line("あいうえお", 3), "あいう…");
        assert_eq!(flatten("abc", 3), "abc");
        assert_eq!(first_line("", 3), "");
    }

    #[test]
    fn images_become_alt_text() {
        // 例は架空のもの
        assert_eq!(
            images_to_alt("![must](https://example.invalid/must.png) 名前を変えて"),
            "[must] 名前を変えて"
        );
        assert_eq!(images_to_alt("![](x.png)と![ask][1]"), "[画像]と[ask]");
        assert_eq!(
            images_to_alt(r#"<img src="x.png" alt="nit" width="20"/>細かい点"#),
            "[nit]細かい点"
        );
        assert_eq!(images_to_alt("<IMG SRC=x.png>"), "[画像]");
        // 画像でないものはそのまま
        assert_eq!(images_to_alt("a ![b c"), "a ![b c");
        assert_eq!(images_to_alt("![x] だけ"), "![x] だけ");
        assert_eq!(images_to_alt("<image> と <imgx>"), "<image> と <imgx>");
        assert_eq!(
            images_to_alt("日本語の![ラベル](u)の後"),
            "日本語の[ラベル]の後"
        );
    }

    #[test]
    fn gist_joins_lines_after_images() {
        let body = "![must](https://example.invalid/labels/must.png)\n\n  この関数は unwrap しないでください\n詳しくは下に";
        assert_eq!(
            gist(body, 60),
            "[must] この関数は unwrap しないでください 詳しくは下に"
        );
        assert_eq!(gist(body, 10), "[must] この関…");
        assert_eq!(gist("\n \n", 10), "");
    }
}
