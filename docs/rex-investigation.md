# rex（Superlogical）の調査と、ccc2 のバックエンドに取り込めるアイデア

調査日: 2026-12-07 / 対象: Superlogical の Rex（2026-12-03 に一般公開）/ Epic #202

rex を調べ、今の ccc2 のバックエンド（実行基盤 `ccc2-runtime`＝取り込んだ herdr-core・オーケストレーター・Task Board）と比べた。
調べるだけで、ccc2 のコードは変えていない。

- 「**分かったこと**」は出典（公式の文書・第三者の記事）に書いてあることだけ。出典は各節の末尾と 6 章にまとめた
- 「**推し量ったこと**」は、出典から読み取った推測。確かめていない
- 第三者の記事は公式ではない。公式の文書と食い違うときは公式を採る

## 1. 公開のソースがあるか

**結論: rex 本体のソースは公開されていない（closed source）。** そのため、ソースの解析はしていない。仕様は公式の文書と公開の記事から調べた。

| 探した先 | 結果 |
|---|---|
| 公式のページ（superlogical.com/rex/）の全リンク | GitHub への導線は無い。リンクは changelog・updates・docs・download・vision・privacy・X だけ |
| GitHub の検索（「superlogical rex」「libghostty」） | 公式のリポジトリは無い。あるのは**非公式のクライアント**だけ（shuv1337/rex-rune・philjackson/rexy・Unayung/orex・egoist/gorex・catoncat/rex-zero）。どれも Superlogical とは関係が無く、rex のサーバーが公開する制御の API（`/llms.txt`）につなぐもの |
| 報道・紹介の記事 | 「アプリ本体は closed source。MIT の libghostty の上に作っている。一部を公開する含みはある」 |

- 公開されているのは土台の **libghostty（MIT）** だけ（Ghostty の端末エンジン）。ccc2 も同じ系統の `ghostty-vt` を取り込み済み
- 非公式のクライアントは rex の制御の API の使い方の参考にはなるが、rex のサーバーの中身（再開・状態の扱い）は分からないので読んでいない
- 文書は公式が機械向けにも出している: 各ページの URL に `.md` を付けると Markdown、全文は `llms-full.txt`、検索は `search.json?q=`

