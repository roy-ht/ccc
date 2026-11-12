//! 設定で PATH に足すディレクトリ（`config.json` の `extra_path`）を、ccc2 が起動・実行するものに効かせる。
//!
//! - 足したディレクトリは、取り込んだ PATH（ログインシェルから取り込んだもの、または端末の PATH）の**前**に置く。
//!   同じ名前のコマンドがあれば、足したディレクトリのものが使われる。重複は前にある方だけを残す
//! - 効かせる先と、いつ効くか（specs/ccc2/runtime.md）:
//!   - Main session・Epic Agent・ログインの claude とその子プロセス: 起動の要求（RunRequest）の PATH で渡す。
//!     設定を変えると、次に起動するものから効く（実行基盤の起動し直しは要らない）
//!   - 認証の確認（`claude auth status`）: 毎回設定を読む
//!   - ccc2 自身が走らせる git: `ccc2_stack::set_command_path` で渡す。設定の画面で変えるとすぐ効く
//!   - それ以外に ccc2 のプロセスが起動するもの（実行基盤の core など）: ccc2 の起動のときに PATH を書き換える。
//!     変えたら ccc2 の起動し直しで効く
//! - アカウントの環境変数に PATH を書いていれば、それを「取り込んだ PATH」の代わりにする（その前に足す）

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 足す前の PATH（ccc2 の起動のときの値。ログインシェルの環境を取り込んだ後）。
static BASE: OnceLock<String> = OnceLock::new();

/// 起動のときに 1 回呼ぶ（ログインシェルの環境の取り込みの後、ほかのスレッドを作る前）。
/// 足す前の PATH を覚え、プロセスの PATH を足したものにし、ccc2 が走らせる git にも渡す。
pub fn init() {
    let base = std::env::var("PATH").unwrap_or_default();
    let _ = BASE.set(base);
    let path = current();
    // SAFETY: 起動直後、他のスレッドを作る前に呼ぶ
    unsafe { std::env::set_var("PATH", &path) };
    ccc2_stack::set_command_path(Some(path));
}

/// 設定を変えたときに呼ぶ。ccc2 が走らせる git の PATH を今の設定にする
/// （プロセスの PATH は書き換えない。動いているスレッドがあるため）。
pub fn refresh() {
    ccc2_stack::set_command_path(Some(current()));
}

/// 足す前の PATH。`init` の前（`ccc2 exec` などの画面を開かないコマンドやテスト）なら今の PATH。
pub fn base() -> String {
    BASE.get()
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default())
}

/// 今の設定で足した PATH（ccc2 全体の設定 `~/.ccc2/config.json` を読む）。
pub fn current() -> String {
    compose(
        &crate::config::extra_path_at(&crate::config::root()),
        &base(),
    )
}

/// エージェントに渡す PATH。`root` は `~/.ccc2`。アカウントの環境変数に PATH があればそれを元にする。
pub fn for_account(root: &Path, account_path: Option<&str>) -> String {
    let base = match account_path {
        Some(p) => p.to_string(),
        None => base(),
    };
    compose(&crate::config::extra_path_at(root), &base)
}

/// `extra` を `base` の前に置いた PATH。空の項目と、`:` を含む（PATH に書けない）ディレクトリは除き、
/// 同じディレクトリ（末尾の `/` の違いは同じとみなす）は前にある方だけを残す。
pub fn compose(extra: &[PathBuf], base: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<String> = vec![];
    let extra = extra.iter().map(|p| p.display().to_string());
    for d in extra.chain(base.split(':').map(str::to_string)) {
        if d.is_empty() || d.contains(':') {
            continue;
        }
        let key = match d.trim_end_matches('/') {
            "" => "/".to_string(),
            k => k.to_string(),
        };
        if seen.insert(key) {
            out.push(d);
        }
    }
    out.join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_dirs_come_first_without_duplicates() {
        let extra = [
            PathBuf::from("/opt/tools/bin"),
            PathBuf::from("/usr/local/bin/"),
            PathBuf::from("/opt/tools/bin"),
            PathBuf::from("/bad:dir"),
        ];
        assert_eq!(
            compose(&extra, "/usr/local/bin:/usr/bin::/bin:/opt/tools/bin"),
            "/opt/tools/bin:/usr/local/bin/:/usr/bin:/bin"
        );
        // 足すものが無ければ元のまま（空の項目だけ除く）
        assert_eq!(compose(&[], "/usr/bin:/bin"), "/usr/bin:/bin");
        assert_eq!(compose(&[PathBuf::from("/x")], ""), "/x");
    }

    #[test]
    fn agents_get_the_configured_dirs_before_the_account_or_imported_path() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(
            t.path().join("config.json"),
            r#"{"extra_path":["~/tools/bin","/opt/x/bin"]}"#,
        )
        .unwrap();
        let home = crate::config::home().join("tools/bin");
        // アカウントの環境変数の PATH があれば、その前に足す
        assert_eq!(
            for_account(t.path(), Some("/usr/bin:/opt/x/bin")),
            format!("{}:/opt/x/bin:/usr/bin", home.display())
        );
        // 無ければ、取り込んだ PATH の前に足す
        let got = for_account(t.path(), None);
        assert!(
            got.starts_with(&format!("{}:/opt/x/bin", home.display())),
            "{got}"
        );
    }
}
