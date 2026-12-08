# ccc2: オーケストレーションの費用を減らす打ち手を入れた（Epic #222）

Epic #220 の報告（`docs/ccc2-cost-analysis.md` 7 章）の打ち手のうち、人間が選んだ A2〜A9 を入れ、Epic Agent のサブエージェントの費用を測り直した（D1）。
番号は #220 の 7 章のもの。「前」の数は #220 の期間（2026-11-24〜12-07 の 2 週間）の集計（`.shared/cost-analysis/summary.txt`）。
費用は定価に直した目安（Max plan なので実際の請求とは違う）。

## 0. 要点

| # | 変えたこと | 変えた場所 | #220 の指標: 前 → 見込み | 減る見込み（2 週間） |
|---|---|---|---|---:|
| A3 | Main のまとめて読み込む一覧に 11 個を足した（24 個） | `launch.rs` MAIN_PROMPT「Loading tools」 | Main の ToolSearch: 183 回（1 会話 8.7 回）→ 1 会話 1〜3 回 | Main $10〜$14 |
| A2 | Epic Agent に、管理の道具を作業の道具と同じ応答で呼ぶよう案内 | WORKER_PROMPT・MANUAL_WORKER_PROMPT | 管理の道具だけの応答: 946 回（$58.31）→ 400〜550 回 | Epic $20〜$30 |
| A5 | report_progress を任意に、epic_handoff は止まる・終わるときに 1 回（やり直しの手順の分は残す） | 同上 | report_progress 231 回・epic_handoff 210 回 → それぞれ半分以下 | Epic $10〜$18（A2 と重なる） |
| A4 | 答えの要らない知らせは Main を起こさず、次の入力に添えて渡す。取り込みの片付けは画面だけ | `orchestrator/notify.rs`・`stack.rs`・`branch_cleanup.rs`・`strays.rs`・`github/mod.rs`・`ccc2-board`（`docs/ccc2-quiet-notices.md`） | 答えの要らない行だけの知らせで Main が動いた回: 267 回（$40.11）→ 30〜60 回（溜まりすぎで渡す分） | Main $10〜$28 |
| A6・A8 | 役割の説明の重なりを削って英語にした | MAIN_PROMPT・WORKER_PROMPT・MANUAL_WORKER_PROMPT・REVIEW_WORKER_SECTION | 起動時の system のトークン: Main 約 11,900 → 約 8,200、Epic Agent 約 3,300 → 約 2,450（1 章） | Main 約 $5〜$8・Epic 約 $3 |
| A7 | memo の edit（変えた 1 件だけを返す） | 既に入っていた（コミット d49e435。`ccc2-mcp/src/memory.rs`） | memo の結果は 1 回平均 418 文字（そのまま） | — |
| A9 | epic_get(view=review) の連絡（progress）を最初の行・100 文字までにした（相談は全文） | `ccc2-mcp/src/tools/format.rs` | epic_get の「やり取り:連絡」72,749 文字（4%）→ 2〜3 割に | 約 $1〜$3 |

A3〜A9 を合わせて、Main 約 $30〜$55・Epic の側 約 $33〜$50（重なりを引いた目安。#220 の 7.1 の見込みの範囲）。
D1 の結果（3 章）は、オーケストレーションの外で一番大きい Epic Agent のサブエージェントの費用の使い方の型と、案内の案。

## 1. 役割の説明の長さ（A6・A8）

人間の判断（相談 #3982）で、重なりを削ったうえで英語にした。人間が画面で見る文言・人間にそのまま伝える定型文・ccc2 の知らせの文言は日本語のまま「」で引く。
各説明の冒頭に「人間が読むもの（返事・文書・コミットの文面・Task Board に書く文）は日本語で書く」「後ろに付く日本語の決まりごと（c4・c5 など）・Project の指示・記憶に従う」を書いた。
後ろに足す節（記憶・決まりごと・Project の追加の指示）と起動の最初の入力は日本語のまま。

| 文 | 前: 文字 / bytes | 後: 文字 / bytes | トークンの目安 前 → 後 |
|---|---|---|---|
| MAIN_PROMPT | 16,692 / 37,696 | 23,832 / 25,052 | 約 11,900 → 約 8,200（−31%） |
| WORKER_PROMPT | 4,582 / 9,922 | 7,310 / 7,366 | 約 3,300 → 約 2,450（−25%） |
| MANUAL_WORKER_PROMPT | 1,671 / 3,535 | 2,660 / 2,686 | 約 1,200 → 約 890（−25%） |
| REVIEW_WORKER_SECTION | 887 / 1,977 | 1,356 / 1,356 | 約 630 → 約 450（−29%） |

