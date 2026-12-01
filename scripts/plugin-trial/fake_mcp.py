#!/usr/bin/env python3
"""127.0.0.1 で動く偽の MCP サーバー（Streamable HTTP、TLS なし、標準ライブラリだけ）。

- どのパスでも受ける。道具は `ping` 1 つ（結果に受け取ったパスと見出しを返す）。
- 受け取った要求ごとに、パス・見出し（Authorization・X-Ccc2-Agent など）・JSON-RPC の method を
  <ログのディレクトリ>/mcp.jsonl に書く（${ENV} の展開を確かめるため）。

使い方: fake_mcp.py <port> <ログのディレクトリ>
"""
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG_DIR = sys.argv[2]
KEEP = ("authorization", "x-ccc2-agent", "mcp-session-id", "mcp-protocol-version", "user-agent", "accept")


def log(rec):
    rec["t"] = time.strftime("%H:%M:%S")
    with open(f"{LOG_DIR}/mcp.jsonl", "a") as f:
        f.write(json.dumps(rec, ensure_ascii=False) + "\n")


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _send(self, code, obj=None):
        body = json.dumps(obj).encode() if obj is not None else b""
        self.send_response(code)
        if obj is not None:
            self.send_header("Content-Type", "application/json")
        self.send_header("Mcp-Session-Id", "fake-session")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _hdrs(self):
        return {k: v for k, v in self.headers.items() if k.lower() in KEEP or k.lower().startswith("x-")}

    def do_GET(self):
        log({"http": "GET", "path": self.path, "headers": self._hdrs()})
        self._send(405, {"error": "no SSE stream"})

    def do_DELETE(self):
        log({"http": "DELETE", "path": self.path})
        self._send(200, {})

    def handle_one(self, msg):
        method, mid = msg.get("method"), msg.get("id")
        log({"http": "POST", "path": self.path, "rpc": method, "headers": self._hdrs()})
        if mid is None:
            return None  # notification
        if method == "initialize":
            pv = (msg.get("params") or {}).get("protocolVersion", "2025-06-18")
            res = {"protocolVersion": pv, "capabilities": {"tools": {"listChanged": True}},
                   "serverInfo": {"name": "fake-mcp", "version": "0.0.1"}}
        elif method == "tools/list":
            res = {"tools": [{"name": "ping", "description": "疎通の確認（偽）",
                              "inputSchema": {"type": "object", "properties": {"msg": {"type": "string"}}}}]}
        elif method == "tools/call":
            text = json.dumps({"pong": True, "path": self.path, "headers": self._hdrs()}, ensure_ascii=False)
            res = {"content": [{"type": "text", "text": text}]}
        elif method == "ping":
            res = {}
        elif method in ("resources/list", "prompts/list", "resources/templates/list"):
            res = {method.split("/")[0].replace("templates", "resourceTemplates"): []}
        else:
            return {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "not found"}}
        return {"jsonrpc": "2.0", "id": mid, "result": res}

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n) or b"{}")
        if isinstance(body, list):
            out = [r for r in (self.handle_one(m) for m in body) if r]
            return self._send(200, out) if out else self._send(202)
        r = self.handle_one(body)
        return self._send(200, r) if r else self._send(202)


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
