# plugin の導入の管理（段階 ①）

ccc2 がアカウントごとに Claude Code の plugin を入れ・外し、Main session と Epic Agent に `--plugin-dir` で渡す仕組み。
設計は `docs/ccc2-plugin-mcp-gateway-design.md`（決まったこと F68・D1〜D11）、Claude Code の振る舞いの試しは
`docs/ccc2-plugin-claude-trial.md`。MCP の中継（gateway。段階 ②）は `docs/ccc2-mcp-gateway.md`。

## 使い方

1. 人間が Main session に「acme-bridge の plugin を入れて」と頼む（名前は架空）
2. Main session が `plugin_search` で探し、`plugin_install_request` で**確認**（`P<番号>`）を作る
3. 人間が **設定 → plugin** の欄で確認の「中身」（出どころ・レベル・skill・command・hooks の全文・同梱の MCP）を見て、承認か拒否を押す
4. 承認すると ccc2 が本体を得て登録一覧に載せ、このアカウントの有効リストに追加し、プラグイン構成を再生成する。結果は [ccc] の知らせで Main session に届く
5. 済むと欄に「動いている Main session を起動し直しますか？」が出る（D9）。「いま起動し直す」か「次の起動から」を選ぶ。
   Epic Agent は次に起動するときから効く

解除（`plugin_remove_request`）・更新（`plugin_update_request`。下の「更新」）も同じ流れ。

## 設定 → plugin の画面の構成（Epic #241）

```text
plugin（アカウント: デモ・レベル B）
┌【要対応】（該当があるときだけ）──────────────────────────────┐
│ 確認待ち・作業中（1）                                              │
│ P2 acme-slides@acme-market を追加   [中身] [承認] [拒否]            │
│ P1 を済ませました。起動し直しますか？ [いま起動し直す] [次の起動から] │
│ MCP acme-wiki/acme-wiki-read が同意を待っています [ブラウザで同意する] │
│ （読めないとき）依頼を読めません: 〈理由〉                          │
└────────────────────────────────────────┘
marketplace（3）
▾ acme-market  [store に追加済み]  使用中 2・ほか 1        [確認待ち 1]
   ▾ ● acme-wiki 1.2.0 [出す先: 両方] [MCP 2] [同意待ち 1]
       [出す先] [同梱の MCP] [レベル B] [更新を確かめる] [中身] [解除]
       MCP（gateway）: サーバーごとの状態・共有・同意の知らせ・つなぎ直す・同意
   ▸ ◐ acme-slides [P2 追加の確認待ち]
   ▸ ○ acme-draw 1.2.0                               [確認して追加]
▸ demo-market  [store にない]  使用中 1・ほか 0
marketplace を追加: [owner/repo・URL・パス] [追加]
名前で探して追加: [acme s            ] [確認して追加]
   acme-notes @acme-market   （打つたびに絞る。一致した所を強調）
 › acme-search @acme-market  （↑↓ で選び ↩ で確認へ）
plugin に属さない MCP（profile/mcp.json の分など）
アカウント全体の設定: MCP（gateway）の入り切り・起動 / claude.ai のコネクタ / /plugin で追加した plugin を移す
▸ 最近の依頼（たたんである）
```
（名前はすべて架空）

- marketplace: store に追加済みのもの（`store/plugins/known_marketplaces.json`）と、使っている・登録一覧にある・申請中の plugin の marketplace。
  使っているか申請中の plugin を含むものは開いて出す
- plugin: ● 使っている・◐ 申請中・○ 登録一覧にあるが使っていない（レベルで出せないものは並べない）。
  store の marketplace の全 plugin は並べず、「名前で探して追加」に任せる。行を押すとその plugin の設定が開く（申請中・同意待ちのものは初めから開く）
- 申請は【要対応】で承認・拒否し、plugin の行にはバッジを付ける
- 「名前で探して追加」: 候補は登録一覧・アカウントの claude・store の marketplace の一覧（`source::visible_candidates`。ネットワークは使わない）。
  空白で区切った語がすべて、名前・説明・marketplace のどこかに含まれるものを残す（大文字小文字は問わない）。
  並びは名前の先頭に一致 → 名前に一致 → marketplace に一致 → 説明だけに一致。上位 8 件を出す。
  候補に無い文字のまま ↩ を押すと、その文字（`name@marketplace`）で確認を出す
- 並びと絞り込みは画面から切り離した関数（`ui/plugin_tree.rs`・`ui/plugin_search.rs`）で、試験がある

## 読み込み方（Epic #269。`docs/ccc2-profile-skills-design.md` 4・5 章）

