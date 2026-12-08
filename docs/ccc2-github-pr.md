# GitHub の PR 連携（使い方と実装）

ccc2 が GitHub の PR のレビューを読み、Epic Agent が直して返信の下書きを作り、人間が承認したら ccc2 が返信・解決・push を送る仕組みと、
フィーチャーブランチから PR を作る仕組み、他の人の PR の動作確認とレビュー（8 章）。
何をするか（仕様）は `specs/ccc2/github-pr-review.md`・`specs/ccc2/github-pr-review-others.md`、調べた結果は `docs/ccc2-github-pr-review-research.md`。

- GitHub と話すのは **ccc2 の GUI のプロセスだけ**。エージェントにトークンは渡さず、MCP の道具は Task Board を読み書きするだけ
- **外に出る操作（返信・解決・push・PR の作成）は、人間が画面で承認したときだけ** ccc2 が送る
- どの段階も **Project の設定で ON にしたときだけ** 動く（既定はすべて OFF）

## 1. 使い始める

1. トークンの取得方法を決める（2 章）。`gh auth login` 済みなら何も書かなくてよい（`default` = gh）
2. 画面の Project の編集の「GitHub 連携」で、使う段階を入れる

| 項目 | 段階 | ON にすると |
|---|---|---|
| PR を取得（ツール・PR の欄） | 1 | ブランチの画面の PR の欄・Main session の `pr_status`・`pr_comments`・`pr_refresh`・review_fix の Epic Agent の `pr_threads`・`pr_reviews` |
| 定期的に取得（polling） | 3 | レビュー待ちの PR を間隔（既定 60 秒・下限 30 秒）ごとに読み、新しいレビューを Main session に知らせる |
| 新しいレビューで review_fix の Epic を自動作成 | 3 | 知らせに「Epic を起こしてください」と書く（Main session が起こす）。OFF なら「人間に確かめて」と書く |
| 返信の下書きと送信 | 4 | Epic Agent の `pr_reply_draft`・`pr_comment_draft`・`pr_drafts` と承認の窓 |
| push も ccc2 が | 5 | 承認の窓に push を含める（PR の先頭が変わっていなければ上書き） |
| PR の作成 | — | 「PR を作成」と Main session の `pr_create` |
| 他の人の PR のレビュー | — | Main session の `epic_create(review_pr=…)`・レビュー用の Epic の道具・Diff の窓での承認とレビューの送信（8 章） |

- **トークンの取得方法**: アカウントの設定に書いた名前から選ぶ（2 章）
- **リポジトリ**: `owner/name`。空なら Project のディレクトリの remote の `origin` の URL から読む。取得方法の host と合わなければ断る
- 「接続を確かめる（保存した設定で）」: リポジトリと、記録した PR を読めるかを確かめる（書いて試すことはしない）。トークンの種類・期限・classic のスコープ・push の権限を出す

## 2. トークンの取得方法

ccc2 の設定の画面の「GitHub 連携」（アカウントのタブで選ぶ）で、名前を付けて足す・直す・消す・並べ替える。
中身はアカウントの設定 `~/.ccc2/config.json` の `accounts[].github.token_sources` に書かれる（手で書いてもよい）。値（トークン）は書かない。
エージェントは書き換えられない（ccc2 が実行するコマンドを含むため。エージェントの道具に書く口は無い）。`default` を書かなければ `gh`（github.com）になる。

- 画面で保存すると、設定ファイルのほかの項目（ccc2 が知らない項目も）を保ったまま書く。書き換えた結果が設定として読めることを確かめてから丸ごと置き換えるので、失敗しても元のまま
- 保存するとすぐ効く（再起動は要らない）。定義を変えた名前は、覚えたトークンを捨てて新しい取得方法で取り直す。Project の編集の選択肢は、編集を開き直すと新しくなる
- 名前を変える・消すと、その名前を選んでいた Project は「取得方法が無い」になる。Project の編集で選び直す
- `ghtkn` は ghtkn の設定（`$GHTKN_CONFIG` → `$XDG_CONFIG_HOME/ghtkn/ghtkn.yaml` → `~/.config/ghtkn/ghtkn.yaml`）の `apps` の名前から選べる。読めないときは手で入れる

```jsonc
"github": {
  "token_sources": {
    "default": { "type": "gh", "host": "github.com" },
    "work":    { "type": "ghtkn", "app": "work-app", "manage_agent": true, "min_expiration": "30m" },
    "op":      { "type": "command", "argv": ["op", "read", "-n", "op://Work/GitHub PAT/credential"], "cache_secs": 1800 },
    "pat":     { "type": "keychain", "secret": "github-pat-work" }
  }
}
```

| type | ccc2 がすること | 向き |
|---|---|---|
| `gh`（既定） | `gh auth token --hostname <host>` | `gh auth login` 済みの人 |
| `ghtkn` | `ghtkn get -f json -m <min_expiration> [app]`。agent の支え（3 章） | GitHub App ＋ ghtkn を使う人 |
| `command` | `argv` を起動し、標準出力の 1 行目（`cache_secs` 秒覚える。既定 300） | 1Password・社内のツール |
| `git_credential` | `git credential fill`（`protocol=https`・`host`）の password | git の credential helper にそろえたい人 |
| `keychain` | 設定の画面の秘密の保管庫の `secret` | fine-grained PAT を ccc2 に預ける人 |
| `env` | ccc2 の起動のときの環境変数（`var`。既定 `GH_TOKEN`→`GITHUB_TOKEN`） | 試し（Finder から起動すると環境変数はほぼ渡らない） |
| `app_installation` | `key_secret`（vault の PEM）で JWT を作り、`installation_id` のトークンを作る（`app_id` も書く） | 勧めない（名義が bot になる） |

