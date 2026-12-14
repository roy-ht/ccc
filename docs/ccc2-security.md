# ccc2 のセキュリティ上の振る舞い

ccc2 が macOS の上で何をするかを、セキュリティの担当者（EDR の検知を調べる人）に説明するための資料。
EDR（Endpoint Detection and Response）の検知をきっかけに調べた結果と、ccc2 の振る舞いを真っ当にするために変えたことをまとめる。
方針は「検知を避けるのではなく、要らない操作をやめ、標準のやり方に寄せる。その結果として疑わしく見えないようにする」。
プロセスの名前や場所を偽る、ログや痕跡を消す、といった対策はしない。

## 1. ccc2 とは

- Claude Code（Anthropic の CLI。`claude`）を複数動かし、目標（Epic）ごとに作業させるための macOS のデスクトップアプリ。
  OSS（Apache-2.0）で、ソースは github.com/roy-ht/ccc にある
- バックアップソフトの Carbon Copy Cloner（略称が同じ CCC）とは関係がない
- バンドル ID は `io.github.roy-ht.ccc2`

### 1.1 プロセスの一覧

| プロセス | 実行ファイル | 役割 |
|---|---|---|
| ccc2（GUI） | `ccc2.app/Contents/MacOS/ccc2` | 画面。Task Board（SQLite）を持ち、エージェントの起動・停止を実行基盤に頼む |
| ccc2-runtime（core） | `ccc2.app/Contents/MacOS/ccc2-runtime serve` | 実行基盤。エージェントの端末（擬似端末）を持ち続ける常駐プロセス。アカウントごとに 1 つ。GUI を閉じてもエージェントは動き続ける |
| ccc2-runtime（holder） | `ccc2-runtime hold …` | 端末 1 つにつき 1 つ。擬似端末を開き、その中でエージェントを動かす |
| ccc2 exec | `ccc2 exec --relay … -- claude …` | エージェントの直前に挟まるプロセス。secret を環境変数で渡し、API の中継（127.0.0.1 の TLS）を動かす。claude と同じだけ生きる |
| claude | Claude Code（Anthropic が署名） | エージェント本体。利用者の指示で git・gh・ビルドなどを走らせる |
| ccc2-mcp | `ccc2.app/Contents/MacOS/ccc2-mcp` | claude が MCP サーバーとして起動する。Task Board に報告するための窓口（標準入出力だけで話す） |
| ghtkn agent（GitHub 連携で設定したときだけ） | 利用者の PATH の `ghtkn agent start` | ghtkn の agent。`manage_agent` のとき GUI が切り離した子として起動する（1.5）。人間が自分で起動したものは使うだけ |
| sandbox-exec（設定で入れたアカウントだけ） | `/usr/bin/sandbox-exec -f <profile> …`（macOS のもの） | claude（と MCP の gateway）を seatbelt で囲んでから起こす。起こしたコマンドに置き換わるので、プロセスとしては残らない（1.6） |
| ccc2 github-credential | `ccc2 github-credential get` | ccc2 が push するときだけ、git が起こす credential helper。親の ccc2 が渡した pipe から資格情報を読んで git に返す（1.5） |

親子の関係は `ccc2-runtime serve → ccc2-runtime hold → ccc2 exec → claude → (git など)`。
EDR の画面では、エージェントが走らせたコマンドの親（または祖先）に ccc2-runtime が出る。
ccc2-runtime は端末アプリと同じ立場で、エージェントの中で動くコマンドの中身を決めているのは claude と利用者。

### 1.2 外部との通信

- claude が Anthropic の API と話す。ccc2 は途中に 127.0.0.1 だけで待ち受ける中継を挟み、応答の文章を画面に流す
  （中継の証明書は起動ごとにメモリの中で作る使い捨てのもの。OS のキーチェーンや信頼の設定には入れない。
  claude には `NODE_EXTRA_CA_CERTS` で渡す）
- 認証のヘッダー（secret の `ANTHROPIC_CUSTOM_HEADERS`）は、中継を使うときは claude の環境変数に入れず、中継が上流への要求に付ける
  （値は `ccc2 exec` のメモリだけ。claude が会話を claude daemon に移すと環境変数が引き継がれないため。[ccc2-daemon-auth.md](ccc2-daemon-auth.md)）
- 人間への状態の通知を Slack に送るよう設定したとき（2026-11 から）: GUI のプロセス（ccc2）が、利用者が貼った
  Slack の Incoming Webhook の URL（`https://hooks.slack.com/…`）へ HTTPS で POST する。詳しくは 1.3
