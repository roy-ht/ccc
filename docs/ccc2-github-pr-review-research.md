# ccc2 から GitHub の PR のレビューを読み書きする仕組みの調査

Epic #107 の調査の結果。実装はしていない。設計案は `specs/ccc2/github-pr-review.md` にある。

- 調べた日: 2026-11-26。出典の URL はすべてこの日に読んだもの
- 印: **[公式]** docs.github.com などの公式の文書 / **[報告]** コミュニティ・第三者の報告 / **[推測]** この調査での推測（裏付けなし）
- GitHub の API を実際に呼ぶ試しはしていない（文書を読んだだけ）

## 1. 新しいレビュー・コメントを知る方法（polling）

前提: ccc2 は手元の Mac で動き、外から入ってくる口（公開の URL）は無い。対象は会社の org の private リポジトリ（GitHub.com）。

### 1.1 結論

- **polling は作れる**。REST の条件付きの要求（ETag）で「変わっていなければ 304」を受ければ、rate limit をほとんど使わずに 60 秒ごとに見られる。
  GitHub App のユーザーのトークン・fine-grained PAT・gh のトークンのどれでも使える
- 解決済みかどうか（isResolved）は GraphQL でしか読めず、GraphQL には 304 が無い。REST で変化を見つけたときだけ読む
- Notifications API は classic PAT 専用で、GitHub App のトークン・fine-grained PAT では使えない。主の方法にはしない
- Webhook は手元で受けるのに中継が要る。`gh webhook forward` は開発用でサポート外・admin 権限が要る。smee.io は第三者の中継で、社内の PR の中身が外を通る。どちらも常用に向かない
- Actions で知らせを作る形は、会社のリポジトリに workflow を入れる必要があり、手元は結局どこかを読むので得が少ない

### 1.2 比べた表

| 方式 | 遅れ | 費用 | 認証（App のユーザーのトークンで使えるか） | ネットワーク | 実装の大きさ | 主な難点 |
|---|---|---|---|---|---|---|
| A. REST の定期の読み＋ETag | 間隔しだい（例 60 秒） | なし。304 は数えない | **使える**（Pull requests・Issues の read） | 外向きの HTTPS だけ | 小 | トークンを替えた直後の 1 回は 200。解決済みは分からない |
| B. GraphQL の `reviewThreads` の定期の読み | 間隔しだい | 毎回 1 point 以上（304 なし） | 使える | 外向きの HTTPS だけ | 小〜中 | 毎回 rate limit を使う。A の補助に |
| C. Notifications API | `X-Poll-Interval`（例 60 秒） | 304 は数えない | **使えない**（classic PAT だけ。org が classic PAT を止めていることもある） | 外向きの HTTPS だけ | 小 | トークンの条件が合わない |
| D. `gh webhook forward` | ほぼすぐ | なし | リポジトリの admin が要る。App のトークンで使えるかは未確認 | 外向きの WebSocket だけ | 中 | 開発用・サポート外、同じリポジトリで同時に 1 人だけ |
| E. smee.io ＋ webhook | ほぼすぐ | なし | webhook を作るのに admin か App の owner が要る | 外向きの HTTPS（SSE） | 中 | 社内の PR の中身が第三者のサービスを通る。公式も本番では使うなという |
| F. Actions → Slack など | 数十秒〜数分（推測） | private のリポジトリは Actions の分を使う | 手元の側は別の仕組みが要る | 書く先しだい | 中〜大 | 会社のリポジトリを変える。fork・secrets の制約 |

**推奨: A を主にし、B で補う**（詳しくは 1.7）。

### 1.3 条件付きの要求（ETag・Last-Modified）

- [公式] 多くの REST のエンドポイントは `etag` を返し、`last-modified` を返すものもある。`if-none-match` / `if-modified-since` に入れて送ると、変わっていなければ `304 Not Modified`
- [公式] 304 になった条件付きの要求は primary rate limit に数えない。**`Authorization` ヘッダーで正しく認証していることが条件**。POST・PUT・PATCH・DELETE は対象外
- [公式] トークンの種類で扱いが変わるという記述は無い（認証付きならどれも同じと読める）
- [報告] 認証なしでは 304 でも数えられた（DEV Community）
- [報告] ETag はトークンごとに違い、トークンが替わると 304 にならなかった（GITHUB_TOKEN の例）。キャッシュはトークンごとに分ける実装例がある
- [推測] 期限の短いトークン（8 時間）では、替えた直後の 1 回ずつは 200 になり、少し rate limit を使う
- [公式] GraphQL の rate limit の文書には条件付きの要求の話が無い。GraphQL は毎回 point を使う前提にする
- [公式] GraphQL の point: 各 connection の `first`/`last` の上限まで取ると仮定して要る要求の数を足し、100 で割って丸める（最小 1）。`first`/`last` は 1〜100、1 回で 50 万ノードまで。10 秒を超えると打ち切られ、余分に引かれる

出典:
- https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api
- https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api
- https://dev.to/0012303/github-api-rate-limits-an-unauthenticated-304-still-costs-you-a-request-3af7
- https://github.com/AARMOU/arcana_table/pull/619 ・ https://github.com/coe0718/diaktoros/issues/1646

