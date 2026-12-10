# Epic Agent が claude daemon に移ると認証のヘッダーが無くなり 401 で止まる件（Epic #264）

2026-12-10 に、ある Project の Epic Agent（以下「件の Epic Agent」）の会話が、Claude Code 自身の
バックグラウンドの実行（`claude daemon run --origin transient`）に移り、移った先ではすべての要求が
401「認証トークンが指定されていません」になって止まった。この文書は、原因・直したこと・人間の立て直しの手順をまとめる。

## 1. 起きたこと

| 時刻（JST） | 出来事 |
|---|---|
| 01:41 | ccc2 が件の Epic Agent を起動（`ccc2 exec --relay … --secret ANTHROPIC_CUSTOM_HEADERS=… -- claude --settings relay/epic-N.settings.json …`）。claude は 2.1.340 |
| 10:58 | 最後の応答。バックグラウンドの Workflow が 1 本残っていた（記録の `pendingWorkflowCount: 1`） |
| 11:06:37 | claude が `claude daemon run --origin transient --spawned-by {… 元の claude の pid}` を起動。その下に `--bg-pty-host` と、新しい session の claude（2.1.341）ができた。会話の記録は `continued-in` で新しい session に移った |
| 11:06:38 | 「Background workflow … was checkpointed for the background fork but could not be resumed (adopt scriptPath rejected)」の知らせ |
| 11:06:44 以降 | すべての要求が 401（社内の中継の返事）。ccc2 の自動の促し（「403 · Please run /login」は一時的とみなすもの）も 401 で終わった |

同じ時刻のほかの Epic Agent と Main session は正常だった。

## 2. 原因

### 2.1 会話が claude daemon に移る条件

**見立て: claude が自分を自動で更新したとき、バックグラウンドの作業（Workflow など）を持っていたので、
会話を新しいバージョンの daemon に引き継いだ。** 根拠は次の記録（どれも `~/.ccc2/accounts/<ID>/claude/` の下。秘密の値は含まない）。

| 記録 | 中身 |
|---|---|
| `.last-update-result.json` | `2026-12-10T02:06:38Z`（11:06:38 JST）に `version_from: 2.1.340` → `version_to: 2.1.341`、`outcome: success`。移ったのと同じ秒 |
| `daemon.log` | `02:06:37.889Z daemon start version=2.1.341 pid=… origin=transient`。続いて `bg claimed-spare <新しい session> (slash)` |
| `daemon/roster.json` の worker | `dispatch.source: slash`・`launch.mode: resume`・`launch.fork: true`・`cliVersion: 2.1.341`。元の claude の引数（`--settings`・`--mcp-config`・`--plugin-dir`・`--permission-mode` など）を `flagArgs` として持つ |
| `daemon/attach-journal/*.json` | 元の claude（`pid` が ccc2 の起動したもの）が、移った session の画面につないで表示している（`surface: fleet`） |
| `history.jsonl` | 11:00〜11:07 に、件の Epic Agent への入力（slash コマンドを含む）は無い。人間も ccc2 も移す操作をしていない |
| 会話の記録（`projects/…/<元の session>.jsonl`） | 移る直前の行に `session_cron_carry`（予定の起こしを引き継ぐ）と `continued-in`。移った先の行は `sessionKind: bg` |

Claude Code の実行ファイル（2.1.341）の中の文にも、次のものがある（コードはバイトコードで読めないため、文だけで確かめた）:
「exit handoff: … workflow(s), … agent(s) … handed to the next wake of this session」「[adopt] workflow adopt scriptPath rejected」
「daemon service is not installed (…the daemon runs on demand)」。
バックグラウンドの作業を持ったまま終わる・入れ替わる claude は、その作業を daemon の session に引き継ぐ（adopt）作りになっている。

確かめていないこと:
- 更新のほかに、移るきっかけ（idle compaction・`/background` など）があるか
- バックグラウンドの作業が無いときも移るか（今回は Workflow が 1 本残っていた）
- 本物の claude で同じ移り方を起こすには自動更新を起こす必要があり、試していない

### 2.2 移った先で認証のヘッダーが無くなる仕組み

`daemon/roster.json` の worker の `dispatch.env`（移った session に渡す環境変数）は、決まった名前だけだった:
`CLAUDE_CONFIG_DIR`・`GOOGLE_APPLICATION_CREDENTIALS`・`CLAUDE_BG_SESSION_CREDENTIAL`（値は `none`）・`CLAUDE_BG_ISOLATION`・
`CLAUDE_CODE_HOST_SHORT_TEMP_DIRS`・`CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS`・`DISABLE_ERROR_REPORTING`・`BUN_ENABLE_CRASH_REPORTING`。

- ccc2 は認証のヘッダー（社内の中継の token）を **環境変数 `ANTHROPIC_CUSTOM_HEADERS`** で claude に渡していた。これが上の一覧に無い
- 一方、引数（`--settings` など）は `flagArgs` で引き継がれる。だから移った claude も ccc2 の中継（`--settings` のファイルの
  `ANTHROPIC_BASE_URL`）につなぎ、中継は上流（社内の中継）へそのまま流した。上流はヘッダーが無いので 401 を返した
  （401 の文が社内の中継のものなので、ccc2 の中継までは届いていた）
