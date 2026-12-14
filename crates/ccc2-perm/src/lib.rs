//! ccc2 のデータの場所（`~/.ccc2`。`CCC2_HOME` で変えられる）に置くファイル・ディレクトリを、
//! 本人だけが読める権限にする道具。
//!
//! - 新しく作るファイルは 0600、ディレクトリは 0700（`create_dir_all`・`write`・`options`・`append`）
//! - SQLite のファイルは、開く前に 0600 の空のファイルを用意する（`prepare_sqlite`）。
//!   SQLite は `-wal`・`-shm`・`-journal` を本体のファイルと同じ権限で作るので、これらも 0600 になる
//! - 起動のときに、今あるものから group・other の権限を外す（`sweep_data_root`）。
//!   本人の持ちものだけを直し、シンボリックリンクはたどらず、worktree の中身は変えない
//!
//! 権限を「外す」ときは、本人の分（実行の権限など）を残して group・other の分だけを落とす
//! （plugin の中の実行するスクリプトを動かなくしないため）。
//! 対象の範囲と確かめ方は `docs/ccc2-file-permissions.md`。

use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// 新しく作るファイルの権限。
pub const FILE_MODE: u32 = 0o600;
/// 新しく作るディレクトリの権限。
pub const DIR_MODE: u32 = 0o700;
/// 外す権限（group と other の読み・書き・実行）。
const OPEN_BITS: u32 = 0o077;

/// ディレクトリを途中も含めて作る。新しく作るものは 0700。既にあるものは変えない（起動のときに直す）。
pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(path.as_ref())
}

/// ディレクトリを途中も含めて作り、最後のディレクトリ（`path`）が group・other に開いていれば閉じる。
/// アカウントのディレクトリなど、中身を守る門になるものに使う。
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    create_dir_all(path)?;
    restrict(path).map(|_| ())
}

/// 新しく作るファイルを 0600 にする `OpenOptions`（既にあるファイルの権限は変えない）。
pub fn options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.mode(FILE_MODE);
    o
}

/// 書き足す（ログなど）ために開く。無ければ 0600 で作り、あって group・other に開いていれば閉じる。
pub fn append(path: impl AsRef<Path>) -> io::Result<File> {
    let f = options().create(true).append(true).open(path.as_ref())?;
    restrict_file(&f)?;
    Ok(f)
}

/// 丸ごと書く（`std::fs::write` の代わり）。無ければ 0600 で作り、あって group・other に開いていれば閉じる。
pub fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let mut f = options()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path.as_ref())?;
    restrict_file(&f)?;
    f.write_all(contents.as_ref())
}

/// 開いたファイルが group・other に開いていれば閉じる。
pub fn restrict_file(f: &File) -> io::Result<()> {
    let mode = f.metadata()?.permissions().mode();
    if mode & OPEN_BITS != 0 {
        f.set_permissions(std::fs::Permissions::from_mode(mode & 0o1700))?;
    }
    Ok(())
}

/// `path` から group・other の権限を外す。シンボリックリンクはたどらず、本人の持ちものでなければ変えない。
/// 変えたら true。
pub fn restrict(path: &Path) -> io::Result<bool> {
    let md = std::fs::symlink_metadata(path)?;
    restrict_with(path, &md)
}

fn restrict_with(path: &Path, md: &Metadata) -> io::Result<bool> {
    if md.file_type().is_symlink() || md.uid() != current_uid() {
        return Ok(false);
    }
    let mode = md.permissions().mode() & 0o7777;
    if mode & OPEN_BITS == 0 {
        return Ok(false);
    }
    // set-user-ID・set-group-ID も落とす（ccc2 のデータに要るものは無い）
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o1700))?;
    Ok(true)
}

fn current_uid() -> u32 {
    // SAFETY: geteuid は引数を取らず、失敗しない
    unsafe { libc::geteuid() }
}

