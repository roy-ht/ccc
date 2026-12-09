# MCP の gateway（段階 ②・③）

ccc2 がアカウントごとに常駐の中継（gateway）を動かし、plugin が同梱する MCP と profile/mcp.json の MCP（http・sse・stdio）を中継する仕組み。
段階 ②（Epic #162）で http の先と OAuth を、段階 ③（Epic #164）で stdio（gateway が子のプロセスとして起動）・sse の先、
`/plugin` で入れた plugin の移行の画面、claude.ai のコネクタのアカウントごとの入り切りを足した。
トークンは ccc2 だけが持ち（Keychain のアカウントごとの項目）、エージェント（claude）には gateway に入る鍵だけを渡す。
設計は `docs/ccc2-plugin-mcp-gateway-design.md`（7・8・13 章）、plugin の導入の管理（段階 ①）は `docs/ccc2-plugins.md`。
文中の plugin・サーバーの名前は架空（`acme-bridge` など）。

## 1. ON・OFF の切り替え方

- アカウントの設定 `mcp_gateway`（既定は **OFF**）。設定 → plugin の欄の「MCP（gateway）」の「gateway を使う」のトグルスイッチで切り替える（`config.json` のアカウントに `"mcp_gateway": true` と書いても同じ）
- ON にすると、ccc2（GUI）が gateway を起動し、プラグイン構成を再生成する。**Main session・Epic Agent は起動し直すと効く**（動いているエージェントは元の形のまま）
- OFF にすると gateway を止め、プラグイン構成を段階 ① の形（claude が先へ直接つなぐ）に戻す。これが**戻し方**（10 章）

| 入れたとき | 切ったとき（段階 ① の形） |
|---|---|
| plugin の写しの `.mcp.json` の http・sse・stdio のサーバーは、同じサーバー名で gateway（http）を指す | 元の定義の写し（claude が直接つなぐ・起動する） |
| stdio は gateway が子のプロセスとして起動する（7 章）。sse は gateway が先へつなぐ | claude が起動する・つなぐ |
| profile/mcp.json の http・sse・stdio のサーバーは、ccc2 のアカウントの plugin `ccc2-<ID>` に入る（道具の名前は `mcp__plugin_ccc2-<ID>_<サーバー>__*`） | `--mcp-config` で渡す（道具の名前は `mcp__<サーバー>__*`） |
| gateway が知らない種類（`ws` など）は claude が直接つなぐ（profile/mcp.json のものは `mcp/profile-direct.json` を `--mcp-config` で渡す） | 同じ |
| 認証は gateway が行い、トークンは Keychain の `ccc2` / `mcp:<ID>` | claude が自分の Keychain の項目に持つ |

- profile/mcp.json のサーバーの道具の名前が変わるので、人間が `permissions.allow` などに `mcp__<サーバー>` と書いていれば
  `mcp__plugin_ccc2-<ID>_<サーバー>` に書き直す（段階 ③ から stdio・sse のものも変わる）
- claude が持っていたトークンは移せない（ccc2 は読まない）。入れた後に gateway で同意し直す

## 2. 置き場所

| 場所 | 中身 |
|---|---|
| `accounts/<ID>/gw/state.json` | pid・ポート・gateway の鍵（所有者だけ）。起動し直しても同じポートと鍵を使う |
| `accounts/<ID>/gw/status.json` | サーバーごとの接続と認証の状態（値は含まない。画面と Main session の道具が読む） |
| `accounts/<ID>/gw/control.sock` | 制御の socket（所有者だけ。状態・つなぎ直し・同意・読み直し・止める） |
| `accounts/<ID>/gw/gateway.log` | 記録（起動・セッション・呼び出しの道具の名前と成否、stdio の子のプロセスの起動・終わり方（pid・終了コード）だけ。引数・環境変数・結果・トークン・子の標準エラーは出さない） |
| `accounts/<ID>/gw/tools/` | 最後に知った道具の一覧（同意待ち・つながらない間も名前を出すため） |
| Keychain の `ccc2` / `mcp:<ID>` | トークン（access・refresh・期限）と動的に登録した OAuth の client。アカウントごと（D8） |
| `accounts/<ID>/plugins/<main\|worker>/<世代>/ccc2/account/` | ccc2 のアカウントの plugin（profile/mcp.json の http のサーバー） |

エージェントは `accounts/<ID>/gw/**` を Edit・Write できない（権限ルール）。下のレベルのアカウントは、上のレベルのアカウントの保存場所を読めない（今の権限ルール）。

## 3. 中継の決まり（`crates/ccc2-gateway`）

