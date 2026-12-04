# plugin の写しと gateway の前提を claude 2.1.333 で試した結果

`docs/ccc2-plugin-mcp-gateway-design.md`（以下「設計」）の 1.5 章・4 章・6 章が置いている前提を、
偽の MCP（gateway の代わり）と偽の plugin で動かして確かめた。名前はすべて架空（`acme-bridge`・`acme-tools`・`acme-market`）。

- 試した claude: `~/.local/share/claude/versions/2.1.333`（`~/.local/bin/claude` のリンク先）
- ネットワークは使っていない。claude は 127.0.0.1 の**偽の Anthropic Messages API**（`fake_api.py`）にだけつなぎ、
  MCP は 127.0.0.1 の**偽の MCP**（`fake_mcp.py`、http・TLS なし）にだけつないだ
- claude は `env -i` で環境を空にし、試し用のホーム・`CLAUDE_CONFIG_DIR`（`tmp/plugin-trial/home/`）で動かした。
  既存の `~/.claude/`・`~/.ccc2/` は読み書きしていない
- `ENABLE_TOOL_SEARCH=false` を付けた（付けないと MCP の道具が遅れて読み込む形になり、偽の API から直接呼べないため）

## 0. 結論（まとめ）

| # | 項目 | 結果 | 設計の前提との関係 |
|---|---|---|---|
| 1 | loopback の http の MCP | つながる・道具が出る・呼べる | 前提どおり。7.2 の「だめなら sse か stdio の橋渡し」は要らない |
| 2 | 写し（リンク）で plugin が読めるか・道具の名前・hooks・`${CLAUDE_PLUGIN_ROOT}` | 読める。名前は `mcp__plugin_<plugin>_<server>__<tool>`。hooks（PreToolUse の matcher・SessionStart）が効く。`${CLAUDE_PLUGIN_ROOT}` は**写しのパス**（リンクを辿らない） | 前提どおり。**子のディレクトリごとのリンクで足りる**（ファイルごとでもよい）。`CLAUDE_PLUGIN_DATA` の名前だけ違う（後述） |
| 3 | `.mcp.json` の `${ENV}` の展開 | url・headers とも展開される。`${X:-既定}` も効く。決まっていない変数は**そのまま `${X}` の文字で送られる**（警告のみでつなぐ） | 前提どおり。4.3 の「だめなら URL に鍵を書く」は要らない。ただし変数が無いときの守りが要る |
| 4 | `--plugin-dir` の渡し方 | 「plugin 1 つ」か「plugin を並べた親（子 1 段だけ）」。`<marketplace>/` や束の一番上を渡すと**何も読まない**。繰り返せる | **設計と違う**。`<束>/<marketplace>/<plugin>/<バージョン>/` を plugin ごとに `--plugin-dir` で並べて渡す |
| 5 | `/reload-plugins` | MCP が変わるときは `/reload-plugins` だけでは**断られ**、`/reload-plugins --force` で新しい plugin・サーバー・hooks が使える | **設計より良い**。6 章の「起動し直しが要る」の一部は `--force` の読み直しで済む（条件つき） |
| 6 | `--strict-mcp-config` | plugin の MCP も外れる（skill・hooks は残る） | 確かめた。ccc2 は plugin の MCP を使うなら付けてはいけない |

## 1. loopback の http の MCP

- 確かめ方: 写しの `.mcp.json` に `type: "http"`、`url: "http://127.0.0.1:${CCC2_GW_PORT}/a/trial/p/acme-bridge/s/acme-bridge-wiki"` を書き、
  `claude -p` で起動。偽の API が `mcp__…__ping` を呼ぶ tool_use を返し、偽の MCP が受けた要求を記録
- 結果
  - init の `mcp_servers` に `plugin:acme-bridge:acme-bridge-wiki`（`status: connected`、`source: plugin`）が出て、道具が呼べた
  - claude が送った順: `server/discover`（`mcp-protocol-version: 2026-07-28`）→ 偽の MCP が -32601（無い）を返すと
    `initialize` に戻る → `notifications/initialized` → `GET`（SSE の流れを開こうとする。405 を返しても問題なし）→ `tools/list` → `tools/call`
  - `--debug-file` の中で、見出しの `Authorization`・`X-Ccc2-Agent` の値は `[REDACTED]` になっていた（鍵がログに出ない）
