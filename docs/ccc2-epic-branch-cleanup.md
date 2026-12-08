# 当て先のブランチと、マージが済んだ Epic のブランチの片付け

Epic のブランチがどこから分かれ、どこへマージされるか（当て先のブランチ）と、マージが済んだ後に
Epic のブランチ（`ccc/<アカウントの印>/epic-<番号>`）と worktree を ccc2 が自動で消す決まりをまとめる。
当て先になる幹・フィーチャーブランチの管理と自動のマージは [ccc2-feature-branches.md](ccc2-feature-branches.md)。

## 1. 当て先のブランチ（分岐元とマージ先）

Epic は **当て先のブランチ**（幹かフィーチャーブランチ。`epics.base_branch` に名前で持つ）を 1 つ持つ。これは次のすべてに使う。

- Epic の worktree の分岐元（`base` を省いたとき）
- 閉じた Epic の成果（Change）の自動のマージ先
- マージされたかの判定・自動の片付けの判定（2 章）

### 1.1 決まり方

| Epic の作り方 | 当て先のブランチ |
|---|---|
| 何も指定しない | Project の既定の当て先。無ければ、Epic を作ったときの本体（Project のディレクトリ）で今開いているブランチ |
| `epic_create` / `epic_update` の `feature` に名前を渡す | そのブランチ（幹の名前も可） |
| `base` にブランチの名前を書く | そのブランチ |
| `base=epic:<番号>` | その Epic の当て先を受け継ぐ（分岐元はその Epic のブランチ） |
| 解消の Epic（`base=resolve:<Change>`。自動で起こしたもの・`change_resolve`） | 元の Change の当て先 |
| 載せ替えの直しの Epic（`base=restack:<フィーチャーブランチ>`） | そのフィーチャーブランチの分岐元 |

- 人間が「feat/xxx 上で作業して」などとブランチを指定したら、Main session が `epic_create` の `feature` に渡す
- 幹への直接のマージを禁止した Project では幹を、レビュー待ちのブランチにはレビュー対応（`review_fix`）の Epic のほかを、当てられない（理由を返して断る）
- ccc2 は Epic が作られた直後（数秒以内）に当て先を決めて覚える。その後で人間が本体のブランチを切り替えても、分岐元とマージ先は変わらない
- 本体でブランチを開いていない（detached HEAD）ときは `HEAD` になる。そのときは分岐元は今のコミットで、自動のマージはできない（理由を付けて止める）
- Change は、積んだ Epic の当て先を持つ（`changes.base_branch`）。PR がマージされて後継のブランチへ付け替えたときは、両方とも書き換わる
- 見る場所: `epic_get`、`stack_status`・`feature_list`、画面の Epic の詳細とカード・ブランチの画面

### 1.2 前からある Epic・Change

前のバージョンは、基準のブランチをリポジトリごとに 1 つ持っていた（`board.db` の meta の `stack.base:<リポジトリ>`）。
DB の移行（バージョン 17）で、前からある Change はそのリポジトリの値を、Epic はその Change の値を受け継ぐ。
Change の無い前からある Epic は、ccc2 が起動したときにリポジトリの値を受け継ぐ。
フィーチャーブランチの管理に移ったとき（DB のバージョン 21）に、Epic の当て先の名前から幹とフィーチャーブランチを登録した
（[ccc2-feature-branches.md](ccc2-feature-branches.md) 1.1）。

### 1.3 当て先のブランチが無くなったとき

当て先のブランチが消された場合など、リポジトリに無いときは、黙って壊れずに理由を付けて知らせる。

- マージ: その当て先の Change はマージせず、Main session に 1 度だけ知らせる（対象の Change の番号と、戻し方・やり直し方）。
  ブランチが戻れば、またマージの順番待ちに入る
- 新しい Epic: worktree を作れず、理由を付けて失敗にする
- 直し方: ブランチを戻す（本体のリポジトリで `git branch <ブランチ> <コミット>`）か、Change を取り下げて、今あるブランチに当てた新しい Epic でやり直す

## 2. マージが済んだ Epic のブランチと worktree の自動の片付け

ccc2 は Change を `commit-tree` で積み直してマージするので、Epic のブランチは当て先のブランチの祖先にならない。
人間が履歴を書き換えたり、PR を squash でマージしたりもする。そのため git の祖先関係では「マージ済み」と判定できない。
そこで **Change の状態** で判定して消す。

### 2.1 消すもの・消さないもの

- 消すのは、**自分のアカウント（Task Board）の印** が付いた Epic のブランチ `ccc/<印>/epic-<番号>` と、その Epic の worktree だけ。
  ほかのアカウントの印のブランチには触れない（各アカウントの ccc2 が自分の分を片付ける）
