# ccc2 のデータの権限（本人だけが読める 0600/0700）

ccc2 のデータの場所（`~/.ccc2`。`CCC2_HOME` で変えられる）には、会話の全文（chat.db）・Task Board（board.db）・
エージェントの画面のログ・claude の会話の記録などが入る。貼られた秘密や顧客の情報が入りうるので、
同じ Mac のほかの利用者（staff のグループなど）から読めないようにする。

- 新しく作るファイルは **0600**、ディレクトリは **0700**
- 起動のときに 1 回、今あるものから group・other の権限を外す
- 道具は `crates/ccc2-perm`（ccc2 本体・中継・gateway・ccc2-board が使う）。実行基盤（herdr-core）は自前の同じ決まり

## 1. 対象の範囲

| 場所 | 扱い |
|---|---|
| `~/.ccc2` そのもの・`accounts/`・`accounts/<ID>/` | 0700。中身を守る「門」。この 3 つが閉じていれば、下にあるものは権限に関わらずほかの利用者から届かない |
| `~/.ccc2` の直下の共通のファイル（`config.json`・`exchange.db`・`rules.db`・`levels.json`・`ui-theme`・`ghtkn-agent.json`・`logs/`・`plugins/`） | 対象。アカウントをまたぐやり取り（exchange.db）や共通の決まりごと（rules.db）も入るため |
| `accounts/<ID>/` の下（board.db・chat.db とその `-wal`・`-shm`、`logs/`・`mcp/`・`status/`・`main/`・`rt/`・`relay/`・`streams/`・`gw/`・`profile/`・`plugins/`・`pr-assets/`・`claude/` など） | 対象 |
| `accounts/<ID>/worktrees/` と `worktrees/<まとまり>/` | 0700（ccc2 が作る入れ物） |
| `accounts/<ID>/worktrees/<まとまり>/<Epic>`（worktree そのもの）とその中 | **変えない**。git の扱い（ファイルの権限）が変わるため |
| Project の作業ディレクトリ（利用者のリポジトリ） | **変えない**（`~/.ccc2` の外。シンボリックリンクの先もたどらない） |

worktrees/ を 0700 にしても、git の動きは変わらない（git が記録するのはファイルの実行の権限だけで、親のディレクトリの権限は見ない）。
変わるのは、ほかの利用者が worktree の中を開けなくなることだけ（もともと accounts/<ID>/ の下にあるので、門が閉じれば同じ）。

## 2. 新しく作るもの

| 作るもの | 作るプロセス | やり方 |
|---|---|---|
| SQLite（board.db・chat.db・exchange.db・rules.db） | GUI・`ccc2 exec`・ccc2-mcp | 開く前に 0600 の空のファイルを用意する（`ccc2_perm::prepare_sqlite`）。SQLite は `-wal`・`-shm`・`-journal` を本体と同じ権限で作るので、これらも 0600 |
| 丸ごと書くファイル（config.json・ui.json・chat-read.json・levels.json・status/*.json・profile の写しなど） | GUI・`ccc2 statusline` | `write_atomic` の一時ファイルを 0600 で作ってから置き換える |
| ログ（`logs/epic-N.txt`・`gw/gateway.log`・`logs/ghtkn-agent.log`・`rt/start.log`・実行基盤の `core.log`・`holder.log`） | GUI・実行基盤 | 0600 で開く。`gateway.log` は 5 MB を超えたら消して作り直す（作り直したものも 0600） |
| ディレクトリ（アカウント・`mcp/`・`logs/`・`status/`・`main/`・`rt/` など） | 各プロセス | 0700 で作る（`ccc2_perm::create_dir_all`） |
| unix socket（`rt/*.sock`・`gw/control.sock`・`streams/*.sock`） | 実行基盤・gateway・`ccc2 exec` | 作った直後に 0600 にする |
| plugin の写し（`plugins/`・`claude/plugins/data/`） | GUI | 写した後に group・other の分を外す（本人の実行の権限は残す）。`claude plugin install` が umask のまま書いたものも、終わった後に閉じる |

umask（プロセス全体の既定の権限）は変えない。ccc2 の子として動く git・claude が引き継ぎ、worktree や利用者のリポジトリに作るファイルの権限まで変わってしまうため。

### 残るすき間

- claude が `accounts/<ID>/claude/`（CLAUDE_CONFIG_DIR）や `main/` の下に自分で作るものは、claude と利用者の umask に従う。
  ディレクトリ `claude/` は ccc2 が 0700 にし、アカウントのディレクトリも 0700 なので、ほかの利用者からは届かない。
  ファイルそのものの権限は、次の起動のときに直す
- 古い版の ccc2 が起動した実行基盤（core・holder）が動き続けている間は、それが作るファイルは古い権限のまま。
  アカウントのディレクトリが閉じているので届かない。次の起動のときに直す

## 3. 起動のときの直し

GUI の起動のとき（`crates/ccc2/src/main.rs` の `restrict_data_root`）:

1. 門（`~/.ccc2`・`accounts/`・`accounts/<ID>/`）をすぐに閉じる
2. 残りを別のスレッドで直す（`ccc2_perm::sweep_data_root`。claude の会話の記録など数が多いので、画面を止めない）
   - 本人の持ちものだけを直す（ほかの利用者・root の持ちものは変えない）
   - シンボリックリンクはたどらず、リンクそのものも変えない
   - 外すのは group・other の分だけ。本人の分（実行の権限など）は残す（plugin のスクリプトが動かなくならないように）
   - worktree（`worktrees/<まとまり>/<Epic>`、ほかの場所でも `.git` というファイルを持つディレクトリ）は、そのディレクトリも中身も変えない
3. 直したもの・直せなかったものがあれば、`~/.ccc2/logs/permissions.log` に数と（直せなかったものは）最初の数件を残す

## 4. アプリを作り直した後に確かめる手順

人間がアプリを作り直して（`just install`）起動した後に、端末で次を見る。

```sh
# 1. 門と直下: drwx------ になっていること
ls -ld ~/.ccc2 ~/.ccc2/accounts ~/.ccc2/accounts/*

# 2. group・other に開いているものが残っていないこと（worktree の中は除く）。何も出なければよい
find ~/.ccc2 -path '*/accounts/*/worktrees/*/*' -prune -o -perm -g+r -print | head
find ~/.ccc2 -path '*/accounts/*/worktrees/*/*' -prune -o -perm -o+r -print | head

# 3. SQLite の本体と -wal・-shm が -rw------- であること
ls -l ~/.ccc2/accounts/*/board.db* ~/.ccc2/accounts/*/chat.db*

# 4. 起動のときに直した記録（初回は件数が出る。2 回目以降は何も足されない）
cat ~/.ccc2/logs/permissions.log

# 5. worktree の中は変わっていないこと（ファイルは -rw-r--r-- などのまま。git status も変わらない）
ls -l ~/.ccc2/accounts/*/worktrees/*/*/ | head
```

3 の後で Epic Agent を 1 つ起動し、新しくできた `logs/`・`mcp/`・`status/`・`relay/` のファイルが `-rw-------` であることも見る。
古い実行基盤が動いていた場合は、画面から実行基盤を起動し直すと、`rt/` の下のログ・socket も新しい権限で作られる。