### 1.4 rate limit の量

[公式] primary rate limit（REST・1 時間あたり）:

| 認証 | 上限 |
|---|---|
| 認証なし | 60（IP ごと） |
| ユーザー（PAT・ユーザーの代わりに動くアプリ） | 5,000。これらで共有 |
| GitHub App のユーザーのトークン | ユーザーの上限に従い、そのユーザーの PAT などと共有 |
| Enterprise Cloud の org が持つ GitHub App | 15,000 |
| インストールのトークン | 最低 5,000（リポジトリ・ユーザーが 20 を超えると 1 つにつき +50、最大 12,500）。Enterprise Cloud は 15,000 |
| GITHUB_TOKEN（Actions） | リポジトリごとに 1,000。Enterprise Cloud は 15,000 |

- [公式] GraphQL（1 時間あたりの point）: ユーザーは 5,000。インストールは 5,000〜12,500
- [公式] secondary rate limit: 同時に 100 まで（REST と GraphQL で共有）。1 分あたりエンドポイントごとに REST 900 点・GraphQL 2,000 点
  （REST の GET は 1 点、書き込みは 5 点。GraphQL のクエリは 1 点、mutation は 5 点）。中身を作る操作は 1 分 80 件・1 時間 500 件。値は予告なく変わる
- [公式] 推奨: 要求は並べずに順に送る。polling より webhook を勧める。polling するなら要るだけの頻度で決まった間隔に。`x-poll-interval` があればそれ以上あける
- [公式] `GET /rate_limit` は primary に数えない（secondary には数えることがある）

出典:
- https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api
- https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api

### 1.5 読む対象のエンドポイント

[公式]

| エンドポイント | since | 並べ方 | 備考 |
|---|---|---|---|
| `GET /repos/{o}/{r}/pulls/{n}/reviews`（レビュー本体） | なし | 時系列で固定 | per_page は最大 100 |
| `GET /repos/{o}/{r}/pulls/{n}/comments`（差分への review comment） | あり（更新がこの時刻より後） | `created`/`updated` | |
| `GET /repos/{o}/{r}/pulls/comments`（リポジトリ全体の review comment） | あり | `created`/`updated` | sort を付けないと ID の昇順 |
| `GET /repos/{o}/{r}/issues/{n}/comments`（PR の会話欄） | あり | ID の昇順 | PR は issue でもある |
| `GET /repos/{o}/{r}/issues/comments`（リポジトリ全体） | あり | `created`/`updated` | |
| `GET /repos/{o}/{r}/issues/{n}/timeline` | なし | なし | reviewed・commented・line-commented を含む |

- [公式] 上の GET はすべて「GitHub App のユーザーのトークンで使えるエンドポイント」の一覧にある
- [公式] fine-grained PAT の権限: reviews と pulls の comments は Pull requests の read。issues の comments と timeline は Issues か Pull requests の read
- [公式] 解決済みかどうか（`isResolved`）・古くなったか（`isOutdated`）は GraphQL の `PullRequestReviewThread` で読む。REST には解決済みの項目が無い
- [公式] PR 本体の `updated_at` が review comment で更新されるかは書かれていない。[推測] 変化の手がかりは `since` と ETag にし、`updated_at` には頼らない

出典:
- https://docs.github.com/en/rest/pulls/reviews ・ https://docs.github.com/en/rest/pulls/comments
- https://docs.github.com/en/rest/issues/comments ・ https://docs.github.com/en/rest/issues/timeline
- https://docs.github.com/en/rest/authentication/endpoints-available-for-github-app-user-access-tokens
- https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens
- https://docs.github.com/en/graphql/reference/pulls

### 1.6 Notifications API・Webhook・Actions

**Notifications API**（`GET /notifications`、`GET /repos/{o}/{r}/notifications`）

- [公式] `X-Poll-Interval` は polling してよい間隔（秒）。混んでいると長くなる。`Last-Modified` で polling する作りで、新しい通知が無ければ 304（rate limit に数えない）
- [公式] パラメータ: `all`・`participating`・`since`・`before`。reason は `review_requested`・`comment`・`mention`・`author`・`state_change` など
- [公式] **「personal access token (classic) による認証しか受け付けない」**（scope は `notifications` か `repo`）。
  App のユーザーのトークンで使えるエンドポイントの一覧にも、fine-grained PAT の権限の一覧にも無い
- [公式] org の owner は classic PAT から org のリソースへの読みを止められる。会社がそうしていれば classic PAT でも会社の通知は読めない
- [公式] `subject` に `title`・`url`・`latest_comment_url`・`type` がある。[推測] レビュー本体を直接指すかは不明

**Webhook**

- [公式] イベント: `pull_request_review`（submitted・edited・dismissed）、`pull_request_review_comment`（created・edited・deleted）、
  `pull_request_review_thread`（resolved・unresolved）、`issue_comment`。ほぼリアルタイムで、polling より軽い