- コマンドはシェルを通さず起動し、標準入力は閉じる。標準エラーを残すときはトークンの形を伏せる
- トークンはメモリにだけ覚える。期限が分かるものは残り 10 分で取り直し、分からないものは 5 分（`command` は `cache_secs`）で捨てる
- 401 は 1 度だけ取り直して送り直す。続けて 401 なら「再ログインが要る」にして、その取得方法を使う読みを止め、Main session に 1 度知らせる。
  直したら「トークンを再取得」を押す
- 403 のうち、トークンの取り消し・組織の SSO（SAML）で止められたと分かるもの（文に `SAML`・`revoked`・`single sign-on` がある、
  または `X-GitHub-SSO` の見出しがある）も、1 度だけ覚えたトークンを捨てて取り直して送り直す。取り直しても同じなら
  「権限が足りません」に、組織の SSO の認可を済ませるか、トークンを取り直してから「トークンを再取得」を押す案内を添える。
  rate limit の 403 と、ふつうの権限の不足の 403（`Resource not accessible by integration` など）では取り直さない
  （SAML の取り消しは 401 でなく 403 で返るので、401 だけを見ていると取り消されたトークンを期限まで使い続ける）
- 取り直しても同じ 403 なら、取得方法を「取り消された」（`SourceState::Revoked`。`X-GitHub-SSO` の見出しにあった組織の SSO の認可の URL を持つ）にして、
  ログインし直すまでその取得方法を使う読みを止める。ghtkn の取得方法なら、3 章の「ログインし直す（revoke → auth）」を ccc2 が自動で始める。
  ほかの取得方法なら、Main session への知らせで、SSO の URL での認可かトークンの作り直しの後に「トークンを再取得」を押すよう頼む
- 「トークンを再取得」は取得方法の状態が「使えます」のままでも押せる。ブランチの画面の PR の欄・設定の GitHub 連携の取得方法の行・
  Project の編集にある。覚えたトークンを捨て、再ログインが要る印を消し、次に GitHub を読むときに取り直す（`HubCmd::Retry`）
- 要る権限の目安: 読み = Pull requests: read（会話欄の普通のコメントの読みは、GitHub の説明では Issues: read か Pull requests: read のどちらかでよい。
  ccc2 は 1 回の読みで会話欄も読むので、読みが通っていれば足りている）。会話欄へのコメント = Issues: write か Pull requests: write。返信 = Pull requests: write。解決 = Pull requests: write ＋ Contents: write（と言われている）。push = Contents: write

## 3. ghtkn の支え

ghtkn の取得方法を使う Project があると、ブランチの画面の上に ghtkn の agent の帯が出る（agent はユーザーに 1 つなので、アカウントをまたいで 1 つ）。

- 1 分ごとと、トークンを取れなかったときに、agent の socket に STATUS だけを送って状態を読む（動いていない・locked・unlock 済み）。
  やり取りのバージョンが 1 でなければ、ghtkn のバージョンに未対応だと出して支えを止める（`ghtkn get` は使い続ける）
- `manage_agent: true` なら、動いていない agent を ccc2 が起動する（GUI から切り離した子。新しいプロセスグループ。launchd は使わない）。
  起動した pid は `~/.ccc2/ghtkn-agent.json`、出力は `~/.ccc2/logs/ghtkn-agent.log`。ccc2 が起動した agent が 0 以外で終われば、
  GUI が開いている間だけ 10 分に 3 回まで起動し直す。0 で終われば人間が止めたとみなす（帯の「起動する」で起動し直せる）
- ccc2 を終えても既定で止めない（`stop_on_exit: true` の取得方法があれば、ccc2 が起動した agent だけ止める）
- **unlock**: locked と分かると unlock の窓が出る（帯の「unlock…」でも開く）。初めて（initialized=false）は新しいパスフレーズを 2 回。
  ccc2 は pty の中で `ghtkn agent unlock --enable-refresh` を動かし、プロンプトにパスフレーズを書いたらすぐ消す。5 回違えば止める（「後で」で戻る）。
  「後で」を押した後は、locked のままの確かめ直しでは窓を出し直さない（帯の「unlock…」で開ける）。agent が unlock された・止まった・
  ccc2 が起動し直した後に locked と分かれば、また出す。STATUS の答えの bool は Go の omitempty で false のとき省かれるので、
  `locked` が無い答えは unlock 済みと読む
