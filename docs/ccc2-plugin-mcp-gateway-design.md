# plugin・skill・MCP を ccc2 からアカウントごとに提供・管理する（設計の提案）

Epic #157 の成果（設計の提案）。12 章の「決めること」は人間が決めた（F68。12 章の「答え」の列）。
段階 ①（導入の管理）は Epic #158 で実装した（`docs/ccc2-plugins.md`）。その前に D11 の試しを行い、結果で前提を直した
（`docs/ccc2-plugin-claude-trial.md`。直したところは本文に「試しの結果」と書いた）。段階 ②（gateway）は Epic #162 で実装した
（`docs/ccc2-mcp-gateway.md`。13 章）。段階 ③（stdio・sse の先・移行の画面・claude.ai のコネクタの入り切り）は Epic #164 で実装した
（`docs/ccc2-mcp-gateway.md` の 7 章）。

- 第一の案は「**ccc2 がアカウントごとに plugin を作り、Main session と Epic Agent には plugin として見せる**」形（3 章）。
  MCP は ccc2 の中継（gateway）を通し、トークンは ccc2 だけが持つ
- 外から入れた plugin（MCP を同梱するもの）は、**例外ではなく主な場合**として扱う（4 章）
- 文中の例の plugin・サーバーの名前は**架空**（例: `acme-bridge`。社内の MCP を 9 個同梱し、hooks と skill を持つ plugin）。
  形は手元に入っている実物の plugin の定義ファイルを読んで確かめたものに合わせた（中身の名前と URL は載せない）

---

## 1. 今の ccc2 の作り（調べた結果）

### 1.1 claude の起動

- 起動の組み立ては `crates/ccc2/src/launch.rs`。Main session（`main`）と Epic Agent（`worker`）は TUI のまま動かす
- 引数
  - `--mcp-config <アカウントの mcp/<エージェント>.json> [<profile/mcp.json>]`: ccc2 自身の MCP（`ccc2-mcp` を stdio で起動。
    `--role main|worker`・`--epic <n>` などをエージェントごとに渡す）と、profile に人間が書いたユーザー単位の MCP
  - `--allowedTools mcp__ccc2`: ccc2 の道具は確認なしで使える
  - `--settings <relay/<エージェント>.settings.json>`: API の中継の URL（合言葉つき）。ファイルで渡し、コマンドラインに載せない
  - `--append-system-prompt`: 役割の説明と記憶。Epic Agent は `--add-dir`（共有するディレクトリ）・`--permission-mode`・`--resume` も
- 環境変数: `CLAUDE_CONFIG_DIR=~/.ccc2/accounts/<ID>/claude/`、`PATH`（設定で足したもの）、`CCC2_STATUS_FILE`、
  `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`。secret は `ccc2 exec` が起動の瞬間に Keychain から読んで環境変数に入れる
- 親子: `ccc2-runtime serve → hold → ccc2 exec（API の中継）→ claude → ccc2-mcp`（`docs/ccc2-security.md` 1.1）

### 1.2 アカウントの分け方とレベル

- `~/.ccc2/accounts/<ID>/` にアカウントごとの保存場所。**設定の正は `profile/`**（settings.json・CLAUDE.md・rules・skills・agents・
  commands・output-styles・mcp.json）。起動の前と 30 秒ごとに `claude/`（CLAUDE_CONFIG_DIR）へ配り、書き換えられていたら戻す（`profile.rs`）
- settings.json は ccc2 が手を加える（statusLine を ccc2 に向ける、設定・他アカウントの保存場所への Edit/Write を禁じる、
  上のレベルのアカウントの保存場所は Read も禁じる）。認証の値（`ANTHROPIC_API_KEY`・`GITHUB_TOKEN` など）が env にあれば起動しない
- レベルは B → A → S。`config.json` で決め、起動時に `levels.json` に固定する。下のレベルへ内容を流さない（`specs/ccc2/accounts.md` 7 章）
- **plugin は今は ccc2 の管理の外**。人間がそのアカウントの claude で `/plugin` から入れると、`claude/plugins/`
  （`installed_plugins.json`・`known_marketplaces.json`・`cache/<marketplace>/<plugin>/<バージョン>/`）に入り、
  profile の settings.json の `enabledPlugins`・`extraKnownMarketplaces` で有効になる。plugin が同梱する MCP も claude が直接つなぐ

### 1.3 MCP の渡し方の今

| MCP | 誰がつなぐ | 認証 |
|---|---|---|
| ccc2 自身（`mcp__ccc2__*`） | claude が `ccc2-mcp` を stdio で起動 | 不要（Task Board の db を直接開く） |
| profile/mcp.json のもの | claude が直接 | claude が持つ（Keychain の claude の項目） |
| plugin が同梱するもの（`.mcp.json`） | claude が直接 | claude が持つ。OAuth が要るものは claude が `authenticate` の道具を出し、ブラウザで同意させる |
| claude.ai のコネクタ | claude が claude.ai から一覧を取ってつなぐ | claude.ai のログインに付く |

- 例の plugin（架空の `acme-bridge`）の `.mcp.json` は `type: "http"` のサーバーを 9 個並べたもの。認証は OAuth で、
  claude は認証が済んでいないサーバーごとに `mcp__plugin_acme-bridge_<サーバー>__authenticate` を出している
- 例の plugin の hooks（`hooks/hooks.json`）は `PreToolUse`・`PostToolUse` の matcher が
  `^mcp__(plugin_)?acme-bridge[_-].*` のように**道具の名前**に依っている。また hook のスクリプトは
  `${CLAUDE_PLUGIN_ROOT}` と、その**隣の plugin のディレクトリ**（`<cache>/<marketplace>/<別の plugin>/<バージョン>/`）を探す
- → **中継に載せ替えるとき、道具の名前と plugin のディレクトリの並びを変えると、plugin の hooks が黙って効かなくなる**。
  これが設計の一番の制約（4 章）

### 1.4 認証（ghtkn）の扱いの今

- GitHub のトークンは「取り方の口」（既定 gh、ghtkn を手厚く支える）から GUI のプロセスが取り、**メモリにだけ**覚える
  （`ccc2-github/src/tokens.rs`）。エージェントには渡さない。書く操作は下書き → 人間の承認 → ccc2 が送る
