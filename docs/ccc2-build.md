# ccc2 のビルド

## 1. 準備

| もの | 入れ方 |
|---|---|
| Rust 1.99.1 | `rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy` |
| Zig 0.16.0 | `mise install zig@0.16.0`（`justfile` は `mise exec zig@0.16.0 --` で使う） |
| just | 任意の方法で |

## 2. 依存の取得（ネットワークを使うのはここだけ）

```sh
just setup        # third_party/ghostty（submodule、commit 固定）と Zig の依存を取得
just deps-fetch   # Cargo.lock のバージョンの crate を取得し、取得元を確かめる
```

### supply chain 対策

- `.cargo/config.toml` で `net.offline = true`。通常のビルドは通信せず、取得済みの crate だけを使う
- crate の中身は `Cargo.lock` の checksum で照合される。`cargo update` は使わない
- 最初の `Cargo.lock` は、herdr-app / herdr-core / 旧 ccc の lockfile のバージョンを引き継いで作った
  （公開されたばかりのバージョンが勝手に入らないようにするため）
- `just deps-check`（`scripts/check-lock.py`）で、取得元が crates.io と手元のパスだけであることを確かめる。
  git 依存や別のレジストリは使わない
- GPUI は `vendor/gpui` のソースで差し替える（`Cargo.toml` の `[patch.crates-io]`）
- ghostty は submodule の commit で固定し、Zig の依存は `build.zig.zon` のハッシュで照合される
- 依存を増やすときは、バージョンを既存の lockfile にあるものにそろえ、`just deps-fetch` → `just deps-check` で確かめてから入れる

## 3. ビルド

```sh
just build-debug  # target/debug/{ccc2, ccc2-mcp, ccc2-runtime}
just test
just lint         # clippy（ccc2 のすべての crate・テストも含む。警告もエラー扱い）
just app          # target/release をまとめて dist/ccc2.app を作り、scripts/sign-app.sh で署名する
just install      # just app のあと ~/Applications/ccc2.app に入れる（ここから起動するのを標準にする）
```

署名は、中の実行ファイルに安定した identifier（`io.github.roy-ht.ccc2.runtime`・`io.github.roy-ht.ccc2.mcp`）と
hardened runtime を付け、中から順に署名する。identity は `CCC2_SIGN_IDENTITY` → キーチェーンの「ccc2 local signing」→
「vvv local signing」の順に選び、どれも無ければ ad-hoc にして警告を出す（ad-hoc だと作り直すたびに macOS の許可が効かなくなる）。
Developer ID のときだけ secure timestamp を付ける（Apple の時刻サーバーと通信する）。
証明書の作り方と許可の付け直しは `docs/ccc2-signing.md`、理由は `docs/ccc2-security.md`。

3 つの実行ファイルは同じ場所に置く必要がある（ccc2 は自分と同じ場所の `ccc2-mcp` と `ccc2-runtime` を使う）。
実行基盤は、同梱の新しい `ccc2-runtime`（または `CCC2_RUNTIME_BIN` で指定したもの）が要る。以前のバージョンにあった、
PATH 上の `hc` を探す後戻りと、古い実行基盤の画面の読み取りの形（`screen` / `output` / `lines`）への対応は外した。
古い実行基盤が動いたままなら、`just runtime-stop <アカウント>` で止めてから ccc2 を開き直す。

アイコンは `distribution/icon/*.svg` が元。直したら `just icon`（`rsvg-convert` が要る: `brew install librsvg`）で
`distribution/icon/ccc2.icns` とメニューバー用の `crates/ccc2/assets/menubar.png` を作り直し、両方をコミットする。

### テストの書き方

- 一時ディレクトリは `tempfile::tempdir()` を使う（名前が重ならず、失敗しても片付く）。手元の `~/.ccc2` を読まないこと
  （設定に頼る処理は、アカウントの一覧などを引数で渡せる形にしてテストする。例: `profile::Peers`）
