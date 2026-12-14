//! Markdown の中の HTML のタグを読む小さな部品（Explorer のプレビュー用。依存を増やさないため自前で持つ）。
//!
//! 描く先は WebView ではなく gpui の部品なので、HTML をそのまま描くことはしない。
//! markdown.rs が、ここで読んだタグのうち許したもの（太字・リンク・改行など）だけを飾りに置き換え、
//! それ以外のタグは消す。script・style などは中身ごと消す。
//! リンク・画像の行き先は、http(s)・mailto・相対パス・`#…` だけを通す（javascript: や data: は通さない）。

/// 読んだ 1 つのタグ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// 小文字にした名前
    pub name: String,
    /// `</name>`
    pub closing: bool,
    /// `<name … />`
    pub self_closing: bool,
    /// 属性（名前は小文字。値の文字参照は戻したもの。値の無いものは空）
    pub attrs: Vec<(String, String)>,
    /// タグの長さ（バイト）
    pub len: usize,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// 1 つのタグとして読む長さの上限（`<` の後ろに `>` が無い長い文で、何度も最後まで探さないように）。
const MAX_TAG_LEN: usize = 4096;

/// `s` の頭がタグなら読む（`<名前 属性…>`・`</名前>`。名前は英字で始まる）。
/// タグでなければ None（`a < b`・`<https://…>` などはタグにしない）。
pub fn parse_tag(s: &str) -> Option<Tag> {
    let b = s.as_bytes();
    if b.first() != Some(&b'<') {
        return None;
    }
    // 上限の中に > が無ければタグでない（先に安く確かめる）
    if !b[..b.len().min(MAX_TAG_LEN)].contains(&b'>') {
        return None;
    }
    let mut i = 1;
    let closing = b.get(i) == Some(&b'/');
    if closing {
        i += 1;
    }
    if !b.get(i).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let start = i;
    while b
        .get(i)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-')
    {
        i += 1;
    }
    let name = s[start..i].to_ascii_lowercase();
    // 名前の直後は空白・/・> だけ（`<https:` などはタグでない）
    match b.get(i) {
        Some(c) if c.is_ascii_whitespace() || *c == b'/' || *c == b'>' => {}
        _ => return None,
    }
    let mut attrs = vec![];
    let mut self_closing = false;
    loop {
        if i > MAX_TAG_LEN {
            return None;
        }
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        match b.get(i)? {
            b'>' => {
                i += 1;
                break;
            }
            b'/' => {
                i += 1;
                if b.get(i) == Some(&b'>') {
                    self_closing = true;
                    i += 1;
                    break;
                }
                continue;
            }
            _ => {}
        }
        // 属性の名前
        let ns = i;
        while b
            .get(i)
            .is_some_and(|c| !c.is_ascii_whitespace() && !b"=>/\"'<".contains(c))
        {
            i += 1;
        }
        if i == ns {
            // 名前に使えない文字（" ' < など）は 1 つ読み飛ばす
            i += 1;
            continue;
        }
        let an = s[ns..i].to_ascii_lowercase();
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let mut value = String::new();
        if b.get(i) == Some(&b'=') {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            match b.get(i) {
                Some(&q @ (b'"' | b'\'')) => {
                    let vs = i + 1;
                    let end = s.get(vs..)?.find(q as char)?;
                    if end > MAX_TAG_LEN {
                        return None;
                    }
                    value = decode_entities(&s[vs..vs + end]);
                    i = vs + end + 1;
                }
                _ => {
                    let vs = i;
                    while b
                        .get(i)
                        .is_some_and(|c| !c.is_ascii_whitespace() && *c != b'>')
                    {
                        i += 1;
                    }
                    value = decode_entities(&s[vs..i]);
                }
            }
        }
        if !an.is_empty() {
            attrs.push((an, value));
        }
    }
    Some(Tag {
        name,
        closing,
        self_closing,
        attrs: if closing { vec![] } else { attrs },
        len: i,
    })
}

/// タグの扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 中身ごと消す（script・style など）
    DropAll,
    /// 中身の無いタグ（br・img など）
    Void,
    /// 飾りを付ける（中身は残す）
    Inline(Deco),
    /// まとまりの区切り（前後で改行する。中身は残す）
    Block { bold: bool },
    /// 表の欄の区切り（前に空白を置く）
    Cell { bold: bool },
    /// タグだけを消す（中身は残す）
    Unwrap,
}

