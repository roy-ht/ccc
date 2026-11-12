//! コードの静的なシンタックスハイライト（Explorer・Diff のレビューで使う）。
//!
//! 厳密な構文解析はせず、拡張子ごとにキーワード・文字列・コメント・数値などを色分けするだけ。
//! 依存を増やさないため自前で持つ（syntect などは依存とビルド時間が大きい）。
//! 行ごとに色を付け、複数行にまたがるコメント・文字列だけは前の行からの続きとして状態に持つ。

use std::path::Path;

/// 色分けの種類（色は `theme::syntax` で決める）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tok {
    Keyword,
    String,
    Comment,
    /// 数値と、true / false / null などの決まった値
    Number,
    /// 型の名前（大文字で始まる名前）・シェルの変数
    Type,
    /// 設定ファイルのキー・JSON のキー
    Key,
    /// 属性・マクロ・デコレーター・Markdown の見出しや記号
    Meta,
}

/// 色分けの決まり（言語ごと）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    /// JavaScript / TypeScript
    Js,
    Shell,
    Toml,
    Yaml,
    Json,
    Markdown,
    /// C・Go・Java・Swift など（// と /* */ のコメントを持つもの）
    CLike,
    Plain,
}

impl Lang {
    /// ファイルの名前（拡張子）から。
    pub fn for_path(p: &Path) -> Lang {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match name.as_str() {
            "justfile" | "makefile" | ".zshrc" | ".bashrc" | ".profile" | ".envrc" => {
                return Lang::Shell;
            }
            "cargo.lock" => return Lang::Toml,
            _ => {}
        }
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        Lang::for_name(&ext)
    }

    /// 拡張子・コードブロックの言語名から。
    pub fn for_name(name: &str) -> Lang {
        match name.to_ascii_lowercase().as_str() {
            "rs" | "rust" => Lang::Rust,
            "py" | "pyi" | "python" => Lang::Python,
            "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" | "cts" | "javascript"
            | "typescript" => Lang::Js,
            "sh" | "bash" | "zsh" | "fish" | "shell" | "console" | "just" => Lang::Shell,
            "toml" => Lang::Toml,
            "yaml" | "yml" => Lang::Yaml,
            "json" | "jsonc" | "json5" | "jsonl" => Lang::Json,
            "md" | "markdown" | "mdx" => Lang::Markdown,
            "c" | "h" | "cc" | "cpp" | "hpp" | "go" | "java" | "kt" | "swift" | "cs" | "zig"
            | "scala" | "dart" | "css" | "scss" => Lang::CLike,
            _ => Lang::Plain,
        }
    }

    pub fn is_markdown(self) -> bool {
        self == Lang::Markdown
    }
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use",
    "where", "while", "yield",
];
const PY_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "match",
    "case", "self",
];
const JS_KW: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "keyof",
    "let",
    "namespace",
    "new",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "set",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];
const SH_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "return", "export", "local", "readonly", "set", "unset", "exit", "source",
    "alias", "echo", "cd", "exec", "shift", "trap", "eval",
];
const C_KW: &[&str] = &[
    "auto",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "enum",
    "extern",
    "fn",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "let",
    "namespace",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "struct",
    "switch",
    "this",
    "throw",
    "try",
    "typedef",
    "union",
    "var",
    "void",
    "while",
];
const LITERALS: &[&str] = &[
    "true",
    "false",
    "null",
    "None",
    "True",
    "False",
    "nil",
    "undefined",
    "NaN",
];

/// 1 行の色分け（先頭から順に、長さ（バイト）と種類。合計は行の長さ）。
pub type Spans = Vec<(usize, Option<Tok>)>;

/// 前の行から続いているもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Carry {
    #[default]
    None,
    /// ブロックのコメント（入れ子の深さ）
    Block(u32),
    /// 複数行の文字列（閉じる記号）
    Str(&'static str),
    /// Markdown のコードブロックの中（開いた記号の文字と数）
    Fence(char, usize),
}

/// 行を順に渡して色分けする（複数行のコメント・文字列を覚えておく）。
pub struct Highlighter {
    lang: Lang,
    carry: Carry,
}

impl Highlighter {
    pub fn new(lang: Lang) -> Self {
        Highlighter {
            lang,
            carry: Carry::None,
        }
    }

    /// 次の 1 行を色分けする。
    pub fn line(&mut self, line: &str) -> Spans {
        let mut out = Out::default();
        match self.lang {
            Lang::Plain => out.push(line.len(), None),
            Lang::Markdown => self.markdown(line, &mut out),
            _ => self.code(line, &mut out),
        }
        out.0
    }