- claude → gateway: `http://127.0.0.1:<ポート>/a/<ID>/p/<plugin>/s/<サーバー>`（MCP の Streamable HTTP）。見出し `Authorization: Bearer <鍵>`・`X-Ccc2-Agent`・`X-Ccc2-Cwd`（エージェントの作業ディレクトリ。7.1）
  - 鍵とパスのアカウントが合わなければ 403（401 にしない。claude が gateway に OAuth を始めないように）。`${` が残った要求は 400
  - ポート・鍵・エージェント名は `ccc2 exec --gateway` が起動の瞬間に `CCC2_GW_PORT`・`CCC2_GW_KEY`・`CCC2_AGENT`・`CCC2_AGENT_CWD` で渡す（コマンドラインに載せない）
  - `X-Ccc2-*` の見出しは先へ渡さない
- gateway に載るのは、**このアカウントの**プラグイン構成に入る plugin（レベルで出せないものは入らない）と profile/mcp.json の http のサーバーだけ
- セッション: claude のセッション 1 つに先のセッション 1 つ。gateway が自分のセッション ID を出し、先のセッションは後から張り直せる
  （先が起動し直した・トークンが切れた・同意が済んだ）。先の `initialize` の応答は `capabilities.tools.listChanged` を true にして返す
- 先へつなげないとき（同意待ち・つながらない・外した・使えない）は gateway が自分で答える: 道具の一覧は最後に知ったもの
  （外したものは空）、呼び出しは理由つきのエラー（「人間の同意を待っています」「先につながりません」「外されました」）
- つながるようになった・外した・先の URL が変わったら `notifications/tools/list_changed` を claude の GET の流れへ送る（claude は一覧を取り直す）
- 応答は溜めずに流す（SSE のまま。進み具合・先からの問い合わせもそのまま）。1 つの応答の上限は 50MB
- 先の URL・見出しの `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}` は gateway が展開する（環境変数はアカウントの env と secret だけ）。
  決まらない変数があるサーバーは「使えません」になる
- 先は https か、127.0.0.1・localhost の http だけ（sse も同じ）

## 4. 認証

- 先が 401 を返すと「同意待ち」。ccc2 が Main session に `[ccc]` で知らせ、macOS の通知・Slack にも出す（「MCP の同意が要ります」。中身は出さない。知らせを止めたサーバーは出さない: 4.1）
- 人間が設定 → plugin の MCP の欄で「ブラウザで同意する」を押すと、gateway が認可サーバーを探し（保護されたリソースの情報 → 認可サーバーの情報）、
  client を動的に登録し、PKCE つきの認可の URL を既定のブラウザで開く。戻り先は `http://127.0.0.1:<ポート>/oauth/callback`
  - ブラウザが開けないときは `ccc2 gateway consent --account <ID> <plugin>/<サーバー>` で URL を出し、戻り先の URL を制御の `finish` で渡す
- 同意が済むと「使える」になり、gateway が list_changed を送り、Main session に「同意が済みました」が届く

### 4.1 同意の知らせを止める（サーバーごと・plugin ごと。Epic #193）

人間が意図して同意しないままにするサーバー（使わない plugin の MCP など）は、同意の知らせを止められる。

- 設定 → plugin の MCP の欄の各行の「同意の知らせ」のトグルスイッチ（OFF で知らせを止める）。同じ plugin のサーバーが 2 つ以上なら、その先頭の「<plugin> のすべて」で plugin ごとに切り替える。
  既定は**入**（今までどおり知らせる）
- `config.json` のアカウントの `"mcp_quiet": ["<plugin>/<サーバー>", "<plugin>/*"]` に残る（起動し直しても保つ。空なら書かない）。
  切り替えると GUI が gateway に読み直させる（先へのつなぎ方は変えないので、つなぎ直さない。同意の途中もそのまま）
- 止めたサーバーが同意待ち（同意の途中も）になっても:
  - Main session に `[ccc]` を送らず、macOS の通知・Slack にも出さない。gateway の起動・つなぎ直しのときも同じ。
    知らせた後に止めたときは「同意が済みました」とは言わない（同意は済んでいないため）
  - エージェントに渡る MCP の初期化の答えに **instructions を出さない**（「急ぐときは Main session に知らせてください」の文がエージェントに届かないように）。
    道具を呼ぶと「今は使えません（人間がまだ同意していません。人間の判断で止めているので、Main session に知らせる必要はありません）」のエラーが返る
- 状態は今までどおり読める: 欄の行と `ccc2 gateway status` に「同意待ち（…）（知らせは止めています）」、`gw/status.json` に `"quiet": true`、
  Main session の `mcp_status` にも同じ一言と「人間が設定で同意の知らせを止めたサーバーです」の説明が出る。
  人間に「X は使える？」と聞かれたら、Main session は mcp_status で「今は同意していないので使えません。使うなら設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と答える
- 止めていても「ブラウザで同意する」と `mcp_auth_request` は使える（人間が求めたとき）。`mcp_auth_request` の知らせ（macOS の通知・Slack）は同意が済むまで残る。
  済んでも `[ccc]` の「同意が済みました」は届かないので、Main session は mcp_status で確かめる
