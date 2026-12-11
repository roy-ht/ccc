# profile の設定画面での管理と、常用しない skill を呼んだときだけ使う仕組み（設計。Epic #269）

ccc2 が管理するアカウントの profile（`~/.ccc2/accounts/<ID>/profile/`）の CLAUDE.md・rules/・skills/ を設定画面で扱えるようにし、
ふだん使わない skill の説明を毎回読み込ませない仕組みの設計。実装の進み具合は 10 章。

## 0. 結論（人間の判断 F270 を反映した設計）

| 決めること | 決まったこと・推し | 状態 |
|---|---|---|
| D1 常用しない skill の呼び方 | ccc2 の入力欄の上の「skill」ボタン（今呼び出せる skill すべての一覧。Epic #272 で「/skill:」の候補の表示は外した）。呼んだときだけの skill は ccc2 が「読み先」を入力に差し込む。送る文の「/skill:名前」の置き換えは残す | 決まり（F270・Epic #272） |
| D2 skill の置き場所 | 自作の skill は claude-plugins の plugin にする。profile/skills/ は移した後に空にする | 決まり（F270） |
| D3 plugin ごとの読み込み方 | 設定画面で plugin ごとに選ぶ。新しく入れたときの既定は、skill だけの plugin は「呼んだときだけ」、hooks・MCP・command・agent のある plugin と今入っている plugin は「常に読み込む」（5.2） | 決まり（F271） |
| D4 CLAUDE.md・rules | **管理の画面は決まりごとに 1 つにまとめる**。渡す先に「すべて（サブエージェントにも）」を足し、その印の決まりごとだけ ccc2 が `claude/rules/` に書き出す（3 章）。CLAUDE.md・rules を直接編集する画面は作らない。禁止は settings.json の deny にも寄せる | 決まり（F271） |
| D4-2 「日本語の使い方」「行動規範」 | 決まりごとに移す（F270）。渡す先は「すべて」にすると、サブエージェントにも効く | 決まり（F270） |
| D5 実装の順 | ① profile の skill の `skillOverrides` を画面で選ぶ → ② 決まりごとの「すべて」と移す手順 → ③ 読み込み方と /skill:・ボタン。④ 自作の skill を claude-plugins へ移すのは別の Epic | 決まり（F270・F271） |
| ネットワークのコマンドの deny | 足さない。文の決まりのままにし、人間が許したときは使える（F271） | 決まり（F271） |

## 1. 今の形

- profile が正。エージェントを起動する前に、ccc2 が `claude/`（`CLAUDE_CONFIG_DIR`）へ写す（`crates/ccc2/src/profile.rs`）。
  写すのは `CLAUDE.md` と `rules/`・`skills/`・`agents/`・`commands/`・`output-styles/`。`settings.json` は ccc2 が手を加えて書く
  （statusLine・設定への書き込みを禁じる deny）。`claude/` の書き換えは 30 秒以内に戻す
- 設定画面でできるのは「claude の設定（profile）を開く」（Finder で開く）だけ。中身は人間がファイルを直接置いて編集する（`docs/ccc2-guide.md` 2 章）
- plugin は別の流れ（`docs/ccc2-plugins.md`）: 登録一覧 `~/.ccc2/plugins/catalog.json`・本体 `~/.ccc2/plugins/imported/…`・
  アカウントの有効リスト `profile/plugins.json`（出す先 main / worker / both）・`--plugin-dir` で渡す写し（`plugins/<main|worker>/<世代>/…`）。
  追加・更新・解除は Main session の依頼 → 人間の承認
- ccc2 の「決まりごと」（設定 → 決まりごと・記憶）: アカウント共通（c<n>。渡す先 Main・Epic Agent・両方）とアカウントごと（a<n>）。
  `--append-system-prompt` で渡し、変えると動いているエージェントに [ccc] の知らせで伝える
- `profile/mcp.json` は `--mcp-config`（または gateway の `ccc2-<ID>` plugin）。この設計では変えない
- max_plan の今の量（Epic の目的の数値）: 自作などの skill 10 個の説明で約 7.2KB。CLAUDE.md（1,417 バイト）と rules/base_policy.md（705 バイト）

## 2. Claude Code の読み込み方（確かめた結果）

claude 2.1.341 で確かめた。方法は 2 つ:

- 実行ファイルの中の設定の説明の文（`strings`）
- 偽の API（127.0.0.1 だけ）に届いた要求の全文。`scripts/skill-trial/trial.py`・`memory_trial.py`。skill の名前・中身はすべて架空

### 2.1 skill の一覧

- 一覧は最初の会話の中（system-reminder）に「The following skills are available for use with the Skill tool:」と、
  1 行に 1 つずつ「- 名前: 説明」で入る。**サブエージェントの要求にも入る**（サブエージェントを使うたびに同じ量がかかる）
- 設定 `skillOverrides`（説明の文: *Per-skill listing overrides keyed by skill name. "name-only" lists the skill without its description;
  "user-invocable-only" hides it from the model but keeps /name; "off" hides it from both. Absent = on.*）

| 試し | 一覧 | モデルが Skill で呼ぶ | 人間の `/名前` |
|---|---|---|---|
| 指定なし（profile の skill） | 「- 名前: 説明」 | 呼べる | 使える |
| `"name-only"` | 「- 名前」だけ | **呼べる**（本文と「Base directory for this skill: …」が入る） | 使える |
| `"user-invocable-only"` | 出ない | 呼べない（`disabled for model invocation in skillOverrides settings`） | 使える（本文が入った） |
| `"off"` | 出ない | 呼べない | （出ない） |
| frontmatter `disable-model-invocation: true` | 出ない | 呼べない（「人間に /名前 を頼め」と返る） | 使える |
| **plugin の skill**（`--plugin-dir`）に `skillOverrides` | **効かない**（キーが「名前」でも「plugin:名前」でも説明が出る） | ― | ― |
| plugin の SKILL.md の description を「-」にする | 「- acme-tools:pone: -」 | 呼べる | ― |
| plugin の SKILL.md に description が無い | 出ない | 呼べた（文書に無い振る舞い。頼らない） | ― |

- そのほかの設定: `skillListingMaxDescChars`（1 つの説明の上限。既定 1536 文字）・`skillListingBudgetFraction`
  （一覧に使うのはコンテキストの何割か。既定 0.01。超えると説明を短くする）・`disableBundledSkills`（Claude Code に付属の skill）
- ccc2 は profile/settings.json の `skillOverrides` をそのまま `claude/settings.json` に写す（`settings_json` は statusLine と deny だけを足す）。
  つまり **profile の skill は、今でも settings.json に書けば name-only にできる**

### 2.2 CLAUDE.md・rules・決まりごと（`memory_trial.py`・`memory_trial2.py`）

| 置き場所 | 入る所 | 本筋（Main・Epic Agent） | サブエージェント |
|---|---|---|---|
| `CLAUDE.md`（`CLAUDE_CONFIG_DIR` の下。アカウントの分） | 会話の最初（messages） | 入る | **入る** |
| `rules/*.md`（同じく。`paths` の指定なし） | 会話の最初 | 入る | **入る** |
| `rules/*.md`（frontmatter に `paths`） | 最初には入らない（合うファイルを扱うときだけ） | ― | ― |
| プロジェクトの `CLAUDE.md`（作業ディレクトリ） | 会話の最初 | 入る | **入る** |
| プロジェクトの `.claude/rules/*.md` | 会話の最初 | 入る | **入る** |
| `--append-system-prompt`（ccc2 の役割の説明・決まりごと・Project の追加の指示） | system | 入る | **入らない** |
| 会話の途中で `rules/` に書き足したもの | ― | 次の要求にも**入らない** | 後から起こしたサブエージェントにも**入らない** |

- どれも毎回の要求に入る（キャッシュは効く）。量はどこに置いても同じで、違いは「どこまで届くか」「渡す先を分けられるか」「いつ効くか」
- CLAUDE.md・rules は、セッションを始めるときに読んだものを使い続ける（`-p` で確かめた。TUI でも同じかは確かめていない）
- サブエージェントの system は、サブエージェントの種類ごとの説明に置き換わる。そのため ccc2 が注入する文は届かない

## 3. CLAUDE.md・rules の管理（決まりごとに 1 つにまとめる）

### 3.1 問い (5) への答え: 決まりごとの「両方」はサブエージェントに届くか