plugin の設定の「読み込み方」ボタンで、常に読み込む → 名前だけ → 呼んだときだけ の順に替える。

| 読み込み方 | 動き |
|---|---|
| 常に読み込む（always。既定） | 今までどおり写しを `--plugin-dir` で渡す。skill は説明ごと一覧に出る |
| 名前だけ（name-only） | 写しの SKILL.md の description を「-」にする。一覧は「- plugin:skill: -」になり、名前で呼べる |
| 呼んだときだけ（on-demand） | 写しに入れない（毎回読み込まれる量は 0）。入力欄の上の「skill」ボタンで選ぶと（送る文に「/skill:名前」と書いても）、ccc2 が SKILL.md の場所を入力に差し込む。本体を読む許可（`Read(//<本体>/**)`）を ccc2 が足す |

- 新しく入れたときの既定: skill だけの plugin は呼んだときだけ、hooks・MCP・command・agent のある plugin は常に読み込む（呼んだときだけにはできない）。今入っているものは常に読み込む
- Main session が `epic_create`・`epic_instruct` に「/skill:名前」と書くと、ccc2 が Epic Agent に渡す前に同じ文に置き換える

## 置き場所

| 場所 | 中身 | 書くもの |
|---|---|---|
| `~/.ccc2/plugins/catalog.json` | 登録一覧（全アカウント共通）: 本体の場所・バージョン・git の sha・**レベル**・最初に入れたアカウント・出どころ・同梱の MCP の指紋（値は持たない） | ccc2（承認の後）・人間（画面でレベル） |
| `~/.ccc2/plugins/store/` | 導入に使う claude の設定のディレクトリ（`claude plugin install`・`marketplace add` をここで動かす） | ccc2 |
| `~/.ccc2/plugins/imported/<marketplace>/<plugin>/<バージョン>/` | アカウントの claude に入っていた本体を写したもの | ccc2 |
| `accounts/<ID>/profile/plugins.json` | このアカウントで使う plugin・出す先（main / worker / both）・同梱の MCP の ON / OFF・読み込み方 `load`（always / name-only / on-demand。無ければ always。docs/ccc2-profile-skills-design.md 5.2）（正） | ccc2・人間（画面） |
| `accounts/<ID>/plugins/<main\|worker>/<世代>/<marketplace>/<plugin>/<バージョン>/` | プラグイン構成（写し）。起動の前と変更のときに作り直す | ccc2 |
| board.db の `plugin_requests` | 追加・解除・更新の確認（状態・中身・結果・起動し直しの答え。更新は `source` に新しい本体・バージョン・中身の指紋を JSON で持つ） | Main session の道具・画面 |
| `~/.ccc2/plugins/imported/<marketplace>/<plugin>/<新しいバージョン>/` | 更新で写した新しい本体（同じバージョンで中身の違うものが既にあれば `<バージョン>-<指紋の頭 12 文字>`） | ccc2（更新の承認の後） |

エージェントは `~/.ccc2/plugins/**` と `accounts/<ID>/plugins/**` を Edit・Write できない（`profile/**` と同じく権限ルールで禁じる）。

## 本体の得方（`ccc2-board/src/plugins/source.rs`）

候補は手元だけから探す（Main session の道具はネットワークを使わない）。同じ `name@marketplace` は上のものを使う。

1. **登録一覧**にある: 何も取らない（このアカウントの有効リストに追加するだけ）
2. **このアカウントの claude に入っている**（人間が `/plugin` で入れたもの）: 本体を `imported/` に写す（ネットワークを使わない）
3. **store の marketplace** にある: 承認の後に `CLAUDE_CONFIG_DIR=~/.ccc2/plugins/store claude plugin install <name>@<marketplace> --scope user`。
   marketplace の外（git など）の plugin は取得するまで中身を読めないので、確認には「取得する前なので確かめられません」と出る。
   marketplace は人間が画面の「marketplace を追加」で追加する（押したときだけネットワークを使う）

## 更新（Epic #243。`ccc2-board/src/plugins/update.rs`）

登録一覧の plugin を、手元にある新しいバージョンに上げる。登録一覧は全アカウント共通なので、その plugin を使う全アカウントに効く。

