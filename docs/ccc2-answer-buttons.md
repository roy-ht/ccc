# ccc2: 確認・質問に画面のボタンで答える仕組み

Main session・Epic Agent の claude が人間に確認や質問をして止まったとき、ccc2 の画面に質問と選択肢を
ボタンで出し、押すとその答えを claude の端末にキーで送る。ターミナル（TUI）で答えることもこれまでどおりできる。
決めごとは `specs/ccc2/chat.md` 3.2。ここには実装と、Claude Code で確かめた結果を書く。

## 1. 仕組み

```text
claude ── API の中継（ccc2 exec --relay）── tool_use の中身 ──→ streams/<名前>.sock ──→ 画面
   │                                                                                   │
   └─ OSC 7501（state=blocked, kind, msg）──→ 実行基盤の core ──→ 状態・画面の文字 ──→ │
                                                                                       ↓
                                          押したボタン → 手順（キー・貼り付け・画面の確かめ）
                                          → オーケストレーター → 別のスレッドで core の keys / send
```

| 役目 | 場所 |
|---|---|
| tool_use の入力から、画面に出す中身だけを取り出す（質問・選択肢／権限の対象） | `crates/ccc2-relay/src/tool.rs`・`sse.rs` |
| 中身を画面へ配る（最近 16 件を覚えて、あとからつないだ画面にも送る） | `crates/ccc2-relay/src/hub.rs`（`Event::ToolUse`） |
| **Claude Code の画面の作りに頼る部分**（7501 の文言・選択肢の並び・キー） | `crates/ccc2/src/prompt.rs`（ここだけを直せばよい） |
| 状態と画面を確かめながら送る | `crates/ccc2/src/answer.rs` |
| 答える欄（会話の欄の下・Epic の詳細） | `crates/ccc2/src/ui/app/answer.rs` |

中継が配る中身は「AskUserQuestion の質問・見出し・選択肢（名前と説明）・複数選択か・見本の有無」と、
ほかの道具の「対象（コマンド・ファイル・URL など。2000 文字まで）と説明」だけ。書き込むファイルの中身などは配らない。
配る先は所有者だけが読める unix socket で、ファイルには書かない。

## 2. いつボタンを出すか（安全の決まり）

ボタンを出すのは、次の 3 つが同じ確認を指しているときだけ。どれかが合わない・わからないときは失敗の扱いにせず、
「TUI の画面で答えてください」と「TUI で答える」（押すと TUI の画面に切り替わってフォーカスが入る）を出し、理由は小さく添える。

1. 状態の報告が `blocked` で、kind が `question` か `permission`
2. msg が中継の中身と合う
   - 質問: `answer: <1 問目の質問文> (<1 問目の選択肢を " · " でつないだもの>)` と一致
     （長すぎて `input needed` などに置き換わったときは、最新の質問）
   - 権限: `approve <表示名>: <コマンド|ファイル|URL>` の対象が一致。MCP など対象の無い道具は表示名に道具の名前が入っていること。
     省かれた `permission prompt` は、対象の頭が画面に出ている最新のもの
3. 画面に、その確認が出ている
   - 質問: 1 問目の質問文と、選択肢が同じ順で番号付きで並んでいる（複数選択は `[ ]` / `[✔]` 付き）。
     改行を含む質問文は左に `│` の線が付く（行の頭の `│` は外して読む）。長い選択肢の名前が折り返されたら次の行もつないで比べる
   - 権限: 最後の番号付きの並びが `Yes` で始まり `No` を含む（ボタンはこの並びから作る）

送るときも、手順ごとに「まだ blocked で msg が同じか」を確かめ、画面の確かめ（`Expect`）が外れたらそこで止めて
「TUI の画面で答えてください」（理由: 答えを送るのを途中で止めました…）を出す。

次のものはボタンを出さない: 見本（preview）付きの選択肢（画面の作りが違う）、質問 5 つ以上・選択肢 9 つ以上、
`approve plan`（プランの承認）、サンドボックスの通信の許可、kind の無い確認、ログイン（auth）、中継の中身が無い claude（リモートなど）。