**届かない。** 渡す先の「両方」は「Main session と Epic Agent の両方」という意味。
決まりごとは、ccc2 が Main・Epic Agent を起動するときに system（`--append-system-prompt`）へ入れる。
Main や Epic Agent が起こしたサブエージェント（Agent の道具。調べ物・レビューなどを任せる相手）は、
system が自分用の説明に置き換わるので、決まりごとを受け取らない。
偽の API で確かめると、本筋の要求には目印の文があり、サブエージェントの要求には無かった（2.2）。
CLAUDE.md と rules/ は、本筋とサブエージェントの両方に入っていた。

### 3.2 設計: 渡す先に「すべて（サブエージェントにも）」を足す

比べた案: ① profile のファイルを設定画面で編集する ② 決まりごとに移す（今の渡す先だけ） ③ 分ける（1 回目の推し）。
① は渡す先を分けられず、② はサブエージェントに届かない。③ は管理の画面が 2 つになる。
そこで人間の案（F270 の (6)）に従い、② に「すべて」を足して、サブエージェントに届ける分だけファイルに書き出す。

```text
決まりごと（アカウント共通 c<n>・アカウントごと a<n>）
  渡す先: [Main] [Epic Agent] [両方] [すべて（サブエージェントにも）]
            └── system に注入（今のまま）──┘   └ claude/rules/ に書き出す
```

| 渡す先 | 届く所 | 渡し方 | 変えたときに効くまで |
|---|---|---|---|
| Main・Epic Agent・両方（今のまま） | 選んだ本筋だけ | `--append-system-prompt` | 動いているものへ [ccc] の知らせ（今のまま）。次の起動から system にも入る |
| **すべて**（新しい） | Main・Epic Agent・その全部のサブエージェント | ccc2 が `claude/rules/ccc2-rules.md` に書き出す。**system には入れない**（二重にしない） | 次に起動するエージェントから。動いている Main・Epic Agent へは今と同じく [ccc] の知らせで伝える（その会話のサブエージェントには、起動し直すまで届かない。2.2） |

- 書き出す先を `CLAUDE.md` でなく `rules/ccc2-rules.md` にするのは、移している間に profile の CLAUDE.md と同じファイルを取り合わないため。
  `paths` の無い rules は CLAUDE.md と同じく最初に入る（2.2）
- 書き出すファイルの頭に「ccc2 の決まりごと（設定画面で直す）。ほかの指示より優先する」と書く（今の注入の文の前置きと同じ意味を保つ）
- `claude/` は ccc2 が配る場所なので、書き出しは今の配り方（`profile.rs` の `sync`）に入れる。書き換えられたら今と同じく戻す
- アカウント共通（c<n>）の「すべて」は全アカウントの `claude/rules/` に、アカウントごと（a<n>）は そのアカウントだけに書く
- **Main だけ・Epic Agent だけの決まりごとは、ファイルには書けない**（Main と Epic Agent は同じ `claude/` を使うため）。今の注入のままにする
- 「両方」と「すべて」の違いは、画面の渡す先の説明に 1 行で出す（「すべて: サブエージェントにも効く。変えると次の起動から」）
- `profile/rules/ccc2-rules.md` という名前は ccc2 が使うので、profile に同じ名前があれば配らずに画面で知らせる

### 3.3 Claude Code の CLAUDE.md・rules の仕組みとの関係

| 層 | 置き場所 | 誰が書く | この設計で |
|---|---|---|---|
| アカウント（Claude Code の「ユーザー」の層） | `claude/CLAUDE.md`・`claude/rules/` | ccc2（profile から写す・決まりごとの「すべて」を書き出す） | 管理は決まりごとの画面だけにする。profile/CLAUDE.md・profile/rules/ は移した後に空にする |
| プロジェクト | リポジトリの `CLAUDE.md`・`.claude/rules/`・`CLAUDE.local.md` | リポジトリの持ち主 | 変えない（ccc2 は触らない）。Epic Agent・サブエージェントにも入る（2.2） |
| ccc2 の Project の追加の指示 | ccc2 の Project の設定 | 人間（ccc2 の画面） | 変えない（Epic Agent の system に注入。サブエージェントには届かない） |
| 決まりごと（Main・Epic Agent・両方） | ccc2 の設定 | 人間（ccc2 の画面） | 今のまま |

