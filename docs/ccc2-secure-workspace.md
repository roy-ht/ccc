# アカウントごとの workspace（暗号化フォルダ）の設計（Epic #281・案）

プライバシー情報などを置く作業場所を、ccc2 のアカウントごとに 1 つ用意する。Project を横断して使え、
そのアカウントの Main session・Epic Agent はどの Project の作業からでも読み書きできる。
情報レベル A・S のアカウントの workspace は暗号化し、B は暗号化しない（置き場所・口・許可の持ち方は同じ）。

この文書は設計の案。試作の結果は [ccc2-secure-workspace-poc.md](ccc2-secure-workspace-poc.md)。
段 1（sandbox）は [ccc2-sandbox.md](ccc2-sandbox.md)、段 2（作成・マウント・keeper shell）と段 3・4（使い手で決める開け閉め・ハードリミット・Agent への渡し方・人間の口）は [ccc2-workspace.md](ccc2-workspace.md) で本実装した。

## 1. 目的と、人間と決めた方向

| 目的 | やり方 |
|---|---|
| 盗難対策: Mac が盗まれても、ログインのパスワードだけでは開けない | macOS の暗号化ディスクイメージ（APFS の sparsebundle・AES-256。hdiutil）。鍵は Keeper（推し）か AWS KMS から、人間のログインのセッションの間だけ取り出す |
| アカウントの仕切り: 許可したアカウントの作業だけが読み書きできる | ほかのアカウントの Main・Epic Agent を seatbelt（sandbox-exec）で起動し、workspace のパスを OS の側で止める |
| 人間が見る・出し入れする口 | コマンド（`ccc2 workspace …`）・Explorer・Finder。ccc2 本体が仲立ちする |

- 鍵（ディスクイメージのパスワード）は ccc2 が OS の暗号用の乱数で作る 256 ビットの値。平文はどこにも保存せず、人間も知らない。
  中身は元から作り直せるので、鍵を失ったときの復旧の口は作らない（作り直す）
- 鍵は hdiutil に標準入力（`-stdinpass`）で渡す。コマンドライン・環境変数・ログ・ファイルに出さない

## 2. 脅威のモデル

### 2.1 守るもの

| 場面 | 守れるか | 理由 |
|---|---|---|
| 外した状態で Mac が盗まれる（ログインのパスワードも知られる） | 守れる | イメージは AES-256。鍵は Keeper にあり、取り出すには人間の Keeper のログイン（マスターパスワード＋2 段階認証、または SSO）が要る。ただし persistent login を使うと守れなくなる（4.3） |
| 外した状態で、イメージのファイル（`bands/`）を写される | 守れる | 同上。Time Machine などのバックアップにも暗号化されたまま入る |
| 許可の無いアカウントの Agent（claude とその子の Bash・Python など）が読む・書く・写す | 守れる | seatbelt。リンク・`/.vol`・生のデバイス・入れ子の sandbox でも止まることを確かめた |
| 許可の無いアカウントの Agent が外す（妨害） | 守れる | DiskArbitration への接続と `hdiutil detach` を止める |
| Spotlight の索引に中身が入る | 守れる | `-nobrowse` でマウントすると索引が無効 |

### 2.2 守れないもの（残るすき間）

