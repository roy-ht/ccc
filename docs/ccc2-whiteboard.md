# ホワイトボードの窓（Excalidraw）と Agent の道具

人間が Main session・Epic Agent と「ホワイトボード」を介してやり取りするための仕組み（Epic #296）。
figjam・miro のような使い方を軽い範囲で実現する。主な使い道は、アイデアの整理と、図の一部を囲んで直しを頼むこと。

- 人間: Explorer から `.excalidraw` を「ホワイトボードで開く」。手で描き・直し、「頼む」で Agent に頼む（選んでいる要素を添える）
- Agent: MCP の道具 `board_read`・`board_apply`・`board_export` でボードを読み書きする（窓が開いていても閉じていても）
- 正式な構成図は Agent が `.drawio` を書き、人間が draw.io Desktop で開く（8 章）

使い方は [ccc2-guide.md](ccc2-guide.md) の「ホワイトボード」。

## 1. 全体の形

```
 ccc2（GPUI のアプリ）                                     ccc2-mcp（Agent ごとの MCP サーバー）
 ├ Explorer ─「ホワイトボードで開く」                      ├ board_read / board_apply / board_export
 ├ ui/whiteboard/mod.rs  … 窓の状態・保存・頼みの処理  ←─┐  │   窓が閉じている: .excalidraw を直接読み書き
 │   └ webview.rs（AppKit）… NSWindow + WKWebView        └──┤   窓が開いている: アカウントの whiteboard/ で窓に頼む
 │        └ ccc2wb://app/ … 同梱の画面（Excalidraw）         └ whiteboard/{scene,read,ops,export,live}.rs
 └ アカウントのウィンドウ … 「頼む」を Main / Epic Agent へ
```

- ボードは Project（または Epic の worktree）の中の `.excalidraw` のファイル。Excalidraw の JSON そのもので、git で履歴を残せる
- 要素の読み方・差分の当て方・書き出しは ccc2-mcp の `whiteboard` に 1 つだけ置き、窓（ccc2）も同じものを使う

## 2. 窓の作り

- ccc2 の画面は GPUI で Web の画面を持たないので、AppKit の `NSWindow` を別に開き、中に `WKWebView` を置く（`crates/ccc2/src/ui/whiteboard/webview.rs`。macOS だけ）
- 画面は `web/whiteboard/src/main.jsx`。`@excalidraw/excalidraw` の React の部品に、ccc2 との行き来と「頼む」の欄を足したもの。日本語の UI（`langCode="ja-JP"`）
- 日本語の入力（IME）は WKWebView がそのまま扱う。「頼む」の欄は、変換中の Enter では送らない（⌘Enter で送る）
- ccc2 のメニューに「編集」が無いので、窓が ⌘C・⌘X・⌘V を受けて responder chain に copy: などを流す（Excalidraw のコピー・貼り付けが動く）。⌘W で閉じる。⌘Z・⌘A などはそのまま画面（Excalidraw）が受ける
- 同じファイルを 2 回開こうとすると、開いている窓を前に出す
- `CCC2_WHITEBOARD_DEV=1` で起動すると、窓で Web Inspector（右クリックの「要素の詳細を表示」）が使える

## 3. 同梱とビルドの手順・アプリの大きさ

| 何 | どこ |
| --- | --- |
| 画面のソース | `web/whiteboard/src/`（`main.jsx`・`index.html`・`asset-path.js`） |
| 依存（版を固定） | `web/whiteboard/package.json`・`pnpm-lock.yaml`（`@excalidraw/excalidraw` 0.18.1・`react`/`react-dom` 19.3.1・`esbuild` 0.28.2） |
| バンドル | `web/whiteboard/build.mjs`（esbuild。ESM・分割・minify。Excalidraw の字体を `dist/fonts/` に写す） |
| 出力（git で管理しない） | `web/whiteboard/dist/` |
| アプリへの同梱 | `ccc2.app/Contents/Resources/whiteboard/`（`just app` が写す） |

- `just whiteboard`: `pnpm install --frozen-lockfile --prefer-offline` と `node build.mjs`。最初の 1 回だけネットワークを使う（npm は使わない）
- `just app`（`just install`）は `whiteboard` を先に走らせて同梱する
- 画面のファイルの場所は、`CCC2_WHITEBOARD_DIR` → `ccc2.app/Contents/Resources/whiteboard` → 開発のビルドならリポジトリの `web/whiteboard/dist` の順に探す。無ければ窓に「`just whiteboard` を」と出す
- cargo build・cargo test は node が無くても通る
- 大きさ: 同梱する画面はおよそ 22MB（うち字体が約 13MB。日本語の手書きの字体 Xiaolai が分割されて大半を占める）。esbuild が CSS から写す UI の字体と `fonts/` が一部重なるが、Excalidraw が `fonts/` から読むので両方要る
- esbuild の install script は走らせない（`pnpm-workspace.yaml` の `allowBuilds`）。esbuild は `@esbuild/darwin-arm64` の実行ファイルで動く