- refresh: 期限の 10 分前（寿命の短いトークンは寿命の半分を過ぎたら）と、先の 401 のときに refresh token で取り直す（401 は 1 回だけやり直す）。
  断られたら「同意待ち」に戻る。認可サーバーにつながらないだけならトークンは捨てず、間を空けて試し直す（5 秒 → 5 分）
- 「認証をやり直す」はトークンを捨てて同意し直す（登録した client は使い回す）
- 先の URL・見出しの名前が変わると別のトークンになる（古い先のトークンを新しい先へ送らない）

## 5. 障害と起動し直し

| 起きたこと | 扱い |
|---|---|
| 先がつながらない・5xx | 呼び出しは「先につながりません」のエラー。状態は「つながりません」。間を空けて試し直す。画面の「つなぎ直す」ですぐ試す |
| 先のセッションが切れた（404） | gateway が張り直して 1 回やり直す（古い先のセッションには DELETE を送り、先からの知らせの流れも張り直す） |
| gateway が落ちた | GUI が 5 秒ごとに見て、起動し直す（10 分に 3 回まで）。**同じポートと鍵**で待ち受けるので、claude は自分でつなぎ直す（本物の claude で確かめた） |
| 前のポートが使えない | 別のポートで起動する。動いているエージェントは起動し直しが要る（記録に出す） |
| gateway が起動できない | エージェントは起動する（gateway の MCP は「つながらない」になる）。ccc2 自身の MCP は gateway を通らない |
| ccc2（GUI）を閉じた | gateway は動き続ける（別のセッションのプロセス）。次に GUI を開いたときに見張りを続ける |
| アプリを作り直した後も古いビルドの gateway が動いている | GUI が入れ替える（5.1 節） |

### 5.1 アプリを作り直したら古い gateway を入れ替える（Epic #245）

gateway は GUI を閉じても動き続けるので、アプリを作り直して起動し直しても、前のビルドの gateway がそのまま動き続けていた
（直しが効かない。実際に、数日前に起動した gateway が残り、同意の知らせを止める `mcp_quiet` が効いていなかった）。

- **印**: gateway は起動のときに、自分を動かしている実行ファイルの印（パス・大きさ・更新時刻・バージョン）を `gw/status.json` の `build` に書く。
  この直しの前のビルドの gateway は `build` を書かない
- **見分け方**: GUI（オーケストレーター）は 5 秒ごとの見張りで、`build` と今のアプリの実行ファイル（GUI 自身。gateway もこれで起動する）の印を比べる。
  パス・大きさ・更新時刻のどれかが違うか、`build` が無ければ「今のアプリと違うビルド」。バージョンの文字は見分けに使わない（作り直しても同じことが多い）
  - アプリの実行ファイルが更新されて 15 秒たつまでは待つ（作り直しの途中かもしれない）。今のアプリの印を読めなければ何もしない
- **入れ替え**: 裏のスレッドで、制御の socket に `stop` を送り（stdio の子を止めてから終わる）、古いプロセスが終わるのを 10 秒待つ。
  答えなければ SIGTERM を送ってさらに 10 秒待つ。終わったら今のアプリで起動し直す（**同じポートと鍵**。起動し直しの回数 10 分に 3 回には数えない）
  - 失わないもの: トークン（Keychain の `mcp:<ID>`）・同意の知らせを止める設定（`config.json` の `mcp_quiet`）・stdio の共有の設定・ポートと鍵（`gw/state.json`）
  - 動いている Main session・Epic Agent: ポートと鍵が同じなので、claude が自分でつなぎ直す（5 章の「gateway が落ちた」と同じ）。
    入れ替えの瞬間に途中だった道具の呼び出しはエラーになる（やり直せば通る）。stdio の MCP は新しいプロセスになる（状態は持ち越さない）
  - 同じアプリの印に対しては 1 回だけ試す（入れ替えても古いままのときに繰り返さない）。アプリを作り直すとまた試す
- **出すところ**:
  - ログ（GUI の記録）: 「MCP の gateway（pid N）は今のアプリと違うビルドなので入れ替えます: 〈理由〉」と、結果
    「…入れ替えました（pid N → M…）」か「…入れ替えられません: 〈理由〉」
  - `gw/replaced.json`: 最後の入れ替えの時刻・成否・理由・pid（値・鍵は含めない）
  - 設定 → plugin の「MCP（gateway）」の欄: 「動いている gateway: pid・バージョン・ビルドの更新」の行。違うビルドなら warn の色で理由と「ccc2 が入れ替えます」、
    入れ替えの記録（1 日まで。入れ替えられなかった理由は赤）
  - `ccc2 gateway status --account <ID>`: 「ビルド: 〈実行ファイル〉（バージョン・更新）」と、違うビルドならその理由
- 試験は 11 章

## 6. `/reload-plugins --force`（F70 の D3）の案

