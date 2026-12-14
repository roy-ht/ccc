#!/usr/bin/env python3
"""workspace の開け閉め（hdiutil attach・detach）にかかる時間を測る（Epic #288。docs/ccc2-workspace.md 5 章）。

使い方: python3 scripts/workspace-check/measure.py <作業のディレクトリ> [回数]
  作業のディレクトリの下に、試験用の暗号化 sparsebundle（AES-256・APFS・上限 100 GB）を作って測り、最後に消す。
  鍵はこの中で作る使い捨ての乱数で、出力・ファイルに出さない。/tmp は使わない（worktree の tmp/ などを渡す）。

測るもの:
  - attach（-stdinpass -nobrowse -owners on。ccc2 と同じ引数）
  - 書いた直後の detach（50 MB 書いた後。ふつうに閉じる）
  - 何もしないで置いた後の detach
  - detach -force（強制で閉じる）
"""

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
        rows = []
        for i in range(n):
            a = timed(lambda: run(attach, key))
            (mnt / f"f{i}").write_bytes(secrets.token_bytes(50 * 1024 * 1024))
            d1 = timed(lambda: run(["hdiutil", "detach", "-quiet", str(mnt)]))
            a2 = timed(lambda: run(attach, key))
            time.sleep(3)
            d2 = timed(lambda: run(["hdiutil", "detach", "-quiet", str(mnt)]))
            run(attach, key)
            d3 = timed(lambda: run(["hdiutil", "detach", "-quiet", "-force", str(mnt)]))
            rows.append((a, d1, a2, d2, d3))
            print(f"{i + 1}: attach {a:.2f} / 書いた直後の detach {d1:.2f} / attach {a2:.2f} / "
                  f"置いた後の detach {d2:.2f} / detach -force {d3:.2f} 秒")
        for j, name in enumerate(["attach", "書いた直後の detach", "attach（2 回目）",
                                  "置いた後の detach", "detach -force"]):
            v = sorted(r[j] for r in rows)
            print(f"{name}: 中央値 {v[len(v) // 2]:.2f} 秒（最小 {v[0]:.2f}・最大 {v[-1]:.2f}）")
    finally:
        subprocess.run(["hdiutil", "detach", "-quiet", "-force", str(mnt)], stderr=subprocess.DEVNULL)
        shutil.rmtree(work, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
