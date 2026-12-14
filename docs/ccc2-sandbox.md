# seatbelt でエージェントを囲む（暗号化 workspace の段 1・Epic #285）

Main session・Epic Agent・MCP の gateway を、macOS の seatbelt（`sandbox-exec`）で囲み、
ほかのアカウントのディレクトリなどを OS の側で読めなくする。設計は [ccc2-secure-workspace.md](ccc2-secure-workspace.md) の 5.2、
試作は [ccc2-secure-workspace-poc.md](ccc2-secure-workspace-poc.md) の 2 章。EDR から見た振る舞いは [ccc2-security.md](ccc2-security.md) の 1.6。

## 1. 入れ方・外し方

`~/.ccc2/config.json` に書く（設定の画面はまだ無い）。

```jsonc
{
  "sandbox": false,            // すべてのアカウントの既定（書かなければ切）
  "accounts": [
    { "id": "work", "sandbox": true },   // このアカウントだけ入れる（書かなければ全体の既定に従う）
    { "id": "home", "sandbox": false }   // 全体を入れても、このアカウントは外す
  ]
}
```

- 効くのは、次に起動する Main session・Epic Agent と、次に起動する gateway から。動いているものは変わらない
  （入れた・外した後は、エージェントを起こし直し、gateway は `ccc2 gateway stop --account <ID>` で止めると次の起動で入れ直される）
- 壊れたときは `sandbox` を false にして（またはアカウントの行を消して）起こし直せば、前の起動に戻る
- 入れたのに `/usr/bin/sandbox-exec` が無い・profile を書けないときは、起動を止めて理由を出す（囲まずに動かさない）

## 2. 何をするか

- 起動のたびに、アカウントの保存場所の `sandbox/main.sb`（Main session）・`sandbox/worker.sb`（Epic Agent・gateway）に profile を書き直す（所有者だけが読める）
- Main・Epic Agent: `ccc2 exec … -- /usr/bin/sandbox-exec -f <profile> claude …`。`ccc2 exec`（API の中継・secret の受け渡し）は sandbox の外に残し、claude から下だけを囲む
- gateway: `sandbox-exec -f worker.sb ccc2 gateway serve --account <ID>`。gateway が起こす stdio の MCP サーバーも中に入る
- claude が起こすもの（ccc2-mcp・plugin の MCP・`ccc2 statusline`・Bash のコマンド・claude daemon）は、子として sandbox を引き継ぐ。
  `setsid` などで切り離しても sandbox は外れない
- profile の中身は `ccc2 sandbox profile --account <ID> [--role main|worker]` で見られる（ファイルには書かない）

### 2.1 profile（既定は許し、守る場所と抜け道だけを止める）

| 止めるもの | 規則 | 理由 |
|---|---|---|
| ほかのアカウントのディレクトリ全体（`<root>/accounts/<ほか>/`） | `file-read*`・`file-write*`・`network-outbound`（unix socket）。`accounts` そのものの一覧は読める | 会話の記録・chat.db・画面のログ・将来の workspace と暗号化イメージ。リンク経由でも実体のパスで止まる |
| Keeper Commander の設定（`~/Library/Application Support/.keeper/`） | `file-read*`・`file-write*` | persistent login のトークンで鍵を取り出せる |
| 生のディスクのデバイス（`/dev/r?disk[0-9]…`） | `file-read*`・`file-write*` | マウントしたイメージの復号されたブロックを読める |
| DiskArbitration | `mach-lookup` の `com.apple.DiskArbitration.diskarbitrationd` | `diskutil unmount` で外す妨害 |
| ボリュームを外すこと（段 2・Epic #286） | `file-unmount` | 自分の workspace も。`hdiutil detach` はボリュームだけを外し、復号されたデバイスを残しうる |
| 自分のアカウントの暗号化イメージ・状態・頼み（段 2） | `workspace.sparsebundle/` は `file-read*`・`file-write*`、`workspace.json`・`workspace.request` は `file-write*` | イメージを壊す・写す、Agent からマウントを頼むこと（[ccc2-workspace.md](ccc2-workspace.md) 6 章） |
| 自分のアカウントの実行基盤の socket（`rt/`） | `network-outbound` | sandbox の外で新しい端末を起こせる |
| `open`・`osascript`・`launchctl`・`crontab`・`at` | `process-exec` | sandbox の外で動くものに頼む道具 |
| LaunchServices で開く | `lsopen` | `/usr/bin/open` を使わず API を直接呼ぶもの |
| Apple Events | `appleevent-send`、`mach-lookup` の `com.apple.coreservices.appleevents` | ほかのアプリに頼む |
| launchd のジョブ | `job-creation` | `launchctl submit`・`bootstrap` に当たる操作 |
| `~/Library/LaunchAgents` への書き込み | `file-write*` | 次のログインで sandbox の外で動く |