gateway の list_changed で済むもの（起動し直しも `--force` も要らない）: サーバーを外す・先の URL の付け替え・先の道具の増減・同意が済んだ・つなぎ直し。
起動し直しが要るもの: plugin を足す・サーバーを足す・バージョンの更新・hooks や skill の変化（写しの世代のディレクトリが変わり、
動いているセッションが読む古い世代の `.mcp.json` は変わらないため、`--force` でも新しいものは読めない）。

| 案 | 中身 | 利点 | 欠点 |
|---|---|---|---|
| **A. 使わない（推し）** | 中継で済むものは list_changed、それ以外は今の「いま起動し直すか / 次の起動から」の問い（D9）のまま | 作りが今のまま。プロンプトのキャッシュを捨てない | サーバーを足したときは Main session の起動し直しが要る |
| B. 写しの場所を世代ごとにせず固定し、`.mcp.json` を書き換えて `--force` | 起動し直しの問いに「読み直す（`--force`）」を足す | サーバーの追加を起動し直しなしで読める | キャッシュを捨てる（その会話の費用が上がる）。動いているセッションの hooks・skill が入れ替わる（古い写しを残す意図と合わない） |
| C. A に加えて、gateway のサーバーの数を先に多めに出しておく | 使わない名前を予約する | — | 道具の名前は先から来るので予約できない。採らない |

推しは A。サーバーの追加は plugin の更新か profile/mcp.json の変更のときだけで、頻度が低い。

## 7. stdio・sse（段階 ③）

claude からはどれも http の MCP（gateway の URL）に見える。道具の名前（`mcp__plugin_<plugin>_<サーバー>__*`）と plugin の hooks の matcher は変わらない。

### 7.1 stdio（gateway が子のプロセスとして起動する）

- **起動の単位**: 既定は**エージェントの MCP のセッションごとに 1 つ**（Main session・Epic Agent ごとに別のプロセス。状態を持つサーバーで混ざらないように）。
  設定 → plugin の MCP の欄で、stdio の行の「共有」を入れると、そのサーバーはセッションの間で 1 つのプロセスを使い回す
  （`config.json` のアカウントの `mcp_shared` に `<plugin>/<サーバー>` を書くのと同じ）。**状態を持たない軽いものだけ**に使う
- **起動のしかた**: `command`・`args`・`env`・`cwd` の `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}` を gateway が展開する。
  決まらない変数があるサーバーは「使えません」。コマンドは子の `PATH` から探す
  - 環境変数: ccc2 の環境変数を丸ごとは渡さない。渡すのは、基本のもの（`HOME`・`USER`・`LOGNAME`・`SHELL`・`LANG`・`LC_ALL`・`LC_CTYPE`・`TMPDIR`）・
    `PATH`（設定 → PATH で足したものを前に置いたもの。エージェントと同じ）・**アカウントの env と secret**（claude が起動していたときと同じ）・
    定義の `env`・`CLAUDE_PLUGIN_ROOT`（plugin の本体）・`CLAUDE_PLUGIN_DATA`
  - 作業ディレクトリ（14 章 D1 = B）:
    1. 定義に `cwd` があればそこ（相対パスは `CLAUDE_PLUGIN_DATA` から）。セッションごとでも共有でも同じ
    2. 無ければ、**セッションごとの子はエージェントの作業ディレクトリ**（claude が起動していたときと同じ。Main session は Main の作業ディレクトリ、
       Epic Agent は worktree）。`ccc2 exec` が起動した場所を `CCC2_AGENT_CWD`（パーセント符号化した絶対パス。見出しに ASCII でない文字を載せないため）に入れ、
       claude が `X-Ccc2-Cwd: ${CCC2_AGENT_CWD:-}` で gateway に渡す。gateway は MCP のセッションを始めるとき（`initialize`）に 1 回だけ読む
    3. **共有の子**と、エージェントの作業ディレクトリを使えないときは `CLAUDE_PLUGIN_DATA`（`accounts/<ID>/claude/plugins/data/<plugin>-inline`。無ければ作る）。
       共有の子は複数のエージェントが使うので、どれか 1 つの作業ディレクトリにはしない。起動の試し（道具の一覧を控える）もここ
  - エージェントの作業ディレクトリを使えないとき（既定の場所で起動し、`gateway.log` に理由だけを残す。パスは出さない）:
    見出しが無い・空・`${` が残っている（`ccc2 exec` を通さずに起動した）、符号化が壊れている、絶対パスでない、無い、ディレクトリでない、
    **アカウントの範囲の外**。呼び出しは断らない（道具は使える。動きが今までと違うだけ）
  - 範囲: このアカウントの `worktrees/`・Main session の作業ディレクトリ（設定の `main_cwd` か `accounts/<ID>/main`）・board.db の Project の
    ディレクトリ（手元のもの）と、その中。シンボリックリンクと `..` を解いた実体で比べる（リンクで外へ出られない）。`/` は範囲にしない。
    gateway の起動・読み直し（30 秒ごと）で読み直す（Project を足すと次の読み直しから効く）
  - 偽り: 鍵（`CCC2_GW_KEY`）はエージェントの環境変数にあるので、エージェントは自分で `X-Ccc2-Cwd` を書いた要求を送れる。それでも範囲の外では子を起動しない。
    範囲の中なら、ほかの Epic の worktree も指せる（同じアカウントのエージェントは今でも互いの worktree を読める。権限の境目はアカウント）
  - 子のプロセスは自分のプロセスグループで起動する（孫も一緒に止めるため）。子の標準エラーは読まない（中身が分からないので記録にも残さない）