- 設計への意味
  - 前提どおり。7.2 の代わりの手（sse・stdio の橋渡し）は要らない
  - gateway は `server/discover` を知らなければ -32601 を返せばよい（新しいバージョンの手順に対応するなら別途）。`GET` は 405 でよい

## 2. 写し（シンボリックリンク）で plugin が読めるか

写しの作り方を 3 通り試した（どれも `.mcp.json` 以外は元へのリンク）。

| 作り方 | 中身 | 読めたか | 使った `.mcp.json` | `${CLAUDE_PLUGIN_ROOT}` |
|---|---|---|---|---|
| dirlink | バージョンのディレクトリは本物。子の `.claude-plugin/`・`hooks/`・`skills/` は**ディレクトリごとのリンク**。`.mcp.json` は本物 | 読めた | 写しのもの（gateway） | 写しのパス |
| filelink | ディレクトリは全部本物、**ファイルを 1 つずつリンク**。`.mcp.json` は本物 | 読めた | 写しのもの（gateway） | 写しのパス |
| rootlink | バージョンのディレクトリそのものが元へのリンク | 読めた | **元のもの**（差し替えられない） | リンクのパス（辿らない） |

- 道具の名前: `mcp__plugin_acme-bridge_acme-bridge-wiki__ping`（前提どおり）。skill は `acme-bridge:acme-bridge-hello`
- hooks: `hooks/hooks.json` の
  - `SessionStart` が起動時に動き、標準出力が会話の初めに文脈として入った（偽の API で確かめた）
  - `PreToolUse` の matcher `^mcp__(plugin_)?acme-bridge[_-].*` が道具の呼び出しの前に動いた
  - コマンドの `${CLAUDE_PLUGIN_ROOT}` も、hook の環境変数 `CLAUDE_PLUGIN_ROOT` も写しのパス。スクリプトの `$0` も写しのパス
- `CLAUDE_PLUGIN_DATA` は `<CLAUDE_CONFIG_DIR>/plugins/data/acme-bridge-inline`。`--plugin-dir` の plugin の出どころは `acme-bridge@inline` と出る
- 権限のルール `mcp__plugin_acme-bridge_acme-bridge-wiki`（settings.json の `permissions.allow`）が写しの道具に効いた
- 設計への意味
  - 4.1 案 2 の前提どおり。**写しは「バージョンのディレクトリは本物・子をディレクトリごとリンク・`.mcp.json` だけ本物」で足りる**
    （作るのが簡単で、元に増えたファイルにも追いつく）。ファイルごとのリンクも動くが、得はない
  - ただし `plugin.json` に `mcpServers` が書いてある plugin は、写しの `plugin.json` を作り直すので、`.claude-plugin/` は本物のディレクトリにし、
    `plugin.json` 以外をリンクにする（この形は試していない。filelink と同じ形なので動く見込み）
  - バージョンのディレクトリそのものをリンクにする形（rootlink）は `.mcp.json` を差し替えられないので使えない
  - **`CLAUDE_PLUGIN_DATA` の名前が `<plugin>-inline` になる**。marketplace から入れたときは `<plugin>-<marketplace>` の見込みなので、
    今まで人間が `/plugin` で入れて使っていた plugin のデータは引き継がれない。10 章（移る方法）に「`plugins/data/<plugin>-<marketplace>/` を
    `<plugin>-inline/` に写す」を足す。また名前に marketplace が入らないので、同じ名前の plugin を 2 つの marketplace から同時には出せない（4.4 に足す）

## 3. `.mcp.json` の `${ENV}` の展開

- 確かめ方: 写しの `.mcp.json` に次を書き、偽の MCP が受けたパスと見出しを記録
  - `url`: `http://127.0.0.1:${CCC2_GW_PORT}/…`、`headers`: `Authorization: Bearer ${CCC2_GW_KEY}`・`X-Ccc2-Agent: ${CCC2_AGENT}`
  - 別の plugin（`acme-envcheck`）で: url に `${CCC2_AGENT}`、見出しに `[${CCC2_UNDEFINED}]`・`${CCC2_UNDEFINED:-fallback}`・`${CLAUDE_PLUGIN_ROOT}`
- 結果

