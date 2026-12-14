# アカウントの workspace（暗号化 workspace の段 2・Epic #286）

設計と脅威のモデルは [ccc2-secure-workspace.md](ccc2-secure-workspace.md)、sandbox は [ccc2-sandbox.md](ccc2-sandbox.md)。
ここは、段 2 で作ったものの使い方と作りの記録。コードは `crates/ccc2/src/account_ws/` と `crates/ccc2/src/orchestrator/workspace.rs`。

## 1. 入れ方

config.json のアカウントに `workspace` を書いたアカウントだけに作る（書かなければ今までどおり何も作らない）。

```json
{
  "id": "work-a",
  "level": "A",
  "workspace": {
    "auto_unmount_min": 30,
    "size_gb": 100,
    "key_source": { "kind": "keeper" }
  }
}
```

| 項目 | 意味（既定） |
|---|---|
| `enabled` | 使うか（`true`）。`false` にすると、作ったものを残したまま使わない |
| `auto_unmount_min` | 最後に使ってから自動で外すまでの分（30。0 なら自動では外さない） |
| `on_lock` | 画面のロックの扱い（`keep`: 終えない・外さない〔既定〕。`end`: keeper shell を終え、外せる workspace を外す）。スリープ・ccc2 の終了ではいつも終える（3.3） |
| `size_gb` | 暗号化イメージの大きさの上限（100。使った分だけ増える） |
| `key_source` | 鍵の取り出し先。`{"kind": "keeper"}`（既定）か `{"kind": "kms", …}`（段 5。いまは「まだ作っていません」で失敗する） |
| `key_source.record` | Keeper のレコードの UID（書かなければ、最初に作るときに ccc2 が作り、`workspace.json` に覚える） |
| `key_source.command` | keeper の実行ファイル（書かなければ PATH から探す） |

置き場所（アカウントの保存場所 `~/.ccc2/accounts/<ID>/` の下）:

| パス | 中身 |
|---|---|
| `workspace/` | 作業の場所。A・S はマウント先（外している間は空で、書けない 0500）。B は普通のディレクトリ（0700） |
| `workspace.sparsebundle/` | A・S だけ。AES-256 の APFS sparsebundle |
| `workspace.json` | 最後に使った時刻・鍵のレコードの UID・ログイン待ちか・最後の操作の結果（秘密は入れない） |
| `workspace.request` | コマンドから本体への「マウントして」の印（本体が読んだら消す） |

起動のときの権限の直し（`restrict_data_root`）は `workspace/` の中をたどらない。

## 2. コマンド（人間の最低限の口）

```
ccc2 workspace status [--account <ID>]
ccc2 workspace mount  [--account <ID>] [--wait <秒>]     （既定 120 秒待つ）
ccc2 workspace umount [--account <ID>] [--force]
```

- `--account` が無ければ `CCC2_ACCOUNT`、それも無ければ `default_account`
- `mount`: B はその場で作る。A・S は鍵を扱う本体（ccc2 の画面）に `workspace.request` で頼み、結果（`workspace.json` の最後の操作）を待つ。
  Keeper にログインしていなければ「Keeper にログインしてください」と出る（画面の欄でログインすると、続けてマウントする）
- `umount`: その場で `hdiutil detach`。使っているプロセスがあれば外さず、名前と pid を出す（`--force` で強制）。
  外した後に `hdiutil info` でデバイスが残っていないことを確かめる。マウントが外れてデバイスだけ残っていれば、デバイスを指して外す
- sandbox の中（Agent）からは `mount` できない（`workspace.request` に書けない。3 章）。`status` は読める
- 出し入れ（`put`・`get` など）と Explorer の口は段 3・4

## 3. 流れ

### 3.1 作る・マウントする（A・S）

1. 本体（アカウントごとのオーケストレーター）が `workspace.request` を見つける
2. keeper shell が動いていなければ、実行基盤の端末「keeper」で `keeper shell` を起こす（sandbox の外。Keeper の設定を読むため）
3. 画面の最後の行が `Not logged in>` か、ログインの途中の問いなら、画面の上に「Keeper にログインしてください」の欄を出す。
   欄には keeper shell の画面と、打ち込む欄（`login <メール>`・選択肢・SSO のトークン）と「やめる」がある。10 分待ってログインが無ければやめる
4. プロンプト（`My Vault>` など）になったら、欄を消して画面の読み直しを止め、次を打ち込む:
   - レコードが無ければ `record-add -t ccc2-workspace-<ID> -rt login` に、password の欄を `$GEN:rand,64` にする指定を付ける（値は Commander が作る。応答の UID を `workspace.json` に覚える）
   - `get <UID> --format password` → 応答の 1 行（空白なし・32 文字以上）を鍵として受け取る → `clear` で画面を消す