- Task Board と連携の台帳は `Board::open_in_memory()` / `Exchange::open_in_memory()` で足りることが多い
- GPUI の画面そのものはテストしない（テスト用の仕組みがオフラインで使えないため）。判定や計算は描画から切り離した関数にして
  テストする（例: `ui/text_input.rs` の `edit`、`ui/app/links.rs` の `LinkView`）。見た目は `CCC2_SNAPSHOT` で確かめる
- MCP の道具（`crates/ccc2-mcp`）のテストは、呼び出しごとに返した文と、増えたメッセージ・送信待ちを
  `crates/ccc2-mcp/src/golden/<テスト名>.txt` の記録と丸ごと比べる（golden テスト。`src/golden.rs`）。エージェントへ届く文を
  変えずにコードを組み替えるときの確かめに使う。文を変えたときだけ `CCC2_UPDATE_GOLDEN=1 cargo test -p ccc2-mcp` で記録を
  作り直し、差分を読んでからコミットする（時刻と一時ディレクトリの場所は伏せて比べる）

### ghostty のソースが無い場所（Epic の worktree など）でビルド・テストする

Epic の worktree では submodule の `third_party/ghostty` が空になる（`git worktree add` は submodule を取らず、
Epic Agent はネットワークを使えない）。そこで、本来のディレクトリでソースから作った `libghostty-vt.a` を
Project の共有するディレクトリ `.shared` に置いて使い回す。ghostty-vt の `build.rs` は次のように動く。

| `third_party/ghostty` | 動き |
|---|---|
| ソースがある（本来のディレクトリ） | 今までどおり Zig で作り、できたものを `.shared/ghostty-vt/<submodule の commit>/<target>/libghostty-vt.a` に写す |
| 空（Epic の worktree など） | submodule の commit（`git rev-parse :third_party/ghostty`）が同じものを `.shared/ghostty-vt/` から使い、Zig を呼ばない |
| 空で、同じ commit のものが無い | ビルドを止め、探した場所・commit・置いてあるバージョンと、することを書いたエラーにする（古いバージョンは使わない） |

そのため、Epic の worktree でも特別な引数なしに全 crate をビルド・テストできる（Zig も要らない）。

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

`just test` / `just lint` は `mise exec` を通すので、worktree では mise の設定の信頼（`mise trust`）が無いと動かない。
そのときは上の cargo を直接使う。

人間が一度だけすること:

1. ccc2 の画面で、Project の「共有するディレクトリ」に `.shared` を登録する（worktree の `.shared` が本来の
   ディレクトリの `.shared` につながる）
2. 本来のディレクトリで `just setup` のあと、一度ビルドする（`just build-debug`・`just test`・`just install` のどれでもよい）。
   ghostty の submodule の commit を変えたときも、本来のディレクトリで一度ビルドすると新しいバージョンが置かれる

補足:

- `.shared` は `.gitignore` に入っている（worktree ではリンクになるので、末尾に `/` を付けない形で書く）
- 置くのは、submodule に手を入れていない（`git status` が空）ときだけ。手を入れたソースから作ったものは commit のバージョンと食い違うため
- 写すときは一時の名前で書いてから名前を変えるので、別のビルドが写している途中のものを読むことはない
- 共有の場所の `libghostty-vt.a` を消すと、本来のディレクトリの次のビルドで写し直す
- 共有の場所は環境変数 `CCC2_GHOSTTY_VT_SHARED`（`ghostty-vt` のディレクトリにあたる場所）で差し替えられる。
  確かめるときに人間の `.shared` へ書きたくなければ、一時ディレクトリを渡す
- worktree では、git の index が変わる（commit・add など）たびに ghostty-vt の `build.rs` がもう一度走り、
  ghostty-vt・herdr-core・ccc2-runtime を作り直す（数秒）。submodule の commit が変わったことに気付くため

## 4. 保存場所

