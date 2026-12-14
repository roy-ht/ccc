#!/usr/bin/env python3
"""workspace の開け閉め（hdiutil attach・detach）にかかる時間を測る（Epic #288。docs/ccc2-workspace.md 5 章）。

使い方: python3 scripts/workspace-check/measure.py <作業のディレクトリ> [回数]
  作業のディレクトリの下に、試験用の暗号化 sparsebundle（AES-256・APFS・上限 100 GB）を作って測り、最後に消す。
  鍵はこの中で作る使い捨ての乱数で、出力・ファイルに出さない。/tmp は使わない（worktree の tmp/ などを渡す）。

測るもの（回数ぶん。detach は hdiutil の「busy で待ってやり直す」の行の数も数える）:
  1. attach（-stdinpass -nobrowse -owners on。ccc2 と同じ引数）
  2. 50 MB 書いた直後の detach（ccc2 の今のふつうの閉じ方）
  3. 50 MB 書いて sync してからの detach（短くする手の候補 1）
  4. 何もしないで 3 秒置いた後の detach
  5. detach -force（強制で閉じる）
  6. ボリュームの根に .fseventsd/no_log と .metadata_never_index を置いた後の、書いた直後の detach（候補 2）
"""

import os
import secrets
import shutil
import subprocess
import sys
import time
from pathlib import Path


def run(args, key=None):
    data = None if key is None else key + b"\0"
    subprocess.run(args, input=data, check=True, stdout=subprocess.DEVNULL)


def timed(f):
    t = time.monotonic()
    f()
    return time.monotonic() - t


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    base = Path(sys.argv[1]).resolve()
    n = int(sys.argv[2]) if len(sys.argv) > 2 else 5
    if str(base).startswith(("/tmp", "/private/tmp")):
        print("/tmp の下は使いません")
        return 2
    work = base / "ws-measure"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    img, mnt = work / "img.sparsebundle", work / "mnt"
    mnt.mkdir()
    key = secrets.token_hex(32).encode()
    try:
        c = timed(lambda: run(["hdiutil", "create", "-quiet", "-size", "100g", "-type", "SPARSEBUNDLE",
                               "-fs", "APFS", "-volname", "measure", "-encryption", "AES-256",
                               "-stdinpass", str(img)], key))
        print(f"create: {c:.2f} 秒")
        attach = ["hdiutil", "attach", "-quiet", "-stdinpass", "-nobrowse", "-owners", "on",
                  "-mountpoint", str(mnt), str(img)]

        def detach(*extra):
            t = time.monotonic()
            r = subprocess.run(["hdiutil", "detach", *extra, str(mnt)], capture_output=True, text=True)
            took = time.monotonic() - t
            if r.returncode != 0:
                raise SystemExit(f"detach に失敗しました: {r.stderr.strip()}")
            retries = sum(1 for l in (r.stdout + r.stderr).splitlines() if "retry" in l.lower() or "busy" in l.lower())
            return took, retries

        def write(name):
            (mnt / name).write_bytes(secrets.token_bytes(50 * 1024 * 1024))

        names = ["attach", "書いた直後の detach", "sync してからの detach", "置いた後の detach",
                 "detach -force", "印を置いた後の書いた直後の detach"]
        rows = []
        for i in range(n):
            r = []
            r.append((timed(lambda: run(attach, key)), 0))
            write(f"a{i}")
            r.append(detach())
            run(attach, key)
            write(f"b{i}")
            os.sync()
            r.append(detach())
            run(attach, key)
            time.sleep(3)
            r.append(detach())
            run(attach, key)
            r.append(detach("-force"))
            rows.append(r)
        # 候補 2: fseventsd の記録と Spotlight の索引をボリュームで止める印を置く（次のマウントから効く）
        run(attach, key)
        (mnt / ".fseventsd").mkdir(exist_ok=True)
        (mnt / ".fseventsd" / "no_log").touch()
        (mnt / ".metadata_never_index").touch()
        detach()
        for i in range(n):
            run(attach, key)
            write(f"c{i}")
            rows[i].append(detach())
        for i, r in enumerate(rows):
            print(f"{i + 1}: " + " / ".join(f"{nm} {t:.2f} 秒" + (f"（やり直し {k} 行）" if k else "")
                                           for nm, (t, k) in zip(names, r)))
        for j, nm in enumerate(names):
            v = sorted(r[j][0] for r in rows)
            print(f"{nm}: 中央値 {v[len(v) // 2]:.2f} 秒（最小 {v[0]:.2f}・最大 {v[-1]:.2f}）")
    finally:
        subprocess.run(["hdiutil", "detach", "-quiet", "-force", str(mnt)], stderr=subprocess.DEVNULL)
        shutil.rmtree(work, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
