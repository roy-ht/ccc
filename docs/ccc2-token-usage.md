# ccc2: Main session と Epic Agent のトークンの使い道と、節約の提案

Epic #84 で調べた結果。Main session と Epic Agent が「どこで・どれだけ」トークンを使っているかを会話の記録から測り、
**今できていること（知らせ・相談・完了の確認・変更スタック・記憶・アカウントの連携）を損なわずに**減らす方法を提案する。
1〜5 章は提案までの調べ。人間が選んだ提案は Epic #85 で実装し、その結果を 6 章に書いた。

> この文書は Epic #84・#85 の時点の記録で、そのときの仕組み（Bundle・`bundle_propose`・変更スタック）のまま書いている。
> その後 Bundle は外し、閉じた Epic の成果は当て先のブランチへ自動でマージするようにした（`docs/ccc2-feature-branches.md`）。
> `bundle_propose` に関わる提案（P2 など）は今は当てはまらない。`stack_status` の既定を片付いていないものに絞る考え方（P1）は、今の「マージの状況」でも同じ。

## 0. まとめ

- 費用の目安で、Main session は全体の約 15%、Epic Agent は約 78%、サブエージェントは約 7%。
- **Main session** は ccc2 の道具の結果の大きさがそのまま費用になる。大きいのは次の 4 つ:
  1. 60 分以上止まった後の文脈の書き直し（Main の費用の約 19%）
  2. `epic_get`（約 14%）
  3. `stack_status`（約 5%。最後の 1 回は 2.7 万文字で、そのうち片付いていないものは 300 文字ほど）
  4. ToolSearch の往復（約 4%）と、使っていないスキルの一覧（約 5%）
- **Epic Agent** の費用の大半は作業そのもの（Bash の出力など）で、ccc2 が変えられる部分は小さい（合わせて数 %）。
  それでも、使っていない auto memory の説明・スキルの一覧・指示の二重などは、情報を失わずに消せる。
- 優先度「高」の提案（P1〜P5）をすべて入れると、**Main session の費用の約 2 割**を減らせる見込み（P7 を入れればさらに 1 割ほど）。
  Epic Agent の側は、すべての提案を合わせて **約 5%** の見込み。

## 1. 測り方

- 対象: このアカウント（max_plan）の `~/.ccc2/accounts/max_plan/claude/projects/` の会話の記録（Claude Code の jsonl）。
  場所はコード（`crates/ccc2/src/launch.rs` の `can_resume`・`strays.rs`）から確かめた。
  - Main session: `…-max-plan-main/` の 22 会話（2026-11-09〜11-19）
  - Epic Agent: `…-max-plan-worktrees-*/` の 83 会話（3 つの Project）。サブエージェントの 20 会話は別に数えた
  - 人間が直接使った claude の記録と、ほかのアカウントの記録は読んでいない
- 数えたもの: 要求ごとのトークン数（`usage`）、起動のときに渡したもの（`api-request-shape` の system と tools、`attachment`）、
  ツールの呼び出しと結果の文字数、`[ccc]` で始まる知らせ。**中身の文は写さず、件数・文字数・トークン数と、ツール・知らせの種類の名前だけを使った**。
- 集計のスクリプト: `.shared/token-usage/`（`analyze.py`・`cache_miss.py`・`startup.py`・`epic_get_sections.py`）。
  提案を入れた後に同じスクリプトで測り直して比べる。
- **残り続ける量**: 会話に入った文は、その後の要求のたびに読み直される（cache read）。
  「文字数 × その後に続く要求の数（圧縮まで）」を残り続ける量と呼び、読み直しの量の目安にした。
- 文字からトークンへの換算: 大きい結果 1 件の直後の要求で新しく書いた量から実測した。
  ccc2 の道具の結果（日本語が多い）は **1 文字 ≒ 0.7 トークン**（0.68〜0.76）。英語の多い Claude Code の文は 0.25〜0.5。
- 費用の目安: 基本の入力の単価を 1 として、cache read 0.1・cache の書き込み（すべて 1 時間の保持）2・出力 5 で重みを付けた
  （以下「費用の単位」。Anthropic の価格の比から。絶対額ではない）。

## 2. 測った結果

### 2.1 全体

| | 会話 | 要求 | cache read | cache の書き込み | 出力 | 費用の単位 | 1 要求あたりの文脈 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Main session | 22 | 1,581 | 154.6M | 5.6M | 0.68M | 30.0M（15%） | 約 98k |
| Epic Agent | 83 | 6,788 | 1,010.4M | 15.9M | 5.08M | 158.3M（78%） | 約 149k |
| サブエージェント | 20 | 749 | 71.3M | 2.1M | 0.51M | 13.8M（7%） | 約 95k |

- 費用の大半は「文脈の大きさ × 要求の数」の cache read と、cache の書き込み。
  **会話に一度入った大きい結果は、その後の要求のたびに読み直される**ので、結果を小さくする効果は呼び出し 1 回分より大きい。
- Main session の cache の書き込み 5.6M のうち **2.88M（51%）は、60 分以上止まった後の 30 回の書き直し**（1 回平均 96k）。
  保持の 1 時間を過ぎると、次の知らせで文脈の全体を書き直す。Epic Agent でも 13 回・1.74M ある。

### 2.2 起動のときに渡すもの（1 会話あたり。最新の会話で測った）

