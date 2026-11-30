# フィーチャーブランチと自動のマージ（実装）

Project ごとの幹とフィーチャーブランチの記録、閉じた Epic の成果を当て先へ自動でマージする順番待ち、
PR がマージされた後の載せ替えの作りをまとめる。何をするか（仕様）は `specs/ccc2/feature-branches.md`。

## 1. 表

DB の移行の手順 21・22（`crates/ccc2-board/src/schema.rs`）で足した。画面と人間への説明では、幹を「default ブランチ」、当て先を「対象ブランチ」、`hold` を「自動マージ OFF」、取り下げ（`abandoned`）を「削除」と呼ぶ。

| 表・列 | 中身 |
|---|---|
| `features` | 幹とフィーチャーブランチ。`repo` と `name` の組で 1 つ |
| `features.kind` | `trunk`（幹。Project に 1 つ）/ `feature` |
| `features.state` | `open`（作業中）/ `in_review`（レビュー待ち・凍結）/ `merged`（マージ済み）/ `abandoned`（削除）。幹はいつも `open` |
| `features.parent_id`・`fork_rev` | 分岐元（幹は NULL）と分岐の時点のコミット。載せ替えの起点 |
| `features.pr_rev`・`merged_rev` | PR の時点（レビュー待ちにしたときの先頭）・マージの時点（マージ済みと確定したときの先頭） |
| `features.pr_url`・`pr_number` | 人間か Main session が記録した PR、または ccc2 が作った PR（GitHub 連携を入れた Project だけ ccc2 が PR を読む。`docs/ccc2-github-pr.md`） |
| `features.conflict` | 載せ替えの衝突の印（どのコミット・どのファイルか） |
| `features.merged_hint` | マージされたと気づいたときの先頭（同じ先頭では 2 度確かめない） |
| `features.canceled_from` | 削除したときの元の名前（手順 22。削除で手元のブランチを `canceled/<元の名前>` に付け替える。戻すと消す） |
| `projects.trunk` | 幹の名前 |
| `projects.trunk_merge` | 幹への直接のマージ（1 = 許す。既定 1） |
| `projects.pr_merge_method` | PR のマージの方式（`squash` / `merge` / `rebase`。既定 `squash`） |
| `projects.merge_test` | マージの前のテストのコマンド（空なら流さない） |
| `projects.default_feature` | 使わない（既定の当て先は、レビュー #21 でやめた。列だけ残る） |
| `epics.hold` | 閉じても自動でマージせず、マージの確認待ちにする |
| `epics.review_fix` | レビュー待ちのブランチへのレビュー対応として当てた |
| `changes.blocked` | マージを待っている理由。頭が `未コミットの変更:`・`テストの失敗:`・`その他:` |
| `changes.attempts` | 解消・直しの失敗の回数（自動で直しの Epic を起こすのをやめる判定に使う） |

- Epic の当て先は、今までどおり `epics.base_branch`（名前）で持つ。Change も積んだ Epic の当て先を `changes.base_branch` に持つ
- Change の状態は `stacked`（マージ待ち）・`held`（マージの確認待ち）・`merged`（マージ済み）・`dropped`（取り下げ）
- `bundles` の表と `bundles.mode` の列は残すが、読まない

### 1.1 移行

手順 21 の中で次も行う（SQL だけでできるもの）。

- 終わっていない Bundle（`proposed`・`approved`・`created`・`failed`）を `rejected` にし、理由を `result` に足す
- 終わっていない Change（`stacked`・`bundled`）を `held` にする（前の仕組みでは人間の承認を前提に積まれていたので、勝手にマージしない）
- meta の `features.migrated_notice` を `0` にする

git を読む部分は、ccc2 の起動の処理の `stack::adopt_features`（起動の直後と、その後 1 分ごと）で行う。何度行っても同じ結果になる。

1. 幹の名前が無い Project は、Epic の当て先のうち `main` / `master`、無ければ最も多く使われている名前、
   それも無ければ `features::trunk_name`（`main`・`master`・本体の今のブランチの順）を幹にする
