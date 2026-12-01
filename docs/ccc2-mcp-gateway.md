# MCP の gateway（段階 ②）

ccc2 がアカウントごとに常駐の中継（gateway）を動かし、plugin が同梱する MCP と profile/mcp.json の MCP（http のもの）を中継する仕組み。
トークンは ccc2 だけが持ち（Keychain のアカウントごとの項目）、エージェント（claude）には gateway に入る鍵だけを渡す。
設計は `docs/ccc2-plugin-mcp-gateway-design.md`（7・8・13 章）、plugin の導入の管理（段階 ①）は `docs/ccc2-plugins.md`。
文中の plugin・サーバーの名前は架空（`acme-bridge` など）。

## 1. 入れ方・切り方

- アカウントの設定 `mcp_gateway`（既定は**切**）。設定 → plugin の欄の「MCP（gateway）」で入り切りする（`config.json` のアカウントに `"mcp_gateway": true` と書いても同じ）
- 入れると、ccc2（GUI）が gateway を起動し、束を作り直す。**Main session・Epic Agent は起動し直すと効く**（動いているエージェントは元の形のまま）
- 切ると gateway を止め、束を段階 ① の形（claude が先へ直接つなぐ）に戻す。これが**戻し方**（10 章）

| 入れたとき | 切ったとき（段階 ① の形） |
|---|---|
| plugin の写しの `.mcp.json` の http のサーバーは、同じサーバー名で gateway を指す | 元の定義の写し（claude が直接つなぐ） |
| profile/mcp.json の http のサーバーは、ccc2 のアカウントの plugin `ccc2-<ID>` に入る（道具の名前は `mcp__plugin_ccc2-<ID>_<サーバー>__*`） | `--mcp-config` で渡す（道具の名前は `mcp__<サーバー>__*`） |
| stdio・sse のサーバーは、段階 ③ まで claude が直接つなぐ（profile/mcp.json のものは http を除いた `mcp/profile-direct.json` を `--mcp-config` で渡す） | 同じ |
| 認証は gateway が行い、トークンは Keychain の `ccc2` / `mcp:<ID>` | claude が自分の Keychain の項目に持つ |

- profile/mcp.json の http のサーバーの道具の名前が変わるので、人間が `permissions.allow` などに `mcp__<サーバー>` と書いていれば
  `mcp__plugin_ccc2-<ID>_<サーバー>` に書き直す
- claude が持っていたトークンは移せない（ccc2 は読まない）。入れた後に gateway で同意し直す

## 2. 置き場所

| 場所 | 中身 |
|---|---|
| `accounts/<ID>/gw/state.json` | pid・ポート・gateway の鍵（所有者だけ）。起動し直しても同じポートと鍵を使う |
| `accounts/<ID>/gw/status.json` | サーバーごとの接続と認証の状態（値は含まない。画面と Main session の道具が読む） |
| `accounts/<ID>/gw/control.sock` | 制御の socket（所有者だけ。状態・つなぎ直し・同意・読み直し・止める） |
| `accounts/<ID>/gw/gateway.log` | 記録（起動・セッション・呼び出しの道具の名前と成否だけ。引数・結果・トークンは出さない） |
| `accounts/<ID>/gw/tools/` | 最後に知った道具の一覧（同意待ち・つながらない間も名前を出すため） |
| Keychain の `ccc2` / `mcp:<ID>` | トークン（access・refresh・期限）と動的に登録した OAuth の client。アカウントごと（D8） |
| `accounts/<ID>/plugins/<main\|worker>/<世代>/ccc2/account/` | ccc2 のアカウントの plugin（profile/mcp.json の http のサーバー） |

エージェントは `accounts/<ID>/gw/**` を Edit・Write できない（権限ルール）。下のレベルのアカウントは、上のレベルのアカウントの保存場所を読めない（今の権限ルール）。

## 3. 中継の決まり（`crates/ccc2-gateway`）

