# ccc2

Claude Code を何体も並行して動かし、**人間は司令塔役の Main session と Task Board だけを見て仕事を進める**ための
macOS デスクトップアプリです（旧 ccc を Agent Orchestration 中心に作り直したもの）。

- **Main session**: 人間が話しかける相手。依頼をタスクに分け、Task Agent に任せ、結果をまとめて伝えます
- **Task Board**: タスクと報告・連絡・相談が集まるメイン画面。要素をクリックして「質問（→ Main session）」
  「指示（→ 担当の Task Agent）」ができます。権限の確認もここで許可・拒否します
- **ブランチとマージ**: Project ごとに幹とフィーチャーブランチを管理し、タスクを閉じるとその成果を当て先のブランチへ自動でマージします。
  衝突やテストの失敗は解消のタスクを自動で起こし、PR がマージされたら上に積んだブランチを載せ替えます（push と PR の作成は人間）
- **実行基盤**: エージェントは常駐プロセスの中で動き続けます。アプリを閉じても止まりません
- **アカウントの分離**: Claude のアカウント設定ごとに、Task Board・実行基盤・作業場所を分け、別ウィンドウで開きます

エージェントは `claude -p` ではなく、Claude Code を TUI のまま起動して外側から操作します。
状態は Claude Code 自身が OSC 7501 で報告するものを使います。

## 必要なもの

| もの | 版 | 備考 |
|---|---|---|
| macOS | 14 以降 | |
| Rust | 1.99.1 | `rust-toolchain.toml` で固定 |
| Zig | 0.16.0 | ghostty のビルドに使う。`mise install zig@0.16.0` |
| [just](https://github.com/casey/just) | 1.x | タスクランナー |
| Claude Code | OSC 7501 に対応した版（2.1.318 で確認） | `claude` が PATH にあること |

## ビルドと起動

```sh
just setup        # ghostty のソースと Zig の依存を取得（初回のみ、ネットワークを使う）
just deps-fetch   # crate を取得（初回と依存を変えたときだけ、ネットワークを使う）
just install      # dist/ccc2.app を作り、~/Applications/ccc2.app に入れる（作った libghostty-vt は .shared/ghostty-vt/ にも置かれる）
open ~/Applications/ccc2.app
```

開発中は `just dev`（保存先 `~/.ccc2-dev`）で起動できます。詳しくは [docs/ccc2-build.md](docs/ccc2-build.md)、
使い方は [docs/ccc2-guide.md](docs/ccc2-guide.md)、macOS の上での振る舞い（署名・キーチェーン・常駐など）は
[docs/ccc2-security.md](docs/ccc2-security.md) を参照してください。

## 構成

| crate | 役割 |
|---|---|
| `crates/ccc2` | GUI（GPUI）とオーケストレーター |
| `crates/ccc2-board` | Task Board の保存（SQLite） |
| `crates/ccc2-mcp` | エージェント向けの MCP サーバー（Task Board への窓口） |
| `crates/ccc2-rt` | 実行基盤とのやり取り（JSON-RPC） |
| `crates/ccc2-relay` | claude と API の間に置く中継（TLS。応答の文章とトークン数だけを写し取る） |
| `crates/ccc2-secrets` | secret の保存（macOS のキーチェーン） |
| `crates/ccc2-stack` | 成果の積み直し・マージ・載せ替え（git の標準機能だけで実装） |
| `crates/ccc2-runtime` | 実行基盤の常駐プロセス |
| `crates/herdr-core`, `crates/ghostty-vt` | 取り込んだ [herdr-core](https://github.com/herdrdev/herdr-core)（変更点は `crates/herdr-core/CCC2-CHANGES.md`） |
| `crates/ccc-sshkit` ほか | 旧 ccc から流用予定の ssh・gpg relay・認証まわり（まだビルド対象外） |

仕様は [specs/ccc2/](specs/ccc2/) にあります。

## ライセンス

Apache-2.0。同梱・取り込みしているもの:

- herdr-core（Apache-2.0）: `crates/herdr-core`, `crates/ghostty-vt`
- GPUI / gpui-pre（Apache-2.0）: `vendor/gpui`
- Ghostty（MIT）: `third_party/ghostty`（submodule）
- Excalidraw（`@excalidraw/excalidraw` 0.18.1・MIT）と React・React DOM（19.3.1・MIT）: ホワイトボードの窓の画面。`web/whiteboard` で pnpm により版を固定して取り込み、バンドルしたものを ccc2.app に同梱する（Excalidraw の字体（Excalifont・Virgil・Xiaolai など）は Excalidraw に含まれるもので、それぞれ OFL などのライセンス）