- GitHub の PR 連携を Project の設定で入れたとき（2026-11 から）: GUI のプロセス（ccc2）が、その Project のリポジトリの
  GitHub の API（`api.github.com`、GHES なら `https://<host>/api/v3` と `/api/graphql`）へ HTTPS で読み書きする。詳しくは 1.5
- ccc2 自身は、そのほかの通信をしない（自動更新もしない）

### 1.3 Slack の Webhook への送信（状態の通知）

| 項目 | 内容 |
|---|---|
| 宛先 | 利用者が設定の画面で貼った Slack の Incoming Webhook の URL だけ。`https://hooks.slack.com/` で始まるものしか受け付けない |
| いつ | Epic・Change の状態が変わったとき（確認待ち・人間の判断待ち・失敗・中止・マージの確認待ち・マージの結果・衝突など）。Webhook の URL を保存していないか、設定で Slack を切っていれば送らない |
| 何を | `{"text": "[アカウントの表示名] Project の #番号「Epic の題名（30 字まで）」が状態"}` だけ。本文・相談の中身・ファイル名・コマンドは入れない。題名は、Project の設定で切ったときとレベル S のアカウントでは入れない |
| 方向 | 一方向（送るだけ）。Slack から ccc2 へつなぐ口は無く、返答・承認は受けない |
| 送る部品 | GUI のプロセスの専用のスレッド（`crates/ccc2/src/alerts.rs`）。hyper ＋ rustls で送る（`curl` などの子プロセスは使わない）。証明書は API の中継と同じ PEM のファイル（3.2）で必ず確かめ、リダイレクトは追わない。応答の本文は読まない |
| 秘密 | URL はキーチェーンの ccc2 の項目（2.2）に置く。設定ファイル・ログ・画面・Task Board（board.db）には出さない。送れなかったときの記録は HTTP の状態の番号と定型文だけ。エージェント（`ccc2 exec` で起動するもの）の環境変数には入れない |
| 失敗したとき | 記録に理由を残すだけで、ccc2 の動作は止めない（同じ出来事を送り直しはしない） |

- 通知の文は中身を出さないので、アカウントの情報のレベル（B・A・S）で送るかどうかは分けていない（S のアカウントでも送る）。
  ただし Epic の題名（Epic #292 で足した）は、レベル S では入れない。題名を決める側（Main session・Epic Agent）には、
  個人情報・顧客の名前・データの中身を題名に入れない決まりを渡している（`docs/ccc2-notifications.md` 1.1・1.2）
- macOS の通知（通知センター）は外へ出ない。`UNUserNotificationCenter` を GUI のプロセスから使う（ccc2 の bundle の中から起動したときだけ出る）

### 1.4 マージの前のテスト（Project の設定のコマンドを ccc2 が動かす）

ccc2 は閉じた Epic の成果を当て先のブランチへ自動でマージする。Project に「マージの前のテスト」のコマンドが書いてあれば、
マージの前に ccc2 自身がそのコマンドを動かす（エージェントを介さない。`docs/ccc2-feature-branches.md`）。

| 項目 | 内容 |
|---|---|
| 何を | 利用者が画面の Project の編集に書いたコマンド（例: `cargo test --locked`）だけ。Main session・Epic Agent からは書き換えられない（MCP の道具に項目が無い） |
| どう動かすか | 空白で区切った引数として直接起動する（`Command::new`）。シェルを介さず、文字列をシェルに渡すことはしない（`|`・`&&`・変数の展開は効かない）。標準入力は閉じる |
| どこで | ccc2 が作る一時の worktree（`~/.ccc2/accounts/<ID>/worktrees/` の下。積み直した内容を detached で取り出したもの）。終わったら消す |
| 誰が | GUI のプロセス（ccc2）の裏のスレッド。EDR の画面では、テストのコマンドの親に ccc2 が出る。環境変数は GUI のプロセスのもの（ログインシェルから取り込んだ PATH など）で、secret は渡さない |
| いつ | 閉じた Epic の成果をマージする前に、1 回ずつ |
| 止める | 30 分で終わらなければ止めて、失敗とする |
| 結果 | 出力は一時の worktree の中のファイルに書き、末尾の 40 行だけを直しの Epic の目的と知らせに入れる |

- コマンドの中身（ネットワークに出るか・何を書き換えるか）は利用者が決める。ccc2 は制限しない
- コマンドを書かなければ、ccc2 はテストを動かさない（既定は空）

