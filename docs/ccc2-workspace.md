# アカウントの workspace（暗号化 workspace の段 2〜4・Epic #286・#288）

設計と脅威のモデルは [ccc2-secure-workspace.md](ccc2-secure-workspace.md)、sandbox は [ccc2-sandbox.md](ccc2-sandbox.md)。
ここは、作ったものの使い方と作りの記録。コードは `crates/ccc2/src/account_ws/`（開け閉めの決め方は `policy.rs`）と
`crates/ccc2/src/orchestrator/workspace.rs`。

## 1. 入れ方

config.json のアカウントに `workspace` を書いたアカウントだけに作る（書かなければ今までどおり何も作らない）。

```json
{
  "id": "work-a",
  "level": "A",
  "workspace": {
    "grace_min": 30,
    "hard_limit_hours": 8,
    "size_gb": 100,
    "key_source": { "kind": "keeper" }
  }
}
```

| 項目 | 意味（既定） |
|---|---|
| `enabled` | 使うか（`true`）。`false` にすると、作ったものを残したまま使わない |
| `grace_min` | 使い手が 0 になってから閉じるまでの分（30。F311 grace）。段 2 の名前 `auto_unmount_min` も読む |
| `hard_limit_hours` | ハードリミット: Keeper にログインした時刻からこの時間で、使い手がいても強制で閉じる（8。F311 hard。0 なら無し） |
| `size_gb` | 暗号化イメージの大きさの上限（100。使った分だけ増える） |
| `key_source` | 鍵の取り出し先。`{"kind": "keeper"}`（既定）か `{"kind": "kms", …}`（段 5。いまは「まだ作っていません」で失敗する） |
| `key_source.record` | Keeper のレコードの UID（書かなければ、最初に作るときに ccc2 が作り、`workspace.json` に覚える） |
| `key_source.command` | keeper の実行ファイル（書かなければ PATH から探す） |

段 2 の `on_lock`（画面のロックの扱い）は外した。書いてあっても読み飛ばす（画面のロックでは何も変えない。2.2）。

Epic ごとの「workspace を使う」の印は 4 章。

置き場所（アカウントの保存場所 `~/.ccc2/accounts/<ID>/` の下）:

| パス | 中身 |
|---|---|
| `workspace/` | 作業の場所。A・S はマウント先（閉じている間は空で、書けない 0500）。B は普通のディレクトリ（0700） |
| `workspace.sparsebundle/` | A・S だけ。AES-256 の APFS sparsebundle |
| `workspace.json` | 使い手（人間が開いているか・使っている Agent）・Keeper にログインした時刻・使い手が 0 になった時刻・鍵のレコードの UID・ログイン待ちか・最後の操作の結果・開け閉めの回数と時間（秘密は入れない） |
| `workspace.request` | コマンド・画面から本体への頼み（`open`・`finder`・`close`・`force-close`。本体が読んだら消す） |

起動のときの権限の直し（`restrict_data_root`）は `workspace/` の中をたどらない。

## 2. 開け閉めの決め方（段 3・4。人間の要求 12-14・F311）

workspace が開いている状態を、Epic Agent の活動にそろえる（セマフォのように使い手の数で決める）。画面のロックそのものはきっかけにしない。
今の ccc2 では Epic Agent はスリープで止まり、画面のロックでは動き続けるので、workspace もそれに合わせる。

### 2.1 開いているのは、次のすべてが成り立つ間だけ

- 使い手が 1 人以上いる。使い手は次の 2 種類:
  - Epic Agent: 「workspace を使う」の印（4 章）のある、実行中の Epic の Agent が動いている間（F311 lease=flag・active=running）。
    数え方はスリープの止め（[ccc2-keep-awake.md](ccc2-keep-awake.md) 2 章）と同じで、作業中か裏の作業を待っている間。
    相談・確認待ち・人間の答え待ち・止めた Agent は数えない
  - 人間: 画面の「Finder で開く」・`ccc2 workspace open`・`mount` で開いてから、「閉じる」・`close` までの間
- ハードリミットの時刻（Keeper にログインした時刻＋8 時間）を過ぎていない
- Keeper のセッションが生きている（Keeper で鍵を取り出す A・S）
- ccc2 が動いていて、スリープしていない

