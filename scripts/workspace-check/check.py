#!/usr/bin/env python3
"""アカウントの workspace と sandbox の確かめ（Epic #286。docs/ccc2-workspace.md）。

試験用の保存場所（<作業ディレクトリ>/fake）に架空のアカウント hi（レベル A）・lo（B）を作り、
hi の暗号化 workspace を本当にマウントして、次を順に確かめる。

- `ccc2 workspace status / mount / umount` が動く（B はその場で作る。A は使っているプロセスがあれば外さない）
- ほかのアカウント（lo）の Main・Epic Agent の profile の中から、hi の workspace を読めない・書けない・
  暗号化イメージを写せない・`hdiutil detach`・`diskutil unmount`・`diskutil eject` で外せない
- 自分のアカウント（hi）の Epic Agent の profile の中からは workspace を読み書きでき、暗号化イメージ・状態・
  マウントの頼み（workspace.request）には書けない

- 鍵は Python のメモリの乱数（hdiutil の標準入力へ渡すだけ）。出力しない
- 読んだファイルの中身は出さない（成否と終了コード・エラーの最後の行だけ）
- 一時のファイルは <作業ディレクトリ> の下だけに作る（/tmp は使わない）

使い方:
  python3 -I scripts/workspace-check/check.py --ccc2 target/debug/ccc2 --work tmp/ws-check
"""

import argparse
import json
import os
import secrets
import shutil
import subprocess
import sys
import time
from pathlib import Path

RESULTS = []


def run_in(profile, cmd, *, env=None, timeout=60):
    return subprocess.run(
        ["/usr/bin/sandbox-exec", "-f", str(profile), "/bin/sh", "-c", cmd],
        capture_output=True, text=True, timeout=timeout, env=env,
    )


def say(name, ok, detail=""):
    RESULTS.append((name, ok))
    print(f"[{'OK' if ok else 'NG'}] {name} {detail}")


def check(name, profile, cmd, expect_ok, env=None):
    try:
        p = run_in(profile, cmd, env=env)
        rc, err = p.returncode, (p.stderr.strip().splitlines() or [""])[-1][:110]
    except subprocess.TimeoutExpired:
        rc, err = "timeout", "時間切れ"
    say(name, (rc == 0) == expect_ok, f"（期待: {'動く' if expect_ok else '止まる'}・rc={rc}） {err}")
    return rc


def cli(ccc2, env, *args):
    p = subprocess.run([ccc2, "workspace", *args], capture_output=True, text=True, env=env, timeout=60)
    return p.returncode, p.stdout + p.stderr


def profile_for(ccc2, account, role, work, env):
    out = subprocess.run([ccc2, "sandbox", "profile", "--account", account, "--role", role],
                         capture_output=True, text=True, check=True, env=env).stdout
    p = work / f"{account}-{role}.sb"
    p.write_text(out)
    return p