### 1.5 GitHub の PR 連携（Project の設定で入れたときだけ）

PR のレビューを読み、人間が承認した返信・解決・push・PR の作成を送る（`docs/ccc2-github-pr.md`）。既定はすべて切ってある。

| 項目 | 内容 |
|---|---|
| 通信する部品 | GUI のプロセス（ccc2）のアカウントごとのスレッド（`crates/ccc2/src/github/`）だけ。hyper ＋ rustls で送る（`curl`・`gh` は使わない）。証明書は API の中継と同じ PEM のファイル（3.2）で確かめ、https だけ、リダイレクトは追わない。エージェント（Main session・Epic Agent）は GitHub と話さず、MCP の道具は Task Board を読み書きするだけ |
| 宛先 | Project の remote（`origin`）か設定に書いたリポジトリの、記録した PR だけ。PR の URL のリポジトリが違えば読まない |
| いつ | 人間・Main session が読み直しを頼んだとき、polling を入れた Project でレビュー待ちの PR を定期に（既定 60 秒。ETag の条件付きの読み）、人間が画面で承認したとき（返信・解決・push・PR の作成） |
| トークンを取る子プロセス | 利用者が選んだ取り方を、シェルを介さず引数の配列で起動する: `gh auth token --hostname <host>`（既定）・`ghtkn get -f json …`・`git credential fill`・利用者が設定に書いたコマンド（例: `op read …`）。標準入力は閉じ（`git credential fill` だけ要求の 3 行を渡す）、標準出力の 1 行目だけを読む。ほかに Keychain の ccc2 の項目（2.2）・起動のときの環境変数・GitHub App の秘密鍵（vault）も選べる |
| ghtkn の agent | 利用者が「agent を ccc2 に任せる」（`manage_agent`）と設定したときだけ、`ghtkn agent start` を GUI から切り離した子（新しいプロセスグループ）として起動する。launchd には登録しない。ccc2 を閉じても既定では止めない（設定で止めるも選べる）。落ちたら GUI が開いている間だけ 10 分に 3 回まで起動し直す。状態は agent の socket に STATUS だけを送って読む |
| unlock | ghtkn の agent の unlock は、ccc2 の画面の伏せ字の欄で受けたパスフレーズを、ccc2 が擬似端末（pty）の中で動かす `ghtkn agent unlock --enable-refresh` に書き、すぐメモリから消す。`osascript` などのパスワードを聞くダイアログは使わない。ログイン（device flow）は人間がボタンを押したときだけ `ghtkn auth`（ブラウザを自動では開かない）を動かし、コードと URL を画面に出す |
| push | 人間が承認したときだけ、ccc2 が `git push` を動かす。資格情報は、ccc2 が作った pipe（CLOEXEC）に書き、git の子にだけ決まった番号の fd で渡し、git が起こす credential helper（ccc2 自身の `ccc2 github-credential get`）が読む。引数・環境変数（fd の番号だけ）・ファイルにトークンを載せない。手元の credential helper（osxkeychain・gh など）はその push では外す（トークンを保存させない） |
| 秘密 | トークン・パスフレーズは GUI のプロセスのメモリにだけ置く（期限が分からないものは 5 分で捨てる）。ログ・Task Board・画面・通知・エージェントには出さず、外のコマンドの標準エラーを残すときはトークンの形を伏せる |
| 通知 | Slack・macOS の通知には「GitHub の認証が要ります」「PR の送信の承認待ち」とだけ送る（PR の中身は入れない） |

### 1.6 seatbelt でエージェントを囲む（設定で入れたアカウントだけ・Epic #285）

アカウントの間の仕切りを OS の側で強めるため、Main session・Epic Agent・MCP の gateway を macOS の seatbelt（`sandbox-exec`）で囲める
（config.json の `sandbox`。既定は切。詳しくは `docs/ccc2-sandbox.md`）。

- 親子の関係は `ccc2 exec → sandbox-exec → claude → (git など)`、gateway は `sandbox-exec → ccc2 gateway serve`。
  sandbox-exec は profile を当ててから claude に置き換わる（exec）ので、プロセスの一覧には残らない
