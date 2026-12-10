# profile の設定画面での管理と、常用しない skill を呼んだときだけ使う仕組み（設計。Epic #269）

ccc2 が管理するアカウントの profile（`~/.ccc2/accounts/<ID>/profile/`）の CLAUDE.md・rules/・skills/ を設定画面で扱えるようにし、
ふだん使わない skill の説明を毎回読み込ませない仕組みの設計。**この文書は設計で、まだ実装していない**（人間の承認の後に実装する）。

## 0. 結論（推し）

| 決めること | 推し | 理由（要点） |
|---|---|---|
| D1 常用しない skill の呼び方 | **ccc2 の入力欄の「/skill:名前」と、入力欄のそばの「skill」ボタン**（同じ選び方の画面を開く）。ccc2 が「読み先」を入力に差し込む | 毎回読み込まれる量が 0。Main・Epic Agent の両方で使える。Claude Code の「/」のコマンドには届かない |
| D2 skill の置き場所 | 自作の skill は **claude-plugins の plugin にする**。profile/skills/ は移した後に空にする | バージョン・差分の確認・承認を今の plugin の流れでそろえられる |
| D3 plugin ごとの使い方 | アカウントの plugin ごとに「**常に読み込む**／**呼んだときだけ**」を選ぶ。自作の skill だけの plugin は「呼んだときだけ」を既定にする | 常用するもの（llm-core など）は今のまま、そのほかは 0 にできる |
| D4 CLAUDE.md・rules | **分ける**: サブエージェントにも効かせたい決まり（秘密・コマンドの方針）は CLAUDE.md・rules に残し、設定画面で編集する。話し方・書き方などは ccc2 の「決まりごと」に移す | 決まりごとはサブエージェントに届かないことを実物で確かめた（2 章）。重なりを消して量も減らす |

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

### 2.2 CLAUDE.md・rules・決まりごと（`memory_trial.py`）

| 置き場所 | 入る所 | Main | サブエージェント |
|---|---|---|---|
| `CLAUDE.md`（`CLAUDE_CONFIG_DIR` の下） | 会話の最初（messages） | 入る | **入る** |
| `rules/*.md`（`paths` の指定なし） | 会話の最初 | 入る | **入る** |
| `rules/*.md`（frontmatter に `paths`） | 最初には入らない（合うファイルを扱うときだけ） | ― | ― |
| `--append-system-prompt`（ccc2 の決まりごと） | system | 入る | **入らない** |

どれも毎回の要求に入る（キャッシュは効く）。量はどちらに置いても同じで、違いは「どこまで届くか」と「渡す先を分けられるか」。

## 3. CLAUDE.md・rules の管理

### 3.1 候補

- **R1 profile のファイルのまま、設定画面で編集する**: 正は今の `profile/CLAUDE.md`・`profile/rules/*.md`。画面はそれを読み書きするだけ
- **R2 ccc2 の決まりごとに移す**: CLAUDE.md・rules を c<n>・a<n> の項目にし、profile のファイルは空にする
- **R3 分ける（推し）**: サブエージェントにも効かせたいものは R1、それ以外は R2

### 3.2 比べる

| 点 | R1 profile のファイル | R2 決まりごと | R3 分ける |
|---|---|---|---|
| 毎回読み込まれる量 | 同じ（どちらも毎回入る） | 同じ | 重なりを消した分だけ減る |
| 渡す先を分けられるか | 分けられない（アカウントの全セッション。サブエージェントにも入る） | Main・Epic Agent・両方。**サブエージェントには届かない** | 必要な所にだけ置ける |
| 変えたときに効くまで | 次の起動から | 動いているエージェントにも知らせで伝わる | 項目による |
| `paths` で条件つきに読む | できる（rules） | できない | rules に残したものはできる |
| Claude Code の仕組みとの重なり | Claude Code そのもの。ccc2 の外で claude を動かしても同じ | ccc2 だけの仕組み。CLAUDE.md と同じことを書くと二重に読まれる | 置き場所の決まりを文書にして重ならないようにする |

### 3.3 今の中身をどう移すか（R3 の場合。中身の例は max_plan のもの）

| 今の中身 | 移す先 | 理由 |
|---|---|---|
| base_policy の Secret Policy・Read Policy・Command Policy | **settings.json の permissions.deny に寄せ、文は CLAUDE.md（または rules）に残す** | サブエージェントにも効かせたい。文の決まりより、権限ルールのほうが確実に止まる（今も `sudo`・`chmod`・`env` などは deny にある） |
| base_policy の Action Policy（AskUserQuestion・EnterPlanMode） | 決まりごと（Main だけ） | Epic Agent は ask で相談する決まりがあり、ぶつかるため |
| CLAUDE.md の「行動規範」「日本語の使い方」 | 決まりごと（両方）に移すか、CLAUDE.md に残すか → **D4-2 で人間が決める** | サブエージェントが文書を書くこともあるので、残すほうが確実。決まりごとの c4・c5 と重なっている所はどちらかに寄せる |

移す作業は、画面の「決まりごとに移す」（選んだ段落を c<n>・a<n> の候補にして、人間が直してから保存）と、元のファイルから消すことの 2 つ。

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