| 渡すもの | Main session | Epic Agent | ccc2 が決めるか |
|---|---:|---:|---|
| 最初の要求の文脈（合計） | 平均 31.3k トークン | 平均 27.0k トークン | — |
| Claude Code の組み込みの道具の説明 | 約 34k 文字 | 約 35k 文字 | いいえ |
| Claude Code の基本の system prompt（Harness など） | 約 5.1k 文字 | 約 5.1k 文字 | いいえ |
| Claude Code の auto memory の説明（`# Memory`） | なし（切っている） | **2.1k 文字** | はい（環境変数） |
| 役割の説明（`--append-system-prompt`） | 5.3k 文字 | 2.5k 文字 | はい |
| 決まりごと | 0.7k 文字 | 0.4k 文字 | はい |
| Project の追加の指示 | — | 1.0k 文字 | はい（中身は人間） |
| 短期の記憶 | 0.1k 文字 | — | はい |
| 直近の会話 | 7.1k 文字（上限 7,000） | — | はい（設定で変えられる） |
| MCP の server instructions | **3.0k 文字** | **1.5k 文字** | はい |
| 最初の入力（Epic の goal を含む） | — | 平均 1.7k 文字 | はい |
| スキルの一覧（skill_listing） | **11.6k 文字** | **11.6k 文字** | 配り方は ccc2 |
| サブエージェントの種類の一覧 | 2.7k 文字 | 2.7k 文字 | いいえ |
| 遅延読み込みの道具の名前の一覧 | 2.2k 文字 | 1.9k 文字 | 一部 |
| ユーザーの CLAUDE.md・rules | 1.2k 文字 | 1.2k 文字 | いいえ（人間） |

重なり:
- **役割の説明と server instructions**: どちらも同じ道具の使い方を説明している。server instructions に出てくる主な語（道具の名前など）のうち、
  Main は 17 個中 13 個、Epic Agent は 14 個中 12 個が役割の説明にもある。文の一致（12 文字の断片）は両方とも 29%。
  役割の説明に無いのは、Main ではブランチの指定・`review_resolve`・`change_drop`・3 日後の自動の片付け、Epic Agent では `kind=diff` の詳しい説明だけ。
- **Epic の goal**: 最初の入力に goal の全文があり、その直後に呼ぶ `my_epic` も goal の全文を返す。`my_epic` の結果の 37% が goal（見出しを含む）。
- **スキルの一覧**: 記録の全体で Skill の道具は Main・Epic Agent・サブエージェントのどれも **0 回**。一覧は毎回渡っている。
- **auto memory**: Epic Agent の作業ディレクトリは Epic ごとに違うので、記憶は次の Epic に引き継がれない。実際に記憶を書いた Epic は **0**。

### 2.3 ccc2 の道具の結果（残り続ける量の大きい順）

Main session:

| 道具 | 呼び出し | 結果の文字数 | 平均 | 最大 | 残り続ける量 | Main の cache read に占める割合（目安） |
|---|---:|---:|---:|---:|---:|---:|
| `epic_get` | 104 | 926,519 | 8,908 | 22,976 | 39.4M 文字 | 約 19% |
| `stack_status` | 39 | 341,890 | 8,766 | 26,814 | 15.5M 文字 | 約 7% |
| `board_overview` | 9 | 71,244 | 7,916 | 10,283 | 5.0M 文字 | 約 2% |
| `memo` | 82 | 27,272 | 332 | 1,028 | 1.0M 文字 | 0.5% |
| `project_focus` | 44 | 10,349 | 235 | 1,189 | 0.4M 文字 | 0.2% |
| `project_list` | 13 | 4,712 | 362 | 751 | 0.3M 文字 | 0.1% |
| そのほか（epic_create・epic_close・answer など 20 種） | 約 480 | 約 30k | 10〜170 | — | 1M 文字未満 | 1% 未満 |
| （参考）Bash | 384 | 500,974 | 1,304 | 12,106 | 26.7M 文字 | 約 12% |
| （参考）ToolSearch の後の往復 | 144 | — | — | — | 11.2M トークン | 約 7% |

Epic Agent:

| 道具 | 呼び出し | 結果の文字数 | 平均 | 最大 | 残り続ける量 | Epic の cache read に占める割合（目安） |
|---|---:|---:|---:|---:|---:|---:|
| `my_epic` | 96 | 303,279 | 3,159 | 22,765 | 22.3M 文字 | 約 1.7% |
| `task_update` | 356 | 17,008 | 47 | 150 | 0.3M 文字 | 0.0% |
| `task_add`・`report_done`・`artifact_add` ほか | 約 600 | 約 40k | 7〜380 | — | 0.5M 文字 | 0.0% |
| （参考）Bash | 5,567 | 10,735,160 | 1,928 | 28,043 | 803M 文字 | 約 43% |
| （参考）Read | 339 | 708,936 | 2,091 | 54,493 | 45.6M 文字 | 約 3% |

`epic_get` の中身の内訳（Main の 104 回の合計。見出しごと）:

| 見出し | 文字数 | 割合 | 気づいたこと |
|---|---:|---:|---|
| やり取り | 250,146 | 27% | Main が自分で送った指示・回答・記録が 65k。完了の報告の本文は「結果」と同じ |
| 完了条件 | 225,960 | 24% | 根拠に Task の結果が写されている（338 か所）。同じ結果が「Task」の節にもある |
| Task | 159,729 | 17% | |
| 目的（goal と、goal の中の見出し） | 148,538 | 16% | 26 回は見出しの「## 目的」が二重。goal は Main 自身が書いたもの |
| 結果（完了の報告の要約） | 54,614 | 6% | やり取りの「報告」と同じ文 |
| 再開のための情報・成果物・頭の欄 | 86,249 | 9% | |