- 取り方ごとの状態（使える・再ログインが要る・失敗）は値を含めないので、画面と Task Board に出す
- 401 は 1 回取り直す。SAML の取り消しの 403 が取り直しの後も続けば、ghtkn なら revoke → auth でログインし直す。
  device flow のコードと組織の SSO の URL を窓に出し、通ったら読み直す（人間の操作が要るところだけ人間に頼む）
- secret は Keychain の 1 項目（サービス `ccc2`・アカウント `vault`）に JSON でまとめる（項目ごとに macOS の許可が出るのを避ける）

### 1.5 Claude Code の対応（claude 2.1.333 で確かめた）

ネットワークを使わずに確かめた。「help」は `claude --help` などの表示、「文字列」は実行ファイルの中の文字列に出てくるだけで、
**動かして確かめてはいない**もの。

| 項目 | 確かめ方 | 内容 |
|---|---|---|
| `--plugin-dir <path>` | help・**試した** | そのセッションだけ plugin をディレクトリ（か .zip）から読む。繰り返せる。**試しの結果**: 並べたフォルダを渡すと読むのは**子 1 段だけ**（子に `.claude-plugin/plugin.json` が要る）。`<marketplace>/` や束の一番上を渡すと何も読まない → 写しを 1 つずつ渡す（3.3） |
| `--plugin-dir-no-mcp <path>` | 文字列 | 「`--plugin-dir` と同じだが plugin の `.mcp.json` を読まない」。`claude agents` の説明と起動時の処理（preAction）に出るが、`claude --help` には無い隠しの引数 |
| `CLAUDE_CODE_PLUGIN_DIRS` | 文字列 | plugin のディレクトリを環境変数で渡す口 |
| `--mcp-config`・`--strict-mcp-config` | help・**試した** | 後者は `--mcp-config` 以外の MCP を読まない。**試しの結果**: plugin の MCP も外れる（skill・hooks は残る）。ccc2 は付けない |
| `--setting-sources`・`--settings` | help | 設定の出どころを絞る・足す |
| `claude plugin install/uninstall/update/list --json` | help | `--scope user|project|local`、`--json` で機械向けの 1 行。`update` は「起動し直しで効く」と表示。marketplace の命令を伴う導入は `--accept-command <sha256>` か `-y` が要る |
| `claude plugin details <name>` | help | plugin の中身の一覧と、使うトークン量の見込み |
| `claude plugin marketplace add/list/remove/update` | help | marketplace の管理 |
| `claude mcp login <name> --no-browser` | help | HTTP/SSE の MCP の OAuth を、URL を表示して貼り戻す形で行う |
| `/reload-plugins` | 文字列・**試した** | 動いているセッションで plugin を読み直すスラッシュコマンド。**試しの結果**: MCP が変わるときは `/reload-plugins` だけでは断られ、`/reload-plugins --force` で新しい plugin・サーバー・PreToolUse の hooks が使える（足した plugin の SessionStart は動かない。`--force` はプロンプトのキャッシュを捨てる）（6 章） |
| 道具の名前 | 文字列 | plugin のサーバーの道具は `mcp__plugin_<plugin>_<サーバー>__<道具>`。名前の `[a-zA-Z0-9_-]` 以外は `_` になる |
| `notifications/tools/list_changed` | 文字列 | 受け取って一覧を取り直す（既定で自動・間を 300ms 空ける） |
| `disabledMcpServers`・`enabledMcpServers` | 文字列 | サーバーを名前で切る設定（`/mcp` の切り替えが書く）。どの設定ファイルのどの段に効くかは**確かめていない** |
| `allowedMcpServers`・`deniedMcpServers` | 文字列 | 組織の管理の設定（managed settings）として出てくる。ユーザーの設定で効くかは**確かめていない** |
| `disableClaudeAiConnectors`・`ENABLE_CLAUDEAI_MCP_SERVERS` | 文字列 | claude.ai のコネクタを自動で読まない |
| MCP の `headersHelper` | 文字列 | 見出しをコマンドで作る口がある（ccc2 はトークンを claude に渡さないので使わない） |
| `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}` | 文字列・実物 | plugin の hooks・MCP の定義の中で展開される |
| loopback の `http://127.0.0.1` を `type: "http"` の MCP に使えるか | **試した** | 使える（TLS なし）。claude は最初に `server/discover` を送り、-32601 を返すと `initialize` に戻る。SSE を開く `GET` は 405 でよい（7.2） |
| plugin の `.mcp.json` の `${ENV}` | **試した** | url・headers とも展開される。`${X:-既定}` も効く。決まっていない変数は `${X}` の文字のまま送られる（警告だけでつなぐ）（4.3） |
| 写し（シンボリックリンク）の plugin | **試した** | 読める。道具の名前 `mcp__plugin_<plugin>_<サーバー>__*`・hooks の matcher・`${CLAUDE_PLUGIN_ROOT}`（写しの場所。リンクを辿らない）が保たれる。`CLAUDE_PLUGIN_DATA` は `<CLAUDE_CONFIG_DIR>/plugins/data/<plugin>-inline`（4.1） |

---

## 2. 目指す形（まとめ）

```
                  ┌──────────────── ccc2（アカウント X）────────────────┐
 人間 ─画面─▶ GUI ── 制御の socket ──▶ ccc2 gateway（常駐・アカウントごと）── HTTPS/stdio ──▶ 先の MCP
                  │                     ▲  トークン（Keychain の X の項目・メモリ）       │
                  │                     │ 127.0.0.1（エージェントの鍵）                  │
                  │   claude（Main / Epic Agent）                                         │
                  │     --plugin-dir accounts/X/plugins/   ← ccc2 が作る plugin の束       │
                  │        ├ ccc2-X/        アカウントの skill・command・hooks・agents      │
                  │        └ acme-bridge/   外の plugin の「写し」。.mcp.json だけ gateway 向け │
                  │     --mcp-config        ccc2 自身の MCP（今のまま）                    │
                  └──────────────────────────────────────────────────────────────┘
```

- claude の設定のディレクトリ（`claude/`）の `enabledPlugins` には、ccc2 が管理する plugin を**入れない**。
  plugin は `--plugin-dir` だけで渡す（二重に読ませない）
- plugin の本体は ccc2 の置き場所（`~/.ccc2/plugins/`）に置き、アカウントごとに「使ってよいもの」だけを束に並べる
- MCP は claude → gateway → 先、の 1 本だけ。トークンは gateway だけが持つ

---

## 3. ccc2 が提供する plugin（第一の案）