    fn spec(&self) -> Spec {
        match self.lang {
            Lang::Rust => Spec {
                line_comment: &["//"],
                block: Some(("/*", "*/")),
                nested: true,
                quotes: &['"'],
                multi: &[],
                keywords: RUST_KW,
                meta_prefix: &['#'],
                ..Spec::default()
            },
            Lang::Python => Spec {
                line_comment: &["#"],
                quotes: &['"', '\''],
                multi: &["\"\"\"", "'''"],
                keywords: PY_KW,
                meta_prefix: &['@'],
                ..Spec::default()
            },
            Lang::Js => Spec {
                line_comment: &["//"],
                block: Some(("/*", "*/")),
                quotes: &['"', '\''],
                multi: &["`"],
                keywords: JS_KW,
                meta_prefix: &['@'],
                ..Spec::default()
            },
            Lang::Shell => Spec {
                line_comment: &["#"],
                quotes: &['"', '\''],
                keywords: SH_KW,
                vars: true,
                ..Spec::default()
            },
            Lang::Toml => Spec {
                line_comment: &["#"],
                quotes: &['"', '\''],
                multi: &["\"\"\"", "'''"],
                keys: KeyStyle::Assign,
                ..Spec::default()
            },
            Lang::Yaml => Spec {
                line_comment: &["#"],
                quotes: &['"', '\''],
                keys: KeyStyle::Colon,
                ..Spec::default()
            },
            Lang::Json => Spec {
                line_comment: &["//"],
                quotes: &['"'],
                keys: KeyStyle::JsonString,
                ..Spec::default()
            },
            Lang::CLike => Spec {
                line_comment: &["//"],
                block: Some(("/*", "*/")),
                quotes: &['"', '\''],
                multi: &["`"],
                keywords: C_KW,
                meta_prefix: &['#', '@'],
                ..Spec::default()
            },
            Lang::Markdown | Lang::Plain => Spec::default(),
        }
    }