| 書いたもの | 受け取ったもの |
|---|---|
| url の `${CCC2_GW_PORT}`・`${CCC2_AGENT}` | 展開された（`/envcheck/main`） |
| `Bearer ${CCC2_GW_KEY}` | `Bearer trialkey123`（展開された） |
| `${CCC2_AGENT}`（見出し） | `main` |
| `${CCC2_UNDEFINED:-fallback}` | `fallback` |
| `[${CCC2_UNDEFINED}]`（決まっていない） | `[${CCC2_UNDEFINED}]` のまま送られた。ログに `Missing environment variables in plugin MCP config` の警告とエラーが出るが、**サーバーにはつないだ** |
| `${CLAUDE_PLUGIN_ROOT}` | 写しのパス |

- 設計への意味
  - 4.3 の前提どおり。鍵は環境変数で渡せばよく、写しの `.mcp.json` に鍵を書かなくてよい（「だめなら」の代わりの手は要らない）
  - 変数が欠けても claude は止まらず `${…}` の文字のまま送る。gateway は**見出しや URL に `${` が残っている要求を拒む**
    （鍵が合わないので普通は拒まれるが、理由を分かりやすくする）。`ccc2 exec` は 3 つの変数を必ず入れる

## 4. `--plugin-dir` の振る舞い

| 渡したもの | 結果 |
|---|---|
| `<束>/acme-market/acme-bridge/1.0.0`（バージョン） | 1 つの plugin として読む（`.mcp.json at its top marks it` とログに出る） |
| `<束>/acme-market/acme-bridge`（plugin） | 「plugin を並べた親」として子の `1.0.0` を読む |
| `<束>/acme-market`（marketplace） | **何も読まない**（`no manifest in acme-bridge, acme-tools`） |
| `<束>`（一番上） | **何も読まない** |
| `flat/`（`acme-bridge/`・`acme-tools/` を並べた親） | 子を両方読む。`plugin.json` の無い子（`acme-noman`）は**飛ばす** |
| `flat/acme-noman`（`plugin.json` が無い plugin を直接） | 読む。名前はディレクトリの名前。`.mcp.json`・`hooks/`・`skills/` があれば plugin とみなす |
| `--plugin-dir` を 2 回（バージョンを 2 つ） | 両方読む（繰り返せる） |
| `multiver/acme-bridge`（子に `0.9.0`・`1.0.0`） | **両方を読む**。hooks は先の `0.9.0` だけが登録され（`Skipping duplicate hook registration`）、skill は 2 つになる |
| `view/`（子がバージョンのディレクトリへのリンク） | 読む。ただし `${CLAUDE_PLUGIN_ROOT}` は `view/acme-bridge`（リンクを辿らない） |

- 決まり（2.1.333）: 渡したディレクトリの一番上に plugin の印（`.claude-plugin/plugin.json`・`.mcp.json`・`hooks/`・`skills/` など）があれば
  plugin 1 つ。無ければ「並べた親」とみなし、**子 1 段だけ**を、子に `.claude-plugin/plugin.json` があるときだけ読む。孫は見ない
- plugin の名前は `plugin.json` の `name`（バージョンのディレクトリ名 `1.0.0` ではない）
- 設計への意味（**設計と違う点**）
  - 1.5 の「plugin を並べたフォルダを渡すと子をそれぞれ読む」は 1 段だけ。`<marketplace>/<plugin>/<バージョン>/` の束を丸ごと 1 つ渡しても読めない
  - **渡し方の推し: plugin ごとに `--plugin-dir <束>/<marketplace>/<plugin>/<バージョン>` を並べる**
    - 束の並び（隣の plugin を `<marketplace>/<別の plugin>/<バージョン>/` で探すスクリプトのため）を保てる
    - 古いバージョンの写しを同じ `<plugin>/` の下に残しても、渡すのは今のバージョンだけなので二重に読まない
  - `<束>/<marketplace>/<plugin>` を渡す形は、下にバージョンが 2 つ以上あると両方読み、しかも**古いバージョンの hooks が勝つ**ので使わない
  - 子をリンクにした平らな `view/` を渡す形は、`${CLAUDE_PLUGIN_ROOT}` が `view/<plugin>` になり、隣の plugin を探すスクリプトが壊れるので使わない
  - 写しの plugin には `.claude-plugin/plugin.json` を必ず置く（元に無いときは ccc2 が名前だけで作るか、バージョンのディレクトリを直接渡す）