- **ログイン**: 帯の「GitHub にログイン（ghtkn）」を押したときだけ `GHTKN_OPEN_BROWSER=false ghtkn auth [app]` を動かし、コード・URL・残り時間を窓に出す
- **ログインし直す（revoke → auth）**: 組織の SSO（SAML）を理由にした 403 が、覚えたトークンを捨てて取り直した後も続いたとき（2 章）に、
  ccc2 が設定の App の名前で `ghtkn revoke <app>` → `ghtkn auth <app>` を流す（同じ取得方法では 30 分に 1 回まで。revoke が失敗したら auth は流さない）。
  ブランチの画面の PR の欄・Project の編集・設定の GitHub 連携の ghtkn の取得方法の行の「ログインし直す（revoke → auth）」でも始められる（こちらは間を置かない）。
  窓に、revoke の結果・device flow のコードと URL・残り時間・組織の SSO の認可の URL（分かれば。「組織の SSO の認可を開く」）を出す。
  窓は「隠す（続ける）」で隠せ、帯の「ログインのダイアログを開く（コードを待っています）」で出し直せる。設定の GitHub 連携の欄にも同じ進み具合を出す。
  auth が通ったら、取得方法の印を消し、その取得方法を使うレビュー待ちの PR を読み直す（`HubCmd::Relogged` → 読み直しの頼み）
  - なぜ revoke が要るか: `ghtkn auth` だけでは、agent の backend で refresh が有効なとき、保存した refresh token で人の操作なしに取り直すので、
    SSO の認可の無いまま同じ系列のトークンが出てくる。revoke は GitHub の credential revocation API で取り消し、backend からトークンと
    refresh token を消すので、次の auth は device flow になり、そこで組織の SSO を認可し直せる
  - revoke は GitHub の側でも取り消す。同じ App のトークンを使うほかのツール（人のコンソールの gh・git の credential helper など）も取り直しになり、
    GitHub から取り消しの知らせのメールが届く。窓と知らせにこのことを書く
  - トークンの値は窓・知らせ・記録に出さない（revoke・auth の出力は最後の行だけを、トークンの形を伏せて使う）
- CLI と agent のバージョンが違えば「再起動」が出る（stop → start → unlock。人間が押したときだけ）
- ghtkn が refresh の失敗の警告（漏れたかもしれない）を出したら、Main session に目立つ知らせを出す
- エージェントには agent の socket を渡さない（ccc2 はエージェントの sandbox で socket を許す設定をしない）

## 4. レビューへの打ち返しの流れ

```
 レビュー待ちのブランチ（PR を記録）
   ├ 知る    人間が「レビューが来た」→ Main が pr_refresh / polling で ccc2 が気づいて Main に知らせる
   ├ 起こす  Main が epic_create(feature=…, review_fix=true, pr_threads=[…])
   ├ 直す    Epic Agent が pr_threads で読み、直してコミットし、pr_reply_draft で返信の下書き
   ├ 閉じる  Epic を閉じると凍結中のブランチへ自動でマージ（フィーチャーブランチの仕組みのまま）
   ├ 承認    人間がブランチの画面の PR の欄の「下書きを確認・承認」で下書きを確かめる
   └ 送る    ccc2 が push（入れていれば）→ 返信 → 解決 の順に送り、読み直す
```

- **レビューの判定**: ccc2 は `GET /pulls/{n}/reviews` から人ごとの最新の判定を出す（承認・変更を求める・取り下げのうち最後のもの。どれも無い人はコメント。書きかけ〔PENDING〕は数えない）。
  `pr_status`・`feature_list`・読み直しの知らせ・ブランチの画面の PR の欄（承認は緑・変更を求めるは赤の chip）に出るので、本文だけの承認（LGTM）も「未解決 0 件」に埋もれない
- **新しいレビューの知らせ**: 前に読んだときから増えた・判定が変わった（取り下げなど）レビューを、判定と本文の要点で知らせる（本文の無いコメントは行のスレッドとして知らせるので除く）。
  polling では、新しいスレッドか新しいレビューか会話欄の新しいコメントがあれば知らせる。今も変更を求めたままの新しい変更の求めは、行のスレッドが無くても「直す指摘があります」として review_fix を勧める（`pr_threads` は省く。Epic Agent は `pr_reviews` で本文を読む）。承認だけなら「承認されました」
- **会話欄の普通のコメント**（issue comments。`GET /issues/{n}/comments`）: 読むたびに記録し、Main session に知らせた位置（`PrRead::comments_seen`）より新しいものを
  「新しい」とする。ccc2 が送ったコメント（承認して送った会話欄の下書きと本文が同じもの）は数えない。知らせには、作者・本文の要点・直す指摘かの目安
  （言葉で見る目安: 直す指摘らしい・質問らしい・bot・感想や連絡など）を入れる。`pr_status`・読み直しの知らせ・ブランチの画面の PR の欄に
  「会話欄のコメント N 件（新しい M 件）」を出す。review_fix の Epic Agent は `pr_reviews` で本文と目安・新しいかの印を読み、返事は `pr_comment_draft` で置く
  - 自動で review_fix を起こす判断には入れない（目安は言葉で見るだけなので外れうる）。直す指摘らしいコメントがあれば、知らせで
    「review_fix の Epic を起こすか、人間に確かめてください」と勧める（`auto_review_fix` でも自動では起こさない）
- **本文だけのコメントのレビュー**（判定が COMMENTED で本文があり、行のスレッドが無いもの）: 人ごとの最新の判定には、前に承認・変更の求めをした人の
  後からのコメントが出ないので、別に数える。Main session に知らせた位置（`PrRead::reviews_seen`。会話欄のコメントと同じときに進める）より新しいものを「新しい」とし、
  `pr_status` に「本文だけのレビュー N 件（新しい M 件）」と、新しいものの要点・目安の行を出す（新しい会話欄のコメントも同じ形で要点の行を出す）。
  知らせの「新しいレビュー」に会話欄のコメントと同じ目安を添え、直す指摘らしければ review_fix を勧める（自動では起こさない）。返事は `pr_comment_draft` で会話欄に置く
