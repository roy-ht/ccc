//! Builds libghostty-vt from the pinned Ghostty submodule with Zig.
//!
//! ccc2: ソース（`third_party/ghostty`）があるときは Zig で作り、作った静的ライブラリを
//! 共有の場所（既定は `<リポジトリ>/.shared/ghostty-vt/<submodule の commit>/<target>/`）へ写す。
//! ソースが空のとき（Epic の worktree など）は、submodule の commit が同じものを共有の場所から
//! 使い、Zig を呼ばない。共有の場所は `CCC2_GHOSTTY_VT_SHARED` で差し替えられる。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 共有の場所を差し替える環境変数
const SHARED_ENV: &str = "CCC2_GHOSTTY_VT_SHARED";

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest
        .join("../..")
        .canonicalize()
        .expect("workspace root missing");
    let src = root.join("third_party/ghostty");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap();
    let windows = target.contains("windows");
    let name = if windows {
        "ghostty-vt-static.lib"
    } else {
        "libghostty-vt.a"
    };
    println!("cargo:rerun-if-env-changed={SHARED_ENV}");
    let shared = std::env::var_os(SHARED_ENV)
        .filter(|v| !v.is_empty())
        .map_or_else(|| root.join(".shared/ghostty-vt"), PathBuf::from);

    let built = if src.join("build.zig").is_file() {
        let built = build_from_source(&src, &out, &target, windows).join(name);
        share(&src, &built, &shared, &target, name);
        built
    } else {
        from_shared(&root, &src, &shared, &target, name)
    };

    // Keep only the static archive in the search path so the linker can't pick
    // the shared one. On Windows (MSVC) the static one has its own name.
    let lib = out.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::copy(&built, lib.join(name)).unwrap();
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!(
        "cargo:rustc-link-lib=static={}",
        if windows {
            "ghostty-vt-static"
        } else {
            "ghostty-vt"
        }
    );
}

/// Zig で libghostty-vt を作り、できたライブラリのあるディレクトリを返す。
fn build_from_source(src: &Path, out: &Path, target: &str, windows: bool) -> PathBuf {
    for path in ["src", "build.zig", "build.zig.zon", "include"] {
        println!("cargo:rerun-if-changed={}", src.join(path).display());
    }
    println!("cargo:rerun-if-env-changed=ZIG");

    let host = std::env::var("HOST").unwrap();
    let mut zig = PathBuf::from(std::env::var("ZIG").unwrap_or_else(|_| "zig".into()));
    // Zig on Windows fails starting its helpers when PATH holds certain links
    // (the folder junctions some installers make): it only
    // needs Windows itself and its own folder.
    let mut clean_path = None;
    if cfg!(windows) {
        zig = which(&zig)
            .unwrap_or_else(|| panic!("{zig:?} not found on PATH (Zig 0.16 required; or set ZIG)"));
        let root =
            PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
        clean_path = Some(
            std::env::join_paths([
                zig.parent().unwrap().to_path_buf(),
                root.join("System32"),
                root,
            ])
            .unwrap(),
        );
    }
    let mut build = Command::new(&zig);
    // Baseline CPU, never this machine's: hc is copied to other machines
    // (releases, `hc machine add`), whose CPUs may lack this one's features.
    build.current_dir(src).args([
        "build",
        "-Demit-lib-vt",
        "-Doptimize=ReleaseFast",
        "-Dcpu=baseline",
    ]);
    // ccc2: xcframework は Xcode 本体が必要で、静的ライブラリしか使わないので作らない
    build.arg("-Demit-xcframework=false");
    if let Some(path) = clean_path {
        build.env("PATH", path);
    }
    // Building for another target than this machine (the static musl Linux
    // release), or for Windows (its libc must be named): Zig must build for it too.
    if target != host || windows {
        build.arg(format!("-Dtarget={}", zig_target(target)));
    }
    let status = build
        .arg("--prefix")
        .arg(out.join("zig-out"))
        .arg("--cache-dir")
        .arg(out.join("zig-cache"))
        .status()
        .unwrap_or_else(|e| panic!("cannot run {zig:?} (Zig 0.16 required): {e}"));
    assert!(
        status.success(),
        "zig build of libghostty-vt failed: {status}"
    );

    out.join("zig-out/lib")
}