本体は 5 秒ごとに使い手を数えて決める（`policy::decide`。人間の頼み・スリープは、その場で）。

### 2.2 閉じるきっかけ

| きっかけ | 閉じ方 | keeper shell | Agent への知らせ |
|---|---|---|---|
| 使い手が 0 になって 30 分（全 Epic の終了もここ） | ふつう（`hdiutil detach`。使っているプロセスがあれば閉じず、名前を記録に出してやり直す） | 残す（次はログインなしで開ける） | 無し（使い手がいない） |
| 人間の「閉じる」・`close` | 人間の分を終える。ほかに使い手（Agent）がいなければ、すぐにふつうに閉じる。いれば開いたまま | 残す | 無し |
| 人間の `close --force` | 強制（`hdiutil detach -force`） | 残す | あり |
| ハードリミットの時刻 | 強制 | 終える | あり |
| Keeper のセッション切れ（keeper shell が終わった・`Not logged in>` に戻った・鍵の取り出しでセッション切れ） | 強制 | 終える | あり |
| スリープ | 強制。直前の通知（`IORegisterForSystemPower` の `kIOMessageSystemWillSleep`）の中で済ませてから、スリープを許す | 終える | あり（起きた後に届く） |
| ccc2 の終了（⌘Q も「アプリだけ終了」も）・アカウントの画面を閉じる | 強制 | 終える | あり（送信待ちに入れる。次に ccc2 が動いたときに届く） |
| 画面のロック | **何も変えない** | — | — |

- 強制で閉じたときは、そのとき使っていた Epic Agent に `[ccc] workspace（<パス>）を、<理由>のため強制で閉じました。再び開くには人間の Keeper のログインが要ります…` を送り、
  その Epic のやり取りに記録（`ccc` の知らせ）を残す。人間を使い手から外す（人間がまた開くまで数えない）
- 強制で閉じた後も Agent が動いていれば、使い手がいるので 2.3 で開き直そうとする（ログインの欄が出る）
- 閉じた後のマウント先は空のディレクトリ（0500）。Agent からは「workspace が無い」ように見える

### 2.3 開くきっかけ

- 使い手が現れたとき（0 → 1 以上。閉じている間に使い手がいるとき）
  - keeper shell がログインしたままなら、ログインなしで鍵を取り出して開く
  - ログインしていなければ、画面に「Keeper にログインしてください」の欄を出す（3.1）。**画面がロック中なら、人間がいないので出さずに待つ**
    （記録に 1 回出す。ロックが外れた次の回に出す）。その間、Agent には workspace が無いように見える
  - ログインの欄を「やめる」か、10 分ログインが無ければやめ、使い手がいったん 0 になるか人間が頼むまで出し直さない
- 人間の「Finder で開く」・`open`・`mount`（人間を使い手にする。Finder で開くのは「Finder で開く」・`open` だけ）

### 2.4 状態の表

| 状態 | workspace | keeper shell | 次 |
|---|---|---|---|
| 使い手なし・閉じている | 外れている（空・0500） | 無いか、ログインしたまま | 使い手が現れたら開く |
| 使い手あり・ログイン待ち | 外れている | ログインの欄を出している（ロック中は出さずに待つ） | ログインしたら開く。10 分でやめる |
| 使い手あり・開いている | マウント | ログインしたまま | 使い手 0 で猶予へ。ハードリミット・セッション切れ・スリープ・終了で強制で閉じる |
| 使い手 0・猶予の間（30 分） | マウント | ログインしたまま | 使い手が戻れば数え直す。30 分で閉じる |
| ハードリミットの後 | 外れている | 終えた | 使い手がいれば、ログインの欄を出す |

### 2.5 開け閉めの頻度と時間

- 開け閉めは使い手の数でしか起きないので、頻度は「Epic Agent が動き始める・止まって 30 分たつ」回数と、人間の開け閉めの回数で決まる。
  Agent が相談・確認待ちになっても、30 分以内に作業に戻れば閉じない。見込み: 1 日の作業で開く 2〜6 回・閉じる 2〜6 回（作業の合間が 30 分を超えるたびに 1 回）。
  これに、ハードリミット（8 時間に 1 回）とスリープ・終了が足される