出典: [公式トップ](https://www.superlogical.com/rex/)・[docs の索引](https://www.superlogical.com/rex/docs/)・[検索で見つかった非公式クライアントの例](https://github.com/shuv1337/rex-rune)・[What Is Superlogical?（redock）](https://redock.dev/blog/what-is-superlogical-rex/)

## 2. rex は何をするものか

### 分かったこと

- Ghostty を作った Mitchell Hashimoto の会社 Superlogical の**端末アプリ＋多重化（multiplexer）**。
  標語は「Make any machine in the world feel like `localhost`」
- 端末（シェル・プログラム）は **rex のサーバー**が持ち、アプリ（Mac・iPhone/iPad・Windows（alpha））と CLI は**つなぐだけ**。
  アプリを閉じても、別の端末から開いても、作業はそのまま続く
- 長く動くプロセスと **AI のコーディングエージェント（Claude Code・Codex など）** を、複数のマシンにまたがって扱うことを狙っている
- **rex 自身はコーディングエージェントではない**。エージェントを動かす場所と、エージェントが端末を操る道具を出す
- 無料。アカウント不要。利用の統計も端末の中身も集めない（telemetry なし）。自分のマシンでサーバーを動かせる

出典: [What's Rex](https://www.superlogical.com/rex/docs/what-is-rex)・[公式トップ](https://www.superlogical.com/rex/)・[Privacy & Telemetry](https://www.superlogical.com/rex/docs/reference/privacy)・[wisevoter の記事](https://wisevoter.com/world/2026/12/04/superlogical-opens-rex-terminal-coding-agents)

## 3. 仕組み

### 3.1 構成

**分かったこと**

- 物の階層: **サーバー → セッション（作業のまとまり。Project のようなもの）→ ウィンドウ（タブ）→ ブロック（ペイン）**。どれにも変わらない ID とラベルが付き、CLI・スクリプト・エージェントはそれで指す
- サーバーの動かし方は 3 つ（Linux/FreeBSD）
  - 個人用: 自分のアカウントで動く。`rex` の命令を打つと自動で起動し、最後のセッションと接続が無くなって約 10 秒で止まる
  - 共有: `rex` アカウントで 1 つ。**グループの全員が全セッションを見て打ち込める（利用者の間の隔たりは無い）**
  - ログイン: root のサービスが、つないできた人を確かめ、その人のアカウントのサーバーへ回す（SSH に近い隔たり）
- つなぎ方: 既定は**その機械の Unix socket だけ**。遠くからは SSH（推し。手元の ssh の鍵・設定を使う）か Tailscale
- 制御の API: 引数と結果は JSON。**サーバーが自分の操作を説明する**（`rex api list` / `rex api describe <操作>` で入力・出力の JSON Schema と例。`additionalProperties: false` なので綴りの誤りはエラー）。CLI と Lua は接続先のサーバーの API から動的に作られる
- 状態の保存: サーバーが止まるときに `servers/<id>/snapshot` に書く。**ファイルは 0600・ディレクトリは 0700**

**分かったこと（第三者の記事）**

- サーバーと CLI は Go、Mac のアプリは Swift、端末エンジンは Zig の libghostty（Web 検索の結果の要約にあった記述。どの記事のものかは特定していないので、確度は低い）
- 手元の socket は `~/Library/Application Support/rex/server.sock`。データの流れは `data.connect` の一回限りの ticket で WebSocket（`/api/data`）に上げる。設定の再読み込み・停止・Tailscale の操作は TCP/Tailscale 越しでは 403（手元だけ）（Flavio Copes の記事）

出典: [What's Rex](https://www.superlogical.com/rex/docs/what-is-rex)・[Server Modes](https://www.superlogical.com/rex/docs/linux/server-modes)・[Remote Access](https://www.superlogical.com/rex/docs/linux/remote-access)・[Server API](https://www.superlogical.com/rex/docs/automate/server-api)・[Session Restore](https://www.superlogical.com/rex/docs/features/session-restore)・[A deep dive into Rex（Flavio Copes）](https://flaviocopes.com/rex/)

### 3.2 エージェントの動かし方（端末を操る道具）

**分かったこと**

- エージェントは普通のプログラムとして、どこかのホストのペインで動く。「エージェントは別のエージェントを起動し、見張り、メッセージを送れる」（公式トップ）
- CLI（ほぼすべてに `--json`）
  - `rex run` / `rex split`: 新しいペインで命令を動かす（シェルを通さない）。`--wait` で終わるまで待ち、**命令の終了コードをそのまま返す**
  - `rex wait <ペイン> [--for 10m]`: 動いているペインの終わりを待つ（時間切れも終了コード 1 で、区別できない）
  - `rex capture`: 画面と scrollback（約 64 MiB）を読む。`--trim`・`--unwrap`・`--format html|vt`。全画面の TUI は scrollback が無いので、今の画面だけ
  - `rex send` / `rex send-key`: ペインに打ち込む（Enter は押さない）
  - `rex events --json`: 出来事を 1 行 1 件で流す
  - `rex do <script.lua>`: Lua で出来事に反応する（`rex.on("terminal.child_exited", …)` など。出来事は 1 件ずつ順に渡る）
- **エージェント向けの skill**: `rex skill setup` で、Claude Code・Codex などに 2 つを入れる
  - skill: `rex` の命令といつ使うかを教える。中身は入っている rex から `rex skill show` で取るので、rex を上げれば説明も新しくなる
  - hook（Claude Code・Codex だけ）: セッションの始まりに「rex の中にいること・自分のセッションとペイン（`REX_BLOCK`）」を知らせ、調べる手間とトークンを省く
  - 「ここ」「横に」と言われたら自分のペイン、「フォーカスしているペイン」なら人間が見ているもの、名前なら名前が最優先
  - `--session-naming` を付けると、エージェントがセッションに作業の名前を付ける
- 作業の分け方・並べ方の仕組み（Task のようなもの）は**持たない**。公式の例は Lua の一本道のスクリプト（テスト → Claude Code が直す → Codex が回帰テストを足す → `gh pr create`）

出典: [Shell Scripting](https://www.superlogical.com/rex/docs/automate/shell-scripting)・[Agents](https://www.superlogical.com/rex/docs/automate/agent-skill)・[Lua Events](https://www.superlogical.com/rex/docs/automate/lua-events)・[Events](https://www.superlogical.com/rex/docs/reference/events)・[公式トップ](https://www.superlogical.com/rex/)

### 3.3 状態の持ち方（Program Status Protocol・OSC 7501）

**分かったこと**

- プログラムが端末へエスケープシーケンスで状態を知らせる: `OSC 7501 ; state=…:kind=…:app=…:msg=<base64> ST`
- 状態: `idle` / `working`（`progress` 0〜100 を付けられる）/ `blocked`（`kind` は `permission`・`question`・`auth`）/ `done` / `error` / `clear`
- **記録の寿命の決まり**: 心拍（heartbeat）は要らない。`working`・`blocked` はプロセスの終了か次のシェルのプロンプト（OSC 133 `A`）で消える。
  **`done`・`error` は人間が見るまで残る**（戻ってキーを押したときなど）
- **入れ子**: `id` を `build/test` のようなパスにして、親と子の記録を同時に持てる（親は idle・子は blocked もありうる）。親を clear すると子も消える
- 上限: 1 回 4096 バイト、記録は端末あたり 256 件（あふれたら古いものから捨てる）
- rex の画面: セッションの一覧とタブに印、サイドバーで「作業中・人間待ち・済み」に分ける。Lua では `terminal.program_status_changed`
- 「画面を読むことと、もろい推し量りに代わるもの」（公式トップ）

**分かったこと（第三者の記事）**

- Claude Code は OSC 7501 を本体で出す（holtonma の記事は v2.1.295 以降とする。ccc2 の調べ（`docs/herdr-core-investigation.md`）でも 2.1.318 で確かめ済み）
- holtonma の記事: Claude Code が別ペインの Codex に `rex send` で頼み `rex capture` で答えを読む形は、**全画面の Codex に scrollback が無く答えの一部しか読めない・「終わったか」の判定が画面の文字で誤る**ので失敗した。
  最後は「ペインにはシェルの命令を送り、結果はファイル（`round-N.status.json`）に書かせ、画面は読まない」形に変えた

出典: [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status)・[公式トップ](https://www.superlogical.com/rex/)・[Exploring Rex Part 1（holtonma）](https://holtonma.github.io/posts/exploring-rex-part-1-addressable-panes/)

### 3.4 再開（Session Restore・Program Resume Protocol・OSC 7577）

**分かったこと**

- アプリを開き直すと、セッションは履歴ごと戻る。**サーバーを起動し直すと（更新・再起動）**、セッション・タブ・ペイン・ラベルを戻し、各ペインのプログラムを次のどれかで戻す
  1. プログラムが自分で「戻すときの命令」を報告している（OSC 7577）
  2. 利用者が書いた「見つけ方の決まり（detect）」に合う
  3. どちらでもなければ、前の作業ディレクトリでシェルを開く
- OSC 7577: プログラムが `argv`（base64）・`cwd`・`pid`・`time` を報告する。**ペインごとの乱数の token**（`OSC7577_TOKEN`、最初の環境にだけ置く）で `mac = SHA-256(本文 + ":" + token)` を付ける。
  `cat` したファイルやログ・ssh 先の出力に紛れたシーケンスを弾くため。**環境変数は送れない**（古い・秘密を含むおそれがあるため）
- **信頼の決まり（resume rules）**: 報告は信じず、`init.lua` の決まりで確かめる
  - 命令の頭・許すフラグ（`keep` / `drop` / `refuse`）・ディレクトリ（`rex.match.under`。`..` とシンボリックリンクを確かめる）
  - 組み込み: `claude --resume <uuid>`（44 のフラグを保ち、`--continue` など 12 を落とす。`--print` で動いたものは戻さない）、codex・copilot・crush・gemini・opencode・pi
  - 例: `claude --dangerously-skip-permissions --model opus -c "fix the tests"` は `claude --resume 015d… --dangerously-skip-permissions --model opus` で戻る
- 安全のための決まり
  - **戻すのは 1 回だけ**（落ちる前に一度試していれば、もう試さない）
  - サンドボックスや `sudo` の下のものは戻さない（それ自身だけを戻すと囲いが外れるため）。root/SYSTEM のサーバーは戻さない
  - 前の作業ディレクトリが無ければ戻さない。手で export した環境変数は戻らない
  - **保存した命令は平文**で、秘密を含みうる（暗号化は予定）。ログには命令を書かない
- Claude Code は `rex skill setup` が入れる hook で戻す命令を報告する。同じペイン・同じ会話で戻る

出典: [Session Restore](https://www.superlogical.com/rex/docs/features/session-restore)・[Program Resume Protocol](https://www.superlogical.com/rex/docs/build/program-resume)・[Resume Rules](https://www.superlogical.com/rex/docs/customize/resume-rules)

### 3.5 git・worktree・人間の確認・記憶・権限

**分かったこと**

- **git・worktree**: 公式の文書・トップには出てこない。Flavio Copes の記事も「inline の git diff のレビューは別の道具（T3 Code）の領分で、rex はしない」とする
- **人間の確認**: 正式なレビューの流れは無い。止まったエージェントはタブ・一覧の印・通知（macOS の通知・Dock・音）で知らせる。Lua の `rex.ui.pick` などの問いは、つないだすべての機器に出て、**最初に答えた機器が勝つ**（Flavio Copes の記事）
- **記憶**: エージェントの記憶の仕組みは無い（端末の履歴を持つだけ）
- **権限・セキュリティ**
  - 「つないだ者は、そのサーバーができることを何でもできる」。相手を確かめるのは**つなぎ方だけ**（Unix socket の相手のアカウント・SSH・Tailscale のログイン）。暗黙の HTTP は `--allow-anonymous` が要り「とても危ない」と明記。SSH の鍵などを使う認証・認可は予定
  - 状態のファイルは 0600/0700。telemetry なし

出典: [Remote Access](https://www.superlogical.com/rex/docs/linux/remote-access)・[A deep dive into Rex（Flavio Copes）](https://flaviocopes.com/rex/)・[公式トップ](https://www.superlogical.com/rex/)

### 3.6 推し量ったこと（確かめていない）

- rex のサーバーは、herdr-core（ccc2 の実行基盤）とほぼ同じ役割（端末を持つ常駐・JSON の API・OSC 7501）。違いは**再開（7577 と信頼の決まり）・複数の機器からの接続・Lua** の厚み
- 「端末の層」に留まり、作業の分け方・git・レビュー・記憶は上の道具（エージェント自身や人間のスクリプト）に任せる設計に見える
- Claude Code の「戻す命令」の hook は、会話の ID が変わる（`/clear`・切り替え・分岐）たびに報告し直すものと思われる（7577 の文書の一般の例から。Claude Code の hook の中身は公開されていない）
- 公開の議論（rex のベータの Discord・その MCP）は参加者だけが読めるので、調べていない

## 4. ccc2 と比べる

### 4.1 今の ccc2 のバックエンドの要点（比べる材料）

| 項目 | ccc2 の今（確かめた場所） |
|---|---|
| 端末を持つもの | `ccc2-runtime`（herdr-core）。アプリとは別のプロセスで、アプリだけ終えてもエージェントは続く（`docs/ccc2-app-restart.md`） |
| 状態 | Claude Code の OSC 7501 を herdr-core が記録し、`events.subscribe` でオーケストレーターへ（`orchestrator/runtime.rs`）。親の記録だけを見る |
| 画面で拾う確認 | 状態を報告しない確認（フォルダの信頼・`--add-dir`）は画面を読んで拾う（`scan_prompts`） |
| 会話の続き | Epic Agent は `session_id` の会話の記録があれば `--resume` で続け、無ければ Task Board の handoff から（`launch.rs` の `can_resume`）。Main session は会話を続けず、決まりごと・短期の記憶を渡して起動し直す（`ensure_main`） |
| エージェントが落ちたとき | Epic Agent の端末が終わると、Epic を「失敗（報告をせずに終了）」にする。人間か Main session がやり直すと、上の `--resume` で続ける（`orchestrator/epics.rs`）。自動では起こし直さない |
| 実行基盤とのやり取り | `hello` で世代と操作の名前の一覧を確かめる（`ccc2-rt` の `USED_METHODS`）。形（Schema）までは比べない |
| 環境変数 | 実行基盤に `CLAUDE*`・`ANTHROPIC_*`・`TMUX` などを引き継がない（`ccc2-rt` の `clean_env`） |
| 状態のファイル | `~/.ccc2/accounts/<ID>/` の `board.db`・`chat.db`（会話）・`logs/`（画面のログ）・`mcp/` は 0644、ディレクトリは 0755（2026-12-07 に手元で `ls -l` で確かめた）。`claude/`・`gw/` と中継の設定は 0700/0600 |

### 4.2 取り込めそうなアイデア（推しの順）

#### 1. 実行基盤ごと止まったときの、Epic Agent の自動の起こし直し（1 回だけ）

- **何を取り込むか**: rex の Session Restore の考え方。サーバー（ccc2 では実行基盤）が止まって戻ったら、動いていたエージェントを同じ会話（`--resume`）で戻す。**戻すのは 1 回だけ**、作業ディレクトリが無ければ戻さない
- **ccc2 のどこに効くか**: `orchestrator/epics.rs` の「報告をせずに終了 → 失敗」の分岐。終わった理由が「実行基盤ごと無くなった（Mac の再起動・実行基盤の落ち）」なら、失敗にせず起こし直しの列に入れる。起こし直しは今の `start_epic`（`can_resume` と `resume_prompt`）をそのまま使う。Epic に「自動で起こし直した回数」を持たせる
- **効果**: Mac を再起動したあとに、動いていた Epic を一つずつ「やり直す」手間が無くなる。夜に動かしたまま OS の更新で再起動されても、朝には続いている
- **手間の目安と危うさ**: 中（数日）。危うさは、(a) エージェント自身の不具合で落ちたものを戻すと同じ所で落ち続ける → 1 回だけにし、2 回目は今どおり失敗にする。(b) 「実行基盤ごと無くなった」と「エージェントだけが終わった」の見分け。実行基盤の起動時刻か、終了の知らせ（`Finished`）を受けたかで分けられると推し量るが、確かめていない。(c) 費用（起こし直すたびに会話を読み直す）
- 補足: 再起動のあとに今の ccc2 がどう振る舞うか（失敗になるか、実行中のまま残るか）は実機で確かめていない。取り込む前にまず確かめる

#### 2. アカウントの状態のファイルを 0600 / 0700 にする

- **何を取り込むか**: rex のスナップショットの決まり（ファイル 0600・ディレクトリ 0700）と「保存したものに秘密が入りうる」という扱い
- **ccc2 のどこに効くか**: `~/.ccc2/accounts/<ID>/` の `board.db`（やり取り・handoff）・`chat.db`（会話の全文）・`logs/`（エージェントの画面のログ）・`mcp/`・`main/` など。作るときの権限と、既存のファイルの直し（起動時に 1 回）
- **効果**: 同じ Mac のほかの利用者から、会話・画面のログ（貼られた秘密や顧客の情報を含みうる）が読めないようにする。手元のホームは `drwxr-x---`（グループ staff）なので、今は staff グループの利用者が読める状態と推し量る（ほかの利用者がいるかは確かめていない）
- **手間の目安と危うさ**: 小（1 日以内）。危うさは低い。SQLite の `-wal`・`-shm` も同じ権限にする必要がある。ccc2-mcp・中継など別のプロセスが作るファイルも合わせる

#### 3. Epic Agent が「見える端末」で長く動くプロセスを動かす道具

- **何を取り込むか**: rex の `rex run` / `rex capture` / `rex wait` と、エージェントが「横のペイン」に開発用のサーバーやテストを出す使い方
- **ccc2 のどこに効くか**: `ccc2-mcp` に道具を足す（例: 命令を Epic に紐づいた実行基盤の端末で動かす・画面を読む・終わりを待つ・止める）。実体は今の実行基盤の `terminal.run` / `terminal.read` / `terminal.kill`。画面の Epic の詳細に、その端末を出す。Epic の片付けで必ず止める。`review_request`（web）の「サービスを手元で起動して URL を渡す」はこれで動かす
- **効果**: 今は Bash の `run_in_background` で動かすので、Epic Agent を起こし直すと消え、人間はログを見られない。端末にすれば、起こし直しでも残り、人間がその場でログを見られ、閉じるときに確実に止まる
- **手間の目安と危うさ**: 中〜大（1〜2 週）。危うさ: (a) **権限の抜け道**。ccc2 の道具は `--allowedTools mcp__ccc2` で許しているので、この道具で任意の命令を動かせると Claude Code の Bash の権限確認を通らない。命令を Project の設定で決めたものに限るか、人間の承認を挟む必要がある。(b) 止め忘れ・ポートの衝突。(c) 端末の数の上限

#### 4. 「済み・失敗は人間が見るまで残す」という状態の寿命の決まり

- **何を取り込むか**: OSC 7501 の決まり（`working`・`blocked` はプロセスの終了で消える、`done`・`error` は人間が見るまで残る、心拍は要らない）を、ccc2 の画面と知らせの「未読」の扱いにそろえる
- **ccc2 のどこに効くか**: Main session・Epic Agent の「返答した」「失敗した」の知らせ（`docs/ccc2-notifications-design.md` の出来事 14 など）と、ボードの印。人間がその会話の欄を開いたら消す
- **効果**: 「Main session が返答したのに気づかない」を、通知を鳴らしすぎずに減らせる
- **手間の目安と危うさ**: 小〜中。今の ccc2 が既にどこまで未読を持つかは確かめていない（会話の既読は `chat-read.json` にある）。重なる部分が多ければ見送る

#### 5. 実行基盤とのやり取りの形を、名前だけでなく Schema でも確かめる

- **何を取り込むか**: rex の `rex api describe`（入力・出力の JSON Schema、`additionalProperties: false`）
- **ccc2 のどこに効くか**: `crates/ccc2-runtime/tests/compat.rs` と `ccc2_rt::USED_METHODS`。herdr-core は `hc schema`（OpenRPC）を出せる（`docs/herdr-core-investigation.md`）ので、ccc2 が使う操作の Schema を固定し、変わったらテストで落とす
- **効果**: herdr-core を新しくしたときに、名前が同じで形だけ変わった操作を見落とさない
- **手間の目安と危うさ**: 小。危うさはほぼ無い（テストだけ）。効果も小さい

#### 6. 状態の報告の出所を確かめる（7577 の token の考え方）

- **何を取り込むか**: ペインごとの乱数の token で、報告が本当にそのプログラムから来たかを確かめる考え方
- **ccc2 のどこに効くか**: OSC 7501 の `blocked` を受けて Epic を「要判断」にし、人間に知らせる道（`on_status`）と、画面の文字から確認を見つけて**答えを送る**道（`scan_prompts`）
- **効果**: エージェントが表示したファイルやログに、状態のシーケンスや確認の画面に似た文字が混ざっても、誤って知らせたり答えたりしない
- **手間の目安と危うさ**: 大（Claude Code 側が token を使わないので、ccc2 だけでは 7501 に付けられない）。Claude Code の TUI が道具の出力の生のシーケンスを端末に通すかは分からず、実害があるかも確かめていない。**今は調べるだけ**に留め、画面の文字で答える `scan_prompts` の照合を厳しくしておくのが現実的と推し量る

### 4.3 ccc2 がもう同じことをしているもの

| rex | ccc2 | 理由 |
|---|---|---|
| サーバーが端末を持ち、アプリを閉じても続く | 実行基盤（herdr-core）がエージェントを持ち、「アプリだけ終了」がある | 同じ形 |
| OSC 7501 で状態を受ける（画面を推し量らない） | herdr-core が 7501 を記録し、ccc2 は `events.subscribe` で受ける | 同じ。ccc2 は報告の無い確認だけ画面で拾う |
| 自己説明する API・バージョンの確かめ | `hello` で世代と操作の一覧を確かめる | 名前までは同じ（形はアイデア 5） |
| エージェントに居場所を知らせる hook | 最初の入力と `my_epic` で Epic・作業ディレクトリ・ブランチを渡す | ccc2 は起動する側なので hook が要らない |
| セッションに作業の名前を付ける | Epic の番号とタイトル | 同じ |
| 再開で環境変数を戻さない | `clean_env` で引き継がないものを決め、起動のたびに作り直す | 考え方は同じ |
| `rex capture` | Epic Agent を止めるときに画面のログを残す（`save_screen`） | 近い |
| 止まったエージェントの通知 | macOS の通知・Slack（`docs/ccc2-notifications.md`） | 同じ |
| エージェント同士のやり取り（`rex send`・`capture`） | Task Board と MCP の道具で、構造のあるやり取りにしている | holtonma の記事のとおり、画面を読むやり取りは誤る。ccc2 の形のほうが確か |

### 4.4 合わないもの

| rex | 理由 |
|---|---|
| OSC 7577 と信頼の決まり（resume rules）そのもの | ccc2 はエージェントを自分で起動し、`argv` を毎回自分で組むので、プログラムに「戻す命令」を報告させて確かめる仕組みは要らない。会話の ID は ccc2 が持っている |
| 共有のサーバー（全員が全セッションを見て打てる） | ccc2 はアカウントごとに分けている。隔たりの無い共有は持ち込まない |
| 複数の機器（iPhone など）からつなぐ・Tailscale | ccc2 は Mac のアプリと Slack の通知で足りている。持ち込むなら別の大きな話になる。リモートの Project の実行を作るときには、rex の「既定は手元の socket だけ・遠くは SSH・つなぎ方で相手を確かめる」の方針は参考になる |
| Lua で出来事に反応するスクリプト・テーマ・キーの設定 | ccc2 は使い方を決めて作る道具で、利用者のスクリプトの層は狙いではない |
| 作業の分け方・git・レビュー・記憶 | rex は持たない（ccc2 のほうが上の層） |

## 5. 未確認・分からないこと

- rex のサーバーの中身（ソースが非公開）。サーバーを起動し直したときに scrollback が残るかは文書に無い
- Claude Code の「戻す命令」の hook の中身と、Codex などがまだ報告しない理由
- ベータの Discord とその MCP（参加者だけが読める）の議論
- ccc2 が Mac の再起動のあとにどう振る舞うか（アイデア 1 の前に確かめる）

## 6. 出典

公式（Superlogical）

- https://www.superlogical.com/rex/
- https://www.superlogical.com/rex/docs/ （索引）
- https://www.superlogical.com/rex/docs/what-is-rex
- https://www.superlogical.com/rex/docs/automate/agent-skill
- https://www.superlogical.com/rex/docs/automate/shell-scripting
- https://www.superlogical.com/rex/docs/automate/server-api
- https://www.superlogical.com/rex/docs/automate/lua-events
- https://www.superlogical.com/rex/docs/reference/events
- https://www.superlogical.com/rex/docs/build/program-status
- https://www.superlogical.com/rex/docs/build/program-resume
- https://www.superlogical.com/rex/docs/features/session-restore
- https://www.superlogical.com/rex/docs/customize/resume-rules
- https://www.superlogical.com/rex/docs/linux/server-modes
- https://www.superlogical.com/rex/docs/linux/remote-access

第三者（公式ではない）

- https://flaviocopes.com/rex/ （A deep dive into Rex）
- https://holtonma.github.io/posts/exploring-rex-part-1-addressable-panes/ （Claude Code と Codex を rex のペインでつないだ記録）
- https://redock.dev/blog/what-is-superlogical-rex/ （Web 検索の結果の要約で見た。本文は開いていない）
- https://wisevoter.com/world/2026/12/04/superlogical-opens-rex-terminal-coding-agents （同上）
- 非公式のクライアント: https://github.com/shuv1337/rex-rune ・ https://github.com/philjackson/rexy ・ https://github.com/Unayung/orex ・ https://github.com/egoist/gorex ・ https://github.com/catoncat/rex-zero
