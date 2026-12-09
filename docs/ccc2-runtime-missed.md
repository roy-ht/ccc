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
- 「実行基盤ごと止まった」で、動いていた Epic は、失敗にせず 1 回だけ自動で起こし直す（6 章）。上の文で失敗になるのは、
  起こし直さないとき（2 回目・作業ディレクトリが無いなど）で、そのときは文の終わりに「（自動では起こし直しません: …）」が付く

## 4. テスト

- `crates/ccc2-rt/src/client.rs` の `next_event_returns_missed_and_heartbeat`: 偽の実行基盤で、`missed`・`heartbeat` を受け取り、知らない行を飛ばす
- `crates/ccc2-rt/tests/missed.rs`: 本物の `ccc2-runtime` で、状態の報告を 5000 回切り替えるプログラムを動かし、読まずに待ち行列を溢れさせて `missed` が届くこと、
  取り直すと最後の状態が読めることを確かめる（`ccc2-runtime` が無い・一時ディレクトリのパスが長いときは飛ばす）
- `crates/ccc2/src/orchestrator/tests_auto_resume.rs`: 自動の起こし直し（6 章）。4 つの理由で待機に戻り 1 回だけ起こし直すこと・
  記録と Main への知らせ・2 回目・エージェントだけが終了／止められた／不明・作業ディレクトリが無いときは失敗になること・確認待ちの Epic は確認待ちのまま残ること・
  同時に動かせる数と優先度を守ること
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
   （6 章の自動の起こし直しを足した後は、1 回目は失敗にならず起こし直す。手順は 6.5）

## 6. 実行基盤ごと止まったときの、Epic Agent の自動の起こし直し（1 回だけ）

Mac の再起動や実行基盤の落ちで、実行基盤ごと止まることがある。前は「失敗（理由 server_stop など）」として Main に知らせ、
Main が `epic_retry` で手でやり直していた。今は、動いていた Epic Agent を同じ会話（`--resume`）で 1 回だけ自動で起こし直す。
案と危うさは `docs/rex-investigation.md` 4.2 のアイデア 1。

### 6.1 振る舞い

見張り（`orchestrator/epics.rs` の `watch_epics`）が、報告をせずに終わった Epic Agent を見つけると、
`orchestrator/runtime.rs` の `settle_gone_epic` で次のように分ける。

| 場合 | 扱い |
|---|---|
| 終わり方が「実行基盤ごと止まった」（3 章）で、Epic が実行中か要判断で、まだ自動で起こし直しておらず、作業ディレクトリ（worktree）が残っている | **起こし直す**（下） |
| 同じ Epic が 2 回目に実行基盤ごと止まった | 失敗（「…自動で起こし直すのが 2 回目になるため…」） |
| 作業ディレクトリが無い（worktree を片付けた・消えた） | 失敗（`restart_blocker` と同じ理由の文） |
| 完了を報告した（確認待ちの）Epic | **確認待ちのまま残す**（6.3。起こし直しの回数は使わない） |
| エージェントだけが終了・止められた・不明 | 失敗（今までどおり。確認待ちの Epic も。文に「自動では…」は付かない） |

起こし直すとき（`Board::auto_resume_epic`）:

- Epic を待機に戻し、「自動で起こし直した回数」（`epics.auto_resumed`。Task Board の版 32 で足した）を 1 つ増やす。上限は `AUTO_RESUME_LIMIT`（1）。
  人間（Main）がやり直し（`epic_retry`）・開き直し（`epic_reopen`）をすると 0 に戻る（判断して再開したので、改めて 1 回まで起こし直せる）
- Task・完了条件・成果の積み上げはそのまま（終わった Epic のやり直しとは違い、続きから動かす）
- 起こし直す Epic Agent への説明（`retry_brief`）に「実行基盤ごと止まったため（止まり方。理由 …）、ccc2 が自動で起こし直しました」を残す。
  Epic Agent は起動時の入力で、まず止まった箇所を調べる（コミット・`git status`・最後の画面のログ）よう頼まれる
- 起動は、待機中の Epic と同じく `start_ready_epics` が行う。**同時に動かせる数（`max_workers`）と優先度を守り**、溢れたものは待機のまま待つ。
  実行基盤につながっていない間・認証が切れている間は起動せず、戻ってから起動する
- 起動に使うのは今の `start_epic`。会話の記録があれば `--resume` で同じ会話を続け、無ければ Task Board の状態から新しく始める

- アプリを作り直した後の core の入れ替え（`server restart`。Epic #246）では端末は終わらないので、自動の起こし直しは働かない
  （`docs/ccc2-long-lived-processes.md` 2 章）

### 6.2 記録と知らせ