## 4. 外への通信の止め方

窓の中から外へは通信しない（オフラインで動く）。次の 4 重で止める。

1. 画面のファイルはすべて ccc2 専用の URL scheme `ccc2wb://app/...` で渡す（`WKURLSchemeHandler`）。画面のディレクトリの外・`..` を含むパスは返さない
2. Content-Security-Policy: `default-src 'self'` など（`index.html` の meta と、scheme の応答の見出しの両方）。`connect-src` も `'self' data: blob:` だけ
3. `WKContentRuleList`: すべての読み込みを止め、`ccc2wb:`・`data:`・`blob:` だけを通す。決まりを付けられなければ画面を読み込まない
4. ページの移動は `ccc2wb:` だけを許す（`WKNavigationDelegate`）。新しい窓（`window.open`）は開かない。保存しないデータの置き場（`nonPersistentDataStore`）を使う

Excalidraw は字体を `EXCALIDRAW_ASSET_PATH`（= `ccc2wb://app/`）から読み、見つからないときに CDN を試すが、2・3 で止まる。

## 5. ccc2 との行き来

### 5.1 画面（JS）と ccc2

- JS → ccc2: `window.webkit.messageHandlers.ccc2.postMessage({type, ...})`（`WKScriptMessageHandler`）
  - `scene`: 中身（`serializeAsJSON`）・選んでいる要素・編集中の要素。変わるたびに 300ms に 1 回まで
  - `save`（⌘S）・`ask`（「頼む」）・`applied`・`exported`・`ready`・`error`
- ccc2 → JS: `evaluateJavaScript` で `window.ccc2.applyRemote(id, 差分)`・`exportScene(id, 形式)`・`toast(文)`
- 窓から届いたものは thread_local の列に積み、GPUI の側が 150ms ごとに受け取って処理する（AppKit の呼び出しはすべて main thread）

### 5.2 道具（ccc2-mcp）と窓

道具と窓は別のプロセスなので、アカウントのディレクトリ（`~/.ccc2/accounts/<ID>/whiteboard/`）のファイルで受け渡す。

| ファイル | 書く側 | 中身 |
| --- | --- | --- |
| `open/<鍵>.json` | 窓 | 開いている印（ボードの場所・人間が選んでいる要素・編集中の要素・時刻）。1 秒ごとと、選択・編集中の要素が変わったときに書き直す |
| `req/<鍵>/<id>.json` | 道具 | 頼み（`read`・`apply`・`export`） |
| `res/<鍵>/<id>.json` | 窓 | 答え |

- 鍵はボードの絶対パス（実体のパス）の FNV-1a の指紋
- 印が 5 秒より古ければ、窓は閉じた（アプリが落ちた）ものとして扱い、道具はファイルを直接読み書きする
- 道具は答えを 15 秒まで待つ。窓は画面に頼んだことの答えを 12 秒まで待ち、来なければ断る

### 5.3 「頼む」

画面の右上の「頼む」で欄（見出しは「頼む（選んでいる要素 n 件を添える）」、選んでいなければ「頼む（選んでいる要素なし）」）を出し、指示の文を書いて送る。送る文は決まった形（見出し＋項目）で、Main session・Epic Agent のどちらへも同じ:

```
[ホワイトボードの依頼]
from: docs/idea.excalidraw
window: open
description: ここをもう少し派手に
selected:
- [abc123] 四角 (0,0 160x80)「価格」
```

- `from` は Explorer の根（Project・worktree）からの相対パス。`description` の 2 行目からは字下げする。選んでいなければ `selected: （なし）`
- 受け取ったら board_* で扱うこと・窓が開いていれば変更がその場で入ることは、毎回の文には書かず、役割の説明（Main session・Epic Agent）の「Whiteboards」の項に書く
- ccc2 の会話の欄（Main session・Epic Agent）では、見出しの行・`from`・`description` の 3 行だけを見せる（`ui/whiteboard::ask_display`）。`window`・`selected` は会話の欄には出ない（残りを折りたたみとして描く作りだが、確かめでは出なかった。人間の判断で今のままとした）。短くするのは表示だけで、Agent への入力・会話の記録・chat_search は全文のまま

