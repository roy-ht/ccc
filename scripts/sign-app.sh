#!/usr/bin/env bash
# ccc2.app と中の実行ファイルを、一貫した identifier と hardened runtime で署名する。
#
#   bash scripts/sign-app.sh <ccc2.app>
#
# - 署名に使う identity は環境変数 CCC2_SIGN_IDENTITY（例: "Developer ID Application: <名前> (<Team ID>)"）。
#   指定が無ければ ad-hoc（"-"）で署名する
# - identifier はビルドごとに変わらない名前にする（バンドル ID とその下の名前）
# - 中の実行ファイルを先に署名し、最後にバンドルを署名する（--deep は使わない）
# - Developer ID のときは公証に要る secure timestamp を付ける（Apple の時刻サーバーと通信する）
set -euo pipefail

app="${1:?ccc2.app の場所を指定してください}"
identity="${CCC2_SIGN_IDENTITY:--}"
bundle_id="io.github.roy-ht.ccc2"

opts=(--force --options runtime)
if [[ "$identity" == "-" ]]; then
    opts+=(--timestamp=none)
else
    opts+=(--timestamp)
fi

macos="$app/Contents/MacOS"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id.mcp" "$macos/ccc2-mcp"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id.runtime" "$macos/ccc2-runtime"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id" "$app"
codesign --verify --strict --deep "$app"
for f in "$app" "$macos/ccc2-mcp" "$macos/ccc2-runtime"; do
    codesign -dv "$f" 2>&1 | grep -E '^(Identifier|Signature|TeamIdentifier|CodeDirectory)' | sed "s|^|$(basename "$f"): |"
done
