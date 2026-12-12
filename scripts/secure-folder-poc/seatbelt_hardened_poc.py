#!/usr/bin/env python3
"""seatbelt の「抜け道をふさぐ」規則を足した profile の試作（Epic #281）。

sandbox はプロセスの木にしか効かないので、sandbox の外で動くもの
（launchd のジョブ・LaunchServices の open・Apple Events・ccc2 の実行基盤の unix socket）に
頼むと抜けられる。それらを止める規則を足しても、ふつうの作業が動くかを確かめる。
アプリを開く・launchd に登録するなどの、止まらなかったときに副作用が出る試しはしない
（止める側の規則が受け付けられ、unix socket の接続が止まることだけを確かめる）。

使い方: python3 -I scripts/secure-folder-poc/seatbelt_hardened_poc.py <作業ディレクトリ> [<git の作業ディレクトリ>]
"""

import shutil
import socket
import subprocess
import sys
import threading
from pathlib import Path

RESULTS = []


def check(name, cmd, expect_ok, profile):
    p = subprocess.run(["sandbox-exec", "-f", str(profile), "/bin/sh", "-c", cmd],
                       capture_output=True, text=True, timeout=120)
    ok = (p.returncode == 0) == expect_ok
    RESULTS.append(ok)
    err = (p.stderr.strip().splitlines() or [""])[-1][:110]
    print(f"[{'OK' if ok else 'NG'}] {name}（期待: {'動く' if expect_ok else '止まる'}・rc={p.returncode}） {err}")


def main():
    work = Path(sys.argv[1]).resolve()
    repo = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else Path.cwd()
    work.mkdir(parents=True, exist_ok=True)
    secret_dir = work / "other-account-workspace"
    secret_dir.mkdir(exist_ok=True)
    (secret_dir / "fictional.txt").write_text("架空\n")
    # 実行基盤の socket の代わり（AF_UNIX のパスは 104 バイトまでなので短い相対パスで作る）
    sock_dir = work / "rt"
    sock_dir.mkdir(exist_ok=True)
    sock_path = sock_dir / "c.sock"
    sock_path.unlink(missing_ok=True)
    srv = socket.socket(socket.AF_UNIX)
    import os
    cwd = os.getcwd()
    os.chdir(sock_dir)
    srv.bind("c.sock")
    os.chdir(cwd)
    srv.listen()
    threading.Thread(target=lambda: [srv.accept()[0].close() for _ in range(10)], daemon=True).start()

    prof = work / "hardened.sb"
    prof.write_text(f"""(version 1)
(allow default)
; 許可の無いアカウントの workspace（暗号化イメージ・マウント先・生のデバイス）
(deny file-read* file-write* (subpath "{secret_dir}") (regex #"^/dev/r?disk[0-9]"))
; 外す妨害（diskutil）
(deny mach-lookup (global-name "com.apple.DiskArbitration.diskarbitrationd"))
; 抜け道: launchd のジョブ・LaunchServices（open）・Apple Events（ほかのアプリに頼む）
(deny job-creation)
(deny mach-lookup (global-name "com.apple.coreservices.launchservicesd")
                  (global-name-regex #"^com\\.apple\\.lsd\\."))
(deny appleevent-send)
; 抜け道: sandbox の外で動く ccc2 の実行基盤（新しい端末を起こせる）への接続
(deny network-outbound (subpath "{sock_dir}"))
""")
    print(f"profile: {prof.name}（sandbox-exec が受け付けるかも確かめる）")
    check("workspace を読む", f'cat "{secret_dir}/fictional.txt"', False, prof)
    check("実行基盤の socket へつなぐ（Python）",
          f'cd "{sock_dir}" && python3 -I -c "import socket;s=socket.socket(socket.AF_UNIX);s.connect(\'c.sock\')"', False, prof)
    check("open（LaunchServices）で何かを開く", f'open -g -R "{work}"', False, prof)
    check("osascript で Apple Event を送る（自分自身へ）", "osascript -e 'tell me to get name'", False, prof)

    check("git status・log", f'git -C "{repo}" status --short >/dev/null && git -C "{repo}" log -1 >/dev/null', True, prof)
    check("Python・pipe", 'python3 -I -c "print(1)" | grep -q 1', True, prof)
    check("localhost の TCP", 'python3 -I -c "import socket;s=socket.socket();s.bind((\'127.0.0.1\',0));s.listen();socket.create_connection(s.getsockname())"', True, prof)
    claude = shutil.which("claude")
    if claude:
        check("claude --version", f'"{claude}" --version >/dev/null', True, prof)
    check("ほかの unix socket（sandbox の外の作業用）", f'cd "{work}" && python3 -I -c "import socket;a=socket.socket(socket.AF_UNIX);a.bind(\'ok.sock\');a.listen();b=socket.socket(socket.AF_UNIX);b.connect(\'ok.sock\')"; rm -f "{work}/ok.sock"', True, prof)
    check("ssh -V（起動だけ）", "ssh -V", True, prof)
    srv.close()
    sock_path.unlink(missing_ok=True)
    print(f"\n合計: {sum(RESULTS)}/{len(RESULTS)} が期待どおり")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    sys.exit(main())
