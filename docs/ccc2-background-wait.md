# バックグラウンド処理待ち（エージェントがバックグラウンド処理の終わりを待っている状態）

Epic Agent や Main session は、shell をバックグラウンドで動かしたり（Bash の `run_in_background`）、
サブエージェントを裏で走らせたりしたあと、ターンを終えて待つことがある。
Claude Code はバックグラウンド処理が終わると `<task-notification>` を会話に入れてエージェントを起こし直すので、
このときエージェントは**人間の入力ではなく、バックグラウンド処理の終わりを待っている**。

ccc2 はこれを「入力待ち」と分けて「**バックグラウンド処理待ち**」と出す。

## 画面

| 場所 | 出るもの |
| --- | --- |
| ボードの Epic の行 | 「バックグラウンド処理待ち: サブエージェント「…」 ほか 1 件 · 3 分前から · 自動再開 あと 17 分」（青緑の文字。入力待ちは灰色の「入力待ち」） |
| 詳細の「担当」 | 上と同じ文。続けて「バックグラウンド処理」の行に 1 件ずつ（種類・中身・いつから・自動再開の予定・最後の通知） |
| 会話欄の見出し（Epic Agent・Main の両方） | 状態の札が青緑の「バックグラウンド処理待ち」になり、その下の青緑の枠に 1 件ずつ並ぶ。枠の見出しには「入力は要りません」と出る |

- 色: 入力待ちは緑（ok）、バックグラウンド処理待ちは青緑（teal）、確認待ちは黄（warn）、作業中は青（accent）
- 作業中や確認待ちのときにバックグラウンド処理が残っていれば、状態はそのまま（作業中・確認待ち）で「（バックグラウンド処理 2 件）」と添え、会話欄の枠の見出しは「残っているバックグラウンド処理」になる
- 人間の確認（権限・質問）が要るときは、バックグラウンド処理があっても「確認待ち」を優先する
- 人間が止めた後（`docs/ccc2-stop-agent.md`）は、バックグラウンド処理が残っていても「一時停止中」を優先する（次の指示を待っているため）。
  一覧・詳細の担当には「一時停止中（バックグラウンド処理 1 件）」と添え、詳細の「バックグラウンド処理」の行と会話欄の「残っているバックグラウンド処理」の枠には出し続ける
- Main session の欄の状態の名前も、Epic Agent と同じ「入力待ち」にそろえた（前は「待機中」）

## 判定の方法

会話の記録（transcript の JSONL）を ccc2 が 1 秒ごとに取り込むとき（`ccc2-board/src/chat.rs`）に、
バックグラウンド処理の始まりと終わりを `chat.db` の表 `bg_tasks` に残す（`ccc2-board/src/background.rs`）。
状態の報告（OSC 7501）が `idle` / `done` で、残っているバックグラウンド処理が 1 件以上あれば「バックグラウンド処理待ち」にする。

### 始まり

道具の結果の行の `toolUseResult` を見る。何をしているか（説明）は、その前の道具の呼び出し（`tool_use`）の入力から取る。

| 仕組み | 始まりの印 | 説明に使う入力 | 自動再開の予定・期限 |
| --- | --- | --- | --- |
| Bash（`run_in_background`・端末で裏に回したもの） | `backgroundTaskId` | `description`（無ければ `command`） | なし |
| Agent（バックグラウンドのサブエージェント。リモートも） | `status` が `async_launched` / `remote_launched` と `agentId`（`taskId`） | `description` | なし |
| Monitor | `taskId`・`timeoutMs`・`persistent` | `description` | 期限（始まり + `timeoutMs`） |
| Workflow | `taskId` | `name`（無ければ `scriptPath`） | なし |
| ScheduleWakeup | `scheduledFor` | `reason`（無ければ `prompt`） | 自動再開の予定（`scheduledFor`） |
| CronCreate | `id`・`humanSchedule`・`recurring`・`nextFireAt` | `prompt`（`cron`） | 一度きりなら次の実行、繰り返しは 7 日で自動で消える |

### 終わり

