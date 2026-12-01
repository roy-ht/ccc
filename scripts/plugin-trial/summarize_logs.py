#!/usr/bin/env python3
"""偽の API・偽の MCP・hooks の記録を時刻順に短く出す（reload_tui.py の後に使う）。

使い方: summarize_logs.py [ログのディレクトリ（既定 <TRIAL_DIR>/logs）]
"""
import json
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
T = Path(os.environ.get("TRIAL_DIR", HERE.parents[1] / "tmp" / "plugin-trial"))
L = Path(sys.argv[1]) if len(sys.argv) > 1 else T / "logs"

print("# API（モデルに見えた MCP の道具 → 偽の API の返事）")
for line in (L / "api.jsonl").read_text().splitlines():
    m = json.loads(line)
    if "mark" in m:
        print("--", m["mark"])
    elif "tools" in m:
        print(m["t"], [t for t in m["tools"] if t.startswith("mcp__")], "->", [r[:40] for r in m["reply"]])
print("# hooks")
if (L / "hooks.log").exists():
    for line in (L / "hooks.log").read_text().splitlines():
        print("\t".join(line.split("\t")[:4]).replace(str(T) + "/", ""))
print("# MCP（initialize と tools/call）")
for line in (L / "mcp.jsonl").read_text().splitlines():
    m = json.loads(line)
    if m.get("rpc") in ("initialize", "tools/call"):
        print(m["t"], m["rpc"], m["path"], m.get("headers", {}).get("Authorization", "-"))