- 1 回の時間（12-14 の実測。8 章）: attach 約 0.5 秒、detach 約 0.2 秒（書いた直後・sync の後・置いた後・`-force` のどれも 0.16〜0.29 秒）。
  鍵の取り出し（keeper shell の `get`）は別に数秒。**頻繁に開け閉めしても負荷は問題にならない**（1 日 10 回でも合わせて 10 秒に届かない）。
  10.8 秒かかった 1 回は、試験の特別な場面だった（2.6）
- 本体は回数と最後の時間を `workspace.json` の `stats` に記録し、`ccc2 workspace status` で出す

### 2.6 detach が 10.8 秒かかった件

**結論: ふだんの detach は約 0.2 秒。10.8 秒は試験の特別な場面で起きたもので、開け閉めの負荷の心配は要らない。**

- 10.8 秒は `cargo test -p ccc2 account_ws -- --ignored` の 1 回。`Ws::close` の時計は `lsof` の後から detach が返るまでなので、hdiutil の時間。
  そのときは、イメージを作った直後の最初のマウントで、作業ディレクトリをマウント先にしていた `sleep` を kill した直後の detach だった
- measure.py（12-14・5 回ずつ。8 章）では、書いた直後（50 MB）・sync の後・3 秒置いた後・`-force` のどれも 0.15〜0.29 秒で、
  hdiutil が待ってやり直した行も出なかった。したがって、書き出し・fseventsd・Spotlight が毎回の detach を遅らせているのではない
- 見当（確かめていない）: kill した直後のプロセスの参照がまだ片付いておらず、hdiutil が busy で待ってやり直した（約 10 秒はこの繰り返しの長さに近い）。
  ccc2 では、使っているプロセスがいれば外さない（`lsof` で確かめる）ので、同じ場面はほぼ起きない。起きても、下の 3 で画面や判定は止まらない

短くする手（12-14 に人間が決めた。F312 D3。実測を見て、残りもここで決めた）:

| 手 | 中身 | 決めたこと |
|---|---|---|
| 1. detach の前に sync | `libc::sync()` で書き出してから detach | **入れない。** 書いた直後でも 0.18 秒で、sync の後（0.16 秒）と差が無い |
| 2. Spotlight の印 | マウントするたびに、根に `.metadata_never_index` を置く（`account_ws::quiet_volume`。無ければ作る。置けなくてもマウントは続ける） | 入れた。置けることを measure.py で確かめた（印の後の detach は 0.21 秒で、時間の差は見えない） |
| 2'. fseventsd の印 | 根に `.fseventsd/no_log` を置く | **やめた。** マウントした直後に fseventsd（root）が `.fseventsd/` を作るので、利用者の権限では書けない（12-14 の measure.py の 1 回目で PermissionError）。`hdiutil create -srcfolder`（no_log を入れたフォルダから作る）も試したが、`-size`・`-type SPARSEBUNDLE`・`-encryption` と合わせると create が失敗した（exit 1）。案（試していない）: `-srcfolder` と `-format UDSB` で作ってから `hdiutil resize -size 100g` で広げる。detach は既に速いので、要らないと見ている |
| 3. detach を別のスレッドで | ふつうに閉じる（使い手 0 で 30 分・人間の「閉じる」）の `hdiutil detach` を別のスレッドで流し、結果は次の回に受け取って記録に出す（detach の秒数も）。その間は開く・閉じるを決め直さない。強制で閉じる（`-force`）はその場で行う（スリープ・終了は閉じてから進むため） | 入れた |
| 4. やり直しの回数を見る | `-quiet` をやめて「retrying」の行を数え、記録に出す | **入れない。** 実測でやり直しは出ず、detach の秒数は 3 で記録に出るので、遅いときはそこで分かる |

`scripts/workspace-check/measure.py` は、書いた直後・sync の後・置いた後・`-force`・Spotlight の印を置いた後の detach を分けて測り、
やり直しの行も数える。1 つの段が失敗しても続け、最後にマウントを外してイメージを消す（`hdiutil info` に残っていないかも出す）。

## 3. 流れ

### 3.1 開く（A・S。Keeper から鍵を取り出す）

1. 本体（アカウントごとのオーケストレーター）が、使い手が現れたこと（2.1）か、人間の頼み（`workspace.request`）を見つける。
   keeper shell がログインしたままなら、3・4 を飛ばしてログインなしで鍵を取り出す