1. Main session が `plugin_update_request(plugin, reason)` を呼ぶか、人間が設定 → plugin の plugin の設定で **「更新を確かめる」** を押す
2. ccc2 が手元の候補から、登録一覧のバージョンより新しいものを探す（ネットワークは使わない）
   - このアカウントの claude に入っているもの（`claude/plugins/installed_plugins.json`）
   - store とこのアカウントの claude が知っている marketplace の置き場所（`known_marketplaces.json` の `installLocation`。
     source が手元のディレクトリならそのディレクトリそのもの）の中の、手元で読める plugin
   - バージョンは本体の plugin.json を先に使い、無ければ marketplace.json のもの。比べ方は数の並び（`1.10.0` > `1.9.0`、`1.0.0` > `1.0.0-rc.1`）。
     いちばん新しいものを選ぶ
   - git の marketplace は store の写しが古いままのことがある（取り直しは人間が画面で行う）
3. 新しいものが無ければ、理由（登録一覧のバージョンと、探した先ごとに見つかったバージョン）を返し、確認は作らない
4. あれば確認（`P<n>`。「x を更新（0.1.1 → 0.4.0）」）を作る。確認の中身:
   - 今と新しいバージョン、新しい本体の場所、git の sha（置き場所の git の HEAD）、レベル（受け継ぐ）、効く範囲（ほかに使うアカウント）
   - 変わったファイルの一覧（増えた・消えた・変わった。`.git` は除く）
   - hooks の定義の差分（hooks/hooks.json と plugin.json の hooks。JSON は整えて行ごとに比べる）と、hooks が呼ぶ本体の中のファイル
     （`${CLAUDE_PLUGIN_ROOT}/…`）と `hooks/` の下の変わったファイルの差分（全文）
   - 同梱の MCP の変化（サーバーごとに種類・先・見出しと環境変数の**名前**。値は出さない。トークンが直接書かれていることがあるため）
   - 新しいバージョンの中身（skill・command・hooks の全文・同梱の MCP）
   - 画面では差分の `-` 行を赤、`+` 行を緑で出す
5. 人間が【要対応】で承認すると、ccc2 が:
   - 新しい本体の中身の指紋（sha256）が確認を作ったときと同じかを確かめる（違えば入れずに失敗にする。もう一度確かめ直す）
   - 本体を `imported/<marketplace>/<plugin>/<新しいバージョン>/` に写す（`.git` は写さない。手元の作業ディレクトリをそのまま指さない）
   - 登録一覧の本体の場所・バージョン・sha・同梱の MCP の指紋を替える。**レベル・最初のアカウント・載せた時刻はそのまま**
   - プラグイン構成を作り直す（本体の場所が変わるので新しい世代になる）。古い本体は消さず、古い世代も残る（動いているセッションが使うため）
   - 済むと追加・解除と同じく、起動し直すかを画面で聞く。ほかのアカウントは次の起動から新しいバージョンになる

**外して入れ直したとき**: 追加（`plugin_install_request`・画面の「確認して追加」）は登録一覧にあるものをそのまま使い、新しいバージョンは取らない
（差分の確認を通さずに中身が変わるのを避けるため）。登録一覧より新しいものが手元にあるときは、追加の確認に「手元に新しいバージョン x があります。
追加の後に更新で差分を確かめてください」と出す。

### 本物での確かめ（llm-core 0.1.1 → 0.4.0。アプリを作り直した後に人間が行う）

1. `just install` などでアプリを入れ替え、メニューバーの「アプリだけ終了」で古い画面を閉じてから開き直す（古い画面のプロセスが残ると新しい board.db を読めない。`docs/ccc2-plugin-request-missing.md`）
2. 設定 → plugin で local-plugins の llm-core（0.1.1）を開き、「更新を確かめる」を押す（または Main session に「llm-core を最新にして」と頼む）
3. 【要対応】に「llm-core@local-plugins を更新（0.1.1 → 0.4.0）」が出る。「中身」で、新しい本体が marketplace「local-plugins」の
   `plugins/llm-core` であること・変わったファイル・hooks と同梱の MCP の変化を見て、承認する
4. 済むと、登録一覧の llm-core が 0.4.0・本体が `~/.ccc2/plugins/imported/local-plugins/llm-core/0.4.0/` になっている（plugin の行のバージョンと「中身」の本体の場所で確かめる）。
   レベルは前のまま
5. 「いま起動し直す」を選び、Main session で llm-core の skill が 0.4.0 のものになっていることを確かめる
6. もう一度「更新を確かめる」を押すと「新しいものは手元にありません」と出る

## レベル（D3）

- 登録一覧に初めて載せるとき、plugin のレベルは**入れたアカウントのレベル**にする。人間が画面で B → A → S を変えられる（全アカウントに効く）
- plugin のレベルがアカウントより高いと、プラグイン構成に含めない（画面にはそのアカウント自身の有効リストに理由を出す）。
  Main session の道具は、一覧にも検索にも**名前を出さない**（依頼も「見つかりません」になる）