- 決まりごとの「すべて」は、Claude Code から見ると「ユーザーの層の rules」になる。プロジェクトの CLAUDE.md と食い違うときの扱いは
  Claude Code が決める（どちらも会話の最初に並ぶ）。強く守らせたいものは、文ではなく settings.json の deny にする
- Project の追加の指示をサブエージェントにも届けたいときは、同じ考えで Project ごとの「すべて」を作れるが、
  worktree にファイルを置くことになるので、この設計には入れない（必要なら別に相談する）

### 3.4 今の profile の CLAUDE.md・rules/ を決まりごとへ移す手順

画面の「profile の CLAUDE.md・rules を移す」で行う。ccc2 が見出しごとに区切って決まりごとの候補にし、人間が渡す先と文を直して保存する。
保存したものは profile から消す（消す前の写しを `logs/` に残す）。移し方の案（中身の例は max_plan のもの）:

| 今の中身 | 移す先 | 渡す先 | 備考 |
|---|---|---|---|
| CLAUDE.md「行動規範」（3 行） | アカウントごとの決まりごと 1 件 | すべて | 「全てのドキュメントは日本語」は共通の c4（人間には日本語で話す）と重なる所を寄せる |
| CLAUDE.md「日本語の使い方」（O07 の 8 行） | 決まりごと 1 件（8 行のまとまりのまま） | すべて（D4-2） | 共通の c5（「版」でなく「バージョン」）と同じ種類なので、c5 と並べる。共通にするかアカウントごとにするかは移すときに選ぶ |
| base_policy「Secret Policy」 | 決まりごと 1 件 + settings.json の deny | すべて | `Read(**/.env*)`・`Read(**/*credential*)` などは既に deny にある |
| base_policy「Read Policy」（.env を読まない） | deny だけで足りる（`Read(**/.env*)` がある） | ― | 文は Secret Policy に 1 行で残す |
| base_policy「Command Policy」 | 決まりごと 1 件 | すべて | `sudo`・`chmod`・`env`・`printenv` は deny にある。ネットワークのコマンドは deny に足さず、文の決まりのままにする（人間が許したときは使える。F271） |
| base_policy「Action Policy」（AskUserQuestion・EnterPlanMode） | 決まりごと 1 件 | **Main** | Epic Agent は ask で相談する決まりがあり、ぶつかるため |

- settings.json の deny は、この設計では今のとおり profile/settings.json に人間が書く（設定画面で settings.json を編集する画面は範囲の外）
- 移した後は、profile/CLAUDE.md と profile/rules/ が空になる。ccc2 は、profile に置いたものがあれば引き続き配るが、画面に「決まりごとに移してください」と出す

## 4. 常用しない skill を、必要なときだけ使う

### 4.1 候補

- **A 探して読む skill**: 短い説明の skill（例「skill-finder: 人間が skill の名前を言ったら置き場所から SKILL.md を探して読む」）を 1 つだけ一覧に出す。
  ほかの skill は一覧に出さない。人間の希望は A の考え方で、さらに A そのものも一覧から外したい
- **B plugin の入れ外し**: 常用しない skill を plugin にし、設定画面でアカウント（main / worker）ごとに入れたり外したりする
- **C 名前だけ（name-only）**: 一覧に名前だけ出す。profile の skill は `skillOverrides`、plugin の skill は ccc2 が写しの SKILL.md の description を短くする
- **D ccc2 の合言葉「/skill:名前」（推し）**: ccc2 の入力欄で「/skill:」と打つと、ccc2 が skill の名前をインクリメンタルサーチで出す。
  選ぶと、ccc2 がその skill の読み先を入力に差し込む。claude の一覧には何も出さない
- **E 入力欄のそばの「skill」ボタン（推し。D と同じもの）**: 押すと D と同じ選び方の画面を開き、同じものを差し込む。D と E は入口が違うだけなので、両方作る

### 4.2 比べる

