#!/usr/bin/env python3
"""Keeper Commander の試作（Epic #281）。

人間がログインし persistent login を入れた後に、別のプロセスから
  1. 試験用のフォルダとレコード「ccc2-secure-poc」を作る（値は Commander の中で乱数で作らせる。コマンドラインに値を載せない）
  2. レコードを読み、値の長さと、2 回読んだものが一致することだけを確かめる（値は出力しない）
  3. 取り出した値を鍵にして暗号化 sparsebundle を作り、外し、取り出し直してマウントし直す
  4. セッションが無いとき（--new-login で persistent login を使わない）の振る舞い
を確かめる。Commander の出力はパイプで受け、値が混ざっていないかを確かめてから、行数・終了コードだけを出す。

使い方: python3 -I scripts/secure-folder-poc/keeper_poc.py <作業ディレクトリ>
"""

import hashlib
import json
import re
import subprocess
import sys
import time
from pathlib import Path

NAME = "ccc2-secure-poc"
RESULTS = []


def keeper(*args, timeout=120):
    t = time.monotonic()
    try:
        p = subprocess.run(["keeper", *args], capture_output=True, text=True,
                           stdin=subprocess.DEVNULL, timeout=timeout)
        return p.returncode, p.stdout, p.stderr, time.monotonic() - t
    except subprocess.TimeoutExpired:
        return None, "", "", time.monotonic() - t


def say(name, ok, detail=""):
    RESULTS.append(ok)
    print(f"[{'OK' if ok else 'NG'}] {name} {detail}")


def last_line(s):
    lines = [l for l in s.strip().splitlines() if l.strip()]
    return lines[-1][:120] if lines else ""


def fetch(uid):
    rc, out, err, dt = keeper("--batch-mode", "get", uid, "--format", "json")
    if rc != 0:
        return None, dt, last_line(err)
    rec = json.loads(out)
    for f in rec.get("fields", []):
        if f.get("type") == "password" and f.get("value"):
            return f["value"][0], dt, ""
    return None, dt, "password の欄が無い"


def hdiutil(args, key=None):
    data = (key + "\0").encode() if key is not None else None
    return subprocess.run(["hdiutil", *args], input=data, capture_output=True).returncode


def main():
    work = Path(sys.argv[1]).resolve()
    work.mkdir(parents=True, exist_ok=True)

    rc, out, err, dt = keeper("--batch-mode", "mkdir", "-uf", NAME)
    say("フォルダを作る（mkdir -uf）", rc == 0, f"rc={rc} {dt:.1f}s {last_line(out + err)}")

    rc, out, err, dt = keeper("--batch-mode", "record-add", "--folder", NAME, "-t", NAME,
                              "-rt", "login", "password=$GEN:crypto,64")
    m = re.findall(r"\b[A-Za-z0-9_-]{22}\b", out)
    uid = m[-1] if m else None
    say("レコードを作る（値は Commander の中の乱数）", rc == 0 and uid is not None,
        f"rc={rc} {dt:.1f}s UID を得た={uid is not None}")
    if not uid:
        print(f"  stderr の最後: {last_line(err)}")
        return 1
    created_out = out + err

    v1, dt1, e1 = fetch(uid)
    say("読む（get --format json）", v1 is not None, f"{dt1:.1f}s 長さ={len(v1) if v1 else 0} {e1}")
    v2, dt2, _ = fetch(uid)
    same = v1 is not None and v2 is not None and \
        hashlib.sha256(v1.encode()).digest() == hashlib.sha256(v2.encode()).digest()
    say("2 回読んだ値が一致する", same, f"{dt2:.1f}s")
    say("作ったときの出力に値が無い", v1 is not None and v1 not in created_out)
    if not v1:
        return 1

    # 取り出した値を鍵にして、暗号化 sparsebundle を作る → 外す → 取り出し直してマウントし直す
    image, mnt = work / "keeper.sparsebundle", work / "mnt"
    mnt.mkdir(exist_ok=True)
    ok = hdiutil(["create", "-size", "50m", "-type", "SPARSEBUNDLE", "-fs", "APFS", "-volname",
                  "ccc2-keeper-poc", "-encryption", "AES-256", "-stdinpass", str(image)], v1) == 0
    ok = ok and hdiutil(["attach", "-stdinpass", "-nobrowse", "-mountpoint", str(mnt), str(image)], v1) == 0
    if ok:
        (mnt / "fictional.txt").write_text("架空\n")
        ok = hdiutil(["detach", str(mnt)]) == 0
    del v1, v2
    v3, dt3, _ = fetch(uid)
    ok = ok and v3 is not None and \
        hdiutil(["attach", "-stdinpass", "-nobrowse", "-mountpoint", str(mnt), str(image)], v3) == 0
    ok = ok and (mnt / "fictional.txt").read_text() == "架空\n"
    del v3
    hdiutil(["detach", str(mnt)])
    say("Keeper の値で作る・外す・取り出し直してマウントし直す", ok, f"取り出し {dt3:.1f}s")

    # セッションが無いとき（persistent login を使わない）: 標準入力が無いので、尋ねて止まらずに終わるか
    rc, out, err, dt = keeper("--batch-mode", "--new-login", "get", uid, "--format", "json", timeout=60)
    say("セッションが無いと読めない（--new-login・標準入力なし）", rc != 0 or not out.strip().startswith("{"),
        f"rc={rc} {dt:.1f}s {last_line(out + err)}")
    print(f"\n後片付け: keeper rm -f {uid} / keeper rmdir -f {NAME}（UID は試作の記録に書かない）")
    print(f"合計: {sum(RESULTS)}/{len(RESULTS)} が期待どおり")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    sys.exit(main())