### 3.1 置き場所

```
~/.ccc2/
├── plugins/                         plugin の本体の置き場所（全アカウント共通。中身は読むだけ）
│   ├── store/                       導入に使う claude の設定のディレクトリ（エージェントは使わない。5.2）
│   │   └── plugins/cache/<marketplace>/<plugin>/<バージョン>/   本体
│   └── catalog.json                 入れた plugin の台帳（出どころ・バージョン・git の sha・レベル・同梱の MCP の指紋）
└── accounts/<ID>/
    ├── profile/plugins.json         このアカウントで使う plugin と、Main / Epic Agent のどちらに出すか（正）
    └── plugins/                     ccc2 が作る束（起動の前に作り直す）
        └── <main|worker>/<世代>/     出す先ごと・中身ごとの世代（試しの結果で決めた形）
            ├── ccc2-<ID>/<…>/        ccc2 のアカウントの plugin（② から）
            └── <marketplace>/<plugin>/<バージョン>/   外の plugin の写し（4 章）。--plugin-dir で 1 つずつ渡す
```

- 段階 ① の実装では、本体の置き場所に `plugins/imported/<marketplace>/<plugin>/<バージョン>/`（アカウントの claude に入っていたものを写した本体）も使う（`docs/ccc2-plugins.md`）

- 束は**バージョンごとのディレクトリ**にし、動いているセッションが使っているものは消さない（更新は 6 章）
- エージェントは `~/.ccc2/plugins/`・`accounts/<ID>/plugins/`・`profile/plugins.json` を書けない（権限ルールを足す。今の protect_rules と同じ）

### 3.2 ccc2 のアカウントの plugin（`ccc2-<ID>`）の中身

| 入れるもの | 入れ方 | 備考 |
|---|---|---|
| アカウントで選んだ skill・command・agents・hooks | profile の `skills/` などから写す | 今は `claude/skills/` などに配っている。plugin に入れると呼び名が `ccc2-<ID>:<skill>` になる（12 章 D5） |
| ccc2 が提供する hooks（将来） | 生成 | 例: gateway の状態の知らせ |
| gateway に載せた「plugin に属さない MCP」 | `.mcp.json` に gateway の URL | profile/mcp.json のもの（**すべて**。D6）、人間が直接足した MCP。道具の名前は `mcp__plugin_ccc2-<ID>_<サーバー>__*` |
| ccc2 自身の MCP（`mcp__ccc2__*`） | **入れない（推し）** | plugin に入れると道具の名前が `mcp__plugin_ccc2-<ID>_ccc2__*` に変わり、`--allowedTools mcp__ccc2`・役割の説明・golden テストをすべて直すことになる。エージェントごとの引数（`--role`・`--epic`）も plugin（アカウントで 1 つ）に書きにくい。今の `--mcp-config` のまま残す（12 章 D4） |

### 3.3 渡し方

| 方法 | 確かめ | 利点 | 欠点 |
|---|---|---|---|
| **A. `--plugin-dir`（推し。D2 で決まった）** | 試した | 起動ごとに ccc2 が決められる。`claude/` に何も入れないので、人間が手で使う claude の操作とぶつからない。**試しの結果**、束のフォルダ 1 つでは子 1 段しか読まないので、写し（`<世代>/<marketplace>/<plugin>/<バージョン>/`）を 1 つずつ `--plugin-dir` で並べて渡す | 引数で渡した plugin が `/plugin` の画面でどう見えるか（無効にできてしまうか）は確かめていない |
| B. `CLAUDE_CODE_PLUGIN_DIRS` | 文字列だけ | 引数を増やさない | 隠しの口。子のプロセス（サブエージェント・`claude agents`）へ引き継がれ方が読めない |
| C. `claude/plugins/` に置き `enabledPlugins` で有効にする | 今の形 | Claude Code の普通の使い方 | claude が自分で更新・掃除する場所に ccc2 が書くことになる。`installed_plugins.json` の形はバージョンで変わりうる |
| D. ccc2 が手元に marketplace を作る（`extraKnownMarketplaces` に path の marketplace） | 形は help の `--marketplace <path>` で確かめた | 人間の `/plugin` の画面からも見える | 導入の操作が claude 側になり、ccc2 の確認・レベルの判定を通らない道ができる |

---

## 4. 外の plugin（MCP を同梱するもの）の扱い

### 4.1 2 つの案の比べ

**案 1: ccc2 の plugin 1 つにまとめ直す**（`ccc2-<ID>` の中に、外の plugin の skill・hooks・command を写す）

- `${CLAUDE_PLUGIN_ROOT}` は `ccc2-<ID>/` を指すようになる。hooks の command（`"${CLAUDE_PLUGIN_ROOT}/hooks/x.py"`）は
  `ccc2-<ID>/plugins/<plugin>/hooks/x.py` のように**書き換えが要る**
- 書き換えでは済まないもの: スクリプトの中で `__file__` や `CLAUDE_PLUGIN_ROOT` から**隣の plugin**を探すもの（例の plugin がそう）。
  並びが変わると黙って機能が落ちる（例の plugin は「見つからなければ分類器を使わない」= 安全側の判定が外れる）
- skill・command の呼び名が `ccc2-<ID>:<skill>` に変わり、plugin の文書や他の skill が書く `acme-bridge:<skill>` と合わなくなる
- 道具の名前が `mcp__plugin_ccc2-<ID>_<サーバー>__*` に変わり、**hooks の matcher（`^mcp__(plugin_)?acme-bridge[_-]`）が効かなくなる**
- 更新に追いつくには、毎回の写し直しと書き換えの規則の保守が要る。plugin の作者の想定外の形なので、壊れても気づきにくい
- 利点: claude に渡す plugin が 1 つで済む。名前がぶつからない

**案 2: 元の plugin はそのまま読ませ、同梱の MCP だけを中継に回す（推し）**

- ccc2 は外の plugin ごとに**写し**（shadow）を作る。写しは元と**同じ名前・同じ並び**（`<marketplace>/<plugin>/<バージョン>/`）にし、
  中身は元のファイルへのシンボリックリンク。**`.mcp.json` だけを ccc2 が作り**、同じサーバー名で gateway の URL を指す
  （plugin.json に `mcpServers` が書いてあれば、写しの plugin.json はそれを外して作る）