| 場面 | なぜ守れないか・どう減らすか |
|---|---|
| マウントしている間に、画面のロックを外された Mac を盗まれる | 同じ利用者のプロセスからは普通のファイル。開いているのは使い手（印のある Epic の Agent が動いている間・人間が開いている間）がいる間だけで、0 になって 30 分で閉じる。ハードリミット（ログイン＋8 時間）・スリープ・ccc2 の終了では使い手がいても強制で閉じる（[ccc2-workspace.md](ccc2-workspace.md) 2 章） |
| 画面がロックされた Mac を盗まれる（スリープ・電源断の前） | 画面のロックでは何も変えない（Epic Agent はロック中も動くので、workspace もそれにそろえる。12-14 に人間が決めた）。ロック中は、使い手がいれば workspace はマウントされたまま（復号された状態）で、keeper shell はログインしたまま。守りは画面ロック（ログインのパスワード）と、ハードリミット（Keeper へのログインから最長 8 時間で強制で閉じ、keeper shell も終える）。使い手がいなければ 30 分で閉じる。蓋を閉じる・手でスリープさせると、スリープの直前に強制で閉じる（[ccc2-workspace.md](ccc2-workspace.md) 2.2・10 章） |
| マウントしている間の、sandbox の外の同じ利用者のプロセス（ほかのアプリ・マルウェア） | OS の利用者の権限は同じ。seatbelt は ccc2 が起動したものにしか掛からない |
| 生きた Keeper のセッション（persistent login のトークン・ログインしたままの `keeper shell`）を盗まれる | セッションの間は鍵を取り出せる。persistent login を使わず、ログアウトまでの時間を短くする（4.3） |
| 許可のあるアカウントの Agent が読んだ中身 | claude の会話の記録（`accounts/<ID>/claude/projects/`）・ccc2 の chat.db・画面のログに平文で残り、Anthropic の API にも送られる。ディスクは FileVault 頼み。workspace の中身を扱うのは A・S のアカウントなので、アカウントのディレクトリ全体をほかのアカウントの sandbox で止める（5.2） |
| 許可のあるアカウントの Agent が、workspace の中身を worktree・Project に写して git に入れる | OS では止められない（読める以上は写せる）。指示と確かめで減らす（7 章） |
| 許可の無いアカウントの Agent が、sandbox の外で動くものに頼む | 段 1 で、実行基盤の socket・`open`・LaunchServices の直接の呼び出し（`lsopen`）・Apple Events・launchd のジョブ・`crontab`・`~/Library/LaunchAgents` を止め、gateway も同じ profile で囲んだ。シェルの設定（`~/.zshrc` など）に書いて人間の端末で動かす、上に無い XPC の口を使う、囲む前から動く claude daemon に移る、は残る（[ccc2-sandbox.md](ccc2-sandbox.md) 3.1） |
| 人間が Finder などで取り出したもの・アプリが作る写し（プレビューの一時ファイル・自動保存） | workspace の外に出たものは守れない。画面で注意を出す |
| root の権限を持つ攻撃者・ccc2 本体の書き換え | 対象外 |

## 3. 構成

### 3.1 置き場所（推し）

```
~/.ccc2/accounts/<ID>/
  workspace/                 ← 作業の場所（A・S はマウント先。B は普通のディレクトリ）
  workspace.sparsebundle/    ← A・S だけ。暗号化イメージ（中身は暗号化された bands）
  workspace.json             ← 設定と状態（鍵の取り出し先・自動で外す時間・最後に使った時刻。秘密は入れない）
```

- アカウントのディレクトリ（0700）の下に置く。Project の外なので、どの Project の作業からも同じパスで使え、git の管理の外になる
- パスは、レベルに関わらず同じ。B は暗号化しないだけで、口（パス・コマンド・Explorer・許可）は同じにする
- `CCC2_HOME` を変えたとき（試験・画面の確認）は、その下に作る
- 起動のときの権限の直し（`restrict_data_root`）は `workspace/` の中をたどらない（マウントしたボリュームの中を書き換えないため）
- マウント先の根は 0700 にする

案として、`~/.ccc2` の外（例: `~/ccc2-workspace/<ID>/`）に置くことも比べた。人間が Finder でたどりやすいが、
`~/.ccc2` の 0700 の門の外になり、ほかの Mac の利用者の権限の守りが別に要るので採らない。人間の入口はコマンドと Explorer にする。

### 3.2 プロセスと役割

| 役割 | 誰が | 内容 |
|---|---|---|
| 作る・マウントする・外す | ccc2 の GUI（本体） | 鍵を取り出し、hdiutil の標準入力へ流してすぐ手放す |
| 鍵の取り出し | `KeySource`（差し替えられる口。4 章） | Keeper / AWS KMS |
| 仕切り | `ccc2 exec`（Agent の直前に挟まるプロセス） | 許可の無いアカウントの workspace を止める profile で `sandbox-exec` を挟んで claude を起こす |
| 人間の口 | `ccc2 workspace …`・Explorer | 本体に頼んでマウントし、本体の権限で読み書きする |