2. keeper shell が動いていなければ、実行基盤の端末「keeper」で `keeper shell` を起こす（sandbox の外。Keeper の設定を読むため）
3. 画面の最後の行が `Not logged in>` か、ログインの途中の問いなら、画面の上に「Keeper にログインしてください」の欄を出す（画面がロック中なら出さずに待つ。2.3）。
   欄には keeper shell の画面と、打ち込む欄（`login <メール>`・選択肢・SSO のトークン）と「やめる」がある。10 分待ってログインが無ければやめ、
   使い手がいったん 0 になるか人間が頼むまで出し直さない
4. プロンプト（`My Vault>` など）になったら、欄を消して画面の読み直しを止め、ログインした時刻（ハードリミットの起点）を `workspace.json` に覚えて、次を打ち込む:
   - レコードが無ければ `record-add -t ccc2-workspace-<ID> -rt login` に、password の欄を `$GEN:rand,64` にする指定を付ける（値は Commander が作る。応答の UID を `workspace.json` に覚える）
   - `get <UID> --format password` → 応答の 1 行（空白なし・32 文字以上）を鍵として受け取る → `clear` で画面を消す
5. `hdiutil create -encryption AES-256 -stdinpass`（初回だけ）→ `hdiutil attach -stdinpass -nobrowse -owners on -mountpoint …/workspace`。
   鍵は NUL で終えて標準入力に流し、すぐ 0 で上書きして捨てる。マウント先の根は 0700

応答の切り出し（`keeper.rs`）: 打ち込んだ行（「プロンプト＋コマンド」）の次から、同じプロンプトがまた出るまでを応答とみなす。
応答が鍵の形でなければ（エラー文など）、中身を出さずに「鍵の形ではありません（n 行）」で失敗する。時間切れのときにプロンプトが
ログインしていない形なら、セッションが切れたとみなしてログインを待つ。

### 3.2 スリープ・終了・ハードリミットで強制で閉じる

- スリープ: `session_watch.rs` が IOKit の `IORegisterForSystemPower` を専用のスレッド（CFRunLoop）で受ける。`kIOMessageSystemWillSleep` が来たら、
  その場で workspace を使うすべてのアカウントの keeper shell を終え（実行基盤の端末を kill）、`hdiutil detach -force` してから `IOAllowPowerChange` で
  スリープを許す（OS は最大 30 秒待つ）。何もしない時間の後のスリープの問い合わせ（`kIOMessageCanSystemSleep`）は断らない（止めるのは 6 章の assertion）。
  取りこぼしの備えに、壁の時計とスリープの間は進まない時計の進みの差（30 秒以上）でも起きた後に知り、同じく強制で閉じる。
  アカウントごとのオーケストレーターは、スリープの番号の変わりを見て、使っていた Agent に知らせる
- ccc2 の終了: 終了の処理の中で、同じく全部を強制で閉じる（`account_ws::close_all`）。オーケストレーターも終わるときに強制で閉じ、Agent への知らせを送信待ちに入れる
- 前の回の ccc2 が落ちて keeper shell が残っていれば、つながった最初の回に終える。そのとき `workspace.json` にログインの時刻が残っていれば、
  セッション切れとして強制で閉じる（落ちた後にマウントが残っていても閉じる）

### 3.3 B（暗号化しない）

開くのはディレクトリを作るだけ、閉じるものは無い（「外すものはありません」）。使い手の数え方・人間の口・Agent への渡し方・sandbox の扱いは A・S と同じ。
Keeper を使わないので、ハードリミット・セッション切れは無い。

## 4. Agent への渡し方（段 3）

Epic ごとに「workspace を使う」の印（Task Board の `epics.workspace`）を付ける。印の無い Epic には何も渡さない。

| 付け外し | 口 |
|---|---|
| Main の道具 | `epic_create`・`epic_update` の引数 `workspace`（boolean） |
| 画面 | Epic の詳細の「自動マージ」の下の「workspace」の切り替え（workspace を使う設定のアカウントだけ）。変えると Main に知らせる |
| 見る | `my_epic`・`epic_get` に「workspace: 使う」の行 |

印があり、アカウントが workspace を使う設定のときだけ、Epic Agent の起動（`launch::worker`）で次を渡す。印を変えたら、次に Epic Agent を起動するときから効く。

