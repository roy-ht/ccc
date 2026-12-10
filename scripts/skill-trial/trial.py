#!/usr/bin/env python3
"""Claude Code が skill の一覧（説明）をどう API に送るかを、偽の API（127.0.0.1 だけ）で確かめる（Epic #269）。

作るもの（<repo>/tmp/skill-trial。名前はすべて架空）
- home/.claude/            CLAUDE_CONFIG_DIR。skills/ に架空の skill を 4 つ、settings.json に skillOverrides
- plugin/acme-tools/       --plugin-dir で渡す架空の plugin（skill を 2 つ）
- work/                    作業ディレクトリ
- logs/<名前>.json         偽の API に届いた要求（全文）

使い方: trial.py <claude の実行ファイル>
  ケースごとに claude -p を 1 回ずつ動かし、要求の中の skill の一覧の部分と、Skill の道具の結果を出す。
"""
import json
import re
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
T = ROOT / "tmp" / "skill-trial"
PORT = 18451
CASE = {"name": "", "call": None}
SEEN = []

SKILLS = {
    "alpha-on": "ALPHA-DESC 架空の skill。いつも一覧に出るはずのもの。" + "あ" * 60,
    "beta-nameonly": "BETA-DESC 架空の skill。name-only で説明を外すもの。" + "い" * 60,
    "gamma-useronly": "GAMMA-DESC 架空の skill。user-invocable-only でモデルから隠すもの。" + "う" * 60,
    "delta-off": "DELTA-DESC 架空の skill。off で消すもの。" + "え" * 60,
}
PLUGIN_SKILLS = {
    "pone": "PONE-DESC 架空の plugin の skill。いつも出るもの。",
    "ptwo": "PTWO-DESC 架空の plugin の skill。name-only を plugin:skill の名前で指定するもの。",
}


def wjson(p: Path, obj):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n")


def skill(dir_: Path, name: str, desc: str, extra: str = ""):
    d = dir_ / name
    d.mkdir(parents=True, exist_ok=True)
    (d / "SKILL.md").write_text(f"---\nname: {name}\ndescription: {desc}\n{extra}---\n\nBODY-OF-{name}: 手順の本文。\n")
    (d / "scripts").mkdir(exist_ok=True)
    (d / "scripts" / "helper.sh").write_text("#!/bin/sh\necho helper\n")


def setup(overrides: dict):
    if T.exists():
        shutil.rmtree(T)
    cfg = T / "home" / ".claude"
    for n, d in SKILLS.items():
        skill(cfg / "skills", n, d)
    skill(cfg / "skills", "epsilon-dmi", "EPSILON-DESC frontmatter で disable-model-invocation を付けたもの。",
          "disable-model-invocation: true\n")
    wjson(cfg / "settings.json", {"skillOverrides": overrides})
    wjson(cfg / ".claude.json", {
        "hasCompletedOnboarding": True, "theme": "dark", "numStartups": 5,
        "customApiKeyResponses": {"approved": ["dummy"], "rejected": []},
        "projects": {str(T / "work"): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}},
    })
    p = T / "plugin" / "acme-tools"
    wjson(p / ".claude-plugin" / "plugin.json", {"name": "acme-tools", "version": "0.1.0"})
    for n, d in PLUGIN_SKILLS.items():
        skill(p / "skills", n, d)
    (T / "work").mkdir(parents=True)
    (T / "logs").mkdir(parents=True)


def sse(event, data):
    return f"event: {event}\ndata: {json.dumps(data, ensure_ascii=False)}\n\n".encode()


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _json(self, code, obj):
        b = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def do_HEAD(self):
        self.send_response(200)
        self.end_headers()

    def do_GET(self):
        self._json(404, {"type": "error", "error": {"type": "not_found_error", "message": "fake"}})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        req = json.loads(self.rfile.read(n) or b"{}")
        if "count_tokens" in self.path:
            return self._json(200, {"input_tokens": 10})
        if not self.path.startswith("/v1/messages"):
            return self._json(404, {"type": "error", "error": {"type": "not_found_error", "message": "fake"}})
        tools = [t.get("name") for t in req.get("tools", [])]
        # 本筋の会話（Skill の道具を持つもの）だけを記録する
        if "Skill" in tools:
            SEEN.append(req)
        msgs = req.get("messages", [])
        last = msgs[-1].get("content") if msgs else ""
        is_result = isinstance(last, list) and any(b.get("type") == "tool_result" for b in last)
        if CASE["call"] and "Skill" in tools and not is_result:
            blocks = [{"type": "tool_use", "id": f"toolu_{int(time.time()*1000)}", "name": "Skill",
                       "input": {"skill": CASE["call"]}}]
            stop = "tool_use"
        else:
            blocks, stop = [{"type": "text", "text": "ok"}], "end_turn"
        mid = f"msg_{int(time.time()*1000)}"
        usage = {"input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
        if not req.get("stream"):
            return self._json(200, {"id": mid, "type": "message", "role": "assistant", "model": req.get("model"),
                                    "content": blocks, "stop_reason": stop, "stop_sequence": None, "usage": usage})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        out = [sse("message_start", {"type": "message_start", "message": {
            "id": mid, "type": "message", "role": "assistant", "model": req.get("model"), "content": [],
            "stop_reason": None, "stop_sequence": None, "usage": usage}})]
        for i, b in enumerate(blocks):
            if b["type"] == "text":
                out.append(sse("content_block_start", {"type": "content_block_start", "index": i,
                                                       "content_block": {"type": "text", "text": ""}}))
                out.append(sse("content_block_delta", {"type": "content_block_delta", "index": i,
                                                       "delta": {"type": "text_delta", "text": b["text"]}}))
            else:
                out.append(sse("content_block_start", {"type": "content_block_start", "index": i, "content_block": {
                    "type": "tool_use", "id": b["id"], "name": b["name"], "input": {}}}))
                out.append(sse("content_block_delta", {"type": "content_block_delta", "index": i, "delta": {
                    "type": "input_json_delta", "partial_json": json.dumps(b["input"])}}))
            out.append(sse("content_block_stop", {"type": "content_block_stop", "index": i}))
        out.append(sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None},
                                         "usage": {"output_tokens": 5}}))
        out.append(sse("message_stop", {"type": "message_stop"}))
        self.wfile.write(b"".join(out))
        self.wfile.flush()
        self.close_connection = True