## 4. 鍵の流れ

### 4.1 取り出し先の口（KeySource）

```rust
// 本実装の形（案）
trait KeySource {
    /// 新しい鍵を作り、取り出し先に預ける。返す値はメモリだけで使い、すぐ zeroize する
    fn create(&self, account: &str) -> Result<Secret>;
    /// 預けた鍵を取り出す。人間のログインのセッションが無ければ NeedLogin を返す
    fn fetch(&self, account: &str) -> Result<Secret, KeyError>;
}
```

`workspace.json` の `key_source` で選ぶ: `{"kind": "keeper", "record": "<レコードの UID>"}` / `{"kind": "kms", "key_id": "…", "region": "…"}`。

### 4.2 流れ

```
作る:  乱数 32 バイト ─→ 16 進 64 文字 ─→ KeySource::create（Keeper のレコードに入れる / KMS で包む）
                                    └→ hdiutil create -stdinpass（標準入力）→ 手放す
マウント: KeySource::fetch ─→ hdiutil attach -stdinpass -nobrowse -owners on -mountpoint …/workspace → 手放す
```

- 鍵は ccc2 のプロセスのメモリにだけ、マウントの間の数秒置く。ログ・エラー文・`Debug` に写さない（API の中継と同じ扱い）
- 取り出し先のコマンドの出力（Keeper の `get --format json`・`aws kms decrypt`）はパイプで受け、画面にもファイルにも出さない
- 鍵を変える: 新しい鍵で `hdiutil chpass -oldstdinpass -newstdinpass` …（本実装で確かめる）

### 4.3 Keeper Commander（推し）

- 鍵は Keeper のレコード（アカウントごとに 1 つ。例: フォルダ「ccc2」の「ccc2-workspace-<ID>」）の password の欄に入れる
- 人間は SSO のユーザー（会社の SSO でログインし、マスターパスワードは使わない）。デバイスは登録済み、persistent login は会社の設定で許されている、
  ログアウトまでの時間は既定 1 時間（会社の上限 12 時間）、と試作で分かった（試作の記録 4.1）
- Commander は、ログインしたセッションの中でしか値を読めない。別のプロセス（ccc2）から使う方法は 2 つ。比べ:

| | (a) ccc2 が `keeper shell` を持ち続ける（推し） | (b) persistent login に頼る |
|---|---|---|
| やり方 | ccc2 の専用の端末で `keeper shell` を起こし、人間がそこで SSO のログインをする。ccc2 はその端末に `get <UID> --format json` を打ち込み、応答を読む | 人間が一度ログインして persistent login を on にする。ccc2 はマウントのたびに `keeper --batch-mode get <UID> --format json` を起こす |
| セッションの置き場所 | `keeper shell` のプロセスのメモリだけ。終われば消える | デバイスのトークンが `~/Library/Application Support/.keeper/config.json` に残る |
| 盗難（Mac＋ログインのパスワード） | `keeper shell` が終わっていれば守れる。ccc2 はハードリミット・スリープ・終了のときに `keeper shell` を終える（画面のロックでは終えない） | ログアウトまでの時間が過ぎていなければ、マスターパスワード・SSO なしで値を取り出せる（試作 4.3） |
| ほかのアカウントの Agent | 端末は ccc2 だけが持つので届かない | 同じ利用者のプロセスは config.json で値を取り出せる。すべての Agent の sandbox で `.keeper/` を止める必要がある |
| 人間の手間 | ccc2 を起こし直す・スリープの後・ハードリミット（8 時間）ごとに SSO のログイン（ブラウザ） | ログアウトまでの時間ごとに 1 回 |
| 作り | 端末の画面を読んで応答を切り出す。その端末は画面のログ・会話の記録に残さない（値が画面に出るため）。打ち込むので値を作るときも引数に載らない | 簡単。応答の判定は「JSON として読めるか」で行う（セッションが無くても終了コードは 0。試作 4.3）。レコードを作るときは `$GEN` で Commander に値を作らせる |