| 場所 | 中身 |
|---|---|
| `~/.ccc2/config.json` | アカウントの設定（無ければ起動しない。用意の手順は `ccc2 --help-migration`） |
| `~/.ccc2/levels.json` | 起動時に固定したアカウントのレベル（ccc2 が書く。MCP サーバーが読む） |
| `~/.ccc2/exchange.db` | アカウントをまたぐ連携（引き継ぎ・請け負い）の台帳 |
| `~/.ccc2/accounts/<ID>/profile/` | claude の設定の正（ccc2 が管理する） |
| `~/.ccc2/accounts/<ID>/claude/` | エージェントの CLAUDE_CONFIG_DIR（profile を配ったもの＋claude の状態。0700） |
| `~/.ccc2/accounts/<ID>/status/` | statusLine から受け取ったエージェントの状態 |
| `~/.ccc2/accounts/<ID>/managed.json` | 前回配った設定の印（書き換えの検知に使う） |
| `~/.ccc2/accounts/<ID>/board.db` | Task Board（このアカウントの決まりごと・Main session の短期の記憶・直近の会話の記憶を消した時刻を含む） |
| `~/.ccc2/ui-theme` | 画面の配色（Light / Dark。すべてのウィンドウで共通） |
| `~/.ccc2/logs/panic.log` | ccc2 が落ちたときの内容（6 章） |
| `~/.ccc2/rules.db` | アカウント共通の決まりごと（1 件ごとの渡す先に応じて、全アカウントの Main session・Epic Agent が読む。書くのは設定の画面だけ） |
| `~/.ccc2/accounts/<ID>/ui.json` | 画面の配置（左右のサイドバーの幅・左のサイドバーをたたんだか）と、サマリーの「未完了だけ」の切り替え |
| `~/.ccc2/accounts/<ID>/chat-read.json` | Main の会話の Project のチップごとの既読の位置（`docs/ccc2-chat-filter.md`） |
| `~/.ccc2/accounts/<ID>/rt/` | 実行基盤の状態と socket |
| `~/.ccc2/accounts/<ID>/worktrees/` | Epic 用の git worktree |
| `~/.ccc2/accounts/<ID>/mcp/` | エージェントに渡す MCP の設定 |
| `~/.ccc2/accounts/<ID>/logs/` | 片付けた Epic Agent の最後の画面、書き換えられた設定（`tampered-*`） |
| `~/.ccc2/ghtkn-agent.json`・`~/.ccc2/logs/ghtkn-agent.log` | ccc2 が起動した ghtkn の agent の pid と出力（GitHub 連携で `manage_agent` のときだけ。`docs/ccc2-github-pr.md` 3 章） |
| macOS の Keychain（サービス名 `ccc2 secret`） | secret の値 |

`CCC2_HOME` で `~/.ccc2` の場所を変えられる（`just dev` は `~/.ccc2-dev`。こちらにも config.json と profile を用意する）。

## 5. 開発・画面確認用の環境変数