| 点 | A 探して読む skill | B plugin の入れ外し | C 名前だけ | D・E ccc2 が差し込む |
|---|---|---|---|---|
| 毎回読み込まれる量（max_plan の 10 個） | 1 行（約 150 バイト）。サブエージェントにも入る | 外したものは 0。入れているものは全文 | 約 20 バイト × 個数（約 200 バイト）。サブエージェントにも入る | **0** |
| 使うときに読み込まれる量 | SKILL.md を探す道具の呼び出し + 本文 | 本文 | 本文 | 差し込む 1〜2 行（約 200 バイト）+ 本文 |
| 人間の手間 | 名前を言う | 使う前に画面で入れて、起動し直す（写しは起動のときに決まる） | 名前を言う | 「/skill:」か ボタンで選ぶ |
| 補助のファイル（scripts など） | 置き場所を Read できる必要がある。基点のディレクトリをモデルが自分で決める | Claude Code の仕組みのまま | Claude Code の仕組みのまま（Base directory が入る） | 差し込む文に基点のディレクトリを書く。置き場所を読み・動かせる権限を ccc2 が足す（4.4） |
| Main と Epic Agent | 両方（一覧はアカウントで同じ） | 出す先（main / worker）で分けられる | 両方 | 両方。Epic Agent へは 4.3 の形 |
| frontmatter の機能（allowed-tools・model・`context: fork`・hooks・`$ARGUMENTS`） | 効かない | 効く | 効く | 効かない（今の自作の 10 個はどれも使っていない） |
| Claude Code の「/」とぶつかるか | ぶつからない | ぶつからない | ぶつからない | ccc2 が送る前に置き換えるので claude には届かない。ただし plugin の名前が「skill」だと、その plugin の `/skill:…` と同じ形になる → ccc2 は「skill」という名前の plugin を受け付けない |

C は「モデルが名前を見て自分で選べる」のが長所だが、人間は 0 を望んでいるので D・E を推す。
C は D・E の補い（plugin に hooks があり「呼んだときだけ」にできないものなど）として、plugin ごとの設定に残す（5.2）。

### 4.3 D・E の動き

（Epic #272 で改めた。人間の判断: 「/skill:」と打ったときの候補の表示は要らない。「skill」ボタンは、今呼び出せる skill すべての一覧にする）

1. 人間が入力欄の上の行の「skill」ボタンを押す（Main の欄・Epic Agent の欄・「担当の Epic Agent に指示」の欄。ボタンは「〜の話題として送信します」の案内の右、「訂正」「送信」と並ぶ）
2. 一覧を出す: その欄から渡る先（Main／Epic Agent）で今呼び出せる skill。並びは profile → 束に入る plugin → 呼んだときだけ の順
   - profile/skills の skill（「出さない」は除く）
   - plugin の skill（常に読み込む・名前だけ。束を作るときと同じ選び `bundle::pick`）
   - plugin の skill（呼んだときだけ）
3. 選ぶと、入力欄に次の形を入れる（送る前に人間が見られる）:

   | 種類 | Main・Epic Agent の欄 | 「担当の Epic Agent に指示」の欄 |
   |---|---|---|
   | profile（説明も出す・名前だけ） | 先頭に `/名前 `（先頭に別の `/名前` があれば入れ替える） | 末尾に「skill `名前` を使う。」 |
   | profile（人間の /名前 だけ） | 先頭に `/名前 ` | 一覧に出さない（モデルからは呼べないため） |
   | plugin（常に読み込む・名前だけ） | 先頭に `/plugin:名前 ` | 末尾に「skill `plugin:名前` を使う。」 |
   | plugin（呼んだときだけ） | 末尾に SKILL.md の読み先の文（下） | 同じ |

   claude の `/名前` は文の先頭にあるときだけ skill として呼ばれる。「担当の Epic Agent に指示」の欄は送る文の頭に
   「[ccc] 人間からの指示: 」が付くので、文で頼む（モデルが Skill ツールで呼ぶ）。
   Main の欄で Project を絞り込んでいるときの札 `[Project: web]`、Epic Agent の欄で Task を選んでいるときの「（Task … について）」は、
   先頭の `/名前` の後ろに付けて送る（`/名前 [Project: web] 本文`。`ccc2_board::topic::with_tag`・`prefix_after_slash`）。
   会話の取り込みは、claude が記録したスラッシュコマンド（`<command-name>`・`<command-args>`）のうち本文のあるものを
   人間の入力 `/名前 本文` として取り込み、札はコマンドの後ろも見る（会話の絞り込みが正しい Project に出す）。

   呼んだときだけの skill の読み先の文:

   ```text
   [skill pptx（anthropic-skills 1.2.0）] 手順は /Users/<you>/.ccc2/plugins/imported/<marketplace>/<plugin>/<バージョン>/skills/pptx/SKILL.md 。
   まずこれを読んで従う。scripts/ などの相対パスは、この SKILL.md のあるディレクトリが基点。
   ```

   本文を丸ごと差し込む案もあるが、長い skill（数 KB〜十数 KB）が会話の画面と記録に残るので、読み先を渡すほうを推す
