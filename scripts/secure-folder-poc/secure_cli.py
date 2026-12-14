#!/usr/bin/env python3
"""workspace を人間が出し入れするコマンドの試作（Epic #281。本実装では `ccc2 workspace …` に当たる）。

  secure_cli.py --root <workspace の置き場所> --key-from {stdin|keeper:<レコード UID>} <命令> …

命令:
  init              暗号化 sparsebundle を作る（鍵は --key-from から）
  mount             マウントする（鍵は --key-from から）
  umount            外す（使用中なら失敗する。--force で強制）
  idle-umount SEC   最後の操作から SEC 秒たっていれば外す（使用中なら外さず知らせる）
  ls [PATH]         一覧
  put SRC [DEST]    手元のファイル・フォルダを workspace に写す
  get SRC DEST      workspace から手元に写す
  rm PATH           workspace の中のものを消す
  open              Finder で開く（人間が Finder で出し入れする口）

置き場所: <root>/workspace.sparsebundle（暗号化イメージ）と <root>/mnt（マウント先）。
鍵はメモリだけに置き、標準出力・ファイル・環境変数・コマンドラインに出さない。
"""

import argparse
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path


# ---- 鍵の取り出し先（差し替えられる口。本実装では Rust の trait にする） ----
class KeySource:
    def get(self) -> str:
        raise NotImplementedError


class StdinKey(KeySource):
    """親のプロセスがパイプで渡す（試験用。ccc2 本体の中では、取り出した値をそのまま hdiutil の標準入力へ流す）。"""

    def get(self):
        v = sys.stdin.readline().rstrip("\n")
        if len(v) != 64:
            sys.exit("鍵の形が違います（長さだけを確かめた）")
        return v


class KeeperKey(KeySource):
    """Keeper Commander のログイン済みのセッションから取り出す（Task #281.3 で確かめる）。"""

    def __init__(self, uid):
        self.uid = uid

    def get(self):
        p = subprocess.run(["keeper", "--batch-mode", "get", self.uid, "--format", "json"],
                           capture_output=True, text=True, stdin=subprocess.DEVNULL)
        # セッションが無くても終了コードは 0 で、JSON の代わりに案内の文を出す（試作の記録 4.3）。JSON で読めるかで判定する
        try:
            rec = json.loads(p.stdout) if p.returncode == 0 else None
        except json.JSONDecodeError:
            rec = None
        if not isinstance(rec, dict):
            sys.exit("Keeper から取り出せません（ログインのセッションがありません）")
        for f in rec.get("fields", []):
            if f.get("type") in ("password", "secret") and f.get("value"):
                return f["value"][0]
        sys.exit("Keeper のレコードに値がありません")

# KMS（GenerateDataKey で作った暗号化済みの鍵をファイルに置き、Decrypt で戻す）も同じ口に入る。設計の文書を参照。


def key_source(spec):
    if spec == "stdin":
        return StdinKey()
    if spec and spec.startswith("keeper:"):
        return KeeperKey(spec.split(":", 1)[1])
    sys.exit("--key-from は stdin か keeper:<UID>")


# ---- hdiutil ----
def hdiutil(args, key=None):
    data = (key + "\0").encode() if key is not None else None
    p = subprocess.run(["hdiutil", *args], input=data, capture_output=True)
    return p.returncode, (p.stdout + p.stderr).decode(errors="replace").strip()


