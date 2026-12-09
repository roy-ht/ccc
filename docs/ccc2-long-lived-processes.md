# アプリを作り直しても生き残るプロセスの調べ（Epic #245・#246）

MCP の gateway は、アプリ（`dist/ccc2.app`）を作り直して起動し直しても古いビルドのまま動き続けていた
（直しは `docs/ccc2-mcp-gateway.md` の 5.1 節）。同じ仕組みで、ほかに GUI を閉じても生き残るプロセスに同じ問題がないかを調べた
（2026-12-09。コードを読んだ結果で、本物では試していない）。

## 1. まとめ

| プロセス | 起動するもの | GUI を閉じた後 | ビルドの違いを見て入れ替えるか | 同じ問題 |
|---|---|---|---|---|
| MCP の gateway | ccc2 自身（`ccc2 gateway serve`） | 動き続ける | **入れ替える**（この Epic） | 直した |
| 実行基盤の core（`ccc2-runtime serve`） | アプリに同梱の `ccc2-runtime` | 動き続ける | **入れ替える**（Epic #246。2 章） | 直した |
| 実行基盤の holder（端末を持つ） | core が起動 | 動き続ける | する（core の build_id と比べ、違えば端末が空になったら終わる） | 無い（core が新しくなれば） |
| ccc-ssh の uplink（`gpg-uplink --daemon`） | `ccc-ssh` | 動き続ける | しない（設定の構成だけを比べる） | ある（ただし ccc2 の GUI からは起動しない） |
| ccc-gpg-relay の daemon（リモート） | `ccc-gpg-relay --daemon` | 動き続ける | する（バージョン・protocol・構成を書き、違えば起動し直す） | 無い（バージョンを上げ忘れると入れ替わらない） |
| ghtkn の agent | 外部の `ghtkn` | 動き続ける | — | 対象外（ccc2 のビルドと関係しない） |

使い終わると終わるもの（stdio の MCP の子・署名の git・端末の中のプロセス）は対象外。

## 2. 実行基盤の core（Epic #246 で直した）

直す前は、GUI は `ensure_started` で `server.status` に答える core がいれば何もせず、`hello` の generation が合わなければ
エラーにするだけだった。そのため generation を変えない直し（実行基盤の中のバグの直しなど）は、アプリを作り直しても効かなかった。

### 2.1 振る舞い

- core は `server.status` で自分のビルドの印 `build`（herdr-core の `client::build_id`。macOS では実行ファイルの
  `dev:ino:mtime:size`）と、holder とのやり取りのバージョン `holder_protocol` を返す（`crates/herdr-core/CCC2-CHANGES.md`）
- GUI（オーケストレーター）は実行基盤につなぐとき（アカウントを開いたとき・つなぎ直すとき）に、その印と、同梱の
  `ccc2-runtime` のファイルから同じ作り方で作った印（`ccc2_rt::build_of`）を比べる（`ccc2_rt::freshness`）
  - 同じ → そのまま使う
  - 違う・印が無い（古い core）→ `ccc2-runtime server restart` で入れ替える（`Runtime::replace`）。その後で `hello` を確かめる
  - 同梱のファイルが置き換わってから 15 秒たっていない（書き出しの途中かもしれない）→ 今の core につないだまま、5 秒ごとに確かめ直す。
    置き換わった時刻は、更新時刻と状態の変更時刻の遅いほう（更新時刻を保って写すコピーでも分かるように）
  - holder とのやり取りのバージョンが違う → 入れ替えない（新しい core が動いている端末を引き継げないため）
  - 同じ同梱の印に対しては 1 回だけ試す。入れ替えても印が合わないときは、入れ替えずに理由を出す（アプリを作り直すとまた試す）
- 入れ替えでは、core が画面を保存して終わり、端末（Main session・Epic Agent）は holder に預けたまま動き続ける。
  新しい core が起動のときに holder から引き継ぐ。古いビルドの holder は、預かった端末を最後まで動かして終わり、
  新しい端末は新しい core が起こす新しい holder が受け持つ（`server.status` の `holders` の `current`）
- 端末は終わらないので、終わったという出来事（`finished`）は出ず、#244 の自動の起こし直しは働かない。
  入れ替えの間の出来事は、つないだ後の取り直し（`resync`。#204）で拾う。前の core の購読が切れた知らせは、
  入れ替えの後には無視する（`events_epoch`）
- 実装: `crates/ccc2-rt/src/build.rs`・`crates/ccc2/src/orchestrator/runtime_build.rs`

### 2.2 知らせ

| 場合 | ヘッダーの「実行基盤」 | GUI の記録（ログ） |
|---|---|---|
| 入れ替えた | 「接続済み・入れ替えました」（入れ替えの間に端末が減っていれば warn の色） | 「実行基盤を同梱の ccc2-runtime に入れ替えます（理由）…」と「実行基盤を入れ替えました（core の pid 前 → 新、動いている端末 前 → 後 個）」 |
| holder とのやり取りが違う | 「接続済み・古いビルドのまま（入れ替えられません）」（warn） | 理由と手順 |
| 入れ替えに失敗した・入れ替えても合わない | 「接続済み・入れ替えに失敗」「接続済み・古いビルドのまま」（warn） | 理由・`<実行基盤の置き場所>/restart.log` と手順 |
| 同梱の印を読めない | 「接続済み・ビルドを確かめられません」 | 理由 |