    fn code(&mut self, line: &str, out: &mut Out) {
        let spec = self.spec();
        let b = line.as_bytes();
        let mut i = 0;
        // 前の行から続くコメント・文字列
        match self.carry {
            Carry::Block(depth) => {
                let (end, depth) = block_end(line, 0, depth, spec);
                out.push(end, Some(Tok::Comment));
                i = end;
                self.carry = if depth > 0 {
                    Carry::Block(depth)
                } else {
                    Carry::None
                };
            }
            Carry::Str(close) => match line.find(close) {
                Some(k) => {
                    out.push(k + close.len(), Some(Tok::String));
                    i = k + close.len();
                    self.carry = Carry::None;
                }
                None => {
                    out.push(line.len(), Some(Tok::String));
                    return;
                }
            },
            _ => {}
        }
        // 行の頭（字下げの後）の位置。YAML・TOML のキー、Rust の属性に使う
        let first = line.len() - line.trim_start().len();
        // TOML の [表] の行
        if self.lang == Lang::Toml && i == 0 && line.trim_start().starts_with('[') {
            let end = line.find('#').unwrap_or(line.len());
            out.push(end, Some(Tok::Type));
            if end < line.len() {
                out.push(line.len() - end, Some(Tok::Comment));
            }
            return;
        }
        while i < line.len() {
            let rest = &line[i..];
            let c = rest.chars().next().unwrap();
            // 行のコメント（シェル・YAML の # は語の途中では始めない）
            if let Some(lc) = spec.line_comment.iter().find(|lc| rest.starts_with(**lc))
                && (*lc != "#"
                    || i == 0
                    || b[i - 1].is_ascii_whitespace()
                    || self.lang == Lang::Python
                    || self.lang == Lang::Toml)
            {
                // Rust の #[属性] / #![属性] はコメントではない
                if !(*lc == "#" && spec.meta_prefix.contains(&'#')) {
                    out.push(line.len() - i, Some(Tok::Comment));
                    return;
                }
            }
            if let Some((open, _)) = spec.block
                && rest.starts_with(open)
            {
                let (end, depth) = block_end(line, i + open.len(), 1, spec);
                out.push(end - i, Some(Tok::Comment));
                i = end;
                if depth > 0 {
                    self.carry = Carry::Block(depth);
                }
                continue;
            }
            // 複数行の文字列（Python の """、JS のテンプレート文字列など）
            if let Some(m) = spec.multi.iter().find(|m| rest.starts_with(**m)) {
                match rest[m.len()..].find(*m) {
                    Some(k) => {
                        let n = m.len() * 2 + k;
                        out.push(n, Some(Tok::String));
                        i += n;
                    }
                    None => {
                        out.push(rest.len(), Some(Tok::String));
                        self.carry = Carry::Str(m);
                        return;
                    }
                }
                continue;
            }
            if spec.quotes.contains(&c) || (self.lang == Lang::Rust && c == '\'') {
                // Rust の 'a（ライフタイム）は文字列にしない
                if self.lang == Lang::Rust && c == '\'' && !rust_char(rest) {
                    let n = 1 + ident_len(&rest[1..]);
                    out.push(n, Some(Tok::Type));
                    i += n;
                    continue;
                }
                let n = quoted_len(rest, c);
                let colon = line[i + n..].trim_start().starts_with(':');
                let tok = if colon
                    && (spec.keys == KeyStyle::JsonString
                        || (spec.keys == KeyStyle::Colon && i == first))
                {
                    Tok::Key
                } else {
                    Tok::String
                };
                out.push(n, Some(tok));
                i += n;
                continue;
            }
            // 属性・デコレーター（行の頭）
            if spec.meta_prefix.contains(&c) && i == first {
                let n = if c == '#' {
                    rest.len()
                } else {
                    1 + ident_len(&rest[1..])
                };
                out.push(n, Some(Tok::Meta));
                i += n;
                continue;
            }
            // シェルの変数
            if spec.vars && c == '$' {
                let after = &rest[1..];
                let n = if after.starts_with('{') {
                    after.find('}').map_or(after.len(), |k| k + 1)
                } else {
                    ident_len(after).max(after.chars().next().map_or(0, |ch| {
                        if "?@#*$!0123456789".contains(ch) {
                            1
                        } else {
                            0
                        }
                    }))
                };
                out.push(1 + n, Some(Tok::Type));
                i += 1 + n;
                continue;
            }
            if c.is_ascii_digit() && (i == 0 || !is_ident_byte(b[i - 1])) {
                let n = rest
                    .bytes()
                    .take_while(|x| x.is_ascii_alphanumeric() || *x == b'_' || *x == b'.')
                    .count();
                out.push(n, Some(Tok::Number));
                i += n;
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let n = ident_len(rest).max(c.len_utf8());
                let word = &rest[..n];
                let after = &rest[n..];
                let tok = match spec.keys {
                    KeyStyle::Assign if i == first && after.trim_start().starts_with('=') => {
                        Some(Tok::Key)
                    }
                    KeyStyle::Assign
                        if i == first && after.starts_with('.') && line[i..].contains('=') =>
                    {
                        Some(Tok::Key)
                    }
                    KeyStyle::Colon if i == first && key_colon(after) => Some(Tok::Key),
                    _ if LITERALS.contains(&word) => Some(Tok::Number),
                    _ if spec.keywords.contains(&word) => Some(Tok::Keyword),
                    // Rust のマクロ（name!）
                    _ if self.lang == Lang::Rust && after.starts_with('!') => Some(Tok::Meta),
                    _ if !spec.keywords.is_empty()
                        && word.chars().next().is_some_and(char::is_uppercase)
                        && word.chars().any(char::is_lowercase) =>
                    {
                        Some(Tok::Type)
                    }
                    _ => None,
                };
                // YAML のキーが語の途中で切れないように（key-name: のような形）
                let n = if tok == Some(Tok::Key) && spec.keys == KeyStyle::Colon {
                    after.find(':').map_or(n, |k| n + k)
                } else {
                    n
                };
                out.push(n, tok);
                i += n;
                continue;
            }
            out.push(c.len_utf8(), None);
            i += c.len_utf8();
        }
    }