- **試しの結果**: 写しの根（バージョンのディレクトリ）は本当のディレクトリにし、子（`skills/`・`hooks/` など）はディレクトリごとのリンクで足りる。
  根そのものをリンクにすると `.mcp.json` を差し替えられない。`.claude-plugin/` は、plugin.json を作り直すときだけ本当のディレクトリにする
- 道具の名前は `mcp__plugin_acme-bridge_<サーバー>__*` のまま変わらない → hooks の matcher・人間が書いた権限ルールがそのまま効く
- `${CLAUDE_PLUGIN_ROOT}` は写しのディレクトリ。中はリンクなのでスクリプトはそのまま動く。隣の plugin を探すものは、
  依存する plugin（`plugin.json` の `dependencies`）も同じ束に写すので見つかる（Python の `os.path.abspath(__file__)` はリンクを辿らないので、写しの並びで探す）
- **元の plugin のファイルは一切書き換えない**。plugin の `.mcp.json` も元のまま（読むだけ）
- 二重につながない: 元の plugin は claude の `enabledPlugins` に入れず（ccc2 の store にだけある）、claude が読むのは写しだけ。
  写しの `.mcp.json` は gateway しか指さない
- 欠点: 写しを作る手間。リンク先のファイルを plugin の側が実行時に書き換える作り（まれ）だと、全アカウントで共有される
  → `CLAUDE_PLUGIN_DATA`（plugin のデータ）はアカウントごとの `claude/plugins/data/` のままにする

**案 2'（案 2 の軽い形）: `--plugin-dir-no-mcp <元の本体>` と、gateway 向けの MCP を別に渡す**

- 元の本体をそのまま `.mcp.json` 抜きで読ませる口が Claude Code にあるらしい（1.5。隠しの引数で、確かめていない）
- ただし、gateway 向けの MCP を同じ plugin の名前で出す方法が無い（`--mcp-config` で出すと `mcp__<サーバー>__*` になり、
  matcher が `(plugin_)?` を許していなければ効かない）。**道具の名前を保てないので、案 2 の写しを推す**。
  隠しの引数が正式になり、同じ名前で MCP を足す口ができたら見直す

### 4.2 同梱の MCP の定義の読み方

- 読むもの: 本体の `.mcp.json` と `plugin.json` の `mcpServers`（両方あればまとめる）
- `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}` は、gateway が先へつなぐときに展開する
  （`CLAUDE_PLUGIN_ROOT` は本体の場所、`CLAUDE_PLUGIN_DATA` はアカウントの場所、環境変数はアカウントの env と secret だけ。
  ccc2 の環境変数を丸ごとは渡さない）
- 種類ごと
  - `http`・`sse`: gateway が先へ HTTPS でつなぐ
  - `stdio`: gateway が子のプロセスとして起動する（作業ディレクトリ・環境変数は上の規則。7.2）
  - `.mcpb` の同梱（user_config を持つもの）: 値は ccc2 の secret か設定で渡す。初めは対象外にし、画面で「未対応」と出す
- 同じサーバーの**指紋**（種類・URL か command と args・見出しの名前）を `catalog.json` に記録する。指紋が変わったら 6 章の扱い

### 4.3 写しの `.mcp.json`（ccc2 が作る例。名前は架空）

```json
{
  "mcpServers": {
    "acme-bridge-wiki": {
      "type": "http",
      "url": "http://127.0.0.1:${CCC2_GW_PORT}/a/<アカウントID>/p/acme-bridge/s/acme-bridge-wiki",
      "headers": { "Authorization": "Bearer ${CCC2_GW_KEY}", "X-Ccc2-Agent": "${CCC2_AGENT}" }
    }
  }
}
```

- `CCC2_GW_PORT`・`CCC2_GW_KEY`・`CCC2_AGENT` は `ccc2 exec` が起動の瞬間に環境変数で渡す（ディスクに鍵を書かない）。
  **試しの結果**、plugin の `.mcp.json` の `${…}` は url・headers とも展開される（代わりの手は要らない）。
  ただし決まっていない変数は `${X}` の文字のまま送られ、claude は止まらない。gateway は `${` が残った要求（パス・見出し）を拒み、
  `ccc2 exec` は必ず変数を入れる
- `CCC2_GW_KEY` は gateway に入るための鍵で、先の MCP のトークンではない。漏れても同じアカウントの gateway に入れるだけ（7.5）

### 4.4 ぶつかるときの決まり

| ぶつかり | 決まり |
|---|---|
| 写しと同じ名前の plugin が `claude/` の `enabledPlugins` にもある（人間が `/plugin` で入れた） | ccc2 が配る settings.json で `enabledPlugins` から外す（profile の正から外し、画面で「ccc2 の管理に移しますか」と聞く。10 章） |
| 2 つの plugin が同じサーバー名を出す | 道具の名前は plugin の名前を含むのでぶつからない。gateway のパスも plugin ごとに分ける |
| profile/mcp.json と plugin の同梱が同じ先（URL）を指す | 別のサーバーとして扱う（トークンも別）。画面で重複を示す。まとめるかは人間が決める |
| claude.ai のコネクタ | gateway の外。消すなら `disableClaudeAiConnectors`（12 章 D7） |
| plugin の hooks が「MCP の道具の名前」を前提にしている | 案 2 なら名前は変わらない。案 1 では壊れる（4.1） |

---

## 5. アカウントごとの管理とレベル

### 5.1 決めるもの

- **台帳（全体）** `~/.ccc2/plugins/catalog.json`: plugin ごとに 出どころ（marketplace の名前と source）・バージョン・git の sha・
  同梱の MCP の指紋・**レベル**（その plugin と MCP が扱う情報の最も高いレベル）
- **アカウントごと** `accounts/<ID>/profile/plugins.json`: 使う plugin、出す先（Main / Epic Agent / 両方）、MCP ごとの入り切り
- skill（plugin に属さないもの）は今の `profile/skills/` のまま。どれを出すかを `plugins.json` で選べるようにする

### 5.2 レベルとの関係

- plugin のレベル L の plugin は、**レベルが L 以上のアカウントにだけ**出せる（B < A < S）。レベルの低いアカウントの
  `plugins.json` に書いても、ccc2 は束に入れず、画面に理由を出す
