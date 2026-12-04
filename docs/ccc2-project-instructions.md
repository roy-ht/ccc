# Project の追加の指示

Project ごとに、その Project で起動する Epic Agent にだけ渡す指示（Markdown の文）を書ける。
すべての Project に効く指示はユーザーの設定の `CLAUDE.md` に、一部の Project だけの決まりはここに書く。

## 1. 書く・直す

- 一覧の「＋ Project」（作るとき）か、Project の「編集」（あとから）の欄の **追加の指示** に書いて「作る」「保存」を押す
  （欄の中は Enter で改行・Shift+Enter で保存。欄を選ぶと右下に「⇧↩ 保存・↩ 改行」と出る）
- 保存の場所は Task Board（`~/.ccc2/accounts/<ID>/board.db`）の `projects.instructions`。ほかの Project の設定と同じ所
- 前後の空白は除いて保存する。空にすると何も渡さない。上限は 20,000 文字（毎回の起動で役割の説明に入るので）
- Main session からは書けない（人間が画面で書く）

## 2. Epic Agent への渡し方

- Epic Agent を起動するとき、ccc2 は役割の説明を `--append-system-prompt` で渡している。その後ろに次の節を足す

  ```
  # Project「<名前>」の追加の指示

  人間が ccc2 の Project の設定に書いた、この Project での作業の決まりです。…（食い違うときの扱い）

  <追加の指示の本文>
  ```

- worktree にはファイルを作らない（`CLAUDE.md` などを置かない）。そのため git の変更にも出ない
- 手動の Epic の Epic Agent にも同じように足す。Main session には足さない（Main session は Project をまたいで動くため）
- その Project の Epic Agent にだけ渡る。ほかの Project・Project なしの Epic には渡らない

### 直したとき

- 起動のたびに今の設定から作るので、直すと **次に起動する Epic Agent から効く**: 新しい Epic、やり直す・開き直す、
  ccc2 を起動し直したあとの起こし直し（前の会話を続ける `--resume` のときも、役割の説明は起動のたびに渡し直す）
- **動いている Epic Agent には効かない**（Claude Code は動いている間に役割の説明を変えられない）。ccc2 からは知らせない。
  すぐに効かせたいときは、その Epic Agent に直接言うか、Main session に `epic_instruct` で同じ内容を伝えてもらう

## 3. Main session から見る

- `project_list`: 追加の指示がある Project に、文字数と先頭の 1 行が出る
- `project_focus`: その Project を対象にしたとき、追加の指示の全文が結果に出る（Epic を作る前に中身を知れる）
- `epic_create`: 追加の指示がある Project なら、「追加の指示も Epic Agent に渡る」と添える

## 4. 全体の CLAUDE.md の「`CLAUDE_CONDUCT.md`の管理」の節を移す

### ccc2 と CLAUDE.md の関係（調べた結果）

- ccc2 はアカウントごとに `~/.ccc2/accounts/<ID>/profile/` を正として、エージェント用の設定のディレクトリ
  `~/.ccc2/accounts/<ID>/claude/`（`CLAUDE_CONFIG_DIR`）へ `CLAUDE.md` を写す（`crates/ccc2/src/profile.rs`）
- 写した後に `claude/CLAUDE.md` が書き換えられると、書き換えられた内容を `logs/tampered/` に残してから `profile/` の内容へ戻す
- `CLAUDE.md` の中身は ccc2 が作ったものではない。人間が最初に既存の設定（`~/.claude/CLAUDE.md` など）から `profile/` へ写したもの
  （`ccc2 help` の 3 章）。ccc2 のコードに `CLAUDE_CONDUCT.md` の節を足す・外す処理は無い

### 消す場所

- **`~/.ccc2/accounts/<ID>/profile/CLAUDE.md`**（アカウントごと）の「`CLAUDE_CONDUCT.md`の管理」の節を消す。
  `claude/CLAUDE.md` を直しても `profile/` の内容に戻されるので、`profile/` の方を直す。直すと次に起動するエージェントから効く
- ccc2 の外で使う Claude Code の設定 `~/.claude/CLAUDE.md` にも同じ節があれば、同じく消す（ccc2 は読まない）

### 移す文の案

`CLAUDE_CONDUCT.md` を使う Project の「追加の指示」に、次をそのまま入れる（外側の ```` の囲みは含めない）。

````markdown
## `CLAUDE_CONDUCT.md`の管理
- 常にプロジェクト下に`CLAUDE_CONDUCT.md`を置いてください
- `CLAUDE_CONDUCT.md`はあなたが管理するドキュメントです
- `CLAUDE_CONDUCT.md`には箇条書きでユーザーに指示された遵守事項並びに事後学習であるとあなたが感じた事柄を簡潔に記載します。
- `CLAUDE_CONDUCT.md`を編集する際にはDRY原則を守ること。同じ事を何度も書かない。排他的な内容は必ず上書きし、矛盾を避けること
- `CLAUDE_CONDUCT.md`は100行=100アイテムを超えないこと。100行を超えたら最も重要なアイテムを残して整理すること
- すでに指示された内容は重複して`CLAUDE_CONDUCT.md`に記載する必要はない

例:
```CLAUDE_CONDUCT.md
- 2026-01-01 全てのPythonパッケージはuvで管理する
- 2026-01-02 テストパッケージはpytestを使用する
- コードを保存した後にruff fmtを実行すること
```
````

- Main session は、ユーザーの設定に `CLAUDE_CONDUCT.md` の指示があっても使わず ccc2 の記憶に置く（役割の説明に書いてある）。
  追加の指示は Main session には渡らないので、この扱いは変わらない