| 変数 | 働き |
|---|---|
| `CCC2_HOME` | 保存場所 |
| `CCC2_GHOSTTY_VT_SHARED` | ghostty-vt の `build.rs` が libghostty-vt を置く・探す場所（既定は `<リポジトリ>/.shared/ghostty-vt`。3 章） |
| `CCC2_RUNTIME_BIN` / `CCC2_MCP_BIN` / `CCC2_CLAUDE_BIN` | 各実行ファイルの場所 |
| `CCC2_CLAUDE_CMD` | claude の起動コマンドの頭を差し替える（空白区切り。擬似 claude で画面を確かめるとき） |
| `CCC2_SNAPSHOT=<png>` | 全ウィンドウの描画を定期的に PNG に書き出す（画面収録の権限が無くても使える） |
| `CCC2_DEV_CMD=<ファイル>` | ファイルに書いた命令（`view stack`（ブランチの画面） / `select epic 3` / `side activity|links` / `talk 3` / `talk 3.2`（Epic Agent に直接話す欄を出す） / `scope summary|<Project 名>|none` / `summary-unfinished on|off|toggle`（サマリーの見出しの「未完了だけ」を切り替える） / `project-form [Project 名]` / `pf-bottom`（Project の作成・編集の欄を下まで送る）/ `window-size 1100 520`（窓の大きさを変える。狭い窓での見た目を確かめる）/ `menu epic 3` / `menu project 2` / `ask …`（選んでいる要素について質問）/ `instruct …` / `main …` / `key epic-3 enter` / `reopen 3 理由`（完了した Epic を開き直す）/ `retry 3 [理由]`（失敗・中止した Epic をやり直す。理由は任意）/ `human-only`（やり取りを人間が関わったものに絞る・戻す）/ `detail-bottom`（詳細の欄を下まで送る）/ `tui`（左の欄の会話と TUI の画面を切り替える）/ `tui-focus`・`tui-blur`（TUI の画面を押した・外を押したことにする）/ `tui-key ctrl-c enter a`（TUI の画面にキーを押したことにする。gpui の表記で、本物のキーと同じ道筋で配る）/ `tui-commit 文字`・`tui-mark 文字`（日本語入力で確定した・変換中にしたことにする） / `tui-ime-rect`（変換の候補の窓を出す場所＝IME へ返す矩形を標準エラーに出す）/ `answer-tui main|epic-1`（答える欄の「TUI で答える」を押す）/ `manual <Project 名>`（手動の Epic を作る）/ `chat-drag x1 y1 x2 y2`（会話の欄をなぞったことにして、選んだ文字を標準エラーに出す） / `chat-click x y`（会話の欄をその位置で押したことにする。リンクなら開く）/ `chat-fold open|close`（会話の欄の「システム」の知らせと、Main session の Task Board からの知らせ（`[ccc]`）をすべて開く・閉じる）/ `open-ref <文>`（文の中で最初に見つかった Epic・Task・レビューなどの番号のリンクを押したことにする。`docs/ccc2-ref-links.md`）/ `main-input …`（Main session の入力欄に文字を入れる。`\n` は改行） / `mouse-wheel x y dy`（その位置でホイールを回す。dy > 0 で上へ）/ `chat-reload`（chat.db に外から足した発言を読み直す。会話の欄の追いかけの確かめ用）/ `theme-menu`（見出しのテーマのメニューを開く・閉じる）/ `answer-other main 0 文字`・`answer-other-mark main 0 にほんご`・`answer-other main 0`（答える欄の自由入力に文字を入れる・日本語の変換中にする・今の文字を標準エラーに出す。続けて `tui-key enter` で本物のキーを配れる）/ `left-toggle` / `right-toggle`（左・右のサイドバーをたたむ・開く）/ `right projects|detail`（右のサイドバーで Project の一覧・詳細を開く）/ `left-width 600` / `right-width 500`（左右のサイドバーの幅を決める）/ `review 3 approve|changes コメント`（レビュー依頼に結果を返す） / `expand 3`（ボードの Epic の行の Task の一覧を開く・閉じる）/ `select task 3.2`（Task の詳細を開く）/ `approve 2`（マージの確認待ちの Change #2 の「マージする」を押す） / `epic-hold 3`（Epic の詳細の「閉じたら確かめてからマージする」を切り替える） / `epic-workspace 3`（Epic の詳細の「workspace を使う」を切り替える。workspace を使う設定のアカウントだけ欄が出る） / `drop-form 2`・`drop 2 理由`・`drop-confirm`（Change の取り下げの欄を開く・理由を書いて確認を出す・取り下げる） / `stack-filter open|merged|dropped|reset`（ブランチの画面の「表示する状態」の項目を切り替える・既定に戻す） / `stack-project <Project 名>|none`（ボードの「マージ待ち」の札を押したのと同じ。その Project で絞り込んだブランチの画面を開く・絞り込みを外す）/ `feature-form <Project 名>|none`・`feature-name 名前`・`feature-parent <ブランチの名前>|trunk`・`feature-default`・`feature-create`（「フィーチャーブランチを作る…」の欄を開く・名前を書く・分岐元を選ぶ・既定の当て先にするかを切り替える・作る）/ `feature review|open|default|restack|abandon|merged <ブランチの名前>`（ブランチの行のボタンを押す）・`feature-successor <名前>|auto`・`feature-force`・`feature-confirm`・`feature-cancel`（「マージされた…」などの確かめの欄で後継を選ぶ・手元に入っていなくても確定するかを切り替える・行う・やめる）/ `review-comment …`（レビューのコメント欄に書く）/ `view-file <root> <file>`（Explorer でファイルを選んで開く）/ `prompt-demo main|epic-1 question|permission|terminal|long|gutter|done`（確認・質問で止まったことにする。long は確認の文が長いとき、gutter は改行を含む質問文。done は片付けた（作業中に戻す）。epic-N のときは Main の会話の欄に出す確認の記録も書く）/ `notice main-blocked|main-chat-prompt-msg`（Main の欄の確認待ちの文・会話の欄の下の答える枠の文の「全文を見る / たたむ」を押す）/ `press-left main|activity|log|links`・`press-right projects|detail`（左右の端のアイコンを押す。開いている中身なら閉じる）/ `main-menu`（Main の欄の ☰ のメニューを開く・閉じる）/ `chat-filter all|other|<Project 名>|more`（Main の会話の欄のチップを押す・「ほか ▾」を開く。`docs/ccc2-chat-filter.md`）/ `clear-recall`（「直近の会話の記憶を削除」の確認のダイアログを開く。続けて `tui-key enter` などで本物のキーを試せる）・`clear-recall key enter|escape`・`clear-recall cancel`（キャンセル・窓の外を押したのと同じ）・`clear-recall confirm`（消して Main session を起動し直す）/ `answer-pick main 0 1`（答える欄の選択肢を押す）/ `settings-bottom`（設定の画面を下まで送る）/ `settings-scroll 900`（設定の画面を上から 900px 送る）/ `settings-secret-add 名前`（偽の保存先 `CCC2_SECRETS=memory` のときだけ、仮の値で secret を入れる）・`settings-secret-del 名前`（secret の「消す」を押したのと同じ。2 回で消える）/ `settings-path add ~/bin`・`edit 2 [/opt/x/bin]`・`del 1`・`up 2`・`down 1`（設定の画面の PATH に足すディレクトリを操作する。番号は画面の行の番号）/ `settings-memory add …`・`add-common …`・`edit a3`・`del a3`・`recall 5000`・`grace 5`（設定の画面の Main session の記憶・入力の猶予を操作する） / `settings-section github`・`settings-tokens new`・`retry <名前>`（「トークンを再取得」を押す）・`relogin <名前>`（「ログインし直す（revoke → auth）」を押す）・`edit <名前>`・`kind ghtkn`・`field host ghe.example.com`・`toggle manage`・`save`・`cancel`・`del <名前>`（確認を出す）・`del! <名前>`・`up|down <名前>`（設定の画面の GitHub 連携のトークンの取り方を操作する） / `gh-relogin <取り方> [SSO の URL]`（ghtkn のログインし直しを始める）・`gh-auth demo revoking|code|done|failed [SSO の URL]`（ghtkn を流さずに、ログインし直しの窓の中身〔架空の値〕を置く）・`gh-auth hide|show`（窓を隠す・出し直す） / `gh-approve <ブランチの番号>`（PR の欄の「下書きを確認・承認」を押す）・`gh-del <ブランチの番号> <下書きの番号>`（承認の窓の下書きのカードの「削除」を押す） / `perf-type 60 [mark|newline|stream]`（Main session の入力欄に 1 文字ずつ入れ、窓を描き直す時間を標準エラーに出す。mark は日本語の変換中、newline は入力欄の行の数を変える打鍵、stream は書いている途中の返答（架空）に文字を足しながらの打鍵） / `correct`・`fix-unread <送信待ちの番号>`・`fix-read <会話の発言の番号>`・`main-now <送信待ちの番号>`（Main session への入力の訂正。`docs/ccc2-correct-input.md` 7 章）など）を実行する |
| （`CCC2_DEV_CMD` の続き）Explorer・Diff のレビュー | `explorer <ディレクトリ>`（Explorer を開く）/ `xp-open <根> [ファイル]`（アカウントの画面を通さずに Explorer を開く。アカウントの無い `CCC2_HOME` でも使える）/ `diff-review <番号>`（Diff のレビューの窓を開く）/ `xp select <根からの相対パス>`・`xp mode source|preview`・`xp reload`（「読み直す」を押したのと同じ）・`xp details-first`（プレビューの最初の `<details>` とその中の入れ子の見出しを押したのと同じ）・`xp frontmatter`（プレビューの frontmatter を開閉する）・`xp scroll 750`（プレビューを上から 750px 下へ送る）・`xp figure 2`（プレビューの 2 番目の図を押したのと同じ。原寸の窓を開く）・`xp lines 3 5`（3〜5 番目の行・まとまりを選ぶ）・`xp menu-entry <パス>`・`xp menu-content`（右クリックのメニューを出す）・`xp link <リンク先>`（リンクを押したのと同じ）・`xp quote [main]`（選んだ範囲を引用して入力欄に入れる）・`xp copy`（選んだ文字を標準エラーに出す） / `mouse-click x y`・`mouse-drag x1 y1 x2 y2`・`mouse-right x y`（本物のマウスと同じ道筋で押す・なぞる・右クリックする。座標はウィンドウの論理ピクセル）・`text-sel detail|side|chat|main`（詳細の欄・左のパネル・会話の欄・真ん中の欄〔ボード・履歴・ブランチの画面〕で選んでいる文字を標準エラーに出す）/ `dr edit <ファイル> <行の位置>`・`dr typing …`・`dr comment <ファイル> <行の位置> <文>`・`dr overall …`・`dr file <ファイル>`・`dr approve|changes`・`dr wrap`（長い行の折り返しを切り替える）・`dr note [open|close]`（説明の欄をたたむ・開く）・`dr full [on|off]`（範囲を絞った依頼で、分岐元からの全体の差分と切り替える。PR のレビューの形では前のバージョンからの差分と切り替える）・`pr-review <Epic の番号>`（レビュー用の Epic の Diff の窓を PR のレビューの形で開く）・`dr pr event approve|request_changes|comment`・`dr pr append`・`dr pr save|approve|drop`・`dr pr ask <文>`（PR のレビューの形の判定・ボタン）（Diff のレビューの窓の操作。ファイル・行の位置は 0 始まり） |