- **中継**: 1 行に 1 つの JSON-RPC。gateway は要求の id を付け替えて送り（共有のときに別のセッションの id がぶつからないように）、答えを元の id に戻して
  claude の POST の応答（JSON）で返す。先からの知らせ（`notifications/*`）・問い合わせ（roots・sampling・elicitation）は claude の GET の流れへ送り、
  claude の答えは子へ渡す。共有のときは、知らせはそのサーバーのセッションすべてへ、問い合わせは最後に使ったセッションへ。受け取る先が無い問い合わせには
  gateway が「Method not found」で答える（子が待ち続けないように）。取り消し（`notifications/cancelled`）の id も付け替える
- **子のプロセスが落ちたとき**: 呼び出しの途中なら、その呼び出しは「子のプロセスが終わりました（終了コード N）。次の呼び出しで起動し直します」のエラー
  （**やり直さない**。道具を 2 回呼ばないため）。状態は「つながりません（子のプロセスが終わりました…）」になり、次の呼び出しか見回り（20 秒ごと）で起動し直す。
  起動・初期化に失敗し続けるときは http と同じく間を空けて試し直す（5 秒 → 5 分）。初期化の答えは 120 秒まで待つ
- **止めるとき**（セッションが閉じた・サーバーを外した・先の定義が変わった・使われていないセッションの片付け）: 標準入力を閉じる → 2 秒待つ → SIGTERM →
  3 秒待つ → **止まらなければ SIGKILL**（記録に「止まらないので強く止めました」）。最後にプロセスグループに残った孫を止める
- **gateway が終わるとき**（`stop`・設定で切った）: 子のプロセスをすべて SIGTERM → 0.5 秒 → SIGKILL で止めてから終わる。
  gateway が落ちたときは子の標準入力が閉じるので、行儀のよいサーバーは自分で終わる
- **起動の試し**: gateway の起動・読み直し・「つなぎ直す」のとき、道具の一覧を控えるために 1 回起動し、一覧を取ったら止める（共有のものは残す）
- **状態**: 種類 `stdio`・コマンドのファイルの名前（引数・環境変数は出さない）・動いている子のプロセスの数・共有かどうか。認証は「認証なし」。
  同意のボタンは出ない

### 7.2 sse（古い形の HTTP + SSE）

- gateway が先の URL へ `GET`（`Accept: text/event-stream`）で流れを開き、最初の `endpoint` の知らせで POST の先を受け取る。
  POST の先は**先と同じ場所（スキーム・ホスト・ポート）だけ**（別の場所ならつながない。トークンを別の場所へ送らない）
- claude のセッション 1 つに先の流れ 1 本。要求は POST の先へ送り、答えは流れで受け取って claude の POST の応答で返す。先からの知らせ・問い合わせは
  claude の GET の流れへ（stdio と同じ。id も付け替える）
- 認証・refresh・つなぎ直し・list_changed は **http と同じ決まり**（4・5 章）: 流れを開くときか POST が 401 なら、refresh で取り直して 1 回だけ張り直す。
  断られたら「同意待ち」。POST が 404（先のセッションが切れた）なら張り直して 1 回やり直す。流れが切れたら次の呼び出しで張り直す
  （届いた後に切れた呼び出しはやり直さない）。つながるようになったら list_changed を送る

### 7.3 `/plugin` で入れた plugin を ccc2 の管理に移す（移行の画面）

設定 → plugin の欄の「/plugin で入れた plugin を ccc2 の管理に移す」（profile の settings.json の `enabledPlugins` で有効なものがあるときだけ出る）。

1. 並んだ plugin（バージョン・同梱の MCP の種類と数・同意し直しが要る数）から、移すものを人間が選び（`[✓]`）、移した後の出す先を選んで「選んだものを移す」
   - このアカウントの claude に本体が無いもの、登録一覧のレベルがアカウントより高いものは、理由を出して選べない
2. ccc2 が行う（ネットワークを使わない）: 本体を `~/.ccc2/plugins/imported/` へ写して登録一覧に載せる（レベルの初めの値はこのアカウントのレベル。D3）→
   このアカウントの有効リストに追加する → `/plugin` のときの plugin のデータ（`claude/plugins/data/<plugin>-<marketplace>`）があれば写しの場所（`<plugin>-inline`）へ写す →
   **profile の settings.json の `enabledPlugins` から外す**（二重に読ませない）→ プラグイン構成を再生成する → gateway に読み直させる
