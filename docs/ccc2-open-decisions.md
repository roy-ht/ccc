# 完了の報告の「人間が決めること」（open_decisions）

Epic Agent が、人間が決めること（次の手の選択・確かめていない直しなど）を報告の文の奥に残したまま完了を報告し、
Main session が完了条件だけを見て人間に聞かずに閉じてしまうのを、仕組みで止める。
仕様の正は `specs/ccc2/task-board.md` 3.3.1。ここは実装の詳細と、指示を渡す場所の一覧。

## 1. 流れ

1. Epic Agent は、人間が決めることが残っていれば完了の報告の前に `ask` で聞く。コミットした直しをその後に試し直していなければ、試し直す。
2. それでも残ったものは `report_done` の `open_decisions` に 1 件ずつ書く。
   ```json
   {"open_decisions": [
     {"text": "次に試す設定", "options": "A / B", "recommend": "A（速い）", "refs": "Task #12.1"},
     {"kind": "unverified", "text": "直し abc1234 を流し直していない", "refs": "abc1234"}
   ]}
   ```
   （例は架空）`kind` は `choice`（既定）か `unverified`（試し直していない直し）。番号は Epic ごとの連番で D1・D2… と呼ぶ。
3. 完了の知らせ（Main session への報告）に件数と 1 件ごとの中身が入る。`epic_get` には「人間が決めること」の節が出る（view=review でも省かない）。
4. Main session の `epic_close` は、残っているものがあれば断り、form で人間に確かめるよう案内する。
   `decisions` に 1 件ごとに `answer`（人間の答え）か `waive`（範囲の外として見送る理由）のどちらか一方を書くと閉じられる。
   ```json
   {"epic_id": 12, "decisions": [{"decision": 1, "answer": "A にする（F3 の答え）"}, {"decision": "D2", "waive": "次の Epic で流し直す"}]}
   ```
   答え・見送りは decisions の表と、閉じた記録のメッセージに残る。

## 2. 保存（DB のバージョン 26）

`decisions` の表（`crates/ccc2-board/src/decision.rs`）。主キーは (epic_id, seq)。

| 列 | 中身 |
|---|---|
| kind | choice / unverified |
| text・options・recommend・refs | 何を決めるか・選択肢・推し・関わるもの |
| state | open（未決）/ answered（人間が答えた）/ waived（見送り） |
| resolution | 人間の答え、または見送る理由 |

- 報告し直すと、その Epic の open の行を消して今回の分を足す（番号は続きから）。answered・waived の行は残す。
- 完了の報告の書き込み（完了条件・人間が決めること・成果物・状態・知らせ）と、閉じるときの書き込み（見送り・答え・Task の取り下げ・状態・記録）は、それぞれ全部残すか何も残さない。

## 3. 移行の扱い

- 表を足すだけで、前からある行は変えない。この欄ができる前に完了を報告した Epic には行が無いので、`epic_close` は今までどおり閉じる。
- `waive`（完了条件の見送り）と `drop_open_tasks` の動きは変えていない。

## 4. 指示を渡す場所（調べた結果と、今回足した所）

Epic Agent への指示は次の口から入る（すべて `crates/ccc2/src/launch.rs` が起動のたびに作る）。

| 口 | 作る所 | 渡し方 | 今回足したもの |
|---|---|---|---|
| 役割の説明（既定） | `WORKER_PROMPT`・`MANUAL_WORKER_PROMPT`・`REVIEW_WORKER_SECTION` | `--append-system-prompt`（`worker_system_prompt`） | WORKER_PROMPT の report_done の項に 3 つ（完了の前に ask・試し直し・open_decisions の書き方）。MANUAL_WORKER_PROMPT に 1 つ |
| 人間の決まりごと（渡す先: Epic Agent・両方） | `ccc2_board::memory::epic_rules_section`（`~/.ccc2/rules.db`） | 役割の説明の後ろに足す | 足していない（人間が画面で書くもので、既定ではない） |
| Project の追加の指示 | `project_instructions_section`（projects.instructions） | 役割の説明の後ろに足す | 足していない（同上） |
| 最初の入力・再開・やり直しの入力 | `worker_first_prompt`・`resume_prompt`・`retry_note` | 端末への入力 | 足していない |
| 道具の説明 | `crates/ccc2-mcp/src/tools/schema.rs` | MCP の tools/list | report_done の `open_decisions`、epic_close の `decisions` |
| 道具の返す文 | `crates/ccc2-mcp/src/tools/worker.rs` | 道具の結果 | 最後の Task を終えたときの案内に 1 文 |

Main session へは `MAIN_PROMPT`（`--append-system-prompt`）の「確認待ち」の項に、form で人間に確かめて `decisions` を付けることを足した。

## 5. 画面

- 一覧の Epic の行: 終わっていない Epic に未決のものがあれば「決めること N」の印（警告の色）。
- Epic の詳細: 完了条件の下に「人間が決めること（残り N/M）」の節。未決は「?」、答えは「✓」、見送りは「−」。試し直していない直しには「未確認の直し」の印。

## 6. 確かめ方

- `cargo test -p ccc2-mcp open_decisions`・`re_reporting_replaces_open_decisions`（golden つき）
- `cargo test -p ccc2 --bin ccc2 role_prompts_route_open_decisions_to_the_human`