人間がターミナルで先に答えると、状態が blocked でなくなるので欄は消える。ボタンを出した後に
画面が質問から離れたとき（ターミナルで答え始めた）も、ターミナルに任せる表示に変わる。

## 3. 答えとキー操作の対応（Claude Code 2.1.322）

| 答え | 送る手順 |
|---|---|
| 単一選択で k 番目 | 数字キー `k`（その場で決まる。1 問だけなら送られる） |
| 単一選択で自由入力 | 数字キー `選択肢の数+1`（空の入力の行に移るだけ）→ 文字を貼り付けて Enter |
| 複数選択 | 先頭にカーソルがあることを確かめる → 選んだものの数字キー（チェックの切り替えだけで、カーソルは動かない）→ `down` を選択肢の数+1 回で `Next`/`Submit` の行 → Enter |
| 複数選択で自由入力も | 数字キーの後、`down` を選択肢の数だけで入力の行 → 貼り付けて Enter（**Enter でチェックが外れる**）→ チェックが外れていれば Enter で入れ直し、`[✔] 文字` を確かめる → `down` → Enter |
| 質問が複数 | 各質問の前にその質問文が出ていることを確かめる（単一選択は答えると次の質問へ進む） |
| 最後（質問が複数か、複数選択があるとき） | 確認画面の `1. Submit answers` を確かめて `1` |
| 権限の確認 | 画面の行を確かめてから、その番号の数字キー（`Yes`=許可、`Yes, and don't ask again …`=常に許可、ほかの `Yes, and …`、`No …`=拒否） |

貼り付けは実行基盤の `terminal.send` を `force` で使う（止まっていても貼り付けて Enter を押す）。

## 4. 確かめたこと

### 4.1 Claude Code の実行ファイルを読んで（ネットワークは使わない）

`~/.local/share/claude/versions/2.1.322` の中の JS から読み取った。

- 7501 の blocked: 権限は `kind=permission`、AskUserQuestion は `kind=question`、ログイン切れは `kind=auth`。
  msg は上の 2 の形。空白はまとめて 1 つにし、800 文字を超えると `input needed` / `permission prompt` に置き換わる。
  複数の質問に答えている途中は msg が変わらない。答えると `working` などに戻る
- AskUserQuestion: 質問は 1〜4、選択肢は 2〜4。選択肢の後に自由入力の行（`Type something.`。複数選択は `Type something`）、
  区切りの下に `Chat about this` が付く。見本付きは左右に分かれた別の画面で、自由入力の行が無く数字キーで決まらない
- 権限の確認: 番号付きで数字キーでその場で決まる。行の数は道具と提案の有無で 2〜4 行
  （Bash: `Yes` / `Yes, and don't ask again for: …` / （条件付き）`Yes, and switch to auto mode` / `No`、
  Edit/Write: `Yes` / `Yes, and switch to accept edits …` / `No`、WebFetch: `Yes` / （条件付き）`Yes, and don't ask again for <host>` / `No, and tell Claude what to do differently (esc)`）。
  行の並びは画面から読むので、道具ごとの違いは ccc2 では持たない

### 4.2 本物の claude で（自己テスト）

ネットワークを使う新しい claude は起動せず、この Epic の Epic Agent（epic-12）自身が AskUserQuestion を出し、
裏で動かした小さなスクリプトが実行基盤の socket（`terminal.get` / `terminal.read` / `terminal.keys` / `terminal.send` の force）で
**epic-12 の端末だけ**を読んで答えた（Main session の許可を得て行った）。手順の最後に、まだ止まっていれば Esc で質問を断るようにした。