- [公式] 作るには、リポジトリの webhook はリポジトリの admin、org の webhook は org の owner、GitHub App の webhook は App の owner が要る。どれも公開の URL が要る
- [公式] `gh webhook forward`（拡張 `cli/gh-webhook`）は「テストと開発のためだけ」。リポジトリと org の webhook だけ。同じリポジトリで同時に 1 人だけ
- [報告] `gh webhook forward` は GitHub の `webhook-forwarder.github.com` へ外向きの WebSocket でつなぐ（文書化はされていない）。GITHUB_TOKEN では動かない。admin（`admin:repo_hook`）が要る
- [公式] smee.io は本番の転送に使うべきでない。[推測] 第三者の中継で、チャンネルの URL を知っていれば中身が見える。社内の PR の中身を流すと情報管理の決まりに触れるおそれが高い

**Actions の側で知らせを作る**

- [公式] `pull_request_review`・`pull_request_review_comment`・`issue_comment` で workflow を起こせる（`issue_comment` は既定のブランチに workflow があるときだけ）。`pull_request_review_thread` はトリガーに無い
- [公式] fork からの PR では secrets が渡らない。private のリポジトリでは Actions の分（Linux 2 コア $0.006/分）を使う
- [推測] Slack へ送るなら手元に届くのは速いが、Slack を読む仕組みが別に要る。ラベル・status に書くなら手元は結局 GitHub を polling するので A と変わらない。自分のために会社のリポジトリを変えることになる

出典:
- https://docs.github.com/en/rest/activity/notifications
- https://docs.github.com/en/organizations/managing-programmatic-access-to-your-organization/setting-a-personal-access-token-policy-for-your-organization
- https://docs.github.com/en/webhooks/webhook-events-and-payloads ・ https://docs.github.com/en/webhooks/about-webhooks
- https://docs.github.com/en/webhooks/testing-and-troubleshooting-webhooks/using-the-github-cli-to-forward-webhooks-for-testing
- https://github.com/cli/gh-webhook ・ https://github.com/orgs/community/discussions/38262 ・ https://smee.io/
- https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows
- https://docs.github.com/en/billing/concepts/product-billing/github-actions

### 1.7 推奨する polling の形

1. 見張る PR（レビュー待ちのフィーチャーブランチに付いた PR）ごとに、次の 3 つを **順に・60 秒ごと** に読む。
   それぞれ `If-None-Match` を付け、ETag はトークンごと・URL ごとに覚える
   - `GET /pulls/{n}/reviews`
   - `GET /pulls/{n}/comments`
   - `GET /issues/{n}/comments`
   - [推測] `since` を毎回進めると URL が変わって ETag が効かない。ETag を使う読みでは `since` を付けない（または固定の値にする）。
     PR が多いときはリポジトリ全体の `GET /pulls/comments?sort=updated&direction=desc` と `GET /issues/comments?sort=updated&direction=desc` の 1 ページ目に ETag を付けてまとめる
2. 変化を見つけたとき（と、5 分ごと程度）だけ GraphQL で `reviewThreads` を読み、未解決・古くなったかを更新する
3. 403・429 では `retry-after`・`x-ratelimit-reset` に従って待つ
4. 量の見積もり [推測]: 1 つの PR で 3 本 × 60 回 = 180 回/時。304 なら数えない。5,000/時に比べて十分小さい
5. もっと速さが要るなら、会社の承認を得て、社内で正式に用意した受け口へ GitHub App の webhook を向ける形を後で考える

## 2. トークンの取り方

### 2.1 結論

- ccc2 はトークンの取り方を決め打ちにせず、**取り方を外の仕組みに任せる「口」（取り方の選択肢）**を持つ（設計は `specs/ccc2/github-pr-review.md` 3 章）
- 一般の利用者の既定は **`gh auth token`**（gh が入っていて `gh auth login` 済みなら追加の準備が要らない。更新も gh がする）
- 人間の今の環境（ghtkn・agent を常駐）は選択肢の 1 つとして手厚く支える（2.4）
- インストールのトークン（App の秘密鍵）は公式が「利用者の端末で作るべきでない」とする。選択肢には置くが勧めない
- **OIDC は使えない**。Actions のジョブの中で外のクラウドに身元を示すための仕組みで、手元の Mac には発行元が無い（Main の見立ては合っている）
- 要る権限: Pull requests の read/write、Contents の write（push と、報告によれば resolve）、Metadata の read（自動で付く）
- Notifications API を使いたいときだけ classic PAT が要る（1.6）。この設計では使わない

### 2.2 取り方の比べ