- `--add-dir <workspace のパス>`（毎回の確認を出さない。信頼済みのディレクトリにも足す）
- 環境変数 `CCC2_WORKSPACE`（claude と、report_done の確かめをする ccc2-mcp に）
- 役割の説明の節「Account workspace」: 場所、開け閉めの決め方（作業中は使い手として数えられて開く。相談・確認待ちの間は数えない）、
  閉じているときは「workspace が無い」として回り道をせず、`ccc2 workspace status` で確かめ、閉じたままなら ask で人間に頼む、
  中身とそこから作ったデータを worktree・Project・共有するディレクトリ・git に写さない（リンクも置かない）、成果物は workspace の中に置き
  `artifact_add` に workspace のパスで記録する、コードに絶対パスを書かず `CCC2_WORKSPACE` を使う、強制で閉じた知らせが来たら止めて handoff を書いて待つ

sandbox（9 章）: 印の無い Epic の Agent は、自分のアカウントの workspace も読めない・書けない profile（`worker-nows.sb`）で起動する。
MCP の gateway（アカウントの常駐。どの Epic から頼まれたか分からない）も同じ profile。Main session は今のまま（読み書きできる。
ただし使い手には数えないので、閉じていることがある）。

git に入れない確かめ（`crates/ccc2-mcp/src/tools/workspace_guard.rs`）: 印のある Epic の Agent の `report_done` で、worktree の差分
（基準のコミットからの追加・変更と、git に入れていないファイル。.gitignore で外したものは除く）の中に、workspace のファイルと同じ中身のものか、
workspace を指すシンボリックリンクがあれば、ファイルの対を示して断る。大きさ・64 ビットのハッシュで絞ってから、バイト列を直接比べる。
上限: 1 ファイル 64 MiB を越えるもの・16 バイト未満のもの・workspace の 20,000 個目より後は比べない（飛ばした数を返答に出す）。
workspace が閉じているときは中身を比べられない旨を添えて通す（リンクは確かめる）。中身を変えて写したもの（抜き出し・要約）は見つけられない

## 5. 人間の口（段 4）

### 5.1 画面

workspace を使う設定のアカウントの画面のヘッダーに、札と 2 つのボタンを出す。

- 札「workspace: 開いている・使い手 2・残り 7 時間 12 分」（閉じている・ログイン待ち）。マウスを重ねると、場所・使い手（人間・epic-3 など）・
  Keeper のログインの有無・ハードリミットの時刻と残り・使い手が 0 のときに閉じる時刻が出る
- 「Finder で開く」: 人間を使い手にして開き、Finder で見せる（`open <マウント先>`。`-nobrowse` なのでサイドバーには出ないが、普通に出し入れできる）。
  ここから Google Drive へのバックアップなどのデータの出し入れをする。閉じ忘れても、ハードリミットで閉じる
- 「閉じる」（開いているか、人間が使い手のとき）: 人間の分を終える。ほかに使い手（Agent）がいなければ、すぐに閉じる
- Keeper のログインを待つ間は、今までどおりログインの欄（keeper shell の画面と打ち込む欄・「やめる」）を出す

### 5.2 コマンド

```
ccc2 workspace status [--account <ID>]
ccc2 workspace open   [--account <ID>] [--wait <秒>]     人間を使い手にして開き、Finder で見せる
ccc2 workspace mount  [--account <ID>] [--wait <秒>]     人間を使い手にして開く（Finder は開かない。既定 120 秒待つ）
ccc2 workspace close  [--account <ID>] [--force]         人間の分を終える（umount も同じ）
```

- `--account` が無ければ `CCC2_ACCOUNT`、それも無ければ `default_account`
- `open`・`mount`: 本体（ccc2 の画面）に `workspace.request` で頼み、結果（`workspace.json` の最後の操作）を待つ。
  Keeper にログインしていなければ「Keeper にログインしてください」と出る（画面の欄でログインすると、続けて開く）。B はその場で作る
- `close`: 本体に頼む。ほかに使い手（Agent）がいれば「Agent（epic-3）が使っているので開いたまま」と返す。`--force` で強制で閉じ、Agent に知らせる。
  本体が 30 秒受け取らなければ（ccc2 が動いていない）、その場で `hdiutil detach` する