/// 文字の飾り。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deco {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    Plain,
}

/// タグの名前から扱いを決める（許したもの以外は、タグだけを消す）。
pub fn kind(name: &str) -> Kind {
    match name {
        "script" | "style" | "iframe" | "object" | "embed" | "applet" | "frame" | "frameset"
        | "form" | "textarea" | "select" | "noscript" | "noembed" | "template" | "title"
        | "head" | "svg" | "math" | "xmp" | "plaintext" | "canvas" | "audio" | "video" => {
            Kind::DropAll
        }
        "br" | "hr" | "img" | "wbr" | "input" | "meta" | "link" | "base" | "col" | "area"
        | "source" | "track" | "param" => Kind::Void,
        "strong" | "b" => Kind::Inline(Deco::Bold),
        "em" | "i" | "cite" | "var" | "dfn" => Kind::Inline(Deco::Italic),
        "del" | "s" | "strike" => Kind::Inline(Deco::Strike),
        "code" | "kbd" | "samp" | "tt" => Kind::Inline(Deco::Code),
        "a" => Kind::Inline(Deco::Link),
        "sup" | "sub" | "span" | "u" | "ins" | "mark" | "small" | "abbr" | "q" | "font" => {
            Kind::Inline(Deco::Plain)
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "summary" | "dt" | "caption" => {
            Kind::Block { bold: true }
        }
        "p" | "div" | "pre" | "blockquote" | "ul" | "ol" | "li" | "dl" | "dd" | "table"
        | "thead" | "tbody" | "tfoot" | "tr" | "details" | "section" | "article" | "header"
        | "footer" | "nav" | "aside" | "main" | "figure" | "figcaption" | "center" | "address"
        | "picture" => Kind::Block { bold: false },
        "td" | "th" => Kind::Cell { bold: name == "th" },
        _ => Kind::Unwrap,
    }
}

/// `s`（開きのタグの直後から）の中で、対になる `</name>` の位置と、その閉じのタグの後ろの位置。
/// 見つからなければ None。大文字・小文字は問わない。
pub fn find_close(s: &str, name: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(p) = s[from..].find("</") {
        let at = from + p;
        let rest = &s[at + 2..];
        if rest.len() >= name.len()
            && rest.is_char_boundary(name.len())
            && rest[..name.len()].eq_ignore_ascii_case(name)
            && let Some(t) = parse_tag(&s[at..])
            && t.closing
            && t.name == name
        {
            return Some((at, at + t.len));
        }
        from = at + 2;
    }
    None
}

/// リンク・画像の行き先として通してよいか（http(s)・mailto・相対パス・`#…`）。
/// 空白・制御文字を除いてから、`:` が `/` `?` `#` より前にあれば scheme とみなす。
pub fn safe_url(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    let scheme_end = cleaned.find([':', '/', '?', '#']);
    if let Some(p) = scheme_end
        && cleaned[p..].starts_with(':')
    {
        let scheme = cleaned[..p].to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
            return None;
        }
    }
    Some(url.to_string())
}

/// `s` の頭が文字参照（`&amp;`・`&#60;`・`&#x3c;` など）なら、戻した文字と長さ。
pub fn entity_at(s: &str) -> Option<(char, usize)> {
    let rest = s.strip_prefix('&')?;
    let end = rest.char_indices().take(12).find(|(_, c)| *c == ';')?.0;
    let body = &rest[..end];
    let ch = if let Some(num) = body.strip_prefix('#') {
        let n = match num.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        match n {
            0 => '\u{FFFD}',
            n => char::from_u32(n).unwrap_or('\u{FFFD}'),
        }
    } else {
        match body {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            "copy" => '©',
            "reg" => '®',
            "trade" => '™',
            "hellip" => '…',
            "mdash" => '—',
            "ndash" => '–',
            "laquo" => '«',
            "raquo" => '»',
            "lsquo" => '‘',
            "rsquo" => '’',
            "ldquo" => '“',
            "rdquo" => '”',
            "times" => '×',
            "divide" => '÷',
            "middot" => '·',
            "bull" => '•',
            "rarr" => '→',
            "larr" => '←',
            "uarr" => '↑',
            "darr" => '↓',
            "check" => '✓',
            "deg" => '°',
            "plusmn" => '±',
            "yen" => '¥',
            "emsp" | "ensp" | "thinsp" => ' ',
            "zwj" => '\u{200d}',
            "zwnj" => '\u{200c}',
            _ => return None,
        }
    };
    Some((ch, 1 + end + 1))
}

