#!/usr/bin/env python3
"""CLAUDE.md・rules/・--append-system-prompt が、どの要求（本筋・サブエージェント）のどこに入るかを確かめる（Epic #269）。

偽の API（127.0.0.1 だけ）で claude -p を 1 回動かす。本筋の最初の要求には Agent の道具で
サブエージェントを 1 つ起こす返事をし、サブエージェントの要求も記録する。名前・中身はすべて架空。
出力: <repo>/tmp/skill-trial-logs/memory.json（届いた要求の全文）と、目印ごとの有無

使い方: memory_trial.py <claude の実行ファイル>
"""
import importlib.util
import json
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("trial", HERE / "trial.py")
t = importlib.util.module_from_spec(spec)
spec.loader.exec_module(t)

ALL = []
STATE = {"spawned": False}
MARKS = ["CLAUDEMD-MARK", "RULE-ALWAYS-MARK", "RULE-PATHS-MARK", "APPEND-MARK"]


class H(t.H):
    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n) or b"{}"
        req = json.loads(raw)
        if self.path.startswith("/v1/messages") and "count_tokens" not in self.path and len(ALL) < 40:
            ALL.append(req)
        # 親の do_POST は本文を読み直すので、読んだものを渡し直す
        import io
        self.rfile = io.BytesIO(raw)
        tools = [x.get("name") for x in req.get("tools", [])]
        msgs = req.get("messages", [])
        last = msgs[-1].get("content") if msgs else ""
        is_result = isinstance(last, list) and any(b.get("type") == "tool_result" for b in last)
        first_text = json.dumps(msgs, ensure_ascii=False)
        agent_tool = "Agent" if "Agent" in tools else ("Task" if "Task" in tools else None)
        # 起こすのは 1 回だけ（サブエージェントの要求・道具の結果の後・2 回目以降は ok を返す）
        if agent_tool and "SUBAGENT-PROMPT" not in first_text and not is_result and not STATE["spawned"]:
            STATE["spawned"] = True
            return self._reply([{"type": "tool_use", "id": f"toolu_{int(time.time()*1000)}", "name": agent_tool,
                                 "input": {"description": "trial", "prompt": "SUBAGENT-PROMPT 何もせず ok と返す",
                                           "subagent_type": "general-purpose"}}], "tool_use", req)
        return self._reply([{"type": "text", "text": "ok"}], "end_turn", req)

    def _reply(self, blocks, stop, req):
        mid = f"msg_{int(time.time()*1000)}"
        usage = {"input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
        if not req.get("stream"):
            return self._json(200, {"id": mid, "type": "message", "role": "assistant", "model": req.get("model"),
                                    "content": blocks, "stop_reason": stop, "stop_sequence": None, "usage": usage})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        sse = t.sse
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
                    "type": "input_json_delta", "partial_json": json.dumps(b["input"], ensure_ascii=False)}}))
            out.append(sse("content_block_stop", {"type": "content_block_stop", "index": i}))
        out.append(sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None},
                                         "usage": {"output_tokens": 5}}))
        out.append(sse("message_stop", {"type": "message_stop"}))
        self.wfile.write(b"".join(out))
        self.wfile.flush()
        self.close_connection = True


def where(req, mark):
    s = json.dumps(req.get("system"), ensure_ascii=False)
    if mark in s:
        return "system"
    if mark in json.dumps(req.get("messages"), ensure_ascii=False):
        return "messages"
    return "-"


def main():
    bin_ = sys.argv[1]
    t.setup({})
    cfg = t.T / "home" / ".claude"
    (cfg / "CLAUDE.md").write_text("# CLAUDEMD-MARK 架空の決まり\n")
    (cfg / "rules").mkdir(exist_ok=True)
    (cfg / "rules" / "always.md").write_text("RULE-ALWAYS-MARK いつも読む rule\n")
    (cfg / "rules" / "paths.md").write_text("---\npaths:\n  - \"**/*.rs\"\n---\nRULE-PATHS-MARK .rs のときだけ読む rule\n")
    srv = t.ThreadingHTTPServer(("127.0.0.1", t.PORT), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    env = {
        "HOME": str(t.T / "home"), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8",
        "CLAUDE_CONFIG_DIR": str(cfg), "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{t.PORT}",
        "ANTHROPIC_API_KEY": "dummy", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
        "DISABLE_TELEMETRY": "1", "DISABLE_ERROR_REPORTING": "1", "ENABLE_TOOL_SEARCH": "false",
        "TMPDIR": str(t.T / "work"),
    }
    cmd = [bin_, "-p", "hello", "--output-format", "stream-json", "--verbose",
           "--append-system-prompt", "APPEND-MARK 架空の役割の説明"]
    try:
        subprocess.run(cmd, cwd=t.T / "work", env=env, capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        pass
    srv.shutdown()
    keep = t.ROOT / "tmp" / "skill-trial-logs"
    keep.mkdir(parents=True, exist_ok=True)
    (keep / "memory.json").write_text(json.dumps(ALL[:8], ensure_ascii=False, indent=1))
    for i, r in enumerate(ALL):
        msgs = r.get("messages") or []
        kind = "sub" if msgs and "SUBAGENT-PROMPT" in json.dumps(msgs[0], ensure_ascii=False) else "main"
        tools = [x.get("name") for x in r.get("tools", [])]
        if not tools:
            continue  # 題名づけなどの小さな要求は除く
        print(f"#{i} {kind:4s} tools={len(tools)} " + " ".join(f"{m}={where(r, m)}" for m in MARKS)
              + f" skill-listing={'あり' if 'alpha-on' in json.dumps(r, ensure_ascii=False) else 'なし'}")


if __name__ == "__main__":
    main()