    fn markdown(&mut self, line: &str, out: &mut Out) {
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if let Carry::Fence(ch, n) = self.carry {
            let k = t.chars().take_while(|c| *c == ch).count();
            if k >= n && t[k..].trim().is_empty() {
                self.carry = Carry::None;
                out.push(line.len(), Some(Tok::Meta));
            } else {
                out.push(line.len(), Some(Tok::String));
            }
            return;
        }
        if let Some(ch) = t.chars().next().filter(|c| *c == '`' || *c == '~') {
            let n = t.chars().take_while(|c| *c == ch).count();
            if n >= 3 {
                self.carry = Carry::Fence(ch, n);
                out.push(line.len(), Some(Tok::Meta));
                return;
            }
        }
        if t.starts_with('#') {
            out.push(line.len(), Some(Tok::Keyword));
            return;
        }
        if t.starts_with('>') {
            out.push(line.len(), Some(Tok::Comment));
            return;
        }
        out.push(indent, None);
        let mut i = indent;
        // 箇条書きの印
        for m in ["- ", "* ", "+ "] {
            if t.starts_with(m) {
                out.push(1, Some(Tok::Meta));
                i += 1;
                break;
            }
        }
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        if i == indent
            && digits > 0
            && (t[digits..].starts_with(". ") || t[digits..].starts_with(") "))
        {
            out.push(digits + 1, Some(Tok::Meta));
            i += digits + 1;
        }
        while i < line.len() {
            let rest = &line[i..];
            let c = rest.chars().next().unwrap();
            if c == '`'
                && let Some(k) = rest[1..].find('`')
            {
                out.push(k + 2, Some(Tok::String));
                i += k + 2;
                continue;
            }
            if (c == '[' || (c == '!' && rest[1..].starts_with('[')))
                && let Some(close) = rest.find("](")
                && let Some(end) = rest[close..].find(')')
            {
                out.push(close + 1, Some(Tok::Type));
                out.push(end, Some(Tok::Key));
                i += close + 1 + end;
                continue;
            }
            if (rest.starts_with("**") || rest.starts_with("__"))
                && let Some(k) = rest[2..].find(&rest[..2])
            {
                out.push(k + 4, Some(Tok::Number));
                i += k + 4;
                continue;
            }
            out.push(c.len_utf8(), None);
            i += c.len_utf8();
        }
    }
}

/// 全体を一度に色分けする（行ごと）。
pub fn highlight(lang: Lang, lines: &[String]) -> Vec<Spans> {
    let mut h = Highlighter::new(lang);
    lines.iter().map(|l| h.line(l)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum KeyStyle {
    #[default]
    None,
    /// `key = value`（TOML）
    Assign,
    /// `key: value`（YAML。行の頭のものだけ）
    Colon,
    /// `"key": value`（JSON）
    JsonString,
}

#[derive(Clone, Copy, Default)]
struct Spec {
    line_comment: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    nested: bool,
    quotes: &'static [char],
    multi: &'static [&'static str],
    keywords: &'static [&'static str],
    meta_prefix: &'static [char],
    vars: bool,
    keys: KeyStyle,
}

#[derive(Default)]
struct Out(Spans);

impl Out {
    fn push(&mut self, n: usize, tok: Option<Tok>) {
        if n == 0 {
            return;
        }
        match self.0.last_mut() {
            Some((len, t)) if *t == tok => *len += n,
            _ => self.0.push((n, tok)),
        }
    }
}