- claude → gateway: `http://127.0.0.1:<ポート>/a/<ID>/p/<plugin>/s/<サーバー>`（MCP の Streamable HTTP）。見出し `Authorization: Bearer <鍵>`・`X-Ccc2-Agent`
  - 鍵とパスのアカウントが合わなければ 403（401 にしない。claude が gateway に OAuth を始めないように）。`${` が残った要求は 400
  - ポート・鍵・エージェント名は `ccc2 exec --gateway` が起動の瞬間に `CCC2_GW_PORT`・`CCC2_GW_KEY`・`CCC2_AGENT` で渡す（コマンドラインに載せない）
- gateway に載るのは、**このアカウントの**束に入る plugin（レベルで出せないものは入らない）と profile/mcp.json の http のサーバーだけ
- セッション: claude のセッション 1 つに先のセッション 1 つ。gateway が自分のセッション ID を出し、先のセッションは後から張り直せる
  （先が起動し直した・トークンが切れた・同意が済んだ）。先の `initialize` の応答は `capabilities.tools.listChanged` を true にして返す
- 先へつなげないとき（同意待ち・つながらない・外した・使えない）は gateway が自分で答える: 道具の一覧は最後に知ったもの
  （外したものは空）、呼び出しは理由つきのエラー（「人間の同意を待っています」「先につながりません」「外されました」）
- つながるようになった・外した・先の URL が変わったら `notifications/tools/list_changed` を claude の GET の流れへ送る（claude は一覧を取り直す）
- 応答は溜めずに流す（SSE のまま。進み具合・先からの問い合わせもそのまま）。1 つの応答の上限は 50MB
- 先の URL・見出しの `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}` は gateway が展開する（環境変数はアカウントの env と secret だけ）。
  決まらない変数があるサーバーは「使えません」になる
- 先は https か、127.0.0.1・localhost の http だけ

## 4. 認証

- 先が 401 を返すと「同意待ち」。ccc2 が Main session に `[ccc]` で知らせ、macOS の通知・Slack にも出す（「MCP の同意が要ります」。中身は出さない）
- 人間が設定 → plugin の MCP の欄で「ブラウザで同意する」を押すと、gateway が認可サーバーを探し（保護されたリソースの情報 → 認可サーバーの情報）、
  client を動的に登録し、PKCE つきの認可の URL を既定のブラウザで開く。戻り先は `http://127.0.0.1:<ポート>/oauth/callback`
  - ブラウザが開けないときは `ccc2 gateway consent --account <ID> <plugin>/<サーバー>` で URL を出し、戻り先の URL を制御の `finish` で渡す
- 同意が済むと「使える」になり、gateway が list_changed を送り、Main session に「同意が済みました」が届く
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

## 7. 段階 ③ までの stdio・sse

- claude が直接つなぐ（段階 ① と同じ）。認証は claude が持つ
- トークンを claude に持たせたくない plugin は、設定 → plugin の欄で同梱の MCP を切る（skill・hooks は残る）
- 移行の画面（`/plugin` で入れたものを ccc2 の管理に移す）も段階 ③

## 8. 道具と命令

- Main session の道具: `mcp_status`（サーバーごとの状態）・`mcp_auth_request(server, reason)`（人間に同意を頼む知らせ）。Epic Agent には出さない
- 命令（端末から。`--account <ID>`）

| 命令 | 中身 |
|---|---|
| `ccc2 gateway status` | 状態の一覧 |
| `ccc2 gateway start` / `stop` | 起動する・止める（設定が入りなら GUI が 5 秒ほどで起動し直す。止めたままにするなら設定で切る） |
| `ccc2 gateway reconnect <plugin>/<サーバー>` | つなぎ直す |
| `ccc2 gateway consent <plugin>/<サーバー>` | 同意の URL を出す（ブラウザで開く） |
| `ccc2 gateway reload` | 台帳・選びを読み直す（GUI も 30 秒ごとに読み直させる） |
| `ccc2 gateway args [worker]` | 束を作り、claude に渡す `--plugin-dir` を出す（確かめ用） |

## 9. 人間が ① と ② をまとめて本物で試す手順

アプリを作り直した後に、MCP を同梱する plugin を 1 つ使って確かめる。**今使っているアカウントを壊さないよう、試し用のアカウント**
（設定 → アカウントで足す。レベルは試す plugin に合わせる）で行うのを勧める。