- `<task-notification>` の `<status>`（`completed` / `failed` など）。知らせは記録の 3 か所に出る（`queue-operation` の enqueue・
  作業中に届いた `queued_command` の attachment・知らせの user 行）。どれで見ても同じ作業を終わりにする（何度当てても同じ）
- TaskStop の結果（`task_id`。shell を止めても知らせは来ない）・CronDelete の結果（`id`。ScheduleWakeup を消したら `endedLoopWakeup`）
- ScheduleWakeup の `stop: true`・自動再開（`system` の `scheduled_task_fire` で `taskKind` が `loop`）。ScheduleWakeup は会話に 1 つだけなので、新しく決めると前のものは置き換わる
- CronCreate の実行（`scheduled_task_fire` の `taskId`）。一度きりのものは終わり、繰り返しのものは「最後の通知」を更新して残す

終わりにしないもの:

- Monitor の出来事（`<status>` の無い知らせ）。「最後の通知」を更新する
- サブエージェントが自分の裏の作業を待って止まった知らせ（`<summary>` が `… is waiting on its own background work`）。
  まだ報告していないので残し、「サブエージェントが自分のバックグラウンド処理を待っています」と添える

### 表示を残さないための決まり

- **エージェントが止まった・起動し直した**: 起動し直したことは記録に残らないので、ccc2 が見た端末（実行基盤の address）を
  `bg_agents` に覚え、端末が変わった時刻より前に始まった作業は数えない。止まったのを見たら忘れ、次に動いた時刻から数える。
  ccc2 だけを起動し直しても、端末が同じなら続きから数える
- **期限**: Monitor は期限 + 1 分、ScheduleWakeup と一度きりの CronCreate は予定 + 15 分を過ぎても終わりの記録が無ければ数えない
  （作業中は起き直さず、ターンが終わってから起き直すので、少し余裕を取る）。繰り返しの CronCreate は 7 日で数えない
- 終わった作業と呼び出しの控えは 2 日で消す

### 確かめ方

- `ccc2-board/src/testdata/background_tasks.jsonl` は本物の記録から写した断片（Monitor の出来事と終わり・CronCreate と CronDelete・
  shell と TaskStop・サブエージェントの途中の知らせと終わり・ScheduleWakeup と自動再開と止めた）。`background.rs` のテストで
  1 行ずつ取り込みながら、残っている作業が変わることを確かめる。Workflow と繰り返しの CronCreate は本物の記録が無いので、
  Claude Code 2.1.327 の実行ファイルにある結果の作りを写して確かめる
- 画面は、偽の claude（会話の記録と statusLine の状態ファイルを書き、`state=idle` を報告するだけ）を本物の実行基盤で動かし、
  `CCC2_SNAPSHOT` で撮る

## 判定できないもの・限界

- **終わったサブエージェントを SendMessage で起こし直したとき**: 始まりの記録が新しく出ないので、バックグラウンド処理として数えない
- **永続の CronCreate（`durable: true`）**: エージェントを起動し直すと Claude Code は引き継ぐが、ccc2 は前のプロセスのものとして数えない
- **繰り返しの CronCreate の次の実行時刻**: 作った時の `nextFireAt` だけが記録に残る。一度実行した後の次の時刻は出さない
- **記録に残らない終わり**: エージェントのプロセスの中でバックグラウンド処理が消えた（Claude Code の不具合など）ときは、期限の無いもの
  （shell・サブエージェント・Workflow）は、エージェントを起動し直すか止まるまで「バックグラウンド処理待ち」のまま残る
- **ccc2 を入れ替えた直後**: それより前に始まっていたバックグラウンド処理は、取り込み済みの記録を読み直さないので数えない。
  また、今動いているエージェントの端末を初めて見た時刻を始まりにするので、その前に始まった作業も数えない
- そのほかの知らせ（Artifact の見張りなど、道具の結果に作業の ID を返さないもの）は扱わない。
  知らない道具でも結果に `taskId` を返すものは「バックグラウンド処理」として数え、同じ ID の知らせで終わりにする
- 記録の作り（`toolUseResult` のキー・知らせのタグ）は Claude Code 2.1.322〜2.1.327 で確かめた。Claude Code が変わったら `background.rs` を直す