2. 幹でない当て先の名前を、作業中のフィーチャーブランチとして登録する（分岐元は幹、分岐の時点は幹との merge-base）。
   手元に無いブランチは取り下げとして登録する
3. `features.migrated_notice` が `0` なら、結果（Project ごとの幹・登録したブランチ・確認待ちにした Change）を Main session に 1 度知らせて `1` にする。
   手元に残った PR 用ブランチ（`ccc/<board-id>/pr-*`）と統合ツリーの参照は消さない

1 分ごとにも行うのは、Epic が知らない当て先の名前を持ったとき（`epic_create` の `feature` に、まだ管理していないブランチの名前を渡したなど）に拾うため。

## 2. マージの順番待ち

オーケストレーターが数秒ごとに `stack::process_merge_queue` を呼ぶ（`crates/ccc2/src/orchestrator/merges.rs` の `process_merges`）。
状態は `MergeQueue` に持つ（DB には置かない。ccc2 を起動し直すと、待っている印は空から始まる）。

1. 裏で動いていたテストが終わっていれば受け取る。通れば当て先を進め、落ちれば直しの Epic を起こす
2. `stacked` の Change を番号の順に見て、`ready` なものを 1 つずつマージする。同じ（リポジトリ, 当て先）のテストが動いている間は、その当て先の次へは進まない

`ready` の条件:

- 閉じたときの成果（`change_id` が Epic のもの・解消の Epic のもの・開き直した回のもの）は、Epic が完了してから。
  区切りの成果（`change_checkpoint`）は Epic が動いていてもよい
- その Change の解消の Epic（`base=resolve:<Change>`）が動いていない。閉じていても、成果をまだ Change に記録していなければ待つ（`needs_change`。順番待ちは成果の記録より先に回るので、待たないと古い中身で試して衝突する）
- `base=epic:<番号>` の Epic の成果は、元の Epic の片付いていない Change が無くなってから
- 当て先のフィーチャーブランチに載せ替えの衝突の印が無い

`ready` でも次のときは飛ばす。

- 衝突の印がある Change は、当て先の先頭と終わった解消の Epic の数の組（`conflict_seen`）が前に試したときと同じなら試さない
- `blocked` が `テストの失敗:` で始まる Change は、直しの Epic を待つ（直して記録が更新されると理由が消える）
- `blocked` が `未コミットの変更:` で始まる Change は、前に試してから 1 分たつまで試さない（`dirty_at`）

`merge_one` の流れ:

1. 当て先が `HEAD`・無い・取り下げかマージ済みなら、理由を `blocked` に書いて知らせる。
   直接のマージを許さない Project で当て先が幹なら、`held` にする
2. `Repo::prepare_merge` で当て先の今の先頭の上に積み直す（参照は動かさない）。衝突したら印を付け、直しの Epic を起こす
   積み直しの起点は Change の分岐の時点（`base_rev`）だが、Epic のブランチが当て先を取り込んで実際の分かれ目
   （`git merge-base <当て先> <先頭>`）が先へ進んでいれば、進んだ方を使う（`Repo::change_base`。ふつうの `git merge` と同じ判定。
   取り込みの済んだ所を衝突と見誤らない）。載せ替え・中身が入ったかの判定（`is_merged_into`）も同じ起点を使う
   Epic のブランチのマージの commit は第 1 親からの差分を積むが、ほかのブランチ（PR のブランチへの main など）を
   取り込んだ側の親は、積み直したコミットの親として残す（`Repo::imported_parents`。1 つにまとめて積むときも同じ）。
   残さないのは、すでに当て先の祖先にある親（当て先の取り込み）と、`ccc/` のブランチからしかたどれない親
   （競合の解消の Epic が合わせた元の Change。ただしその側で取り込んだほかのブランチは残す）。載せ替えも同じ
3. 積み直した結果が今の先頭と同じなら、中身はすでに入っていたとしてマージ済みにする
4. テストが無ければ `advance`。あれば裏のスレッドで `Repo::run_check` を流し、`blocked` を「マージの前のテストを流しています」にする
5. `advance` は `Repo::advance_branch` で当て先を fast-forward で進める（マージの commit は作らない）。
   当て先を開いている作業ディレクトリがあれば、未コミットの変更が無いときだけ `git merge --ff-only` で一緒に進める。
   未コミットの変更（上書きされる管理外のファイルを含む）があれば `未コミットの変更:` にして待つ（知らせるのは 1 度だけ）。
   途中で当て先が動いていたら何もせず、次の呼び出しで積み直しからやり直す