- profile はアカウントの保存場所の `sandbox/main.sb`・`sandbox/worker.sb`（0600）に、起動のたびに書き直す
- 止めるもの: ほかのアカウントのディレクトリ、Keeper Commander の設定（`~/Library/Application Support/.keeper/`）、生のディスクのデバイス、
  DiskArbitration、自分のアカウントの実行基盤の socket、`open`・`osascript`・`launchctl`・`crontab`・`at` の起動、LaunchServices で開くこと、
  Apple Events、launchd のジョブの登録、`~/Library/LaunchAgents` への書き込み。ネットワーク・git・Keychain は止めない

EDR に見える振る舞いが増える:

- `sandbox-exec` の起動（エージェントの起動のたび）。マルウェアの解析の環境でも使われる道具なので、それだけで印が付くことがある
- 止めた操作は、統合ログに sandbox の違反（`Sandbox: <プロセス>(<pid>) deny(1) file-read-data …` など）として残る。
  エージェントがほかのアカウントのディレクトリ・`.keeper/` に触れる、`open` を呼ぶ、などのたびに出る（中身は出ない）
- `open`・`osascript`・`launchctl` などの起動が「Operation not permitted」で失敗する

守れるもの・残るすき間:

- 守れる: 囲んだエージェント（とその子）が、ほかのアカウントの会話の記録・Task Board・画面のログ・将来の workspace を読む・書く・写すこと。
  リンク経由・`/.vol` 経由でも止まる。`.keeper/` の persistent login のトークンを使うこと。上の口で sandbox の外のプロセスに頼むこと
- 残る: sandbox の外で動く同じ利用者のプロセス（ほかのアプリ・人間の端末・ccc2 の GUI）は囲まない。エージェントがシェルの設定などに
  書いて、人間が後で動かすものは止めない。上に無い XPC の口は網羅していない。囲む前から動く claude daemon に会話が移ると外で続く。
  root の権限を持つ攻撃者は対象外。seatbelt は Apple が非推奨としている

### 1.7 アカウントの workspace（設定で入れたアカウントだけ・Epic #286・#288）

config.json のアカウントに `workspace` を書いたアカウントに、作業の場所 `~/.ccc2/accounts/<ID>/workspace/` を作る（詳しくは `docs/ccc2-workspace.md`）。

- レベル A・S: ccc2 が `/usr/bin/hdiutil`（create・attach・detach・info）で AES-256 の暗号化ディスクイメージを作り、マウントする。
  鍵は標準入力で渡し、コマンドラインに出さない。使っているプロセスを調べるのに `/usr/sbin/lsof` を動かす（閉じようとするとき）
- 鍵は Keeper Commander から取り出す。ccc2 の実行基盤の端末で `keeper shell` を起こし（sandbox の外）、人間がそこで SSO のログインをする。
  ccc2 はその端末に `get <UID> --format password` を打ち込み、画面から鍵を読む。レコードは Commander の乱数（`$GEN`）で作らせる
- 開いているのは使い手（「workspace を使う」の印のある Epic の Agent が動いている間・人間が「Finder で開く」で開いている間）がいる間だけ。
  0 になって 30 分で閉じる。ハードリミット（Keeper へのログイン＋8 時間）・Keeper のセッション切れ・スリープ（IOKit の
  `IORegisterForSystemPower` で直前に知る）・ccc2 の終了では、使い手がいても `hdiutil detach -force` で閉じ、keeper shell を終え、使っていた Agent に知らせる（Epic #288）
- 画面のロックでは何も変えない。ロック中は workspace がマウントされたまま（使い手がいれば）で、keeper shell はログインしたまま。
  ロック中の守りは画面ロック（ログインのパスワード）と、ハードリミット（最長 8 時間）になる（`docs/ccc2-workspace.md` 2 章・10 章）
- 電源につないでいて使い手がいる間は、IOPMAssertion（`PreventUserIdleSystemSleep`）で操作が無いときのスリープを止める（画面のロック・消灯には触れない）
- 印の無い Epic の Agent と MCP の gateway は、自分のアカウントの workspace も sandbox で止める（`worker-nows.sb`）。印のある Epic の report_done で、
  worktree の差分に workspace と同じ中身のファイル・workspace へのリンクが無いかを確かめる
- sandbox（1.6）の profile に、自分のアカウントの暗号化イメージ・状態のファイルへの書き込みと、ボリュームを外すこと（`file-unmount`）の禁止を足した

EDR に見える振る舞いが増える: `hdiutil` によるディスクイメージの作成・マウント（Finder のサイドバー・Spotlight には出さない `-nobrowse`）、
`lsof` の定期的な起動、`keeper` の起動（Keeper のサーバーとの通信は Commander が行う）。