## 5. `/reload-plugins`

- 確かめ方: `reload_tui.py` で TUI を pty で動かし、①道具を呼ぶ → ②束を変える → ③`/reload-plugins` → ④もう一度呼ぶ。
  偽の API に届いた道具の一覧・偽の MCP への接続・hooks の記録で判定
- 結果

| 起動時に渡したもの | 変えたこと | 打ったもの | 結果 |
|---|---|---|---|
| 並べた親 `reload/`（`acme-bridge` だけ） | 子に `acme-tools`（MCP あり）を足す＋ `acme-bridge` の `.mcp.json` にサーバー `acme-bridge-extra` を足す | `/reload-plugins` | **適用されない**。画面に「This reload changes MCP tools (2 MCP servers) — your next message will re-read the whole conversation instead of using the cache. Run /reload-plugins --force to apply.」 |
| 同上 | 同上 | `/reload-plugins --force` | **適用された**。「Reloaded: 2 plugins · … · 3 plugin MCP servers」。新しい 2 つのサーバーに `initialize` が来て、3 つの道具が呼べた。`acme-tools` の PreToolUse の hook も動いた |
| 同上 | 子に MCP の無い plugin を足す | （打つ前に） | 束の見張りが気づき「acme-tools: loaded (new in reload/)」と**自動で読み込んだ** |
| plugin 1 つ `reload/acme-bridge` | `.mcp.json` にサーバーを足す | `/reload-plugins --force` | 適用された（「Reloaded: 1 plugin · … · 2 plugin MCP servers」）。新しいサーバーの道具が呼べた |

- 補足
  - 足した plugin の `SessionStart` の hook は、読み直しでは**動かない**
  - MCP を足していない段で、並べた親に MCP 入りの plugin が現れると「new in reload/, on hold: /reload-plugins applies it」と出て保留になる
  - `--force` はプロンプトのキャッシュを捨てる（次の発言で会話の全部を読み直す。費用が増える）
- 設計への意味（6 章）
  - 「サーバーの数が増える」は、**既に渡している plugin の写しの `.mcp.json` を書き換えて `/reload-plugins --force`** で起動し直さずに済む
  - 「plugin そのものの追加」は、起動時に渡したディレクトリの下に現れるときだけ `--force` で済む。4 章の推し（バージョンのディレクトリを plugin ごとに渡す）では
    新しい plugin のパスを渡していないので、**起動し直しが要る**（6 章の今の書き方のまま）
  - 「更新（新しいバージョン）」も、バージョンのディレクトリが変わるので起動し直しが要る。写しをバージョンごとに分けずに `.mcp.json` だけ書き換える形なら `--force` で済むが、
    hooks・skill のファイルはリンクなので元の本体が入れ替わった時点で変わる点に注意（古い写しを残す設計の意図と合わない）
  - `--force` はキャッシュを捨てるので、ccc2 は勝手に打たず、6 章の「いま起動し直すか」と同じく人間に聞く（選択肢に「読み直す（`/reload-plugins --force`）」を足す）

## 6. `--strict-mcp-config`

- 結果: `--strict-mcp-config` を付けると plugin の MCP は出ない（init の `mcp_servers` が空、道具も無し）。plugin の skill と hooks（SessionStart）は残る
- 設計への意味: 1.5 の「確かめていない」を埋める。ccc2 は plugin の MCP を gateway 経由で出すので、`--strict-mcp-config` を付けない
  （付けると写しの MCP も消える）。claude.ai のコネクタなど他の MCP を絞りたいときは別の手（`disableClaudeAiConnectors` など）を使う

## 7. 試していないこと・気づいたこと

- 試していない: `plugin.json` の `mcpServers` を持つ plugin の写し、`stdio`・`sse` の MCP、OAuth の 401 の流れ、plugin を束から**外した**ときの
  `/reload-plugins`、起動時に無いパスを `--plugin-dir` に渡しておく手、`enabledPlugins`・`disabledMcpServers` の効き方、`--plugin-dir-no-mcp`