5. `hdiutil create -encryption AES-256 -stdinpass`（初回だけ）→ `hdiutil attach -stdinpass -nobrowse -owners on -mountpoint …/workspace`。
   鍵は NUL で終えて標準入力に流し、すぐ 0 で上書きして捨てる。マウント先の根は 0700

応答の切り出し（`keeper.rs`）: 打ち込んだ行（「プロンプト＋コマンド」）の次から、同じプロンプトがまた出るまでを応答とみなす。
応答が鍵の形でなければ（エラー文など）、中身を出さずに「鍵の形ではありません（n 行）」で失敗する。時間切れのときにプロンプトが
ログインしていない形なら、セッションが切れたとみなしてログインを待つ。

### 3.2 自動で外す

- 30 秒ごとに確かめる。最後に使った時刻から `auto_unmount_min` 分たっていれば `hdiutil detach`（強制しない）
- 「使った」に数えるもの: ccc2 の口の操作（マウント・`ccc2 workspace mount`）、このアカウントの Epic Agent・Main session が作業中であること
  （作業中は使ったことにして外さない）。使っているプロセス（`lsof` で、開いているファイル・作業ディレクトリがあるもの）がいれば
  外さず、名前を画面の記録に出し（10 分に 1 回）、次の回にやり直す
- 設計にあった FSEvents（Finder の読み書き）での数え方はまだ作っていない（開いたままのファイルは `lsof` で見える）

### 3.3 画面のロック・スリープ・終了

- `session_watch.rs`: 2 秒ごとに `CGSessionCopyCurrentDictionary` の `CGSSessionScreenIsLocked` を見る。スリープは、壁の時計と
  スリープの間は進まない時計（`Instant`）の進みの差（30 秒以上）で知る
- スリープのとき: keeper shell の端末を終え（セッションはプロセスのメモリにしか無いので消える）、ログイン待ちをやめ、
  外せる workspace を外す（使っているプロセスがあれば外さず記録に出す）
- 画面のロックのとき（既定 `on_lock: "keep"`）: 何もしない。ロックの間も Agent はそのまま workspace を使える（人間は頻繁にロックするため。12-14 に人間が決めた）。
  `on_lock: "end"` にすると、スリープと同じく keeper shell を終えて外す（盗難への守りを強めたいとき）
- 自動で外した後のマウントし直し: 30 分使われずに外した後、このアカウントの Epic Agent・Main session が作業を始めたら、keeper shell が動いていて
  ログインしたままなら、人間に頼まずに鍵を取り出してマウントし直す（ロックの間も）。keeper shell が無い・ログインしていない・
  Keeper のセッションが切れているときは、ログインの欄を出さずにやめて記録に出す（人間が `ccc2 workspace mount` で開く）。
  人間が `ccc2 workspace umount` で外した後は、マウントし直さない
- ccc2 の終了（⌘Q も「アプリだけ終了」も）: 終了の処理の中で、workspace を使うすべてのアカウントの keeper shell を終え、外せるものを外す。
  アカウントの画面を閉じたとき（オーケストレーターが終わるとき）も同じ
- 前の回の ccc2 が落ちて keeper shell が残っていれば、つながった最初の回に終える

### 3.4 B（暗号化しない）

`mount` はディレクトリを作るだけ、`umount` は「外すものはありません」、自動で外すことはしない。パス・コマンド・sandbox の扱いは A・S と同じ。

## 4. 秘密の扱い

- 鍵は `Secret`（`Debug` に中身を出さない・捨てるときに 0 で上書き）に入れ、hdiutil の標準入力にだけ渡す。コマンドライン・環境変数・
  ログ・エラー文・`workspace.json` に出さない
- keeper shell の画面の文字（鍵を含む）は、読んだら 0 で上書きして捨てる。画面に出すのはログインを待つ間だけ。鍵を読む前に欄を消し、
  共有の状態に残った画面も捨てる。Epic Agent の画面のログ（`logs/epic-<ID>.txt`）のような保存はしない
- 残るもの: 実行基盤（ccc2-runtime）の端末の履歴のメモリ（keeper shell を終えると消える）、hdiutil・実行基盤との受け渡しの途中のバッファ。
  実行基盤の socket には sandbox の中の Agent はつなげない（段 1）。sandbox を入れていないアカウントの Agent は、同じ利用者として
  実行基盤につなぎ、ログインしたままの keeper shell に打ち込めてしまう。A・S のアカウントで workspace を使うなら、すべてのアカウントで sandbox を入れる