- レベルは起動時に固定した `levels.json` のものを使う

## プラグイン構成（写し。`ccc2-board/src/plugins/bundle.rs`）

- 写しの根は本当のディレクトリ。子（`skills/`・`hooks/`・`commands/` など）は元へのリンク。**元の本体は書き換えない**
- ccc2 が作るのは 2 つだけ
  - `.mcp.json`: 元の `.mcp.json` と plugin.json の `mcpServers` をまとめたもの（gateway ができるまでは定義をそのまま写す）。同梱の MCP を OFF にした plugin には作らない
  - `.claude-plugin/plugin.json`: 元に `mcpServers` があるか plugin.json が無いときだけ、`mcpServers` を外し名前を足して作る（それ以外は `.claude-plugin/` ごとリンク）
- 並びは元と同じ `<marketplace>/<plugin>/<バージョン>/`（隣の plugin を探すスクリプトのため）。`--plugin-dir` には写しを 1 つずつ渡す
  （並べた親を渡しても子 1 段しか読まないため）
- 中身（写しの作り方・本体・MCP の定義と入り切り）が変わると新しい世代のディレクトリを作る。動いているセッションが使う古い世代は、
  新しいものから 4 つまで残す
- 同じ名前（plugin.json の name）の plugin が 2 つあれば、後のものは入れない（ツールの名前がぶつかるため）
- profile の settings.json の `enabledPlugins` で有効な plugin（人間が `/plugin` で入れたもの）は、二重に読ませないようプラグイン構成に含めない（確認の中身にも注意を出す）。`enabledPlugins` から外すとプラグイン構成に入る。
  設定 → plugin の欄の「/plugin で追加した plugin を ccc2 の管理に移す」で、選んだものを登録一覧・有効リストに入れて `enabledPlugins` から外せる（`docs/ccc2-mcp-gateway.md` 7.3）
- プラグイン構成を作れないときは plugin なしで起動する（エージェントは止めない。理由はアプリログに出る）

## MCP

- アカウントの設定 `mcp_gateway` が **OFF**（既定）なら段階 ① の形: 写しの `.mcp.json` は元の定義のままで、claude が直接つなぐ（ccc2 の管理の前と同じ）。
  認証は claude がアカウントごとに持つ。profile/mcp.json は `--mcp-config`
- **ON** なら段階 ②・③ の形: http・sse・stdio のサーバーは gateway を指し（stdio は gateway が子のプロセスとして起動する）、profile/mcp.json のものは ccc2 のアカウントの plugin `ccc2-<ID>` に入る（`docs/ccc2-mcp-gateway.md`）
- どちらでも、plugin ごとに画面で同梱の MCP を OFF にできる（OFF にすると写しに `.mcp.json` を作らない）

## 確かめ方

- 単体の試験: `cargo test -p ccc2-board plugins`・`cargo test -p ccc2-mcp plugins`・`cargo test -p ccc2 --bin ccc2 plugin`
- 本物の claude で写しを確かめる: `docs/ccc2-plugin-claude-trial.md` の 9 章（偽の API・偽の MCP。127.0.0.1 だけ）
- 画面: **必ず `CCC2_SECRETS=memory`**（Keychain に触れない。付けないと起動のたびにパスワードの窓が出る）と `CCC2_RUNTIME_BIN`・`CCC2_MCP_BIN`・`CCC2_CLAUDE_BIN=/usr/bin/false`、
  架空の `CCC2_HOME` で動かし、アカウントは開かない（アカウントを開いていなくても `settings-*` の命令は設定の窓に届く）。
  `CCC2_DEV_CMD` の `settings <ID>` → `settings-section plugins` → `settings-plugins detail P1` / `approve P1` / `restart-later P1` / `add <name@marketplace>` / `update <name@marketplace>`（更新を確かめる）、
  `search <語>`・`search-down`・`search-up`・`search-enter`（名前で探して追加）/ `mkt <marketplace>`・`item <name@marketplace>`（開く・閉じる）/ `recent`（最近の依頼）、
  段階 ③ の `move-pick <name@marketplace>` / `move`（移す）/ `mcp-share <plugin>/<サーバー>`（stdio の共有）/ `connectors-toggle`（claude.ai のコネクタ）

## まだ無いもの

- 依存する plugin（plugin.json の `dependencies`）を一緒に入れること（確認には出す。今は人間が別に入れる）
- 古い本体（更新の前のもの）の片付け（今は残す。動いているセッションの古い世代が指すため）
