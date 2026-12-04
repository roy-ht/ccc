# herdr-core 調査と検証の記録（ccc2 の土台選定）

調査日: 2026-11-04 / 対象: herdr-core（`hc`）0.1.17、Claude Code 2.1.318

ccc2（Agent Orchestration を中心に据えた作り直し）で、tmux + hook に代わる
エージェント実行の土台として [herdr](https://github.com/herdrdev) 系のソフトウェアを調べた。

## 1. herdr 系の 3 つのリポジトリ

| リポジトリ | 中身 | ccc2 での扱い |
|---|---|---|
| herdr (0.9.x) | 旧来の一体型 TUI。状態は画面の正規表現と hook で推定 | 使わない（ccc v0.12 と同じ方式） |
| herdr-core (`hc`, 0.1.x) | 画面を持たない常駐ランタイム。端末の保持、SSH 先の管理、エージェント間の通知、JSON-RPC API | **土台として使う** |
| herdr-app | herdr-core を使うデスクトップ GUI。GPUI（`gpui-pre` の fork）＋ libghostty | UI 実装の手本にする |

いずれも Apache-2.0。

## 2. herdr-core の要点

- **プロセスの持ち方**: core の下に「holder」プロセスが端末を所有するため、
  core の再起動や更新でもプログラムは生き残る
- **API**: Unix socket で JSON-RPC 2.0（1 行 1 メッセージ）。`hc connect` で同じ
  プロトコルを stdin/stdout に流せるので、`ssh host hc connect` がそのままリモート core になる。
  仕様は `hc schema`（OpenRPC）で取得でき、互換性を壊す変更はテストで検出される方針
- **リモート**: `hc machine add <ssh 先>` で登録し、`--on <名前>` で実行する。
  プログラムと履歴はリモートの core が持ち、ローカルは接続と一覧の統合だけを持つ。
  `--via '<コマンド>'` で任意の接続方法（ssh の master 共有など）を使える
- **入力**: `hc send` は貼り付け＋Enter で PTY に入力する。人間が入力途中の下書きを
  持っている間は送信を保留する。`hc keys` で名前付きキー、`hc interrupt` で Esc
- **状態**: プログラム自身が OSC 7501（Program Status Protocol）で報告した値だけを持つ。
  画面からは推定しない
- **親子の通知**: 子の完了・停止・エラー・終了を、親エージェントの入力欄に
  `<hc from="t7 name">…</hc>` として打ち込む。リモートの子からローカルの親への通知は、
  切断中は送信待ちとしてファイルに保存され、再接続後に届く
- **文書（doc）**: `doc.get` / `doc.set` で各 core にバージョン付き JSON（1 件 1MiB まで）を
  保存できる。更新はバージョン一致時のみ。切断中の変更は再送されないので再接続時に読み直す

## 3. Claude Code と OSC 7501

Claude Code は OSC 7501 をネイティブに持つ（2.1.318 の本体に `PROGRAM_STATUS:7501` がある）。
起動時に端末へ `OSC 7501 ; ?` を問い合わせ、応答があれば状態を報告する。
hook の導入も画面解析も要らない。

- 状態: `idle` / `working` / `done` / `blocked` / `error`
- `working` には作業内容（例: `Writing hello.txt`）が付くことがある
- `blocked` には種類と内容が付く（例: `kind=permission`, `msg=approve Write: …/hello.txt`）

## 4. 検証結果（`poc/hc-claude/run.sh`、ローカルのみ）

| # | 内容 | 結果 |
|---|---|---|
| V1 | 起動後に状態が報告される | ○（フォルダ信頼の確認後に `idle`） |
| V2 | フォルダ信頼の確認画面 | △ 状態報告は無い（`status: null`）。既定の選択肢が「No, exit」なので、`down enter` で承認する必要がある |
| V3 | `send --wait` で 1 ターンを完了まで追う | ○ `working → done` で終わる |
| V4 | 権限確認 | ○ `blocked`（`kind=permission`、対象ファイルつき）。この間は通常の send が `blocked` エラーで拒否され、`keys enter` で許可すると `done` まで進む |
| V5 | 作業中の Esc 中断 | ○ `working → idle` に戻る（ccc で Stop hook が来ずに状態が固着した問題は起きない） |
| V6 | `hc server restart` | ○ claude の pid は変わらず、続けて send できる |

## 4.1 リモートの検証結果（`poc/hc-remote/`、Linux aarch64 のリモートホスト）

claude の代わりに、OSC 7501 で状態を報告しながら 1 秒ごとに時刻を出力する擬似エージェントを使った。

| # | 内容 | 結果 |
|---|---|---|
| R1 | リモートで起動し、状態がローカルに届く | ○ |
| R2 | 回線切断（hc の ssh プロセスを kill） | ○ 約 3 秒で再接続。リモートの処理は途切れない |
| R3 | 応答が無いまま固まった接続（ssh を `kill -STOP`） | ○ 約 35〜45 秒で検知し、固まった ssh を片付けて張り直す。その間、ローカルの hc コマンドは最大 30 秒待たされて `unavailable` を返す。`machine ls` は検知まで `connected` のまま |
| R4 | ローカルの core を 25 秒止める（ノート PC を閉じた想定） | ○ リモートは止まらず、起動し直すと約 4 秒で再接続し、止めている間に起きた `done` も受け取れる |
| R5 | 固まった接続の上での `hc send` | 30 秒後に `unavailable` で失敗し、**メッセージは捨てられる**（再接続後にも届かない。二重送信も無い） |

### リモートでの hc の動き方（Linux）

- core と holder は `systemd-run --user` で一時的なユーザーサービスとして起動する
  （`hc-serve-*` / `hc-hold-*` / `hc-shutdown-*`）。ssh ログインとは切り離されて動く
- ログインが無くなっても止まらないよう、初回起動時に
  `loginctl --no-ask-password enable-linger <ユーザー>` を自動で試みる。
  polkit の設定によっては成功し、**ホストのシステム設定が変わる**（hc を消しても残る）
- `hc machine add --install` は、リモートの `~/.local/bin` に `herdr-core` と `hc` を置き、
  状態は `~/.local/state/herdr-core/<セッション>` に置く
- ssh は自前の接続を張る（`-S <hc の状態ディレクトリ>/ssh-*`、`ControlMaster=no`、
  `ServerAliveInterval=15`、`ServerAliveCountMax=4`、`BatchMode=yes`）。既存の ssh master は使わない

### 既存の ssh master への相乗り（`--via`）

`hc machine add --via 'ssh -S <既存 master の socket> -o ControlMaster=no -o BatchMode=yes <host>'` で登録した。

- hc の ssh は自分の TCP 接続を持たず、既存 master の TCP 1 本に相乗りする（`lsof` で確認）
- `--install` も `--via` 経由で動く
- hc の ssh を kill すると約 2 秒で張り直し、新しい ssh も相乗りのまま。**既存 master は影響を受けない**
- 既存 master が落ちた場合は試していない（ccc 本体の接続を壊すため）。OpenSSH の仕様では、
  `ControlMaster=no` で socket に接続できなければ master なしで直接つなぐ

## 4.2 親子の通知と Main session の起こし方（`poc/hc-notes/`、ローカル）

| # | 内容 | 結果 |
|---|---|---|
| A | 子が普通に完了する | 親への通知は**無い** |
| B | 子が権限確認で止まる | 親の入力欄に `<hc>t3 childb is blocked (permission). See: hc read t3</hc>` が打ち込まれ、親が自分から動いて返答した |
| B2 | 子の権限確認を許可して完了 | 親への通知は無い |
| D | 親が作業中に、外から `hc send` で知らせる | 送信はすぐ受け付けられ、親の作業が終わった直後に別のターンとして処理された（取りこぼし無し） |

- hc が親に自動で通知するのは「子が自分で報告できない状況」（blocked / error / 終了）だけ。
  完了などは子が自分で `hc send <親>` する設計（ソースの `notes.rs` にも明記）
- ccc2 では、完了の報告は Task Agent が MCP で Task Board に書き、**ccc2 が Main session に
  `hc send` で知らせる**。hc の自動通知は blocked / error / 終了の安全網として使える

## 5. 分かった注意点

- **core が起動した環境は、子のプログラムにそのまま引き継がれる**
  - `TMUX` / `TERM_PROGRAM=tmux` が残っていると、claude は tmux の下と判断し、
    状態を報告しなかった。core は tmux の外の環境（または変数を除いた環境）で起動する
  - `CLAUDE_CODE_*` が残っていると、子の claude が子セッション扱いになり
    transcript を保存しない。core の起動時に `CLAUDE*` を除く
- `defaultMode: auto` の設定では権限確認が出ない。確認を Task Board に回したいなら
  起動時の `--permission-mode` で明示する
- フォルダ信頼の確認画面は状態報告の対象外。新しい作業ディレクトリでは事前に信頼済みにするか、
  画面を読んで承認する処理が要る
- `HC_SESSION` による分離はセキュリティ境界ではない（同じ OS ユーザーなら選び直せる）
- ローカルからリモートへの `send` には、切断中の送信待ちが無い。失敗した send は捨てられるので、
  ccc2 側で送信待ちを持ち、`unavailable` を受けたら再接続後に送り直す
- `hc send` は bracketed paste で貼り付ける。擬似エージェント（素のシェルスクリプト）では、本文が
  `<hc from="送信元">本文</hc>` で包まれて届いた。claude 宛て（4.2 の D）では、画面上は本文だけが表示された
- 固まった接続の検知には 30〜45 秒かかり、その間の hc コマンドは 30 秒で打ち切られる。
  ccc2 の UI は、この間「応答待ち」と表示できるようにする
- 初回接続時に linger を有効にする挙動は、ccc2 では利用者に明示するか、事前に確認する
- まだ 0.1.x で更新が速い。ccc2 では `hc` を同梱してバージョンを固定する

## 6. 未検証

- リモートで本物の claude を動かしたときの挙動（リモートに claude が無かったため擬似エージェントで代用）。
  claude の設定と認証をリモートへ配る必要があるため、ccc2 の設定同期の仕組みを作った後に、その試験を兼ねて行う
- 回線そのものが切れた状態（ネットワークの断）での挙動。今回はプロセスの kill / 凍結で代用した
- 人間の入力途中（下書き）があるときの送信の保留
- 既存 master が落ちたときの `--via` 構成の挙動、gpg relay など ccc の relay との組み合わせ