## 2. 検知された振る舞いと原因

（調査は 2026-11 のバージョンのソースで行った）

### 2.1 launchd への登録（「永続化」の印）

- 原因: 取り込んだ実行基盤（herdr-core）の `crates/herdr-core/src/platform/macos_launchd.rs`（3 章の対応で外した）
- 経路: GUI がアカウントの実行基盤を起動する（`ccc2-runtime server start`）→ core を `serve` で起動するとき、
  1. `/tmp/hc-launchd-<pid>-<時刻>-<乱数>/job.plist` に一回限りのジョブ（ラベル `dev.herdr.core.<pid>.<時刻>`、
     `RunAtLoad`、`KeepAlive=false`）を書く
  2. `launchctl bootstrap gui/<uid> job.plist` で登録する
  3. launchd が起動したプロセスが fork・setsid・exec で切り離され、`launchctl bootout` でジョブを外し、plist を消す
  4. 起動のたびに、`launchctl list` で古いジョブを探して外す
- 目的: core を GUI アプリの coalition（macOS がアプリ単位でまとめるプロセスの集まり）の外に出し、
  GUI を閉じてもエージェントが止まらないようにする。ログインのたびに起動する常駐の登録（LaunchAgent）は作っていない
- 疑わしく見えた点: 一時ディレクトリに plist を書いて `launchctl bootstrap` し、fork・setsid で切り離す流れが、
  バックドアの行動パターンと重なる。署名が ad-hoc で、置き場所が標準でない（`dist/`）ことも重なった

### 2.2 キーチェーンへのアクセス（ccc2）

ccc2 の実行ファイルがキーチェーンを開くのは次の 2 つ。

| 何のため | いつ | 何を |
|---|---|---|
| ccc2 の秘密（エージェントに環境変数で渡す secret と、通知に使う Slack の Webhook の URL）の保管 | GUI の起動のとき（1 回読み、プロセスの中で使い回す。以前の形の項目の移し替えもこのとき）。設定の画面で登録・差し替え・削除するとき（読み直してから書く）。エージェントの起動の直前（`ccc2 exec` が 1 回読む） | 汎用パスワード **1 項目**（サービス名 `ccc2`・アカウント `vault`。中身は JSON）。`crates/ccc2-secrets` が Security.framework を直接呼ぶ |
| API の中継の上流の TLS を確かめる | エージェント（Main session・Epic Agent）を起動するたび | OS の信頼する証明書の一覧（`rustls-native-certs` がログインキーチェーンとシステムのキーチェーンを開く） |

- secret をキーチェーンに置くのは、トークンを設定ファイルに平文で書かないため（値はファイルに残さない）
- 変更前は、認証の確認のたびに、割り当てたすべての secret の値を読んでいた
- 2026-11 までは secret 1 つにつき 1 項目（サービス名 `ccc2 secret`）だった。項目ごとに macOS が読む許可を求める
  （ccc2 を作り直すたびに項目の数だけ確認が出る）ので、1 項目にまとめた（3 章）
- ccc2 が作る項目だけが対象。Claude Code の認証の項目（claude が作って読む）と git の資格情報のヘルパーの項目は、
  それぞれのプログラムが読むので触らない

### 2.3 キーチェーンへのアクセス（git の資格情報のヘルパー）

- 経路: エージェント（claude）が端末の中で `git push` / `git fetch` などを走らせる → git が設定された資格情報のヘルパー
  （`git-credential-osxkeychain`）を呼ぶ。祖先に ccc2-runtime が出るのは、ccc2-runtime がエージェントの端末を持つため
- ccc2 自身が走らせる git（worktree の作成・削除、`merge-tree`・`commit-tree`、`status`、`branch --show-current` など）は
  すべてリポジトリの中で完結し、資格情報は要らない
- エージェントの git push は、利用者が頼んだ本来の作業なので、ccc2 は変えない

### 2.4 シェルを介した実行（設定ファイルの読み出し）

- 原因: `crates/ccc2/src/launch.rs` の `import_login_path`（今は `import_login_env`）。ccc2 は起動のたびに
  `$SHELL -l -c 'printf %s "$PATH"'` を走らせ、ログインシェルの PATH を取り込んでいた
  （Finder から起動すると PATH が最小限になり、claude や git が見つからないため）
- ログインシェルは `/etc/zprofile`・`~/.zprofile` などを読み、その中で別のコマンド（`path_helper` など）も走る

### 2.5 署名と置き場所