- 実行ファイルの中には「refresh the gateway token provided via ANTHROPIC_AUTH_TOKEN/ANTHROPIC_CUSTOM_HEADERS」
  「bg auth snapshot」の文もある。claude は daemon の session にログイン（OAuth）の認証は引き継ぐが、
  起動した側が環境変数で渡した認証のヘッダーは引き継がない、と見ている
- 秘密の値は読んでいない（daemon のプロセスの環境変数も読んでいない）

## 3. 直したこと

### 3.1 認証のヘッダーは中継が付ける（移っても 401 にならない）

[直し方 (b)] `ccc2 exec --relay` で中継を使うときは、`ANTHROPIC_CUSTOM_HEADERS` を **claude の環境変数に入れず**、
ccc2 の中継が上流へのすべての要求に付ける（`crates/ccc2/src/relay_exec.rs`・`crates/ccc2-relay/src/proxy.rs`）。

- claude が会話を daemon に移しても、移った claude は `--settings` のファイルの URL で同じ中継を通るので、ヘッダーが付く
- 値は `ccc2 exec` のメモリにだけ置く（今までも `ccc2 exec` の環境変数にあった）。ファイル・ログ・エラーの文には書かない。
  中継は値に機密の印を付け（Debug の出力でも伏せる）、claude の送った同じ名前のヘッダーを置き換える
- 読めない形（「名前: 値」でない行、Host・Connection などの付けられないヘッダー）は何行目かだけを出し、今までどおり claude の環境変数で渡す
- 中継を起こせないとき（上流の URL が読めない など）も、今までどおり claude の環境変数で渡す（そのときは移ると 401 になる）
- secret でなく、ccc2 自身の環境変数に `ANTHROPIC_CUSTOM_HEADERS` があるときも、中継が預かって claude からは外す
- 副次の効果: claude の中で動くコマンド（Bash など）の環境変数にも、認証のヘッダーが入らなくなった

対象は `ANTHROPIC_CUSTOM_HEADERS` だけ。`ANTHROPIC_AUTH_TOKEN`・`ANTHROPIC_API_KEY` を secret で渡す構成は、
claude がそれで「認証済み」と判断するので中継に移せず、今までどおり（daemon に移ると同じ問題が起こりうる）。

### 3.2 作業中に自分で更新しない（直し方 (a)。人間の判断 F253 の D1）

ccc2 が起動する claude（Main session・Epic Agent）に `DISABLE_AUTOUPDATER=1` を渡す（`crates/ccc2/src/launch.rs` の `base_request`）。
今回のきっかけ（作業中の自動の更新）を止め、更新のときにバックグラウンドの Workflow が失われること
（今回の「adopt scriptPath rejected」）も避ける。

- アカウントの設定の env に `DISABLE_AUTOUPDATER` を書いても、ccc2 の値（`1`）を優先する
- ログインの claude（`claude auth login`）には渡さない（すぐ終わるため）
- 3.1 の直しと両方入れる。更新のほかのきっかけで移っても 401 にならない
- 名前の似た `CLAUDE_CODE_DISABLE_BG_EXIT_HANDOFF`・`CLAUDE_DISABLE_ADOPT` は、どこまで止まるかを確かめられないので渡さない

#### 自動の更新を止めても、新しいバージョンを使えるか

使える。次に起動するエージェントから使う。根拠:

- ccc2 は claude を `~/.local/bin/claude` という**パス**で起動する（`launch::claude_bin`。PATH で見つけたものか、無ければこのパス）。
  起動のたびにパスをたどるので、その時点でリンクの指す先（`~/.local/share/claude/versions/<バージョン>`）が使われる
- このリンクと versions のディレクトリは、使う人（macOS のユーザー）ごとに 1 つで、`CLAUDE_CONFIG_DIR` ごとではない。
  今回、ccc2 のアカウントの設定で動く claude が更新したとき、`~/.local/bin/claude` の更新時刻が 11:06 に変わり、
  指す先が 2.1.341 になっていた。人間のふだんの claude（別の設定のディレクトリ）が更新したときも、同じリンクが付け替わる
- 動いているエージェントは、起動したときのバージョンのまま。新しいバージョンになるのは、起こし直した（やり直す・Main の起動し直し）とき

人間が手でする必要があること:

- ふだん、ccc2 の外でも claude を使っていて、その claude が自動で更新しているなら、何もしなくてよい
- ccc2 の中でしか claude を使わない（またはふだんの claude も自動の更新を止めている）なら、自動では更新されない。
  ときどき端末で `claude update` を動かす（ccc2 が起動したエージェントは止まらない。次に起動するものから新しいバージョンになる）