- `-p` では settings.json の `permissions.defaultMode: "bypassPermissions"` は効かず、`permissions.allow` に書いた道具だけが確認なしで動いた
- TUI は既定で auto mode になり、その安全の確認はサーバー（API の先）で行う。偽の API では確認が通らず、道具の呼び出しが止まった。
  試しでは `--permission-mode default` で避けた（ccc2 の API の中継は Anthropic へ通すので、実物では起きない見込み。確かめていない）
- User-Agent は `-p` で `claude-code/2.1.333 (sdk-cli)`、TUI で `claude-code/2.1.333 (cli)`

## 8. 再現の手順（`scripts/plugin-trial/`）

| ファイル | 役目 |
|---|---|
| `setup_trial.py` | `tmp/plugin-trial/` の下に、試し用のホーム・元の plugin・写し（dirlink・filelink・rootlink）・並べた親などを作り直す |
| `fake_api.py <port> <ログ>` | 偽の Anthropic Messages API。最後の発言の `CALL:<正規表現>` に合う道具を全部呼び、結果が来たら end_turn。`api.jsonl` に記録 |
| `fake_mcp.py <port> <ログ>` | 偽の MCP（http）。道具 `ping` を出し、受けたパス・見出しを `mcp.jsonl` に記録 |
| `claude_env.sh [引数]` | `env -i` で環境を空にし、試し用のホーム・偽の API・`CCC2_GW_*` を入れて claude を動かす |
| `run_p.py <名前> <prompt> [引数]` | `claude -p --output-format stream-json` を 1 回動かし、init の道具・MCP・plugin と道具の結果を出す |
| `reload_tui.py [add\|force\|nomcp\|single\|nocmd\|skip]` | TUI を pty で動かし、束を変えて `/reload-plugins` を試す |
| `summarize_logs.py [ログ]` | 偽の API・MCP・hooks の記録を時刻順に出す |

```sh
cd <リポジトリ>
python3 scripts/plugin-trial/setup_trial.py
python3 scripts/plugin-trial/fake_api.py 18431 tmp/plugin-trial/logs &   # 別の端末でもよい
python3 scripts/plugin-trial/fake_mcp.py 18432 tmp/plugin-trial/logs &
T=$PWD/tmp/plugin-trial
# 1〜3: 写し（バージョンのディレクトリ）を 1 つ渡す
python3 scripts/plugin-trial/run_p.py t1 'CALL:^mcp__.*__ping$' --plugin-dir $T/bundle-dirlink/acme-market/acme-bridge/1.0.0
cat $T/logs/hooks.log; cat $T/logs/mcp.jsonl
# 4: 深さを変える（acme-market・bundle-filelink・flat・multiver/acme-bridge など）
python3 scripts/plugin-trial/run_p.py t5 'CALL:^mcp__.*__ping$' --plugin-dir $T/bundle-filelink/acme-market
# 3 の続き: 決まっていない変数・既定値
python3 scripts/plugin-trial/run_p.py t12 'CALL:^mcp__.*__ping$' --plugin-dir $T/extra/acme-envcheck
# 6
python3 scripts/plugin-trial/run_p.py t10 'CALL:^mcp__.*__ping$' --plugin-dir $T/bundle-filelink/acme-market/acme-bridge/1.0.0 --strict-mcp-config
# 5: 試すたびに setup_trial.py で束を戻す
python3 scripts/plugin-trial/setup_trial.py && python3 scripts/plugin-trial/reload_tui.py force
python3 scripts/plugin-trial/summarize_logs.py
```

- claude の実体は `CLAUDE_BIN` で変えられる（既定 `~/.local/share/claude/versions/2.1.333`）
- `--debug-file` の `folder of plugins`・`one plugin` の行で、`--plugin-dir` をどう解釈したかが分かる

## 9. ccc2 が作った束を読ませた確かめ（実装の後）

実装した束の作り方（`crates/ccc2-board/src/plugins/bundle.rs`）で作った写しを、同じ偽の API・偽の MCP で読ませた。

- 準備: `CCC2_PLUGIN_SELFTEST=<出す先> CCC2_PLUGIN_SELFTEST_SRC=<plugin の本体> cargo test -p ccc2-board plugin_selftest_prepare -- --ignored`
  （台帳・選び・束を `<出す先>` の下に作り、`--plugin-dir` の引数を `<出す先>/args.txt` に書く）
