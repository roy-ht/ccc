#!/usr/bin/env python3
"""memory_trial.py の続き（Epic #269）。次の 2 つを確かめる。名前・中身はすべて架空。

1. プロジェクトの CLAUDE.md・.claude/rules/（作業ディレクトリの下）が、本筋とサブエージェントのどこに入るか
2. 会話の途中で claude の設定のディレクトリの rules/ に書き足したとき、その後に起こすサブエージェント・本筋の次の要求に入るか
   （偽の API が本筋の最初の要求を受けたときに rules/late.md を書き、それからサブエージェントを起こす返事をする）

使い方: memory_trial2.py <claude の実行ファイル>
"""
import importlib.util
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("memory_trial", HERE / "memory_trial.py")
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
t = m.t

m.MARKS[:] = ["CLAUDEMD-MARK", "APPEND-MARK", "PROJECT-CLAUDEMD-MARK", "PROJECT-RULE-MARK", "LATE-RULE-MARK"]
orig_setup = t.setup


def setup2(ov):
    orig_setup(ov)
    w = t.T / "work"
    (w / "CLAUDE.md").write_text("PROJECT-CLAUDEMD-MARK 架空のプロジェクトの決まり\n")
    (w / ".claude" / "rules").mkdir(parents=True)
    (w / ".claude" / "rules" / "p.md").write_text("PROJECT-RULE-MARK 架空のプロジェクトの rule\n")


t.setup = setup2
orig_post = m.H.do_POST


def do_post(self):
    # 本筋の最初の要求（Agent の道具を持ち、まだサブエージェントを起こしていない）を受けたら、rules/ に書き足す
    import io
    n = int(self.headers.get("Content-Length") or 0)
    raw = self.rfile.read(n) or b"{}"
    self.rfile = io.BytesIO(raw)
    tools = [x.get("name") for x in json.loads(raw).get("tools", [])]
    if not m.STATE["spawned"] and ("Agent" in tools or "Task" in tools):
        late = t.T / "home" / ".claude" / "rules" / "late.md"
        if late.parent.is_dir() and not late.exists():
            late.write_text("LATE-RULE-MARK 会話の途中で書き足した rule\n")
    return orig_post(self)


m.H.do_POST = do_post

if __name__ == "__main__":
    m.main()