- `epic_get` の 64 回（62%）は、完了の報告の知らせの直後。同じ Epic への 2 回目以降の呼び出しが 28 回。
- `stack_status` の最後の 1 回（26,814 文字）は、Bundle はマージ済み・却下・失敗の行だけで、Change は取り込み済み 2 万文字・取り下げ 0.8k 文字・
  **積み上げ中は 197 文字**。さらに Change の行は「Bundle の下」と「Change の一覧」に **2 回ずつ**出ている。
- `stack_status` の 21 回は `epic_close` の直後、19 回は `bundle_propose` の直前（Change の番号を知るため）。
- `memo` は add 41 回・remove 40 回・list 1 回。直すときは add と remove の 2 回になり、どちらも全部の一覧を返す。

### 2.4 `[ccc]` の知らせ

Main session（`Task Board からの知らせ` のまとめが 294 回・87k 文字、決まりごとの変更が 3 回）:

| 行の種類 | 行数 | 文字数 | 「…」で切られた行 |
|---|---:|---:|---:|
| 完了の報告 | 90 | 35,940 | 87 |
| 相談 | 34 | 13,506 | **34（すべて）** |
| 要判断 | 15 | 3,535 | 0 |
| 人間の判断 | 14 | 1,604 | 0 |
| レビュー依頼 | 9 | 4,041 | 9 |
| 人間からの質問 | 7 | 1,094 | 7 |
| 失敗 | 5 | 584 | 0 |
| そのほか（Bundle の結果・worktree の残り・Change の状態など） | 127 | 18,472 | 12 |
| 決まりごとの変更（全件の一覧） | 3 回 | 2,270 | — |

Epic Agent（129 回・45k 文字）:

| 知らせ | 回数 | 文字数 | 最大 |
|---|---:|---:|---:|
| Main session からの指示 | 50 | 23,059 | 1,272 |
| 相談への答え | 30 | 10,372 | 1,021 |
| Task・完了条件の追加（「my_epic で確認してください」） | 30 | 5,047 | 239 |
| レビューの結果 | 8 | 1,931 | 1,286 |
| 再開・開き直し・認証のやり直しほか | 11 | 4,536 | 1,073 |
| 決まりごとの変更 | 0 | — | — |

知らせそのものは Main の cache read の 2% ほどで大きくない。問題は「切られるので `epic_get` を呼ぶ」ことで、その `epic_get` の方が大きい。

## 3. 提案

節約の見込みは 2 章の数からの概算（費用の単位。Main 30.0M・Epic 158.3M に対する割合）。実装の大きさは S（数十行）・M（数百行）・L（設計から）。

### 優先度の一覧

| # | 提案 | 対象 | 節約の見込み | 実装 | 優先度 |
|---|---|---|---|---|---|
| P1 | `stack_status` を既定で「片付いていないもの」だけにし、Change の二重の行をなくす | Main | 1.4M（Main の約 5%） | S | 高 |
| P2 | `bundle_propose` を Epic の番号でも呼べるようにし、`epic_close` の結果に次の操作を書く | Main | P1 の残りと往復 40 回分（約 0.4M） | S | 高 |
| P3 | `epic_get` に確認用の短い形を足し、写しの重なりをなくす | Main（Epic も） | 1.9M（Main の約 6%） | M | 高 |
| P4 | 知らせを決まった短い形にし、相談・質問は切らずに全文を入れる | Main | 知らせ自体は小さい。相談のたびの `epic_get`（〜9k 文字）を省ける | S | 高 |
| P5 | Epic Agent の auto memory を切る・使っていないスキルの一覧を渡さない | 両方 | スキル: Main 約 1.5M（5%）・Epic 約 4.9M（3%）。auto memory: Epic 約 0.5M | S〜M | 高 |
| P6 | 役割の説明と server instructions の重なりをなくす | 両方 | Main 約 0.6M（2%）・Epic 約 1.4M（0.9%） | S | 中 |
| P7 | 長く止まった Main の文脈の書き直しを減らす | Main | 最大 3.9M（Main の約 13%） | M | 中（人間の判断が要る） |
| P8 | 使う ccc2 の道具を一度にまとめて読み込む | 両方 | Main 約 0.8M（約 3%） | S | 中 |
| P9 | `memo` に edit を足し、結果を変えた 1 件だけにする | Main | 約 0.4M（約 1%） | S | 中 |
| P10 | Epic Agent の最初の入力から goal の全文を外す・Task の追加の知らせに中身を入れる | Epic | 約 0.6M（0.4%） | S | 低 |
| P11 | `project_focus` は追加の指示を、その会話で初めてか変わったときだけ返す | Main | 約 0.03M（0.1%） | S | 低 |
| P12 | 決まりごとの変更を差分で知らせる | 両方 | 0.1% 未満 | S | 低 |
| P13 | `board_overview` の終わった Epic を既定で少なくする | Main | 約 0.2M（0.7%） | S | 低 |

### P1. `stack_status` を既定で片付いていないものだけにする（例 1 への対応）

- 今: `crates/ccc2-mcp/src/tools/format.rs` の `stack` が、今までの全部の Bundle と Change を返す。Change の行は Bundle の下と Change の一覧に 2 回出る。
- 変える: 既定は「終わっていない Bundle（提案中・承認済み・失敗など）」と「片付いていない Change（積み上げ中・PR 準備済み・衝突）」だけ。
  終わったものは件数だけ（例: 「マージ済みの Bundle 52 件・取り込み済みの Change 120 件は省略。`state=all` で表示」）。
  引数 `state`（open / all / 状態の名前）と `limit` を足す。Change の行は 1 回だけ（Bundle の下に入れ子、どこにも入っていないものは「Bundle なし」に）。