4. 「/skill:名前」の置き換え（候補の表示は無いが、仕組みは残す）:
   - 入力欄から送る文に「/skill:名前」が残っていれば、呼んだときだけの skill の読み先の文に置き換える
   - Main の入力欄で「Epic を作って。/skill:pptx を使う」のように書く: 置き換えた文が Main に届き、Main は `epic_create`・`epic_instruct` の文にそのまま写す
   - Main が「/skill:pptx」の形のまま `epic_instruct` などに書いたとき: ccc2 が Epic Agent に渡す前に同じ文に置き換える（Main は skill の一覧を知らなくてよい）
5. 置き換えられなかった名前（呼んだときだけの skill に無い名前）は置き換えず、画面に「見つかりません」と出す

TUI の画面に直接打つと ccc2 は置き換えられない（claude が「Unknown command」と返す）。案内に書く。

### 4.4 置き場所と権限

- 本体は plugin の登録一覧の本体（`~/.ccc2/plugins/imported/<marketplace>/<plugin>/<バージョン>/`）をそのまま指す。写しは作らない
- ccc2 は `claude/settings.json` に、そのアカウントで「呼んだときだけ」の plugin の本体のディレクトリを読む許可（`Read(//…/imported/<marketplace>/<plugin>/**)`）を足す。
  書き込みは今のまま禁じる（`~/.ccc2/plugins/**` への Edit・Write の deny）
- scripts を動かす Bash は、今のアカウントの権限（auto など）に従う。特別な許可は足さない
- レベル（D3）: アカウントより高いレベルの plugin は候補に出さず、置き換えもしない

## 5. claude-plugins との統合

### 5.1 置き場所・バージョン・承認

- 自作の skill は claude-plugins（marketplace `local-plugins`）の plugin にする。1 つの目的に 1 つの plugin（今の llm-core・company-slides と同じ形）
- 第三者の skill（pptx・skill-creator など）は、出どころの marketplace（例: anthropics/skills）から plugin として入れる。
  plugin の名前と中身は、入れるときの確認で確かめる
- 追加・更新・解除は今の流れのまま（Main の依頼 → 確認の「中身」 → 人間の承認。更新は差分を見る）。「呼んだときだけ」の plugin も同じ流れを通る

### 5.2 plugin ごとの使い方（`profile/plugins.json` に足す）

```json
{ "id": "pptx@anthropic-agent-skills", "to": "both", "mcp": true, "load": "on-demand" }
```

| `load` | 動き |
|---|---|
| `always`（既定。今と同じ） | 写しを作り `--plugin-dir` で渡す。skill は一覧に説明ごと出る |
| `name-only` | 写しを作り、写しの SKILL.md の description を「-」にする（2.1 で確かめた形。skills/ をリンクにせず、SKILL.md だけ作る） |
| `on-demand` | 写しを作らない。D・E の候補に出し、読む許可を足す。plugin に hooks・MCP・command・agent があると選べない（効かなくなるため。画面に理由を出す） |

- 出す先（`to`）は今のまま main / worker / both。`on-demand` は「どの入力欄の候補に出すか」に使う
- 設定 → plugin の plugin の設定に「読み込み方」を足し、plugin ごとにいつでも変えられる（人間の意見）。変えると写しを作り直し、起動し直すかを今と同じく聞く
- **新しく入れたときの既定（案）**:

| plugin の中身 | 既定 | 理由 |
|---|---|---|
| skill だけ | `on-demand`（呼んだときだけ） | 毎回の量を 0 にするのが目的。使うときは /skill: で呼べる |
| hooks・MCP・command・agent のどれかがある | `always`（常に読み込む） | `on-demand` では hooks・MCP などが効かない |
| 今入っている plugin（この変更の前に入れたもの） | `always` | 今の動きを変えない |

- 承認の画面（確認の「中身」）に、既定の読み込み方と、`on-demand` にできるか（hooks・MCP などが無いか）を出し、承認の前に変えられる