3. 欄の下に結果と、この後にすることが出る
   - **同意し直しが要る**: claude が持っていた MCP のトークンは移せない（ccc2 は claude の Keychain の項目を読まない）。gateway を使うアカウントでは、
     http・sse のサーバーを「MCP（gateway）」の欄で「ブラウザで同意する」。stdio は同意が要らない
   - Main session は起動し直すと ccc2 のプラグイン構成から読む（Epic Agent は次に起動するときから）
   - **claude の側の重複を残さない**（任意）: 本体は `CLAUDE_CONFIG_DIR=~/.ccc2/accounts/<ID>/claude claude plugin uninstall <name@marketplace>` で消せる。
     claude が持っていた MCP のトークンは Main session の `/mcp` の画面でそのサーバーの認証を消すか、同じ `CLAUDE_CONFIG_DIR` で `claude mcp logout <サーバーの名前>`
     （`enabledPlugins` から外した時点で claude は読み込まないので、消さなくても二重には動かない）

### 7.4 claude.ai のコネクタ（アカウントごとの入り切り。F68 の D7・F75 の D3）

- 設定 → plugin の欄の「claude.ai のコネクタ」の「読み込む」のトグルスイッチ。既定は **ON**（今までどおり。`config.json` には書かない）。
  OFF にすると `config.json` のアカウントに `"claude_ai_connectors": false` が入る
- 切ったアカウントの Main session・Epic Agent は、環境変数 `ENABLE_CLAUDEAI_MCP_SERVERS=false` で起動する（claude 2.1.333 の実行ファイルの説明では
  `disableClaudeAiConnectors` の設定と同じく、claude.ai のコネクタの一覧を取らず、つながない）。人間がアカウントの env に同じ名前を書いていても設定を優先する
- 起動し直すと効く（動いているエージェントは元のまま）。gateway とは独立に使える

## 8. 道具と命令

- Main session の道具: `mcp_status`（サーバーごとの種類・状態・stdio のプロセスの数・同意の知らせを止めているか）・`mcp_auth_request(server, reason)`（人間に同意を頼む知らせ。知らせを止めたサーバーにも使える）。Epic Agent には出さない
- 命令（端末から。`--account <ID>`）

| 命令 | 中身 |
|---|---|
| `ccc2 gateway status` | 状態の一覧（種類・先かコマンドの名前・状態・道具の数・stdio のプロセスの数と共有） |
| `ccc2 gateway start` / `stop` | 起動する・止める（設定が ON なら GUI が 5 秒ほどで起動し直す。止めたままにするなら設定で OFF にする） |
| `ccc2 gateway reconnect <plugin>/<サーバー>` | つなぎ直す |
| `ccc2 gateway consent <plugin>/<サーバー>` | 同意の URL を出す（ブラウザで開く） |
| `ccc2 gateway reload` | 登録一覧・有効リストを読み直す（GUI も 30 秒ごとに読み直させる） |
| `ccc2 gateway args [worker]` | プラグイン構成を作り、claude に渡す `--plugin-dir` を出す（確かめ用） |

## 9. 人間が ① と ② をまとめて本物で試す手順

アプリを作り直した後に、MCP を同梱する plugin を 1 つ使って確かめる。**今使っているアカウントを壊さないよう、試し用のアカウント**
（設定 → アカウントで足す。レベルは試す plugin に合わせる）で行うのを勧める。

1. アプリを作り直して起動する（`just bundle` など、いつもの手順）
2. 試すアカウントの 設定 → plugin の欄の「MCP（gateway）」で「gateway を使う」を入れる
   - 確かめる: 欄に「gateway が動いています」とポートが出る。端末で `ccc2 gateway status --account <ID>` も同じ
3. Main session に「<plugin> を入れて」と頼む → 設定 → plugin の欄で確認の中身（出どころ・hooks の全文・同梱の MCP）を見て承認 →
   「動いている Main session を起動し直しますか？」で「いま起動し直す」
   - 確かめる（①）: 欄の一覧に plugin が出る。Main session の `/plugin` の画面ではなく、ccc2 のプラグイン構成で読まれている（Main に「使える skill と MCP の道具の名前を教えて」と聞く）
4. MCP の欄に plugin のサーバーが並ぶ。認証の要るサーバーは「同意待ち」になり、Main session に `[ccc]` で「同意が要ります」が届き、macOS の通知が出る
5. 「ブラウザで同意する」を押し、ブラウザで同意する
   - 確かめる（②）: 行が「つながっています・認証済み・ツール N」になる。Main session に「同意が済みました」が届く
6. Main session に、その plugin の MCP の道具を 1 つ呼ばせる（読むだけの道具を選ぶ）
   - 確かめる: 呼べる。道具の名前が `mcp__plugin_<plugin>_<サーバー>__<道具>`（`/plugin` で入れたときと同じ）。
     plugin の hooks（道具の名前の matcher を持つもの）が今までどおり動く。`/mcp` で `plugin:<plugin>:<サーバー>` が connected。
     claude の `authenticate` の道具が出ていない
