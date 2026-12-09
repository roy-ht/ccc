# ccc2 で herdr-core に加えた変更

取り込み元: https://github.com/herdrdev/herdr-core @ ec8adcd（0.1.17、Apache-2.0）

- 実行ファイル（`[[bin]]`・`main.rs`・macOS の Info.plist を埋め込む `build.rs`）を外し、ライブラリとしてだけ使う。
  実行ファイルは `crates/ccc2-runtime`
- `machines.rs`: Windows 用インストーラーの埋め込みパスを、このディレクトリの `distribution/` に変更
- `platform/systemd.rs`: リモートの初回起動時に linger を自動で有効にしない（`CCC2_ALLOW_LINGER` があるときだけ試す）
- ghostty-vt: ghostty の場所を `third_party/ghostty` に変更し、xcframework を作らない（Xcode 本体が不要になる）
- ghostty-vt の `build.rs`: ソースから作った libghostty-vt を `.shared/ghostty-vt/<submodule の commit>/<target>/` に写し、
  `third_party/ghostty` が空（Epic の worktree など）のときは同じ commit のものを使う（`docs/ccc2-build.md` 3 章）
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
- `terminal.read` の `cursor`（API のみ）: 画面を自分で描くクライアント（ccc2 の GUI）のために、端末のカーソルの位置
  （返す文字の中の行・升目。折り返しはつないだ行で数える）と見える/見えない（DEC mode 25）を `cursor` で返す。
  全画面のアプリは画面の行から数える。ghostty-vt に `Terminal::cursor` / `cursor_in_text` を足した
- `terminal.read` の `styled`（API のみ）: 同じ行に SGR のエスケープを付けたもの（ghostty の VT の書き出し。`Terminal::styled_text`）を `styled` で返す。
  ccc2 の GUI が反転（claude が自前で描くカーソル）を描くため
- 状態の場所に作るものを本人だけが読める権限にする（`docs/ccc2-file-permissions.md`）。`platform::private_file`（0600 で作る `OpenOptions`）を足し、
  `paths::write_atomic`・`core.lock`・`core.log`・`holder.log`（`client::spawn_detached`）・exec の印・`put` の置き場所で使う。
  `screens/`・`put`・exec の印のディレクトリは `private_dir`（0700）で作る。unix socket（core・holder）は bind の直後に 0600 にする。
  umask は変えない（端末の中のプログラムが引き継ぐため）
- `send_message`（`terminal.send`）: `state=blocked` でも `kind=auth` なら `force` なしで送る（`input.rs` の `dialog_open`）。
  Claude Code は 403（Please run /login）で回を終えると次の回まで `blocked`/`auth` を出し続けるが、確認の画面ではなく入力欄は使えるため。
  権限・質問の確認は今までどおり断る（`docs/ccc2-auth-retry.md`）
- `server.status` に `build`（`client::build_id`）と `holder_protocol`（`holder_proto::VERSION`）を足す。
  ccc2 が同梱の `ccc2-runtime` と違うビルドの core を見分けて `server restart` で入れ替えるため（`docs/ccc2-long-lived-processes.md` 2 章）