### 5.3 MCP のある plugin は、使わない会話でも何を読み込むか（`mcp_trial.py`。人間の問い F271）

偽の API と偽の MCP（127.0.0.1 だけ。道具 5 つ、説明は長め、サーバーの instructions あり）で、最初の要求を比べた。

| 形 | 毎回入るもの | 大きさ（試しの架空のサーバー） |
|---|---|---|
| `ENABLE_TOOL_SEARCH=true`（max_plan の profile/settings.json はこれ） | 道具の**名前だけ**（「ToolSearch で読める道具」の一覧に 1 行ずつ）と、サーバーの **instructions**（「# MCP Server Instructions」の節） | 名前 1 つ約 40 バイト。instructions はサーバーが返した長さのまま |
| `ENABLE_TOOL_SEARCH=false` | 道具の定義（説明と schema）を全部 | 5 つで 4,835 バイト。instructions も入る |
| サーバーが道具も instructions も返さない | 何も入らない | 0 |

- 答え: tool search が効いていれば、道具の説明と schema は使うときにだけ読まれる。毎回入るのは「道具の名前」と「サーバーの instructions」で、
  instructions はサーバーが決める（短いサーバーなら小さい）。仕様上 0 にはならないが、多くは名前の一覧の数百バイトにとどまる
- skill と違い、plugin の MCP は「呼んだときだけ」の候補にしても 0 にはできない（写しに入れなければ道具そのものが無い）

**「呼んだときだけ」にする方法（案。この Epic では作らない）**:

- gateway（`mcp_gateway` が ON のアカウント）なら、サーバーを「眠らせて」おける。眠っている間、gateway は claude に道具 0・instructions 無しで答える（上の表の 3 行目。0 バイト）。
  人間が /skill: で選んだとき（または plugin の行の「つなぐ」）に、gateway がそのエージェント（`X-Ccc2-Agent`）だけ起こし、`tools/list_changed` を送る。
  claude は起動し直さずに道具を取り直す（`docs/ccc2-plugin-claude-trial.md` 10 章で確かめ済み）
- 足りないもの: エージェントごとの「起きている」の記録（今の gateway の入り切りはアカウント単位）と、instructions の扱い
  （claude は instructions を最初のつなぎのときにしか読まないと見られるので、起こしたときは差し込む文に instructions を入れる。確かめていない）
- gateway が OFF のアカウントでは作れない（写しは起動のときに決まり、変えるには起動し直すか `/reload-plugins` が要る）。そのため 5.2 の既定は「常に読み込む」のまま

## 6. 設定画面の案

CLAUDE.md・rules を直接編集する画面は作らない。決まりごとの画面と plugin の画面を広げる。

```text
設定 → 決まりごと・記憶
  毎回読み込まれる量の目安（アカウント: デモ）: 本筋 2.1KB（うちサブエージェントにも 1.6KB）
  共通の決まりごと  c4 …  渡す先 [両方 ▾]   c8 …  渡す先 [すべて ▾]
  アカウントの決まりごと  a1 …  渡す先 [すべて ▾]
  （profile に CLAUDE.md・rules が残っているとき）
  ┌ profile の CLAUDE.md・rules を決まりごとに移してください  [移す]  ┐

設定 → plugin → plugin の設定
  読み込み方 [常に読み込む ▾]（常に読み込む / 名前だけ / 呼んだときだけ）
  （profile/skills の skill：移す前のもの） azoth  [常に ▾]（skillOverrides。D5 の ①）
```

- 量の目安は、決まりごと（渡す先ごと）・profile に残っている CLAUDE.md と `paths` の無い rules・一覧に出る skill の説明のバイト数を足したもの
- 設定 → アカウントの「claude の設定（profile）を開く」は、settings.json・agents などのために「上級者向け」として残す

## 7. 今の直接置いたファイルからの移し方

1. **CLAUDE.md・rules**: 3.4 の手順で決まりごとに移す。禁止は profile/settings.json の deny にも書く
2. **skills（自作）**: 1 つずつ claude-plugins に plugin として足す（Epic で行う。`plugins/<名前>/skills/<名前>/` に写し、`marketplace.json` に足し、
   `claude plugin validate`）。Main が `plugin_install_request` → 人間が承認（読み込み方を選ぶ）→ profile/skills/ から消す