- 確かめていないこと: 人間のふだんの claude の設定で自動の更新が入っているか（ほかの設定のディレクトリは、この Epic の権限では読めなかった）

### 3.3 自動の促しが認証の欠落の 401 を見分ける

`crates/ccc2/src/auth_retry.rs` の `is_missing_auth`・`crates/ccc2/src/orchestrator/login.rs` の `scan_auth`。

- 画面のエラーの行か、claude の状態の報告（`blocked`・`kind=auth`）の文に `401` があり、ログインの期限切れの文言
  （`OAuth`・`expired`・`revoked`・`Login expired`・`Not logged in`）が無ければ、**認証の欠落**とみなす
- 認証の欠落は、403 の一時的な切断として促さない。ログインも始めない（ログインでは直らない）
- 1 回だけ知らせる: Epic のやり取りに、理由（claude daemon に移った・認証のヘッダーが引き継がれなかった）と
  立て直しの手順を書いて Main session に知らせ、人間には通知（認証切れの種類。「Epic #N が認証の欠落（401）で停止中（起こし直しが要る）」）を出す。
  Main session なら Main あての通知を出す
- エラーなしで応答を終えたら、通知を片付ける

## 4. 人間の手順（起きたとき）

### 4.1 見分ける

1. Epic Agent の画面に `Please run /login · API Error: 401` が出て、Task Board のやり取りに
   「認証の欠落の 401 で止まっています」が出る（この直しの後）
2. daemon に移ったかを確かめる（どれも値を出さないコマンド）:
   - `ps -axo pid,ppid,command | grep -E "claude daemon run|bg-pty-host" | grep -v grep` に `--origin transient` の行がある
   - `~/.ccc2/accounts/<ID>/claude/daemon.log` の最後に `daemon start … origin=transient`
   - `~/.ccc2/accounts/<ID>/claude/.last-update-result.json` の時刻が同じころ（自動の更新がきっかけ）
   - 会話の記録（`claude/projects/<作業ディレクトリ>/<session>.jsonl`）の最後に `continued-in`
3. この直しの入った ccc2 で起動したエージェントなら、移っても 401 にはならない。401 なら、直しの前に起動したエージェントか、
   中継を使えずに起動した（`relay/<名前>.state.json` の `enabled: false`）か、`ANTHROPIC_AUTH_TOKEN` などで渡す構成

### 4.2 立て直す

1. Epic Agent: Main session か人間が、その Epic を中止して「やり直す」（`epic_cancel` → `epic_retry`）。
   ccc2 は前の会話を続けて起こし直す（移った先の session の会話が続く）
2. Main session: ccc2 の画面から Main session を起動し直す
3. daemon に残ったプロセス（`claude daemon run --origin transient` とその下）は、起こし直した後に止めてよい
   （`~/.ccc2/accounts/<ID>/claude/daemon.status.json` の `supervisorPid` に `kill`）。本物の別のエージェントの端末は止めない
4. バックグラウンドの Workflow が失われていたら（「could not be resumed」の知らせ）、起こし直した Epic Agent に、
   終わった分を使って残りから流すよう指示する
5. 直しの前のビルドで動いているエージェントがあれば、アプリを作り直した後に、各エージェントを起こし直すまで古い動きが残る

## 5. 試験

| 試験 | 確かめること |
|---|---|
| `crates/ccc2/tests/relay_exec.rs` の `relay_adds_the_auth_header_even_after_the_agent_moves_to_a_daemon` | 偽の上流（`Authorization` が無ければ 401）と偽の claude（Python）。claude の環境変数に `ANTHROPIC_CUSTOM_HEADERS` が無く、claude の要求も、環境変数をほとんど落として起こした孫（daemon に移った claude の代わり）の要求も 200。目印の値はどのファイルにも出力にも残らない。中継でヘッダーを付ける行を外すと、どちらも 401 になって落ちる |
| 同 `without_the_relay_the_auth_header_goes_to_claude_as_before` | 中継を使えないときは、今までどおり環境変数で渡す |
| `crates/ccc2-relay/src/proxy.rs` の `custom_headers_are_parsed_and_replace_the_same_names` | 形の読み取り、同じ名前の置き換え、値を伏せる、エラーに値を出さない |
| `crates/ccc2/src/auth_retry.rs` の `missing_auth_is_told_apart_from_403_and_login_expiry` | 認証の欠落の 401 を、403 ともログインの期限切れの 401 とも見分ける。知らせの文に理由と手順がある |
| `crates/ccc2/src/launch.rs` の `agents_do_not_update_claude_themselves` | Main session・Epic Agent に `DISABLE_AUTOUPDATER=1` を渡し、env に書いた値より優先する。ログインには渡さない |
| `crates/ccc2/src/orchestrator/tests.rs` の `missing_auth_401_is_told_with_the_reason_and_the_steps` | Epic のやり取りに書いて Main に知らせ、人間への通知を 1 つ出し、戻ったら片付ける。Main session なら Main あての通知 |

本物の社内の中継・本物の claude の更新では試していない。