/// SQLite のファイルを開く前に呼ぶ。無ければ 0600 の空のファイルを作り（SQLite は空のファイルを新しい DB として扱う）、
/// あれば本体と `-wal`・`-shm`・`-journal` から group・other の権限を外す。
/// SQLite は `-wal`・`-shm`・`-journal` を本体と同じ権限で作るので、本体が 0600 ならこれらも 0600 になる。
/// 置き場所のディレクトリは作らない（呼ぶ側が作る）。
pub fn prepare_sqlite(path: &Path) -> io::Result<()> {
    match options().create_new(true).write(true).open(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = path.with_file_name(format!(
            "{}{suffix}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        match restrict(&p) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// unix socket を作った後に呼ぶ（bind は umask の権限で作るため）。
pub fn restrict_socket(path: &Path) -> io::Result<()> {
    restrict(path).map(|_| ())
}

/// 起動のときに直した結果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    /// 権限を変えたファイル・ディレクトリの数
    pub changed: usize,
    /// 見た数（シンボリックリンク・worktree の中身は数えない）
    pub seen: usize,
    /// 直せなかったもの（パスと理由。多すぎないよう最初の数件だけ）
    pub errors: Vec<String>,
    /// 直せなかったものの数
    pub error_count: usize,
}

impl SweepReport {
    fn fail(&mut self, path: &Path, e: &io::Error) {
        self.error_count += 1;
        if self.errors.len() < 10 {
            self.errors.push(format!("{}: {e}", path.display()));
        }
    }
}

/// データの場所（`root`。`~/.ccc2`）の下の、今あるものから group・other の権限を外す（起動のときに 1 回）。
///
/// - 本人の持ちものだけを直す。シンボリックリンクはたどらず、リンクそのものも変えない
/// - worktree の中身は変えない: `accounts/<ID>/worktrees/<まとまり>/<Epic>` は、
///   そのディレクトリも中身も変えない（`worktrees/` と `<まとまり>` は ccc2 が作る入れ物なので 0700 にする）。
///   ほかの場所でも、`.git` という名前のファイル（git worktree の印）を持つディレクトリは、そのディレクトリも中身も変えない
/// - 途中で直せないものがあっても、残りは続ける
pub fn sweep_data_root(root: &Path) -> SweepReport {
    let mut r = SweepReport::default();
    match std::fs::symlink_metadata(root) {
        Ok(md) if md.is_dir() => walk(root, &md, root, &mut r),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => r.fail(root, &e),
    }
    r
}

/// `dir` の下を丸ごと、group・other に閉じる（ほかのプロセスが umask のまま作ったもの・写したものの後で呼ぶ）。
/// 決まりは `sweep_data_root` と同じ（本人の持ちものだけ・リンクはたどらない・`.git` ファイルを持つディレクトリは変えない）。
pub fn restrict_tree(dir: &Path) -> SweepReport {
    sweep_data_root(dir)
}

/// `path` が worktree の根（変えない場所）か。
fn is_worktree_root(root: &Path, path: &Path) -> bool {
    if let Ok(rel) = path.strip_prefix(root) {
        let parts: Vec<_> = rel.components().collect();
        // accounts/<ID>/worktrees/<まとまり>/<Epic>
        if parts.len() == 5
            && parts[0].as_os_str() == "accounts"
            && parts[2].as_os_str() == "worktrees"
        {
            return true;
        }
    }
    std::fs::symlink_metadata(path.join(".git"))
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// `path` がアカウントの workspace（`accounts/<ID>/workspace`）か。
fn is_account_workspace(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<_> = rel.components().collect();
    parts.len() == 3 && parts[0].as_os_str() == "accounts" && parts[2].as_os_str() == "workspace"
}

fn walk(path: &Path, md: &Metadata, root: &Path, r: &mut SweepReport) {
    if md.file_type().is_symlink() {
        return;
    }
    if md.is_dir() && path != root && is_worktree_root(root, path) {
        return;
    }
    // アカウントの workspace（マウントしたボリュームの中は書き換えない。ccc2 の account_ws が根の権限を決める）
    if md.is_dir() && is_account_workspace(root, path) {
        return;
    }
    r.seen += 1;
    match restrict_with(path, md) {
        Ok(true) => r.changed += 1,
        Ok(false) => {}
        Err(e) => r.fail(path, &e),
    }
    if !md.is_dir() || md.uid() != current_uid() {
        return;
    }
    let rd = match std::fs::read_dir(path) {
        Ok(rd) => rd,
        Err(e) => {
            r.fail(path, &e);
            return;
        }
    };
    for ent in rd.flatten() {
        let p = ent.path();
        match std::fs::symlink_metadata(&p) {
            Ok(m) => walk(&p, &m, root, r),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => r.fail(&p, &e),
        }
    }
}

#[cfg(test)]
mod tests;