- 推しは (a)。盗難対策（1 章）を崩さないため。(b) は試作のように手軽で、「ログアウトまでの時間を短くする（30 分など）・ccc2 が
  ロック・スリープのときに `keeper logout` を流す・`.keeper/` を sandbox で止める」を組めば受け入れられる範囲だが、
  時間の間の盗難は守れない。どちらにするかは人間が決める（9 章）
- (b) のとき、ログアウトまでの時間が過ぎた後に SSO のログインがやり直しになるか（persistent login のトークンだけで開き直さないか）は確かめていない
- セッションが無ければ、ccc2 は「Keeper にログインしてください」と画面に出し、マウントしない（Agent には workspace が無いと伝わる）
- 段 2 で (a) を本実装した（[ccc2-workspace.md](ccc2-workspace.md) 3 章）。ログアウトまでの時間は「操作しない時間」で数える
  （Commander のソースで確かめた。同 10 章）。段 3・4 で、ccc2 はハードリミット（ログイン＋8 時間）・スリープ・終了で keeper shell を終え、
  ロックでは終えないようにした。人間は this-device timeout をハードリミットと同じ 8 時間にする（上限は会社の 12 時間）

### 4.4 AWS KMS（差し替えの例）

- 作る: `GenerateDataKey`（AES_256）→ 平文の鍵を hdiutil へ、暗号化された鍵（CiphertextBlob）を `workspace.key.kms` に置く
- マウント: `Decrypt(CiphertextBlob)` → 平文の鍵を hdiutil へ
- 守りは AWS の認証（SSO の短いセッション）。暗号化された鍵のファイルを盗まれても、AWS の認証が無ければ戻せない
- 呼び出しは SDK か `aws kms decrypt --output text --query Plaintext` をパイプで受ける（今回は試していない）

## 5. アカウントの許可

### 5.1 持ち方

- 自分のアカウントの workspace は、そのアカウントの Main・Epic Agent が普通のファイルとして読み書きできる（pipeline もそのまま流せる）
- ほかのアカウントの workspace には、既定で届かない。この「届かない」を seatbelt で作る
- 設定は `config.json` のアカウントに `workspace: {enabled, auto_unmount_min, key_source}` を足す。許可の表は 5.3 の案で決まる

### 5.2 seatbelt の掛け方

- `ccc2 exec … -- claude …` を `ccc2 exec … -- /usr/bin/sandbox-exec -f <profile> -- claude …` にする（`launch.rs` の `wrap`）。
  `ccc2 exec`（API の中継）は sandbox の外に残し、claude から下だけに掛ける
- profile はアカウントごとに起動のときに作る（`accounts/<ID>/sandbox.sb`・0600）。止めるもの:
  - ほかのアカウントのディレクトリ全体（`~/.ccc2/accounts/<他>/`）: workspace・イメージだけでなく、会話の記録・chat.db・画面のログにも中身が入りうるため
  - 生のデバイス（`^/dev/r?disk[0-9]`）・DiskArbitration への接続（外す妨害）
  - Keeper Commander の設定（`~/Library/Application Support/.keeper/`）: persistent login のトークンで鍵を取り出せるため。許可のあるアカウントの Agent も鍵は要らないので、すべての Agent で止める
  - 抜け道: ccc2 の実行基盤の socket（自分のアカウントの `rt/` も。新しい端末を sandbox の外で起こせるため）、`job-creation`、
    `appleevent-send`、`/usr/bin/open`・`/usr/bin/osascript`・`/bin/launchctl` の起動
- MCP の gateway（アカウントごとの常駐）が起こす MCP サーバーも、同じ profile で起こす（gateway 経由で読めないように）
- claude が会話を claude daemon に移すとき、daemon は claude の子として起きるので sandbox を引き継ぐ。
  launchd のサービスとして入れた daemon（`claude daemon install`）は引き継がないので、ccc2 のアカウントでは使わない（sandbox の中からは `job-creation` で入れられない）。
  囲む前から動いている daemon に会話が移ると sandbox の外で続くので、入れるときはエージェントを起こし直す
