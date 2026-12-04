# Main session に頼んで Project を作る（project_create）

人間が Main session に「Project を作って」と頼んだときだけ、Main session は MCP の道具 `project_create` で Project を作る。
自分の判断では作らない（Main session の役割の説明 `crates/ccc2/src/launch.rs` の MAIN_PROMPT に書いてある）。
画面の「＋ Project」から作る流れはこれまでどおり。

## 指定できる項目

| 引数 | 必須 | 内容 |
|---|---|---|
| `name` | ○ | Project の名前。1〜40 文字、空白と `#` は使えない。大文字・小文字を区別せずに既にある名前は使えない |
| `dir` | ○ | Project のディレクトリ（ローカルの絶対パス） |
| `create_dir` | | `true` ならディレクトリが無いときに作る（すぐ上のディレクトリは要る）。既定 `false` |
| `git_init` | | `true` なら `git init` と最初の空のコミット（「最初のコミット」）をする。既に git の中なら何もしない。既定 `false` |

ほかの設定は画面で作るときと同じ既定値で作る（幹への直接のマージは「許可」、マージの前のテストは空。幹の名前は `main`・`master`・本体の今のブランチの順で決める）。共有するディレクトリ・複製するファイル・「クリーンアップで削除してよい」・追加の指示は空、
マージ済みの Epic の自動クリーンアップは ON にする。直したいときは画面の Project の編集で直す（「クリーンアップで削除してよい」は
`project_cleanup` でも足せる）。作った Project は Main session の対象の Project（`project_focus` と同じ）になる。

## 作らないとき（理由を返す）

先にすべて確かめ、だめならディレクトリも作らずに理由を返す。

- 名前の決まりに合わない・既にある名前と重なる
- 同じディレクトリ（末尾の `/` は区別しない）を既にほかの Project が使っている
- ディレクトリが無い（`create_dir` が無いとき）・すぐ上のディレクトリも無い・ディレクトリでなくファイル
- 場所がおかしい: 絶対パスでない・`.` や `..` を含む・ルート（`/`）やホームそのもの・ccc2 の保存場所（`~/.ccc2`）の中
- `git_init` で git が失敗した（作ったディレクトリは残る。Project は作らない）

## 画面と同じ検査

- 名前・ディレクトリの書き方と重なりは `Board::check_new_project`（`crates/ccc2-board/src/project.rs`）で見る。
  画面の `create_project` と道具の `create_project_by` はどちらもこれを通る
- ローカルのディレクトリの場所は `check_local_dir`（無いディレクトリを作る前は `check_local_dir_place`）で見る。
  画面も Project を作るときにこれを使う（編集で保存するときは、前からある Project を保存できなくならないよう、
  ディレクトリがあるかだけを見る）
- Project は Main session の Task Board（アカウントごとの DB）に作るので、そのアカウントの Project になる。
  情報のレベルの扱いは画面で作ったものと同じ

## 作ったことが分かるように

- `projects.created_by` に作ったものを残す（`human`: 画面で / `main`: Main session が道具で）。前からある Project は `human`
- 画面は Task Board の変化を読み直すので、作った Project はすぐ一覧に出る。そのとき「Main session が Project「…」を作りました」と出し、
  その Project の見出しに「Main session が作成」のタグを付ける
- Main session は、作ったことと画面で設定を直せることを人間に伝える

## リモートの Project

対応しない。`host` を渡すと、画面で作るよう案内する理由を返す。リモートの Project は今は登録だけで実行は未対応のため、
ディレクトリの有無も確かめられない道具からは作らないことにした。
