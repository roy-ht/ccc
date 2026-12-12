#!/usr/bin/env python3
"""人間の出し入れの口（secure_cli.py）を通しで確かめる（Epic #281）。

鍵はこのプロセスで作り、secure_cli.py の標準入力へだけ流す（出力しない）。
人間の操作は、架空のファイルを手元に作ってコマンドで入れる・取り出す・消すことで代わりに行う。

使い方: python3 -I scripts/secure-folder-poc/put_get_poc.py <作業ディレクトリ>
"""

import filecmp
import secrets
import subprocess
import sys
import time
from pathlib import Path

CLI = Path(__file__).resolve().parent / "secure_cli.py"
RESULTS = []


def run(root, *args, key=None, expect=0):
    cmd = [sys.executable, "-I", str(CLI), "--root", str(root)]
    if key is not None:
        cmd += ["--key-from", "stdin"]
    p = subprocess.run(cmd + list(args), input=(key + "\n") if key else None,
                       capture_output=True, text=True)
    out = (p.stdout + p.stderr).strip()
    ok = p.returncode == expect if expect is not None else True
    RESULTS.append(ok)
    print(f"[{'OK' if ok else 'NG'}] {' '.join(args)} → rc={p.returncode} {out}")
    return p


def main():
    work = Path(sys.argv[1]).resolve()
    root, human = work / "ws", work / "human"
    human.mkdir(parents=True, exist_ok=True)
    (human / "in").mkdir(exist_ok=True)
    (human / "in" / "fictional-a.csv").write_text("id,name\n1,架空 一郎\n")
    (human / "in" / "fictional-b.txt").write_text("架空のメモ\n" * 100)
    key = secrets.token_hex(32)

    run(root, "init", key=key)
    run(root, "mount", key=key)
    run(root, "put", str(human / "in"), "project-x/in")          # フォルダごと入れる
    run(root, "put", str(human / "in" / "fictional-a.csv"))       # 1 つだけ入れる
    run(root, "ls")
    run(root, "get", "project-x/in", str(human / "out"))          # 取り出す
    same = filecmp.dircmp(human / "in", human / "out")
    RESULTS.append(not (same.diff_files or same.left_only or same.right_only))
    print(f"[{'OK' if RESULTS[-1] else 'NG'}] 取り出したものが入れたものと同じ")
    run(root, "rm", "fictional-a.csv")
    run(root, "ls")
    run(root, "get", "../../human", str(human / "x"), expect=1)    # workspace の外は指せない

    # 外し忘れの対策: 使用中は外さない → 使い終われば外れる
    mnt = root / "mnt"
    holder = subprocess.Popen(["sh", "-c", 'cd "$1" && exec sleep 20', "sh", str(mnt)])
    time.sleep(0.5)
    run(root, "idle-umount", "0", expect=16)
    holder.kill(); holder.wait()
    run(root, "idle-umount", "3600")      # 最近使ったので外さない
    time.sleep(2)
    run(root, "idle-umount", "1")         # 1 秒使っていなければ外す
    RESULTS.append(not (mnt / "project-x").exists())
    print(f"[{'OK' if RESULTS[-1] else 'NG'}] 外した後は中身が見えない")
    run(root, "ls", expect=1)

    run(root, "mount", key=key)            # マウントし直しても残っている
    run(root, "ls")
    run(root, "umount")
    del key
    print(f"\n合計: {sum(RESULTS)}/{len(RESULTS)} が期待どおり")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    sys.exit(main())