- **本文を読む（Main session の `pr_comments`）**: 知らせ・`pr_status` の要点は途中で切れ、知らせた後（既読）は件数しか出ないので、Main session は
  `pr_comments(project, feature, kind?, item?)` で本文を読む。ccc2 が最後に読んだ記録を返すだけで、GitHub には問い合わせない。
  レビュー（送った順。判定と本文。本文の無いコメントのレビューは除く）・会話欄のコメント・行のスレッド（解決済みも。コメントごと）を、
  書いた人・時刻・印（新しい / 既読・bot・ccc2 が送った・判定・直す指摘かの目安）付きで出す。各件の印は `r<レビューの id>`・`c<コメントの id>`・`t<スレッドの番号>`
  - 長さ: 一覧は 1 件（スレッドはコメント 1 つ）ごとに本文を 2000 文字まで（超えたら「残り N 文字。全文は item=… で」）。全体が 30000 文字を超えた後ろの件は要点の 1 行だけにする。
    `item=<印>` で 1 件だけ上限なしの全文を返す（スレッドは差分の断片も）。`kind`（reviews・comments・threads）で種類を絞れる
  - 新しい / 既読: レビューは `reviews_seen`、会話欄のコメントは `comments_seen` より後なら新しい。スレッドのコメントは、知らせた時点のコメントの数（`notified`）より後で未解決なら新しい
  - bot: 作者の名前が `[bot]` で終わる。GraphQL（スレッド）は bot の名前に `[bot]` を付けないので、`__typename` が `Bot` なら付けて REST とそろえる
- **要点の作り方**: 知らせ・`pr_status` の要点は、Markdown の画像（`![must](…)`・`![must][1]`）と `<img alt="must">` を alt の文字（`[must]`。空なら `[画像]`）に置き換え、
  空でない行を空白でつないでから切る。ラベルの画像だけの行で始まる本文でも、続く本文が見える。直す指摘かの目安も置き換えた後の文で見る（画像の URL の言葉で見誤らない）
- **書きかけのレビュー**（PENDING）: GitHub で「Submit review」を押すまで送られていない。GitHub は書いた本人のトークンにだけ返すので、ccc2 が人間のトークンで読むと見える。
  判定・知らせには数えず、`pr_status`・`pr_reviews` に「⚠ 送っていない書きかけのレビュー N 件」と出して、送り忘れに気づけるようにする
- **GitHub 上の先頭と衝突**: `GET /pulls/{n}` の `head.sha`・`base.sha`・`mergeable`・`mergeable_state` を記録する。
  `pr_status`・`feature_list`・ブランチの画面の PR の欄に、GitHub 上の先頭・手元のブランチとの関係（同じ・手元が先・GitHub が先・食い違い。
  GitHub の先頭のコミットが手元に無ければ「GitHub が先か食い違い」）・衝突の有無（衝突あり・衝突なし・GitHub が計算中）を出す。
  `pr_status` は読むたびに手元の git で関係を確かめ直す。画面は描くたびに git を動かさないよう、ccc2 が読んだ時点の関係を出す。
  `mergeable` が null（GitHub が計算中）のときは前に分かった値を残し、「計算中（前回は…）」と出す。`feature_list` の「PR の時点」も GitHub 上の先頭に合わせる
- **先頭・衝突・承認の取り下げの知らせ**: polling で、先頭のコミットが変わった（`GET /compare/{前}...{今}` の status が ahead なら push、diverged・behind なら force push）、
  衝突が出た・消えた、承認が取り下げられた（APPROVED → DISMISSED。再承認が要ることを添える）に気づいたら Main session に知らせる。
  新しいレビューと同時なら同じ知らせにまとめる。ccc2 自身が送った push は、送った後に読み直すので知らせない
- 承認の窓では、下書きごとに送る・送らないを選べる。送る順（push → 返信 → 解決）を出す
- 下書きのカードには下書きの番号（`#7` など。Main session・Epic Agent・知らせで使う番号）を出す。カードごとの「削除」で、その下書きだけを送らない（取り下げ。理由「人間が削除しました」）にでき、窓から消える。
  消せるのはまだ送っていないもの（下書き・送れなかった）だけ。承認済み（送っている途中）・送信済みは消せない。PR の作成の下書きのカードも同じ（番号と「削除」。Main session に知らせる）
- Main session は `pr_draft_withdraw(draft, reason)` で、まだ送っていない下書きを 1 件ずつ取り消せる（同じく取り下げにし、理由を残す）。
  会話欄のコメントは書き直しても前の下書きが残るので、古いものはこれか画面の「削除」で消す。`pr_status` の「承認待ちの下書き」に番号が出る
- review_fix の Epic Agent も `pr_draft_withdraw` で、自分の Epic が置いた、まだ送っていない下書きだけを取り下げられる（ほかの Epic・Main session・人間の下書きと送ったものは断る）。会話欄のコメントを書き直したら古いものを取り下げる
- push を入れていない Project で手元の先頭が PR の先頭と違えば「push してから承認してください」と出し、送るときにも確かめて送らない
- 「修正を依頼…」: コメントを、下書きを作った Epic Agent（動いていれば）か Main session に渡す。「選んだ下書きをすべて送らない」は、「送る」を入れた下書きをまとめて取り下げる
- 途中で失敗したら残りは送らず、どこまで送ったかを Main session と Epic に残す。送れなかった下書きは窓から送り直せる
- 送った後、PR の時点（`pr_rev`）を push した先頭にする
- 返信は REST の `POST /pulls/{n}/comments/{先頭のコメント}/replies`、解決は GraphQL の `resolveReviewThread`（`viewerCanResolve` が偽なら送らない）。続けて送るときは 1 秒あける

