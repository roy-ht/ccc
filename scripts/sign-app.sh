#!/usr/bin/env bash
# ccc2.app と中の実行ファイルを、一貫した identifier と hardened runtime で署名する。
#
#   bash scripts/sign-app.sh <ccc2.app>
#
# 署名に使う identity は次の順に選ぶ（docs/ccc2-signing.md）:
#   1. 環境変数 CCC2_SIGN_IDENTITY（例: "Developer ID Application: <名前> (<Team ID>)"。"-" なら ad-hoc）
#   2. キーチェーンにあるコード署名の証明書「ccc2 local signing」
#   3. キーチェーンにあるコード署名の証明書「vvv local signing」（手元のほかのアプリと共用する）
#   4. どれも無ければ ad-hoc（"-"）にして警告を出す
# 証明書で署名すると、指定要件（designated requirement）が identifier と証明書に基づくので、
# 作り直しても macOS の許可（フルディスクアクセスなど）が同じアプリのものとして残る。
# ad-hoc だと指定要件が cdhash（中身のハッシュ）になり、作り直すたびに許可が効かなくなる。
#
# - identifier はビルドごとに変わらない名前にする（バンドル ID とその下の名前）
# - 中の実行ファイルを先に署名し、最後にバンドルを署名する（--deep は使わない）
# - Developer ID のときだけ公証に要る secure timestamp を付ける（Apple の時刻サーバーと通信する）
set -euo pipefail

app="${1:?ccc2.app の場所を指定してください}"
bundle_id="io.github.roy-ht.ccc2"
local_identities=("ccc2 local signing" "vvv local signing")

has_identity() {
    security find-identity -p codesigning 2>/dev/null | grep -qF "\"$1\""
}

if [[ -n "${CCC2_SIGN_IDENTITY:-}" ]]; then
    identity="$CCC2_SIGN_IDENTITY"
else
    identity="-"
    for name in "${local_identities[@]}"; do
        if has_identity "$name"; then
            identity="$name"
            break
        fi
    done
fi

opts=(--force --options runtime)
if [[ "$identity" == "Developer ID"* ]]; then
    opts+=(--timestamp)
else
    opts+=(--timestamp=none)
fi

macos="$app/Contents/MacOS"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id.mcp" "$macos/ccc2-mcp"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id.runtime" "$macos/ccc2-runtime"
codesign "${opts[@]}" -s "$identity" --identifier "$bundle_id" "$app"
codesign --verify --strict --deep "$app"
for f in "$app" "$macos/ccc2-mcp" "$macos/ccc2-runtime"; do
    name="$(basename "$f")"
    # ad-hoc の指定要件は「# designated => cdhash …」と出る
    codesign -dv "$f" 2>&1 | grep -E '^(Identifier|Signature|Authority|TeamIdentifier)' | sed "s|^|$name: |" || true
    codesign -d -r- "$f" 2>&1 | grep -E '^(# )?designated' | sed "s|^|$name: |" || true
done

if [[ "$identity" == "-" ]]; then
    {
        echo "警告: ad-hoc で署名しました（コード署名の証明書「${local_identities[0]}」などが見つかりません）。"
        echo "      作り直すたびに、フルディスクアクセスなどの macOS の許可が効かなくなります。"
        echo "      証明書の作り方は docs/ccc2-signing.md を見てください。"
    } >&2
else
    echo "署名: $identity"
fi