- 節約: 最後の 1 回で 26.8k → 1k 文字未満。`stack_status` の費用の約 9 割。
- 失う情報: 古い Bundle・Change の詳細。→ `state=all` や番号の指定で今までどおり見られる。古い Change を片付ける判断（`change_drop`）は片付いていないものだけで足りる。
- 確かめ方: golden の `stack_status_nests_changes_under_bundles_and_retries_failed_bundles.txt` を、既定の形と `state=all` の形の 2 つに分ける。
  `state=all` の出力が今の出力と同じ情報（Bundle・Change の番号・状態・衝突・基準のブランチ）を持つことをテストで確かめる。
  失敗した Bundle の理由と衝突の行が既定の形に必ず出ることもテストにする。

### P2. `epic_close` の結果に Change の番号を出し、`bundle_propose` を Epic の番号でも呼べるようにする（例 2 への対応）

- 今: `epic_close` は「成果は変更スタックに積まれ…」とだけ返す。`bundle_propose` は `change_ids` が要るので、その前に `stack_status` を呼ぶ（21 回）。
- 補足: Change は `epic_close` の中ではなく、閉じた後に ccc2 本体（`crates/ccc2/src/stack.rs` の `register_change`）が積む。
  積んだときに「Epic #N の成果を Change #M として変更スタックに積みました」という記録がやり取りに残るが、Main には知らせない。
- 変える:
  - `bundle_propose` に `epic_ids` を足し、ccc2 がその Epic の片付いていない Change に直す（積み終えていなければ「まだ積んでいません」と返す）。これで番号を調べる必要がなくなる。
  - `epic_close` の結果に「成果は ccc2 が Change として積みます。`bundle_propose(epic_ids=[N])` で PR にできます」と次の操作を書く。
  - あわせて、Change を積んだ記録を短い知らせ（「Epic #N → Change #M を積みました」）として Main に届けてもよい（1 行・約 50 文字）。
- 節約: `stack_status` の呼び出しの半分と、その往復（1 回の往復で文脈 約 98k を読み直す）。
- 失う情報: なし。
- 確かめ方: golden の `bundle_propose_chooses_pr_or_merge.txt` に、`epic_ids` で `change_ids` と同じ Bundle ができること、
  積む前に呼んだときの文を足す。`crates/ccc2/src/stack.rs` のテストで、積んだ記録と知らせの文を確かめる。

### P3. `epic_get` に確認用の短い形を足す（例 3・例 4 への対応）

- 今: `format.rs` の `epic_detail` が、goal の全文・完了条件ごとの根拠・Task の全部の欄・やり取りの全文を毎回返す。
  根拠は `crates/ccc2-board/src/task.rs` の `criteria_from_tasks` が Task の結果を写したもので、同じ文が Task の節にもある。
- 変える:
  1. **重なりをなくす**（どの形でも）: 完了条件の根拠が Task の結果の写しなら「Task #84.1 の結果で満たした」と参照だけにする。
     「結果」の節とやり取りの「報告」が同じなら片方だけ。goal の先頭が「## 目的」なら見出しを足さない（二重の 26 回）。
  2. **確認用の形** `view=review`（完了の報告の後に使う）: 頭の欄、完了条件（状態・根拠の 1 行）、Task（状態・完了条件・結果）、成果物、
     報告の要約、**前に `epic_get` を呼んだ後のやり取りだけ**。goal と Main 自身の指示の本文は省く（番号と 1 行だけ）。
  3. `view=full` は今と同じ全部。Epic Agent の `my_epic` も 1 は入れる（2 は Main だけ）。
- 節約: 1 だけで約 25%（完了条件の写し 約 18 万文字・結果の重なり 約 5 万文字の見込み）。2 を合わせて約 45〜50%。
- 失う情報: 確認用の形では goal の全文と古いやり取り。→ `view=full` で見られる。完了の確認に要る「条件ごとの満たしたか・根拠・成果物」は残す。
  「前に呼んだ後」の記録は Main の会話ごとに持つ（MCP のサーバーは会話ごとに起動するので、サーバーの中に持てば起動し直したときは全部が出る）。
- 確かめ方: `task_results_fill_the_report.txt`・`closing_checks_criteria_and_waives_with_reason.txt` の golden を更新し、
  確認用の形に「満たしていない条件」「見送った条件と理由」「失敗した Task」が必ず出るテストを足す。
  `view=full` が今の出力の情報をすべて持つ（重なりを除いて）ことをテストにする。実際の Epic を 1 つ閉じて、Main が `view=full` を呼ばずに閉じられるかを見る。

### P4. 知らせを決まった短い形にする（例 4 への対応）

- 今: `crates/ccc2/src/orchestrator/notify.rs` の `compose_notification` が本文を 300 文字で切る。完了の報告の 87/90 行、相談の 34/34 行が切られている。
  完了の報告の後の `epic_get` は 64 回。相談は切られると答えられないので、`epic_get` で全文を読むことになる。
- 変える: 種類ごとに役割を分ける。
  - 完了の報告: 本文は入れず「Epic #N の完了の報告（完了条件 3/3・Task 4/4 済み）→ `epic_get(N, view=review)` で確かめて `epic_close`」。どうせ `epic_get` を呼ぶので、知らせは短くてよい。
  - 相談・人間からの質問・レビュー依頼: **切らずに全文**（長すぎるとき、たとえば 2,000 文字を超えるときだけ切って `epic_get` を案内）。答えるのに要るのは本文なので、`epic_get` を省ける。
  - 失敗・要判断・人間の判断・そのほか: 今のまま（もともと短い）。
