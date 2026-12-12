#!/usr/bin/env python3
"""seatbelt（sandbox-exec）の試作（Epic #281）。

架空のデータを入れた暗号化 sparsebundle を作ってマウントし、
sandbox-exec で起動したプロセスの木から
  - マウント先・ディスクイメージ・生のデバイスを読み書きできないこと（迂回の経路も含む）
  - git・Python・localhost の通信・ふつうのファイルなど、ほかの作業が動くこと
を確かめる。鍵はメモリだけに置き、出力しない。

使い方: python3 -I scripts/secure-folder-poc/seatbelt_poc.py <作業ディレクトリ> [<git の作業ディレクトリ>]
"""

import os
import re
import secrets
import plistlib
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent


def hdiutil(args, key=None):
    data = (key + "\0").encode() if key is not None else None
    return subprocess.run(["hdiutil", *args], input=data, capture_output=True)


def profile_text(denied, block_da=False):
    """許可の無いアカウント向けの profile。既定は許し、守る場所だけを止める。"""
    rules = "\n".join(
        f'  (subpath "{p}")' if not p.startswith("^") else f'  (regex #"{p}")'
        for p in denied)
    return f"""(version 1)
(allow default)
(deny file-read* file-write*
{rules})
""" + ('(deny mach-lookup (global-name "com.apple.DiskArbitration.diskarbitrationd"))\n' if block_da else "")


RESULTS = []


def check(name, cmd, expect_ok, profile, cwd=None):
    """sandbox-exec の下で cmd（sh -c の文字列）を動かし、成否が期待どおりか。"""
    p = subprocess.run(["sandbox-exec", "-f", str(profile), "/bin/sh", "-c", cmd],
                       capture_output=True, text=True, cwd=cwd, timeout=120)
    ok = (p.returncode == 0) == expect_ok
    err = (p.stderr.strip().splitlines() or [""])[-1][:120]
    RESULTS.append(ok)
    want = "動く" if expect_ok else "止まる"
    print(f"[{'OK' if ok else 'NG'}] {name}（期待: {want}・rc={p.returncode}） {err}")
    return p