## 5. PR の作成

- 画面: ブランチの画面の作業中のブランチの「PR を作成」→ タイトル・説明を書いて「PR を作成」（人間が書いたものはそのまま承認とみなす）
- Main session: 人間が頼んだら `pr_create(project, feature, title, body, draft?)` で下書きを置く → 人間が PR の欄の承認の窓で「承認して作成」
- ccc2 はブランチを origin へ push し（同じ名前）、`POST /pulls` で PR を作り、PR の URL と番号を記録して、ブランチをレビュー待ち（凍結）にする。`feature_list` に `PR #<番号>` が出る
- **stacked PR**: 子のフィーチャーブランチの PR の base は親のブランチ。親の PR がまだ無ければ断る（親から先に作る）
- PR のマージ: ccc2 が読み直し・polling でマージに気づくと、人間の pull を待たずに片付ける（下の「マージの片付け」）。クローズ（マージなし）は Main session に知らせる
- **base を GitHub の最新にする**: 下書きを置く・承認する・載せ替える前に、ccc2 が base を GitHub から取ってきて、遅れ・衝突の見込み（衝突の見立て）を承認の窓と知らせに出す。衝突しそうなら承認しても作らない（`docs/ccc2-base-sync.md`）

### 画像の添付

PR の作成（`pr_create`）・スレッドへの返信（`pr_reply_draft`）・会話欄のコメント（`pr_comment_draft`）の下書きに、手元の画像を添付できる
（変えた画面の前後のスクリーンショットなど）。**ccc2 は画像を GitHub に上げない**（下の「調べた結果」: 公式の API が無い）。
ccc2 は本文の画像の位置に「ここに貼ってください」の印を入れて送り、人間が ccc2 の画面の「コピー」で画像をクリップボードに写して、GitHub の画面に貼る。

- **指し方**: 道具の `attachments` に画像のパスを並べる（1 件 10 枚まで・1 枚 10 MB まで・png / jpg / jpeg / gif / webp。中身の頭も確かめる）。
  相対パスは、Epic Agent なら作業ディレクトリ、Main session なら Project のディレクトリから。読めるのは Project のディレクトリ（共有するディレクトリを含む）と、
  その Project の Epic の作業ディレクトリの中だけ（外のファイル・`..` で出るものは断る）
- **写し**: 下書きを置くときに、画像を Task Board の隣（`<アカウント>/pr-assets/<sha256>.<拡張子>`）へ写して sha256 を覚える。承認の窓・PR の欄はこの写しを見せ、
  「コピー」も写しを読み直して sha256 を確かめてから写す（承認したものと貼るものを同じにする。worktree を片付けても消えない）
- **本文での位置**: 本文に `![前](attachment:before.png)` のように `attachment:<ファイルの名前>` か `attachment:<番号>`（1 から）を書くと、
  送るときにその画像の形全体（画像の形でなければその語）を `（画像 1「before.png」: GitHub の画面でここに貼ってください）` の印に替える。
  本文に出てこない画像は、本文の末尾に印を足す（`crates/ccc2-board/src/pr_assets.rs` の `mark_for_paste`）
- **承認の窓・PR の欄**: 添付は画像ごとに 1 行で、番号・名前・大きさと「コピー」「Finder」「プレビュー」（原寸の窓で開く）を出す。縮小の画像は出さない（長い名前は行の中で切る）
- **送るとき**: 印を入れた本文で PR を作る・返信する・コメントする（画像のための通信はしない）。送った本文は印を入れたものに書き換える（会話欄の「ccc2 が送った」の見分けのため）。
  送った結果・知らせに「手で貼る画像 n 枚: 1. 名前（写し: パス）…」が出る。`pr_drafts` には添付が「GitHub には上げず、人間が手で貼る」と出る
- **貼り方**（人間）: ブランチの画面の PR の欄に、送った下書きの画像が「手で貼る画像」として並ぶ。
  1. GitHub の画面でそのコメント・PR の説明の編集を開き、印「（画像 n「名前」: …）」を選ぶ
  2. ccc2 の「コピー」を押し（画像がクリップボードに入る。PNG 以外は PNG に直す。GIF は最初のコマだけ）、GitHub の編集欄で ⌘V。GitHub がその場で上げて `https://github.com/user-attachments/assets/…` を埋める
  3. 動く GIF などを元のまま貼りたいときは「Finder」で写しの場所を開き、そのファイルを GitHub の編集欄へドラッグする

**調べた結果**（2026-12、Epic #187。公開の文書を読んだだけで、GitHub への書き込みはしていない）: 画像を issue・PR・コメントに添付する**公式の API（REST・GraphQL）は無い**。