- 送り先: Epic の worktree の中のボード（Epic の画面の Explorer から開いたもの）なら、その Epic Agent が既定。Main session も選べる
- Main session へは、ボードのある Project の札（`[Project: X]`）を付けて送る（送信の猶予の間は取り消せる）
- アカウントのウィンドウを通して送るので、ウィンドウが閉じていれば断る

## 6. 保存

- 画面から中身が届くたびに「未保存」にし、変わってから 1 秒たったらファイルに書く（自動）。⌘S はすぐ書く。窓を閉じたときも書く
- 書くときは同じディレクトリに一時のファイル（`.` で始まる名前）を書いてから置き換える
- 開いたときに読めない（`.excalidraw` の形でない）ファイルは開かない（開いて保存すると上書きしてしまうため）
- 窓を開いている間に、ほかからファイルが書き換わったとき（git の checkout など）は取り込まない。窓を閉じて開き直す

## 7. 同時に編集したときの扱い

人間が窓で編集している間も、Agent は `board_apply` で書ける。

- Agent の変更は、版の番号付きの差分（変えた要素の最後の形・消した要素・当てる前の版）として窓に渡す
- 人間が選んでいる要素も、選んでいない要素も触れる。どれを直すかは、依頼の文（「選択中の〜」など）と選びを見て Agent が決める。守るのは、人間が今まさに文字を編集している・描いている途中の要素だけ（人間の入力を消さないため）。道具の段階（窓が知らせた編集中の要素）と、画面で当てる段階（その瞬間の編集中の要素と、当てる前の版から変わっていないか）の 2 回確かめる。触らなかった要素は道具の答えに出る
- `board_read` は、窓が開いていれば、人間が今選んでいる要素（消えた要素は出さない）と、編集中・描いている途中の要素（触れない）を分けて出す。「頼む」の文の `selected` も、送ったときに選んでいた要素
- `board_apply` の操作に `version`（`board_read` が出す `v3` の数）を付けると、今の版と違う要素には当てない（人間が先に直した）
- 当てた変更は Excalidraw の取り消しの履歴に入る（人間は ⌘Z で取り消せる）。足す・変える・消すを含む 1 回の board_apply は、1 回の ⌘Z でまとめて戻る（足した要素が消え、消した要素が戻る）。Excalidraw の履歴は要素の `versionNonce` の違いで変化を見つけるので、変えた要素・消した要素はすべて `versionNonce` を変えて渡す（消した要素は差分の `removed` に最後の形を入れる）。変わった所を 3 秒ほど橙の枠で光らせる
- 1 つの操作は全部当てるか全部やめるか。1 つが失敗しても、ほかの操作は当てる

## 8. 道具

Main session・Epic Agent の両方が使う（`crates/ccc2-mcp/src/whiteboard/`）。ボードの場所は、Epic Agent は作業ディレクトリ、Main session は Project のディレクトリからの相対パス（外・`..` は断る。リモートの Project は使えない）。

- `board_read`: 1 行 1 要素の短い形。`[id] 種類 v版 (x,y 幅x高さ) 「文」 元→先 塗り フレーム グループ 【指示】`。位置と大きさは 10 で丸める。囲みの中の文字は囲みの行にまとめる。最後に指示の印と対象を並べる。`ids`・`frame`・`instructions_only` で絞る
- `board_apply`: `add`・`update`・`move`・`delete`・`align`・`arrange`・`group`・`ungroup`。座標は道具が計算する（`place: {right_of: "id", gap: 40}`・`arrange`（row / column）・`align`）。`ref` で、同じ呼び出しの後の操作から足した要素を指せる。矢印は `from`・`to` でつなぎ、つないだ要素を動かすと引き直す。ファイルが無ければ作る
- 窓の手の操作でも、囲みの線の色は中の文字に移さない（Excalidraw は囲みの線の色を中の文字にも当てるので、`build.mjs` でパッチを当てて止めている。文字の色は、文字の編集中か、文字の要素だけを選んで変える）
- 色は 3 つが独立: `color`（線の色。文字の要素ならその文字の色）・`fill`（塗りの色）・`text_color`（囲み・矢印の中の文字の色）。渡したものだけが変わる（`color` で中の文字の色は変わらない）
- `board_export`: `svg`・`png`・`drawio`。窓が開いていれば Excalidraw そのものの見た目（手書きの線・字体を埋め込む）、閉じていれば線をまっすぐにした図（PNG は resvg で描く）
- 指示の印: 薄い赤（`#ffc9c9`。Excalidraw の色の一覧にある）で塗った付箋（四角・楕円・ひし形）か、名前が「指示」で始まるフレーム。付箋の対象は、付箋から出た矢印の先（無ければ付箋と重なっている要素）、フレームの対象は中の要素。窓を開かずに `board_read` で読める

### .drawio の扱い（決めたこと）

