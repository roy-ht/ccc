# ccc2 で herdr-core に加えた変更

取り込み元: https://github.com/herdrdev/herdr-core @ ec8adcd（0.1.17、Apache-2.0）

- 実行ファイル（`[[bin]]`・`main.rs`・macOS の Info.plist を埋め込む `build.rs`）を外し、ライブラリとしてだけ使う。
  実行ファイルは `crates/ccc2-runtime`
- `machines.rs`: Windows 用インストーラーの埋め込みパスを、このディレクトリの `distribution/` に変更
- `platform/systemd.rs`: リモートの初回起動時に linger を自動で有効にしない（`CCC2_ALLOW_LINGER` があるときだけ試す）
- ghostty-vt: ghostty の場所を `third_party/ghostty` に変更し、xcframework を作らない（Xcode 本体が不要になる）
- `terminal.type`（API のみ）: 画面を自分で描くクライアント（ccc2 の GUI）から、人間の打鍵を送る。
  キーの名前（`terminal.keys` と同じく ghostty でプログラムのキーボードのモードに合わせて変換）・確定した文字・貼り付け（求められていればブラケットペースト）を受け、
  viewer の入力と同じ `Gate` を通す（すぐ届く・エージェントの入力の最中は保留・人間の下書きとして数える）。`input.rs` の `Typed` / `typed_bytes` / `Core::type_as_person`
- `terminal.send` の `unless_typing`（API のみ）: 人間が打っている最中・下書きがあるときは待たずに `person_typing` で断る
  （ccc2 のオーケストレーターの配達が最大 3 分止まらないように）。`Core::send_unless_typing`。`type_in` に `refuse_person` 引数を足した
- `platform/macos_launchd.rs` を外す。上流は core を起動するたびに `/tmp` に一回限りの plist を書き、
  `launchctl bootstrap gui/<uid>` でジョブにしてから fork・setsid で切り離していた（アプリの coalition の外に出すため）。
  ccc2 では launchd を使わず、ほかの Unix と同じく `setsid` で直接切り離して起動する
  （理由: 要らない launchd への登録をやめ、振る舞いを素直にする。`docs/ccc2-security.md`）
- `paths.rs`: core の状態と設定の場所を `HC_STATE_HOME` / `HC_CONFIG_HOME` で指定できるようにし、`XDG_*` より先に見る。
  `platform::program_env` はこの 2 つを端末の中のプログラムに渡さない。ccc2 は `XDG_*` を書き換えない
  （書き換えると、core の環境を引き継ぐエージェントの git などが `~/.config/git/config` を読まなくなるため）