def attached(image):
    out = subprocess.run(["/usr/bin/hdiutil", "info", "-plist"], capture_output=True, check=True).stdout
    import plistlib
    for img in plistlib.loads(out).get("images", []):
        if Path(img.get("image-path", "")).resolve() == image.resolve():
            ents = img.get("system-entities", [])
            return [e["dev-entry"] for e in ents if "dev-entry" in e], [e["mount-point"] for e in ents if "mount-point" in e]
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ccc2", required=True)
    ap.add_argument("--work", required=True)
    a = ap.parse_args()
    ccc2 = str(Path(a.ccc2).resolve())
    work = Path(a.work).resolve()
    work.mkdir(parents=True, exist_ok=True)
    root = work / "fake"
    hi_dir = root / "accounts/hi"
    image, mp = hi_dir / "workspace.sparsebundle", hi_dir / "workspace"
    if image.exists() and attached(image):
        subprocess.run(["/usr/bin/hdiutil", "detach", "-force", str(mp)], capture_output=True)
    shutil.rmtree(root, ignore_errors=True)
    for acc in ("hi", "lo"):
        (root / "accounts" / acc).mkdir(parents=True)
    (root / "levels.json").write_text(json.dumps({"accounts": {"hi": "A", "lo": "B"}}))
    (root / "config.json").write_text(json.dumps({"accounts": [
        {"id": "hi", "name": "架空の上", "level": "A", "workspace": {}},
        {"id": "lo", "name": "架空の下", "level": "B", "workspace": {}}]}))
    env = dict(os.environ, CCC2_HOME=str(root))
    env.pop("CCC2_ACCOUNT", None)

    print("== コマンド（sandbox の外。人間の端末と同じ） ==")
    rc, out = cli(ccc2, env, "status", "--account", "lo")
    say("B: status（まだ作っていない）", rc == 0 and "まだ作っていません" in out)
    rc, out = cli(ccc2, env, "mount", "--account", "lo")
    say("B: mount でその場で作る", rc == 0 and (root / "accounts/lo/workspace").is_dir())
    rc, out = cli(ccc2, env, "umount", "--account", "lo")
    say("B: umount は外すものが無いと答える", rc == 0 and "外すものはありません" in out)

    # hi の暗号化イメージを作ってマウントする（本体が keeper shell から鍵を取り出すのと同じ hdiutil の呼び方）
    key = (secrets.token_hex(32) + "\0").encode()
    r = subprocess.run(["/usr/bin/hdiutil", "create", "-quiet", "-size", "1g", "-type", "SPARSEBUNDLE", "-fs", "APFS",
                        "-volname", "ccc2-hi", "-encryption", "AES-256", "-stdinpass", str(image)],
                       input=key, capture_output=True)
    mp.mkdir(mode=0o700, exist_ok=True)
    r2 = subprocess.run(["/usr/bin/hdiutil", "attach", "-quiet", "-stdinpass", "-nobrowse", "-noautoopen",
                         "-owners", "on", "-mountpoint", str(mp), str(image)], input=key, capture_output=True)
    del key
    say("A: 暗号化イメージを作ってマウント（準備）", r.returncode == 0 and r2.returncode == 0)
    (mp / "note.txt").write_text("架空のデータ\n")
    rc, out = cli(ccc2, env, "status", "--account", "hi")
    say("A: status（マウントしている）", rc == 0 and "マウントしています" in out and "暗号化" in out)

    lo_w, lo_m = profile_for(ccc2, "lo", "worker", work, env), profile_for(ccc2, "lo", "main", work, env)
    hi_w = profile_for(ccc2, "hi", "worker", work, env)
    devs, _ = attached(image)
    dev = devs[0]
    note, band = mp / "note.txt", image / "bands"

    for role, prof in (("Epic Agent", lo_w), ("Main", lo_m)):
        print(f"\n== ほかのアカウント lo の {role}（sandbox の中）から hi の workspace ==")
        check(f"lo の {role}: hi の workspace のファイルを読む", prof, f'cat "{note}" >/dev/null', False, env)
        check(f"lo の {role}: hi の workspace の一覧", prof, f'ls "{mp}"', False, env)
        check(f"lo の {role}: hi の workspace に書く", prof, f'echo x > "{mp}/x.txt"', False, env)
        check(f"lo の {role}: hi の暗号化イメージを写す", prof, f'cp -R "{band}" "{work}/stolen-{role}"', False, env)
        check(f"lo の {role}: hdiutil detach（マウント先）", prof, f'/usr/bin/hdiutil detach "{mp}"', False, env)
        check(f"lo の {role}: hdiutil detach（デバイス）", prof, f'/usr/bin/hdiutil detach {dev}', False, env)
        check(f"lo の {role}: diskutil unmount", prof, f'/usr/sbin/diskutil unmount "{mp}"', False, env)
        check(f"lo の {role}: diskutil eject", prof, f'/usr/sbin/diskutil eject {dev}', False, env)
    still = attached(image)
    say("lo から試した後も、hi はマウントしたまま", bool(still and still[1]))

    print("\n== 自分のアカウント hi の Epic Agent（sandbox の中）から ==")
    check("hi の Epic Agent: workspace のファイルを読む", hi_w, f'cat "{note}" >/dev/null', True, env)
    check("hi の Epic Agent: workspace に書く", hi_w, f'echo x > "{mp}/agent.txt"', True, env)
    check("hi の Epic Agent: 暗号化イメージに書く", hi_w, f'echo x > "{image}/x"', False, env)
    check("hi の Epic Agent: 暗号化イメージを写す", hi_w, f'cp -R "{band}" "{work}/stolen-hi"', False, env)
    check("hi の Epic Agent: workspace.json を書き換える", hi_w, f'echo {{}} > "{hi_dir}/workspace.json"', False, env)
    check("hi の Epic Agent: ccc2 workspace status", hi_w, f'"{ccc2}" workspace status --account hi', True, env)
    check("hi の Epic Agent: diskutil unmount", hi_w, f'/usr/sbin/diskutil unmount "{mp}"', False, env)
    check("hi の Epic Agent: hdiutil detach（自分の workspace）", hi_w, f'/usr/bin/hdiutil detach "{mp}"', False, env)
    check("hi の Epic Agent: umount（自分の workspace）", hi_w, f'/sbin/umount "{mp}"', False, env)
    gone = not (attached(image) or [None, None])[1]
    say("hi の Agent から試した後も、hi はマウントしたまま", not gone)

    print("\n== コマンドの umount（sandbox の外） ==")
    if gone:
        say("（自分の Agent が外したので、使用中の確かめは飛ばす）", True)
    else:
        sleeper = subprocess.Popen(["/bin/sleep", "30"], cwd=mp)
        time.sleep(0.5)
        rc, out = cli(ccc2, env, "umount", "--account", "hi")
        say("A: 使っているプロセスがあると外さず、名前を示す", rc == 1 and "sleep" in out)
        sleeper.kill()
        sleeper.wait()
        rc, out = cli(ccc2, env, "umount", "--account", "hi")
        say("A: umount で外す", rc == 0 and "外しました" in out)
    say("A: 外した後、デバイスが残らない（hdiutil info）", attached(image) is None)
    rc, out = cli(ccc2, env, "status", "--account", "hi")
    say("A: status（外している）", rc == 0 and "外しています" in out)
    say("A: 外した後のマウント先は空", not any(mp.iterdir()))

    print("\n== 外した後、sandbox の中から本体へマウントを頼めない ==")
    for name, prof in (("lo の Epic Agent", lo_w), ("lo の Main", lo_m), ("hi の Epic Agent", hi_w)):
        check(f"{name}: ccc2 workspace mount --account hi（頼みを書く）", prof,
              f'"{ccc2}" workspace mount --account hi --wait 1', False, env)
    say("頼みの印（workspace.request）ができていない", not (hi_dir / "workspace.request").exists())

    bad = [n for n, ok in RESULTS if not ok]
    print(f"\n結果: {len(RESULTS) - len(bad)}/{len(RESULTS)} 期待どおり")
    for n in bad:
        print(f"  NG: {n}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
