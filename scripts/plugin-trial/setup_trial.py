#!/usr/bin/env python3
"""試しの材料を <TRIAL_DIR>（既定: <repo>/tmp/plugin-trial）に作り直す。

作るもの（名前は架空）
- home/                 試し用のホーム（CLAUDE_CONFIG_DIR=home/.claude）。信頼・API キーの確認を済ませた設定
- work/                 claude を動かす作業ディレクトリ（空）
- origin/acme-market/<plugin>/<版>/   元の plugin（.mcp.json は 127.0.0.1 の /ORIGIN/... を指す。読まれたら分かる）
- bundle-dirlink/       写し: 版のディレクトリは本物、中の子（.claude-plugin・hooks・skills）はディレクトリごとのリンク
- bundle-filelink/      写し: ディレクトリは本物、ファイルを 1 つずつリンク
- bundle-rootlink/      写し: 版のディレクトリそのものが元へのリンク（.mcp.json も元のまま）
- flat/                 plugin を並べた親（acme-bridge・acme-tools・acme-noman（plugin.json 無し））
写しの .mcp.json は ${CCC2_GW_PORT}・${CCC2_GW_KEY}・${CCC2_AGENT} を使い、gateway（偽の MCP）を指す。

使い方: [MCP_PORT=18432] setup_trial.py
"""
import json
import os
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
T = Path(os.environ.get("TRIAL_DIR", ROOT / "tmp" / "plugin-trial"))
MCP_PORT = int(os.environ.get("MCP_PORT", "18432"))

HOOK_SH = """#!/bin/sh
# 使い方: log_hook.sh <イベント> <plugin>。呼ばれたことと CLAUDE_PLUGIN_ROOT を hooks.log に書く
input=$(cat)
d="${TRIAL_LOG_DIR:-/nonexistent}"
printf '%s\\t%s\\t%s\\tROOT=%s\\tDATA=%s\\tSCRIPT=%s\\tIN=%s\\n' "$(date +%H:%M:%S)" "$1" "$2" \\
  "${CLAUDE_PLUGIN_ROOT:-}" "${CLAUDE_PLUGIN_DATA:-}" "$0" "$(printf %s "$input" | tr '\\n' ' ' | cut -c1-200)" >> "$d/hooks.log"
[ "$1" = SessionStart ] && echo "SESSIONSTART-MARK $2"
exit 0
"""


def wjson(p: Path, obj):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n")


def hooks_json(name):
    cmd = lambda ev: f'sh "${{CLAUDE_PLUGIN_ROOT}}/hooks/log_hook.sh" {ev} {name}'
    return {"hooks": {
        "SessionStart": [{"hooks": [{"type": "command", "command": cmd("SessionStart")}]}],
        "PreToolUse": [{"matcher": f"^mcp__(plugin_)?{name}[_-].*",
                        "hooks": [{"type": "command", "command": cmd("PreToolUse")}]}],
    }}


def gw_server(plugin, server):
    return {"type": "http",
            "url": f"http://127.0.0.1:${{CCC2_GW_PORT}}/a/trial/p/{plugin}/s/{server}",
            "headers": {"Authorization": "Bearer ${CCC2_GW_KEY}", "X-Ccc2-Agent": "${CCC2_AGENT}"}}


def make_origin(base: Path, name, version, server, manifest=True):
    d = base / name / version if version else base / name
    if manifest:
        wjson(d / ".claude-plugin" / "plugin.json", {"name": name, "version": version or "0.0.0",
                                                     "description": f"{name}（試し用の架空の plugin）"})
    wjson(d / ".mcp.json", {"mcpServers": {server: {
        "type": "http", "url": f"http://127.0.0.1:{MCP_PORT}/ORIGIN/{name}/{server}"}}})
    wjson(d / "hooks" / "hooks.json", hooks_json(name))
    (d / "hooks" / "log_hook.sh").write_text(HOOK_SH)
    sk = d / "skills" / f"{name}-hello" / "SKILL.md"
    sk.parent.mkdir(parents=True, exist_ok=True)
    sk.write_text(f"---\nname: {name}-hello\ndescription: {name} の試しの skill\n---\n\n試しです。\n")
    return d


def make_shadow(src: Path, dst: Path, mode, plugin, servers):
    """mode: dirlink（子をディレクトリごとリンク）/ filelink（ファイルごと）/ rootlink（全体を 1 本のリンク）"""
    dst.parent.mkdir(parents=True, exist_ok=True)
    if mode == "rootlink":
        dst.symlink_to(src, target_is_directory=True)
        return
    dst.mkdir(parents=True)
    for child in src.iterdir():
        if child.name == ".mcp.json":
            continue
        if mode == "dirlink" or child.is_file():
            (dst / child.name).symlink_to(child)
            continue
        for p in child.rglob("*"):
            rel = p.relative_to(src)
            if p.is_dir():
                (dst / rel).mkdir(parents=True, exist_ok=True)
            else:
                (dst / rel).parent.mkdir(parents=True, exist_ok=True)
                (dst / rel).symlink_to(p)
    wjson(dst / ".mcp.json", {"mcpServers": {s: gw_server(plugin, s) for s in servers}})