## 6. 落ちたとき

- panic の内容（場所・メッセージ・スタック）は `~/.ccc2/logs/panic.log` に残る（Finder から起動すると標準エラーは捨てられるため）
- macOS のクラッシュレポートのアドレスを関数名に直すには、記号を残したバージョンを別の場所に作って照らし合わせる
  （`CARGO_TARGET_DIR=/tmp/ccc2-sym CARGO_PROFILE_RELEASE_STRIP=false cargo build --locked --release -p ccc2`。
  UUID は一致しないので、配布用のバージョンの命令の並びを探して対応する位置を求めてから `atos` にかける）

## 7. 実行基盤を止める

ccc2 は常駐する。ウィンドウを閉じても、アカウントのオーケストレーターとエージェントは動き続け、
メニューバーのアイコンから開き直せる。

**ふつうの終了（⌘Q・Dock のアイコンの右クリックの「終了」・メニューバーの「ccc2 と動いているエージェントをすべて終了…」）は、
設定にあるすべてのアカウントの実行基盤（Main session と Epic Agent）を止める。** 動いているエージェントがあれば数を出して確かめる。

メニューバーの「アプリだけ終了（エージェントは動き続ける）」は、実行基盤を止めずにアプリだけを終える。
アプリを入れ替えるとき（`just install` → アプリだけ終了 → 開き直す）に使う（`docs/ccc2-app-restart.md`）。

ccc2 が落ちたなどで実行基盤だけが残ったときは、アカウントごとに止める:

```sh
just runtime-stop <アカウント名>
```