止めないもの: 自分のアカウントのディレクトリ（Task Board・worktree・会話の記録・workspace）、Project と共有するディレクトリ、
`~/.ccc2` の直下（config.json・levels.json・exchange.db・plugins）、git・ネットワーク・Keychain・localhost・ほかの unix socket（ghtkn の agent など）。

### 2.2 Main session だけの例外（peer_overview など）

Main session の profile には、`can_read` で読めるレベル（自分以下）の相手の `board.db`・`board.db-wal`・`board.db-shm` を
**読むことだけ**を許す（と、そのディレクトリの属性を見ること）。書き込みは許さない。会話の記録・chat.db・workspace・画面のログは止めたまま。
レベルは ccc2 が起動のときに固定した `levels.json`（ccc2-mcp の peers と同じ）。Epic Agent と gateway には例外を入れない。

SQLite の WAL は、読むだけでも -wal・-shm が無ければ作ろうとする。相手の ccc2 が Task Board を閉じていて -wal が無いときは、
sandbox の中では作れないので、`Board::open_read_only` は本体だけを読む形（`immutable=1`）に切り替える
（閉じるときに -wal は本体へ書き戻されるので、本体だけで最新）。

## 3. 抜け道の確かめ（2026-12-14・macOS 26.7.3）

| 抜け道 | 結果 |
|---|---|
| `/usr/bin/open` | `process-exec` で止まる |
| `/usr/bin/open` を写して動かす | 写したものは macOS が殺す（`SIGKILL`。Apple の署名のある実行ファイルを写すと動かない） |
| LaunchServices の `LSOpenCFURLRef` を ctypes で直接呼ぶ（自作のプログラムの代わり） | `(deny lsopen)` で止まる（-54）。`com.apple.coreservices.*` の `mach-lookup` を止めても止まる（-10661）が、ほかへの影響が読めないので使わない |
| `osascript`（Apple Events） | `process-exec` で止まる。`appleevent-send` と `com.apple.coreservices.appleevents` の `mach-lookup` を止めると、Finder 宛ての Apple Event は届かずに止まったまま返らない（TCC の確認は出ない） |
| `launchctl submit`・`launchctl bootstrap gui/<uid>` | `job-creation` だけでも止まる（`launchctl` の起動を許した試しで、どちらも失敗し、ジョブは登録されなかった） |
| `diskutil` | DiskArbitration の `mach-lookup` で止まる（`diskutil info /` も失敗する） |
| 入れ子の `sandbox-exec` で緩める | `sandbox_apply: Operation not permitted` |
| 実行基盤の socket | `network-outbound` で止まる |

### 3.1 残るすき間

- claude daemon: claude が起こす daemon は sandbox を引き継ぐ。ただし、**sandbox を入れる前から動いている daemon**（同じアカウントの、囲まずに起動した claude が起こしたもの）があると、
  囲んだ claude の会話がそこへ移ったときは sandbox の外で続く。入れるときは、そのアカウントのエージェントをすべて起こし直す
  （残った daemon の止め方は docs/ccc2-daemon-auth.md の 4 章）
- sandbox の外で動く同じ利用者のプロセス（ほかのアプリ・人間の端末・ccc2 の GUI）への頼みごとは、上に書いた口しか止めていない。
  例えば、エージェントがシェルの設定（`~/.zshrc` など）に書けば、人間が次に開く端末で sandbox の外で動く。
  Mach の口や XPC のサービスを使う、上に無い頼み方は網羅していない