| 試したこと | 送った手順 | 結果 |
|---|---|---|
| 単一選択 1 問 | `2` | 「みかん」が届いた。msg は `answer: 自己テスト1: 単一選択です。どれにしますか? (りんご · みかん · ぶどう)` |
| 複数選択＋自由入力（最初の案） | `1` `3` `4` → 貼り付け+Enter | `4` は空の入力の行のチェックを入れるだけ、貼り付け後の Enter でチェックが外れ、Submit に進めず止まった（Esc で断った） |
| 単一選択の自由入力＋複数選択の 2 問 | `4` → 貼り付け「ばなな」+Enter → `1` `3` → `down`×4 → Enter → `1` | 「ばなな」「赤, 緑」が届いた。確認画面は `Review your answers` → `1. Submit answers` / `2. Cancel` |
| 複数選択＋自由入力 | `1` → `down`×3 → 貼り付け+Enter | 自由入力の行は `[ ] ばなな` のまま（Enter で外れる）で、「赤」だけが届いた |
| 同上（入れ直し） | `2` → `down`×3 → 貼り付け+Enter → Enter → `down` → Enter → `1` | `[✔] ばなな` になり「青, ばなな」が届いた |
| ccc2 の送る部分そのもの | `cargo test -p ccc2 answer::tests::selftest -- --ignored`（下記） | `prompt::find` が本物の画面と 7501 で質問を見つけ、`answer.rs` が「ばなな」「赤, 緑, メロン」を届けた |

権限の確認は、この環境（auto mode）では思いどおりに出せず、本物では試していない。数字キーで決まる部品は
AskUserQuestion と同じ選択の部品（4.1）で、数字キーで決まることは単一選択で確かめた。押す前に画面の行の文言を確かめる。

### 4.2.1 epic-29 の自己テスト（2026-11-12）

改行・`コード`・**強調**を含む質問文、長い選択肢、(Recommended) 付きの選択肢を 1 問で出し、裏のスクリプトが画面と 7501 を保存してから Esc で抜けた。
画面では質問文の各行の頭に `│ ` の線が付いていた（選択肢・説明・`コード`・**強調** は文字のまま）。この線を右の欄との区切りと読んで
質問文が見つからず「画面に出ている確認が、中継で受け取った中身と合いません」になっていたので直した（`prompt.rs` の `left_column`）。
本物の AskUserQuestion を使う自己テストは、答えられないまま止まると人間の手が要るので、今後は保存した画面（`prompt.rs` のテスト）で確かめる。

### 4.3 自己テストのやり方（Claude Code が変わったときに）

1. `cargo test --locked -p ccc2 --no-run` でテストの実行ファイルを作る
2. 裏で `CCC2_SELFTEST_SOCK=<アカウント>/rt/core.sock CCC2_SELFTEST_AGENT=<自分の端末の名前> <テストの実行ファイル> answer::tests::selftest --ignored` を動かす
   （終わった後にまだ止まっていれば Esc を送る後始末も付ける）
3. その間に、自分の claude で `answer.rs` のテストにある 2 つの質問（結合テストA・B）を AskUserQuestion で出す
4. テストが通り、claude に「ばなな」「赤, 緑, メロン」が届けばよい

送る先は自分の端末だけにする（ほかの端末にはキーを送らない）。

## 5. リモート

今の ccc2 はリモートの Epic Agent をまだ起動しない（中継もリモート実行と一緒に作る）。中継の中身が無い claude には
ボタンを出さず「ターミナルで答えてください」と画面・キー操作を出す。リモートでも中継を通せば、そのまま同じ仕組みで答えられる
（キーは実行基盤の接続で届くので、追加の通信は要らない）。

## 6. 画面確認

`CCC2_DEV_CMD` の命令 `prompt-demo <エージェント> question|permission|terminal`（止まったことにする。中継の中身と画面も入れる）と
`answer-pick <エージェント> <質問の番号> <選択肢の番号>`（選択肢を押す。0 から。選択肢の数と同じ番号は「その他」）。
例: `side main` → `prompt-demo main question`、`prompt-demo epic-1 permission` → `select epic 1`。