| 取り方 | トークンの種類（前置詞） | 期限 | 更新 | 名義 | 権限の絞り | 会社の org での条件 | 向き |
|---|---|---|---|---|---|---|---|
| `gh auth token` | `gho_`（OAuth app） | 既定は無期限。`gh auth login --expiring` で 8 時間 | gh が自動（期限ありのとき） | 本人 | スコープ（`repo` など広い） | org は GitHub CLI の OAuth app を止められない（ghtkn の作者の指摘） | **既定に** |
| ghtkn（`ghtkn get`・agent） | `ghu_`（App のユーザーのトークン） | 8 時間 | keyring: 切れたら人が再認証。agent: refresh token で自動 | 本人（App の印が付く） | App の権限 ∩ 本人 | org に App を入れてもらう | 人間の今の環境。手厚く支える |
| 任意のコマンドの標準出力（`op read …`・社内の道具） | 何でも | 道具しだい（ふつう分からない） | 道具しだい | 道具しだい | 道具しだい | — | 逃げ道 |
| 環境変数（`GH_TOKEN`、次に `GITHUB_TOKEN`） | 何でも | 分からない | 人が入れ替える | — | — | — | 試し・CI 向け |
| OS の Keychain（fine-grained PAT を入れる） | `github_pat_` | 1〜366 日か無期限 | 人が作り直す | 本人 | 1 つの所有者・リポジトリ・細かい権限 | 既定で org の承認が要る。org が禁止できる | 分かりやすい |
| App の秘密鍵 → インストールのトークン | `ghs_` | 1 時間（応答に期限） | JWT で取り直す | App（bot） | リポジトリ・権限で絞れる | App のインストール | 勧めない（秘密鍵が手元に要る） |
| git の credential helper（`git credential fill`） | helper しだい | `password_expiry_utc` があれば分かる | helper しだい | — | — | — | push と同じ資格情報を使いたいとき |
| OIDC | — | — | — | — | — | — | **使えない** |

- [公式] gh: トークンは macOS では Keychain に入る。最低のスコープは `repo`・`read:org`・`gist`。`gh auth token [-h host] [-u user]` は期限ありのトークンなら切れる前に更新してから出す。
  v2.103.0 から `--expiring`（8 時間・回る refresh token。public preview）
- [公式] App のユーザーのトークン: 8 時間、refresh token（`ghr_`）は 6 か月。**refresh するたびに refresh token と古いアクセストークンの両方が無効になる**（回る）。権限は「ユーザーと App の両方が持つものだけ」
- [公式] インストールのトークン: 1 時間。App の秘密鍵で作った JWT で `POST /app/installations/{id}/access_tokens`。「利用者の端末で動くアプリはインストールのトークンを作るべきでない」。秘密鍵には期限が無い
- [公式] fine-grained PAT: リソースの所有者（ユーザーか org の 1 つ）を選ぶ。org の承認は既定で要る。org は classic・fine-grained をそれぞれ禁止できる
- [公式] `op read op://vault/item/field`（`-n` で末尾の改行なし）。`op plugin init gh` は PAT を `GH_TOKEN` に入れて gh を動かす。期限の情報は返らない
- [公式] `git credential fill` に `protocol=https` と `host=github.com` を渡すと `username`・`password` が返る。`password_expiry_utc`（Unix 秒）が付けば期限が分かる。
  [報告] 401 を受けると git は保存した資格情報を消す。[推測] osxkeychain は期限を付けない
- [公式] OIDC: GitHub の OIDC の発行元（`https://token.actions.githubusercontent.com`）がジョブの中で JWT を出し、それを外のクラウドの短い資格情報に換える。ジョブに `id-token: write` が要る。
  GitHub API を呼べないと明言した文書は見つからなかったが、公式の記述はどれも外向けの用途だけ。
  [第三者] Octo STS は OIDC のトークンを GitHub のトークンに換える App だが、[推測] 手元の Mac には OIDC の発行元が無いので使えない

### 2.3 期限・種類・権限の見分け方

- [公式] 前置詞で種類が分かる: `ghp_` classic PAT、`gho_` OAuth app、`ghu_` App のユーザー、`ghs_` インストール、`ghr_` refresh token。[報告] `github_pat_` は fine-grained PAT
- [公式] 応答のヘッダー `GitHub-Authentication-Token-Expiration` で期限が分かる。[報告] 期限が無ければ付かない。App のユーザーのトークンでも付く。期限切れ・取り消し済みは 401
- [公式] `X-OAuth-Scopes` は classic のスコープ（`gho_`・`ghp_` だけ）。fine-grained・App のトークンには付かず、トークン自身の権限を返す API も無い（[報告]）
- [公式] `X-Accepted-GitHub-Permissions`（例 `pull_requests=write,contents=read`）は、そのエンドポイントが**求める**権限。足りないと「Resource not accessible by integration」
- [推測] 権限は前もって全部は確かめられない。読みの権限は PR を 1 回読んで確かめ、書きは GraphQL の `viewerCanReply`・`viewerCanResolve` と、失敗したときの応答で確かめる

### 2.4 ghtkn

（agent の詳しい仕組みは 2.5）