- レベルは人間が画面で決める（エージェントは書けない）。**初めの値は、最初に入れたアカウントのレベル**（12 章 D3）
- 下のレベルのアカウントの Main session の道具には、上のレベルの plugin の**名前も出さない**（一覧・検索の結果から外す）
- **トークン・同意はアカウントごと**。同じ MCP を 2 つのアカウントで使っても、それぞれで同意する（7.5。共有しない）
- gateway はアカウントごとのプロセスで、自分のアカウントの台帳とトークンしか読まない
- plugin の本体（ファイル）は全アカウントで共有してよい（中身は公開の marketplace のもの）。ただし plugin のデータ
  （`CLAUDE_PLUGIN_DATA`）とトークンはアカウントごと

### 5.3 導入の store

- 導入・更新・依存の解決は、Claude Code の仕組みをそのまま使う: ccc2 専用の設定のディレクトリ `~/.ccc2/plugins/store/` を
  `CLAUDE_CONFIG_DIR` にして `claude plugin install <plugin>@<marketplace> --json` などを ccc2 が動かす
  （marketplace からの取得はここでだけ起きる。**人間の承認の後**）
- エージェントの `claude/` には plugin を入れない。束は store の本体から作る

---

## 6. plugin を入れる・外す・更新するときの MCP の変わり方

| 操作 | gateway の MCP | 動いているセッション | 新しいセッション |
|---|---|---|---|
| 入れる | 同梱の MCP を足す（認証が要れば「同意待ち」） | **起動し直しが要る**（新しい写しは `--plugin-dir` で起動時にだけ渡せる。試しの結果、渡し済みの写しの `.mcp.json` を書き換えたなら `/reload-plugins --force` で足りる） | 写しが束に入り、すぐ使える |
| 外す | その plugin のサーバーの道具の一覧を空にし `list_changed` を送る。呼ばれたら「外しました」のエラー | 道具はすぐ消える（起動し直し不要）。hooks・skill は起動し直すまで残る | 束から消える |
| 更新（MCP の定義が同じ） | そのまま | hooks・skill は起動し直すまで古いバージョン（古い写しは使い終わるまで消さない） | 新しいバージョン |
| 更新（サーバーが増えた） | 足す | 起動し直しが要る | 使える |
| 更新（サーバーが減った） | 外すと同じ | すぐ消える | 消える |
| 更新（**先の URL・command が変わった**） | **新しいサーバーとして扱い、古いトークンを新しい先へ送らない**。同意し直しを人間に頼む | 古いセッションも新しい先へ切り替わる（名前が同じなので `list_changed` で済む）。同意が済むまで「同意待ち」のエラー | 同じ |
| 更新（先の道具が変わった） | 先の `list_changed` をそのまま伝える | 起動し直し不要 | — |

- 「起動し直しが要る」ときは、Main session に知らせ、人間に「いま起動し直すか / 次の起動からでよいか」を聞く（D9。① で実装）。
  Epic Agent は次に起こすときから（作業中の Epic を勝手に止めない）
- **試しの結果**: `/reload-plugins --force` は、既に渡している写しの中身（`.mcp.json` のサーバーの増減・hooks）の変化を起動し直しなしで読ませられる。
  ただしプロンプトのキャッシュを捨てる（その会話の費用が上がる）ので、使うなら人間に聞いてから。新しい plugin の追加とバージョンの更新
  （写しのパスが変わる）は起動し直しが要る
- 中継の側で済むもの: **道具の一覧の中身**（減る・変わる・先の道具が増える）、**先の URL の付け替え**、**認証の状態**
- 起動し直しが要るもの: **サーバーの数が増える**こと、**hooks・skill・command・agents** の変化、plugin そのものの追加
- 起動し直しを減らす別案（比べるため）: gateway を claude からは**サーバー 1 つ**（例: `ccc2-gw`）に見せ、全部の道具をまとめて出す。
  増減はすべて `list_changed` で済むが、道具の名前が `mcp__ccc2-gw__<plugin>_<サーバー>_<道具>` になり、plugin の hooks・権限ルールが効かない。
  plugin に属さない MCP（profile/mcp.json のもの）だけならこの形でもよい（12 章 D6）

---

## 7. MCP の中継（gateway）

### 7.1 プロセス

- **アカウントごとに 1 つの常駐プロセス** `ccc2 gateway --account <ID>`。GUI が起動し、実行基盤（ccc2-runtime）と同じく
  GUI を閉じても動き続ける（エージェントが動いている間は要るため）
  - 同じ実行ファイル（`ccc2`）なので、Keychain の ccc2 の項目を確認なしで読める
  - API の中継（`ccc2 exec`・claude 1 つにつき 1 つ）とは別にする。トークンと先との接続は claude の起動し直しをまたいで保ちたいため
- GUI とは制御の unix socket（`accounts/<ID>/gw/control.sock`、所有者だけ）で話す: 状態の読み取り、同意の開始、台帳の読み直し
- 比べた案: GUI のプロセスの中に置く（作りは軽いが、ccc2 を終えると動いているエージェントの MCP が切れる）／
  claude 1 つにつき 1 つ（`ccc2 exec` の中。トークンの共有と更新が難しい）

### 7.2 トランスポート

- **claude → gateway**: MCP の Streamable HTTP（`127.0.0.1` のランダムなポート、TLS なし）。パスは `/a/<ID>/p/<plugin>/s/<サーバー>`
  - 鍵（`Authorization: Bearer`）が合わなければ 401。アカウント ID がパスと鍵で食い違えば拒む（他のアカウントのものを呼べない）
  - `X-Ccc2-Agent`（`main`・`epic-<n>`）で、どのエージェントの呼び出しかを記録する（Task Board の利用量・記録に使う。内容は残さない）
  - `X-Ccc2-Cwd`（エージェントの作業ディレクトリ。段階 ③ の D1 = B）で、セッションごとの stdio の子をその場所で起動する。
    アカウントの範囲（worktree・Main の作業ディレクトリ・Project）の外は使わない（`docs/ccc2-mcp-gateway.md` 7.1）
  - **試しの結果**、loopback の http は使える（TLS も橋渡しも要らない）。claude は最初に `server/discover` を送るので、
    gateway は知らなければ -32601 を返す（claude は `initialize` に戻る）。SSE を開く `GET` は 405 でよい
- **gateway → 先**: `http`/`sse` は HTTPS。`stdio` は子のプロセス（エージェントの MCP のセッションごとに 1 つ起動するのを基本にする。
  状態を持つ stdio のサーバーを複数のセッションで共有すると混ざるため。軽いものは共有を選べるようにする）。
  作業ディレクトリは、定義の `cwd` があればそこ、無ければセッションごとの子はエージェントの作業ディレクトリ、共有の子は `CLAUDE_PLUGIN_DATA`
