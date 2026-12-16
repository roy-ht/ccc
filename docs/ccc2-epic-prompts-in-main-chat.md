# ccc2: Epic Agent の確認を Main の会話の欄にも出す（Epic #300）

Epic Agent が権限の確認・質問で止まると、Epic は「要判断」になり、macOS・Slack の通知と Epic の画面のやり取りに出る。
Main の画面を見ている人間はそれだけでは気づけないので、Main の会話の欄にも出す。Main のモデルは起こさない（表示だけ）。
権限の確認・質問には Main は答えられず、起こすとトークンを使うだけだからだ。

## 1. 出すもの

会話の欄の、止まった時刻の位置に「Epic Agent の確認」の枠を挟む（フォームと同じ並べ方）。

| 状態 | 出し方 |
|---|---|
| 答え待ち | 黄色の枠。`#番号 題名`、何の確認で止まっているか（例: `権限の確認で止まっています: approve Bash: cargo test`）、Epic の画面と同じ答える欄（`docs/ccc2-answer-buttons.md`。許可・拒否・選択肢のボタン、ボタンを出せないときは「TUI で答える」）、「Epic を開く」 |
| 答え済み | 「答え済み」の札と、`#番号 題名 — 止まっていた内容` の 1 行と「Epic を開く」 |

- **答え待ちの判定**: その Epic のいちばん新しい確認の記録で、Epic Agent が今も確認で止まっている（状態の報告が `blocked`。
  ログインのエラーの印 `kind=auth` は除く）とき。ボタンで答えても、ターミナルで答えても、止まっていなければ「答え済み」になる。
  同じ Epic がまた止まったら、前の記録は「答え済み」になり、新しい記録が答え待ちになる
- **札**: その Epic の Project。Project のチップで絞り込んだ欄にも出る（`docs/ccc2-chat-filter.md`）。
  届いたものは未読に数え、答え待ちはチップの `?N` に足す
- **並べる範囲**: 直近 7 日の記録。「すべて」で並べている会話（直近 300 件）より前のものは、答え待ちだけ先頭に出す
- 対象は、権限の確認（`kind=permission`）・人間への質問（`kind=question`）・画面から見つけた確認（`kind=screen`。
  `docs/ccc2-trust-prompts.md`）。どれも `epic_status` の同じ道を通る

## 2. 仕組み

| 役目 | 場所 |
|---|---|
| 止まったら Task Board のやり取りに「要判断」の記録を書き、参照 `prompt:<Epic>` を付ける（Main には渡さない。`notify_main = 0`） | `crates/ccc2/src/orchestrator/runtime.rs` の `epic_status` |
| 参照 `prompt:` の記録を読む | `crates/ccc2-board/src/message.rs` の `prompt_messages_since`・`model.rs` の `prompt_reference` |
| 会話の欄に挟む・答え待ちの判定・枠を描く | `crates/ccc2/src/ui/app/epic_prompts.rs`・`chat.rs` の `chat_items`（`Item::EpicPrompt`） |
| 未読・答え待ちの数 | `crates/ccc2/src/ui/app/chat_filter.rs` の `chat_filter_tick` |

答え済みかは、Task Board に書かずに画面が今の状態から決める（Epic Agent の状態の報告と、記録の新しさ）。
ccc2 を起動し直しても、止まったままの Epic は答え待ち、動いている Epic は答え済みに見える。

画面から見つけた確認も、前は Main session を起こしていた（`notify_main = 1`）が、この表示を足したのに合わせて起こさないようにした
（人間が決めた。Main は端末のキーを押せず答えられない。macOS・Slack の通知はこれまでどおり出る）。

Main の役割の説明（`launch.rs`）の [ccc] の知らせの一覧からは「権限の確認」を外し、Epic Agent の確認・質問は Main には届かず、
人間の会話の欄に答えのボタン付きで出ると書いた。

## 3. 会話の記録・直近の会話には入れない

この表示は Task Board のやり取りから描くもので、Main session の会話の記録（chat.db）には入れない。そのため次のものには出ない。

- `chat_search`（Main の会話の検索）: 確認の中身は Epic のやり取りに残り、`epic_get` で読める
- 起動したときに Main に渡す「直近の会話」: Main は答えられないので、渡しても役に立たない

## 4. 試験

- `orchestrator::tests::permission_and_question_are_shown_in_main_chat_without_waking_main`: 権限の確認・質問で止まると参照 `prompt:<Epic>` の記録ができ、
  Main session は起こさない（`notify_main = 0`・未通知なし）。片付いたら実行中に戻る
- `orchestrator::tests::screen_prompt_on_epic_agent_is_shown_without_waking_main`: 画面から見つけた確認も同じ参照を付け、Main は起こさない
- `ui::app::epic_prompts::tests`: 答え待ちの判定（同じ Epic の古い記録・止まっていない Epic は答え済み）
- `ccc2-board` の `prompt_messages_are_read_by_reference_prefix`: 参照 `prompt:` の記録だけを時刻で絞って読む

## 5. 画面での確かめ（アプリを作り直した後に人間が行う）

本物で確かめる:

1. 何かの Epic の Epic Agent に、許可の要るコマンドを使う作業を頼み、権限の確認で止める
2. Main の会話の欄の、止まった時刻の位置に黄色の「Epic Agent の確認」の枠が出る。`#番号 題名` と確認の中身、
   許可・拒否のボタン（出せないときは「TUI で答える」）、「Epic を開く」が並ぶ。Main のモデルは動かない（返事が増えない）
3. その Epic の Project のチップに未読と `?1` が付く。チップを押して絞り込んでも枠が出る。別の Project のチップでは出ない
4. 「Epic を開く」を押すと、ボードでその Epic が選ばれる
5. 枠の「許可」を押す（またはターミナルで答える）と、Epic は実行中に戻り、枠は「答え済み」の 1 行になる。`?1` が消える

画面確認用の命令（`CCC2_DEV_CMD`。`docs/ccc2-build.md`）でも見られる:

```text
prompt-demo epic-1 permission
side main
```

`prompt-demo epic-<N> permission|question` は、Epic Agent が止まったことにして、確認の記録（参照 `prompt:<N>`）も Task Board に書く。
`prompt-demo epic-<N> done` で片付けたこと（作業中に戻す）にすると、「答え済み」になる。