- [公式] GitHub App の Client ID だけで device flow を行い、8 時間の `ghu_` を出す。秘密鍵・client secret は要らない。設定は `~/.config/ghtkn/ghtkn.yaml`（`apps[].name`・`client_id`。複数の App を書ける）
- [公式] 保存先（backend）は `keyring`（既定。macOS の Keychain）・`text`（平文のファイル）・`agent`（常駐。パスフレーズから作る鍵で暗号化）
- [公式] **refresh token を使うのは agent の backend だけ**（v0.3.4 以上）。理由は、macOS では `/usr/bin/security` を通すと同じユーザーのどのプロセスでも Keychain の項目を確認なしに読めるため
- [公式] v0.4.0 から device flow を始めるのは `ghtkn auth` だけ。`get`・`exec`・`git-credential`・Go SDK は、トークンが無いとすぐ失敗する
- [公式] `ghtkn get` は `ghu_…` を標準出力に出す（`-f json` も）。`-m/--min-expiration` で、残りがそれより短いトークンを使わない。作者は `get` より `ghtkn exec -e GH_TOKEN -- cmd` と `ghtkn git-credential` を勧める
- [公式] Go SDK の `AccessToken` は `access_token` と `expiration_date` を持つ。refresh token は返さない
- [報告] agent で refresh を同時に行うと失敗する不具合があり、App ごとのロックで直った（#665・#669）

### 2.5 ghtkn の agent の仕組み

手元の ghtkn 0.4.2 の同梱の文書（`ghtkn docs show …`）・`--help`・GitHub の main のソースを読んだ。実行したのは `ghtkn docs`・`--help`・`ghtkn agent status` だけ。
ソースは main で、0.4.2 と細かいところが違うことがある。以下「docs:」は同梱の文書の名前、「src:」は `github.com/suzuki-shunsuke/ghtkn/blob/main/<path>`、「sdk:」は `github.com/suzuki-shunsuke/ghtkn-go-sdk/blob/main/<path>`。

**起動・停止・状態**

- `ghtkn agent start` はフォアグラウンドで動き、**locked で起動する**（パスフレーズは聞かない）。SIGINT・SIGTERM で socket を消して終わる（help、src: pkg/agent/server/start.go）
- 多重起動: 起動のときに既存の socket へつなぎ、つながれば「another ghtkn agent is already running」で失敗。つながらなければ古い socket として消す。**ロックは取らない**ので、同時に 2 つ start すると競う（src: pkg/agent/server/socket.go）
- `agent stop` は socket で STOP を送る。正常なら exit 0。文書は systemd で `Restart=on-failure` を勧める（docs: agent-deployment）
- `agent status` は**動いていてもいなくても exit 0**。stdout は空で、stderr にログが 1 行（「not running」「running but locked」「running and unlocked」の 3 つ）（src: pkg/controller/agent/status/status.go）。
  手元の実行の結果は「running and unlocked」・`agent_version=0.4.2`・`protocol_version=1`・`refresh_token_enabled=true`（2026-11-26）
- `agent lock` はメモリの鍵を捨てるだけ（プロセスは残る）。`agent reset` は鍵とトークンを全部消す
- socket の場所: `$GHTKN_AGENT_SOCKET` → `$XDG_RUNTIME_DIR/ghtkn/agent.sock` → `$XDG_CACHE_HOME/ghtkn/agent.sock` → `~/.cache/ghtkn/agent.sock`。ディレクトリは 0700、socket は 0600。相手の uid は確かめない（docs: backend）
- 暗号化したトークン: `~/.cache/ghtkn/agent/<client-id>`（AES-256-GCM）。鍵のファイル: `~/.local/share/ghtkn/key`（パスフレーズから Argon2id で作った鍵で包む。最初の unlock で作る）
- ログは stderr に人間向けの色付きの文（パイプでも `NO_COLOR=1` でも色が付く）。JSON のログは無い。`--log-level`・`GHTKN_LOG_LEVEL`
- ghtkn を更新しても、動いている agent は古いまま。stop → start → unlock が要る。新しすぎるクライアントは古い agent を断る（docs: backend）
- macOS の launchd の例は無い（「`&` か nohup で切り離す」だけ。docs: agent-deployment）

**unlock**

- **パスフレーズは端末（TTY）からしか読まない**。stdin が端末でなければ「a terminal is required to enter the agent passphrase」で終わる。環境変数・ファイル・パイプ・引数では渡せない
  （src: pkg/agent/tty/passphrase.go。コメントに "never read from an environment variable or a pipe"）
- 初回（鍵のファイルが無い）は新しいパスフレーズを 2 回聞く。2 回目からは 1 回。すでに unlock 済みなら何もせず成功
- 違うパスフレーズはすぐ失敗し、再試行も回数の制限も無い（src: pkg/controller/agent/unlock/unlock.go・pkg/agent/server/unlock.go）
- `--enable-refresh` は unlock のたびに付ける。付け忘れると「保存した refresh token を捨ててよいか（y/N）」と聞かれる。refresh を使うかは unlock の間は変えられない。`--refresh-token-ttl`（既定 7d、6 か月未満）
- **時間切れで lock されることは無い**。lock されるのは `agent lock`・stop・プロセスの終了のときだけ。起動し直すと必ず locked
- [推測] プログラムから CLI でパスフレーズを渡すには、擬似端末（pty）の中で `ghtkn agent unlock` を動かすしかない。もう 1 つは socket へ直接 UNLOCK を送る形（内部のプロトコル）

**トークンの期限と refresh**