- 手順（入れ替えられないとき）: 動いているエージェントの区切りを待って「ccc2 と動いているエージェントをすべて終了」を選び、
  ccc2 を開き直すと、同梱の実行基盤で起動する
- 入れ替えるたび（失敗も）に `~/.ccc2/accounts/<ID>/rt/replaced.json` に、時刻・理由・前と後の pid と印・端末の数・エラーを書く
- 実行基盤の置き場所: `~/.ccc2/accounts/<ID>/rt/`（`core.sock`・`start.log`・`restart.log`・`replaced.json`）

### 2.3 試験

- `cargo test -p ccc2-rt build`: 印の比べ方（同じ・違う・印なし・書き出し中・holder のやり取りの違い・読めない）、ファイルを置き換えると印が変わること
- `cargo test -p ccc2-rt --test replace`: 偽の置き場所に `ccc2-runtime` を写して core と偽のエージェント（sh で状態を報告して眠る）を動かし、
  写しを置き換えて入れ替える。core の pid と印が変わり、同じ端末が動き続け（終わりの理由なし・状態の報告も引き継ぐ）、
  入れ替えの間に `finished` が来ず、古い holder が端末を預かったまま・新しい端末は新しい holder に行くこと
- `cargo test -p ccc2 --bin ccc2 runtime_build`: どうするかの判断（1 回だけ・理由と手順）と、偽の実行基盤で入れ替えた後の取り直し
  （`apply_list`）で、変わったもの・終わったものが無い（自動の起こし直しの対象にならない）こと
- `cargo test -p ccc2-runtime --test compat`: ccc2 の作る印と holder のやり取りのバージョンが、同梱の herdr-core と合うこと
- 試験は unix socket のパスの長さ（macOS は 104 文字）のため、短い一時ディレクトリが要る。worktree では
  `TMPDIR=<Project>/.shared/<短い名前>` を付けて走らせる（長いと飛ばす）

### 2.4 アプリを作り直した後に、本物で確かめる手順

1. 作り直す前に、端末で実行基盤の状態を控える（`R=~/.ccc2/accounts/<ID>/rt`）:
   `HC_SESSION=ccc2-<ID> HC_SOCKET=$R/core.sock HC_STATE_HOME=$R/state HC_CONFIG_HOME=$R/config ~/Applications/ccc2.app/Contents/MacOS/ccc2-runtime server status --json`
   （`pid`、`build`（古い core には無い）、`live`、`holders`）。`server status` は core が動いていなければ起動するので、環境の 4 つは
   GUI と同じものを必ず付ける。動いている Epic Agent・Main session の名前も控える
2. `just install` でアプリを作り直し、メニューバーの「アプリだけ終了（エージェントは動き続ける）」→ 15 秒以上たってから開き直す
3. 確かめる:
   - ヘッダーが「実行基盤: 接続済み・入れ替えました」になり、GUI の記録に「実行基盤を入れ替えました（core の pid 前 → 新、動いている端末 N → N 個）」が出る
   - 1 の命令で `pid` が変わり、`build` が出て、`live` が同じ。`holders` に `current: false` の古い holder が端末を預かったまま残る
   - `cat ~/.ccc2/accounts/<ID>/rt/replaced.json` の `ok` が true
   - 動いていた Main session・Epic Agent の画面がそのまま続き、入力が届く。Epic が失敗・自動の起こし直しになっていない
     （Epic のやり取りに「実行基盤ごと止まったため」が出ていない）
   - もう一度アプリだけ終了して開き直すと、入れ替えない（ヘッダーは「実行基盤: 接続済み」）
4. 入れ替えられないとき: ヘッダーの warn の色と GUI の記録に理由と手順が出る。手順に従い、区切りを待って「すべて終了」→ 開き直す

### 2.5 気をつけること

- Linux では core の印がリンカーのビルド ID（`elf:…`）になり、ccc2 の作る印と合わない（毎回「違う」とみなして 1 回入れ替え、
  2 回目からは「古いビルドのまま」と出す）。ccc2 の GUI は macOS だけなので、今は直さない
- `just app` は `cp` で同梱のファイルを上書きする（同じファイルのまま中身と更新時刻が変わる）。印は変わるので入れ替わる

## 3. ccc-ssh の uplink

- `crates/ccc-sshkit/src/relay_uplink.rs` の `ensure_uplink` は状態ファイルの構成（猶予の秒数・転送の一覧）だけを比べ、`ccc-ssh` のビルドは見ない
- ccc2 の GUI（`crates/ccc2`）からは起動していない（`ccc-ssh` を使ったときだけ）。直すなら状態ファイルにビルドの印を足して `matches` で比べる
