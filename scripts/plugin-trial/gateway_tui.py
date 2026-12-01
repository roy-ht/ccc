#!/usr/bin/env python3
"""対話の claude（TUI）を gateway 経由でつなぎ、gateway の list_changed（道具の一覧の変化の知らせ）が効くかを見る（Epic #162）。

前に setup_trial.py を動かし、偽の API（18431）と偽の MCP（18432）を立てておく（gateway_trial.py と同じ）。
流れ
  1. 束（acme-bridge の写しと ccc2-trial）を渡して起動し、ping を全部呼ばせる
  2. アカウントの選びから acme-bridge を外し、`ccc2 gateway reload`（gateway が acme-bridge-wiki を外し、list_changed を送る）
  3. もう一度 ping を全部呼ばせる（claude が一覧を取り直していれば acme-bridge の ping は道具に無い）
  4. 選びを戻して reload（gateway がつなぎ直して list_changed）→ もう一度呼ばせる
  5. gateway を止めて起動し直す（同じポートと鍵。セッションは消える）→ もう一度呼ばせる（claude がつなぎ直すか）
偽の API が受けた道具の一覧は logs/api.jsonl（mark の間）。画面は logs/gateway_tui_screen.txt。

使い方: gateway_tui.py [ccc2 の実行ファイル]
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
sys.path.insert(0, str(HERE))
import gateway_trial as g  # noqa: E402

T = g.T
SCREEN = T / "logs" / "gateway_tui_screen.txt"
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[=>()][0-9A-Za-z]?")
SEL = g.H / "accounts" / "trial" / "profile" / "plugins.json"

g.prepare()
print(g.ccc2("start"))
state = json.loads((g.H / "accounts" / "trial" / "gw" / "state.json").read_text())
args = g.ccc2("args").split()
(T / "logs" / "api.jsonl").unlink(missing_ok=True)

pid, fd = pty.fork()
if pid == 0:
    os.environ.update(TERM="xterm-256color", MCP_PORT=str(state["port"]), GW_KEY=state["key"], AGENT="main")
    os.execvp("sh", ["sh", str(HERE / "claude_env.sh"), *args, "--permission-mode", "default",
                     "--debug-file", str(T / "logs" / "gateway_tui.debug")])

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
            if b"\x1b[6n" in data:
                os.write(fd, b"\x1b[1;1R")


def mark(label):
    buf.append(f"\n\n===== {label} =====\n")
    with open(T / "logs" / "api.jsonl", "a") as f:
        f.write(json.dumps({"mark": label}) + "\n")


def typ(s):
    for ch in s:
        os.write(fd, ch.encode())
        time.sleep(0.03)
    pump(0.8)
    os.write(fd, b"\r")


def call_all(label):
    mark(label)
    typ("CALL:^mcp__.*__ping$")
    pump(12)


pump(10)
call_all("1-first")
saved = SEL.read_text()
g.wjson(SEL, {"plugins": []})
print("reload:", g.ccc2("reload", check=False) or "ok")
pump(4)
call_all("2-after-remove")
SEL.write_text(saved)
print("reload:", g.ccc2("reload", check=False) or "ok")
pump(4)
call_all("3-after-restore")
g.ccc2("stop", check=False)
time.sleep(1)
print("restart:", g.ccc2("start"))
pump(3)
call_all("4-after-gateway-restart")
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
g.ccc2("stop", check=False)

# 段ごとに、偽の API が受けた最後の道具の一覧（mcp__ だけ）と呼んだ結果を出す
label, last = None, {}
for line in (T / "logs" / "api.jsonl").read_text().splitlines():
    r = json.loads(line)
    if "mark" in r:
        label = r["mark"]
    elif r.get("tools") is not None and label:
        last[label] = sorted(t for t in r["tools"] if t.startswith("mcp__"))
for k, v in last.items():
    print(k, v)
# 段ごとに、偽の MCP に届いた tools/call（gateway が中継したもの）の数
calls, label = {}, None
marks = [json.loads(x) for x in (T / "logs" / "api.jsonl").read_text().splitlines()]
for line in (T / "logs" / "mcp.jsonl").read_text().splitlines():
    r = json.loads(line)
    if r.get("rpc") == "tools/call":
        calls[r["t"]] = calls.get(r["t"], 0) + 1
print("偽の MCP の tools/call（時刻ごと）:", calls)
screen = SCREEN.read_text()
print("画面の 4-after-gateway-restart:", screen[screen.find("4-after-gateway-restart"):][:600])
print(SCREEN)
