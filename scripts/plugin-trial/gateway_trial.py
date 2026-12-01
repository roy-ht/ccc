#!/usr/bin/env python3
"""本物の claude を、ccc2 の MCP の gateway（`ccc2 gateway serve`）経由で偽の MCP につなぐ試し（段階 ②。Epic #162）。

前に setup_trial.py を動かし、偽の API（fake_api.py 18431）と偽の MCP（fake_mcp.py 18432）を立てておく。
試し用の ccc2 の保存場所（<TRIAL_DIR>/ccc2home。CCC2_HOME で向ける）にアカウント `trial`（レベル A・gateway を使う）、
台帳（元の plugin acme-bridge）、選び、profile/mcp.json（http の notes）を作り、次を確かめる。

1. `ccc2 gateway start` で gateway が起動し、gw/state.json にポートと鍵が出る
2. `ccc2 gateway args` の束（写しの .mcp.json が gateway を指す。ccc2-trial の plugin に notes）を claude に渡し、
   道具 `mcp__plugin_acme-bridge_acme-bridge-wiki__ping`・`mcp__plugin_ccc2-trial_notes__ping` が出て呼べる
3. 偽の MCP に届いた要求は元の URL（/ORIGIN/…・/PROFILE/…）で、gateway の鍵（Authorization）は先へ渡らない
4. plugin の PreToolUse の hook（matcher は道具の名前）が動く

使い方: gateway_trial.py [ccc2 の実行ファイル（既定 target/debug/ccc2）]
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
T = Path(os.environ.get("TRIAL_DIR", ROOT / "tmp" / "plugin-trial"))
MCP_PORT = int(os.environ.get("MCP_PORT", "18432"))
CCC2 = sys.argv[1] if len(sys.argv) > 1 else str(ROOT / "target" / "debug" / "ccc2")
H = T / "ccc2home"


def wjson(p: Path, obj):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n")


def ccc2(*args, check=True):
    env = dict(os.environ, CCC2_HOME=str(H), CCC2_SECRETS="memory")
    p = subprocess.run([CCC2, "gateway", *args, "--account", "trial"], env=env, capture_output=True, text=True,
                       timeout=60)
    if check and p.returncode != 0:
        sys.exit(f"ccc2 gateway {args[0]} に失敗: {p.stderr.strip()}")
    return p.stdout.strip()


def prepare():
    subprocess.run(["rm", "-rf", str(H)], check=True)
    body = T / "origin" / "acme-market" / "acme-bridge" / "1.0.0"
    if not body.is_dir():
        sys.exit("先に setup_trial.py を動かしてください")
    wjson(H / "config.json", {"accounts": [{"id": "trial", "level": "A", "mcp_gateway": True}]})
    wjson(H / "levels.json", {"accounts": {"trial": "A"}})
    wjson(H / "plugins" / "catalog.json", {"plugins": {"acme-bridge@acme-market": {
        "name": "acme-bridge", "marketplace": "acme-market", "version": "1.0.0", "path": str(body),
        "level": "A", "first_account": "trial", "origin": {"kind": "store"}, "added_at": 0, "mcp": []}}})
    acc = H / "accounts" / "trial"
    wjson(acc / "profile" / "plugins.json", {"plugins": [{"id": "acme-bridge@acme-market", "to": "both", "mcp": True}]})
    wjson(acc / "profile" / "mcp.json", {"mcpServers": {
        "notes": {"type": "http", "url": f"http://127.0.0.1:{MCP_PORT}/PROFILE/notes"}}})
    # 試し用の claude の設定で、gateway 経由の道具を確認なしにする
    s = T / "home" / ".claude" / "settings.json"
    cfg = json.loads(s.read_text())
    allow = cfg.setdefault("permissions", {}).setdefault("allow", [])
    for t in ["mcp__plugin_acme-bridge_acme-bridge-wiki", "mcp__plugin_ccc2-trial_notes"]:
        if t not in allow:
            allow.append(t)
    wjson(s, cfg)


def main():
    prepare()
    log = T / "logs" / "mcp.jsonl"
    log.unlink(missing_ok=True)
    print(ccc2("start"))
    state = json.loads((H / "accounts" / "trial" / "gw" / "state.json").read_text())
    time.sleep(1)
    print(ccc2("status"))
    args = ccc2("args").split()
    print("plugin の引数:", args)
    for d in args[1::2]:
        print(d, "→", (Path(d) / ".mcp.json").read_text())
    env = dict(os.environ, MCP_PORT=str(state["port"]), GW_KEY=state["key"], AGENT="main")
    subprocess.run([sys.executable, str(HERE / "run_p.py"), "gw1", "CALL:^mcp__.*__ping$", *args], env=env)
    print("== 偽の MCP に届いた要求（パス・RPC・Authorization・X-Ccc2-Agent）")
    for line in log.read_text().splitlines() if log.exists() else []:
        r = json.loads(line)
        h = {k.lower(): v for k, v in r.get("headers", {}).items()}
        print(r.get("http"), r.get("path"), r.get("rpc"), "auth=" + str(h.get("authorization")),
              "agent=" + str(h.get("x-ccc2-agent")))
    hooks = T / "logs" / "hooks.log"
    print("== hooks.log")
    print(hooks.read_text() if hooks.exists() else "(無し)")
    print(ccc2("status"))
    gwlog = H / "accounts" / "trial" / "gw" / "gateway.log"
    print("== gateway.log")
    print(gwlog.read_text() if gwlog.exists() else "(無し)")
    ccc2("stop", check=False)


if __name__ == "__main__":
    main()