def run(bin_: str, name: str, overrides: dict, call=None, prompt="hello"):
    setup(overrides)
    SEEN.clear()
    CASE.update(name=name, call=call)
    env = {
        "HOME": str(T / "home"), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8",
        "CLAUDE_CONFIG_DIR": str(T / "home" / ".claude"),
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{PORT}", "ANTHROPIC_API_KEY": "dummy",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1", "DISABLE_TELEMETRY": "1",
        "DISABLE_ERROR_REPORTING": "1", "ENABLE_TOOL_SEARCH": "false", "TMPDIR": str(T / "work"),
    }
    cmd = [bin_, "-p", prompt, "--output-format", "stream-json", "--verbose",
           "--plugin-dir", str(T / "plugin" / "acme-tools")]
    try:
        p = subprocess.run(cmd, cwd=T / "work", env=env, capture_output=True, text=True, timeout=90)
        out = p.stdout
    except subprocess.TimeoutExpired as e:
        out = (e.stdout or b"").decode() if isinstance(e.stdout, bytes) else (e.stdout or "")
    (T / "logs").mkdir(parents=True, exist_ok=True)
    (T / "logs" / f"{name}.json").write_text(json.dumps(SEEN, ensure_ascii=False, indent=1))
    keep = ROOT / "tmp" / "skill-trial-logs"
    keep.mkdir(parents=True, exist_ok=True)
    (keep / f"{name}.json").write_text(json.dumps(SEEN, ensure_ascii=False, indent=1))
    (keep / f"{name}.stream.jsonl").write_text(out)
    print(f"\n===== {name}  overrides={overrides} call={call}")
    if not SEEN:
        print("要求が届いていない。stdout:", out[:800])
        return
    first = json.dumps(SEEN[0], ensure_ascii=False)
    for tag in ["ALPHA-DESC", "BETA-DESC", "GAMMA-DESC", "DELTA-DESC", "EPSILON-DESC", "PONE-DESC", "PTWO-DESC"]:
        print(f"  {tag:13s} {'あり' if tag in first else 'なし'}")
    for nm in list(SKILLS) + ["epsilon-dmi", "acme-tools:pone", "acme-tools:ptwo"]:
        print(f"  名前 {nm:22s} {'あり' if re.search(re.escape(nm) + r'(?![-\w])', first) else 'なし'}")
    for line in out.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("type") == "system" and m.get("subtype") == "init":
            print("  init skills:", m.get("skills"))
            print("  init slash :", [s for s in m.get("slash_commands") or [] if "-" in s or ":" in s][:30])
        if m.get("type") == "user":
            for b in (m.get("message") or {}).get("content") or []:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    print("  Skill の結果:", json.dumps(b.get("content"), ensure_ascii=False)[:300])


def main():
    bin_ = sys.argv[1]
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    run(bin_, "c0-none", {})
    ov = {"beta-nameonly": "name-only", "gamma-useronly": "user-invocable-only", "delta-off": "off",
          "acme-tools:ptwo": "name-only"}
    run(bin_, "c1-overrides", ov)
    run(bin_, "c2-call-nameonly", ov, call="beta-nameonly")
    run(bin_, "c3-call-useronly", ov, call="gamma-useronly")
    run(bin_, "c4-call-off", ov, call="delta-off")
    run(bin_, "c5-call-dmi", ov, call="epsilon-dmi")
    run(bin_, "c6-slash-useronly", ov, prompt="/gamma-useronly")
    srv.shutdown()


if __name__ == "__main__":
    main()