- `status`: 開いているか・使い手・使っているプロセス・閉じる時刻・Keeper のログインとハードリミットまでの残り・開け閉めの回数と最後の時間・最後の操作
- sandbox の中（Agent）からは `open`・`mount`・`close` できない（`workspace.request` に書けない。9 章）。`status` は読める

## 6. スリープの止め（F311 nosleep）

電源につないでいて workspace の使い手がいる間、ccc2 は macOS に「操作が無くてもスリープしない」ように頼む
（IOPMAssertion の `PreventUserIdleSystemSleep`。`caffeinate -i` と同じ。[ccc2-keep-awake.md](ccc2-keep-awake.md)）。

- 電源は `IOPSGetProvidingPowerSourceType` が `AC Power` かで見る（読めなければ、つないでいるとみなす）。電池のときは workspace の使い手では止めない
- 画面のロック・画面を暗くすることには触れない（`PreventUserIdleDisplaySleep` は使わない）。会社の決まりの画面ロックは今までどおり効く
- 使い手が 0 になったら外す。Epic Agent が動いている間の止め（Epic #214。電源に関わらず）は今までどおり
- 蓋を閉じたとき・メニューの「スリープ」は防げない。そのときは 3.2 のとおり強制で閉じる

## 7. 秘密の扱い

- 鍵は `Secret`（`Debug` に中身を出さない・捨てるときに 0 で上書き）に入れ、hdiutil の標準入力にだけ渡す。コマンドライン・環境変数・
  ログ・エラー文・`workspace.json` に出さない
- keeper shell の画面の文字（鍵を含む）は、読んだら 0 で上書きして捨てる。画面に出すのはログインを待つ間だけ。鍵を読む前に欄を消し、
  共有の状態に残った画面も捨てる。Epic Agent の画面のログ（`logs/epic-<ID>.txt`）のような保存はしない
- 残るもの: 実行基盤（ccc2-runtime）の端末の履歴のメモリ（keeper shell を終えると消える）、hdiutil・実行基盤との受け渡しの途中のバッファ。
  実行基盤の socket には sandbox の中の Agent はつなげない（段 1）。sandbox を入れていないアカウントの Agent は、同じ利用者として
  実行基盤につなぎ、ログインしたままの keeper shell に打ち込めてしまう。A・S のアカウントで workspace を使うなら、すべてのアカウントで sandbox を入れる
- 偽の keeper（架空の鍵）で画面の流れを動かし、画面の画像・ログ・試験用の保存場所のファイルに鍵の文字が無いことを確かめた（8 章）

## 5. 確かめの記録（2026-12-14・macOS 26.7.3）

| 確かめ | 結果 |
|---|---|
| 単体テスト（`cargo test -p ccc2 account_ws`） | 20 件（設定の読み方・B の口・頼みの印・hdiutil info と lsof の読み方・keeper shell の応答の切り出し〔ログインしていないと何も打たない・エラー文を鍵にしない・$GEN で作らせる〕） |
| 実物の hdiutil（`cargo test -p ccc2 account_ws -- --ignored`） | 作る→書く→使用中（`sleep` の作業ディレクトリ）は外さず名前を示す→Agent 作業中は外さない→31 分前の最後の使用で自動で外れる→デバイスが残らない→外した後は書けない→違う鍵は失敗→取り出し直して中身が戻る→状態のファイルに鍵が無い |
| `scripts/workspace-check/check.py`（架空のアカウント hi=A・lo=B） | 41/41。6 章 |
| 偽の keeper で画面の流れ（`.shared/e286/smoke.sh`） | ログイン待ちの欄が出る→`login` を打つ→レコードを作って鍵を取り出し、イメージを作ってマウント→ccc2 の終了で keeper shell を終えて外す。鍵の文字は画像・ログ・ファイルに無い |
| 本物の Keeper（人間の SSO のログイン。12-14） | 想定どおり。SSO のログイン→$GEN でレコードを作る→鍵の取り出し→マウント→status→umount→ログインなしで再マウント。⌘Q で keeper shell が終わって外れ、起動し直した後はログインを求められた。画面のロックでも keeper shell が終わって外れた（このときはロックで終える作り。その後、既定を「ロックでは終えない」に変えた。変えた後の動きは本物の Keeper では試していない） |
| ロックの扱い（`session_watch` の単体テスト） | 既定ではロックで終えず、`end` ならロックで終える。スリープはいつも終える。ロックとスリープを別に数える |