- 文字数は増え、トークン数は減る（英語は同じ内容で文字数が日本語の約 1.7 倍）。トークンの目安は #220 の H4 で数えた 1 文字あたりの値
  （`.shared/cost-analysis/h4_counts.json`: 日本語 約 0.715・英語 約 0.334）から出した。後の Main には A3 で足した道具の名前（約 370 文字）も入っている。
- 日本語で答えることの確かめ（`launch.rs` の試験）: `role_prompts_ask_for_japanese_output`（3 つの説明の冒頭 1,000 文字以内に `Write in Japanese` があり、日本語の定型文が残る）、
  `japanese_sections_follow_the_english_role_prompts`（日本語の決まりごと・Project の追加の指示・記憶がこの順に後ろに付く）。
  本物の Main・Epic Agent が日本語で答えるかは、入れた後の会話で確かめる（4 章の手順 3）。

## 2. A3 で足した道具と根拠

form・criterion_add・pr_status・worktree_cleanup・epic_retry・project_cleanup・project_list・task_add・epic_update・epic_reopen・rules。
#220 の集計で Main が呼んだ回数が多く、一覧に無かったもの（form 173・criterion_add 74・pr_status 22・worktree_cleanup 18・epic_retry 13・project_cleanup 12・project_list 11）と、
Epic の管理でよく使うもの。pr_refresh・feature_create・form_withdraw（8〜9 回）は、毎回の文脈に定義が入る分と比べて見送った。Epic Agent の一覧は変えていない（遅延読み込みのまま）。

## 3. D1: Epic Agent のサブエージェントの費用の測り直し

スクリプト `scripts/cost-analysis/subagents.py`（中身の文は読まない。トークン数・要求の数・道具の名前と回数・モデル名・時刻・Epic の番号・prompt の文字数だけ）。
全部の表は `.shared/cost-analysis/d1/tables.md`（git の外）。Project の名前はここでは伏せる（Project A・B・C）。

- 合計 3,191 会話・30,026 要求・$3,063（#220 と一致）。1 会話の費用は中央 $0.80・p90 $1.67・最大 $23.95。書き込みは中央 10.7 万トークン、要求は中央 7。
- **69% は Agent の道具ではなく、Workflow の台本が起こしたサブエージェント**（2,085 会話・$2,115）。1 回の実行で中央 14 件・最大 178 件、同時に最大 32 件。
- **とても偏っている**: 200 件以上を起こした 6 Epic で 68%、上位 15 Epic で 92%。ほぼすべて Project A（$3,008。B $34・C $21）。
- **費用の正体は Read で読んだファイルの中身**: 会話の中で文脈が伸びた分の 93% が Read の結果（1 回で中央 1.3 万トークン）。その書き込みと読み直しで $1,587（52%）。
- 最初に渡す文脈は小さい（中央 1.8 万トークン・prompt の 94% は 1,000 字未満。初回の書き込みは計 $185）。「渡す文脈を絞る」の効き目は小さい。
- 96% が Opus。読むだけの型の Opus が $1,404。同じ要求の数で Sonnet は Opus の 0.49〜0.68 倍。
- 1 応答で並べた数・worktree の隔離・バックグラウンドの有無で、1 件の費用に大きな差は無い。キャッシュの書き直しは $19。出力は $822（27%）。

### 3.1 案内の案（WORKER_PROMPT の「Proceed as you see fit」の下）

| # | 案内 | 見込み |
|---|---|---:|
| 1 | サブエージェントには、まず Grep/Glob や offset/limit 付きの Read で場所を探し、要る範囲だけ読むよう指示する | $480〜$790 |
| 2 | 読むだけの調べ・検索・確認は model: sonnet（Workflow の台本では Sonnet を既定）。設計の判断と難しい書き換えは Opus | $350〜$700 |
| 3 | 10 件ほどを超えて並べる前に 2〜3 件で試してから広げる。関係する件はまとめて 1 エージェントに頼む | $210〜$410 |
| 4 | 多くのエージェントが同じ背景を要るなら、自分で一度読んで短くまとめて渡す | 1 に含む |

重なりを引いて合わせて約 $770（25%）の目安。ただし費用が 1 つの Project の少数の大きな Workflow に集まっているので、効き目はこの使い方が続くかで大きく変わる。
入れるかは Main に相談し、すべて入れた（5 章）。

## 4. 入れてから 1〜2 週間後に効き目を測り直す手順

1. 入れた日（このブランチを取り込み、`just install` で入れ替えて、Main session と Epic Agent を起動し直した日）を `<start>` とする。
   起動し直す前の会話は前の説明のままなので、`<start>` は起動し直した次の日にする。