/// 文字参照を戻す（知らないものはそのまま）。
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        if rest.starts_with('&')
            && let Some((c, n)) = entity_at(rest)
        {
            out.push(c);
            i += n;
            continue;
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// タグを消して中身の文字だけにする（script などは中身ごと消す。`<pre>` の中身に使う）。文字参照も戻す。
pub fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        if rest.starts_with('<')
            && let Some(t) = parse_tag(rest)
        {
            i += t.len;
            if !t.closing && !t.self_closing && kind(&t.name) == Kind::DropAll {
                i += find_close(&s[i..], &t.name).map_or(s.len() - i, |(_, e)| e);
            } else if t.name == "br" {
                out.push('\n');
            }
            continue;
        }
        if rest.starts_with('&')
            && let Some((c, n)) = entity_at(rest)
        {
            out.push(c);
            i += n;
            continue;
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_and_attributes() {
        let t = parse_tag(r#"<A HREF="./x.md#見出し" class='m' data-x=1 hidden>rest"#).unwrap();
        assert_eq!(t.name, "a");
        assert!(!t.closing);
        assert_eq!(t.attr("href"), Some("./x.md#見出し"));
        assert_eq!(t.attr("class"), Some("m"));
        assert_eq!(t.attr("data-x"), Some("1"));
        assert_eq!(t.attr("hidden"), Some(""));
        assert_eq!(
            &r#"<A HREF="./x.md#見出し" class='m' data-x=1 hidden>rest"#[t.len..],
            "rest"
        );
        let c = parse_tag("</Strong >x").unwrap();
        assert!(c.closing);
        assert_eq!(c.name, "strong");
        assert!(parse_tag("<br/>").unwrap().self_closing);
        assert!(parse_tag("<br />").unwrap().self_closing);
        // 値の中の > は区切りにしない・文字参照は戻す
        let t = parse_tag(r#"<img alt="a>b &amp; c" src=x.png>"#).unwrap();
        assert_eq!(t.attr("alt"), Some("a>b & c"));
        assert_eq!(t.attr("src"), Some("x.png"));
    }

    #[test]
    fn rejects_non_tags() {
        for s in [
            "< b",
            "<1>",
            "<https://e.com>",
            "<a href=\"x",
            "<a",
            "<",
            "<>",
            "</>",
            "<日本>",
        ] {
            assert_eq!(parse_tag(s), None, "{s}");
        }
        // とても長い属性（> の無いもの）は途中であきらめる
        let long = format!("<a title={}", "x ".repeat(10_000));
        assert_eq!(parse_tag(&long), None);
    }

    #[test]
    fn finds_closing_tag_ignoring_case() {
        let s = "a <b>x</b> </SCRIPT >tail";
        let (at, end) = find_close(s, "script").unwrap();
        assert_eq!(&s[at..end], "</SCRIPT >");
        assert_eq!(find_close("no close", "script"), None);
    }

    #[test]
    fn filters_urls() {
        for ok in [
            "https://e.com/x",
            "http://e.com",
            "mailto:a@example.com",
            "./x.md#見出し",
            "../a/b.md",
            "#top",
            "img/a:b.png",
            "x.md?q=a:b",
        ] {
            assert!(safe_url(ok).is_some(), "{ok}");
        }
        for bad in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            " java\tscript:alert(1)",
            "data:text/html;base64,AAAA",
            "data:image/png;base64,AAAA",
            "vbscript:x",
            "file:///etc/passwd",
            "",
        ] {
            assert!(safe_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(
            decode_entities("&lt;b&gt; &amp;amp; &#60;&#x3C; &quot;q&quot; &unknown; &"),
            "<b> &amp; << \"q\" &unknown; &"
        );
        // 0・範囲外は置き換えの文字
        assert_eq!(decode_entities("&#0;&#x110000;"), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn strips_tags_and_dropped_contents() {
        assert_eq!(
            strip_tags("<code>let x = 1 &lt; 2;</code><br>y<script>alert(1)</script>z<style>p{}"),
            "let x = 1 < 2;\nyz"
        );
    }
}