- Epic のやり取りに、ccc2 の記録「実行基盤ごと止まったため（…）、Epic Agent を同じ会話で自動で起こし直します（…）。答えは要りません。」を残す
- 同じ記録を Main session に**答えの要らない知らせ**（`docs/ccc2-quiet-notices.md`。次の入力に添えて渡す）として渡す
- 画面の Epic の詳細に「自動の起こし直し: 1 回（…）」の行が出る
- ccc2 のログに「Epic #N: 実行基盤ごと止まったため…」が出る
- 起動したときは、今までどおり「Epic Agent（epic-N）を起動しました。…。前の会話を続けます」が残る

### 6.3 確認待ち（完了を報告した）の Epic

作業は終わっているので、失敗にも起こし直しにもせず、**確認待ちのまま残す**。

- Epic Agent の名前を外す（見張りが同じ Epic を何度も見ないように。知らせは 1 回だけ）
- Epic のやり取りと Main への答えの要らない知らせに「…完了は報告済みなので、確認待ちのまま残します。閉じるか、epic_instruct で続けてください…」を残す
- **閉じる**: 今までどおり `epic_close` で閉じられる（成果の積み上げは Epic Agent の名前が無くても行う）
- **続ける**: 確認待ちの Epic を作業に戻すとき（`Board::resume_reported`）、Epic Agent がいなければ実行中ではなく**待機**に戻し、
  ccc2 が同じ会話で起こし直す（同時に動かせる数と優先度を守る）。届けるもの（指示）は送信待ちに残り、起こし直した後に届く。
  Epic Agent が動いていれば、今までどおり実行中に戻す。使うのは次の道:
  - Main の `epic_instruct`（返す文に「ccc2 が同じ会話で起こし直してから届けます」と出る）
  - 人間が画面から Epic Agent に送る入力・指示
  - レビューの結果（変更を求める）・PR の先頭が変わった知らせ（他の人の PR のレビュー用の Epic）

### 6.4 試験

- `crates/ccc2/src/orchestrator/tests_auto_resume.rs`（4 章）。実行基盤は使わず、`settle_gone_epic` に終わり方を渡して確かめる。
  確認待ちの Epic が残ること・続けると待機に戻ることも
- `crates/ccc2-board/src/tests.rs` の `retry_and_reopen_reset_the_auto_resume_count`・`resume_reported_depends_on_whether_the_agent_is_there`
- `crates/ccc2-mcp/src/tests.rs` の `instructing_a_reported_epic_whose_agent_stopped_with_the_runtime_resumes_it`（epic_instruct）

### 6.5 人間が確かめる手順（アプリを作り直した後）

本物のアカウントで実行基盤ごと止めると Main session と動いているほかの Epic も止まるので、
開発用の保存先（`CCC2_HOME`）のテスト用のアカウントで、keychain のダイアログが出ない起動（`CCC2_SECRETS=memory`）で試す
（`docs/ccc2-app-restart.md` 7 章と同じやり方）。

1. テスト用のアカウントで ccc2 を開き、小さな Epic を 1 つ作って動かす（Epic Agent が作業中になるまで待つ）
2. そのアカウントの holder を止める: `pkill -f 'ccc2-runtime hold --socket <保存先>/accounts/<アカウント>/rt/'`
3. 確かめること:
   - Epic が「失敗」にならず、いったん待機になってから実行中に戻る
   - やり取りに「実行基盤ごと止まったため（エージェントを動かすプロセス（holder）が無くなった。理由 holder_lost）、Epic Agent を同じ会話で自動で起こし直します…」と
     「Epic Agent（epic-N）を起動しました。…前の会話を続けます」が出る
   - Epic の詳細に「自動の起こし直し 1 回」が出る
   - 起こし直した Epic Agent の最初の入力に「## やり直し: まず止まった箇所を調べる」が入り、report_progress で止まった箇所を残す
   - Main session に、次の入力のときにこの知らせが添えて渡る
4. もう一度 2 をする。今度は Epic が失敗になり、失敗のやり取りの終わりに「（自動では起こし直しません: …2 回目…）」が付く
5. 同時に動かせる数: テスト用のアカウントの設定（config）の `max_workers` を 1 にし、Epic を 2 つ動かして（2 つ目は待機）から 2 をする。
   動いていたほうが待機に戻り、優先度の順に 1 つずつ起動する
6. 作業ディレクトリが無いとき: Epic を動かしたまま、その worktree のディレクトリの名前を変えてから 2 をする。失敗になり、
   「…worktree（…）は片付けられているため…」が付く（確かめた後は名前を戻す）
7. 回数が戻ること: 4 で失敗した Epic を「やり直す」と、Epic の詳細の「自動の起こし直し」の行が消える（0 回）。もう一度 2 をすると、また起こし直す
8. 確認待ち: Epic Agent が完了を報告した（確認待ちの）Epic で 2 をする。失敗にならず確認待ちのまま残り、やり取りに「…確認待ちのまま残します…」が出る。
   Main から `epic_instruct` で指示すると、Epic が待機 → 実行中になり、起こし直した Epic Agent に指示が届く（閉じることもできる）
