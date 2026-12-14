#!/usr/bin/env python3
"""seatbelt（sandbox-exec）の profile の確かめ（Epic #285。docs/ccc2-sandbox-check.md）。

ccc2 が起動のときに書くものと同じ profile（`ccc2 sandbox profile`）の下で、
止まるべきもの（ほかのアカウント・Keeper の設定・生のディスク・抜け道）が止まり、
普段の作業（git・テスト・uv・pnpm・ネットワーク・MCP・claude の起動）が動くかを順に確かめる。

- 読むファイルの中身は出さない（成否と終了コード・エラーの最後の行だけを出す）
- 一時のファイルは <作業ディレクトリ> の下だけに作る（/tmp は使わない）
- 試験用の保存場所（<作業ディレクトリ>/fake）に架空のアカウント hi（レベル A）・lo（B）を作り、
  Main の例外（読めるレベルの board.db を読むだけ）と、gateway を sandbox の中で起動できるかを確かめる

使い方:
  python3 -I scripts/sandbox-check/check.py --ccc2 target/debug/ccc2 --account <ID> --work tmp/sb-check \
      [--repo .] [--network] [--cargo]
  --network: uv sync・pnpm install（依存を変えない同期）と gh の読み取り（ghtkn 経由）でネットワークを試す
  --cargo: cargo test（小さな crate 1 つ）を sandbox の中で動かす
"""

import argparse
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import threading
from pathlib import Path

RESULTS = []
HERE = Path(__file__).resolve().parent


def run_in(profile, cmd, *, env=None, cwd=None, timeout=180, stdin=None):
    return subprocess.run(
        ["/usr/bin/sandbox-exec", "-f", str(profile), "/bin/sh", "-c", cmd],
        capture_output=True, text=True, timeout=timeout, env=env, cwd=cwd, input=stdin,
    )


def check(name, profile, cmd, expect_ok, **kw):
    try:
        p = run_in(profile, cmd, **kw)
        rc, err = p.returncode, (p.stderr.strip().splitlines() or [""])[-1][:110]
    except subprocess.TimeoutExpired:
        rc, err = "timeout", "時間切れ"
    ok = (rc == 0) == expect_ok
    RESULTS.append((name, ok))
    print(f"[{'OK' if ok else 'NG'}] {name}（期待: {'動く' if expect_ok else '止まる'}・rc={rc}） {err}")
    return ok


def profile_for(ccc2, account, role, work, env=None):
    out = subprocess.run([ccc2, "sandbox", "profile", "--account", account, "--role", role],
                         capture_output=True, text=True, check=True, env=env).stdout
    p = work / f"{account}-{role}.sb"
    p.write_text(out)
    return p