2. 1〜2 週間後に、#220 と同じスクリプトで測る（出力は git の外の `.shared/cost-analysis/after/`）:

   ```sh
   python3 -I scripts/cost-analysis/analyze.py --projects ~/.ccc2/accounts/max_plan/claude/projects \
     --start <start> --end <end> --out .shared/cost-analysis/after/analysis.json
   python3 -I scripts/cost-analysis/summarize.py .shared/cost-analysis/after/analysis.json > .shared/cost-analysis/after/summary.txt
   python3 -I scripts/cost-analysis/subagents.py --projects ~/.ccc2/accounts/max_plan/claude/projects \
     --start <start> --end <end> --out-dir .shared/cost-analysis/after/d1
   ```

3. 前（`.shared/cost-analysis/summary.txt`・`d1/tables.md`）と比べる。作業の量が違うので、合計ではなく 1 会話・1 回・1 Epic あたりで比べる。

   | 指標（summary.txt の行） | 前 | 目標 |
   |---|---|---|
   | 「Main の ToolSearch: N 回 / 会話 M」の 1 会話あたり | 8.7 回 | 3 回以下 |
   | 「管理の道具だけの応答」÷ Epic の数 | 946 回 ÷ 128 = 7.4 回 | 4 回以下 |
   | 「管理の道具と作業の道具を同じ応答で」の割合 | 28%（373 / 1,319） | 50% 以上 |
   | report_progress・epic_handoff の呼び出し ÷ Epic の数 | 1.8 回・1.6 回 | 1 回前後 |
   | 「知らせのうち、答えの要らない行だけのもの」÷ 日数 | 19 回／日 | 4 回／日以下 |
   | 「知らせ:取り込み（ccc2 の記録）」 | 66 行 | 0 行 |
   | Main の 1 回の system の大きさ（初回の要求の書き込み） | — | 約 3,700 トークン減 |
   | epic_get の「やり取り:連絡/epic」の文字数 ÷ epic_get の回数 | 358 文字 | 120 文字以下 |
   | Main・Epic Agent の費用 ÷ Epic の数 | Main $2.0・Epic Agent $9.4 | 2〜3 割減 |

4. 日本語で答えているかを確かめる: 期間の Main session の会話の返事と、Epic Agent の Task Board への書き込み（task の result・report_done）が日本語かを、
   画面で数件見る（英語が混じっていたら、役割の説明の「Language」の節を強める）。
5. 結果は新しい changelog に書き、目標に届かない指標があれば、その打ち手の文を直す Epic を作る。

## 5. D1 の案内を入れた（相談 #3996）

人間の答えは A（1〜4 をすべて入れる）。WORKER_PROMPT の「Proceed as you see fit」の下に、英語で 5 行を足した（試験 `worker_prompt_guides_subagent_cost`）。
2（Sonnet）には、人間の指示で次の例外をはっきり書いた:

- 実験・評価・測りの条件として決まっているモデル（評価の judge のモデル・比べのために指定したモデルなど）は変えない
- Project の指示・skill・設定でモデルが指定されているものは、それに従う
- Workflow の台本で Sonnet を既定にするのは、読むだけの調べ・検索・確認の役に限る

足した分で WORKER_PROMPT は 7,310 → 8,335 文字（トークンの目安 約 2,450 → 約 2,800。英語化の前の約 3,300 よりは短い）。

### 5.1 D1 の効き目を 1〜2 週間後に測り直す手順

4 章の手順 2 の `subagents.py` の出力（`.shared/cost-analysis/after/d1/tables.md`）を、前（`.shared/cost-analysis/d1/tables.md`）と比べる。
費用は Project A の大きな Workflow に集まるので、合計ではなく 1 会話・1 回あたりで比べ、Project ごとの表も見る。

| 指標（tables.md の表） | 前 | 目標 |
|---|---|---|
| モデルごとの費用の割合（Opus・Sonnet） | Opus 96%・Sonnet 4% | Sonnet 20% 以上 |
| 読むだけの型（Read/Grep/Glob が 5 割以上）の会話のうち Sonnet の割合 | ほぼ 0 | 5 割以上 |
| Read 1 回の文脈の伸び（中央・p90） | 中央 13.3k・p90 27.1k | 中央 8k 以下 |
| Read の伸びの費用の割合 | 52% | 40% 以下 |
| 1 回の Workflow の実行のサブエージェントの数（中央・p90・最大） | 中央 14・p90 55・最大 178 | p90 30 以下 |
| 1 会話の費用（中央・p90） | 中央 $0.80・p90 $1.67 | 中央 $0.60 以下 |

- 案内が守られたかは、モデルの割合と Read の大きさで見る。評価の judge など、例外でモデルを変えないものは Workflow の役ごとに分けられないので、
  Sonnet の割合が目標に届かないときは、まず読むだけの型の会話に絞った割合を見る。
- 目標に届かなければ、案内の文を強める（例: 「Read は 2,000 行まで」など具体的な数を入れる）Epic を作る。