- agent は**自分から先に refresh しない**。GET が来て、トークンが切れているか `min_expiration` を満たさないときに refresh する（src: pkg/agent/server/get.go）
- refresh token は agent の中にだけあり、外へ出す API は無い。使われない refresh token は TTL の後に消える（24 時間ごとの掃除）
- refresh に失敗すると、応答の `warning` に「漏れたかもしれない。セキュリティの出来事として扱え」が入る。その後は `not found`（device flow のやり直しが要る）

**auth と device flow**

- device flow を始めるのは `ghtkn auth` だけ（v0.4.0 から）。agent の backend では agent 自身が GitHub と device flow を行う
- 表示はすべて stderr: `Copy your one-time code: XXXX-XXXX`、`This code is valid until <RFC3339>`、URL（`?skip_account_picker=true` 付き）
  （sdk: ghtkn/internal/deviceflow/ui/device_ui.go）。ブラウザを開くのは `GHTKN_OPEN_BROWSER=false` で止められる。**端末が無くても動く**（Enter を待つ表示が無くなるだけ）
- `ghtkn get -f json` は `{"access_token","expiration_date","app_name"}`（src: pkg/controller/get/output.go）
- agent が止まっていると `the ghtkn agent is not running`、locked だと `the ghtkn agent is locked …`、古いと obsolete のエラー（sdk: ghtkn/backend/agent/client.go）。
  `ghtkn exec` はトークンが取れないとき exit 111

**socket のプロトコル（内部の仕様）**

- 1 つの接続で 1 つの要求。改行で区切った JSON。要求は 64KiB まで、読み書きは各 10 秒、接続は 1 秒で打ち切り
- 要求: `protocol_version`（今は 1）・`command`（GET・DELETE・REVOKE・STATUS・STOP・UNLOCK・LOCK）・`client_id`・`start_device_flow`・`await_device_flow`・`min_expiration`・`passphrase`・`enable_refresh_token` など
- 応答: `ok`・`error`（`locked`・`not found` など）・`token`・`locked`・`initialized`・`version`・`protocol_version`・`pending`・`user_code`・`verification_uri`・`expires_in`・`refresh_token_enabled`・`warning` など
  （sdk: ghtkn/backend/agent/protocol.go）
- [推測] Rust から直接話すことはできる。ただし公開の安定した API ではなく、`protocol_version` が上がれば壊れる

**Claude Code の sandbox との関係**（docs: sandbox-claude-code）

- エージェントの sandbox が agent の socket（`~/.cache/ghtkn/agent.sock`）を許すと、エージェントは agent からトークンを取れる。
  ccc2 はトークンを Epic Agent に渡さないので、**エージェントの sandbox で agent の socket を許さないこと**がそのまま守りになる
- [推測] 逆に言えば、同じユーザーで sandbox の外で動くプロセスは socket に届く（守りは 0600 だけ）。人間の今の環境でもこれは同じ

### 2.6 秘密の置き場

- 既存の ccc2 の秘密は Keychain の 1 項目（サービス `ccc2`・アカウント `vault`・JSON）にまとめてある（`docs/ccc2-security.md` 2.2）。PAT を ccc2 に預けるならここに足す
- [報告] Keychain の項目は、作ったアプリは確認なしに読め、ほかのアプリが読むと確認が出る。ただし `/usr/bin/security` で作った項目は同じユーザーなら確認なしに読める（ghtkn の作者の指摘）
- [公式] App の refresh token は回るので、新しい値をすぐ・原子的に書き直す。同時に 2 つのプロセスが更新すると片方が無効になる。
  **[推測] ccc2 自身は refresh token を持たない**（gh・ghtkn の agent に任せる）。持つなら更新を 1 つの処理に限る

出典（2 章）:
- https://github.com/suzuki-shunsuke/ghtkn と同梱の文書（`ghtkn docs show refresh-token` / `token-management` / `git-credential-helper` / `advantage-over-gh-expiring-token` / `backend` / `agent-deployment`）
- https://pkg.go.dev/github.com/suzuki-shunsuke/ghtkn-go-sdk/ghtkn ・ https://github.com/suzuki-shunsuke/ghtkn/issues/665
- https://docs.github.com/en/apps/creating-github-apps/about-creating-github-apps/best-practices-for-creating-a-github-app
- https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app
- https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/refreshing-user-access-tokens
- https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-as-a-github-app-installation
- https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/managing-private-keys-for-github-apps
- https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens
- https://docs.github.com/en/organizations/managing-programmatic-access-to-your-organization/setting-a-personal-access-token-policy-for-your-organization
- https://docs.github.com/en/actions/concepts/security/openid-connect ・ https://docs.github.com/en/actions/reference/security/oidc ・ https://github.com/octo-sts/app
- https://cli.github.com/manual/gh_auth_login ・ https://cli.github.com/manual/gh_auth_token ・ https://cli.github.com/manual/gh_auth_status ・ https://cli.github.com/manual/gh_help_environment
- https://docs.github.com/en/github-cli/github-cli/authenticating-with-github-cli
- https://github.blog/engineering/platform-security/behind-githubs-new-authentication-token-formats/
- https://github.blog/changelog/2021-07-26-expiration-options-for-personal-access-tokens/
- https://www.1password.dev/cli/reference/commands/read/ ・ https://www.1password.dev/cli/shell-plugins/github/
- https://git-scm.com/docs/git-credential ・ https://github.com/git-ecosystem/git-credential-manager/blob/main/docs/credstores.md
- https://docs.github.com/en/rest/using-the-rest-api/troubleshooting-the-rest-api ・ https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps
- [報告] https://github.com/github/gh-aw/issues/35726 ・ https://github.com/orgs/community/discussions/204269（resolve に Contents: write）・
  https://github.com/orgs/community/discussions/211988（期限のヘッダー）・ https://github.com/orgs/community/discussions/156115