- `open` で外のブラウザを開けないので、claude が直接つなぐ MCP サーバー（gateway を通さないもの）の OAuth の同意は、
  画面に出る URL を人間が開く。gateway の同意は今までどおり ccc2 の画面から行う
- 自分のアカウントの中（ほかの Epic の worktree・会話の記録）は止めない（アカウントの間の仕切りが目的）
- seatbelt は Apple が非推奨としている。動かなくなったら設定で外す

## 4. 普段の作業が動くかの確かめ

`scripts/sandbox-check/check.py` が、`ccc2 sandbox profile` と同じ profile の下で順に試す（中身は出さず、成否だけを出す）。
囲まれたエージェントの中からは入れ子の sandbox-exec が使えないので、囲んでいない端末から動かす。

```
python3 -I scripts/sandbox-check/check.py --ccc2 target/debug/ccc2 --account <ID> --work tmp/sb-check --network --cargo
```

2026-12-14 の結果（アカウント 1 つ・レベル B・gateway を使う。ほかに 2 アカウント）: **90/90 が期待どおり**（`--network --cargo`）。

| 分け | 確かめたこと |
|---|---|
| 止まる（Main・Epic Agent の両方） | ほかのアカウントの一覧・chat.db・board.db・logs・claude/ を開く、workspace の置き場所を作る、リンク経由、`.keeper/`、`/dev/disk0`、`diskutil info`、実行基盤の socket、`open`、LSOpen の直接の呼び出し、`osascript`、`launchctl submit`、`crontab`、`~/Library/LaunchAgents` への書き込み、入れ子の sandbox-exec |
| 動く | 自分の board.db、git（status・log・worktree list・init・commit）、Python・pipe・localhost の TCP、node、uv・pnpm、unix socket、Keychain の一覧、`df`・`hdiutil info`、`claude --version`、ccc2-mcp の tools/list（Epic Agent 12 個・Main 56 個）、gateway の status（制御の socket）と HTTP の口、`cargo test -p ccc2-perm`、`uv sync`・`pnpm install`（依存なしの試しの project。ネットワークを使う）、`gh api`（ghtkn 経由の読み取り） |
| Main の例外（架空のアカウント hi=A・lo=B） | hi の Main は ccc2-mcp の peer_overview で lo を読める（lo の Task Board が閉じているとき・開いているときの両方）。lo の board.db には書けず、chat.db は開けない。hi の Epic Agent は lo の board.db を読めない。lo の Main は hi を読めない |
| gateway | 架空のアカウントで `ccc2 gateway serve` を sandbox の中で起動し、status に答えた |

確かめていないこと: 本物の claude の会話（Main・Epic Agent）を囲んだ状態で長く動かすこと、gateway の先の plugin の MCP の道具を呼ぶこと
（このアカウントの plugin の MCP は同意待ちだった）。これは人間が 1 つのアカウントで入れて確かめる（5 章）。

## 5. 1 つのアカウントで試す手順（人間）

1. アプリを作り直す（`just install`）
2. `~/.ccc2/config.json` の試すアカウント（推し: レベル B で gateway を使うアカウント）に `"sandbox": true` を書く
3. そのアカウントの gateway を止め（`ccc2 gateway stop --account <ID>`）、Main session と Epic Agent を起こし直す。
   残った claude daemon があれば止める（3.1）
4. 確かめる:
   - 試しの Epic を 1 つ作り、Epic Agent に「`ls ~/.ccc2/accounts/<ほかの ID>` が Operation not permitted になること」と、
     普段の作業（ブランチでの編集・コミット、`cargo test` などのテスト、uv・pnpm、Task Board への報告、gateway の plugin の MCP の道具）をさせる
   - Main session で Task Board の道具（board_overview など）が動くこと。上のレベルのアカウントで試すときは peer_overview も
   - 囲んでいない端末から `scripts/sandbox-check/check.py` を流す
5. 何日か普段どおりに使い、困ったことが無ければ全体の既定（`"sandbox": true`）にする。困ったら `"sandbox": false` にして起こし直す