/// ソースから作ったライブラリを、submodule の commit ごとの共有の場所へ写す。
/// 写せなくてもビルドは止めない（警告だけ出す）。
fn share(src: &Path, built: &Path, shared: &Path, target: &str, name: &str) {
    let Some(commit) = git(src, &["rev-parse", "HEAD"]) else {
        println!("cargo:warning=ghostty の commit が分からないので、共有の場所へ写さない");
        return;
    };
    // 手を入れたソースから作ったものは、commit の版と食い違うので写さない
    if git(src, &["status", "--porcelain", "--untracked-files=no"]).is_none_or(|s| !s.is_empty()) {
        println!("cargo:warning=third_party/ghostty に変更があるので、共有の場所へ写さない");
        return;
    }
    let dest = shared.join(&commit).join(target).join(name);
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    let copied = std::fs::create_dir_all(dest.parent().unwrap())
        .and_then(|()| std::fs::copy(built, &tmp))
        .and_then(|_| {
            // 時刻を古くしておく（今の時刻だと、cargo が次のビルドでこのスクリプトをもう一度走らせる）
            let old = std::fs::metadata(src.join("build.zig"))?.modified()?;
            std::fs::File::options()
                .write(true)
                .open(&tmp)?
                .set_modified(old)
        })
        // 写している途中のものを別のビルドが読まないよう、名前を変えて置く
        .and_then(|()| std::fs::rename(&tmp, &dest));
    match copied {
        // 消されたら、次のビルドで写し直す
        Ok(()) => println!("cargo:rerun-if-changed={}", dest.display()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            println!("cargo:warning={} へ写せなかった: {e}", dest.display());
        }
    }
}

/// ソースが無いとき、submodule の commit が同じライブラリを共有の場所から探す。
fn from_shared(root: &Path, src: &Path, shared: &Path, target: &str, name: &str) -> PathBuf {
    // ソースが置かれたら、Zig で作るほうへ切り替える
    println!("cargo:rerun-if-changed={}", src.display());
    // submodule の commit は index の値（作業中に commit を変えた場合も含めて、今の版）
    if let Some(index) = git(root, &["rev-parse", "--git-path", "index"]) {
        println!("cargo:rerun-if-changed={}", root.join(index).display());
    }
    let commit = git(root, &["rev-parse", ":third_party/ghostty"])
        .expect("third_party/ghostty の submodule の commit が git から分からない");
    let path = shared.join(&commit).join(target).join(name);
    if path.is_file() {
        println!("cargo:rerun-if-changed={}", path.display());
        return path;
    }
    let others = std::fs::read_dir(shared)
        .map(|dir| {
            dir.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.'))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    panic!(
        "\n\
         third_party/ghostty が空で、共有の場所にも同じ版の {name} が無い。\n\
         \x20 探した場所: {path}\n\
         \x20 (submodule の commit {commit}・target {target}。共有の場所にある版: {others})\n\
         すること:\n\
         \x20 1. 本来の Project のディレクトリで `just setup` のあと、一度ビルドする（`just build-debug` など）。\n\
         \x20    ソースから作ったときに、共有の場所へ自動で写す。\n\
         \x20 2. Epic の worktree なら、Project の「共有するディレクトリ」に `.shared` を登録しておく。\n\
         \x20 (共有の場所は {SHARED_ENV} で差し替えられる。詳しくは docs/ccc2-build.md 3 章)\n",
        path = path.display(),
        others = if others.is_empty() { "なし" } else { &others },
    );
}

/// git の出力（前後の空白を除く）。失敗したら None。
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Cargo's target triple as Zig names it: `x86_64-unknown-linux-musl` ->
/// `x86_64-linux-musl`, `aarch64-apple-darwin` -> `aarch64-macos`,
/// `x86_64-pc-windows-msvc` -> `x86_64-windows-msvc`.
fn zig_target(triple: &str) -> String {
    let arch = triple.split('-').next().unwrap_or("native");
    let os = if triple.contains("apple") {
        "macos"
    } else if triple.contains("windows") {
        "windows"
    } else {
        "linux"
    };
    let abi = ["musl", "gnu", "msvc"]
        .into_iter()
        .find(|abi| triple.ends_with(abi));
    abi.map_or(format!("{arch}-{os}"), |abi| format!("{arch}-{os}-{abi}"))
}

/// A program's full path, as the shell would find it.
fn which(program: &PathBuf) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return Some(program.clone());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| [dir.join(program), dir.join(program).with_extension("exe")])
        .find(|p| p.is_file())
}