- フィーチャーブランチ・幹は消さない（マージ済み・取り下げになっても、消すのは人間）。前の仕組みで作った PR 用ブランチ（`ccc/<印>/pr-<番号>`）も消さない

### 2.2 消す条件（すべて満たすもの）

1. Project の設定で自動の片付けを切っていない
2. Epic が終わっている（完了・失敗・中止）。Epic Agent が動いていない。完了した Epic は成果を Change として積み終えている
3. その Epic を `base=epic:<番号>` にした、まだ終わっていない Epic が無い
4. その Epic の Change（区切りの Change を含む）がすべて「マージ済み」か「取り下げ」になっている
5. 失われるコミットが無い
   - Change がある Epic: Change に入っていないコミット（区切りの Change の後の途中の成果など）が無い
   - Change の無い Epic（コミットしなかった・中止など）: 当て先のブランチにも、ほかのブランチ・タグにも無いコミットが無い
     （同じ内容のコミットが当て先のブランチにあればよい）
6. 4 が満たされてから（Epic が終わった・Change が最後に変わったときから）**3 日** たった
7. worktree が残っていれば、Epic の後始末と同じ判定で片付けてよい
   - 中に別の worktree（サブエージェントのものなど）が無い
   - コミットされていない変更（変更・追加・削除・未追跡。submodule の中も）が無い
   - 残ったファイルが、共有・複製で置いたもの（共有するディレクトリへのシンボリックリンク・複製した `.env` など）か、
     Project の「クリーンアップで削除してよい」に当たる

1〜4・6 を満たしていて、5・7 で消せないものは、理由を付けて Main session に知らせる（同じ理由では 1 度だけ。急ぎではないので、次の入力に添えて渡す）。

- worktree を消すときは、共有するディレクトリへのシンボリックリンクはリンクだけを消す（リンク先の本来の場所の中身は残る）。
  複製した `.env` は worktree を作るときに写したものなので、一緒に消える（元のファイルは残る）
- Task Board に Epic が無い古いブランチ（別の Task Board の頃のものなど）は、Change の記録が無いので、5 の「Change の無い Epic」と同じ判定で、
  先頭のコミットが 3 日より古く、worktree で開かれていないものだけ消す

### 2.3 いつ見回るか

ccc2 の外の worktree の見回りと同じ時に行う: 起動して 1 分ほど後・その後 1 時間ごと・Epic の worktree の後始末のあと。
起動のときの見回りで、前から溜まっているブランチ・worktree も同じ判定で片付く。

### 2.4 消した後の知らせと戻し方

- 消したブランチの名前と先頭のコミット（とリポジトリ・worktree）を、ccc2 の記録として画面に出す。Epic のやり取りにも残す。
  Main session には知らせない（答えの要らない知らせで Main を動かさないため。`docs/ccc2-quiet-notices.md`）
- 間違って消したときは、本体のリポジトリで次のようにして戻せる（git が使われていないコミットを片付けるまで。目安は 2 週間）

  ```sh
  git branch ccc/<印>/epic-<番号> <先頭のコミット>
  ```

### 2.5 開き直し・やり直しとの関係

| 時点 | 開き直す（`epic_reopen`、完了した Epic） | やり直す（`epic_retry`、失敗・中止した Epic） |
|---|---|---|
| Change がマージされる前 | できる | できる |
| マージされてから 3 日の間 | できる（ブランチから worktree を作り直す。前の Change がマージ済みなら、新しい Change にする） | できる（worktree が残っていれば） |
| 自動で片付けた後 | **できない**（理由と消したときの先頭のコミットを返す） | **できない**（同上） |

片付けた後に続けたいときは、新しい Epic を作る。前の成果が要るなら、2.4 の方法でブランチを戻し、それを `base` にする。
Epic の詳細と `epic_get` に、片付けたことと先頭のコミットが出る。

### 2.6 設定

- Project の作成・編集の欄の「自動クリーンアップ」で OFF にできる（既定は ON）。OFF にした Project の Epic のブランチは、今まで通り残る
- `project_list` に、OFF にしている Project はそのことが出る

## 3. 実装の場所

- 当て先のブランチ: `crates/ccc2/src/stack.rs`（`epic_base_branch`・`change_base`・`check_base`）、`crates/ccc2-board/src/feature.rs`（`epic_target`）、
  `crates/ccc2-board/src/schema.rs`（DB のバージョン 17: `epics.base_branch`・`changes.base_branch`、バージョン 21: フィーチャーブランチ）
- 自動の片付け: `crates/ccc2/src/branch_cleanup.rs`、見回りは `crates/ccc2/src/orchestrator/epics.rs`（`patrol_strays`）、
  `crates/ccc2-board/src/schema.rs`（DB のバージョン 18: `epics.branch_removed`・`projects.auto_cleanup_off`）
