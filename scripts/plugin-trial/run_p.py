#!/usr/bin/env python3
"""claude -p を 1 回動かし（claude_env.sh 経由・時間切れ付き）、init の要点と道具の結果を出す。

使い方: run_p.py <名前> <prompt> [claude に足す引数...]
  出力: <TRIAL_DIR>/logs/<名前>.jsonl（stream-json）・<名前>.debug（--debug-file）
  prompt に `CALL:<正規表現>` を書くと、偽の API がそれに合う道具を全部呼ぶ。
"""
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
T = Path(os.environ.get("TRIAL_DIR", HERE.parents[1] / "tmp" / "plugin-trial"))


def main():
    name, prompt, extra = sys.argv[1], sys.argv[2], sys.argv[3:]
    out, dbg = T / "logs" / f"{name}.jsonl", T / "logs" / f"{name}.debug"
    cmd = ["sh", str(HERE / "claude_env.sh"), "-p", prompt, "--output-format", "stream-json", "--verbose",
           "--debug-file", str(dbg), *extra]
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=int(os.environ.get("RUN_TIMEOUT", "90")))
        rc, stdout, stderr = p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired as e:
        rc, stdout, stderr = "timeout", (e.stdout or b"").decode(), (e.stderr or b"").decode()
    out.write_text(stdout)
    print(f"== {name} rc={rc}")
    if stderr.strip():
        print("stderr:", stderr.strip()[:500])
    for line in stdout.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("type") == "system" and m.get("subtype") == "init":
            print("mcp tools:", [t for t in m.get("tools", []) if t.startswith("mcp__")])
            print("mcp_servers:", m.get("mcp_servers"))
            print("plugins:", m.get("plugins"))
            print("skills/slash:", [s for s in (m.get("skills") or m.get("slash_commands") or []) if "acme" in s])
        elif m.get("type") == "user":
            for b in (m.get("message") or {}).get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    print("tool_result:", json.dumps(b.get("content"), ensure_ascii=False)[:400])
        elif m.get("type") == "result":
            print("result:", str(m.get("result"))[:300])


if __name__ == "__main__":
    main()