## 8. 確かめの記録

2026-12-14・macOS 26.7.3。段 2 の記録は git の履歴（Epic #286 の版のこの章）。

| 確かめ | 結果 |
|---|---|
| 開け閉めの決め方（`cargo test -p ccc2 policy`） | 使い手が現れたら開き、いる間は開いたまま／使い手が 0 になった時刻を覚え、29 分では閉じず 30 分で閉じる・途中で戻れば数え直す／ハードリミットの 1 ms 前は閉じず、時刻で使い手（人間・Agent）がいても強制／閉じているときはログインの記録だけ消す／セッション切れで強制／使い手の表示 |
| 設定・頼みの印（`cargo test -p ccc2 account_ws`） | 既定（猶予 30 分・ハードリミット 8 時間）、段 2 の `auto_unmount_min` を読み `on_lock` を読み飛ばす、頼み（open・finder・close・force-close）の印を 1 回だけ読む |
| スリープの止め（`cargo test -p ccc2 keep_awake`） | Epic Agent は電源に関わらず止める・workspace の使い手は電源につないでいるときだけ止める |
| Agent への渡し方・sandbox・git の確かめ（`cargo test -p ccc2 launch sandbox`・`-p ccc2-mcp`・`-p ccc2-board`） | 印のある Epic・workspace を使うアカウントだけに `--add-dir`・`CCC2_WORKSPACE`・指示を渡す／印の無い Epic の profile は workspace を止める／写したファイル・リンクで report_done を断る・閉じていれば通す・上限 |
| 実物の hdiutil（`cargo test -p ccc2 account_ws -- --ignored`） | 作る→書く→使用中は外さず名前を示す→外れる→デバイスが残らない→外した後は書けない→違う鍵は失敗→取り出し直して中身が戻る→状態のファイルに鍵が無い。開け閉めの回数・時間を記録する |
| attach・detach の時間（上の試験の 1 回） | attach 0.56 秒。detach 10.8 秒（イメージを作った直後で、作業ディレクトリにしていたプロセスを kill した直後。特別な場面。2.6） |
| 時間の測り直し（`scripts/workspace-check/measure.py <Project の tmp/> 5`。人間が 12-14 に流した） | 1 回目: create 1.03 秒の後、`.fseventsd/no_log` を置く段で PermissionError（後片付けは効いた）。直した 2 回目（5 回ずつの中央値）: create 1.04 秒、attach 0.53 秒（0.52〜0.55）、書いた直後の detach 0.18 秒（0.16〜0.23）、sync の後 0.16 秒（0.15〜0.23）、3 秒置いた後 0.19 秒（0.17〜0.19）、`-force` 0.17 秒（0.16〜0.28）、`.metadata_never_index` の後 0.21 秒（0.20〜0.29）。やり直しの行は無し。`-srcfolder` の試しは create が失敗（2.6）。イメージは残らなかった |
| 本物の Keeper・スリープの直前の通知・ロックで閉じないこと | まだ。アプリを作り直した後に、sandbox の試しとまとめて行う（12-14 に人間が決めた。手順は 8.1） |

### 8.1 本物の Keeper で確かめる手順（人間）

1. Keeper の `this-device timeout` を 8 時間にする（keeper shell で `this-device timeout 8h`）
2. workspace を使うアカウントで、Epic に「workspace を使う」を付け、Epic Agent を動かす → ログインの欄が出る → SSO のログイン → 開く。
   ヘッダーの札が「開いている・使い手 1・残り 8 時間 0 分」になる
3. 画面をロックして 1 分以上置き、外す → 開いたまま・keeper shell が残っている（`ccc2 workspace status`）。ロック中に使い手が現れても、ログインの欄は出ない
4. Epic Agent が相談で止まって 30 分 → 閉じる（`ccc2 workspace status` の最後の操作が `auto-umount`）。Agent がまた動く → ログインなしで開く
5. 「Finder で開く」→ Finder が開く・使い手に「人間」→「閉じる」→ Agent がいなければ閉じる
6. 開いたままメニューの「スリープ」→ 起きた後、閉じている・keeper shell が終わっている・Epic Agent に強制で閉じた知らせが届いている
7. ハードリミットは `hard_limit_hours: 1` にして 1 時間後に、使い手がいても閉じ、keeper shell が終わり、Agent に知らせが届くことを見る
8. 時間を測る（/tmp は使わない。tmp/ は .gitignore 済み）: `cd /Users/h.tanaka/mydocs/ccc && mkdir -p tmp && python3 scripts/workspace-check/measure.py tmp 5`。結果を 8 章と 2.6 に書き足し、短くする手を決める