- 節約: 完了の報告の 1 行が 約 400 → 約 100 文字。相談のたびの `epic_get`（平均 8.9k 文字）が要らなくなる。
- 失う情報: 完了の報告の要約の頭 300 文字（Main は結局 `epic_get` で読んでいる）。
- 確かめ方: `crates/ccc2/src/orchestrator/tests.rs` の知らせの文のテストを種類ごとに直す。相談の全文が届くこと、完了の報告に Epic の番号と次の操作が入ることを確かめる。
  人間の画面（Main の会話の表示）でも読みやすいかを人間に見てもらう。

### P5. Epic Agent の auto memory を切り、使っていないスキルの一覧を渡さない（新しく見つけたもの）

- auto memory: Main は `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` で切っているが、Epic Agent（`launch.rs` の `worker`）は切っていない。
  Epic Agent の system prompt に 2.1k 文字の `# Memory` の説明が毎回入る。作業ディレクトリが Epic ごとに違うので記憶は引き継がれず、実際に書いた Epic も 0。
  引き継ぎは ccc2 の handoff が受け持っている。→ Epic Agent にも同じ環境変数を入れる（S）。
- スキルの一覧: 11.6k 文字が毎回渡るが、Skill の呼び出しは 0 回。スキルは ccc2 がアカウントの profile から配っている（`crates/ccc2/src/profile.rs`）。
  → 設定の画面に「エージェントに渡すスキル・プラグイン」を足し、既定は渡さない（または人間が選んだものだけ）（M）。
  Claude Code の設定でスキルの一覧だけを切れるかは確かめが要る。切れなければ、エージェント用の設定のディレクトリに配るスキルを絞る。
- 節約: スキル: Main 約 1.5M（5%）・Epic 約 4.9M（3%）・サブエージェント 約 0.4M。auto memory: Epic 約 0.5M。
- 失う情報: auto memory は無し（使っていない）。スキルは、人間が Epic で使ってほしいスキルがあれば、その Project・アカウントで渡す設定にする。
- 確かめ方: `launch.rs` のテスト（`main_session_gets_its_memory` と同じ形）で、Epic Agent の起動の環境に変数が入ることを確かめる。
  起動した Epic Agent の記録で `# Memory` の節とスキルの一覧が無いことを、`startup.py` で測って確かめる。

### P6. 役割の説明と server instructions の重なりをなくす（例 7 への対応）

- 今: Main は役割の説明 5.3k 文字と server instructions 3.0k 文字、Epic Agent は 2.5k 文字と 1.5k 文字で、同じ道具の使い方を二重に書いている（2.2 節）。
- 変える: ccc2 が起動するときは必ず役割の説明を渡すので、説明の正は役割の説明にする。
  server instructions は「ccc2 の Task Board の道具。使い方は役割の説明にある」程度の 1〜2 文にし、役割の説明に無い内容
  （ブランチの指定・`review_resolve`・`change_drop`・3 日後の自動の片付け・`kind=diff`）は役割の説明に移す。
  記憶（`memory::instructions`）と連携（`peers::instructions`）も同じ。
- 節約: Main 約 0.6M（2%）・Epic 約 1.4M（0.9%）。
- 失う情報: 無し（移すだけ）。ccc2 の外から ccc2-mcp を使う場合は説明が短くなるが、今はその使い方は無い。
- 確かめ方: `launch.rs` の `main_prompt_keeps_roles_and_moves_preferences_to_rules` のように、移した文（道具の名前）が役割の説明にあることをテストにする。
  `crates/ccc2-mcp/src/tests.rs` に server instructions が短いことのテストを足す。

### P7. 長く止まった Main の文脈の書き直しを減らす（新しく見つけたもの）

- 今: Main は長く動き続け、知らせが 1 時間以上来ないと保持が切れ、次の知らせで文脈（平均 96k）をすべて書き直す。30 回で Main の費用の約 19%。
- 変える案（どれも人間の判断が要る）:
  - A. P1〜P5 で文脈を小さくする（書き直しの量も比例して減る。追加の変更なし）。
  - B. Main が 1 時間以上止まっていて、文脈が大きい（例: 80k 超）とき、次の知らせの前に ccc2 が Main を起動し直す。
    起動し直すと決まりごと・短期の記憶・直近の会話（7,000 文字）が渡るので、書き直しは約 31k で済む。
  - C. 同じ条件で `/compact` を送る（圧縮そのものにも費用がかかる）。
- 節約: B なら最大で 30 ×（96k − 31k）× 2 ≒ 3.9M（Main の約 13%）。
- 失う情報: B・C では会話の細部（直近の会話の 7,000 文字に入らない分）。→ 起動し直す前に、まだ終わっていない約束が memo にあるかを Main に確かめさせる。
  人間が話している最中・確認待ちの間はしない。設定で切れるようにする。
- 確かめ方: 起動し直した後の Main が、短期の記憶と `board_overview` から続けられるかを、止まっている Epic・確認待ちの Epic がある状態で試す。
  `cache_miss.py` で 60 分以上の後の書き直しの量を比べる。

### P8. 使う ccc2 の道具を一度にまとめて読み込む（新しく見つけたもの）

