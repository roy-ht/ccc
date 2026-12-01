#!/usr/bin/env python3
"""対話の claude（TUI）を pty で動かし、/reload-plugins で plugin・MCP のサーバーの追加が効くかを見る。

流れ（束は <TRIAL_DIR>/reload。setup_trial.py で acme-bridge だけを置いておく）
  1. `--plugin-dir <束>` で起動し、ping を呼ばせる（偽の API が CALL: に合う道具を全部呼ぶ）
  2. 束に acme-tools を足し、acme-bridge の .mcp.json にサーバー acme-bridge-extra を足す
     （mode=skip なら足さない・mode=nocmd なら足すが /reload-plugins を打たない）
     （mode=nomcp なら MCP を持たない plugin acme-tools だけを足す。mode=single なら起動で
       `--plugin-dir <束>/acme-bridge`（plugin 1 つ）を渡し、.mcp.json のサーバーの追加だけを行い --force で読み直す）
  3. /reload-plugins を打つ（mode=force なら /reload-plugins --force。MCP が変わるときは --force が要る）
  4. もう一度 ping を全部呼ばせる
画面の文字は logs/reload_screen.txt、偽の API・MCP・hooks の記録は logs/ の api.jsonl・mcp.jsonl・hooks.log。

使い方: reload_tui.py [add|force|nomcp|single|nocmd|skip]（既定 add）
"""
import json
import os
import pty
import re
import select
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
T = Path(os.environ.get("TRIAL_DIR", HERE.parents[1] / "tmp" / "plugin-trial"))
B = T / "reload"
SCREEN = T / "logs" / "reload_screen.txt"
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[=>()][0-9A-Za-z]?")
MODE = sys.argv[1] if len(sys.argv) > 1 else "add"

sys.path.insert(0, str(HERE))
from setup_trial import gw_server, make_shadow, wjson  # noqa: E402

pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    pdir = B / "acme-bridge" if MODE == "single" else B
    os.execvp("sh", ["sh", str(HERE / "claude_env.sh"), "--plugin-dir", str(pdir), "--permission-mode", "default",
                     "--debug-file", str(T / "logs" / "reload.debug")])

buf = []


def pump(sec):
    end = time.time() + sec
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.2)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                return
            buf.append(data.decode("utf-8", "replace"))
            # 端末の問い合わせ（位置など）には答えない。画面の大きさは pty の既定
            if b"\x1b[6n" in data:
                os.write(fd, b"\x1b[1;1R")


def mark(label):
    buf.append(f"\n\n===== {label} =====\n")
    with open(T / "logs" / "api.jsonl", "a") as f:
        f.write(json.dumps({"mark": label}) + "\n")


def typ(s, enter=True):
    for ch in s:
        os.write(fd, ch.encode())
        time.sleep(0.03)
    pump(0.8)
    if enter:
        os.write(fd, b"\r")


pump(10)
mark("first-call")
typ("CALL:^mcp__.*__ping$")
pump(10)
if MODE != "skip":
    if MODE != "single":
        make_shadow(T / "origin" / "acme-market" / "acme-tools" / "2.0.0", B / "acme-tools", "filelink",
                    "acme-tools", ["acme-tools-db"])
    if MODE == "nomcp":
        (B / "acme-tools" / ".mcp.json").unlink()
    else:
        wjson(B / "acme-bridge" / ".mcp.json", {"mcpServers": {
            s: gw_server("acme-bridge", s) for s in ["acme-bridge-wiki", "acme-bridge-extra"]}})
mark("added")
if MODE != "nocmd":
    typ("/reload-plugins --force" if MODE in ("force", "single") else "/reload-plugins")
    pump(10)
mark("after-reload-call")
typ("CALL:^mcp__.*__ping$")
pump(12)
mark("exit")
os.write(fd, b"\x03")
pump(1)
os.write(fd, b"\x03")
pump(2)
try:
    os.kill(pid, 9)
except ProcessLookupError:
    pass
SCREEN.write_text(ANSI.sub("", "".join(buf)))
print(SCREEN)