/// ブロックのコメントの終わり（行の中の位置）と、残った深さ。
fn block_end(line: &str, mut i: usize, mut depth: u32, spec: Spec) -> (usize, u32) {
    let Some((open, close)) = spec.block else {
        return (line.len(), 0);
    };
    while i < line.len() && depth > 0 {
        let rest = &line[i..];
        if rest.starts_with(close) {
            depth -= 1;
            i += close.len();
        } else if spec.nested && rest.starts_with(open) {
            depth += 1;
            i += open.len();
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    (i.min(line.len()), depth)
}

/// 引用符で囲んだ文字列の長さ（閉じていなければ行の終わりまで。\ の逃がしを飛ばす）。
fn quoted_len(rest: &str, q: char) -> usize {
    let mut esc = false;
    for (k, ch) in rest.char_indices().skip(1) {
        if esc {
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == q {
            return k + ch.len_utf8();
        }
    }
    rest.len()
}

/// Rust の ' が文字（'a' や '\n'）か（そうでなければライフタイム）。
fn rust_char(rest: &str) -> bool {
    let mut it = rest.char_indices().skip(1);
    match it.next() {
        Some((_, '\\')) => true,
        Some(_) => it.next().is_some_and(|(_, c)| c == '\''),
        None => false,
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn ident_len(s: &str) -> usize {
    s.char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map_or(s.len(), |(k, _)| k)
}

/// YAML の `key:` の : か（`key-name:` のように - を含むキーも）。
fn key_colon(after: &str) -> bool {
    let k = after
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.'))
        .unwrap_or(after.len());
    let rest = &after[k..];
    rest.starts_with(':') && (rest.len() == 1 || rest[1..].starts_with(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 色の付いた部分を (文字, 種類) で並べる。
    fn toks(lang: Lang, src: &str) -> Vec<(String, Tok)> {
        let mut h = Highlighter::new(lang);
        let mut out = vec![];
        for l in src.lines() {
            let spans = h.line(l);
            assert_eq!(spans.iter().map(|s| s.0).sum::<usize>(), l.len(), "{l}");
            let mut at = 0;
            for (n, t) in spans {
                if let Some(t) = t {
                    out.push((l[at..at + n].to_string(), t));
                }
                at += n;
            }
        }
        out
    }

    fn has(v: &[(String, Tok)], s: &str, t: Tok) -> bool {
        v.iter().any(|(x, k)| x == s && *k == t)
    }

    #[test]
    fn rust() {
        let v = toks(
            Lang::Rust,
            "#[derive(Debug)]\npub fn f<'a>(x: &'a str) -> Option<u8> { // c\n    let s = \"a\\\"b\"; println!(\"{}\", 42); /* x\n y */ 'c' }",
        );
        assert!(has(&v, "#[derive(Debug)]", Tok::Meta));
        assert!(has(&v, "pub", Tok::Keyword) && has(&v, "fn", Tok::Keyword));
        assert!(has(&v, "'a", Tok::Type), "{v:?}");
        assert!(has(&v, "Option", Tok::Type));
        assert!(has(&v, "// c", Tok::Comment));
        assert!(has(&v, "\"a\\\"b\"", Tok::String));
        assert!(has(&v, "println", Tok::Meta));
        assert!(has(&v, "42", Tok::Number));
        assert!(has(&v, "/* x", Tok::Comment) && has(&v, " y */", Tok::Comment));
        assert!(has(&v, "'c'", Tok::String));
    }

    #[test]
    fn python_multiline_string() {
        let v = toks(
            Lang::Python,
            "@dataclass\ndef f(x=None):\n    \"\"\"説明\n    続き\"\"\"\n    return x  # コメント",
        );
        assert!(has(&v, "@dataclass", Tok::Meta));
        assert!(has(&v, "def", Tok::Keyword) && has(&v, "None", Tok::Number));
        assert!(has(&v, "\"\"\"説明", Tok::String) && has(&v, "    続き\"\"\"", Tok::String));
        assert!(has(&v, "# コメント", Tok::Comment));
    }

    #[test]
    fn js_shell_and_configs() {
        let v = toks(Lang::Js, "const a = `x\ny`; // z");
        assert!(has(&v, "const", Tok::Keyword) && has(&v, "y`", Tok::String));
        assert!(has(&v, "// z", Tok::Comment));
        let v = toks(Lang::Shell, "if [ -n \"$X\" ]; then echo ${HOME} # c\nfi");
        assert!(has(&v, "if", Tok::Keyword) && has(&v, "\"$X\"", Tok::String));
        assert!(has(&v, "${HOME}", Tok::Type) && has(&v, "# c", Tok::Comment));
        let v = toks(Lang::Toml, "[package]\nname = \"ccc\" # c\nopt-level = 3");
        assert!(has(&v, "[package]", Tok::Type) && has(&v, "name", Tok::Key));
        assert!(has(&v, "\"ccc\"", Tok::String) && has(&v, "3", Tok::Number));
        let v = toks(Lang::Yaml, "on:\n  push-x: true\n  - 'a' # c");
        assert!(has(&v, "on", Tok::Key) && has(&v, "push-x", Tok::Key));
        assert!(has(&v, "true", Tok::Number) && has(&v, "# c", Tok::Comment));
        let v = toks(Lang::Json, "{\"a\": \"b\", \"n\": 1.5, \"t\": null}");
        assert!(has(&v, "\"a\"", Tok::Key) && has(&v, "\"b\"", Tok::String));
        assert!(has(&v, "1.5", Tok::Number) && has(&v, "null", Tok::Number));
    }

    #[test]
    fn markdown_source() {
        let v = toks(
            Lang::Markdown,
            "# 見出し\n- [リンク](a.md) と `code`\n```rust\nfn x() {}\n```\n> 引用",
        );
        assert!(has(&v, "# 見出し", Tok::Keyword));
        assert!(has(&v, "-", Tok::Meta) && has(&v, "[リンク]", Tok::Type));
        assert!(has(&v, "(a.md)", Tok::Key) && has(&v, "`code`", Tok::String));
        assert!(has(&v, "fn x() {}", Tok::String) && has(&v, "```", Tok::Meta));
        assert!(has(&v, "> 引用", Tok::Comment));
    }

    #[test]
    fn languages_from_paths() {
        let l = |p: &str| Lang::for_path(Path::new(p));
        assert_eq!(l("a/b.rs"), Lang::Rust);
        assert_eq!(l("x.tsx"), Lang::Js);
        assert_eq!(l("Cargo.toml"), Lang::Toml);
        assert_eq!(l(".github/ci.yml"), Lang::Yaml);
        assert_eq!(l("justfile"), Lang::Shell);
        assert_eq!(l("README.md"), Lang::Markdown);
        assert_eq!(l("a.bin"), Lang::Plain);
    }
}
