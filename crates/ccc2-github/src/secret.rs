//! トークンの入れ物と、文の中のトークンの形を伏せる処理（3.5 章）。

/// トークンの種類（前置詞から分かるもの。値は出さず、この名前だけを画面に出す）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// `gho_`（OAuth app のトークン。gh など）
    OAuth,
    /// `ghu_`（GitHub App のユーザーのトークン。ghtkn など）
    AppUser,
    /// `github_pat_`（fine-grained PAT）
    FineGrainedPat,
    /// `ghp_`（classic PAT）
    ClassicPat,
    /// `ghs_`（GitHub App のインストールのトークン）
    Installation,
    /// 前置詞が分からない（GHES の古い形など）
    Unknown,
}

impl TokenKind {
    pub fn of(value: &str) -> TokenKind {
        if value.starts_with("github_pat_") {
            TokenKind::FineGrainedPat
        } else if value.starts_with("gho_") {
            TokenKind::OAuth
        } else if value.starts_with("ghu_") {
            TokenKind::AppUser
        } else if value.starts_with("ghp_") {
            TokenKind::ClassicPat
        } else if value.starts_with("ghs_") {
            TokenKind::Installation
        } else {
            TokenKind::Unknown
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TokenKind::OAuth => "OAuth app のトークン（gho_）",
            TokenKind::AppUser => "GitHub App のユーザーのトークン（ghu_）",
            TokenKind::FineGrainedPat => "fine-grained PAT（github_pat_）",
            TokenKind::ClassicPat => "classic PAT（ghp_）",
            TokenKind::Installation => "GitHub App のインストールのトークン（ghs_）",
            TokenKind::Unknown => "種類の分からないトークン",
        }
    }

    /// classic のスコープ（`X-OAuth-Scopes`）が付く種類か。
    pub fn has_scopes(self) -> bool {
        matches!(self, TokenKind::OAuth | TokenKind::ClassicPat)
    }

    /// ETag を覚える鍵に使う短い名前。
    pub fn key(self) -> &'static str {
        match self {
            TokenKind::OAuth => "gho",
            TokenKind::AppUser => "ghu",
            TokenKind::FineGrainedPat => "pat",
            TokenKind::ClassicPat => "ghp",
            TokenKind::Installation => "ghs",
            TokenKind::Unknown => "other",
        }
    }
}

/// トークン。値は `secret()` でだけ取り出せ、Debug にも出さない。捨てるときに値を 0 で塗る。
pub struct Token {
    value: String,
    pub kind: TokenKind,
    /// 期限（ミリ秒。分からなければ None）
    pub expires_at: Option<i64>,
}

impl Token {
    /// 値を受け取る。前後の空白は除く。空なら None。
    pub fn new(value: &str, expires_at: Option<i64>) -> Option<Token> {
        let v = value.trim();
        if v.is_empty() || v.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        Some(Token {
            kind: TokenKind::of(v),
            value: v.to_string(),
            expires_at,
        })
    }

    /// 値（Authorization の見出し・push の資格情報に入れるときだけ使う。記録・画面に出さない）。
    pub fn secret(&self) -> &str {
        &self.value
    }

    /// 写し（覚えておく分と、使う分を分けるため）。
    pub fn duplicate(&self) -> Token {
        Token {
            value: self.value.clone(),
            kind: self.kind,
            expires_at: self.expires_at,
        }
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("kind", &self.kind)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        wipe(&mut self.value);
    }
}

/// 文字列の中身を 0 で塗る（パスフレーズ・トークンを捨てるとき）。
pub fn wipe(s: &mut String) {
    // SAFETY: 0 は 1 バイトの UTF-8 なので、塗った後も正しい UTF-8 のまま
    let bytes = unsafe { s.as_bytes_mut() };
    for b in bytes.iter_mut() {
        // 最適化で消されないよう volatile で書く
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

const PREFIXES: [&str; 6] = ["github_pat_", "gho_", "ghu_", "ghp_", "ghs_", "ghr_"];

/// 文の中のトークンの形（`gh[opusr]_…`・`github_pat_…`）を `***` に伏せる。
/// 外のプロセスの標準エラー・API のエラーの文を記録・画面に残す前に必ず通す。
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'outer: while !rest.is_empty() {
        for p in PREFIXES {
            if rest.starts_with(p) && word_start(text, text.len() - rest.len()) {
                let body = &rest[p.len()..];
                let n = body
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(body.len());
                if n >= 8 {
                    out.push_str(p);
                    out.push_str("***");
                    rest = &body[n..];
                    continue 'outer;
                }
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `i` の位置が語の始まりか（前の文字が英数字・`_` でない）。
fn word_start(text: &str, i: usize) -> bool {
    text[..i]
        .chars()
        .next_back()
        .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
}