確かめていないこと: `ghtkn get -f json` の項目名、`gho_` で Notifications API が使えるか、gh の期限ありのトークンの changelog の本文。

## 3. レビューのスレッドの読み・返信・解決の API

### 3.1 結論

| 操作 | 使う API | REST でできるか | 要る権限（fine-grained PAT・GitHub App） |
|---|---|---|---|
| スレッドの読み（未解決・古くなったか・行の位置） | GraphQL `pullRequest.reviewThreads` | 一部だけ（`GET /pulls/{n}/comments`。**解決済みの状態は無い**） | Pull requests: read |
| レビュー本体の読み | REST `GET /pulls/{n}/reviews` か GraphQL `reviews` | できる | Pull requests: read |
| PR の会話欄（issue comments）の読み | REST `GET /issues/{n}/comments` | できる | Issues か Pull requests の read（どちらで足りるかは未確認） |
| スレッドへの返信 | REST `POST /pulls/{n}/comments/{先頭のコメントの id}/replies`（推奨）か GraphQL `addPullRequestReviewThreadReply` | できる | Pull requests: write |
| スレッドの解決・解決の取り消し | GraphQL `resolveReviewThread` / `unresolveReviewThread` | **できない（GraphQL だけ）** | Pull requests: write。**[報告] Contents: write も要る**（無いと「Resource not accessible by integration」。App・fine-grained PAT で報告あり。公式の記述は無い） |
| 会話欄・レビュー本体への返事 | REST `POST /issues/{n}/comments`（引用 `>` で返す。スレッドではない） | できる | Issues か Pull requests の write |
| 直したコードの push | git の push | — | Contents: write |

- [公式] 解決できるのは「PR を作った人か、リポジトリに write の権限がある人」。API では `viewerCanResolve`・`viewerCanReply` を先に見る
- [公式] 応答のヘッダー `X-Accepted-GitHub-Permissions` で、そのエンドポイントに要る権限が分かる
- [公式] GitHub App のユーザーのトークンは「ユーザーが触れる」「App に権限がある」「App がインストールされたアカウントのもの」をすべて満たすものだけに触れる。操作はユーザーの名義で、画面ではユーザーのアイコンに App の印が付く

### 3.2 スレッドの読み

- [公式] `PullRequest.reviewThreads` の引数は `first`/`last`/`after`/`before` だけ。未解決だけに絞る引数は無い（ccc2 の側で絞る）
- [公式] `PullRequestReviewThread` の主な項目: `id`（Node ID）、`isResolved`、`isOutdated`（新しい変更で古くなった）、`isCollapsed`、`path`、
  `line`/`originalLine`、`startLine`/`originalStartLine`（複数行のとき）、`diffSide`（LEFT/RIGHT）、`subjectType`（LINE/FILE）、`resolvedBy`、
  `viewerCanReply`/`viewerCanResolve`/`viewerCanUnresolve`、`comments`
- [公式] `PullRequestReviewComment` の主な項目: `body`、`author`、`createdAt`、`url`、`diffHunk`、`outdated`、`replyTo`、`state`（PENDING/SUBMITTED）、`fullDatabaseId`。
  `databaseId` は非推奨（`fullDatabaseId` を使う）。`position` も非推奨（`line` を使う）
- [公式] connection には `first` か `last` が必須（1〜100）。[推測] スレッド 100 件 × コメント 100 件でおよそ 101 point。コメントが多いスレッドは `node(id:)` で取り直す
- [公式] REST の `GET /pulls/{n}/comments` は `in_reply_to_id`・`line`・`original_line`・`side`・`commit_id`・`original_commit_id`・`subject_type` を返すが、解決済みの項目は無い
- [報告] 送っていない（pending の）レビューのコメントは REST の一覧に出ず、GraphQL には出る
- [報告] push で下のコードが変わると、REST では `line` が null になり `original_line` が残る。[推測] REST だけで古くなったかを見るなら `line == null && original_line != null`。確かなのは GraphQL の `isOutdated`
- [推測] REST でスレッドを組むなら、`in_reply_to_id` が null のコメントが先頭。返信への返信は作れないので、返信はみな先頭の id を指す
- [公式] レビュー本体（`state`: APPROVED・CHANGES_REQUESTED・COMMENTED・DISMISSED・PENDING と `body`）と会話欄のコメントはスレッドではなく、返信・解決の仕組みを持たない

### 3.3 返信