マージの前のテスト（`run_check`）:

- 積み直した結果を `<worktrees>/checks/change-<番号>` に detached の一時の worktree として取り出し、共有するディレクトリと複製するファイルを置いてから流す。終わったら消す
- コマンドは空白で区切って、シェルを介さずに動かす。標準入力は閉じる。30 分で止めて失敗とする。出力の末尾 40 行を直しの Epic の目的に入れる

ccc2 の外で当て先に入った Change（人間が手でマージしたなど）は、1 分ごとの `stack::refresh_merged` でマージ済みにする。

## 3. 直しの Epic

自動で起こす直しの Epic は `base` の頭で見分ける（`stack::resolves_change`・`stack::restack_fix_of`）。

| base | 起こすとき | worktree | 閉じたとき |
|---|---|---|---|
| `resolve:<Change>` | マージで衝突した・マージの前のテストが落ちた | 当て先の今の先頭から作り、元の Change を `git merge` する途中にする | 同じ `change_id` で Change を記録し直し、順番待ちに戻す |
| `restack:<フィーチャーブランチ>` | 載せ替えで衝突した | 分岐元の今の先頭から作り、分岐の時点より後のコミットを `git cherry-pick` する途中にする | `features::finish_restack_fix` がフィーチャーブランチを結果に動かし、印を消して、子を載せ替える。成果は Change にしない |

- 起こすのは `features::start_change_fix`・`start_restack_fix`。同じ base の直しの Epic が動いていれば起こさない
- 同じ base の失敗・中止した直しの Epic の数と `changes.attempts` の和が `FIX_LIMIT`（2）に達したら、自動では起こさず、Main session に知らせて人間の判断を待つ。
  `attempts` は、直しの Epic が完了した後にまたテストが落ちたときに 1 足す。Main session の `change_resolve` は上限を見ない
- 載せ替えの直しの元の先頭は meta の `features.restack_from:<番号>` に「分岐の時点 先頭」の形で置く。閉じたときにフィーチャーブランチがその先頭から動いていれば、結果に動かさずに断る
- 載せ替えの直しの worktree で積むのは first-parent のコミットだけ（`Repo::start_cherry_pick`）。フィーチャーブランチに
  マージの commit があれば、`git cherry-pick -m 1 --empty=drop` で第 1 親からの差分として積み、取り込んだ側の commit は
  1 つずつ積まない（積むと空になる当て先の取り込みは落とす）。マージの commit が無いブランチは今までどおり `fork..head` を積む。
  閉じるときに `Repo::restore_imported_parents` が、元のマージの commit を積んだコミット（作者・日時・説明で見分ける）を
  作り直して取り込んだ側の親を足す（選び方は `imported_parents` と同じ。見分けられなければ先頭に足す）

## 4. 載せ替え

`features::restack`（`crates/ccc2-mcp/src/features.rs`）が、フィーチャーブランチを分岐元の今の先頭の上に載せ替え、うまくいけば子（孫）もたどって載せ替える。

- 頼みは meta の `features.restack:<番号>` に置き、オーケストレーターが `process_merges` で行う。
  頼むのは `feature_restack`・画面の「<分岐元> の最新を取り込む」と、マージ済みと確定したとき（`confirm_merged`。手元の分岐元にマージの内容が入っているときだけ）
- git の操作は `Repo::restack_branch(branch, fork, onto, backup)`（`crates/ccc2-stack/src/lib.rs`）。
  `git rebase --onto <onto> <fork> <branch>` と同じ結果を、作業ディレクトリを使わずに `merge-tree` と `commit-tree` で作る（積み方はマージと同じ `replay`）
  - 分岐の時点と分岐元の先頭が同じなら何もしない
  - 積めたら、古い先頭を `refs/ccc/<board-id>/restack/<名前>/<時刻（ミリ秒）>` に残してから、ブランチを古い値を確かめて書き換える。
    ブランチを開いている作業ディレクトリがあれば、未コミットの変更が無いときだけ `git reset --keep` で一緒に動かす
  - 未コミットの変更があれば何も変えずに待つ（1 度だけ知らせ、頼みを残して次の呼び出しで試し直す）
  - 衝突したら何も変えずに `features.conflict` に印を付け、`restack:` の直しの Epic を起こす
