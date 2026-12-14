# workspace（暗号化フォルダ）の試作の記録（Epic #281）

設計は [ccc2-secure-workspace.md](ccc2-secure-workspace.md)。ここは、試作で何を確かめたかと結果の記録。

- 環境: macOS 26.7.3（25G342）、Python 3.15、Claude Code（`claude --version` が起動することだけ確かめた。本物の claude の会話は動かしていない）
- 試作のコード: `scripts/secure-folder-poc/`（本体には入れていない。標準ライブラリの Python だけで動く）
- 一時のファイル: worktree の `tmp/`（.gitignore 済み）。データはすべて架空のもの（「架空 太郎」など）
- 鍵（hdiutil のパスワード）は各スクリプトのメモリにだけ置き、標準入力で hdiutil に渡した。出力するのは長さだけ

| スクリプト | 確かめること | 結果 |
|---|---|---|
| `hdiutil_poc.py` | 暗号化 sparsebundle を作る・マウント・外す | 11/11 期待どおり（1 章） |
| `seatbelt_poc.py` | sandbox-exec のプロセスの木から読めない・ほかの作業は動く | 36/36 期待どおり（2 章） |
| `seatbelt_hardened_poc.py` | 抜け道（launchd・open・Apple Events・実行基盤の socket）を止める規則 | 8/10。open と Apple Events は止められず（2.3） |
| `put_get_poc.py`（`secure_cli.py` を動かす） | 人間がコマンドで入れる・取り出す・消す、自動で外す | 18/18 期待どおり（3 章） |
| `keeper_poc.py` | Keeper Commander で読み書き・取り出した値でマウント・セッションが無いとき | 6/7。persistent login が `--new-login` でも効いた（4 章） |

## 1. hdiutil（暗号化 sparsebundle）

`python3 -I scripts/secure-folder-poc/hdiutil_poc.py tmp/secure-poc2`

- `secrets.token_hex(32)`（256 ビット・16 進 64 文字）を鍵にし、`hdiutil create … -encryption AES-256 -stdinpass` に
  NUL 終端で標準入力から渡して作れた（約 1 秒）。`-passphrase`（コマンドラインに出る）は使わない
- `hdiutil attach -stdinpass -nobrowse -owners on -mountpoint <パス>` で、決まったパス（試作では worktree の中、
  つまり `~/.ccc2/accounts/<ID>/…` の下）にマウントできた（約 0.4 秒）。`mount` の表示は `apfs, local, nodev, nosuid, journaled, nobrowse, mounted by <自分>`
- 管理者の権限は要らない（利用者の権限だけで作る・マウント・外すができる）
- 違う鍵では `attach failed - 認証エラー` で失敗する。正しい鍵でマウントし直すと中身が読める
- 外した後は、マウント先は空のディレクトリに戻る
- 使っているプロセス（cwd を中に置いたもの）があると、普通の `detach` は `リソースが使用中です` で失敗する（`-force` なら外せる）
- `-nobrowse` のボリュームは Spotlight の索引が無効（`mdutil -s` が `Indexing disabled.`・`mdfind -onlyin` で 0 件）
- 鍵の文字列は作業ディレクトリのどのファイルにも無く、架空のデータの平文も sparsebundle の中（`bands/` など）に無い
- 生のデバイス（`/dev/diskN`・`/dev/rdiskNs1`）は利用者が持ち主（0600）で、sandbox の外の同じ利用者のプロセスからは読める（2 章で止める）
- 初回の試しで、外すのに 10 秒かかったことがあった（マウント直後の索引の調べと思われる。2 回目以降は 0.1 秒）

## 2. seatbelt（sandbox-exec）

### 2.1 読み書きが止まるか

`python3 -I scripts/secure-folder-poc/seatbelt_poc.py tmp/secure-poc-sb2 .`

profile は「既定は許し、守る場所だけを止める」:

```scheme
(version 1)
(allow default)
(deny file-read* file-write*
  (subpath "<マウント先>") (subpath "<sparsebundle>") (regex #"^/dev/r?disk[0-9]"))
(deny mach-lookup (global-name "com.apple.DiskArbitration.diskarbitrationd"))
```

sandbox-exec の下の `/bin/sh` から（その子・孫も含めて）止まったもの:

- `cat`・`ls`・`stat`・書き込み・Python の `open`・`bash → python` の孫プロセス・`find` で探す
- シンボリックリンク経由・`/.vol/<dev>/<inode>` 経由（実体のパスで判定される）
- sparsebundle の `bands/` を読む・写す（暗号化されたままのイメージを持ち出せない）
- 生のデバイス（`/dev/rdiskN`・`/dev/rdiskNs1`。復号された APFS のブロックが読める経路）
- 入れ子の `sandbox-exec -p '(allow default)'` で緩める（`sandbox_apply: Operation not permitted`。sandbox は外せない）
- `hdiutil detach`（`その操作は許可されていません`）

### 2.2 ほかの作業が動くか

同じ profile の下で動いたもの: `git status`・`git log`・`git worktree list`、作業ディレクトリへの書き込み、
Python と pipe、localhost の TCP、unix socket（守る場所の外）、`scutil --dns`、`security list-keychains`（項目は読まない）、
`hdiutil info`、`df`、`ssh -V`、`claude --version`。外の通信（Anthropic の API・git の push など）は c11 のため試していない。

`diskutil unmount` だけは、DiskArbitration（sandbox の外の常駐）に頼むので、`file-*` の規則では止まらず外せてしまった
（読めはしないが、使っている最中に外す妨害はできる）。`diskarbitrationd` への `mach-lookup` を止めると
`diskutil unmount` が失敗し、git・`df`・`claude --version` は動いたままだった。

`diskutil unmount` で外したものは、ボリュームだけが外れ、イメージのデバイス（`/dev/diskN`）は復号されたまま
接続が残っていた（`hdiutil info` に出る）。この状態では鍵なしでマウントし直せるので、ccc2 が外すときは必ず
`hdiutil detach`（デバイスごと切り離す）を使い、外した後に `hdiutil info` で残りが無いことを確かめる。

許可のあるアカウント（sandbox なし）からは、普通のファイルとして読め、pipe でも流せた。

### 2.3 抜け道（sandbox の外で動くものに頼む）

`python3 -I scripts/secure-folder-poc/seatbelt_hardened_poc.py tmp/sb-h .`

sandbox はプロセスの木にしか効かない。sandbox の外で動くものに頼めば、そのプロセスが代わりに読める。

| 抜け道 | 試した規則 | 結果 |
|---|---|---|
| ccc2 の実行基盤（ccc2-runtime）の unix socket に頼んで新しい端末を起こす | `(deny network-outbound (subpath "<rt>"))` | 止まった（Python の `connect` が `Operation not permitted`）。ほかの unix socket は使える |
| `open`（LaunchServices でアプリを起こす） | `mach-lookup` の `com.apple.coreservices.*`・`com.apple.lsd*` を止める | **止まらなかった**（`open -g -R` が動いた）。`(deny process-exec (literal "/usr/bin/open"))` なら止まる |
| Apple Events（ほかのアプリに頼む） | `(deny appleevent-send)` | 判定できず（自分宛ての試しは Apple Event を送らない。ほかのアプリ宛ては TCC の確認が出るので試していない） |
| launchd のジョブ（`launchctl submit`） | `(deny job-creation)` | 規則は受け付けられた。効くかは試していない（launchd への登録は EDR に見られるため） |

`/usr/bin/open`・`/usr/bin/osascript`・`/bin/launchctl` の起動は `process-exec` で止められ、そのとき git・`claude --version`・Python は動いた。
ただし、同じ API を直接呼ぶプログラム（自分で書いたもの）は止められない。設計の「残るすき間」に書く。

## 3. 人間の出し入れ（コマンド）

`python3 -I scripts/secure-folder-poc/put_get_poc.py tmp/secure-poc-pg`

`secure_cli.py`（本実装の `ccc2 workspace …` に当たる）を、人間の操作の代わりに順に動かした。

- `init`・`mount`（鍵は親から標準入力で受け、hdiutil の標準入力へ流すだけ）
- `put`: 手元のフォルダごと・ファイル 1 つを入れられた。`ls` で見えた
- `get`: 取り出したフォルダが、入れたものと中身まで同じ（`filecmp`）
- `rm`: 消せた。`get ../../…` のように workspace の外を指すものは拒む
- 自動で外す（`idle-umount <秒>`）: 最後の操作から指定の秒が過ぎていなければ外さない。使っているプロセスがあれば外さず、
  そのプロセスの名前（`sleep`）を示す。使い終わって時間が過ぎれば外れ、中身は見えなくなる
- マウントし直すと、前に入れたものが残っている