`just app` で作る `dist/ccc2.app` の状態（変更前）:

| 対象 | Identifier | 署名 | TeamIdentifier | hardened runtime |
|---|---|---|---|---|
| ccc2.app（ccc2） | `io.github.roy-ht.ccc2` | ad-hoc | なし | なし |
| ccc2-runtime | `ccc2-runtime-5555…`（ビルドごとに変わる） | ad-hoc | なし | なし |
| ccc2-mcp | `ccc2-mcp-5555…`（ビルドごとに変わる） | ad-hoc | なし | なし |
| target/debug/ccc2 | `ccc2-<ハッシュ>` | ad-hoc（リンカーの署名） | なし | なし |

- `codesign --force --deep -s -` で署名していた。中のバイナリはファイル名とハッシュから作られた Identifier になる
- 置き場所は、リポジトリの中の `dist/ccc2.app`（または `target/` の中）から直接動かしていた

### 2.6 エージェントの環境で git の設定（user.name・commit.gpgsign）が読まれない

EDR の検知ではないが、同じく「エージェントの環境がログインシェルと違う」問題として調べた。

- 症状: Epic Agent の中で `git config user.name` が空になり、コミット者名が要るテストが落ちた。`commit.gpgsign` も読まれなかった
- 原因: ccc2 は実行基盤（core）の状態と設定の場所を、環境変数 `XDG_STATE_HOME` / `XDG_CONFIG_HOME` をアカウントの
  `rt/` の下に書き換えて渡していた（`crates/ccc2-rt` の `Runtime::env`）。エージェントは core の環境を引き継ぐので、
  エージェントの中でも `XDG_CONFIG_HOME` が `rt/config` になり、git は `~/.config/git/config`（Home Manager などで置く
  利用者の設定）の代わりに `rt/config/git/config`（無い）を読んでいた。`~/.gitconfig` を使わず XDG の場所だけに
  設定を置いている環境で起きる。PATH や git の実行ファイル（Nix など）の違いではない
- 同じ理由で、XDG の場所を使うほかの道具（gh・mise など）も利用者の設定を読めていなかった

## 3. 変えたこと