- `board_export format=drawio` は、基本の形（四角・楕円・ひし形・文字・矢印・フレーム）だけを draw.io の形に移す（アイデアの図を draw.io で清書する出発点）
- 正式な構成図（AWS などのアイコンを使うもの）は道具にせず、Agent が `.drawio` の XML を直接書く。図形の style の名前（`mxgraph.aws4.*` など）は draw.io の図形の一覧と照らし、知らない名前を作らない

## 9. 版の固定と更新の手順

1. `cd web/whiteboard && pnpm view @excalidraw/excalidraw version`（ネットワーク。決まり c11 により、取り込みの前に人間の許可を得る）
2. `package.json` の版を書き換え、`pnpm install`（`pnpm-lock.yaml` を更新）
3. `node build.mjs` で作り、ccc2 を開発のビルドで起動して確かめる（10 章）
4. Excalidraw の API（`CaptureUpdateAction`・`exportToSvg`・`serializeAsJSON` など）や要素の形が変わっていないかを、changelog で確かめる。要素の形は ccc2-mcp の `scene.rs`・`ops.rs` の `base`・`text_el` も合わせる
5. README の同梱の一覧の版を直す
6. `build.mjs` の Excalidraw へのパッチ（`PATCHES`）が当たることを確かめる（当たらなければビルドが止まる）。新しい版で直っていればパッチを外す

開発の確かめ: `CCC2_DEV_CMD=<ファイル>` で起動し、`wb-open <ボードの絶対パス> [受け渡しのディレクトリ]` を書くと、アカウントの画面を通さずに窓を開ける。`wb-eval <JS>` は開いている窓で JS を走らせる（例: 取り消しのボタンを押す `[...document.querySelectorAll('button')].find(b=>/元に戻す/.test(b.getAttribute('aria-label')||''))?.click()`。合成したキーの入力では Excalidraw の ⌘Z は動かない）。受け渡しのディレクトリに `req/<鍵>/<id>.json` を置くと、道具と同じ頼みを試せる。

## 10. 人間の確かめの手順

アプリを作り直した後（`just install` → メニューバーの ccc2 の「アプリだけ終了」→ 開き直す）に行う。

1. Project の「Explorer」で、フォルダを右クリック →「ここに新しいホワイトボードを作る」。窓が開き、`whiteboard.excalidraw` ができる
2. 四角・矢印・文字を描く。文字に日本語を入力する（変換の候補が出て、確定できる）。⌘C・⌘V で複製できる
3. 窓の題に「（未保存）」が付き、1 秒ほどで消える（自動の保存）。⌘S で「保存しました」が出る。閉じて開き直すと残っている
4. 要素を選んで右上の「頼む」→ 指示を書いて送る。Main session（Epic の Explorer から開いたときは Epic Agent）に、`[ホワイトボードの依頼]` の形（from・window・description・selected）で届く。会話の欄では見出し・from・description の 3 行だけが見える
5. Agent に「このボードに〇〇を右に並べて」と頼む。窓にその場で入り、橙の枠で光る。⌘Z で取り消せる。図形を変える依頼（足して消す。例: 四角を楕円に）も、1 回の ⌘Z で元に戻る
6. 要素を選んだまま「頼む」で「選択中の四角の文字を変えて」と送る。選んだままでも、その要素が変わる。選んでいない要素を名指しで頼んでも（例: 「左の丸を赤に」）変わる。会話の欄から Main session に「選択中の要素を〜」と頼んでも、窓で今選んでいる要素が変わる。どれも ⌘Z で戻る
7. 文字の入った四角の色を変えてもらう。「線を赤に」は線だけ、「塗りを青に」は塗りだけ、「中の文字を緑に」は文字だけが変わる
8. 窓で文字の入った四角を選び、右の欄の「線」の色を変える。線だけが変わり、中の文字の色は変わらない。⌘Z 1 回で戻る。文字をダブルクリックで編集している間に線の色を選ぶと、文字の色だけが変わる。文字だけの要素を選んで線の色を変えると、その文字の色が変わる
9. 薄い赤の付箋に指示を書いて対象に重ね、窓を閉じてから Agent に `board_read` で読ませる。指示と対象が出る
10. 通信を止めていること: Wi-Fi を切っても開ける・字体（日本語の手書き）が出る

## 11. 限界・これから

- 共同編集（複数の人間）はしない。1 つのファイルを開ける窓は 1 つ
- 窓を開いている間の、ほかからのファイルの書き換えは取り込まない（6 章）
- 窓なしの書き出しは手書きの見た目にならない（線をまっすぐにした図）
- 画像の要素は、窓なしの書き出しでは「画像」の枠だけになる
