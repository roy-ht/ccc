# 実行基盤の出来事の取りこぼしと、エージェントの終わり方

ccc2 は実行基盤（取り込んだ herdr-core）から、端末の出来事（作成・状態の報告・終了）を購読して、Epic の状態に反映する。
この文書は、出来事を取りこぼしたときの取り直しと、Epic Agent が報告をせずに終わったときの失敗の理由の分け方をまとめる。
背景は `docs/rex-investigation.md` の 5.4（案 A・B）。

## 1. 取りこぼし（missed）と取り直し

- 実行基盤は、ccc2 の出来事の読み取りが遅れて待ち行列（1024 件）が溢れると、溜まった分を捨てて
  method が `missed` の知らせを 1 つ送る（中身は新しいスナップショット。herdr-core の `events.rs`・`server.rs`）
- ccc2-rt の `EventStream::next_event` は、`event` に加えて `missed`（`Event::Missed`）と `heartbeat`（`Event::Heartbeat`）を返す。
  前は `event` しか返さず、取りこぼしても ccc2 は気づかなかった（古い「作業中」を持ち続けた）
- `Event::Missed` を受けると、ログに「実行基盤の出来事を取りこぼしたため、状態を取り直します」と出し、端末の一覧（`terminal.list`）を読み直す（`resync`）

## 2. 取り直した後の判断のやり直し

取り直し（`orchestrator/runtime.rs` の `resync` と `apply_list`）は、一覧を持っている状態に当て、変わったものについて
出来事で受けたときと同じ判断をやり直す。実行基盤とつなぎ直したときも同じ。

- 状態の報告が変わったエージェント: `on_status` を呼ぶ。取りこぼした間に確認待ち（blocked）になった Epic は要判断になり、
  人間と Main session に知らせる。確認が済んでいれば実行中に戻す
- 動いていたのに終わっていたエージェント: 終わり方（3 章）を残す。Epic Agent なら、見張り（`watch_epics`）が Epic を失敗にする。
  ログイン用の端末なら、ログインの終わりの処理をする
- 一覧から消えていたエージェント: 終わった扱いにする（終わり方は「不明」）
- 変わっていないものは何もしない（知らせが重ならない）
- ccc2 を開いた直後の最初の読み込みでは、すでにある状態を変化として扱わない（前のバージョンと同じ）
- 画面から見つけた「確認待ち」（`docs/ccc2-trust-prompts.md`）は一覧に載らないので、一覧の状態が確認の前のままなら残す。
  claude が新しく状態を報告していれば、その報告に任せる

取り直しで判断をやり直したときは、ログに「取り直した状態を反映しました（変わったもの: …）」と出る。

## 3. 終わり方で失敗の理由を分ける

Epic Agent が報告（report_done・report_failed）をせずに終わると、Epic は失敗になる。
そのとき、実行基盤の終了の理由（`finished` の `reason`）で、失敗のやり取り（＝Epic の失敗の理由）の文を分ける
（`orchestrator/runtime.rs` の `AgentEnd`・`agent_end_failure`）。

| 理由（reason） | 分類 | 失敗の理由の文の要点 |
|---|---|---|
| `exited`・`signaled` | エージェントだけが終了 | 「エージェントだけが終了。実行基盤は動いています」＋終了コード |
| `killed` | 止められた | 「実行基盤で端末が止められました」 |
| `holder_lost` | 実行基盤ごと止まった | 「エージェントを動かすプロセス（holder）が無くなった」 |
| `stopped_by_restart` | 実行基盤ごと止まった | 「実行基盤が起動し直したときに、動かしていたものが無くなっていた」 |
| `server_stop` | 実行基盤ごと止まった | 「実行基盤が止められた」（「ccc2 と動いているエージェントをすべて終了」など） |
| `host_shutdown` | 実行基盤ごと止まった | 「機械が終了した」 |
| 無い・知らない理由 | 不明 | 「終了の理由は分かりません」（知らない理由はそのまま書く） |

- 「実行基盤ごと止まった」は、エージェントの不具合ではなく、やり直すと続けられることを文に添える
- 失敗の理由は、やり直したときに Epic Agent へ渡す説明（`retry_brief`）にも入る
- 終わり方は `AgentView.exit`（終了コードと理由）に残る。出来事（`Finished`）と一覧の読み直しのどちらでも入る
- 自動の起こし直し（`docs/rex-investigation.md` 4.2 のアイデア 1）はしない。足すときは `AgentEnd::RuntimeGone` を手がかりに、
  `watch_epics` の失敗にする分岐の前で起こし直しの列に入れる

## 4. テスト

- `crates/ccc2-rt/src/client.rs` の `next_event_returns_missed_and_heartbeat`: 偽の実行基盤で、`missed`・`heartbeat` を受け取り、知らない行を飛ばす
- `crates/ccc2-rt/tests/missed.rs`: 本物の `ccc2-runtime` で、状態の報告を 5000 回切り替えるプログラムを動かし、読まずに待ち行列を溢れさせて `missed` が届くこと、
  取り直すと最後の状態が読めることを確かめる（`ccc2-runtime` が無い・一時ディレクトリのパスが長いときは飛ばす）
- `crates/ccc2/src/orchestrator/tests_resync.rs`: 取り直しの変化（確認待ち→要判断→実行中・終了と理由・一覧から消えた・古い端末・画面の確認待ち）と、
  理由ごとの失敗の文、失敗の理由として残ること

## 5. 人間が確かめる手順（アプリを作り直した後）

本物のアカウントで実行基盤ごと止めると Main session も止まるので、3 と 4 は開発用の保存先（`CCC2_HOME`）のテスト用のアカウントで試す
（`docs/ccc2-app-restart.md` 7 章と同じやり方）。

1. 取りこぼし: 手で溢れさせるのは難しいので、`cargo test -p ccc2-rt --test missed` で確かめる（先に `cargo build -p ccc2-runtime`）。
   ふだんの利用で起きたときは、ccc2 のログに「実行基盤の出来事を取りこぼしたため、状態を取り直します」が出る
2. エージェントだけが終了: Epic を 1 つ動かし、その Epic Agent の TUI の画面で `/exit` を打つ。
   Epic が失敗になり、やり取りに「Epic Agent が報告をせずに終了しました（エージェントだけが終了。実行基盤は動いています。理由 exited・終了コード 0）。」が出る
3. 止められた: Epic を 1 つ動かし、端末で `HC_SOCKET=<保存先>/accounts/<アカウント>/rt/core.sock ccc2-runtime kill epic-<番号>` を打つ。
   やり取りに「Epic Agent が報告をせずに止められました（…理由 killed）。」が出る
4. 実行基盤ごと止まった: Epic を 1 つ動かし、そのアカウントの holder を止める
   （`pkill -f 'ccc2-runtime hold --socket <保存先>/accounts/<アカウント>/rt/'`。そのアカウントのエージェントがすべて止まる）。
   やり取りに「実行基盤ごと止まったため、Epic Agent が報告をせずに終了しました（エージェントを動かすプロセス（holder）が無くなった。理由 holder_lost）。…」が出る。
   失敗した Epic を「やり直す」と、Epic Agent への説明にこの理由が入る