| 振る舞い | 変えたこと | 理由 |
|---|---|---|
| launchd への登録 | core を launchd のジョブにせず、ほかの Unix と同じく `setsid` で直接切り離して起動する。herdr-core の `macos_launchd.rs` を外した（`crates/herdr-core/CCC2-CHANGES.md`） | 要らない登録をやめる。`launchctl` も一時 plist も使わない。アプリを閉じても、setsid で切り離した子は残ることを確かめた（2.1 の目的は保つ） |
| キーチェーン（API の中継） | 上流の TLS は、キーチェーンを開かずに PEM のファイルで確かめる: `/etc/ssl/cert.pem`（macOS のルート証明書の一覧）と、利用者が ccc2 の設定（`extra_ca_certs`）・`SSL_CERT_FILE`・`NODE_EXTRA_CA_CERTS` で指定したファイル | エージェントを起動するたびにキーチェーンを開いていた。claude（Node）も同梱のルート証明書と `NODE_EXTRA_CA_CERTS` を使うので、信頼する先がそろう |
| キーチェーン（項目を 1 つに） | ccc2 の秘密（secret の一覧と Slack の Webhook の URL）を 1 項目（サービス名 `ccc2`・アカウント `vault`、JSON）にまとめた。GUI の起動のときに、以前の項目（サービス名 `ccc2 secret`）を読む → 新しい項目に書く → 読み直して一致を確かめる → 以前の項目を消す、の順で移す（途中で失敗すれば以前の項目を残す。同じ名前で値が違えば新しい項目の値を使い、以前の項目は消さずに残す）。プロセスの中では 1 回読んで使い回す | 許可を求められる回数を減らす（項目の数だけ出ていたものが 1 つになる）。移し替えで秘密を失わない |
| キーチェーン（secret） | 認証の確認では、認証に関わる環境変数（`ANTHROPIC_*`・`CLAUDE_*`・`AWS_*`・`GOOGLE_*`・`CLOUD_ML_*`・`VERTEX_*`）に割り当てた secret だけを読む。ほかの secret はエージェントを起動するときにだけ読む | 読む回数を必要な最小限にする。キーチェーン自体は使い続ける（トークンを平文のファイルに置かないため） |
| git の資格情報のヘルパー | ccc2 が自分で走らせる git には `-c credential.helper=` と `GIT_TERMINAL_PROMPT=0` を付ける（`ccc2_stack::local_git`） | ローカルだけで済む操作で、キーチェーンに触れる道を残さない。エージェントが動かす git（push など）は、利用者の設定どおりに動く（変えない） |
| シェルを介した実行 | ログインシェルは残す。ただし、Finder などから起動したとき（`SHLVL` が無い）だけ、GUI の起動のときに 1 回、`$SHELL -l -c 'exec /usr/bin/env -0'` という決まった形で走らせる。端末から起動したときは走らせない。10 秒で応答が無ければあきらめる | エージェントの環境変数（PATH など）を、利用者が端末で使う環境（ログインシェル）と同じにするため。Finder から起動したアプリは launchd の最小限の環境しか持たず、そのままでは claude・git・ビルドの道具が見つからない、または別のバージョンが使われる。`/etc/paths` などから組み立てる方法では、`~/.zprofile` の設定（Nix・mise など）との差が出るため採らなかった。文字列を組み立ててシェルに渡すことはしない |
| 設定で PATH に足すディレクトリ | 利用者が設定（`extra_path`）で指定したディレクトリを、エージェントと ccc2 が走らせる git の PATH の前に置く。シェルは走らせず、設定ファイルを読んで組み立てるだけ | ログインシェルの設定を変えずに、道具の場所を ccc2 にだけ足せるようにするため。足したディレクトリの同じ名前のコマンド（git など）が優先されるのは利用者の選択による |
| 署名 | `just app` は `scripts/sign-app.sh` で署名する。中の実行ファイルに安定した identifier（`io.github.roy-ht.ccc2.runtime`・`io.github.roy-ht.ccc2.mcp`）を付け、hardened runtime を有効にし、中から順に署名する（`--deep` を使わない）。`CCC2_SIGN_IDENTITY`、無ければキーチェーンの手元の証明書（「ccc2 local signing」「vvv local signing」）で署名し、どれも無ければ ad-hoc にして警告を出す（`docs/ccc2-signing.md`） | ビルドごとに Identifier が変わらないようにし、バンドルとして一貫させる。手元の証明書なら指定要件が identifier と証明書に基づき、作り直しても macOS の許可が残る。Developer ID で署名して公証するかは、証明書が要るので別に決める |
| 実行基盤の場所の渡し方 | core の状態と設定の場所は `HC_STATE_HOME` / `HC_CONFIG_HOME` で渡し、`XDG_*` は書き換えない。この 2 つは端末の中のプログラムに渡さない（herdr-core の `paths.rs`・`platform::program_env`） | エージェントの環境を、利用者のログインシェルと同じにするため（2.6） |
| 置き場所 | `just install` で `~/Applications/ccc2.app` に入れ、そこから起動するのを標準にする | リポジトリの `dist/` や `target/` から直接動かさない |

### 3.1 署名の確かめ（ad-hoc のとき）

`scripts/sign-app.sh` で署名したバンドルを `codesign -dv --verbose=4` で見た結果:

| 対象 | Identifier | flags | Signature |
|---|---|---|---|
| ccc2.app（ccc2） | `io.github.roy-ht.ccc2` | `0x10002(adhoc,runtime)` | adhoc |
| ccc2-runtime | `io.github.roy-ht.ccc2.runtime` | `0x10002(adhoc,runtime)` | adhoc |
| ccc2-mcp | `io.github.roy-ht.ccc2.mcp` | `0x10002(adhoc,runtime)` | adhoc |

`codesign --verify --strict --deep` は「valid on disk / satisfies its Designated Requirement」。
手元の証明書で署名したときは Signature が `Authority=<証明書の名前>` になり、指定要件は `identifier "…" and certificate leaf = H"…"`（`docs/ccc2-signing.md`）。
`spctl -a -vv` は、Developer ID の署名が無い（ad-hoc）ので拒否される（Gatekeeper の評価は Apple の公証の確認に通信することがあるため、
ここでは走らせていない）。Developer ID で署名して公証すれば通る。

### 3.2 TLS 検査（会社のプロキシなど）がある環境

API の中継は、OS のキーチェーンにだけ入っている CA を信頼しない。TLS を検査するプロキシがある環境では、
その CA の証明書（PEM）のファイルのパスを、設定ウィンドウの「API の中継が信頼する追加の CA 証明書」
（設定ファイルの `extra_ca_certs`）に足す。中継はそのファイルで上流を確かめ、claude にも同じ CA を渡す。
環境変数 `NODE_EXTRA_CA_CERTS` でも指定できる（Finder から起動するときは、ログインシェル（`~/.zprofile` など）で
export しておけば ccc2 が取り込む）が、設定のほうが起動のしかたに左右されない。

