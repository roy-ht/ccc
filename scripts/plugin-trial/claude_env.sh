#!/bin/sh
# 環境を空にし、試し用のホームと偽の API・偽の gateway（MCP）を向けて claude を動かす。
# 使い方: claude_env.sh [claude の引数...]
#   CLAUDE_BIN（既定 ~/.local/share/claude/versions/2.1.333）・API_PORT・MCP_PORT・GW_KEY・AGENT で変えられる。
#   作業ディレクトリは <TRIAL_DIR>/work。
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
T=${TRIAL_DIR:-$ROOT/tmp/plugin-trial}
BIN=${CLAUDE_BIN:-$HOME/.local/share/claude/versions/2.1.333}
cd "$T/work"
exec env -i HOME="$T/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin TERM="${TERM:-xterm-256color}" LANG=en_US.UTF-8 \
  CLAUDE_CONFIG_DIR="$T/home/.claude" \
  ANTHROPIC_BASE_URL="http://127.0.0.1:${API_PORT:-18431}" ANTHROPIC_API_KEY=dummy \
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 DISABLE_TELEMETRY=1 DISABLE_ERROR_REPORTING=1 ENABLE_TOOL_SEARCH=false \
  CCC2_GW_PORT="${MCP_PORT:-18432}" CCC2_GW_KEY="${GW_KEY:-trialkey123}" CCC2_AGENT="${AGENT:-main}" \
  TRIAL_LOG_DIR="$T/logs" \
  "$BIN" "$@"