- 段 1 で実装した（Epic #285）。入れ方・profile の中身・確かめの記録は [ccc2-sandbox.md](ccc2-sandbox.md)
- seatbelt（sandbox-exec）は Apple が「非推奨」としているが、macOS 26.7 で動き、Chrome・Bazel なども使っている。動かなくなったら
  workspace の機能を止めて理由を出す（代わりの作りを重ねない）

### 5.3 レベルの違うアカウントの間（案。決めるのは人間）

決まりごと「高いレベルで知ったことを低いレベルに渡さない」（`Level::can_read`: 自分以下を読める、`can_write`: 自分以上へ書ける）との兼ね合い。

| 案 | 内容 | 決まりとの兼ね合い | 作りやすさ |
|---|---|---|---|
| **1. 自分の分だけ（推し・最初の版）** | どのアカウントも、ほかの workspace に届かない | 流れが起きないので必ず守れる | 一番簡単。profile は「ほかの全部を止める」だけ |
| 2. 上が下を読むだけ | S は A・B の、A は B の workspace を読める（書けない） | `can_read` と同じ向き。上の Agent が下のデータを使う作業（例: B の集計を S の分析で使う）ができる | 下が A のときは、下の鍵でマウントが要る（下のアカウントの許可を兼ねる）。profile は `file-write*` だけ止める |
| 3. 下から上への受け取り箱 | 下のアカウントは上の workspace の `inbox/` にだけ書ける（読めない） | `can_write` と同じ向き | profile が細かくなる。上の側で inbox を確かめる手順が要る |

推しは「まず案 1 で作り、必要になったら案 2 を足す」。案 2 でも、下の Agent が上を読む向き（S → B の流れ）は作らない。
どの案でも、人間が Explorer・Finder でアカウントをまたいで写すことは止めない（人間の判断に任せ、画面で注意を出す）。

## 6. 人間の口（見る・出し入れする）

### 6.1 コマンド

```
ccc2 workspace status [--account <ID>]       マウントしているか・最後に使った時刻・使っているプロセス
ccc2 workspace mount | umount [--force]       （mount は Keeper のセッションが要る）
ccc2 workspace ls [パス]
ccc2 workspace put <手元> [workspace の中のパス]   入れる（フォルダごとも）
ccc2 workspace get <workspace の中のパス> <手元>   取り出す
ccc2 workspace mv | rm <workspace の中のパス>
ccc2 workspace open                           Finder で開く
```

- コマンドは GUI（本体）に頼んで動く（鍵を扱うのは本体だけ）。workspace の外を指すパス（`..`・リンクの先）は拒む
- `--account` が無いときは、今のアカウント（`CCC2_ACCOUNT`。Agent の中からは使わせない）
- 試作の `scripts/secure-folder-poc/secure_cli.py` がこの形（入れる・取り出す・消す・自動で外すを確かめた）

### 6.2 Explorer と Finder

- Explorer の根に「workspace（<アカウント>）」を足す。外していれば「マウント」のボタン（Keeper のログインを促す）
- 一覧・プレビュー（Markdown など今の Explorer のまま）、ドラッグ＆ドロップで入れる、右クリックで「取り出す…」「消す」「Finder で開く」
- 「選んだ範囲を引用して入力欄に入れる」は、同じアカウントの Main・Epic Agent にだけ出す（ほかのアカウントに渡さない）
- Finder: `open <マウント先>`。`-nobrowse` なのでサイドバーには出ないが、開けば普通に出し入れできる

### 6.3 人間が開いている間と、閉じ忘れ

- 人間が開いている間も、ほかのアカウントの Agent は sandbox の中なので届かない（profile はマウントの有無に関わらず同じ）
- 閉じ方（段 3・4 で本実装。[ccc2-workspace.md](ccc2-workspace.md) 2 章。下の段 2 までの案を置き換えた）:
  - 人間が「Finder で開く」で開いている間は、人間を使い手として数える。「閉じる」で人間の分を終える
  - 使い手（人間・印のある Epic の Agent が動いている間）が 0 になって 30 分で閉じる。FSEvents の数え方は作らない（使い手の数で決める）
  - 閉じ忘れても、ハードリミット（Keeper へのログイン＋8 時間）で強制で閉じる。スリープ・ccc2 の終了でも強制で閉じる。画面のロックでは閉じない
  - ふつうに閉じるときは必ず `hdiutil detach`（デバイスごと切り離す）。`diskutil unmount` はボリュームだけが外れ、復号されたデバイスが残る（試作 2.2）。
    外した後に `hdiutil info` で、そのイメージが残っていないことを確かめる。使用中なら強制せず、使っているプロセスの名前を記録に出してやり直す
  - 強制で閉じるとき（`-force`）は、使っていた Agent に知らせ、Task Board に記録する
