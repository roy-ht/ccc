#!/usr/bin/env python3
"""MCP のある plugin が、使わない会話でも毎回何を読み込ませるかを確かめる（Epic #269）。

偽の API と偽の MCP サーバー（どちらも 127.0.0.1 だけ）で claude -p を動かす。名前・中身はすべて架空。
- plugin acme-mcp（--plugin-dir）の .mcp.json が偽の MCP（http）を指す。道具は 5 つ、説明は長め、サーバーの instructions あり
- ENABLE_TOOL_SEARCH を true / false にして、最初の要求の中で
  道具の定義（tools）・道具の名前の一覧・サーバーの instructions がどこに・どれだけ入るかを出す

使い方: mcp_trial.py <claude の実行ファイル>
"""
import importlib.util
import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("trial", HERE / "trial.py")
t = importlib.util.module_from_spec(spec)
spec.loader.exec_module(t)

MCP_PORT = 18452
INSTR = "ACME-INSTRUCTIONS 架空のサーバーの使い方の説明。" + "説明" * 100
TOOLS = [
    {"name": f"acme_tool_{i}", "description": f"ACME-TOOL-DESC-{i} 架空の道具の説明。" + "長い説明" * 60,
     "inputSchema": {"type": "object", "properties": {"q": {"type": "string", "description": "ACME-PARAM 問い"}},
                     "required": ["q"]}}
    for i in range(5)
]


class M(BaseHTTPRequestHandler):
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

    def do_GET(self):
        self._send(405)

    def do_DELETE(self):
        self._send(200)

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        msg = json.loads(self.rfile.read(n) or b"{}")
        if "id" not in msg:
            return self._send(202)
        m = msg.get("method")
        if m == "initialize":
            r = {"protocolVersion": msg.get("params", {}).get("protocolVersion", "2025-06-18"),
                 "capabilities": {"tools": {}}, "serverInfo": {"name": "acme", "version": "0.1.0"},
                 "instructions": INSTR}
        elif m == "tools/list":
            r = {"tools": TOOLS}
        elif m == "tools/call":
            r = {"content": [{"type": "text", "text": "ok"}]}
        else:
            r = {}
        self._send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": r})


def run(bin_, name, tool_search):
    t.setup({})
    p = t.T / "plugin" / "acme-mcp"
    t.wjson(p / ".claude-plugin" / "plugin.json", {"name": "acme-mcp", "version": "0.1.0"})
    t.wjson(p / ".mcp.json", {"mcpServers": {"acme": {"type": "http", "url": f"http://127.0.0.1:{MCP_PORT}/mcp"}}})
    t.SEEN.clear()
    t.CASE.update(name=name, call=None)
    env = {
        "HOME": str(t.T / "home"), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8",
        "CLAUDE_CONFIG_DIR": str(t.T / "home" / ".claude"), "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{t.PORT}",
        "ANTHROPIC_API_KEY": "dummy", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
        "DISABLE_TELEMETRY": "1", "DISABLE_ERROR_REPORTING": "1", "ENABLE_TOOL_SEARCH": tool_search,
        "TMPDIR": str(t.T / "work"),
    }
    cmd = [bin_, "-p", "hello", "--output-format", "stream-json", "--verbose", "--plugin-dir", str(p)]
    try:
        subprocess.run(cmd, cwd=t.T / "work", env=env, capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        pass
    keep = t.ROOT / "tmp" / "skill-trial-logs"
    keep.mkdir(parents=True, exist_ok=True)
    (keep / f"{name}.json").write_text(json.dumps(t.SEEN[:2], ensure_ascii=False, indent=1))
    print(f"\n===== {name} ENABLE_TOOL_SEARCH={tool_search}")
    if not t.SEEN:
        print("要求が届いていない")
        return
    r = t.SEEN[0]
    tools = r.get("tools", [])
    acme = [x for x in tools if "acme" in x.get("name", "")]
    print("  tools の数:", len(tools), " acme の定義:", [x["name"] for x in acme],
          " 大きさ:", len(json.dumps(acme, ensure_ascii=False).encode()), "バイト")
    defer = [x.get("name") for x in tools if x.get("defer_loading")]
    print("  defer_loading の道具:", defer[:10], "…" if len(defer) > 10 else "")
    sysj = json.dumps(r.get("system"), ensure_ascii=False)
    msgs = json.dumps(r.get("messages"), ensure_ascii=False)
    for mark in ["ACME-INSTRUCTIONS", "ACME-TOOL-DESC-0", "mcp__plugin_acme-mcp_acme__acme_tool_0"]:
        where = [w for w, s in (("system", sysj), ("messages", msgs), ("tools", json.dumps(tools, ensure_ascii=False)))
                 if mark in s]
        print(f"  {mark}: {where or 'なし'}")
    # 名前の一覧・instructions の入った塊の大きさ
    for b in [x for x in (r.get("system") or []) if isinstance(x, dict)] + [
            y for mm in r.get("messages", []) for y in (mm["content"] if isinstance(mm["content"], list) else [])]:
        txt = b.get("text", "") if isinstance(b, dict) else ""
        for key in ["ACME-INSTRUCTIONS", "mcp__plugin_acme-mcp_acme__acme_tool_0"]:
            i = txt.find(key)
            if i >= 0:
                print(f"  [{key} のまわり] …{txt[max(0, i - 200):i + 120]!r}")


def main():
    bin_ = sys.argv[1]
    api = t.ThreadingHTTPServer(("127.0.0.1", t.PORT), t.H)
    mcp = ThreadingHTTPServer(("127.0.0.1", MCP_PORT), M)
    for s in (api, mcp):
        threading.Thread(target=s.serve_forever, daemon=True).start()
    run(bin_, "m1-toolsearch-on", "true")
    run(bin_, "m2-toolsearch-off", "false")
    api.shutdown()
    mcp.shutdown()


if __name__ == "__main__":
    main()