- **セッションの対応**: claude の MCP のセッション 1 つに、先のセッション 1 つを対応させる（`Mcp-Session-Id` を付け替える）。
  JSON-RPC の id は付け替えて返す
- **道具の一覧の変化**: 先からの `notifications/tools/list_changed` はそのセッションへ伝える。台帳の変化（外す・URL の付け替え）では gateway が自分で送る
- **長い結果・ストリーミング**: 応答を溜め込まず流す（SSE のまま中継）。`notifications/progress`・`notifications/cancelled` も伝える。
  1 つの応答の上限（例 50MB）を超えたら切ってエラーにする。claude の側の上限（`MAX_MCP_OUTPUT_TOKENS`・`MCP_TOOL_TIMEOUT`）は今のまま
- **先からの問い合わせ**（elicitation・sampling・roots）: そのまま claude へ渡す（gateway は中身を見ない）
- **記録**: 呼び出しの記録には道具の名前・時刻・結果の大きさ・成否だけ。引数と結果の中身は残さない

### 7.3 障害のとき

| 起きたこと | 扱い |
|---|---|
| 先がつながらない・5xx | その呼び出しは `isError` で「先につながりません（サーバー名）」。指数で待ってつなぎ直す。画面の状態を「つながらない」に |
| 先が 401・トークン切れ | refresh で取り直して 1 回だけやり直す（8.2）。だめなら「同意待ち」にして人間に知らせ、呼び出しは理由つきのエラー |
| gateway が落ちた | GUI が見張って起動し直す（同じポートと鍵。ポートは `gw/state.json` に記録）。claude の側は次の呼び出しでつなぎ直す（自動でつなぎ直すかは確かめていない。だめなら Main に知らせて起動し直しを勧める） |
| gateway が起動できない | エージェントは起動してよい（ccc2 自身の MCP は gateway を通らない）。中継の MCP が使えないことを画面と Task Board に出す（ユーザー方針「機能を止めて理由を出す」） |
| 先が遅い | 呼び出しの時間の上限は先ごとに設定（既定は claude の上限より少し短く）。超えたら先へ `cancelled` を送ってエラー |

### 7.4 トークンの保管

- Keychain に**アカウントごとに 1 項目**（サービス `ccc2`・アカウント `mcp:<ID>`、JSON）。中身はサーバーの指紋ごとの
  access token・refresh token・期限・OAuth の client の登録（動的に登録したもの）
- 今の `vault`（1 項目）に入れない理由: MCP のトークンは refresh で頻繁に書き換わる。アカウントごとに分ければ、他のアカウントの値を読まずに済む
- gateway はメモリに持ち、書くのは取り直したときだけ。値は記録・画面・Task Board・エラー文に出さない
- **エージェントには見せない**: claude が持つのは gateway の鍵だけ。claude の Keychain の項目（claude が自分で持つ MCP のトークン）は、
  ccc2 の管理に移した後は使わない（10 章で消し方を書く）

### 7.5 アカウントの間で混ざらないこと

- gateway のプロセス・ポート・鍵・Keychain の項目・台帳の読み込みが、すべてアカウントごと
- トークンの鍵は「アカウント ID + plugin + サーバー + 先の指紋」。指紋が変われば別のトークン（古い先のトークンを新しい先へ送らない）
- 鍵が漏れたとき: 同じ OS ユーザーの中の「うっかり」を防ぐ分離であることは今の方針と同じ（accounts.md 7.4）。
  下のレベルのアカウントのエージェントは、上のレベルのアカウントの保存場所を Read できない（今の権限ルール）ので、
  鍵（環境変数・`gw/state.json`）を読む道はふさがっている（Bash からの直接の読み出しまでは防げない）

---

## 8. 認証の状態の管理と自動のつなぎ直し

### 8.1 状態

サーバーごとに: `未確認` → `使える（期限）` / `同意待ち` / `取り直しに失敗` / `先がつながらない` / `未対応（.mcpb など）`。
値は含めないので、画面・Task Board・Main session の道具に出してよい（GitHub のトークンの状態と同じ扱い）

### 8.2 自動でするもの

- 期限が分かれば、切れる 10 分前に refresh token で取り直す（GitHub の取り方の口と同じ間合い）
- 401 なら 1 回取り直してやり直す。同じ呼び出しで 2 回目の 401 なら「同意待ち」
- 取り直しの失敗が続くときは間を空ける（人間への知らせを連打しない）
- 見出しの固定のトークン（PAT など）を使うサーバー: 値は ccc2 の secret から gateway が見出しに入れる（claude には渡さない）。
  401 なら「secret を直してください」と知らせる

### 8.3 人間に頼むもの（OAuth の同意）

- MCP の認可の仕組み（先の保護されたリソースの情報 → 認可サーバー → 動的な client の登録 → PKCE つきの認可のコード）を gateway が行う
- 同意の画面を開くのは人間の操作から: Main session に「同意待ち」が届き、画面の知らせと設定の画面の「ブラウザで同意する」ボタン。
  押すと既定のブラウザで認可の URL を開く。戻り先は gateway の `http://127.0.0.1:<ポート>/oauth/callback/<ランダム>`
  （ブラウザが開けない環境では URL を表示し、戻り先の URL を貼り戻す。`claude mcp login --no-browser` と同じ形）
- 通ったら状態を「使える」にし、待っていたエージェントには Main session から続きを促す（認証エラーで止まったエージェントの扱いと同じ。accounts.md 5 章）
- 今の ghtkn と同じく、知らせは「[アカウント] plugin のサーバーの同意が要ります」だけで、中身は出さない
- エージェントの側: 同意待ちの道具を呼ぶと「人間の同意を待っています（ccc2 が頼みました）」のエラーが返る。
  claude が自分で出していた `authenticate` の道具は出なくなる（gateway は claude からは認証の要らないサーバーに見えるため）。
  代わりに Main session の道具 `mcp_auth_request`（9 章）で人間に頼む

---

## 9. Main session への依頼で plugin を入れる・外す・一覧を見る

### 9.1 道具（Main session だけ。Epic Agent には出さない）