信頼できないときは、中継が claude に次の文を返す（502）:
`ccc2 relay: the upstream TLS certificate is not trusted. If your network inspects TLS (a company proxy), add a PEM file with its CA certificate in ccc2 settings (extra CA certificates), or set NODE_EXTRA_CA_CERTS before starting ccc2 (see docs/ccc2-security.md).`

### 3.3 しないこと

- プロセスの名前・置き場所を偽る、ログや痕跡を消す、検知の規則を調べてすり抜ける、といった対策はしない
- 証明書を勝手に作ったり取得したりしない（Developer ID は人間が決める）

## 4. 変えたあとの振る舞い（セキュリティの担当者向けの要約）

- launchd: ccc2 は launchd にジョブを登録しない（`launchctl` を呼ばない）。ログインのたびに起動する常駐もしない。
  実行基盤（`ccc2-runtime serve`）は GUI から起動され、setsid で切り離されて、GUI を閉じても残る。
  止めるのは ccc2 の画面の操作か `ccc2-runtime server stop`
- キーチェーン: ccc2 が開くのは、ccc2 の秘密をまとめた 1 項目（サービス名 `ccc2`・アカウント `vault`。利用者が登録した
  secret と Slack の Webhook の URL）だけ。GUI はプロセスの中で 1 回読んで使い回し、`ccc2 exec` はエージェントの起動ごとに 1 回読む。
  以前の形の項目（サービス名 `ccc2 secret`）が残っていれば、GUI の起動のときに移して消す。
  claude 自身も Anthropic の認証情報をキーチェーンに保存・読み出しする（claude の振る舞い）
- git: ccc2 が自分で走らせる git は、資格情報のヘルパーを呼ばない。エージェント（claude）が走らせる git push などは、
  利用者の git の設定どおりに資格情報のヘルパーを呼ぶ（そのときの祖先に ccc2-runtime が出る）
- シェル: GUI の起動のときに 1 回だけ、利用者のログインシェルで環境変数の一覧を取る（Finder から起動したときだけ）。
  エージェントは擬似端末の中で動き、利用者や claude の判断でシェルのコマンドを走らせる（端末アプリと同じ）
- マージの前のテスト: 利用者が Project に書いたコマンドを、GUI のプロセスがシェルを介さずに一時の worktree で動かす（30 分で止める。1.4）
- 通信: ccc2 は 127.0.0.1 の中継だけを待ち受ける。外への通信は claude の API 呼び出し（中継を通る）と、エージェントの作業、
  利用者が設定したときの Slack の Incoming Webhook への POST（中身を出さない短い文だけ。1.3）
- 環境変数: エージェントの環境は、利用者のログインシェルの環境と同じ（ccc2 は `XDG_*` などの利用者の場所を書き換えない）。
  そのため、エージェントの git は利用者の設定どおりに動く（コミット者名、`commit.gpgsign` による署名など）
- GitHub の PR 連携（Project で入れたときだけ）: GUI のプロセスだけが GitHub の API と HTTPS で話す。トークンは gh・ghtkn・
  git credential・利用者のコマンドを子プロセスとして起動して取り、メモリにだけ置く。ghtkn の agent は設定したときだけ
  切り離した子として起動しうる（launchd は使わない）。unlock は pty の中の `ghtkn agent unlock` にパスフレーズを書く（osascript は使わない）。
  push のときだけ、git に一時の credential helper（ccc2 自身を pipe 経由で）を渡す（1.5）
- 署名: 手元の自己署名の証明書（無ければ ad-hoc）。Apple の証明書は無い。Developer ID で署名・公証すれば、署名が無効という印は消える
- seatbelt（設定で入れたアカウントだけ）: エージェントと gateway を `sandbox-exec` で囲み、ほかのアカウントのディレクトリ・`.keeper/`・
  sandbox の外に頼む口（`open`・Apple Events・launchd のジョブなど）を止める。止めた操作は統合ログに sandbox の違反として残る（1.6）
- データの権限: `~/.ccc2` の下（会話・Task Board・画面のログなど）は本人だけが読める（ファイル 0600・ディレクトリ 0700）。
  起動のときに今あるものも直す（worktree の中と利用者のリポジトリは変えない）。`docs/ccc2-file-permissions.md`
