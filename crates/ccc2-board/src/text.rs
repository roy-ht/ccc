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
}