1. アプリを作り直して起動する（`just bundle` など、いつもの手順）
2. 試すアカウントの 設定 → plugin の欄の「MCP（gateway）」で「gateway を使う」を入れる
   - 確かめる: 欄に「gateway が動いています」とポートが出る。端末で `ccc2 gateway status --account <ID>` も同じ
3. Main session に「<plugin> を入れて」と頼む → 設定 → plugin の欄で確認の中身（出どころ・hooks の全文・同梱の MCP）を見て承認 →
   「動いている Main session を起動し直しますか？」で「いま起動し直す」
   - 確かめる（①）: 欄の一覧に plugin が出る。Main session の `/plugin` の画面ではなく、ccc2 の束で読まれている（Main に「使える skill と MCP の道具の名前を教えて」と聞く）
4. MCP の欄に plugin のサーバーが並ぶ。認証の要るサーバーは「同意待ち」になり、Main session に `[ccc]` で「同意が要ります」が届き、macOS の通知が出る
5. 「ブラウザで同意する」を押し、ブラウザで同意する
   - 確かめる（②）: 行が「つながっています・認証済み・道具 N」になる。Main session に「同意が済みました」が届く
6. Main session に、その plugin の MCP の道具を 1 つ呼ばせる（読むだけの道具を選ぶ）
   - 確かめる: 呼べる。道具の名前が `mcp__plugin_<plugin>_<サーバー>__<道具>`（`/plugin` で入れたときと同じ）。
     plugin の hooks（道具の名前の matcher を持つもの）が今までどおり動く。`/mcp` で `plugin:<plugin>:<サーバー>` が connected。
     claude の `authenticate` の道具が出ていない
7. 起動し直しへの強さ: 端末で `ccc2 gateway stop --account <ID>` → 5 秒ほどで GUI が起動し直す → もう一度道具を呼ばせる
   - 確かめる: 呼べる（claude が自分でつなぎ直す）。同意し直しは要らない（トークンは Keychain にある）
8. （あれば）profile/mcp.json の http の MCP も `ccc2-<ID>` の plugin の道具として呼べる。Epic Agent でも同じ道具が使える（次に起動するものから）
9. アカウントの間で混ざらない: 別のアカウントの MCP の欄に、このアカウントのサーバーやトークンの状態が出ない

うまくいかないとき・戻すとき（10 章）。記録は `accounts/<ID>/gw/gateway.log`（道具の名前と成否だけ）。

## 10. 戻し方

1. 設定 → plugin の欄の「MCP（gateway）」で「gateway を使う」を切る（`config.json` の `mcp_gateway` を消しても同じ）。gateway は止まる
2. Main session を起動し直す（Epic Agent は次に起動するものから）。束が段階 ① の形（claude が先へ直接つなぐ）に戻る
3. plugin そのものを外すなら、Main session に `plugin_remove_request` を頼むか、欄の「外す」
4. gateway が持っていたトークンを消すなら、「キーチェーンアクセス」で種類「ccc2」・アカウント「mcp:<ID>」の項目を消す（ccc2 の secret の項目 `vault` は消さない）

## 11. 確かめ方

- 単体の試験（偽の MCP と偽の OAuth のサーバー。127.0.0.1 だけ）: `cargo test -p ccc2-gateway`、`cargo test -p ccc2-board plugins`、
  `cargo test -p ccc2 --bin ccc2 gateway`、`cargo test -p ccc2-mcp gateway`
- 本物の claude（偽の API・偽の MCP）: `scripts/plugin-trial/gateway_trial.py`（道具の名前・hooks・先へ鍵を渡さない）、
  `scripts/plugin-trial/gateway_tui.py`（list_changed・gateway の起動し直し）。手順と結果は `docs/ccc2-plugin-claude-trial.md` の 10 章

## 12. まだ無いもの

- stdio・sse の先の中継、移行の画面（段階 ③）
- `headersHelper`・固定の OAuth client（`oauth.clientId`）・`.mcpb` の先
- claude.ai のコネクタのアカウントごとの入り切り（D7。今は今までどおり）
- 呼び出しの時間の上限（先が遅いとき）は claude の側の上限（`MCP_TOOL_TIMEOUT`）に任せている。gateway は中継する要求の応答の見出しを 30 分待ち、
  時間切れはその呼び出しのエラーだけにする（サーバーを「つながらない」にしない）
