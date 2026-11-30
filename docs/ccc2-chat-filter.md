# Main の会話の Project のフィルタ

Main session との会話を、発言ごとの Project の札（ラベル）で絞り込んで読む仕組み。複数の Project・Epic が並行して動き、
話題が交互に流れてきても追えるようにする（Epic #145。仕様は `specs/ccc2/threads.md`）。

## 1. 画面

会話の欄の上に、チップを 1 列に並べる（幅が足りなければ折り返す。TUI の画面のときは出さない）。

```
[すべて] [● ccc 5] [● web ?1 2] [● infra] [その他 1] [ほか ▾]
```

| チップ | 出すもの |
|---|---|
| すべて | 絞り込まない（直近 300 件を時刻の順に。今までと同じ） |
| Project（● は Project の色） | その Project の札の発言とフォーム |
| その他 | どの Project の札も無い発言（雑談など） |
| ほか ▾ | 並んでいない Project の一覧（未読の数つき）。選ぶとその Project で絞り込む |

- **並べる Project**: 直近 7 日の会話で札に出た Project を、最後に出た時刻の新しい順に最大 5 つ。
  そのほかに、未読か答え待ちのある Project と、選んでいる Project は必ず並べる。選んでいる間は並びの順を変えない
  （押そうとした位置が動かないように。チップを切り替えたときに並べ直す）
- **未読の数**（地の色の丸い数）: claude の返事・[ccc] の知らせ・フォームのうち、既読の位置より新しいもの。
  人間の発言と道具の行は数えない。未読のあるチップは名前を太字にする
- **答え待ち**（注意の色の `?N`）: 答えていないフォームと、人間へのレビュー依頼（答えていないもの）。答えるまで消えない
- **既読**: そのチップを選んで、会話の欄（TUI でない・左のサイドバーをたたんでいない）を見ているときだけ既読にする。
  選んだときにそれまでのものを、見ている間に来たものもその都度。「すべて」・ほかのチップ・TUI で見ても減らさない
- 既読の位置はアカウントごとに `~/.ccc2/accounts/<ID>/chat-read.json` に残す（起動し直しても保つ）。
  初めて使うときは、その時より前のものを未読にしない
- 絞り込みは Main session の会話の直近 1500 件の中で行う（「すべて」で並べるのは直近 300 件）
- 書いている途中の返答は、今のターン（最後の発言）の札のチップか「すべて」で見ているときに出す
- フォームへ飛ぶ（答え待ちの一覧から開く）とき、そのフォームが絞り込みで隠れていれば、そのフォームのチップに切り替える

## 2. 書くとき

- Project のチップで絞り込んでいるときに書くと、頭に札 `[Project: web]` を付けて Main session に送る
  （入力欄の上に「web の話として送ります」と出る）。会話の欄では札を外して見せる
- 「すべて」「その他」で書いたときは札を付けない（どの Project の話かは Main の道具で決まる）

## 3. 札の決め方

`crates/ccc2-board/src/topic.rs` の `message_topics`。会話の記録（chat.db）だけから決めるので、起動し直しても同じ札になる。

1. ターンは、人間か ccc2（`[ccc]`）の入力から、次の入力の前まで。ターンの発言（入力・返事・道具・システムの知らせ）は同じ札
2. 入力の頭に札（`[Project: X]`。`[ccc]` の後ろ・貼り付けの包みの中も見る）があれば、そのターンは X。
   道具で別の Project の Epic を触っても変えない（Epic の番号は並べる）
3. 札の無い [ccc] の知らせは、知らせの中の最初の「Epic #N」の Project
4. どちらも無いターンは、今までどおり: ターンの終わりの時点の Main の対象（project_focus・epic_create・Epic を触った道具で変わる）、
   無ければ最初の Epic の Project。材料（ccc2 の道具の Project・Epic、Epic のある知らせ）が無ければ札なし（「その他」）
5. `thread_post(project, text)` で書いた発言は、ターンに関わらずその Project の札（下）
6. フォーム: Epic があればその Epic の Project、無ければフォームの `project`、それも無ければ出した位置の前の発言の札

札の Project の名前は、登録の名前に大文字・小文字を区別せずにそろえる。登録に無い名前（消した Project など）の札の発言は「すべて」でだけ見える。

## 4. Main session の側

- **入力の札**: ccc2 は Main に届ける入力の札を Task Board に覚える（`main_turn_project`。`Board::note_main_input`）。
  フォームの `project` を省いたときの既定に使う
- **知らせ**（`crates/ccc2/src/orchestrator/notify.rs`）: 溜まった知らせを Project ごとに 1 通にまとめ、頭に札を付ける
  （`[ccc] [Project: web] Task Board からの知らせ（2 件）`）。Project は、Epic の Project・質問の対象（`project:N`・`epic:N`）・
  フォームの答えならフォームの Project。決まらないものは札なしの 1 通
  - 今の入力と同じ Project の分は Main が作業中でも送る。ほかの Project の分は、Main が答え終わる（作業中を見てから待機中に戻る。
    届けてから 20 秒たっても作業中にならなければ待機中のままと見なす）まで待たせる。返事に別の Project の知らせが割り込まないように
  - 人間の入力は待たせない
- **フォームの答え**: フォームの Project の札を付けて届ける（`[ccc] [Project: web] フォーム F3「…」に人間が答えました。`）
- **thread_post**（Main だけの道具）: 返事の中でほかの Project に触れるときに、その Project の話として別に書く。
  ccc2 は道具の呼び出しの引数（宛先と本文）を会話の記録から取り込み、その Project の札の claude の発言として出す（道具の行は出さない）。
  道具は宛先の Project があるかを確かめるだけ（無ければ断る。断られた呼び出しも記録には残るので、そのまま札の発言として出る）
- **form の project**: 話題の Project を指定できる。省くと epic_id の Epic の Project、それも無ければ今の入力の札
- **役割の説明**（`crates/ccc2/src/launch.rs` の「会話の札（Project ごとの話）」）: 札の意味、返事は札の Project の話だけにすること、
  ほかの Project は thread_post で分けて書くこと、答え待ちをくり返し伝えなくてよいこと
- **起動し直したときの直近の会話**: 今までどおり時刻の順に渡す。入力の札はそのまま残り、thread_post で書いたものは
  「あなた（thread_post: web）」と宛先を添える

## 5. 確かめ方

- テスト: `cargo test -p ccc2-board topic`（札の決め方）・`cargo test -p ccc2-board thread_post`（取り込み）・
  `cargo test -p ccc2-mcp form_project thread_post`・`cargo test -p ccc2 chat_filter`（未読・既読・最近の Project・並びを保つ）・
  `cargo test -p ccc2 notifications_are_grouped main_turn_settles recent_conversation_keeps_tags`
- 画面: `CCC2_DEV_CMD` の `chat-filter all|other|<Project 名>|more` でチップを押したのと同じにし、`CCC2_SNAPSHOT` で撮る