- 載せ替えたら分岐の時点を分岐元の今の先頭にする。レビュー待ちのブランチなら、push し直し（force push）が要ることを知らせる。ccc2 は push しない

マージ済みと確定したとき（`features::confirm_merged`）は、マージの時点を記録し、子の分岐元をマージされたブランチの分岐元に付け替え（分岐の時点はそのまま）、
残っている Epic・Change の当て先を後継（`successor`、無ければ子が 1 つならその子）へ付け替える（`Board::retarget`）。

## 5. マージされたことの検知

`features::detect_merged` を 1 分ごとに呼ぶ（`orchestrator/merges.rs` の `check_merged`）。

- 作業中・レビュー待ちのフィーチャーブランチ（分岐してから中身を積んだもの。先頭が分岐の時点と同じものは見ない）ごとに `Repo::branch_merged_into(<分岐元>, <名前>)` を見る。次の順に、どれかに当たれば入ったとみなす
  1. 先頭が分岐元の祖先
  2. ブランチだけにあるコミットすべてと同じ内容のコミットが分岐元にある（`git cherry`）
  3. ブランチを分岐元に合わせても分岐元が変わらない（squash）
  4. ブランチだけにあるコミットすべてに `Ccc-Change` trailer があり、その ID が分岐元のコミットの説明にある
- 当たれば `merged_hint` に今の先頭を入れ、`confirm_merged`（by=`ccc`）で**自動で確定**する（子の載せ替えの頼み・後継への付け替え。Main session と画面に知らせる）
- 後継が決まらない（残っている Epic・Change があって子が 1 つでない）と `confirm_merged` が断るので、確定せずに理由を付けて 1 度だけ知らせる。
  画面の「マージを確定…」か `feature_update(state=merged, successor=…)` で確定する
- 手元のブランチだけを見る（fetch しない）

## 6. 通知

前の Bundle の通知の種類の名前（保存する値）はそのままで、意味を変えた（通知の設定を引き継ぐため）。

| 保存する値 | 意味 | 拾う元 |
|---|---|---|
| `bundle_proposed` | マージの確認待ち | `held` の Change（台帳の key は `held:change:<番号>`。`held` でなくなれば片付く） |
| `bundle_done` | マージの完了 | ccc2 が書いた Change の結果の報告 |
| `bundle_failed` | マージの失敗（止まっている） | ccc2 が書いた Change の判断待ちのうち、`blocked` があるもの |

衝突は今までどおり Change の衝突の印から拾う。macOS の通知の tag の種類は `change`。

## 6.1 アカウントをまたいだ共有（Epic #118）

仕様は `specs/ccc2/feature-branches.md` 12 章。

- 印: `<git-common-dir>/.ccc2/shared.json`（`ccc2_stack::SharedFile`。`branches.default` と `branches.items`）。ロック: `.ccc2/lock`（`Repo::lock`。flock。同じスレッドの中では重ねて取れる）。
  印とロックを 1 つのディレクトリにまとめ、ロックを印のファイルにかけないのは、印を一時ファイルから rename で置き換えるため
- `ccc2_mcp::shared::with_shared(board, project, op)`: ロック → 印を読んで board.db を合わせる（`sync_in`。直したら Main に知らせる）→ `op` → board.db を印に書き戻す（`sync_out`）。
  同じスレッドで重ねて呼ぶと、外側の中なので `op` だけを行う（中で読み直すと、外側の操作の途中の記録を印で戻してしまうため）
- `features.rs` の公開の操作（`create_feature`・`mark_in_review`・`mark_open`・`abandon`・`restore`・`confirm_merged`・`restack`・`finish_restack_fix`・`set_pr`・`reparent`・`forget`・`migrate`）は、本体（`*_inner`）を `with_shared` で包む。
  `detect_merged` はブランチごとに包む。`adopt_features` は Project ごとに包む（起動・1 分ごとの取り込み）