- 今: ccc2 の道具は遅延読み込み（ToolSearch で読み込んでから使う）。Main は 1 会話で平均 6.5 回 ToolSearch を呼び、そのたびに往復が 1 回増える（1 回で約 77k を読み直す。合計 11.2M）。
- 変える: 役割の説明に「最初に、よく使う道具（epic_get・epic_close・epic_create・answer・epic_instruct・stack_status・bundle_propose など）を
  `select:` でまとめて読み込む」と書く。Claude Code の設定で ccc2 の道具だけを常に読み込ませられるなら、それも比べる
  （常に読み込むと道具の説明 約 10k 文字が毎回の文脈に入るので、Main では差し引きがほぼ同じになる。測ってから決める）。
- 節約: ToolSearch を 1 会話 2 回にできれば、往復 約 100 回 → 約 0.8M（Main の約 3%）。
- 失う情報: 無し。
- 確かめ方: 指示を足した後の数日分の記録で、ToolSearch の回数と往復の量を `analyze.py` で比べる。

### P9. `memo` に edit を足し、結果を変えた 1 件だけにする（例 6 への対応）

- 今: `crates/ccc2-mcp/src/memory.rs` の `memo` は list・add・remove だけで、どれも全部の一覧を返す。add 41 回・remove 40 回。
- 変える: `edit` を足す（`rules` には既にある）。add・edit・remove の結果は「m3 を直しました: <本文>（短期の記憶 4 件）」の形にし、一覧は `list` のときだけ。
- 節約: 結果の文字数は小さい（0.07M）。往復が減る分（直すたびに 2 回 → 1 回）で最大 約 0.4M（約 1%）。
- 失う情報: 毎回の一覧。→ 件数を出し、一覧は list で見る。起動のときは今どおり全部が渡る。
- 確かめ方: golden の `rules_and_memos_for_main.txt` に edit を足す。ccc2 の画面の短期の記憶の表示（`crates/ccc2/src/ui/memory.rs`）が edit でも更新されることを確かめる。

### P10. Epic Agent への goal の二重と、Task の追加の知らせ（Epic Agent の側）

- goal: 最初の入力（`launch.rs` の `worker_first_prompt`）に goal の全文があり、指示どおりすぐ `my_epic` を呼ぶと goal の全文がもう一度返る。
  → 最初の入力は Epic の番号・タイトル・作業場所だけにし、goal は `my_epic` で読ませる（`my_epic` は会話が圧縮された後にも使うので、goal は `my_epic` に残す）。
- Task・完了条件の追加の知らせ（30 回）は「my_epic で確認してください」とだけ書くので、1 件を知るために `my_epic` の全部（平均 3.2k 文字）を読む。
  → 知らせに足した Task・完了条件の本文を入れる（短い）。
- 開き直し・やり直し（9 回）の知らせは平均 500 文字ほどで、`my_epic` の案内も要る内容なので今のままでよい。
- 節約: 約 0.6M（Epic の 0.4%）。
- 確かめ方: `launch.rs` の起動のテストと `instructions_to_a_stopped_epic_agent_are_held.txt` などの golden を直す。手動の Epic・やり直しの Epic の最初の入力が変わらないことも確かめる。

### P11. `project_focus` の追加の指示（例 8 への対応）

- 今: `project_focus` は毎回 Project の追加の指示の全文を返す（44 回・10k 文字）。
- 変える: その会話（MCP のサーバーの起動）で初めて、または前に返した後に変わったときだけ全文。それ以外は「追加の指示は前と同じ（N 文字）」。
- 節約: 小さい（0.1%）。実装も小さいので、ほかと一緒に入れる程度。
- 確かめ方: golden の `focus_and_list_projects.txt` に 2 回目の形を足す。

### P12. 決まりごとの変更を差分で知らせる（例 5 への対応）

- 今: 人間が決まりごとを変えると、全部の一覧が知らせで届く（Main 3 回・2.3k 文字。Epic Agent は 0 回）。
- 変える: 「c4 を直しました: <新しい本文>」「a2 を消しました」のように変わったものだけ。全部は `rules` の list で見られる。
- 節約: 0.1% 未満。回数が少ないので優先度は低い。ただし決まりごとが増えるほど効く。
- 失う情報: 無し（番号で指す）。知らせを取り逃がしたとき（Main が止まっていたなど）に差分が重なる場合は、全部の一覧に戻す。
- 確かめ方: `launch.rs` の `rules_fingerprint` と知らせのテストに、変更・追加・削除の 3 つの差分の文を足す。

### P13. `board_overview` の終わった Epic

- 今: 終わった Epic を最大 20 件、要約の 1 行付きで返す（平均 7.9k 文字）。
- 変える: 既定は 5 件にし、`finished` の引数で増やせるようにする。
- 節約: 約 0.2M（0.7%）。

### 入れない・後に回すもの

- **Epic Agent の Bash の出力**（Epic の cache read の約 43%）: 作業そのものなので ccc2 の約束では扱わない。
  長いビルド・テストの出力を絞って読むかは、Project の追加の指示（人間が書く）で決めるのがよい。
- **起動のときに渡すものの並び（prompt caching）**: Main の役割の説明には毎回変わる直近の会話が入るが、変わるのは起動のときだけで、
  起動の最初の書き込みは Main で 0.38M（1%）と小さい。Epic Agent は Claude Code が system prompt に作業ディレクトリを入れるので、Epic をまたいで cache を共有できない
  （ccc2 では変えられない）。どちらも効果が小さいので提案に入れない。
- **直近の会話の 7,000 文字**: 記憶の仕組みとして決めたもので、設定で変えられる。減らすかは人間の判断に任せる。

## 4. goal に挙げた例の確認

