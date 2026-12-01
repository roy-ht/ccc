#!/usr/bin/env python3
"""127.0.0.1 で動く偽の Anthropic Messages API（標準ライブラリだけ）。

- /v1/messages に stream（SSE）でも非 stream でも答える。
- 道具の結果（tool_result）が最後に来ていれば、文で end_turn する。
- そうでなければ、利用者の最後の文の `CALL:<正規表現>` に合う道具を全部呼ぶ tool_use を返す
  （無ければ `^mcp__.*__ping$`）。合う道具が無ければ文で end_turn する。
- 受け取った要求の要点（道具の名前の一覧・SessionStart の印の有無）を <ログのディレクトリ>/api.jsonl に書く。

使い方: fake_api.py <port> <ログのディレクトリ>
"""
import json
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG_DIR = sys.argv[2]
DEFAULT_CALL = r"^mcp__.*__ping$"


def log(rec):
    rec["t"] = time.strftime("%H:%M:%S")
    with open(f"{LOG_DIR}/api.jsonl", "a") as f:
        f.write(json.dumps(rec, ensure_ascii=False) + "\n")


def text_of(content):
    if isinstance(content, str):
        return content
    out = []
    for b in content or []:
        if b.get("type") == "text":
            out.append(b.get("text", ""))
        elif b.get("type") == "tool_result":
            out.append("[tool_result] " + json.dumps(b.get("content"), ensure_ascii=False))
    return "\n".join(out)


def decide(req):
    """返す中身（content の塊の列）と stop_reason を決める。"""
    msgs = req.get("messages", [])
    tools = [t.get("name") for t in req.get("tools", []) if t.get("name")]
    last = msgs[-1] if msgs else {}
    content = last.get("content")
    if isinstance(content, list) and any(b.get("type") == "tool_result" for b in content):
        return [{"type": "text", "text": "done: " + text_of(content)[:300]}], "end_turn"
    prompt = text_of(content)
    m = re.search(r"CALL:(\S+)", prompt)
    pat = re.compile(m.group(1) if m else DEFAULT_CALL)
    hits = [n for n in tools if pat.search(n)] if tools else []
    if not hits:
        return [{"type": "text", "text": "no tool matched. tools=" + ",".join(tools)}], "end_turn"
    return [
        {"type": "tool_use", "id": f"toolu_{i:02d}{int(time.time()*1000)%100000}", "name": n, "input": {"msg": "hi"}}
        for i, n in enumerate(hits)
    ], "tool_use"


def sse(event, data):
    return f"event: {event}\ndata: {json.dumps(data)}\n\n".encode()


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        log({"http": "GET", "path": self.path})
        if self.path.startswith("/v1/models"):
            return self._json(200, {"data": [], "has_more": False})
        self._json(404, {"type": "error", "error": {"type": "not_found_error", "message": "fake"}})

    def do_HEAD(self):
        self.send_response(200)
        self.end_headers()

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        req = json.loads(self.rfile.read(n) or b"{}")
        if "count_tokens" in self.path:
            return self._json(200, {"input_tokens": 10})
        if not self.path.startswith("/v1/messages"):
            log({"http": "POST", "path": self.path})
            return self._json(404, {"type": "error", "error": {"type": "not_found_error", "message": "fake"}})
        blocks, stop = decide(req)
        whole = json.dumps(req, ensure_ascii=False)
        log({
            "path": self.path,
            "stream": bool(req.get("stream")),
            "tools": [t.get("name") for t in req.get("tools", [])],
            "last": text_of((req.get("messages") or [{}])[-1].get("content"))[:200],
            "sessionstart_mark": re.findall(r"SESSIONSTART-MARK \S+", whole),
            "reply": [b.get("name") or b.get("text", "")[:80] for b in blocks],
        })
        mid = f"msg_{int(time.time()*1000)}"
        model = req.get("model", "claude-fake")
        usage = {"input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
        if not req.get("stream"):
            return self._json(200, {"id": mid, "type": "message", "role": "assistant", "model": model,
                                    "content": blocks, "stop_reason": stop, "stop_sequence": None, "usage": usage})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()
        out = [sse("message_start", {"type": "message_start", "message": {
            "id": mid, "type": "message", "role": "assistant", "model": model, "content": [],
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


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