## 9. sandbox との関係

段 1 の profile（ほかのアカウントのディレクトリ全体を止める）に、段 2 で次を足した（`sandbox.rs`）:

- 自分のアカウントの `workspace.sparsebundle/` の読み書き（イメージを壊す・写す）、`workspace.json`・`workspace.request` への書き込み（Agent からマウントを頼ませない）
- `(deny file-unmount)`: ボリュームを外すこと。最初の試しで、自分のアカウントの Agent の `hdiutil detach` が、ボリュームだけを外して
  復号されたデバイスを残すことが分かった（DiskArbitration は止めていたが、unmount の呼び出しは自分のマウントなので通った）

`check.py` の結果（すべて期待どおり）:

| だれが（sandbox の中） | 試したこと | 結果 |
|---|---|---|
| lo（ほかのアカウント）の Epic Agent・Main | hi の workspace のファイルを読む・一覧・書く、暗号化イメージを写す | 止まる |
| 同上 | `hdiutil detach`（マウント先・デバイス）、`diskutil unmount`・`diskutil eject` | 止まる（hi はマウントしたまま） |
| 同上 | `ccc2 workspace mount --account hi` | 止まる（頼みの印を書けない） |
| hi（自分）の Epic Agent | workspace を読む・書く、`ccc2 workspace status` | 動く |
| 同上 | 暗号化イメージに書く・写す、`workspace.json` を書き換える、`ccc2 workspace mount` | 止まる |
| 同上 | `hdiutil detach`・`umount`・`diskutil unmount`（自分の workspace） | 止まる（マウントしたまま） |

`(deny file-unmount)` を足した後も、段 1 の `scripts/sandbox-check/check.py` は 86/86（`--network`・`--cargo` なし）。


段 3 で、印の無い Epic の Agent と MCP の gateway の profile（`worker-nows.sb`）に、自分のアカウントの `workspace/` の読み書きの禁止
（`(deny file-read* file-write* (subpath …/workspace))`）を足した（`sandbox.rs` の `Role::WorkerNoWorkspace`。`ccc2 sandbox profile --role worker-nows` で本文を見られる）。
印のある Epic の Agent は今までの `worker.sb`。

## 10. Keeper のログアウトまでの時間

Keeper Commander 18.1.12 のソース（`cli.py`・`ttk.py`・`loginv3.py`）で確かめた:

- **操作しない時間で数える。** サーバーのセッションは、最後に API を呼んでからの時間（`this-device timeout` の値）で切れる。
  keeper shell はコマンドを打つたびに、その時間の半分を過ぎていれば keepalive を送ってから実行する。プロンプトで待っている間は送らない
- keeper shell 自体は、会社の設定 `logout_timer_desktop`（12 時間）のあいだ何も打たなければ、自分で終了する

ccc2 は Keeper のセッションを、ハードリミット（ログイン＋8 時間）・スリープ・ccc2 の終了で終える。画面のロックでは終えない。

- 人間は `this-device timeout` を 8 時間に設定する（ハードリミットと同じ。12-14 に Main から頼む）。これより短いと、ハードリミットの前に
  セッションが切れ、鍵の取り出しのときにログインが要る（その場合は 2.2 のとおりセッション切れとして扱う）
- ccc2 はプロンプトの行を 5 秒ごとに読むだけで、コマンドは打たない（keepalive を送らない）。サーバーの側だけでセッションが切れたことは、
  次に鍵を取り出すときに分かる
- ロック中も workspace は開いたまま（使い手がいれば）で、keeper shell はログインしたまま。ロック中の守りは画面ロック（ログインのパスワード）と、
  ハードリミット（最長 8 時間）になる（[ccc2-secure-workspace.md](ccc2-secure-workspace.md) 2.2）