| 例 | 確かめた結果 | 扱い |
|---|---|---|
| `stack_status` が全部を返す | 確かめた。最後の 1 回は 26.8k 文字で、積み上げ中は 197 文字。Change の行が 2 回出る | P1 |
| `epic_close` に Change の番号が出ない | 確かめた。`stack_status` の 21 回は `epic_close` の直後 | P2 |
| `epic_get` が毎回全部を返す | 確かめた。完了条件の根拠の写しが 24%、goal が 16%、Main 自身の指示などが 7%。見出しの二重は 26 回 | P3 |
| 知らせが「…」で切られ、毎回 `epic_get` | 確かめた。完了の報告 87/90 行・相談 34/34 行が切られ、完了の報告の後の `epic_get` は 64 回 | P3・P4 |
| 決まりごとの変更で全部の一覧 | 確かめた。ただし 3 回・2.3k 文字で小さい | P12（低） |
| `memo` に更新が無い | 確かめた。add 41・remove 40 で、毎回全部の一覧 | P9 |
| 役割の説明と server instructions の二重 | 確かめた。Main 3.0k・Epic 1.5k 文字の大半が重なる | P6 |
| `project_focus` が毎回全文 | 確かめた。44 回・10k 文字で小さい | P11（低） |
| （新）Epic Agent の auto memory | 2.1k 文字が毎回。使った Epic は 0 | P5 |
| （新）スキルの一覧 | 11.6k 文字が毎回。Skill の呼び出しは 0 | P5 |
| （新）止まった後の書き直し | Main の cache の書き込みの 51% | P7 |
| （新）ToolSearch の往復 | Main で 144 回・11.2M | P8 |
| （新）Epic Agent への goal の二重・Task の追加の知らせ | 最初の入力と `my_epic` に goal。追加の知らせ 30 回 | P10 |

## 5. 入れた後の確かめ方（共通）

1. **golden のテスト**（`crates/ccc2-mcp/src/golden/*.txt`）: 道具の結果の文を固定しているので、短くした形と、詳しく見る引数（`state=all`・`view=full` など）の形の両方を golden にする。
   詳しく見る形が、今の出力の情報（番号・状態・根拠・衝突など）を欠かさず持つことを確かめる。
2. **知らせのテスト**（`crates/ccc2/src/orchestrator/tests.rs`）: 種類ごとに、次の操作と参照の番号が入ること、相談の全文が入ることを確かめる。
3. **通しの確認**: 小さな Epic を 1 つ作り、相談 → 答え → 完了の報告 → 確認 → 閉じる → Bundle の提案までを Main に通させ、
   `view=full`・`state=all` を呼ばずに今までと同じ判断ができるかを見る。
4. **測り直し**: 入れてから数日分の記録を `.shared/token-usage/` のスクリプトで測り、2 章の表と比べる（1 要求あたりの文脈・道具ごとの結果の大きさ・ToolSearch の回数・書き直しの量）。

## 6. 実装した結果（Epic #85）

### 6.1 入れたもの・入れなかったもの

| # | 扱い | 入れた内容 | 確かめたテスト |
|---|---|---|---|
| P1 | 入れた | `stack_status` の既定は片付いていないもの（提案中・承認済み・失敗の Bundle、ブランチ作成済みで片付いていない Change を含む Bundle、積み上げ中・PR 準備済み・衝突の Change）だけ。終わったものは状態ごとの件数だけ。引数 `state`（open / all / 状態の名前）・`limit`。Change の行は 1 回だけ（Bundle の下に入れ子、残りは「上の Bundle に入っていない Change」） | `stack_status_all_keeps_every_bundle_and_change`（`state=all` が全部の Bundle・Change の番号・状態・ブランチ・基準・衝突・失敗の理由を持つ。既定の形にも失敗の理由・衝突が出る） |
| P2 | 入れた | `bundle_propose` の `epic_ids`（その Epic の積み上げ中の Change を入れる。閉じる前・積む前は理由を返す。`repo` は省ける）。`epic_close` の結果に次の操作。Change を積んだら Main に 1 行の知らせ | `bundle_propose_by_epic_ids`・`change_stacked_notice_reads_as_one_line` |
| P3 | 入れた | `epic_get` の `view=review`（goal・再開の情報・この会話で前に読んだやり取り・Main 自身の書いたものの本文を省く）と `view=full`（既定。今と同じ全部）。どの形でも、完了条件の根拠が Task の結果の写しなら「Task #N.M の結果で満たした」と参照にし、完了の報告の本文の頭が「結果」と同じなら繰り返さず、goal が「## 目的」で始まれば見出しを足さない。`my_epic` も同じ重なりの除去 | `epic_get_review_is_short_and_full_keeps_everything`（`view=review` に満たしていない条件・見送った条件と理由・取りやめた Task が出る。`view=full` が情報を欠かさないことを `assert_full_has_everything` で確かめる） |
| P4 | 入れた | 完了の報告の知らせは「完了条件 a/b・Task c/d 済み → `epic_get(N, view=review)`」だけ。相談・人間からの質問・レビュー依頼は全文（2,000 文字を超えるときだけ切って `epic_get` を案内）。失敗・要判断などは今のまま | `report_notification_counts_criteria_and_tasks`・`asks_questions_and_reviews_carry_the_whole_body` |
| P5 | 前半だけ入れた | Epic Agent の起動にも `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`。**スキルの一覧は今までどおり渡す**（人間の決定） | `worker_does_not_use_auto_memory` |
| P6 | 入れた | server instructions は Main・Epic Agent とも 1 文（役割の説明へ案内）にし、記憶・連携の instructions も消した。役割の説明に無かった内容（ブランチの指定・`review_resolve`・`change_drop`・3 日後の自動の片付け・連携の細部）は役割の説明へ移した | `role_prompts_carry_what_server_instructions_had`・`server_instructions_point_to_the_role_description` |
| P7 | 入れなかった | 直近のことを忘れてほしくないため（人間の決定） | — |
| P8 | 指示だけ入れた | 役割の説明に「最初に ToolSearch の `select:` でよく使う ccc2 の道具をまとめて読み込む」を足した。常に読み込む設定は入れていない（Main では道具の説明 約 10k 文字が毎回の文脈に入り、差し引きがほぼ同じという見込みで、測れる会話がまだ無いため。測り直しで ToolSearch の回数が減らなければ考え直す） | `role_prompts_carry_what_server_instructions_had` |
| P9 | 入れた | `memo` に `edit`。add・edit・remove の結果は変えた 1 件と件数だけ（一覧は list） | `rules_and_memos_for_main` |
| P10 | 入れた | Epic Agent の最初の入力から goal の全文を外した（`my_epic` で読む。手動・再開・やり直しの文は変えない）。Task・完了条件の追加の知らせに中身（完了条件・覆う条件・内容）を入れた | `worker_first_prompt_leaves_the_goal_to_my_epic`・`closing_checks_criteria_and_waives_with_reason` ほかの golden |
| P11 | 入れた | `project_focus` は追加の指示の全文を、その会話で初めてか変わったときだけ返す | `focus_and_list_projects` |
| P12 | 入れた | 決まりごとの変更を差分（直した・足した・消した）で知らせる。前の知らせがまだ届いていない・取り消されたときは全部の一覧に戻す。前の一覧は ccc2 本体の中に持つ（ccc2 を起動し直した直後は今までどおり今の一覧を基準にする） | `rule_changes_are_told_as_differences`・`epic_rule_changes_fall_back_to_the_whole_list_when_missed` |
| P13 | 入れた | `board_overview` の終わった Epic は既定 5 件（`finished` で増やせる）。ほかのアカウントの `peer_overview` は今までどおり 20 件 | `board_overview_limits_finished_epics` |