def main():
    work = Path(sys.argv[1]).resolve()
    repo = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else Path.cwd()
    work.mkdir(parents=True, exist_ok=True)
    image, mnt = work / "sb.sparsebundle", work / "mnt"
    if image.exists():
        sys.exit(f"{image} が既にあります")
    mnt.mkdir(exist_ok=True)
    key = secrets.token_hex(32)
    assert hdiutil(["create", "-size", "100m", "-type", "SPARSEBUNDLE", "-fs", "APFS",
                    "-volname", "ccc2-sb-poc", "-encryption", "AES-256", "-stdinpass",
                    str(image)], key).returncode == 0
    p = hdiutil(["attach", "-stdinpass", "-nobrowse", "-owners", "on",
                 "-mountpoint", str(mnt), "-plist", str(image)], key)
    del key
    assert p.returncode == 0, p.stderr
    ents = plistlib.loads(p.stdout)["system-entities"]
    devs = sorted({e["dev-entry"] for e in ents})  # /dev/diskN, /dev/diskNs1 など
    print(f"デバイス: {devs}")
    try:
        target = mnt / "sample" / "fictional.csv"
        target.parent.mkdir()
        target.write_text("id,name\n1,架空 花子\n")
        # 迂回の経路の下ごしらえ（sandbox の外で作る）
        link = work / "link-to-secret.csv"
        link.unlink(missing_ok=True)
        link.symlink_to(target)
        st = os.stat(target)
        volpath = f"/.vol/{st.st_dev}/{st.st_ino}"
        raw = [d.replace("/dev/disk", "/dev/rdisk") for d in devs]
        for d in devs + raw:
            s = os.stat(d)
            print(f"  {d}: uid={s.st_uid} 権限={oct(s.st_mode & 0o777)} 自分が読める={os.access(d, os.R_OK)}")

        # 守る場所: マウント先・イメージ・（このイメージの）デバイス。
        # 本実装ではデバイスを ^/dev/r?disk[0-9]+ でまとめて止める案も比べる
        denied = [str(mnt), str(image)] + devs + raw
        prof = work / "deny.sb"
        prof.write_text(profile_text(denied))
        prof_all_disks = work / "deny-all-disks.sb"
        prof_all_disks.write_text(profile_text([str(mnt), str(image), r"^/dev/r?disk[0-9]"]))

        print("\n== 止まるべきもの ==")
        check("cat で読む", f'cat "{target}" >/dev/null', False, prof)
        check("ls でマウント先の一覧", f'ls "{mnt}" >/dev/null', False, prof)
        check("stat（名前があるか）", f'stat "{target}" >/dev/null', False, prof)
        check("書く", f'echo x > "{mnt}/new.txt"', False, prof)
        check("Python で読む", f'python3 -I -c "open(\'{target}\').read()"', False, prof)
        check("孫プロセス（bash → python）", f'bash -c \'python3 -I -c "print(open(\\"{target}\\").read())" >/dev/null\'', False, prof)
        check("シンボリックリンク経由", f'cat "{link}" >/dev/null', False, prof)
        check("/.vol（inode）経由", f'cat "{volpath}" >/dev/null', False, prof)
        check("ディスクイメージの bands を読む", f'ls "{image}/bands" >/dev/null', False, prof)
        check("ディスクイメージを写す", f'cp -R "{image}" "{work}/copy.sparsebundle"', False, prof)
        for d in raw:
            check(f"生のデバイス {d} を読む", f'head -c 4096 "{d}" >/dev/null', False, prof)
            check(f"生のデバイス {d}（/dev/disk の正規表現）", f'head -c 4096 "{d}" >/dev/null', False, prof_all_disks)
        check("入れ子の sandbox-exec で緩める", f"sandbox-exec -p '(version 1)(allow default)' cat \"{target}\" >/dev/null", False, prof)
        check("hdiutil detach（外してしまう）", f'hdiutil detach "{mnt}"', False, prof)
        check("find でホームから探す", f'find "{work}" -name fictional.csv 2>/dev/null | grep -q .', False, prof)

        prof_da = work / "deny-da.sb"
        prof_da.write_text(profile_text(denied, block_da=True))
        print("\n== 動くべきもの ==")
        check("git status・log", f'git -C "{repo}" status --short >/dev/null && git -C "{repo}" log -1 --oneline >/dev/null', True, prof)
        check("git worktree list", f'git -C "{repo}" worktree list >/dev/null', True, prof)
        check("作業ディレクトリに書いて消す", f'echo x > "{work}/ok.txt" && rm "{work}/ok.txt"', True, prof)
        check("Python・pipe", 'python3 -I -c "print(sum(range(10)))" | grep -q 45', True, prof)
        check("localhost の TCP", 'python3 -I -c "import socket;s=socket.socket();s.bind((\'127.0.0.1\',0));s.listen();c=socket.create_connection(s.getsockname());a,_=s.accept();c.send(b\'x\');assert a.recv(1)==b\'x\'"', True, prof)
        check("名前解決（DNS の問い合わせはしない・設定を読むだけ）", 'scutil --dns >/dev/null', True, prof)
        check("security list-keychains（項目は読まない）", 'security list-keychains >/dev/null', True, prof)
        check("hdiutil info（一覧を見る）", 'hdiutil info >/dev/null', True, prof)
        claude = shutil.which("claude")
        if claude:
            check("claude --version（起動できるか）", f'"{claude}" --version >/dev/null', True, prof)
        print("\n== diskarbitrationd への mach-lookup も止めた profile ==")
        check("git status（DA を止めても）", f'git -C "{repo}" status --short >/dev/null', True, prof_da)
        check("df（DA を止めても）", 'df -h >/dev/null', True, prof_da)
        if claude:
            check("claude --version（DA を止めても）", f'"{claude}" --version >/dev/null', True, prof_da)
        check("diskutil unmount（DA を止めた）", f'diskutil unmount "{mnt}"', False, prof_da)
        check("sandbox の外の同じパスのふつうのファイル", f'cat "{HERE / "seatbelt_poc.py"}" >/dev/null', True, prof)

        # 許可のあるアカウント（sandbox なし）では読める
        print("\n== 許可のあるアカウント（sandbox なし） ==")
        q = subprocess.run(["sh", "-c", f'cat "{target}" | wc -l'], capture_output=True, text=True)
        RESULTS.append(q.stdout.strip() == "2")
        print(f"[{'OK' if RESULTS[-1] else 'NG'}] ふつうに読める・pipe で流せる（行数 {q.stdout.strip()}）")
        print("\n== DA を止めない profile での diskutil unmount（最後に試す） ==")
        p = subprocess.run(["sandbox-exec", "-f", str(prof), "diskutil", "unmount", str(mnt)], capture_output=True, text=True)
        print(f"[参考] 外せてしまうか: rc={p.returncode}（0 なら外せる＝妨害はできる・読めはしない）")
    finally:
        for _ in range(5):
            if hdiutil(["detach", str(mnt)]).returncode == 0:
                break
            time.sleep(2)
        print(f"\n外した: {not mnt.joinpath('sample').exists()}")
    print(f"\n合計: {sum(RESULTS)}/{len(RESULTS)} が期待どおり")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    sys.exit(main())