3. **skills（第三者）**: 出どころの marketplace から plugin として入れ直し、profile/skills/ から消す
4. 移している間は、profile の skill を画面の `skillOverrides` で「名前だけ」にしておける（D5 の ①。2.1）
5. 全部移したら、画面の「profile/skills の skill」の段は出なくなる

## 8. 人間の判断

- F270: D1・D2・D4・D4-2・D5
- F271: 3 章の設計・D3 の既定・ネットワークのコマンドは deny に足さない（3.4 の Command Policy の行の deny の案は取りやめ）。実装に進む（①→②→③）

## 9. 試し方（再現）

```sh
python3 -I scripts/skill-trial/trial.py ~/.local/share/claude/versions/<バージョン>        # 2.1 の表
python3 -I scripts/skill-trial/memory_trial.py ~/.local/share/claude/versions/<バージョン>  # 2.2 の表（アカウントの層）
python3 -I scripts/skill-trial/memory_trial2.py ~/.local/share/claude/versions/<バージョン> # 2.2 の表（プロジェクトの層・途中で書き足したもの）
python3 -I scripts/skill-trial/mcp_trial.py ~/.local/share/claude/versions/<バージョン>     # 5.3 の表（偽の MCP は 127.0.0.1:18452）
```

偽の API は 127.0.0.1:18451 だけを使う。材料は `<repo>/tmp/skill-trial/`、記録は `<repo>/tmp/skill-trial-logs/`（どちらも git に入れない）。

## 10. 実装（Epic #269）

| 段 | 中身 | コミット |
|---|---|---|
| ① | `crates/ccc2/src/skills.rs`・設定 → アカウントの「profile の skill の一覧への出し方」。`profile/skills.json` に置き、`skillOverrides` に重ねる | be1c473 |
| ② | `RuleTarget::All`（すべて）・`claude/rules/ccc2-rules.md` への書き出し（`profile.rs`）・設定 → 決まりごとの「profile の CLAUDE.md・rules を決まりごとに移す」 | de9c535 |
| ③ 土台 | `plugins.json` の `load`・既定の読み込み方・写し（name-only は description を「-」に、on-demand は入れない）・skill の索引と置き換え（`ccc2-board/src/plugins/skills.rs`）・読む許可・`epic_create`／`epic_instruct` の置き換え | c5358b3 |
| ③ 画面 | 設定 → plugin の「読み込み方」ボタン・入力欄（Main・Epic Agent・担当の Epic Agent に指示）の「/skill:」の候補と「skill」ボタン（`ui/app/skill_pick.rs`）・送るときの置き換え | f6f0a29 |

- アカウントごとの決まりごと（a<n>）にも渡す先（Main／すべて）を足した（F272。board.db の版 34。前からあるものは Main）。「すべて」は共通の「すべて」と合わせて、そのアカウントの `claude/rules/ccc2-rules.md` に書き出す。設定画面・Main の rules の道具（`target: main|all`）・「profile の CLAUDE.md・rules を決まりごとに移す」欄で選べる
- アカウントの「すべて」を直したとき、起動中の Main には知らせるが、起動中の Epic Agent には知らせない（次に起動するときから効く）
- （Epic #272 で外した）「/skill:」の候補を入力欄の下に出す表示。今は「skill」ボタンの一覧だけ（4.3）
- 同じ skill の名前が 2 つの plugin にあるときは `plugin:skill` の形で選ぶ（名前だけでは置き換えない）
- 本物の claude で、差し込んだ文から SKILL.md を読んで従うことは、まだ確かめていない（ccc2 を作り直した後に人間が試す）

### Epic #272 の改め

| 中身 | 場所 |
|---|---|
| 「/skill:」の候補の表示を外し、「skill」ボタンを今呼び出せる skill すべての一覧にした（4.3 の表の形で入れる） | `ui/app/skill_pick.rs`・`ccc2-board/src/plugins/skills.rs`（`bundled_skills`）・`skills.rs`（`invocable`） |
| 「skill」「訂正」「送信」を入力欄の上の行（案内の右）に並べ、入力欄を横幅いっぱいにした | `skill_pick.rs` の `input_bar`・`correct.rs` |
| 先頭の `/名前` の後ろに札・「（Task … について）」を付ける。スラッシュコマンドの記録を人間の入力として取り込む | `ccc2-board/src/topic.rs`・`chat.rs` |