7. 起動し直しへの強さ: 端末で `ccc2 gateway stop --account <ID>` → 5 秒ほどで GUI が起動し直す → もう一度道具を呼ばせる
   - 確かめる: 呼べる（claude が自分でつなぎ直す）。同意し直しは要らない（トークンは Keychain にある）
8. （あれば）profile/mcp.json の http の MCP も `ccc2-<ID>` の plugin の道具として呼べる。Epic Agent でも同じ道具が使える（次に起動するものから）
9. アカウントの間で混ざらない: 別のアカウントの MCP の欄に、このアカウントのサーバーやトークンの状態が出ない

うまくいかないとき・戻すとき（10 章）。記録は `accounts/<ID>/gw/gateway.log`（道具の名前と成否だけ）。

### 9.1 アプリを作り直した後に、古い gateway が入れ替わることを確かめる（5.1 節）

1. 作り直す前に、端末で `ccc2 gateway status --account <ID>` を見て pid を控える（古いビルドなら「ビルド: （印なし）」）
2. アプリを作り直して起動する。15〜20 秒ほど待つ
3. 確かめる:
   - 設定 → plugin の「MCP（gateway）」の欄に「…前に今のアプリのビルドへ入れ替えました（pid 前 → 新）」が出て、
     「動いている gateway」の行が新しい pid・今のバージョンになる。warn の色の「今のアプリと違うビルドです」が残っていない
   - `ccc2 gateway status --account <ID>` の pid が変わり、「ビルド:」が `…/ccc2.app/Contents/MacOS/ccc2` になる
   - `cat ~/.ccc2/accounts/<ID>/gw/replaced.json` の `ok` が true
   - 同意済みのサーバーが「認証済み」のまま（同意し直しは要らない）。知らせを止めたサーバーが「（知らせは止めています）」になり、
     Main session に「同意が要ります」が届かない
   - 動いていた Main session に MCP の道具を 1 つ呼ばせると呼べる（claude が自分でつなぎ直す）
4. 入れ替えられないとき: 欄の赤い行と GUI の記録に理由が出る。「止まりません」なら書いてある `kill <pid>` で止めると、GUI が 5 秒ほどで起動し直す

## 10. 戻し方

1. 設定 → plugin の欄の「MCP（gateway）」で「gateway を使う」を OFF にする（`config.json` の `mcp_gateway` を消しても同じ）。gateway は止まる（stdio の子のプロセスも止める）
2. Main session を起動し直す（Epic Agent は次に起動するものから）。プラグイン構成が段階 ① の形（claude が先へ直接つなぐ・stdio を claude が起動する）に戻る
3. plugin そのものを外すなら、Main session に `plugin_remove_request` を頼むか、欄の「解除」
4. gateway が持っていたトークンを消すなら、「キーチェーンアクセス」で種類「ccc2」・アカウント「mcp:<ID>」の項目を消す（ccc2 の secret の項目 `vault` は消さない）
5. stdio の共有だけをやめるなら、その行の「共有」を OFF にする（セッションごとの起動に戻る。動いているセッションは次の呼び出しから）
6. 移した plugin を `/plugin` の管理に戻すなら: 欄で「解除」（ccc2 の有効リストから外す）→ profile の settings.json の `enabledPlugins` に
   `"<name@marketplace>": true` を書き戻す → Main session を起動し直す（claude の本体を消していなければそのまま読む）
7. claude.ai のコネクタを戻すなら、「読み込む」を入にして起動し直す

## 11. 確かめ方

- 単体の試験（偽の MCP と偽の OAuth のサーバー。127.0.0.1 だけ）: `cargo test -p ccc2-gateway`、`cargo test -p ccc2-board plugins`、
  `cargo test -p ccc2 --bin ccc2 gateway`、`cargo test -p ccc2-mcp gateway`
  - 段階 ③: 試し用の stdio の MCP（`crates/ccc2-gateway/src/tests.rs` の `FAKE_STDIO`。`/bin/sh` と `sed` だけで書いた架空の `acme-local`）と、
    偽の sse の MCP（同じファイルの `handle_sse`）。`cargo test -p ccc2-gateway stdio`・`sse`・`stubborn`・`crashed`、
    移行は `cargo test -p ccc2-board migrate`・`cargo test -p ccc2 --bin ccc2 migrated`、コネクタは `cargo test -p ccc2 --bin ccc2 claude_ai`
  - 同意の知らせを止める（4.1）: `cargo test -p ccc2 --bin ccc2 quiet`（設定の入り切りと保存・Main session に知らせない）、
    `cargo test -p ccc2-gateway quiet`（状態・instructions・道具のエラーの文・つなぎ直さない）、`cargo test -p ccc2-mcp quiet`（mcp_status・mcp_auth_request）
  - 試験は本物の Keychain に触れない（試験の実行ファイルから Keychain の backend を呼ぶと止まる。`ccc2-secrets` の `refuse_in_tests`）