1. 人間が入力欄（Main の欄・Epic Agent の欄・Epic を作る欄）で「/skill:」と打つか、「skill」ボタンを押す
2. 候補を出す: このアカウントで「呼んだときだけ」の skill（名前・plugin・バージョン・説明の頭）。打つたびに絞る（`ui/plugin_search.rs` と同じ並び）
3. 選ぶと、入力欄の「/skill:名前」を次の文に置き換える（送る前に人間が見られる）:

   ```text
   [skill pptx（anthropic-skills 1.2.0）] 手順は /Users/<you>/.ccc2/plugins/imported/<marketplace>/<plugin>/<バージョン>/skills/pptx/SKILL.md 。
   まずこれを読んで従う。scripts/ などの相対パスは、この SKILL.md のあるディレクトリが基点。
   ```

   本文を丸ごと差し込む案もあるが、長い skill（数 KB〜十数 KB）が会話の画面と記録に残るので、読み先を渡すほうを推す
4. Epic Agent へ:
   - 人間が Epic Agent の入力欄で使う: 同じ
   - Main の入力欄で「Epic を作って。/skill:pptx を使う」のように書く: 置き換えた文が Main に届き、Main は `epic_create`・`epic_instruct` の文にそのまま写す
   - Main が「/skill:pptx」の形のまま `epic_instruct` などに書いたとき: ccc2 が Epic Agent に渡す前に同じ文に置き換える（Main は skill の一覧を知らなくてよい）
5. 送られなかった名前（候補に無い名前）は置き換えず、画面に「見つかりません」と出す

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
- 確認の「中身」に、この plugin を `on-demand` にできるか（hooks・MCP などが無いか）を出す

## 6. 設定画面の案

設定 → アカウント の「claude の設定（profile）を開く」を、次の欄に替える（「開く」は「上級者向け」の所に残す）。

```text
claude の設定（アカウント: デモ）              毎回読み込まれる量の目安: 2.3KB（CLAUDE.md 1.4KB・rules 0.7KB・skill の一覧 0.2KB）
├ CLAUDE.md   [編集]（複数行の欄。保存すると次の起動から）
├ rules       base_policy.md  [編集] [消す]   [rule を足す]   paths（任意）: [**/*.rs]
│             [選んだ段落を決まりごとに移す]
├ skill       （このアカウントで使える skill。plugin ごとにまとめる）
│   llm-core@local-plugins       llm-core          [常に読み込む ▾]  説明 0.4KB
│   pptx@anthropic-agent-skills  pptx              [呼んだときだけ ▾]  説明 0.6KB
│   （profile/skills の skill：移す前のもの）  azoth  [常に ▾]  [plugin に移す手順を見る]
└ 上級者向け: [profile を Finder で開く]
```

- 量の目安は、CLAUDE.md・`paths` の無い rules・決まりごと（渡す先ごと）・一覧に出る skill の説明のバイト数を足したもの。サブエージェントにも入る分を分けて出す
- CLAUDE.md・rules の編集は、今の決まりごとの欄と同じ複数行の入力（`ui/text_input.rs` の `multiline`）
- profile の skill（移す前のもの）は、`skillOverrides`（常に／名前だけ／出さない）を画面で選べるようにする（移すまでのつなぎ）

## 7. 今の直接置いたファイルからの移し方

1. **CLAUDE.md・rules**: ファイルはそのまま正として残す（移す作業なし）。画面で開いて、決まりごとに移すものを選んで移す（3.3）
2. **skills（自作）**: 1 つずつ claude-plugins に plugin として足す（Epic で行う。`plugins/<名前>/skills/<名前>/` に写し、`marketplace.json` に足し、
   `claude plugin validate`）。Main が `plugin_install_request` → 人間が承認 → `load` を選ぶ → profile/skills/ から消す
3. **skills（第三者）**: 出どころの marketplace から plugin として入れ直し、profile/skills/ から消す
4. 移している間は、profile の skill を画面の `skillOverrides` で「名前だけ」にしておける（今日から効く。2.1）
5. 全部移したら、画面の skill 欄から「profile/skills の skill」の段を消す（profile/skills/ に置いたものは引き続き写すが、画面で「移してください」と出す）

## 8. 人間に決めてほしいこと

- D1 呼び方: D・E（/skill: とボタン）を推す。代わりの案は C（名前だけ。量は約 200 バイト、モデルが自分で選べる）
- D2 置き場所: claude-plugins に移すのを推す。代わりは profile/skills/ に置いたまま画面で状態だけ扱う（バージョン・承認は無い）
- D3 `on-demand` を既定にするか: 自作の skill だけの plugin は既定 `on-demand`、それ以外は `always` を推す
- D4 CLAUDE.md・rules: R3（分ける）を推す
  - D4-2: 「日本語の使い方」などを CLAUDE.md に残すか（サブエージェントにも効く）、決まりごとに移すか（Main・Epic Agent だけ）。推しは「残す」
- D5 実装の順: ① profile の skill の `skillOverrides` を画面で選べるようにする（すぐ効く）→ ② CLAUDE.md・rules の編集 → ③ `load` と /skill:・ボタン → ④ 移す、を推す

## 9. 試し方（再現）

```sh
python3 -I scripts/skill-trial/trial.py ~/.local/share/claude/versions/<バージョン>        # 2.1 の表
python3 -I scripts/skill-trial/memory_trial.py ~/.local/share/claude/versions/<バージョン> # 2.2 の表
```

偽の API は 127.0.0.1:18451 だけを使う。材料は `<repo>/tmp/skill-trial/`、記録は `<repo>/tmp/skill-trial-logs/`（どちらも git に入れない）。