- [公式] REST `POST /repos/{o}/{r}/pulls/{n}/comments/{comment_id}/replies` は `body` だけを取る。`comment_id` は「先頭のコメントの id。返信への返信はできない」。速く作りすぎると secondary rate limit に当たる
- [公式] GraphQL `addPullRequestReviewThreadReply(pullRequestReviewThreadId, body, pullRequestReviewId?)`。`addPullRequestReviewComment` は非推奨
- [報告] GraphQL の返信が、送っていないレビューの中に入って公開されないという報告が複数ある。回避は REST の replies を使う・返信の後に `state == SUBMITTED` を確かめる・`submitPullRequestReview(event: COMMENT)` で送る
- [報告] 同じ人がその PR に送っていないレビューを持っていると、REST でも 422 になることがある
- [報告] 行に付いたスレッドへの返信に ```` ```suggestion ```` を入れると、取り込める提案になる（範囲は先頭のコメントの行）。提案を取り込む API は無い
- **[推測] ccc2 では REST の replies を使い、返った内容で公開されたかを確かめる**のが安全

### 3.4 解決

- [公式] `resolveReviewThread(input: {threadId})` / `unresolveReviewThread(input: {threadId})`。返り値は `thread`。REST には無い
- [報告] push でスレッドが古くなっても、解決済みにはならない（`isResolved` はそのまま）。古くなったスレッドにも返信・解決はできる（[推測]）

### 3.5 rate limit と書く操作

- [公式] 中身を作る操作は 1 分 80 件・1 時間 500 件まで。mutation は 5 点。同時に 100 まで。超えたら `retry-after` を待つ（無ければ 1 分以上）
- [推測] 1 スレッドで返信と解決の 2 件になる。順に、少し間をあけて送る

### 3.6 「直して返信して解決」の最小の流れ

```graphql
# (1) 未解決のスレッドを読む（100 件を超えたら after で続きを取る）
query($o:String!,$r:String!,$n:Int!,$after:String){
  repository(owner:$o,name:$r){ pullRequest(number:$n){
    id headRefOid
    reviewThreads(first:100, after:$after){
      pageInfo{ hasNextPage endCursor }
      nodes{ id isResolved isOutdated path line originalLine startLine diffSide subjectType
             viewerCanReply viewerCanResolve
             comments(first:50){ totalCount nodes{
               fullDatabaseId body author{login} createdAt url diffHunk outdated state } } } } } }
  rateLimit{ cost remaining resetAt }
}
```

1. `isResolved == false` に絞る。`comments.totalCount > 50` なら `node(id:)` で残りを読む
2. 直してコミットし、PR のブランチへ push する（Contents: write）。push の後にスレッドが古くなるのは正しい動き
3. 返信: `POST /repos/{o}/{r}/pulls/{n}/comments/{先頭のコメントの fullDatabaseId}/replies`（`viewerCanReply` のときだけ）
4. 解決: `mutation { resolveReviewThread(input:{threadId:$t}){ thread{ isResolved } } }`（`viewerCanResolve` のときだけ）
5. 任意: 会話欄へまとめを書く（`POST /issues/{n}/comments`）

出典:
- https://docs.github.com/en/graphql/reference/pulls
- https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api
- https://docs.github.com/en/rest/pulls/comments ・ https://docs.github.com/en/rest/pulls/reviews
- https://docs.github.com/en/rest/guides/working-with-comments
- https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens
- https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-with-a-github-app-on-behalf-of-a-user
- https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/reviewing-changes-in-pull-requests/commenting-on-a-pull-request
- https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/reviewing-changes-in-pull-requests/incorporating-feedback-in-your-pull-request
- [報告] https://github.com/orgs/community/discussions/9175 ・ https://github.com/orgs/community/discussions/59924 ・
  https://github.com/tmstorm/prowl/pull/59 ・ https://github.com/seasonedcc/seasoned-skills/issues/451 ・
  https://github.com/chrisbanes/ensemble/issues/1192 ・ https://github.com/RanolP/hihyou/pull/404 ・ https://github.com/ashugaev/spur/issues/1101
  （本文を読み切っていないものを含む）

確かめていないこと: REST の各エンドポイントの GitHub App の権限の欄の原文、issue comments で Issues と Pull requests のどちらで足りるか、GraphQL の返信が送っていないレビューに入る条件の公式の説明。

## 4. ccc2 の決まりとの整合と設計案

設計案は `specs/ccc2/github-pr-review.md` に書いた。要点:

- GitHub と話すのは ccc2 の GUI のプロセスだけ（Slack の通知と同じ hyper ＋ rustls）。エージェントは MCP の道具で中身を受け取るだけで、ネットワークのコマンドを実行しない
- トークンは取り方の「口」から受け取り、メモリにだけ持つ。エージェント・記録・画面に出さない
- 返信・解決・push は Epic Agent の下書き → 人間の承認 → ccc2 が送る
- GitHub との連携と polling は Project の設定で入れたときだけ動く（既定は切る）。読むのは Project の remote の、記録した PR だけ
- PR の中身はその Project のアカウントの中だけに置き、通知には中身を入れない
- 段階: 1 読むだけ → 2 ghtkn の支え → 3 polling → 4 返信の下書きと承認 → 5 push も ccc2