- **印の外で木の項目（名前・種類・分岐元・分岐の時点・状態・PR の番号・default）を書き換えないこと**。次の見回りで印の値に戻される。
  画面の Project の編集（default）・GitHub 連携の PR の番号の記録も `with_shared` / `features::set_pr` を通す
- 載せ替えの衝突（`features.conflict`）は Board ごとの記録。自分の衝突は印の `restack_by` に自分の board-id として書き、ほかの Board の `restack_by` は
  `shared::OTHER_FIX` で始まる文を自分の `conflict` に入れる（それで、載せ替え・マージの順番待ちが止まる）
- マージ（`stack::merge_one`）は `prepare_merge` 〜 `advance` を `Repo::lock` の中で行う。テストの後の `advance` もロックの中。取れなければ次の呼び出しでやり直す
- 木を直す: `features::reparent`・`features::forget`（`Board::delete_feature`）・`features::migrate`（`MigrateStep`）・`features::detect_contained`（meta `features.contained:<番号>` に知らせた先頭）。
  古い default の記録は meta `features.stale_trunk:<番号>` で 1 度だけ知らせる。画面は `ui/app/changes.rs` の `FeatureAsk::Reparent`・`FeatureAsk::Forget`
- テスト: `crates/ccc2-mcp/src/shared_tests.rs`（2 つの Board で同じ木・印に Epic の中身が無い・登録を外す・付け替え・移行・restack_by）、
  `stack::tests::two_accounts_merge_into_the_same_feature_branch`、`ccc2-stack` の `shared::tests`

## 7. どこにコードがあるか

| 場所 | 中身 |
|---|---|
| `crates/ccc2-board/src/feature.rs` | フィーチャーブランチの記録・Epic をどこに当ててよいかの判定（`epic_target`）・付け替え（`retarget`） |
| `crates/ccc2-board/src/schema.rs` | 移行の手順 21 |
| `crates/ccc2-mcp/src/shared.rs`・`crates/ccc2-stack/src/shared.rs` | アカウント共通の印（6.1） |
| `crates/ccc2-mcp/src/features.rs` | 作る・状態を変える・マージ済みと確定する・載せ替え・直しの Epic・検知（道具・画面・オーケストレーターで共通） |
| `crates/ccc2-mcp/src/tools/` | `feature_list`・`feature_create`・`feature_update`・`feature_restack`・`merge_approve`・`stack_status` など |
| `crates/ccc2/src/stack.rs` | `process_merge_queue`・`register_change`・`adopt_features`・直しの Epic の worktree（`prepare_worktree`） |
| `crates/ccc2/src/orchestrator/merges.rs` | 順番待ち・載せ替えの頼み・検知を呼ぶ間隔 |
| `crates/ccc2-stack/src/lib.rs` | `prepare_merge`・`advance_branch`・`restack_branch`・`run_check`・`branch_merged_into` |
| `crates/ccc2/src/launch.rs` | Main session の指示の文（MAIN_PROMPT の「Task Board」「フィーチャーブランチ」の節） |

## 付記: 削除と戻す

- `features::abandon`: 当たっている終わっていない Epic・片付いていない Change があれば断る。手元のブランチを `git branch -m` で
  `canceled/<元の名前>`（重なれば `-2`・`-3`…）に付け替え、記録の名前も変えて `canceled_from` に元の名前を残し、状態を `abandoned` にする
- `features::restore`（Main の `feature_update(state=open)`。削除したブランチだけ）: 元の名前がほかの記録・手元のブランチで使われていれば断る。
  名前を戻し、`canceled_from` を消して作業中にする
- 凍結（`in_review`）への切り替え（`features::mark_in_review`）は、画面と道具からは呼べない。GitHub 連携で、ccc2 が PR を作ったときに呼ぶ
  （`crates/ccc2/src/github/mod.rs` の `Hub::create_pr`。画面の「PR にする」・Main session の `pr_create` から。`docs/ccc2-github-pr.md` 5 章）