- 古いビルドの入れ替え（5.1 節）: `cargo test -p ccc2 --bin ccc2 freshness`・`build_of`・`replace_stops`・`build_notes`・`stale_gateway`
- 本物の claude（偽の API・偽の MCP）: `scripts/plugin-trial/gateway_trial.py`（道具の名前・hooks・先へ鍵を渡さない）、
  `scripts/plugin-trial/gateway_tui.py`（list_changed・gateway の起動し直し）。手順と結果は `docs/ccc2-plugin-claude-trial.md` の 10 章

## 12. まだ無いもの

- `headersHelper`・固定の OAuth client（`oauth.clientId`）・`.mcpb` の先・`ws` の先（claude が直接つなぐ）
- 移した plugin を marketplace から更新すること（登録一覧の更新・`plugin_update_request`。今は写した本体のまま）
- 呼び出しの時間の上限（先が遅いとき）は claude の側の上限（`MCP_TOOL_TIMEOUT`）に任せている。gateway は中継する要求の応答の見出しを 30 分待ち、
  時間切れはその呼び出しのエラーだけにする（サーバーを「つながらない」にしない）

## 13. 人間が段階 ③ を本物で試す手順

9 章（① と ②）が済んだ、試し用のアカウントで行う。アプリを作り直してから始める。

1. **stdio**: stdio の MCP を同梱する plugin（か profile/mcp.json の stdio のサーバー）を使っているアカウントで、「gateway を使う」が入になっていることを確かめ、
   Main session を起動し直す
   - 確かめる: 設定 → plugin の MCP の欄に `stdio` の札の行が出て、コマンドの名前・道具の数・「プロセス N」が見える。
     Main session に読むだけの道具を 1 つ呼ばせると呼べる（道具の名前は今までと同じ）。「プロセス 1」になる
   - Epic Agent を 1 つ起こして同じ道具を呼ばせると「プロセス 2」（セッションごと）。「共有」を ON にして両方を起動し直すと「プロセス 1」
     （状態を持つサーバーでは共有を入れない）
   - 子のプロセスが落ちたとき: 端末で `pgrep -f <コマンドの名前>` で pid を見て `kill <pid>` → 欄の行が「つながりません（子のプロセスが終わりました…）」→
     もう一度道具を呼ばせると呼べる（起動し直す）
   - `accounts/<ID>/gw/gateway.log` に「子のプロセスを起動しました（pid）」「止めました」が出て、引数・環境変数の値が出ていない
2. **sse**: sse の MCP があれば、9 章の 4〜7 と同じ（同意・道具の呼び出し・gateway の起動し直しへの強さ）。行の札が `sse` になる
3. **移行の画面**: `/plugin` で入れた plugin があるアカウントで、設定 → plugin の「/plugin で入れた plugin を ccc2 の管理に移す」に並ぶことを確かめ、
   1 つ選んで「選んだものを移す」
   - 確かめる: 欄の下に結果と案内（同意し直しが要るサーバーの名前・重複の消し方）が出る。「使っている plugin」に入り、profile の settings.json の
     `enabledPlugins` から消える。Main session を起動し直すと、その plugin の skill と MCP の道具が使える（`/plugin` の画面では有効になっていない）
   - http・sse の MCP は「同意待ち」になり、「ブラウザで同意する」で使えるようになる
   - 案内の `claude plugin uninstall`・`claude mcp logout` は任意（行うなら端末で。ネットワークは使わない）
4. **claude.ai のコネクタ**: claude.ai でコネクタを接続しているアカウントで「読み込む」を切り、Main session を起動し直す
   - 確かめる: Main session の `/mcp` に claude.ai のコネクタ（`claude.ai …`）が出ない。入に戻して起動し直すと出る
   - 端末で `ps eww <claude の pid> | tr ' ' '\n' | grep ENABLE_CLAUDEAI` で `ENABLE_CLAUDEAI_MCP_SERVERS=false` が渡っていることも見られる
5. **戻し方**（10 章）: 「gateway を使う」を切って Main session を起動し直すと、stdio は claude が起動する形に戻る（`pgrep` で claude の子になっている）

## 14. 人間が決めること（段階 ③。推し付き）

| # | 決めること | 選択肢 | 推し |
|---|---|---|---|
| D1 | stdio の作業ディレクトリ | A. 定義の `cwd` か `CLAUDE_PLUGIN_DATA` / B. エージェントの作業ディレクトリを `X-Ccc2-Cwd` で渡し、セッションごとの子をそこで起動する | **決まった: B**（2026-12-02）。共有の子・使えないときは A のまま（7.1） |
| D2 | stdio の子に渡す secret | A. アカウントの secret をすべて（claude が起動していたときと同じ） / B. 定義の `env`・`args` で `${…}` と書いたものだけ | **決まった: A**（2026-12-02。今のまま） |
