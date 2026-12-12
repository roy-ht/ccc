#!/usr/bin/env python3
"""暗号化 sparsebundle の試作（Epic #281）。

乱数の 256 ビットの鍵を作り、標準入力だけで hdiutil に渡して
作る → マウントする → 外す → 違う鍵で失敗する → 正しい鍵でマウントし直す → 外す
を確かめる。鍵はこのプロセスのメモリにだけ置き、標準出力・ファイル・環境変数・
コマンドラインに出さない（長さと「出ていないこと」の確かめの結果だけを出す）。

使い方: python3 -I scripts/secure-folder-poc/hdiutil_poc.py <作業ディレクトリ>
作業ディレクトリは Project の中の .gitignore したもの（例: tmp/secure-poc）。
"""

import json
import os
import secrets
import subprocess
import sys
import time
from pathlib import Path


def hdiutil(args, key=None):
    """hdiutil を動かす。鍵は -stdinpass で NUL 終端にして標準入力から渡す。"""
    data = (key + "\0").encode() if key is not None else None
    t = time.monotonic()
    p = subprocess.run(["hdiutil", *args], input=data, capture_output=True)
    dt = time.monotonic() - t
    out = (p.stdout + p.stderr).decode(errors="replace")
    if key is not None and key in out:  # 念のため。出たら中身を見せずに止める
        sys.exit("鍵が hdiutil の出力に現れた（中身は出さない）")
    return p.returncode, out.strip(), dt


def step(name, ok, detail=""):
    print(f"[{'OK' if ok else 'NG'}] {name}{'  ' + detail if detail else ''}")
    return ok


def main():
    work = Path(sys.argv[1]).resolve()
    work.mkdir(parents=True, exist_ok=True)
    image = work / "poc.sparsebundle"
    mnt = work / "mnt"
    if image.exists():
        sys.exit(f"{image} が既にあります。消してからやり直してください")
    mnt.mkdir(exist_ok=True)

    key = secrets.token_hex(32)  # 256 ビット（16 進 64 文字）
    print(f"鍵の長さ: {len(key)} 文字（16 進）")

    rc, out, dt = hdiutil(
        ["create", "-size", "200m", "-type", "SPARSEBUNDLE", "-fs", "APFS",
         "-volname", "ccc2-secure-poc", "-encryption", "AES-256", "-stdinpass",
         str(image)], key)
    step("作る（create）", rc == 0, f"{dt:.1f}s {out if rc else ''}")
    if rc:
        return 1

    attach = ["attach", "-stdinpass", "-nobrowse", "-owners", "on",
              "-mountpoint", str(mnt), "-plist", str(image)]
    rc, out, dt = hdiutil(attach, key)
    step("マウント（attach・Project の中のパス）", rc == 0, f"{dt:.1f}s")
    if rc:
        print(out)
        return 1

    # 架空のデータを書く
    (mnt / "sample").mkdir(exist_ok=True)
    (mnt / "sample" / "fictional.csv").write_text("id,name\n1,架空 太郎\n")
    step("書く", (mnt / "sample" / "fictional.csv").exists())
    # マウント先の状態（Spotlight・所有者）
    st = os.stat(mnt)
    print(f"  マウント先の所有者 uid={st.st_uid}（自分 {os.getuid()}） 権限={oct(st.st_mode & 0o777)}")
    md = subprocess.run(["mdutil", "-s", str(mnt)], capture_output=True, text=True)
    print(f"  Spotlight: {(md.stdout + md.stderr).strip().splitlines()[-1]}")
    time.sleep(5)
    md = subprocess.run(["mdutil", "-s", str(mnt)], capture_output=True, text=True)
    print(f"  Spotlight（5 秒後）: {(md.stdout + md.stderr).strip().splitlines()[-1]}")
    sp = subprocess.run(["mdfind", "-onlyin", str(mnt), "fictional"], capture_output=True, text=True)
    print(f"  mdfind で見つかった数: {len(sp.stdout.split())}")
    df = subprocess.run(["mount"], capture_output=True, text=True).stdout
    print("  mount: " + next((l for l in df.splitlines() if str(mnt) in l), "（見つからない）"))

    rc, out, dt = hdiutil(["detach", str(mnt)])
    step("外す（detach）", rc == 0, f"{dt:.1f}s {out if rc else ''}")
    step("外した後は中身が見えない", not (mnt / "sample").exists())

    wrong = secrets.token_hex(32)
    rc, out, dt = hdiutil(attach, wrong)
    step("違う鍵ではマウントできない", rc != 0, f"rc={rc} {out.splitlines()[-1] if out else ''}")

    rc, out, dt = hdiutil(attach, key)
    ok = rc == 0 and (mnt / "sample" / "fictional.csv").read_text().startswith("id,name")
    step("正しい鍵でマウントし直して読める", ok, f"{dt:.1f}s")

    # 外すのを、使っているプロセスがある間はどうなるか
    holder = subprocess.Popen(["sh", "-c", "cd \"$1\" && exec sleep 30", "sh", str(mnt)])
    time.sleep(0.5)
    rc, out, _ = hdiutil(["detach", str(mnt)])
    step("使用中は普通の detach が失敗する", rc != 0, out.splitlines()[-1] if out else "")
    holder.kill()
    holder.wait()
    rc, out, dt = hdiutil(["detach", str(mnt)])
    step("使い終われば外せる", rc == 0, f"{dt:.1f}s")

    # 鍵がファイルに残っていないか（作業ディレクトリ全体を生のバイト列で探す）
    needle = key.encode()
    leaked = [p for p in work.rglob("*") if p.is_file() and needle in p.read_bytes()]
    step("鍵が作業ディレクトリのファイルに無い", not leaked, f"{len(leaked)} 件")
    # 平文のデータが bands に残っていないか
    plain = "架空 太郎".encode()
    hits = [p for p in image.rglob("*") if p.is_file() and plain in p.read_bytes()]
    step("平文のデータが sparsebundle の中に無い", not hits, f"{len(hits)} 件")
    files = [p.relative_to(image) for p in image.rglob("*")]
    print(f"  sparsebundle の中: {sorted(set(str(f).split('/')[0] for f in files))}")
    del key
    return 0


if __name__ == "__main__":
    sys.exit(main())