| 道具 | 中身 |
|---|---|
| `plugin_list` | このアカウントで使っている plugin（バージョン・出す先・同梱の MCP と認証の状態・更新の有無）と、入れられる plugin（レベルで出せないものは除く） |
| `plugin_search(query)` | 手元の marketplace の写しから探す（取り直しはしない。古ければそう書く） |
| `plugin_install_request(plugin, marketplace?, to=main|worker|both, reason)` | **人間の確認を作るだけ**。入れるのは承認の後の ccc2 |
| `plugin_remove_request(plugin)` | 同上 |
| `plugin_update_request(plugin)` | 同上。MCP の定義・hooks の差分を確認に載せる |
| `mcp_status` | gateway のサーバーごとの状態（値は含めない） |
| `mcp_auth_request(server)` | 人間に同意を頼む知らせを出す |

- 道具の返す文は「人間に確認を出しました（#番号）。承認されたら知らせます」まで。承認・拒否・入れた結果は [ccc] の知らせで届く
- marketplace を足すこと（新しい出どころ）は道具に作らない。人間が画面で足す（出どころを広げる操作は人間が直接決める）

### 9.2 人間の確認（承認の画面に出すもの）

- plugin の名前・バージョン・git の sha・**出どころ**（marketplace の名前と source。公式・社内・その他の区別）
- 中身の一覧（`claude plugin details` 相当）: skill・command・agents・**hooks の command の全文**（任意のコマンドを動かすため）
- 同梱の MCP: 種類・先の URL か command・認証の要否
- **レベル**: plugin のレベル（初めての plugin なら、このアカウントのレベルを入れる案）と、入れられるアカウント
- 依存する plugin（一緒に入るもの）
- **起動し直しの要否**: 「Main session は起動し直しが要ります。Epic Agent は次に起こすときから」
- ボタン: 承認 / 拒否（理由）。marketplace が求めるコマンドの導入（`--accept-command`）は、そのコマンドの全文を出して別に承認させる

### 9.3 画面

- 設定の画面に「plugin」の欄（アカウントごと）
  - 一覧: 名前・バージョン・出どころ・レベル・出す先（Main / Epic Agent）・MCP（サーバーごとに状態と「ブラウザで同意する」「取り直す」）・更新あり
  - 操作: 入れる（marketplace から選ぶ）・外す・更新・出す先の切り替え・MCP ごとの入り切り・レベルの変更（人間だけ）
  - 確認待ちの依頼（Main session からのもの）を承認・拒否
  - marketplace の一覧と追加・取り直し（取り直しはネットワークを使うので押したときだけ）
- ボードの上の知らせ: 「同意待ち」「起動し直しで効く変更があります」

---

## 10. 今の設定から移る方法

1. ccc2 を新しいバージョンにしても、**初めは何も変えない**（`profile/plugins.json` が無ければ今の形で起動する）
2. 設定の画面の plugin の欄で、今 `enabledPlugins` にある plugin を並べ、「ccc2 の管理に移す」を人間が選ぶ
   - ccc2 は store に同じ plugin・同じバージョンを入れる（取得にネットワークを使う。承認の後）。
     取得しない案として、今の `claude/plugins/cache/...` の本体を store へ写す道も作る（git の sha を確かめる）
   - profile の settings.json の `enabledPlugins` から外し、`plugins.json` に書く
3. 同梱の MCP の認証は**移せない**（claude が自分の Keychain の項目に持っていて、ccc2 は読まない）。
   移した後に gateway で同意し直す。済んだら claude の側のトークンは `claude mcp logout <name>` で消すよう案内する
4. profile/mcp.json のサーバーは**すべて** gateway に載せる（D6 の答え）。gateway ができた段階で `--mcp-config` に profile/mcp.json を渡すのをやめ、
   ccc2 のアカウントの plugin（`ccc2-<ID>`）の `.mcp.json` に gateway 向けで並べる。同意は移せないので gateway で同意し直す
5. 写しの `CLAUDE_PLUGIN_DATA` は `<CLAUDE_CONFIG_DIR>/plugins/data/<plugin>-inline` になる（試しの結果）。`/plugin` で入れていたときの
   データ（`<plugin>-<marketplace>` と見込む。確かめていない）を使い続けたい plugin は、移すときに写す
6. 動いているセッションは起動し直すまで古い形のまま。全部起動し直した後に、古い形への戻し方（`plugins.json` を消す）を残す

---

## 11. 案ごとの利点・欠点・危うさ

| 案 | 利点 | 欠点・危うさ |
|---|---|---|
| **第一の案（ccc2 の plugin の束 + 外の plugin の写し + gateway）** | トークンを ccc2 だけが持てる。アカウント・レベルで出す plugin を決められる。道具の名前が変わらず plugin の hooks がそのまま効く。元の plugin を書き換えない | 作るものが多い（gateway・写し・store・確認の画面）。MCP のサーバーが増えると起動し直しが要る。確かめていない Claude Code の振る舞い（1.5）に頼るところがある |
| 案 1（1 つにまとめ直す） | claude に渡す plugin が 1 つ | パスと名前の書き換えで plugin の hooks が黙って壊れる（4.1）。更新のたびに写し直しが要る |
| 案 2'（`--plugin-dir-no-mcp`） | 写しが要らない | 隠しの引数。道具の名前を保てない |
| gateway を 1 つのサーバーに見せる | 増減を起動し直しなしで反映 | 道具の名前が変わり hooks・権限ルールが効かない |
| 今のまま（claude が直接つなぐ）+ ccc2 は導入の管理だけ | 作りが小さい。Claude Code の更新に追いやすい | トークンを claude が持つ（エージェントの環境から読める場所にある）。認証の状態を ccc2 が知らない。アカウントのレベルで MCP の認証を分けられない |

共通の危うさ:

- plugin の hooks は任意のコマンドを動かす。入れる前の確認に hooks の全文を出すのはこのため
- Claude Code のバージョンが上がると、plugin の読み方（写しのリンクの扱い・道具の名前の規則・隠しの引数）が変わりうる。
  起動のときに束の読み込みを確かめる仕組み（debug の記録を読むなど）が要る
- gateway は先の MCP の応答の中身を見ない。先の MCP がエージェントに渡す内容（下のレベルに出してはいけない情報）は、plugin のレベルの決め方だけで守る

---

## 12. 人間が決めること（推し付き）

F68 で人間が答えた。D6 だけが推しと違う（**すべて gateway に載せる**）。