- GitHub CLI の changelog（[2026-09-01 GitHub CLI: media in issues, pull requests, and comments](https://github.blog/changelog/2026-09-01-github-cli-media-in-issues-pull-requests-and-comments/)）:
  gh v2.99.0 の `--attach` が「uploads a local image or video and references it inline in an issue, pull request, or comment body」とだけあり、使う API・端点の案内は無い。
  認証は「either the OAuth token from `gh auth login` or a classic personal access token」、「Write access to the repository you are attaching to is required for image uploading」、
  「GitHub Enterprise Server is not supported in this release」
- CLI の文書（[Attaching files with GitHub CLI](https://docs.github.com/en/github-cli/github-cli/attaching-files-with-github-cli)）:
  「GitHub CLI uploads the file to GitHub and writes the resulting URL into the body」。API・端点・トークンの種類の記載は無く、リンク先は画面の「Attaching files」の説明だけ
- docs.github.com の REST・GraphQL の文書に、`user-attachments` に上げる端点は無い。公式に文書化された上げ口はリリースの添付（`POST https://uploads.github.com/repos/{owner}/{repo}/releases/{release_id}/assets`）だけ
- 手元の gh 2.106.0 の中を読むと、`POST https://uploads.github.com/user-attachments/assets?name=…&content_type=…&repository_id=…` に画像のバイトを送っていた。
  ただし API としての案内が無い（文書化されていない）ので、ccc2 では**使わない**（人間の判断）。gh を ccc2 から呼んで上げるのも、同じ口を使うので採らない
- 前のバージョン（Epic #183）の「隠れた ref に画像のコミットを置く」作りは、リポジトリに画像を入れるので**やめた**（人間の判断）。リリースの添付・見えるブランチも同じ理由で採らない
- 公式の API が出たら、`mark_for_paste` の代わりにその API で上げて URL を埋める作りに戻せる（下書き・写し・承認の窓はそのまま使える）

**確かめ方**: 試験は `cargo test -p ccc2-board pr_assets`（印の入れ方）・`-p ccc2-mcp attachments`・`-p ccc2 github::tests::approved_c`（GitHub は録画した応答。画像の通信・`/git/`・`refs/ccc/assets` への書き込みが無いこと）・
`-p ccc2 copy_image`（「コピー」が写しを確かめて PNG にすること）。

**前のバージョンが上げた ref の片付け**: Epic #183 のバージョンは、承認した添付を `refs/ccc/assets/<コミット>` という隠れた ref にコミットとして上げ、
本文に `https://github.com/<owner>/<repo>/blob/<コミット>/<名前>?raw=true` を埋めていた。今のバージョンは新しく上げないが、既に上げた ref はリモートに残る。
ccc2 は自動では消さない（消すかどうかは人間が決める）。上げた ref は、下書きに記録が残っていれば `pr_status`（Main session）・`pr_drafts`（Epic Agent）に
「前のバージョンが画像 n 枚を上げた ref」として出る。消すときは、人間が手元のリポジトリで次を行う。

1. 一覧を見る: `git ls-remote origin 'refs/ccc/assets/*'`
2. その ref を指す本文を探す: ref の名前のコミット（`blob/<コミット>/`）を URL に含むコメント・PR の説明。消すと、その画像は表示されなくなる（リンク切れ）
3. 画像を残したいなら、先に GitHub の画面でそのコメント・説明を編集し、画像を貼り直す（上の「貼り方」。GitHub の添付になり、ref を消しても消えない）
4. ref を消す: `git push origin --delete refs/ccc/assets/<コミット>`（複数なら 1 つずつ。ブランチ・タグではないので、ほかの人の clone には入っていない）
5. 確かめる: `git ls-remote origin 'refs/ccc/assets/*'` に出なくなる

- 例（架空）: `refs/ccc/assets/0123456789abcdef0123456789abcdef01234567` を消す前に、PR #7 のコメントの `blob/0123456…/1-before.png?raw=true` の画像を貼り直す
- ref を消しても、GitHub の中にコミットがしばらく残ることがある（到達できないコミットの掃除は GitHub が行う）。確実に消したい中身（秘密など）を上げてしまったときは、GitHub のサポートへの依頼が要る

### マージの片付け

1. ccc2 がトークンで GitHub から分岐元（PR の base）を `refs/ccc/<board-id>/github/<分岐元>` に取ってくる（取れなければ 1 度だけ知らせ、polling の間隔ごとにやり直す）
2. 手元の分岐元のブランチを、安全なときだけ fast-forward で進める。次のときは手元に触れず、理由を知らせに書く
   - 手元の分岐元に GitHub に無いコミットがある（前に進めるだけで済まない）
   - 分岐元を開いている作業ディレクトリにコミットしていない変更がある
3. マージの内容（squash のコミットなど）が取ってきた分岐元に入ったことを確かめ、マージ済みに確定する。子のブランチは分岐元を付け替えて載せ替えを頼み、残っている Epic・成果は後継へ付け替える（今までの確定と同じ）。
   手元の分岐元を進めなかったときは、子を取ってきた分岐元の先頭の上に載せ替える（meta `features.restack_onto:<feature_id>`）
4. 後継が決まらない・PR の base が ccc2 の分岐元と違うなど、確定できないときは確定せず、Main session に知らせて任せる。その間ブランチの画面・`feature_list`・`pr_status` は「マージ済み（確定待ち）」と出す（「レビュー待ち」とは出さない）
5. 済んだ印は meta `github.settled:<feature_id>`。載せ替えで衝突したときは今までどおり直しの Epic を起こす。
   取ってきた分岐元の上への載せ替えで衝突したときは、直しの Epic の worktree と基準（閉じた後にブランチを動かすときの分岐の時点）も、
   取ってきた分岐元の先頭にする（meta `features.restack_from:` の 3 つ目）。手元の分岐元が古いままでも、マージ済みの PR の中身は抜けない。
   載せ替えの先の印は、載せ替えか直しが済むまで残し、手元の分岐元がその先頭を含むようになったら外す

連携を入れていない Project では今までどおり、手元の分岐元を pull すると ccc2 が気づいて確定する

## 6. 通知

| 通知イベント（通知の設定の名前） | いつ | 文 |
|---|---|---|
| GitHub の認証（`github_auth`） | 取得方法が「再ログインが要る」・ghtkn の agent の状態のせいで取れない | 「GitHub の認証が要ります」 |
| PR の送信の承認待ち（`github_approval`） | 下書き（返信・コメント・PR の作成）があるブランチ | 「PR の送信の承認待ち」 |

Slack・macOS の通知には中身（ブランチ・PR・取得方法の名前）を入れない。Main session には Task Board の知らせで詳しく届く。

## 7. 実装

| 場所 | 中身 |
|---|---|
| `crates/ccc2-github/` | トークンの取得方法（`source.rs`）・メモリの覚え（`tokens.rs`）・REST/GraphQL（`api.rs`。ETag・401 とトークンの取り消しの 403 の取り直し・rate limit と権限の見分け）・ghtkn（`ghtkn.rs`。STATUS・pty の unlock・device flow の読み取り）・push（`push.rs`）。通信は `http::Transport` を通す（試験は `Recorded`） |
| `crates/ccc2-relay/src/fetch.rs` | HTTPS の要求を 1 回送る（hyper ＋ rustls。https だけ・リダイレクトを追わない・本文の上限） |
| `crates/ccc2-board/src/pr_verdict.rs` | レビューの判定のまとめ（人ごとの最新の判定・前に読んだときから増えた・変わったレビュー） |
| `crates/ccc2-board/src/pr_assets.rs` | 下書きの添付の画像（移行の手順 28: `pr_drafts.attachments`・`pr_drafts.assets`〔前のバージョンが上げた記録〕）。写し（`pr-assets/<sha256>.<拡張子>`）・形式と大きさの確かめ・sha256 の確かめ直し・手で貼る印（`mark_for_paste`） |
| `crates/ccc2-board/src/github.rs` | 移行の手順 23 の表: `projects.github`（設定の JSON）・`pr_reads`（読んだ PR）・`pr_threads`（ccc2 の中の番号・`notified`）・`pr_drafts`（下書き。`approved` は `approve_pr_drafts` だけ）。meta の頼み `github.refresh:`・`github.send:`・`github.create:` と取得方法の状態 `github.source:` |
| `crates/ccc2-mcp/src/github.rs` | 道具（`pr_create`・`pr_reply_draft`・`pr_comment_draft` の `attachments` は読める場所を確かめて写す。Main: `pr_status`・`pr_comments`〔本文は `github_comments.rs`〕・`pr_refresh`・`pr_create`・`pr_draft_withdraw`。Epic Agent〔review_fix・連携を入れた Project だけ〕: `pr_threads`・`pr_reviews`・`pr_reply_draft`・`pr_comment_draft`・`pr_drafts`・`pr_draft_withdraw`〔この Epic が置いた、まだ送っていない下書きだけ〕）。`epic_create` の `pr_threads` は `epic.pr_threads:<番号>` に置く |
| `crates/ccc2/src/github/mod.rs` | アカウントごとのスレッド `Hub`（1 秒ごと）: 読み直しの頼み・polling・承認した送信・PR の作成・接続の確かめ。`workspace.rs` で起こす |
| `crates/ccc2/src/github/ghtkn.rs` | ghtkn の agent の見張り（アカウント共通のスレッド）・起動・起動し直し・unlock・ログイン |
| `crates/ccc2/src/ui/app/github.rs` | PR の欄・承認の窓・PR を作る欄・Project の編集の GitHub の欄・ghtkn の帯と窓 |
| `crates/ccc2/src/cli.rs` | `ccc2 github-credential`（push のときの credential helper） |

- 読みの順: `GET /pulls/{n}` → `/pulls/{n}/reviews` → `/pulls/{n}/comments` → `/issues/{n}/comments`（どれも ETag 付き。304 は数えない）。
  どれかが変わった・頼まれた・5 分たったときだけ GraphQL の `reviewThreads` を読む
- スレッドの「新しい」は、未解決で、Main session に知らせた時点（`notified`）よりコメントが増えたもの。自分の返信を送ったら `notified` を 1 足す
- 試験: `cargo test -p ccc2-github -p ccc2-mcp -p ccc2`（録画した応答・偽の gh・偽の push。実際の GitHub・ghtkn の agent には触らない）

## 8. 他の人の PR の動作確認とレビュー

他の人からレビューを頼まれた PR を、ccc2 の Epic で動作確認してレビューする。Project の GitHub 連携の「他の人の PR のレビュー」を入れたときだけ使える。

```
 人間「demo の PR #12 をレビューして」
   ├ 作る      Main: epic_create(project, title, goal, criteria, review_pr=12)  → 取り込み待ち（起動しない）
   ├ 取り込む  ccc2: GET /pulls/12 → git fetch で refs/ccc/pr/12/head・/base → merge-base を記録
   │           → 先頭のコミットで worktree（detached HEAD。ブランチは作らない）→ Epic Agent を起動
   ├ 確かめる  Epic Agent: 差分を読む・テストやアプリを動かす
   ├ 下書き    pr_review_comment（行ごと）・pr_review_summary（全体・判定の案・動作確認の結果）→ report_done
   ├ 承認      人間: Epic の詳細の「PR のレビュー」→「Diff のウィンドウで開く」で直して「承認して送る」
   ├ 送る      ccc2: 先頭が変わっていなければ POST /pulls/12/reviews（1 つのレビュー）→ 結果を Main と Epic に
   └ 閉じる    Change を作らない・マージしない。worktree（取り残しがあっても）と refs/ccc/pr/12/* を消す
```

- 同じ Project・同じ PR の閉じていないレビュー用の Epic は 1 つだけ。fork からの PR も `refs/pull/<n>/head` で取り込める
- 取り込みの fetch も、push と同じくトークンを pipe で渡す（`ccc2 github-credential`。引数・環境変数・ファイルに載せない）
- PR はフィーチャーブランチの木に入らない（`refs/ccc/` はブランチではないので、ブランチの一覧・見回り・自動の片付けの対象外）
- 動作確認で PR のコードを手元で動かしてよい（人間が頼んだ時点で人間の責任）。生成物は worktree の中に出してよく、閉じると消える

### 8.1 Epic Agent の道具（レビュー用の Epic だけに出す）

| 道具 | 中身 |
|---|---|
| `pr_review_info` | PR の説明・作者・base・先頭・差分の起点・変更のファイル・ほかの人のレビューと会話欄のコメント |
| `pr_review_comment(path, line, body, side?, start_line?, id?, delete?)` | 行ごとのコメントの下書き。差分（起点..先頭）の外の行は断る（差分の範囲を返す）。直しの提案は ```` ```suggestion ```` |
| `pr_review_summary(body?, event?, verification?, changes?)` | 全体のコメント・判定の案・動作確認の結果。呼ぶと下書きが今の先頭に対するバージョンになる。先頭が進んだ後は `changes`（前のバージョンからの変化）が要る |
| `pr_review_draft` | 下書きの全体（状態・バージョンの記録・行ごとのコメントのバージョン） |

### 8.2 下書きの後に PR の先頭が進んだとき

- ccc2 は、閉じていない・送っていないレビュー用の Epic の PR を polling の間隔（既定 60 秒・下限 30 秒。ETag 付きの `GET /pulls/{n}`）で読む。送る直前にも読む
- 進んでいたら: 取り込み直す → worktree を新しい先頭に進める（`git checkout --detach`。手元の変更で進められなければ、Agent に進め方を知らせる）→
  下書きを見直し待ちに戻す（承認済みでも送らない）→ Epic Agent に `[ccc]` で前に見た sha・新しい sha・`git diff <前>..<新>` を知らせる（確認待ちの Epic は作業中に戻す）
- Epic Agent が見直して `pr_review_summary(changes=…)` を呼ぶと、下書きが新しい先頭に対するバージョンになる。それまで窓は承認できない
- 窓には、下書きのバージョン・どの先頭に対するものか・前のバージョンからの変化を出し、「前のバージョンからの差分を見る」で作者が追加した変更だけを見られる。このバージョンで追加・編集したコメントには印（「・バージョン N で追加・編集」）を付ける
- 送った後の再レビューはまだ無い（次の段階）

### 8.3 Diff の窓（PR のレビューの形）

- 行の番号を押してコメントを足す・カードの「編集」「削除」で編集・削除する（GitHub の差分の行だけ。前のバージョンからの差分では変更前の行に付けない）
- 全体のコメント（送る本文）・判定（Approve / Request changes / Comment）・「動作確認の結果を本文の最後に付ける」を選ぶ
- 「下書きを保存」「送らない」「承認して送る」（判定を選んでいて、見直し待ちでないときだけ）・「修正を依頼」（Epic Agent に `[ccc]` で渡す。終わった Epic なら Main session に）
- Request changes には本文か行のコメントが要る。自分の PR への Approve・Request changes は GitHub が断る（422）ので、Comment にして承認し直す
- Epic Agent が完了を報告し、下書きが今の先頭に対するものなら、通知「PR の送信の承認待ち」（`github_approval`）を出す

### 8.4 実装

| 場所 | 中身 |
|---|---|
| `crates/ccc2-board/src/pr_review.rs` | 移行の手順 24 の表: `pr_review_targets`（Epic と PR・取り込んだ中身）・`pr_review_drafts`（全体・判定・動作確認・`reviewed_sha`・バージョンの記録）・`pr_review_comments`（行ごと・`rev`）。送る頼み `github.review_send:<epic>` は `approve_review_draft`（画面）だけが置く。取り込み待ちの Epic は `ready_epics` に出さない |
| `crates/ccc2-github/src/push.rs`・`api.rs` | `fetch`（その場限りの資格情報）・`submit_review` |
| `crates/ccc2/src/github/review.rs` | Hub の取り込み・polling と取り込み直し・送信（送る直前の先頭の確かめ） |
| `crates/ccc2/src/stack.rs` | `assign_review_worktree`（detached HEAD）・`finish_review_epic`（worktree と ref の片付け） |
| `crates/ccc2-mcp/src/pr_review.rs` | Epic Agent の道具（差分の中の行の確かめ） |
| `crates/ccc2/src/ui/diff_review/pr.rs`・`ui/app/pr_review.rs` | Diff の窓の PR のレビューの形・Epic の詳細の欄 |

- 試験: `crates/ccc2/src/github/review_tests.rs`（偽物の GitHub: 録画した応答と、手元のリポジトリの `refs/pull/12/head` を元にした偽の fetch。取り込み・下書き・先頭が進んだときの取り込み直し・送る直前の取り込み直し・承認したときだけの送信・片付け）
- 画面の確かめ: `.shared/epic-112/setup.sh`（架空の PR と下書きを入れた CCC2_HOME を作る。`stale` で見直し待ち）→ `shots.sh`。GUI が GitHub に問い合わせないよう、作った後に Project の連携を切っている

