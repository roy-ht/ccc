# ccc2 - 開発タスクランナー
# ghostty（端末処理の部品）のビルドに Zig 0.16 が必要。mise で入れたものを使う。

zig := "mise exec zig@0.16.0 --"

default:
    @just --list

# --- 準備（ネットワークを使う。最初の 1 回と、依存を変えたときだけ） ---

# ghostty のソースと、そのビルドに必要な Zig の依存を取得する。
# このあと一度ビルドすると、作った libghostty-vt が .shared/ghostty-vt/ に置かれ、
# ghostty のソースが無い Epic の worktree でも使える（docs/ccc2-build.md 3 章）
setup:
    git submodule update --init --depth 1 third_party/ghostty
    cd third_party/ghostty && {{zig}} zig build -Demit-lib-vt -Demit-xcframework=false -Doptimize=ReleaseFast -Dcpu=baseline --prefix /tmp/ccc2-ghostty-prefetch

# crate を取得する（Cargo.lock の版のみ。取得後に取得元を確かめる）
deps-fetch:
    cargo fetch --locked --config net.offline=false
    just deps-check

# Cargo.lock の取得元が crates.io と手元のパスだけかを確かめる
deps-check:
    python3 -I scripts/check-lock.py Cargo.lock

# --- 開発 ---

# デバッグビルド（ccc2 / ccc2-mcp / ccc2-runtime）
build-debug:
    {{zig}} cargo build --locked -p ccc2 -p ccc2-mcp -p ccc2-runtime

# 開発用の保存先（~/.ccc2-dev）で起動する
dev: build-debug
    CCC2_HOME="$HOME/.ccc2-dev" ./target/debug/ccc2

# ccc2 の crate（herdr-core・ghostty-vt は上流の写しなので lint / fmt の対象にしない）
pkgs := "-p ccc2 -p ccc2-board -p ccc2-mcp -p ccc2-relay -p ccc2-rt -p ccc2-runtime -p ccc2-secrets -p ccc2-stack"

# すべての crate のテスト（Epic の worktree では .shared/ghostty-vt/ の libghostty-vt を使う）
test:
    {{zig}} cargo test --locked --workspace

lint:
    {{zig}} cargo clippy --locked {{pkgs}} --all-targets -- -D warnings

fmt:
    cargo fmt {{pkgs}}

# --- 配布 ---

# ホワイトボードの窓の画面（web/whiteboard の Excalidraw）を web/whiteboard/dist に作る。
# 依存は pnpm-lock.yaml のとおりに入れる（最初の 1 回だけネットワークを使う。docs/ccc2-whiteboard.md 3 章）
whiteboard:
    cd web/whiteboard && pnpm install --frozen-lockfile --prefer-offline && node build.mjs

# リリースビルド
build:
    {{zig}} cargo build --locked --release -p ccc2 -p ccc2-mcp -p ccc2-runtime

# アイコンを SVG から作り直す（distribution/icon/*.svg → ccc2.icns とメニューバー用の PNG）。
# rsvg-convert（`brew install librsvg`）と macOS 標準の iconutil を使う。作ったものはリポジトリに入れる
icon:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"
    set_dir="$tmp/ccc2.iconset"
    mkdir -p "$set_dir"
    png() { rsvg-convert -w "$2" -h "$2" "$1" -o "$3"; }
    for s in 16 32 128 256 512; do
        png distribution/icon/ccc2.svg "$s" "$set_dir/icon_${s}x${s}.png"
        png distribution/icon/ccc2.svg "$((s * 2))" "$set_dir/icon_${s}x${s}@2x.png"
    done
    iconutil -c icns "$set_dir" -o distribution/icon/ccc2.icns
    # メニューバー用（18pt を 2 倍の 36px で。透明度だけで形を表すテンプレート画像）
    png distribution/icon/menubar.svg 36 crates/ccc2/assets/menubar.png
    rm -rf "$tmp"
    echo "distribution/icon/ccc2.icns と crates/ccc2/assets/menubar.png を作りました"

# 署名は scripts/sign-app.sh（安定した identifier と hardened runtime。既定は ad-hoc。
# CCC2_SIGN_IDENTITY に identity を入れると、その証明書で署名する）
# dist/ccc2.app を作る（署名は CCC2_SIGN_IDENTITY、無ければ ad-hoc）
app: build whiteboard
    rm -rf dist/ccc2.app
    mkdir -p dist/ccc2.app/Contents/MacOS dist/ccc2.app/Contents/Resources
    cp target/release/ccc2 target/release/ccc2-mcp target/release/ccc2-runtime dist/ccc2.app/Contents/MacOS/
    cp distribution/icon/ccc2.icns dist/ccc2.app/Contents/Resources/
    cp -R web/whiteboard/dist dist/ccc2.app/Contents/Resources/whiteboard
    sed "s/@VERSION@/$(cargo metadata --offline --no-deps --format-version 1 | python3 -c 'import json,sys; print([p for p in json.load(sys.stdin)["packages"] if p["name"]=="ccc2"][0]["version"])')/" distribution/Info.plist > dist/ccc2.app/Contents/Info.plist
    bash scripts/sign-app.sh dist/ccc2.app
    @echo "dist/ccc2.app を作りました"

# 動いているアプリ・実行基盤（エージェント）は止めない。入れ替えの手順（docs/ccc2-app-restart.md 6 章）:
#   just install → メニューバーの ccc2 のアイコンの「アプリだけ終了（エージェントは動き続ける）」→ 開き直す
#   （エージェントが動いているアカウントは自動で開いて引き継ぐ。⌘Q・Dock の「終了」はエージェントもすべて止める）
# dist/ccc2.app を作り、~/Applications/ccc2.app に入れる（ここから起動するのを標準にする）
install: app
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/ccc2.app"
    ditto dist/ccc2.app "$HOME/Applications/ccc2.app"
    codesign --verify --strict --deep "$HOME/Applications/ccc2.app"
    @echo "$HOME/Applications/ccc2.app に入れました。動いているエージェントを止めずに入れ替えるには、メニューバーの ccc2 の「アプリだけ終了」を選んでから開き直してください"

# 実行基盤を止める（エージェントもすべて終わる）。ACCOUNT はアカウント名
runtime-stop ACCOUNT:
    HC_SESSION="ccc2-{{ACCOUNT}}" HC_SOCKET="${CCC2_HOME:-$HOME/.ccc2}/accounts/{{ACCOUNT}}/rt/core.sock" HC_STATE_HOME="${CCC2_HOME:-$HOME/.ccc2}/accounts/{{ACCOUNT}}/rt/state" HC_CONFIG_HOME="${CCC2_HOME:-$HOME/.ccc2}/accounts/{{ACCOUNT}}/rt/config" ./target/release/ccc2-runtime server stop