| # | 決めること | 選択肢 | 推し | 答え（F68） |
|---|---|---|---|---|
| D1 | 外の plugin の扱い | 案 1 まとめ直す / **案 2 写し（同じ名前で `.mcp.json` だけ gateway 向け）** / 案 2' 隠しの引数 | 案 2。道具の名前と並びが変わらず、元の plugin を書き換えない | 推しどおり（案 2 写し） |
| D2 | 束の渡し方 | **`--plugin-dir`** / `CLAUDE_CODE_PLUGIN_DIRS` / `claude/plugins` に置く / 手元の marketplace | `--plugin-dir`（help で確かめた正式の口） | 推しどおり（`--plugin-dir`。試しの結果、写しを 1 つずつ渡す） |
| D3 | plugin のレベルの初めの値 | **最初に入れたアカウントのレベル** / 常に S（人間が下げる）/ 常に B | 最初に入れたアカウントのレベル。人間が画面で上げ下げできる | 推しどおり（最初に入れたアカウントのレベル。人間が画面で変える） |
| D4 | ccc2 自身の MCP を plugin に入れるか | 入れる / **入れない（今の `--mcp-config`）** | 入れない。道具の名前が変わり、役割の説明・テストを全部直すことになる | 推しどおり（入れない） |
| D5 | アカウントの skill・command を ccc2 の plugin に入れるか | 入れる（呼び名が `ccc2-<ID>:<名前>` になる）/ **今の `claude/skills/` などに配るまま** | 今のまま。ccc2 の plugin には gateway の MCP と ccc2 が作る hooks だけを入れる（呼び名を変えない） | 推しどおり（今のまま） |
| D6 | plugin に属さない MCP（profile/mcp.json）を gateway に載せるか | **サーバーごとに人間が選ぶ** / 全部載せる / 載せない | サーバーごとに選ぶ。載せるものは ccc2 の plugin の `.mcp.json` に並べる | **全部載せる**（推しと違う。3.2・10 章を直した） |
| D7 | claude.ai のコネクタ | 切る（`disableClaudeAiConnectors`）/ **アカウントごとに選ぶ（既定は今のまま）** | アカウントごとに選ぶ。トークンを ccc2 だけが持つ方針を徹底するなら切る | 推しどおり（アカウントごと。既定は今のまま） |
| D8 | 同じ MCP の同意をアカウントの間で共有するか | 共有する / **共有しない** | 共有しない（レベルの分離を崩さない） | 推しどおり（共有しない） |
| D9 | plugin を入れたとき動いている Main session | 自動で起動し直す / **人間に聞く** / 次の起動まで待つ | 人間に聞く | 推しどおり（人間に聞く。① で実装） |
| D10 | 段階の順 | **① 導入の管理（store・確認・束）→ ② gateway（http の先・OAuth）→ ③ stdio の先・移行の画面** / gateway から | ①から。① だけでも「Main に頼んで入れる・外す」とレベルでの出し分けが使える | 推しどおり（① → ② → ③） |
| D11 | 実装の前に確かめる Claude Code の振る舞い | 1.5 の「確かめていない」項目を、偽の MCP（127.0.0.1 の手元のサーバー）と偽の plugin で試す | 実装の最初の Task にする（本物の外の MCP にはつながない） | 推しどおり（Epic #158 で試した。`docs/ccc2-plugin-claude-trial.md`） |

---

## 13. gateway の MCP の扱い（段階 ② の決まり）

段階 ② で gateway を作った（Epic #162。使い方と試しの手順は `docs/ccc2-mcp-gateway.md`）。段階 ① の「claude が先へ直接つなぐ」形は、
gateway を切ったアカウントの形として残す。

- **アカウントの設定 `mcp_gateway`（既定は切）で入り切りする**。切っていれば段階 ① の形のまま（写しの `.mcp.json` は元の定義の写し、
  profile/mcp.json は `--mcp-config`）。入れると次のようになる（Main session・Epic Agent は起動し直すと効く）
- **gateway に載せるのは `type: "http"` の先だけ**（`type` が無く `url` だけのものも http とみなす。段階 ③ で sse・stdio も足した。下の注）
  - plugin の写しの `.mcp.json`: http のサーバーを同じサーバー名で gateway の URL（4.3 の形）に替える。道具の名前・hooks の matcher は変わらない
  - profile/mcp.json（D6）: http のサーバーを ccc2 のアカウントの plugin `ccc2-<ID>`（束の `<世代>/ccc2/account`）の `.mcp.json` に並べる。
    道具の名前は `mcp__<サーバー>__*` から `mcp__plugin_ccc2-<ID>_<サーバー>__*` に変わる（人間が書いた権限ルールは書き直しが要る）
  - **段階 ③ で `stdio`・`sse` も載せた**（Epic #164）。stdio は gateway が子のプロセスとして起動し（既定はエージェントのセッションごとに 1 つ。
    人間が選んだものだけ共有）、sse は gateway が先へつなぐ（認証・つなぎ直し・list_changed は http と同じ）。gateway が知らない種類（`ws` など）だけ
    claude が直接つなぐ。決まりは `docs/ccc2-mcp-gateway.md` の 7 章
  - `headersHelper`・固定の OAuth client（`oauth.clientId`）・`.mcpb` は gateway では未対応（状態に「使えません」と出し、先へつながない）
- 認証は gateway が行い、トークンは Keychain のアカウントごとの項目（`mcp:<ID>`）に置く（D8。7.4・8 章）。claude の `authenticate` の道具は出ない。
  同意が要ると、ccc2 が Main session に知らせ（`[ccc]`）、macOS の通知・Slack に出し、人間が設定 → plugin の MCP の欄で「ブラウザで同意する」を押す
- ccc2 自身の MCP（`mcp__ccc2__*`）は D4 のとおり `--mcp-config` のまま。`--strict-mcp-config` は付けない（付けると plugin の MCP も外れる）
- **D3（`/reload-plugins --force` を使うか。F70）の答えの案**: 使わない（推し）。gateway は「外す」「先の URL の付け替え」「先の道具の変化」
  「同意が済んだ」を `notifications/tools/list_changed` で起動し直しなしに伝えられる（本物の claude で確かめた。`docs/ccc2-plugin-claude-trial.md` 10 章）。
  サーバーが増える・plugin が増える・更新は、写しの世代（パス）が変わるので `--force` でも読めず、起動し直しが要る（6 章の問いのまま）。
  別案は `docs/ccc2-mcp-gateway.md` の 6 章