あわせて、人間の追加の依頼で、ccc2 の画面の Main session の会話欄の `[ccc]` の知らせを最初から 1 行の見出し
（例「Task Board からの知らせ（3 件）: 完了の報告 #12・相談 #14・失敗 #9」）にたたむようにした（画面の表示だけで、Main に渡る中身は変えない）。

### 6.2 前後の大きさ（測れる範囲）

入れた後の会話はまだ無いので、2 章の表の測り直しは後で行う（5 章の 4）。ここではコードから直接測れるものだけを比べた（文字数）。

起動のときに渡すもの:

| 渡すもの | Main 前 | Main 後 | Epic Agent 前 | Epic Agent 後 |
|---|---:|---:|---:|---:|
| 役割の説明（定数の部分） | 5,331 | 7,457 | 2,567 | 3,063 |
| MCP の server instructions | 2,815 | 104 | 1,304 | 100 |
| 上の 2 つの合計 | 8,146 | **7,561**（−585） | 3,871 | **3,163**（−708） |
| auto memory の説明（`# Memory`） | なし | なし | 約 2,100 | **なし** |
| 最初の入力の goal | — | — | goal の全文（2.2 節で最初の入力は平均 1.7k 文字） | **なし** |

- Epic Agent は起動のたびに 約 2.8k 文字＋goal の分が減る。Main は役割の説明に移した分と道具の読み込みの指示（約 0.5k 文字）を足しても 0.6k 文字減る。
- 役割の説明は増えたが、server instructions との重なり（2.2 節の 29%）がなくなり、説明が 1 か所になった。

道具の結果（このアカウントの Task Board の写しで、前〔0f4b22c〕と後の ccc2-mcp を呼んで文字数だけを数えた。写しは測り終えて消した）:

| 道具 | 前 | 後（既定・短い形） | 後（詳しい形） |
|---|---:|---:|---:|
| `stack_status` | 27,781 | **1,336**（既定。−95%） | 17,041（`state=all`。Change の二重の行が無くなった分も減る） |
| `board_overview` | 8,966 | **3,852**（終わった Epic 5 件） | 9,010（`finished=20`） |
| `epic_get`（終わった・確認待ちの新しい 20 Epic の平均） | 10,848 | 8,204（`view=full`。重なりの除去で −24%） | — |
| `epic_get` の確認用の形（同じ 20 Epic、その会話で初めて呼んだとき） | — | **4,080**（`view=review`。前の −62%） | — |
| MCP の server instructions（連携なしの Main） | 2,457 | 104 | — |

- 2 回目以降の `view=review` は、前に読んだやり取りも省くので、さらに小さくなる。

道具の結果（golden のテストのデータ。小さな例なので割合の目安）:

| 道具 | 短い形 | 詳しい形 |
|---|---:|---:|
| `stack_status`（終わった Bundle 1・Change 2 を含む例） | 664（既定） | 754（`state=all`） |
| `epic_get`（完了の報告の後の例） | 968（`view=review`）→ 2 回目 811 | 1,052（`view=full`） |
| `memo` の add・edit・remove | 48〜62（変えた 1 件と件数） | 一覧は list |
| `project_focus` の 2 回目 | 80 | 1 回目 244 |

- 実際のデータでは終わった Bundle・Change が多く、古い Epic のやり取りも長いので、短い形の効き目はこの例より大きい
  （2.3 節: `stack_status` の最後の 1 回は 26.8k 文字のうち片付いていないものが 197 文字）。