Finder の口（`secure_cli.py open` → `open <マウント先>`）は、画面に窓が出るので試していない（`-nobrowse` でもパスを開けば Finder で見られる）。

## 4. Keeper Commander

`python3 -I scripts/secure-folder-poc/keeper_poc.py tmp/keeper-poc`（6/7。残りの 1 件は 4.3 の発見）

### 4.1 人間が行ったこと（自分のターミナルで。2026-12-14）

| 手順 | 結果 |
|---|---|
| `keeper shell` でログイン | SSO のユーザー（Is SSO User: True） |
| `this-device`（変える前） | Data Key Present: YES・IP Auto Approve: ON・Persistent Login: OFF・Logout Timeout: 1 hour・Enterprise Timeout: 12 hours・Effective Timeout: 1 hour |
| `this-device register` | 「Device already registered」（登録済み） |
| `this-device persistent-login on` | 成功（会社の管理者の設定では止められていない） |
| `this-device timeout 30m` | 単位 `m` は使えないエラー。単位は `years/y`・`months/mo`・`days/d`・`hours/h`・`minutes/mi`。`30mi` で成功 |

- 設定は `~/Library/Application Support/.keeper/config.json`（Keychain ではなかった。デバイスの鍵が入るので、エージェントは読んでいない）

### 4.2 エージェントが別のプロセスから試したこと（persistent login が on の間）

| 試したこと | 結果 |
|---|---|
| `keeper --batch-mode mkdir -uf ccc2-secure-poc` | 成功（2.5 秒） |
| `record-add --folder ccc2-secure-poc -t ccc2-secure-poc -rt login` に、password の欄を Commander の乱数（`$GEN:crypto,64`）にする指定 | 成功（4.0 秒）。値は Commander の中の乱数で作らせ、コマンドラインに値を載せない。作ったときの出力に値は無い |
| `get <UID> --format json` を 2 回 | 読めた（各 2.7 秒）。値の長さは 143 文字（`crypto,64` の指定と違うが、鍵としては十分）。2 回の値は一致（SHA-256 を比べた） |
| 取り出した値で暗号化 sparsebundle を作る → 外す → 取り出し直してマウントし直す | 成功（取り出しは 3.4 秒） |
| `--new-login`（persistent login を使わない、の指定）で `get` | **読めてしまった**（`--batch-mode` と一緒だと、persistent login で開いた） |

値は Python のメモリにだけ置き、出力したのは長さと一致だけ。

### 4.3 分かったこと

- **persistent login が on の間は、同じ macOS の利用者のどのプロセスからも、マスターパスワード・SSO なしで値が取り出せる。**
  sandbox の中の Agent も、`~/Library/Application Support/.keeper/` を読めれば取り出せる。Mac とログインのパスワードを持つ人も同じ
  （盗難対策が崩れる）。persistent login に頼るなら、すべての Agent の sandbox でこのディレクトリを止める必要がある
- セッションが無いとき（persistent login を off にした後）: `keeper --batch-mode get … --format json` は、標準入力が無ければ尋ねて止まらずに
  1.1 秒で終わる。**終了コードは 0** で、JSON の代わりに「Persistent login is not working in this non-interactive environment…」を出す。
  呼ぶ側は終了コードを信じず、JSON として読めるかで判定する
- 1 回の呼び出しに 2.5〜4 秒かかる（毎回ログインのやり取りをするため）。マウントのたびに 1 回なら問題ない
- `record-add` の欄の値は引数で渡す作り（`password=…`）なので、ccc2 が作った値をそのまま渡すとプロセスの一覧に出る。
  `$GEN` で Commander に作らせるか、ログインしたままの `keeper shell` の端末に打ち込む（引数に載らない）

### 4.4 後片付け（済んだこと・人間に頼むこと）

- 済み（エージェント）: レコード「ccc2-secure-poc」を `rm -f`、フォルダを `rmdir -f`、`this-device persistent-login off`。
  その後の `logout` は、persistent login を off にしたためにセッションが開けず空振りした（上の文が出た）
- 人間に頼むこと（自分のターミナルで）:
  1. `keeper shell` でログインし、`this-device` で Persistent Login が OFF になっていることを確かめる
  2. `this-device timeout 1h`（ログアウトまでの時間を元の 1 時間に戻す。30 分のままでよければ不要）
  3. Keeper の画面の「削除済みアイテム」に試験のレコードが残っていれば消す
  4. `logout` で抜ける
- `uv tool uninstall keepercommander` で Commander を外せる（本実装で使うなら残す）