def main():
    for sub in ["home", "work", "origin", "bundle-dirlink", "bundle-filelink", "bundle-rootlink", "flat",
                "multiver", "extra", "view", "reload", "logs"]:
        shutil.rmtree(T / sub, ignore_errors=True)
    (T / "logs").mkdir(parents=True)
    (T / "work").mkdir(parents=True)
    # 作業ディレクトリを独立の git にする（親のリポジトリの .claude/・CLAUDE.md を拾わないように）
    subprocess.run(["git", "init", "-q", str(T / "work")], check=True)
    cfg = T / "home" / ".claude"
    wjson(cfg / "settings.json", {
        "permissions": {"allow": ["mcp__plugin_acme-bridge_acme-bridge-wiki", "mcp__plugin_acme-bridge_acme-bridge-extra",
                                  "mcp__plugin_acme-tools_acme-tools-db", "mcp__plugin_acme-envcheck_envcheck",
                                  "mcp__plugin_acme-noman_noman-srv"]},
    })
    wjson(cfg / ".claude.json", {
        "hasCompletedOnboarding": True, "theme": "dark", "numStartups": 5,
        "customApiKeyResponses": {"approved": ["dummy"], "rejected": []},
        "projects": {str(T / "work"): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}},
    })
    om = T / "origin" / "acme-market"
    ob = make_origin(om, "acme-bridge", "1.0.0", "acme-bridge-wiki")
    ot = make_origin(om, "acme-tools", "2.0.0", "acme-tools-db")
    on = make_origin(T / "origin" / "flat-src", "acme-noman", None, "noman-srv", manifest=False)
    for mode in ["dirlink", "filelink", "rootlink"]:
        b = T / f"bundle-{mode}" / "acme-market"
        make_shadow(ob, b / "acme-bridge" / "1.0.0", mode, "acme-bridge", ["acme-bridge-wiki"])
        make_shadow(ot, b / "acme-tools" / "2.0.0", mode, "acme-tools", ["acme-tools-db"])
    f = T / "flat"
    make_shadow(ob, f / "acme-bridge", "filelink", "acme-bridge", ["acme-bridge-wiki"])
    make_shadow(ot, f / "acme-tools", "filelink", "acme-tools", ["acme-tools-db"])
    make_shadow(on, f / "acme-noman", "filelink", "acme-noman", ["noman-srv"])
    # 版が 2 つ並ぶ plugin のディレクトリ（古い写しが残っているとき）
    ob9 = make_origin(om, "acme-bridge", "0.9.0", "acme-bridge-wiki")
    mv = T / "multiver" / "acme-bridge"
    make_shadow(ob9, mv / "0.9.0", "filelink", "acme-bridge", ["acme-bridge-wiki"])
    make_shadow(ob, mv / "1.0.0", "filelink", "acme-bridge", ["acme-bridge-wiki"])
    # 決まっていない環境変数・既定値の書き方（${X:-y}）の展開
    ev = T / "extra" / "acme-envcheck"
    evo = make_origin(T / "origin" / "extra-src", "acme-envcheck", "0.0.1", "envcheck")
    make_shadow(evo, ev, "filelink", "acme-envcheck", [])
    wjson(ev / ".mcp.json", {"mcpServers": {"envcheck": {
        "type": "http", "url": "http://127.0.0.1:${CCC2_GW_PORT}/envcheck/${CCC2_AGENT}",
        "headers": {"X-Undef": "[${CCC2_UNDEFINED}]", "X-Default": "${CCC2_UNDEFINED:-fallback}",
                    "X-Root": "${CLAUDE_PLUGIN_ROOT}"}}}})
    # 並べた親の子が「版のディレクトリへのリンク」のとき（view/<plugin> -> bundle-filelink/<mk>/<plugin>/<版>）
    vw = T / "view"
    vw.mkdir()
    for n, v in [("acme-bridge", "1.0.0"), ("acme-tools", "2.0.0")]:
        (vw / n).symlink_to(T / "bundle-filelink" / "acme-market" / n / v, target_is_directory=True)
    # /reload-plugins の試しの束（初めは acme-bridge だけ。足すのは reload_tui.py が行う）
    make_shadow(ob, T / "reload" / "acme-bridge", "filelink", "acme-bridge", ["acme-bridge-wiki"])
    print(T)


if __name__ == "__main__":
    main()