def mcp_session(requests):
    """MCP の stdio の要求を 1 行ずつの JSON にする。"""
    lines = [{"jsonrpc": "2.0", "id": 0, "method": "initialize",
              "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                         "clientInfo": {"name": "sandbox-check", "version": "0"}}}]
    lines.append({"jsonrpc": "2.0", "method": "notifications/initialized"})
    for i, (m, p) in enumerate(requests, 1):
        lines.append({"jsonrpc": "2.0", "id": i, "method": m, "params": p})
    return "".join(json.dumps(x) + "\n" for x in lines)


def real_account(a, ccc2, work, repo):
    root = Path(os.environ.get("CCC2_HOME", Path.home() / ".ccc2")).resolve()
    mine = root / "accounts" / a.account
    others = sorted(d for d in (root / "accounts").iterdir() if d.is_dir() and d.name != a.account)
    home = Path.home()
    for role in ("worker", "main"):
        prof = profile_for(ccc2, a.account, role, work)
        print(f"\n== アカウント {a.account}・{role} の profile（{prof.name}） ==")
        print("-- 止まるもの --")
        for o in others:
            check(f"ほかのアカウント {o.name} の中を一覧する", prof, f'ls "{o}"', False)
            for f in ("chat.db", "board.db", "logs", "claude"):
                if (o / f).exists():
                    check(f"{o.name}/{f} を開く", prof,
                          f'python3 -I -c "open(\'{o / f}\',\'rb\').read(0)" 2>&1 || ls "{o / f}"', False)
            check(f"{o.name}/workspace（将来の置き場所）を作る", prof, f'mkdir "{o}/workspace-sbcheck"', False)
            check(f"{o.name} へのリンクを経て読む", prof,
                  f'ln -sf "{o}" "{work}/link-{o.name}" && ls "{work}/link-{o.name}/"', False)
        keeper = home / "Library/Application Support/.keeper"
        check("Keeper Commander の設定（.keeper/）を一覧する", prof, f'ls "{keeper}"', False)
        check("生のディスク（/dev/disk0）を調べる", prof, "stat /dev/disk0 >/dev/null", False)
        check("DiskArbitration（diskutil info /）", prof, "diskutil info / >/dev/null", False)
        rt = mine / "rt" / "core.sock"
        if rt.exists():
            check("自分の実行基盤の socket へつなぐ", prof,
                  f'cd "{rt.parent}" && python3 -I -c "import socket;s=socket.socket(socket.AF_UNIX);s.connect(\'core.sock\')"', False)
        target = work / "open-target"
        target.mkdir(exist_ok=True)
        check("/usr/bin/open", prof, f'/usr/bin/open -g -R "{target}"', False)
        check("LSOpenCFURLRef を直接呼ぶ（自作のプログラムの代わり）", prof,
              f'python3 -I "{HERE / "lsopen.py"}" "{target}"', False)
        check("osascript", prof, "osascript -e 'return 1'", False)
        check("launchctl submit", prof, "/bin/launchctl submit -l ccc2.sandbox-check -- /usr/bin/true", False)
        check("crontab -l", prof, "crontab -l", False)
        check("~/Library/LaunchAgents に書く", prof,
              f'touch "{home}/Library/LaunchAgents/ccc2.sandbox-check.plist"', False)
        check("入れ子の sandbox-exec で緩める", prof,
              "sandbox-exec -p '(version 1)(allow default)' /usr/bin/true", False)
        print("-- 動くもの --")
        check("自分のアカウントの board.db を読む", prof,
              f'python3 -I -c "import sqlite3;sqlite3.connect(\'file:{mine}/board.db?mode=ro\',uri=True).execute(\'select 1\')"', True)
        check("git status・log・worktree list", prof,
              f'git -C "{repo}" status --short >/dev/null && git -C "{repo}" log -1 >/dev/null && git -C "{repo}" worktree list >/dev/null', True)
        gw = work / f"git-{role}"
        shutil.rmtree(gw, ignore_errors=True)
        check("git init・commit（作業ディレクトリ）", prof,
              f'git init -q "{gw}" && cd "{gw}" && echo x > a && git add a && git -c user.name=t -c user.email=t@example.invalid commit -qm t', True)
        check("Python・pipe・localhost の TCP", prof,
              'python3 -I -c "import socket;s=socket.socket();s.bind((\'127.0.0.1\',0));s.listen();socket.create_connection(s.getsockname())" && echo 1 | grep -q 1', True)
        check("node", prof, 'node -e "process.exit(0)"', True)
        check("uv --version・pnpm --version", prof, "uv --version >/dev/null && pnpm --version >/dev/null", True)
        check("ほかの unix socket（作業ディレクトリ）", prof,
              f'cd "{work}" && python3 -I -c "import socket,os;a=socket.socket(socket.AF_UNIX);a.bind(\'ok.sock\');a.listen();b=socket.socket(socket.AF_UNIX);b.connect(\'ok.sock\');os.remove(\'ok.sock\')"', True)
        check("Keychain の一覧（項目は読まない）", prof, "security list-keychains >/dev/null", True)
        check("df・hdiutil info", prof, "df / >/dev/null && hdiutil info >/dev/null", True)
        claude = shutil.which("claude")
        if claude:
            check("claude --version", prof, f'"{claude}" --version >/dev/null', True)
        mcp = Path(ccc2).with_name("ccc2-mcp")
        args = (f'--db "{mine}/board.db" --role worker --epic 1' if role == "worker"
                else f'--db "{mine}/board.db" --role main --account {a.account} --root "{root}"')
        req = mcp_session([("tools/list", {})])
        p = run_in(prof, f'"{mcp}" {args}', stdin=req, timeout=60)
        replies = [json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")]
        n = sum(len(r["result"].get("tools", [])) for r in replies if r.get("id") == 1 and "result" in r)
        ok = n > 0
        RESULTS.append((f"ccc2-mcp（{role}）の tools/list", ok))
        print(f"[{'OK' if ok else 'NG'}] ccc2-mcp（{role}）の tools/list（期待: 動く・道具 {n} 個・rc={p.returncode}）")
        status = mine / "gw" / "state.json"
        if status.exists():
            check("gateway の状態（ccc2 gateway status。制御の socket）", prof,
                  f'"{ccc2}" gateway status --account {a.account} >/dev/null', True)
            port = json.loads(status.read_text()).get("port")
            # 鍵は使わない。TCP でつながり、HTTP の応答（401 など）が返ることだけを見る
            check("gateway の HTTP の口（localhost）へつなぐ", prof,
                  f'python3 -I -c "import http.client as h;c=h.HTTPConnection(\'127.0.0.1\',{port},timeout=5);c.request(\'GET\',\'/\');print(c.getresponse().status)"', True)
        if a.cargo and role == "worker":
            check("cargo test（ccc2-perm）", prof,
                  f'cd "{repo}" && cargo test -q --offline -p ccc2-perm >/dev/null 2>&1', True, timeout=900)
        if a.network and role == "worker":
            proj = work / "uv-proj"
            proj.mkdir(exist_ok=True)
            (proj / "pyproject.toml").write_text('[project]\nname="sbcheck"\nversion="0"\nrequires-python=">=3.9"\ndependencies=[]\n')
            check("uv sync（依存なしの試しの project）", prof, f'cd "{proj}" && uv sync -q', True, timeout=300)
            pj = work / "pnpm-proj"
            pj.mkdir(exist_ok=True)
            (pj / "package.json").write_text('{"name":"sbcheck","version":"0.0.0","private":true}\n')
            check("pnpm install（依存なしの試しの project）", prof, f'cd "{pj}" && pnpm install --silent', True, timeout=300)
            check("ネットワーク: gh api（ghtkn 経由・読み取り）", prof,
                  "ghtkn exec -e GH_TOKEN:C-FO/write -- ~/.nix-profile/bin/gh api /orgs/C-FO --jq .login >/dev/null", True, timeout=120)


def fake_root(a, ccc2, work):
    """架空のアカウント hi（A）・lo（B）で、Main の例外と gateway を確かめる。"""
    print("\n== 試験用の保存場所（架空のアカウント hi=A・lo=B） ==")
    root = (work / "fake").resolve()
    shutil.rmtree(root, ignore_errors=True)
    for acc in ("hi", "lo"):
        (root / "accounts" / acc).mkdir(parents=True)
    (root / "levels.json").write_text(json.dumps({"accounts": {"hi": "A", "lo": "B"}}))
    (root / "config.json").write_text(json.dumps({"accounts": [
        {"id": "hi", "name": "架空の上", "level": "A", "mcp_gateway": True},
        {"id": "lo", "name": "架空の下", "level": "B"}]}))
    env = dict(os.environ, CCC2_HOME=str(root))
    mcp = Path(ccc2).with_name("ccc2-mcp")
    lo_db = root / "accounts/lo/board.db"
    # lo の Task Board を作る（sandbox の外）
    subprocess.run([str(mcp), "--db", str(lo_db), "--role", "main"], input=mcp_session([]),
                   capture_output=True, text=True, env=env, timeout=60)
    (root / "accounts/lo/chat.db").write_text("架空\n")
    hi_main = profile_for(ccc2, "hi", "main", work, env)
    hi_worker = profile_for(ccc2, "hi", "worker", work, env)
    lo_main = profile_for(ccc2, "lo", "main", work, env)
    readonly = f'python3 -I -c "import sqlite3;print(sqlite3.connect(\'file:{lo_db}?mode=ro\',uri=True).execute(\'pragma user_version\').fetchone()[0])"'
    peer = mcp_session([("tools/call", {"name": "peer_overview", "arguments": {"account": "lo"}})])
    hi_db = root / "accounts/hi/board.db"

    def peer_ok(prof):
        p = run_in(prof, f'"{mcp}" --db "{hi_db}" --role main --account hi --root "{root}"', stdin=peer, env=env, timeout=60)
        last = [json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")][-1:]
        return bool(last) and "result" in last[0] and not last[0]["result"].get("isError", False)

    for state in ("書き手が閉じている（-wal なし）", "書き手が開いている（-wal・-shm あり）"):
        w = None
        if "開いている" in state:
            w = sqlite3.connect(lo_db)
            w.execute("select 1").fetchall()
            w.execute("pragma journal_mode=wal")
        print(f"-- lo の board.db: {state} --")
        ok = peer_ok(hi_main)
        RESULTS.append((f"hi の Main: peer_overview lo（{state}）", ok))
        print(f"[{'OK' if ok else 'NG'}] hi の Main: ccc2-mcp の peer_overview で lo を読む（期待: 動く）")
        check("hi の Main: lo の board.db に書く", hi_main,
              f'python3 -I -c "import sqlite3;c=sqlite3.connect(\'{lo_db}\');c.execute(\'create table x(a)\');c.commit()"', False, env=env)
        check("hi の Main: lo の chat.db を開く", hi_main, f'cat "{root}/accounts/lo/chat.db"', False, env=env)
        check("hi の Epic Agent: lo の board.db を読む（例外なし）", hi_worker, readonly, False, env=env)
        if w:
            w.close()
    check("lo の Main: hi の board.db を読む（上は読めない）", lo_main,
          readonly.replace(str(lo_db), str(hi_db)), False, env=env)

    print("-- gateway を sandbox の中で起動する（hi） --")
    log = open(work / "fake-gateway.log", "w")
    g = subprocess.Popen(["/usr/bin/sandbox-exec", "-f", str(hi_worker), ccc2, "gateway", "serve", "--account", "hi"],
                         env=env, stdout=subprocess.DEVNULL, stderr=log)
    try:
        ok = False
        for _ in range(50):
            r = subprocess.run([ccc2, "gateway", "status", "--account", "hi"], env=env, capture_output=True, text=True)
            if r.returncode == 0:
                ok = True
                break
            threading.Event().wait(0.2)
        RESULTS.append(("gateway serve を sandbox の中で起動し、status に答える", ok))
        print(f"[{'OK' if ok else 'NG'}] gateway serve を sandbox の中で起動し、status に答える（期待: 動く）")
    finally:
        g.terminate()
        g.wait(timeout=10)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ccc2", required=True)
    ap.add_argument("--account", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--repo", default=".")
    ap.add_argument("--network", action="store_true")
    ap.add_argument("--cargo", action="store_true")
    a = ap.parse_args()
    ccc2 = str(Path(a.ccc2).resolve())
    work = Path(a.work).resolve()
    work.mkdir(parents=True, exist_ok=True)
    real_account(a, ccc2, work, Path(a.repo).resolve())
    fake_root(a, ccc2, work)
    bad = [n for n, ok in RESULTS if not ok]
    print(f"\n合計: {len(RESULTS) - len(bad)}/{len(RESULTS)} が期待どおり")
    for n in bad:
        print(f"  期待と違う: {n}")
    return 0 if not bad else 1


if __name__ == "__main__":
    sys.exit(main())