- 動かし方: `python3 scripts/plugin-trial/run_p.py <名前> 'CALL:^mcp__.*__ping$' $(cat <出す先>/args.txt)`

| 写しの形 | 結果 |
|---|---|
| plugin.json に `mcpServers` が無い（`.claude-plugin/` をディレクトリごとリンク、`.mcp.json` は ccc2 が作る） | 道具 `mcp__plugin_acme-bridge_acme-bridge-wiki__ping` が出て呼べた。SessionStart・PreToolUse の hooks が動き、`CLAUDE_PLUGIN_ROOT` は写しの場所。skill `acme-bridge:acme-bridge-hello` も出た |
| plugin.json に `mcpServers` がある（`.claude-plugin/` を本当のディレクトリにし、`mcpServers` を外した plugin.json を作る。MCP は `.mcp.json` にまとめる） | 同じく道具・hooks が効いた（7 章で「試していない」とした形を確かめた） |

- `CLAUDE_PLUGIN_DATA` は `<CLAUDE_CONFIG_DIR>/plugins/data/acme-bridge-inline`（アカウントごとの claude の設定のディレクトリの下）だった

## 10. gateway（段階 ②）を本物の claude で確かめた（Epic #162）

ccc2 の gateway（`ccc2 gateway serve`）を試し用の ccc2 の保存場所（`<TRIAL_DIR>/ccc2home`。`CCC2_HOME` で向ける）で動かし、
ccc2 が作った束（`ccc2 gateway args`）を claude 2.1.333 に渡した。偽の API・偽の MCP は 8 章と同じ（127.0.0.1 だけ）。

```sh
python3 scripts/plugin-trial/setup_trial.py
python3 scripts/plugin-trial/fake_api.py 18431 tmp/plugin-trial/logs &
python3 scripts/plugin-trial/fake_mcp.py 18432 tmp/plugin-trial/logs &
cargo build -p ccc2
python3 scripts/plugin-trial/gateway_trial.py   # -p で 1 回
python3 scripts/plugin-trial/gateway_tui.py     # TUI で外す・戻す・gateway の起動し直し
```

| 試したこと | 結果 |
|---|---|
| 写し（`.mcp.json` が gateway を指す）と `ccc2-trial`（profile/mcp.json の http）を `--plugin-dir` で渡す（`-p`） | 道具 `mcp__plugin_acme-bridge_acme-bridge-wiki__ping`・`mcp__plugin_ccc2-trial_notes__ping` が出て呼べた。`mcp_servers` は `plugin:acme-bridge:acme-bridge-wiki`・`plugin:ccc2-trial:notes` が connected。PreToolUse の hook（matcher は道具の名前）と SessionStart が動き、`CLAUDE_PLUGIN_ROOT` は写しの場所 |
| 偽の MCP に届いた要求 | 元の URL（`/ORIGIN/acme-bridge/acme-bridge-wiki`・`/PROFILE/notes`）で届き、`Authorization`（gateway の鍵）・`X-Ccc2-Agent` は先へ渡らない |
| claude の GET（SSE の流れ） | claude は初期化の後に GET を開いた（gateway は先の GET を中継し、先が 405 なら gateway の知らせだけを流す） |
| TUI で選びから外して `ccc2 gateway reload` | claude が `Received tools/list_changed notification, refreshing tools` と記録し、道具を呼ぶと `not found` になった（起動し直しなし） |
| 選びを戻して reload | 同じく list_changed を受け、起動し直しなしで呼べた |
| `ccc2 gateway stop` → `start`（同じポートと鍵） | claude は `HTTP transport closed/disconnected, attempting automatic reconnection` → 1 秒ほどで再接続し、呼べた（gateway のセッションは消えるが、claude が初期化し直す） |

- 設計への意味: gateway の list_changed で「外す」「戻す」「つなぎ直し」は起動し直しも `/reload-plugins --force` も要らない（D3 の案 A の根拠。`docs/ccc2-mcp-gateway.md` 6 章）
- 試していない: 本物の OAuth の先（偽の OAuth は `cargo test -p ccc2-gateway` の試験で確かめた）、同意待ちから使えるようになったときの TUI の動き（list_changed の流れは上と同じ）
