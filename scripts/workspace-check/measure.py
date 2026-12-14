#!/usr/bin/env python3
"""workspace の開け閉め（hdiutil attach・detach）にかかる時間を測る（Epic #288。docs/ccc2-workspace.md 2.6・8 章）。

使い方: python3 scripts/workspace-check/measure.py <作業のディレクトリ> [回数]
  作業のディレクトリの下（<作業のディレクトリ>/ws-measure）に、試験用の暗号化 sparsebundle（AES-256・APFS・上限 100 GB）を作って測る。
  どの段で失敗しても、マウントを外して（-force）ws-measure を消す。
  鍵はこの中で作る使い捨ての乱数で、出力・ファイルに出さない。/tmp は使わない（Project の tmp/ などを渡す）。

測るもの（回数ぶん。detach は hdiutil の「busy で待ってやり直す」の行の数も数える）:
  1. attach（-stdinpass -nobrowse -owners on。ccc2 と同じ引数）
  2. 50 MB 書いた直後の detach（ccc2 の今のふつうの閉じ方）
  3. 50 MB 書いて sync してからの detach（短くする手の候補 1）
  4. 何もしないで 3 秒置いた後の detach
  5. detach -force（強制で閉じる）
  6. ボリュームの根に .metadata_never_index を置いた後の、書いた直後の detach（候補 2。ccc2 が置く印）
  7. 試し: .fseventsd/no_log を入れたフォルダから作ったイメージ（hdiutil create -srcfolder）で、マウントの後も no_log が残るかと、
     書いた直後の detach。マウントした後に置くのは、fseventsd（root）が .fseventsd を作るので利用者の権限ではできない
  1 つの段が失敗しても、ほかの段は続ける（失敗した段は「失敗」と出す）。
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
    subprocess.run(args, input=data, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def timed(f):
    t = time.monotonic()
    f()
    return time.monotonic() - t


def force_detach(mnt):
    subprocess.run(["hdiutil", "detach", "-quiet", "-force", str(mnt)],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class Vol:
    """1 つのイメージとマウント先。"""

    def __init__(self, img, mnt, key):
        self.img, self.mnt, self.key = img, mnt, key

    def attach(self):
        return timed(lambda: run(["hdiutil", "attach", "-quiet", "-stdinpass", "-nobrowse", "-owners", "on",
                                  "-mountpoint", str(self.mnt), str(self.img)], self.key))

    def detach(self, *extra):
        t = time.monotonic()
        r = subprocess.run(["hdiutil", "detach", *extra, str(self.mnt)], capture_output=True, text=True)
        took = time.monotonic() - t
        if r.returncode != 0:
            raise RuntimeError(f"detach に失敗しました: {r.stderr.strip()}")
        retries = sum(1 for line in (r.stdout + r.stderr).splitlines()
                      if "retry" in line.lower() or "busy" in line.lower())
        return took, retries

    def write(self, name):
        (self.mnt / name).write_bytes(secrets.token_bytes(50 * 1024 * 1024))

    def mounted(self):
        return os.path.ismount(self.mnt)


def create(img, key, src=None):
    args = ["hdiutil", "create", "-quiet", "-size", "100g", "-type", "SPARSEBUNDLE", "-fs", "APFS",
            "-volname", "measure", "-encryption", "AES-256", "-stdinpass"]
    if src:
        args += ["-srcfolder", str(src)]
    return timed(lambda: run(args + [str(img)], key))


def step(results, name, f, vol):
    """1 つの段を流す。失敗したら記録し、マウントを外して続ける。"""
    try:
        results.setdefault(name, []).append(f())
    except Exception as e:  # noqa: BLE001 測り続けるため、どの失敗でも次の段へ
        results.setdefault(name, []).append(None)
        print(f"  {name}: 失敗（{type(e).__name__}: {e}）")
        if vol.mounted():
            force_detach(vol.mnt)


def show(results):
    for name, vals in results.items():
        ok = sorted(v[0] for v in vals if v is not None)
        fails = sum(1 for v in vals if v is None)
        retries = sum(v[1] for v in vals if v is not None)
        if not ok:
            print(f"{name}: すべて失敗（{fails} 回）")
            continue
        extra = (f"・やり直しの行 {retries}" if retries else "") + (f"・失敗 {fails} 回" if fails else "")
        print(f"{name}: 中央値 {ok[len(ok) // 2]:.2f} 秒（最小 {ok[0]:.2f}・最大 {ok[-1]:.2f}・{len(ok)} 回{extra}）")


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
    key = secrets.token_hex(32).encode()
    a = Vol(work / "a.sparsebundle", work / "mnt-a", key)
    b = Vol(work / "b.sparsebundle", work / "mnt-b", key)
    a.mnt.mkdir()
    b.mnt.mkdir()
    results = {}
    try:
        print(f"create: {create(a.img, key):.2f} 秒")
        for i in range(n):
            print(f"{i + 1} 回目")

            def plain():
                t = a.attach()
                results.setdefault("attach", []).append((t, 0))
                a.write(f"a{i}")
                return a.detach()

            def synced():
                a.attach()
                a.write(f"b{i}")
                os.sync()
                return a.detach()

            def idle():
                a.attach()
                time.sleep(3)
                return a.detach()

            def forced():
                a.attach()
                return a.detach("-force")

            step(results, "2. 書いた直後の detach", plain, a)
            step(results, "3. sync してからの detach", synced, a)
            step(results, "4. 置いた後の detach", idle, a)
            step(results, "5. detach -force", forced, a)

        # 6: ccc2 が置く印（Spotlight）。置けなくても測る
        def mark():
            a.attach()
            try:
                (a.mnt / ".metadata_never_index").touch()
                print("6: .metadata_never_index を置きました")
            except OSError as e:
                print(f"6: .metadata_never_index を置けません（{e}）。印なしで測ります")
            return a.detach()

        step(results, "（印を置く）", mark, a)
        for i in range(n):
            def marked():
                a.attach()
                a.write(f"c{i}")
                return a.detach()

            step(results, "6. 印を置いた後の書いた直後の detach", marked, a)

        # 7: .fseventsd/no_log を入れたフォルダから作る
        seed = work / "seed"
        (seed / ".fseventsd").mkdir(parents=True)
        (seed / ".fseventsd" / "no_log").touch()
        try:
            print(f"7: -srcfolder で create: {create(b.img, key, seed):.2f} 秒")
            b.attach()
            kept = (b.mnt / ".fseventsd" / "no_log").exists()
            print(f"7: マウントの後の .fseventsd/no_log: {'残っている' if kept else '無い'}")
            b.detach()
            for i in range(n):
                def seeded():
                    b.attach()
                    b.write(f"d{i}")
                    return b.detach()

                step(results, "7. -srcfolder の no_log のイメージの書いた直後の detach", seeded, b)
        except Exception as e:  # noqa: BLE001
            print(f"7: 失敗（{type(e).__name__}: {e}）")
        show(results)
    finally:
        for v in (a, b):
            force_detach(v.mnt)
        shutil.rmtree(work, ignore_errors=True)
        left = subprocess.run(["hdiutil", "info"], capture_output=True, text=True).stdout
        print("後片付け: " + ("ws-measure のイメージが残っています（hdiutil info を見てください）"
                               if "ws-measure" in left else "イメージは残っていません"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