class Workspace:
    def __init__(self, root):
        self.root = Path(root).resolve()
        self.image = self.root / "workspace.sparsebundle"
        self.mnt = self.root / "mnt"
        self.state = self.root / "state.json"  # 最後の操作の時刻だけ（秘密は入れない）

    def mounted(self):
        out = subprocess.run(["mount"], capture_output=True, text=True).stdout
        return any(f" on {self.mnt} (" in l for l in out.splitlines())

    def touch(self):
        self.state.write_text(json.dumps({"last_used": time.time()}))

    def need_mounted(self):
        if not self.mounted():
            sys.exit("workspace はマウントされていません（mount してください）")
        self.touch()

    def inside(self, rel):
        p = (self.mnt / rel).resolve()
        if p != self.mnt and self.mnt not in p.parents:
            sys.exit("workspace の外は指せません")
        return p


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", required=True)
    ap.add_argument("--key-from")
    ap.add_argument("--force", action="store_true")
    ap.add_argument("cmd")
    ap.add_argument("args", nargs="*")
    a = ap.parse_args()
    ws = Workspace(a.root)
    ws.root.mkdir(parents=True, exist_ok=True)

    if a.cmd == "init":
        if ws.image.exists():
            sys.exit("既にあります")
        rc, out = hdiutil(["create", "-size", "10g", "-type", "SPARSEBUNDLE", "-fs", "APFS",
                           "-volname", "ccc2-workspace", "-encryption", "AES-256",
                           "-stdinpass", str(ws.image)], key_source(a.key_from).get())
        print("作りました" if rc == 0 else f"失敗: {out}")
        return rc
    if a.cmd == "mount":
        if ws.mounted():
            print("既にマウントしています")
            return 0
        ws.mnt.mkdir(exist_ok=True)
        rc, out = hdiutil(["attach", "-stdinpass", "-nobrowse", "-owners", "on",
                           "-mountpoint", str(ws.mnt), str(ws.image)], key_source(a.key_from).get())
        if rc == 0:
            ws.touch()
        print("マウントしました" if rc == 0 else f"失敗: {out.splitlines()[-1]}")
        return rc
    if a.cmd in ("umount", "idle-umount"):
        if not ws.mounted():
            print("マウントされていません")
            return 0
        if a.cmd == "idle-umount":
            last = json.loads(ws.state.read_text())["last_used"] if ws.state.exists() else 0
            idle = time.time() - last
            if idle < float(a.args[0]):
                print(f"まだ使っています（{idle:.0f} 秒前に操作）")
                return 0
        rc, out = hdiutil(["detach", str(ws.mnt)] + (["-force"] if a.force else []))
        if rc == 0:
            print("外しました")
        else:
            print(f"外せません（使用中）: {out.splitlines()[-1]}")
            # 使っているプロセスを人間に見せる（本実装では画面に出す）
            lsof = subprocess.run(["lsof", "-F", "pc", "+f", "--", str(ws.mnt)],
                                  capture_output=True, text=True).stdout
            names = sorted({l[1:] for l in lsof.splitlines() if l.startswith("c")})
            print(f"  使っているプロセス: {names}")
        return rc
    if a.cmd == "ls":
        ws.need_mounted()
        base = ws.inside(a.args[0] if a.args else ".")
        for p in sorted(base.rglob("*")):
            if p.name.startswith(".") or ".fseventsd" in p.parts:
                continue
            kind = "/" if p.is_dir() else f"  {p.stat().st_size} B"
            print(f"{p.relative_to(ws.mnt)}{kind}")
        return 0
    if a.cmd == "put":
        ws.need_mounted()
        src = Path(a.args[0])
        dest = ws.inside(a.args[1] if len(a.args) > 1 else src.name)
        dest.parent.mkdir(parents=True, exist_ok=True)
        (shutil.copytree if src.is_dir() else shutil.copy2)(src, dest)
        print(f"入れました: {dest.relative_to(ws.mnt)}")
        return 0
    if a.cmd == "get":
        ws.need_mounted()
        src, dest = ws.inside(a.args[0]), Path(a.args[1])
        (shutil.copytree if src.is_dir() else shutil.copy2)(src, dest)
        print(f"取り出しました: {dest}")
        return 0
    if a.cmd == "rm":
        ws.need_mounted()
        p = ws.inside(a.args[0])
        if p == ws.mnt:
            sys.exit("workspace そのものは消せません")
        shutil.rmtree(p) if p.is_dir() else p.unlink()
        print(f"消しました: {a.args[0]}")
        return 0
    if a.cmd == "open":
        ws.need_mounted()
        return subprocess.run(["open", str(ws.mnt)]).returncode
    sys.exit(f"分からない命令: {a.cmd}")


if __name__ == "__main__":
    sys.exit(main())