- 偽の keeper（架空の鍵）で画面の流れを動かし、画面の画像・ログ・試験用の保存場所のファイルに鍵の文字が無いことを確かめた（5 章）

## 5. 確かめの記録（2026-12-14・macOS 26.7.3）

| 確かめ | 結果 |
|---|---|
| 単体テスト（`cargo test -p ccc2 account_ws`） | 20 件（設定の読み方・B の口・頼みの印・hdiutil info と lsof の読み方・keeper shell の応答の切り出し〔ログインしていないと何も打たない・エラー文を鍵にしない・$GEN で作らせる〕） |
| 実物の hdiutil（`cargo test -p ccc2 account_ws -- --ignored`） | 作る→書く→使用中（`sleep` の作業ディレクトリ）は外さず名前を示す→Agent 作業中は外さない→31 分前の最後の使用で自動で外れる→デバイスが残らない→外した後は書けない→違う鍵は失敗→取り出し直して中身が戻る→状態のファイルに鍵が無い |
| `scripts/workspace-check/check.py`（架空のアカウント hi=A・lo=B） | 41/41。6 章 |
| 偽の keeper で画面の流れ（`.shared/e286/smoke.sh`） | ログイン待ちの欄が出る→`login` を打つ→レコードを作って鍵を取り出し、イメージを作ってマウント→ccc2 の終了で keeper shell を終えて外す。鍵の文字は画像・ログ・ファイルに無い |
| 本物の Keeper（人間の SSO のログイン。12-14） | 想定どおり。SSO のログイン→$GEN でレコードを作る→鍵の取り出し→マウント→status→umount→ログインなしで再マウント。⌘Q で keeper shell が終わって外れ、起動し直した後はログインを求められた。画面のロックでも keeper shell が終わって外れた（このときはロックで終える作り。その後、既定を「ロックでは終えない」に変えた。変えた後の動きは本物の Keeper では試していない） |
| ロックの扱い（`session_watch` の単体テスト） | 既定ではロックで終えず、`end` ならロックで終える。スリープはいつも終える。ロックとスリープを別に数える |

## 6. sandbox との関係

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

## 7. Keeper のログアウトまでの時間

Keeper Commander 18.1.12 のソース（`cli.py`・`ttk.py`・`loginv3.py`）で確かめた:

- **操作しない時間で数える。** サーバーのセッションは、最後に API を呼んでからの時間（`this-device timeout` の値。今は 30 分）で切れる。
  keeper shell はコマンドを打つたびに、その時間の半分を過ぎていれば keepalive を送ってから実行する。ただしプロンプトで待っている間は
  送らないので、何も打たずにその時間がたつと、次のコマンドはセッション切れになる（ccc2 はログインを待つ扱いにする）
- keeper shell 自体は、会社の設定 `logout_timer_desktop`（12 時間）のあいだ何も打たなければ、自分で終了する（`force_quit`）
- ccc2 はスリープ・ccc2 の終了で keeper shell を終える。画面のロックでは既定で終えない（3.3）ので、ロックの間は
  keeper shell がログインしたまま残り、セッションはこの時間がたつまで生きる

「ロックでは終えない」設定（既定の `on_lock: "keep"`）のとき、ロック中は次の状態が続く:

- workspace はマウントされたまま（中身は復号された状態）
- keeper shell はログインしたままで、Keeper の `this-device timeout`（操作しない時間で数える）が切れるまでは鍵を取り出せる

したがって、ロック中の守りは Mac の画面ロック（ログインのパスワード）だけになる。終わるのは、スリープ・ccc2 の終了・Keeper の時間切れのとき
（workspace は、使われなければ 30 分で自動で外れる）。守りを強めたいときは `on_lock: "end"` にする。

勧める値: **時間は「ロックしたまま席を離れる長さ」に合わせて選び、persistent login は切ったまま。** Keeper の時間を長くすると、
ロック中にセッションが生きる時間も延びる。一方で、自動で外した後に Agent の作業でマウントし直す（3.3）には、最後の取り出しから
次の取り出しまでセッションが生きている必要があり、`auto_unmount_min`（30 分）以下だと、マウントし直しはほぼいつもセッション切れになって
人間の SSO のログインが要る。上限は会社の 12 時間。人間は「その間の値」を選んだ（12-14。値は人間がご自分の keeper shell で
`this-device timeout` に設定する）。