- 閉じた後に Agent が使おうとしたら、パスは空のディレクトリ（書けないように 0500 にしておく）。Agent が動いていれば使い手なので ccc2 が開こうとする（ログインが要れば画面に欄を出す）。閉じたままなら人間に頼むよう、ccc2 の指示に書く

## 7. Epic の worktree・共有するディレクトリとの関係

- Agent への渡し方: (1) claude の起動の引数 `--add-dir ~/.ccc2/accounts/<ID>/workspace`（作業の場所として認め、毎回の確認を出さない）、
  (2) 環境変数 `CCC2_WORKSPACE`、(3) Epic Agent・Main の役割の説明に「workspace の場所と決まり」を足す
- worktree の中にリンクは置かない（共有するディレクトリの `.shared` と違い、git の作業の場所に置くと `cp -L`・`rsync` などで中身が worktree に写りうるため）
- 決まり（指示に書く）: workspace の中身とそこから作ったデータは worktree・Project に写さない。成果物は workspace の中に置き、
  `artifact_add` に workspace のパスで記録する。コードや設定に workspace の絶対パスを書かず `CCC2_WORKSPACE` を使う
- 確かめ（本実装の 4 段目・任意）: Epic の終わり（マージの前）に、差分の中に workspace のファイルと同じ中身（ハッシュ）が無いかを見る
- 共有するディレクトリ（`.shared` など）は Project ごとで、ほかのアカウントの Agent も同じ Project なら使う。workspace の代わりにはしない

## 8. 本実装の段取りと見積もり

| 段 | 内容 | 大きさ |
|---|---|---|
| 1（済み。#285） | seatbelt を Main・Epic Agent の起動に入れる（profile の生成・`wrap`・gateway の MCP サーバー・claude daemon の確かめ）。抜け道（open・Apple Events・launchd）を詰める。ccc2-mcp・gateway・plugin がほかのアカウントのディレクトリを読まないことを確かめる。`docs/ccc2-security.md` に追記（EDR に見える振る舞いが増える） | Epic 1〜2 |
| 2（済み。#286） | workspace の作成・マウント・外す（B は普通のディレクトリ）。`KeySource` と Keeper（ccc2 の端末で持つ `keeper shell`）。自動で外す。最低限の `ccc2 workspace status/mount/umount`。[ccc2-workspace.md](ccc2-workspace.md) | Epic 1〜2 |
| 3（済み。#288） | Agent への渡し方（Epic の印・`--add-dir`・環境変数・指示・印の無い Epic の sandbox）と、使い手で決める開け閉め・ハードリミット・スリープの止め | Epic 1 |
| 4（済み。#288） | 人間の口（画面の「Finder で開く」「閉じる」と状態・`ccc2 workspace open/close`）と、git に入れないための確かめ（report_done）。Explorer の口（根・出し入れ）は作っていない（Finder で出し入れする） | Epic 1 |
| 5 | （必要なら）レベルの違うアカウントの間の案 2・KMS | Epic 1 |

段 1 は workspace が無くても意味がある（アカウントの仕切りを OS の側で強める）ので、先に入れて普段の作業が壊れないかを見るのがよい。

## 9. 決めること（人間）

- レベルの違うアカウントの間をどうするか（5.3。推しは案 1）
- Keeper の持ち方（4.3。推しは (a) ccc2 が `keeper shell` を持つ。(b) persistent login は手軽だが、ログアウトまでの時間の間の盗難を守れない）
- 置き場所（3.1。推しは `~/.ccc2/accounts/<ID>/workspace/`）と、自動で外すまでの時間（推し 30 分）
